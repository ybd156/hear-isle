//! 在线源体系：搜索、取链、下载、自定义源脚本、榜单、预热。
//!
//! # 分层
//!
//! ```text
//! resolve::Resolver      统一取链入口（原生源 → 自定义源兜底 + 冷却）
//!   ├─ search::*         多源搜索聚合（流式进度）
//!   ├─ lx::LxEngine      自定义源脚本引擎（内嵌 rquickjs / node 回落）
//!   ├─ stream::StreamClient 直链探测（可达性、真实大小、码率）
//!   └─ memo / cache      LRU+TTL 缓存与单飞
//! downloads::Queue       下载队列（并发、退避重试、断点续传、校验）
//! charts::ChartService   榜单
//! warm::plan             队列预热
//! ```
//!
//! # 与旧版的关键差异
//!
//! * **所有对外请求都带预算**：`Budget`（总时长）+ `CancelToken`（取消），
//!   超时/取消时子任务一起停，不会留下野请求。
//! * **下载队列可观测**：`id/state/bytesDone/bytesTotal/error/attempts` 全程可见，
//!   状态变更走 `broadcast` 事件。
//! * **重试分类**：网络错/5xx 指数退避重试，4xx 直接失败，校验不过重下一次。
//! * **缓存有上限**：query/token/cooldown/memo 四类都是 LRU + TTL，不会无限涨。
//! * **自定义源默认进程内嵌**：无端口、无子进程、无 IPC；脚本不支持时才降级到 node。

pub mod autostart;
pub mod budget;
pub mod cache;
pub mod charts;
pub mod download_meta;
pub mod download_verify;
pub mod downloads;
pub mod error;
pub mod link;
pub mod lx;
pub mod lx_health;
pub mod matching;
pub mod memo;
pub mod mock;
pub mod netease_user;
pub mod pending;
pub mod resolve;
pub mod search;
pub mod stream;
pub mod tee;
pub mod warm;

#[cfg(test)]
mod bench;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use tingyu_sources::{Ctx, Registry};

pub use budget::{within_budget, CancelOnDrop, CancelToken};
pub use tingyu_sources::budget::Budget;
pub use cache::LruTtl;
pub use charts::{Chart, ChartService, ChartTrack};
pub use downloads::{
    DownloadEvent, DownloadRequest, Downloader, FetchOutcome, ProgressFn, Queue, QueueConfig,
    QueueStats, TaskSnapshot, TaskState, VerifyFn,
};
pub use error::{ErrKind, OnlineError, OnlineResult};
pub use lx::{LxBackend, LxConfig, LxEngine};
pub use lx_health::{Health, HealthStatus};
pub use memo::{Flight, Link, LinkMemo};
pub use netease_user::{
    playlist_tracks_page, search_users, user_playlists, PLAYLIST_TRACKS_DEFAULT_LIMIT,
    PLAYLIST_TRACKS_MAX_LIMIT, USER_PLAYLIST_DEFAULT_LIMIT, USER_PLAYLIST_MAX_LIMIT,
    USER_SEARCH_DEFAULT_LIMIT, USER_SEARCH_MAX_LIMIT,
};
pub use pending::{PendingRequest, Target};
pub use resolve::{LxPolicy, PlayRequest, Playable, Resolver, RESOLVE_HARD_LIMIT};
pub use tingyu_sources::search::SearchOptions;
pub use tingyu_sources::LyricText;
pub use stream::{LinkMeta, StreamClient};
pub use warm::{WarmKey, WarmPolicy, Warmed};

/// 默认下载并发。
pub const DEFAULT_DOWNLOAD_CONCURRENCY: usize = 3;
/// 默认数据目录（相对工作目录）。
pub const DEFAULT_DATA_DIR: &str = "data";
/// 默认下载目录（相对数据目录）。
pub const DEFAULT_DOWNLOAD_DIR: &str = "downloads";

/// 组装整个在线体系需要的参数。
#[derive(Debug, Clone)]
pub struct OnlineConfig {
    /// 数据目录（自定义源脚本、索引都在这里）。
    pub data_dir: PathBuf,
    /// 下载落盘目录。
    pub download_dir: PathBuf,
    /// 下载并发。
    pub concurrency: usize,
    /// 自定义源引擎配置。
    pub lx: LxConfig,
}

impl Default for OnlineConfig {
    fn default() -> Self {
        let data_dir = PathBuf::from(DEFAULT_DATA_DIR);
        OnlineConfig {
            download_dir: data_dir.join(DEFAULT_DOWNLOAD_DIR),
            data_dir,
            concurrency: DEFAULT_DOWNLOAD_CONCURRENCY,
            lx: LxConfig::default(),
        }
    }
}

impl OnlineConfig {
    /// 从环境变量拼一份（`TINGYU_DATA_DIR` / `TINGYU_DOWNLOAD_DIR` /
    /// `TINGYU_DOWNLOAD_CONCURRENCY`，其余走 `LxConfig::from_env`）。
    pub fn from_env() -> Self {
        let data_dir = std::env::var("TINGYU_DATA_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR));
        let download_dir = std::env::var("TINGYU_DOWNLOAD_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join(DEFAULT_DOWNLOAD_DIR));
        let concurrency = std::env::var("TINGYU_DOWNLOAD_CONCURRENCY")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_DOWNLOAD_CONCURRENCY);
        OnlineConfig {
            data_dir,
            download_dir,
            concurrency,
            lx: LxConfig::from_env(),
        }
    }

    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = dir.into();
        self.download_dir = self.data_dir.join(DEFAULT_DOWNLOAD_DIR);
        self
    }

    pub fn with_download_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.download_dir = dir.into();
        self
    }

    pub fn with_concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    /// 自定义源脚本目录：`<data>/lx/scripts`。
    pub fn lx_dir(&self) -> PathBuf {
        self.data_dir.join("lx")
    }
}

/// 在线体系的门面：一个 `Online` 拿到就够用了。
pub struct Online {
    pub ctx: Ctx,
    pub registry: Arc<Registry>,
    pub lx: Arc<LxEngine>,
    pub resolver: Arc<Resolver>,
    pub queue: Arc<Queue>,
    config: OnlineConfig,
}

impl Online {
    /// 建整套（会创建目录、加载自定义源索引；不发任何网络请求）。
    pub async fn new(config: OnlineConfig) -> OnlineResult<Self> {
        std::fs::create_dir_all(&config.download_dir)
            .map_err(|e| OnlineError::internal(format!("建下载目录失败：{e}")))?;
        let ctx = Ctx::new(tingyu_sources::Config::from_env())
            .map_err(|e| OnlineError::config(e.to_string()))?;
        let registry = Arc::new(
            Registry::new(&ctx).map_err(|e| OnlineError::config(e.to_string()))?,
        );
        let store = Arc::new(lx::LxStore::open(config.lx_dir())?);
        let lx = Arc::new(LxEngine::new(store, config.lx.clone())?);
        let resolver = Arc::new(
            Resolver::new(ctx.clone(), registry.clone()).with_lx(lx.clone()),
        );
        // 限速器要在下载器与队列之间共享：队列负责「改额度」，下载器负责按块睡。
        let limiter = Arc::new(downloads::RateLimiter::new(0));
        let downloader: Arc<dyn Downloader> = Arc::new(
            HttpDownloader::new(ctx.http.clone()).with_limiter(Arc::clone(&limiter)),
        );
        let queue = Queue::new(
            QueueConfig {
                concurrency: config.concurrency,
                dir: config.download_dir.clone(),
                ..QueueConfig::default()
            },
            downloader,
            default_verify(),
        );
        queue.install_limiter(limiter);
        Ok(Online {
            ctx,
            registry,
            lx,
            resolver,
            queue,
            config,
        })
    }

    pub fn from_env() -> OnlineResult<Self> {
        // 构造不发网络，直接阻塞建好；调用方在 async 上下文里用 `new` 更自然。
        let cfg = OnlineConfig::from_env();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| OnlineError::internal(format!("建运行时失败：{e}")))?;
        rt.block_on(Online::new(cfg))
    }

    pub fn config(&self) -> &OnlineConfig {
        &self.config
    }

    /// 取链。
    pub async fn play(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        self.resolver.play(req, budget).await
    }

    /// 预热一首：把直链写进 play_memo（命中记忆时零网络）。
    pub async fn warm(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        self.resolver.warm(req, budget).await
    }

    /// 规划这一轮该预热哪些（跳过当前这首 / 已预热 / 空 key）。
    pub fn warm_plan(&self, queue: &[WarmKey], current: usize) -> Vec<WarmKey> {
        self.resolver.warm_plan(queue, current)
    }

    /// 预热统计（观测/测试用）。
    pub fn warm_stats(&self) -> crate::online::warm::WarmStats {
        self.resolver.warm_stats()
    }

    /// 关掉子进程（node 后端）与队列。
    pub async fn shutdown(&self) {
        self.lx.shutdown().await;
        self.queue.cancel_all();
    }
}

/// 真正的 HTTP 下载器：`Range` 续传 + 进度回调 + 取消。
pub struct HttpDownloader {
    http: reqwest::Client,
    /// 全局限速器，与下载队列共用同一个实例（`None` = 不限）。
    limiter: Option<Arc<downloads::RateLimiter>>,
}

impl HttpDownloader {
    pub fn new(http: reqwest::Client) -> Self {
        HttpDownloader { http, limiter: None }
    }

    pub fn with_limiter(mut self, limiter: Arc<downloads::RateLimiter>) -> Self {
        self.limiter = Some(limiter);
        self
    }
}

impl Downloader for HttpDownloader {
    fn download<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
        dest: &'a Path,
        resume_from: u64,
        progress: ProgressFn,
        cancel: CancelToken,
    ) -> downloads::BoxFut<'a, OnlineResult<FetchOutcome>> {
        Box::pin(async move {
            if url.trim().is_empty() {
                return Err(OnlineError::validation("下载地址为空"));
            }
            let mut rb = self.http.get(url);
            for (k, v) in headers {
                rb = rb.header(k.as_str(), v.as_str());
            }
            if resume_from > 0 {
                rb = rb.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
            }
            let mut resp = rb
                .send()
                .await
                .map_err(|e| OnlineError::network(format!("下载请求失败：{e}")))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(OnlineError::http_status(
                    status.as_u16(),
                    format!("下载返回 HTTP {}", status.as_u16()),
                ));
            }
            let ctype = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let total = content_total(resp.headers(), resume_from);

            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| OnlineError::internal(format!("建目录失败：{e}")))?;
            }
            let mut file = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dest)
                .await
                .map_err(|e| OnlineError::internal(format!("打开临时文件失败：{e}")))?;

            let mut done = resume_from;
            let mut last_emit = 0u64;
            loop {
                if cancel.is_cancelled() {
                    return Err(OnlineError::cancelled("下载已取消"));
                }
                let chunk = resp
                    .chunk()
                    .await
                    .map_err(|e| OnlineError::network(format!("读取响应失败：{e}")))?;
                let Some(bytes) = chunk else { break };
                if bytes.is_empty() {
                    continue;
                }
                file.write_all(&bytes)
                    .await
                    .map_err(|e| OnlineError::internal(format!("写文件失败：{e}")))?;
                // 限速记在写盘之后：确实是落了这么多字节才该算这块钱。
                // 睡在这里的好处是暂停/取消能直接把这个 future 丢掉。
                if let Some(limiter) = &self.limiter {
                    limiter.throttle(bytes.len() as u64).await;
                }
                done += bytes.len() as u64;
                // 进度事件按 256KB 步进，避免刷爆事件通道
                if done - last_emit >= 256 * 1024 {
                    last_emit = done;
                    progress(done, total);
                }
            }
            file.flush()
                .await
                .map_err(|e| OnlineError::internal(format!("落盘失败：{e}")))?;
            progress(done, total);
            Ok(FetchOutcome {
                bytes: done,
                total,
                ctype,
            })
        })
    }
}

/// 从响应头推总字节数（`Content-Range` 优先，其次 `Content-Length`）。
fn content_total(headers: &reqwest::header::HeaderMap, resume_from: u64) -> u64 {
    if let Some(v) = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(rest) = v.rsplit('/').next() {
            if let Ok(n) = rest.trim().parse::<u64>() {
                return n;
            }
        }
    }
    headers
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|n| n + resume_from)
        .unwrap_or(0)
}

/// 默认校验：文件头认得出音频格式、长度与响应一致。
pub fn default_verify() -> VerifyFn {
    Arc::new(|path: &Path, out: &FetchOutcome| {
        let ext = download_meta::ext_of_ctype(&out.ctype);
        // out.total = 0 表示响应没给长度，verify_file 会跳过长度校验。
        download_verify::verify_file(path, out.total, &ext).map(|_| ())
    })
}

/// 默认预算时长（取链）。
pub const DEFAULT_PLAY_BUDGET: Duration = Duration::from_secs(12);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_are_consistent() {
        let cfg = OnlineConfig::default();
        assert_eq!(cfg.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        assert_eq!(cfg.download_dir, cfg.data_dir.join(DEFAULT_DOWNLOAD_DIR));
        assert_eq!(cfg.concurrency, DEFAULT_DOWNLOAD_CONCURRENCY);
        assert_eq!(cfg.lx_dir(), cfg.data_dir.join("lx"));
    }

    #[test]
    fn config_builders_keep_dirs_in_sync() {
        let cfg = OnlineConfig::default()
            .with_data_dir("/tmp/tingyu")
            .with_concurrency(0);
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/tingyu"));
        assert_eq!(cfg.download_dir, PathBuf::from("/tmp/tingyu/downloads"));
        assert_eq!(cfg.concurrency, 1, "并发至少 1");
        let cfg2 = cfg.clone().with_download_dir("/tmp/dl");
        assert_eq!(cfg2.download_dir, PathBuf::from("/tmp/dl"));
    }

    #[test]
    fn content_total_reads_content_range() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(
            reqwest::header::CONTENT_RANGE,
            "bytes 0-99/12345".parse().unwrap(),
        );
        assert_eq!(content_total(&h, 0), 12345);

        let mut h2 = reqwest::header::HeaderMap::new();
        h2.insert(reqwest::header::CONTENT_LENGTH, "100".parse().unwrap());
        assert_eq!(content_total(&h2, 0), 100);
        assert_eq!(content_total(&h2, 900), 1000, "续传要加回已下部分");
        assert_eq!(content_total(&reqwest::header::HeaderMap::new(), 0), 0);
    }

    #[tokio::test]
    async fn downloader_rejects_empty_url() {
        let d = HttpDownloader::new(reqwest::Client::new());
        let cancel = CancelToken::new();
        let prog: ProgressFn = Arc::new(|_, _| {});
        let err = d
            .download("  ", &[], Path::new("x.part"), 0, prog, cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
    }
}
