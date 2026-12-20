//! 听屿 · 音乐源层（`tingyu-sources`）
//!
//! 四个直连源（网易云 / 酷狗 / 酷我 / 咪咕）的真实 HTTP 实现，加上搜索聚合、
//! 直链解析、可用性探测、下载、歌单、歌词/封面补全。**不再有独立进程**：
//! server 直接把它当库调，`Ctx` 里放 HTTP client + 配置 + 缓存，`Registry`
//! 按源 key 取实现。
//!
//! # 设计要点（相对 Python sidecar 的偏离，详见 DESIGN.md）
//!
//! * **源 key 统一**为 `wy / kg / kw / tx / mg / local`，别名表只做归一，
//!   不再有 `NeteaseMusicClient` 这种类名参与对外协议。
//! * **缓存有界**：token / query / cooldown / memo 四类全部 LRU + TTL + 容量上限
//!   （Python 版是只增不减的 `dict`）。
//! * **预算是可取消的**：`budget::Budget` 带 `cancel()`，多源搜索的总预算一旦
//!   用尽，子任务在下一个 await 点立刻返回 `ErrorKind::Budget`，不是各源等自己超时。
//! * **错误分类 + 重试**：`error::SourceError` 带 `kind`，`retry` 只重试
//!   网络错 / 5xx / 解析失败，4xx 直接放弃（Python 版没有重试）。
//! * **指标内建**：`metrics` 记录单源搜索、总搜索、直链解析的 P50/P95/最大值。

pub mod budget;
pub mod charts;
pub mod cache;
pub mod comments;
pub mod download;
pub mod enrich;
pub mod error;
pub mod http;
pub mod kugou;
pub mod kuwo;
pub mod metrics;
pub mod migu;
pub mod netease;
pub mod playlist;
pub mod probe;
pub mod qs;
pub mod quality;
pub mod resolve;
pub mod search;

/// 真实网络冒烟测试：只在 `TINGYU_NET_TESTS=1` 时真正发请求。
#[cfg(test)]
mod live;

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use budget::Budget;
pub use cache::{Caches, ProbeEntry};
pub use error::{ErrorKind, Result, RetryPolicy, SourceError};
pub use resolve::ResolvePayload;

// --------------------------------------------------------------------------
// 源 key
// --------------------------------------------------------------------------

pub const KEY_WY: &str = "wy";
pub const KEY_KG: &str = "kg";
pub const KEY_KW: &str = "kw";
pub const KEY_TX: &str = "tx";
pub const KEY_MG: &str = "mg";
pub const KEY_QS: &str = "qs";
pub const KEY_LOCAL: &str = "local";

/// 歌词 + 可选翻译（`trans` 为空表示该源没有翻译）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricText {
    pub lyric: String,
    pub trans: String,
}

/// 真正实现了的源。
pub const SUPPORTED_KEYS: &[&str] = &[KEY_WY, KEY_KG, KEY_KW, KEY_MG, KEY_QS];

/// 默认搜索白名单（`ENABLE_KUGOU=0` 时去掉酷狗）。
pub const DEFAULT_KEYS: &[&str] = &[KEY_WY, KEY_KW, KEY_KG];

/// 直链解析的降级顺序：优先原源，然后按这个顺序找别家。
pub const FALLBACK_ORDER: &[&str] = &[KEY_WY, KEY_KW, KEY_MG, KEY_TX, KEY_KG];

/// 「其它源」搜索顺序（原源不是四家之一时用）。
pub const OTHER_SOURCE_ORDER: &[&str] = &[KEY_KW, KEY_MG, KEY_TX, KEY_KG];

/// 常见 UA（预览/探测/下载都用它，与原版一致）。
pub const PREVIEW_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 酷狗移动端 UA（歌词/封面/歌单接口都认它）。
pub const KUGOU_UA: &str = "Android9-AndroidPhone-10020-130-0-searchrecommendprotocol-wifi";

/// 酷狗歌单接口的浏览器 UA（`m.kugou.com/plist` 只回完整 HTML）。
pub const KUGOU_PL_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 16_6 like Mac OS X) \
     AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.6 Mobile/15E148 Safari/604.1";

// --------------------------------------------------------------------------
// 配置
// --------------------------------------------------------------------------

/// 全部可调参数。环境变量名与原 Python 版保持一致，便于运维平滑迁移。
#[derive(Debug, Clone)]
pub struct Config {
    pub limit_default: usize,
    pub limit_max: usize,
    pub http_timeout: f64,
    pub search_timeout: f64,
    pub search_workers: usize,
    pub per_source_threads: usize,
    /// 多源搜索的总预算（秒）。
    pub search_budget: f64,
    pub resolve_budget: f64,
    pub resolve_primary_budget: f64,
    pub deep_resolve_timeout: f64,
    pub search_cache_ttl: f64,
    pub token_ttl: f64,
    pub search_query_ttl: f64,
    pub source_cooldown: f64,
    pub token_cap: usize,
    pub query_cap: usize,
    pub memo_cap: usize,
    pub cooldown_cap: usize,
    pub retry_max_attempts: u32,
    pub retry_base_ms: u64,
    pub retry_max_ms: u64,
    pub kuwo_direct_budget: f64,
    pub kuwo_www_budget: f64,
    pub kuwo_url_workers: usize,
    pub kuwo_www_cooldown: f64,
    pub fallback_per_source: f64,
    pub probe_min_bytes: u64,
    pub probe_ttl: f64,
    pub probe_workers: usize,
    pub enrich_ttl: f64,
    pub enrich_budget: f64,
    pub playlist_max_tracks: usize,
    pub download_dir: PathBuf,
    pub max_concurrency: usize,
    pub download_timeout: f64,
    pub netease_cookie: String,
    pub enable_kugou: bool,
    /// 出站代理策略：`off` / `env` / `custom`，见 [`http::ProxyMode`]。
    pub proxy_mode: String,
    /// `custom` 模式下的代理地址（`http://`、`https://`、`socks5://`、`socks5h://`）。
    pub proxy_url: String,
    /// 只让这些源走代理；空表 = 全部允许。写 `netease`/`wy`/类名都能命中。
    pub proxy_sources: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            limit_default: 10,
            limit_max: 100,
            http_timeout: 30.0,
            search_timeout: 25.0,
            search_workers: 8,
            per_source_threads: 2,
            search_budget: 20.0,
            resolve_budget: 8.0,
            resolve_primary_budget: 3.5,
            deep_resolve_timeout: 90.0,
            search_cache_ttl: 1800.0,
            token_ttl: 600.0,
            search_query_ttl: 600.0,
            source_cooldown: 20.0,
            token_cap: 4096,
            query_cap: 512,
            memo_cap: 4096,
            cooldown_cap: 256,
            retry_max_attempts: 3,
            retry_base_ms: 200,
            retry_max_ms: 3000,
            kuwo_direct_budget: 8.0,
            kuwo_www_budget: 2.0,
            kuwo_url_workers: 4,
            kuwo_www_cooldown: 300.0,
            fallback_per_source: 3.0,
            probe_min_bytes: 204_800,
            probe_ttl: 600.0,
            probe_workers: 4,
            enrich_ttl: 21600.0,
            enrich_budget: 8.0,
            playlist_max_tracks: 1000,
            download_dir: PathBuf::from("downloads"),
            max_concurrency: 4,
            download_timeout: 300.0,
            netease_cookie: String::new(),
            enable_kugou: true,
            // 默认与 Go 原版 `http.ProxyFromEnvironment` 一致：设了环境变量就全走代理。
            proxy_mode: String::from("env"),
            proxy_url: String::new(),
            proxy_sources: Vec::new(),
        }
    }
}

impl Config {
    /// 从环境变量加载，变量名与 Python 版保持一致。
    pub fn from_env() -> Self {
        let d = Config::default();
        let download_dir = {
            let raw = std::env::var("DOWNLOAD_DIR").unwrap_or_default();
            let raw = raw.trim();
            if raw.is_empty() {
                d.download_dir.clone()
            } else {
                PathBuf::from(raw)
            }
        };
        Config {
            limit_default: env_int("LIMIT_DEFAULT", d.limit_default as i64, 1) as usize,
            limit_max: d.limit_max,
            http_timeout: env_float("HTTP_TIMEOUT", d.http_timeout, 1.0),
            search_timeout: env_float("SEARCH_TIMEOUT", d.search_timeout, 1.0),
            search_workers: env_int("SEARCH_WORKERS", d.search_workers as i64, 1) as usize,
            per_source_threads: env_int(
                "PER_SOURCE_THREADS",
                d.per_source_threads as i64,
                1,
            ) as usize,
            search_budget: env_float("SEARCH_BUDGET", d.search_budget, 1.0),
            resolve_budget: env_float("RESOLVE_BUDGET", d.resolve_budget, 2.0),
            resolve_primary_budget: env_float(
                "RESOLVE_PRIMARY_BUDGET",
                d.resolve_primary_budget,
                1.0,
            ),
            deep_resolve_timeout: env_float("DEEP_RESOLVE_TIMEOUT", d.deep_resolve_timeout, 5.0),
            search_cache_ttl: env_float("SEARCH_CACHE_TTL", d.search_cache_ttl, 0.0),
            token_ttl: env_float("TOKEN_TTL", d.token_ttl, 1.0),
            search_query_ttl: env_float("SEARCH_QUERY_TTL", d.search_query_ttl, 5.0),
            source_cooldown: env_float("SOURCE_COOLDOWN", d.source_cooldown, 0.0),
            token_cap: env_int("TOKEN_CACHE_MAX", d.token_cap as i64, 16) as usize,
            query_cap: env_int("QUERY_CACHE_MAX", d.query_cap as i64, 16) as usize,
            memo_cap: env_int("MEMO_CACHE_MAX", d.memo_cap as i64, 16) as usize,
            cooldown_cap: env_int("COOLDOWN_CACHE_MAX", d.cooldown_cap as i64, 8) as usize,
            retry_max_attempts: env_int("RETRY_MAX", d.retry_max_attempts as i64, 1) as u32,
            retry_base_ms: env_int("RETRY_BASE_MS", d.retry_base_ms as i64, 1) as u64,
            retry_max_ms: env_int("RETRY_MAX_MS", d.retry_max_ms as i64, 1) as u64,
            kuwo_direct_budget: env_float("KUWO_DIRECT_BUDGET", d.kuwo_direct_budget, 1.0),
            kuwo_www_budget: env_float("KUWO_WWW_BUDGET", d.kuwo_www_budget, 0.5),
            kuwo_url_workers: env_int("KUWO_URL_WORKERS", d.kuwo_url_workers as i64, 1) as usize,
            kuwo_www_cooldown: env_float("KUWO_WWW_COOLDOWN", d.kuwo_www_cooldown, 0.0),
            fallback_per_source: env_float("FALLBACK_PER_SOURCE", d.fallback_per_source, 0.5),
            probe_min_bytes: env_int("PROBE_MIN_BYTES", d.probe_min_bytes as i64, 1) as u64,
            probe_ttl: env_float("PROBE_TTL", d.probe_ttl, 5.0),
            probe_workers: env_int("PROBE_WORKERS", d.probe_workers as i64, 1) as usize,
            enrich_ttl: env_float("ENRICH_TTL", d.enrich_ttl, 60.0),
            enrich_budget: env_float("ENRICH_BUDGET", d.enrich_budget, 2.0),
            playlist_max_tracks: env_int(
                "PLAYLIST_MAX_TRACKS",
                d.playlist_max_tracks as i64,
                30,
            ) as usize,
            download_dir,
            max_concurrency: env_int("MAX_CONCURRENCY", d.max_concurrency as i64, 1) as usize,
            download_timeout: env_float("DOWNLOAD_TIMEOUT", d.download_timeout, 5.0),
            netease_cookie: env_raw("NETEASE_COOKIE"),
            enable_kugou: env_flag("ENABLE_KUGOU"),
            proxy_mode: {
                // 未设置时保留默认 `env`，让配置回显能看出「跟随环境变量」而不是空串。
                let raw = env_raw("PROXY_MODE");
                if raw.is_empty() {
                    d.proxy_mode.clone()
                } else {
                    raw
                }
            },
            proxy_url: env_raw("PROXY_URL"),
            proxy_sources: env_list("PROXY_SOURCES"),
        }
    }

    pub fn http_timeout_duration(&self) -> Duration {
        Duration::from_secs_f64(self.http_timeout.max(1.0))
    }

    /// 解析后的代理策略。`proxy_mode` 留空或拼错都回落 `Env`（与原版行为一致）。
    pub fn proxy(&self) -> http::ProxyMode {
        http::ProxyMode::parse(&self.proxy_mode)
    }

    /// 统一的网络重试策略（只对可重试错误生效）。
    pub fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy {
            max_attempts: self.retry_max_attempts.max(1),
            base_ms: self.retry_base_ms.max(1),
            max_ms: self.retry_max_ms.max(1),
        }
    }
}

pub fn env_int(name: &str, default: i64, minimum: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .map(|v| v.max(minimum))
        .unwrap_or(default)
}

pub fn env_float(name: &str, default: f64, minimum: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.max(minimum))
        .unwrap_or(default)
}

pub fn env_raw(name: &str) -> String {
    std::env::var(name).unwrap_or_default().trim().to_string()
}

/// 逗号或分号分隔的列表。去空白、丢空项；未设置时是空表。
pub fn env_list(name: &str) -> Vec<String> {
    std::env::var(name)
        .unwrap_or_default()
        .split([',', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// `0/false/no/off` 视为假；**未设置时为真**（与 Python `ENABLE_KUGOU` 语义一致）。
pub fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(raw) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

// --------------------------------------------------------------------------
// 数据结构
// --------------------------------------------------------------------------

/// 一首歌（解析后的完整信息）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Song {
    /// 源 key，如 `wy` / `kw`。
    pub source: String,
    /// 源内 id（网易云数字 id、酷我 rid、酷狗 hash）。
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    /// 扩展名，不含点。
    pub ext: String,
    #[serde(rename = "duration_s")]
    pub duration_s: Option<u32>,
    pub cover: String,
    pub download_url: String,
    /// 码率（bps）。0 表示源站没给。
    pub bitrate: u32,
    pub size: Option<u64>,
    pub lyric: String,
    /// 取链/下载时需要的额外请求头（Referer 等）。
    pub headers: Vec<(String, String)>,
}

impl Song {
    /// `/download` 的准入判据。
    pub fn has_url(&self) -> bool {
        !self.download_url.trim().is_empty()
    }

    pub fn duration_text(&self) -> String {
        match self.duration_s {
            Some(secs) if secs > 0 => format!("{}:{:02}", secs / 60, secs % 60),
            _ => String::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// 缓存/日志用的稳定键：`key:id`。
    pub fn cache_key(&self) -> String {
        format!("{}:{}", self.source, self.id)
    }
}

/// 对外 JSON 条目（`/search` 的 `items[]`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    pub source: String,
    pub id: String,
    pub token: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub duration: String,
    #[serde(rename = "duration_s")]
    pub duration_s: Option<u32>,
    pub ext: String,
    pub size: Option<u64>,
    pub url: String,
    pub cover: String,
    pub has_lyric: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(rename = "qualityDegraded", skip_serializing_if = "Option::is_none")]
    pub quality_degraded: Option<bool>,
}

impl Item {
    pub fn from_song(song: &Song) -> Self {
        Item {
            // 对外一律用 Python 那套源名（netease/kugou/kuwo/qq/migu）。
            source: alias_of(&song.source),
            id: song.id.clone(),
            token: String::new(),
            name: clean_field(&song.name),
            singer: clean_field(&song.singer),
            album: clean_field(&song.album),
            duration: song.duration_text(),
            duration_s: song.duration_s,
            ext: song.ext.trim_start_matches('.').to_string(),
            size: song.size,
            url: song.download_url.clone(),
            cover: song.cover.clone(),
            has_lyric: !song.lyric.trim().is_empty(),
            quality: None,
            quality_degraded: None,
        }
    }
}

/// Python `_clean`：把 "null"/"none"/"nan" 这类字符串当空。
pub fn clean_field(value: &str) -> String {
    let s = value.trim();
    if matches!(s.to_ascii_lowercase().as_str(), "null" | "none" | "nan") {
        String::new()
    } else {
        s.to_string()
    }
}

/// 把「每页 `want` 条、从第 `offset` 条开始」换算成 1 起始页码与页内偏移。
///
/// 返回 `(page, skip)`：`page = offset / want + 1`（1 起始），`skip = offset % want`；
/// 源接口的 `pageNo`/`pn`（1 起始）直接用 `page`，返回行先在本地 `drain(..skip)`
/// 再截断，保证任意 offset 都能对齐。`want` 为 0 时按 1 处理，避免除零。
pub fn page_and_skip(want: usize, offset: usize) -> (usize, usize) {
    let want = want.max(1);
    (offset / want + 1, offset % want)
}

/// 一条源错误（`errors[]`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceErrorInfo {
    pub source: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl SourceErrorInfo {
    pub fn new(source: &str, err: &SourceError) -> Self {
        SourceErrorInfo {
            source: source.to_string(),
            error: err.message().to_string(),
            kind: Some(err.kind().as_str().to_string()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchResult {
    pub items: Vec<Item>,
    pub errors: Vec<SourceErrorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaylistTrack {
    pub source: String,
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    #[serde(rename = "duration_s")]
    pub duration_s: u32,
    pub has_lyric: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Playlist {
    pub name: String,
    pub cover: String,
    pub count: usize,
    pub tracks: Vec<PlaylistTrack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// 创建者昵称（源站有则给，没有留空）。
    #[serde(default)]
    pub creator_nickname: String,
    /// 创建者头像（源站有则给，没有留空；严禁用歌曲封面冒充）。
    #[serde(default)]
    pub creator_avatar: String,
    /// 创建者用户 id（源站有则给，没有留空）。
    #[serde(default)]
    pub creator_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub id: String,
    pub name: String,
    pub cover: String,
    pub track_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    pub creator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_count: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaylistSearch {
    pub items: Vec<PlaylistItem>,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub keyword: String,
}

/// 平台用户（目前网易云支持用户搜索/用户歌单）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UserProfile {
    pub source: String,
    pub uid: String,
    pub nickname: String,
    pub avatar: String,
    pub signature: String,
    pub playlist_count: u64,
}

/// 用户搜索的一页结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserSearchPage {
    pub items: Vec<UserProfile>,
    pub total: u64,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

/// 用户空间里的一个歌单。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserPlaylistItem {
    pub id: String,
    pub name: String,
    pub cover: String,
    pub track_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_count: Option<u64>,
    pub creator: String,
    pub creator_uid: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscribed: Option<bool>,
}

/// 用户歌单列表的一页（网易云接口只给 `more`，没有总数）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserPlaylistPage {
    pub items: Vec<UserPlaylistItem>,
    pub more: bool,
    pub limit: usize,
    pub offset: usize,
}

/// 歌单曲目分页：`items` 是本页曲目，`total` 是歌单总曲目数（不受分页限制）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaylistTracksPage {
    pub source: String,
    pub id: String,
    pub name: String,
    pub cover: String,
    pub items: Vec<PlaylistTrack>,
    pub total: u64,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
    /// 创建者昵称（源站有则给，没有留空）。
    #[serde(default)]
    pub creator_nickname: String,
    /// 创建者头像（源站有则给，没有留空；严禁用歌曲封面冒充）。
    #[serde(default)]
    pub creator_avatar: String,
    /// 创建者用户 id（源站有则给，没有留空）。
    #[serde(default)]
    pub creator_id: String,
}

// --------------------------------------------------------------------------
// 别名归一
// --------------------------------------------------------------------------

/// `(输入别名, 源 key)`。输入侧会先过 [`norm_key`]（小写、只留字母数字）。
pub const ALIASES: &[(&str, &str)] = &[
    // 四家直连
    ("wy", KEY_WY),
    ("netease", KEY_WY),
    ("网易", KEY_WY),
    ("网易云", KEY_WY),
    ("163", KEY_WY),
    ("music163com", KEY_WY),
    ("kw", KEY_KW),
    ("kuwo", KEY_KW),
    ("酷我", KEY_KW),
    ("kuwocn", KEY_KW),
    ("kg", KEY_KG),
    ("kugou", KEY_KG),
    ("酷狗", KEY_KG),
    ("kugoucom", KEY_KG),
    ("tx", KEY_TX),
    ("qq", KEY_TX),
    ("qqmusic", KEY_TX),
    ("腾讯", KEY_TX),
    ("yqqcom", KEY_TX),
    ("mg", KEY_MG),
    ("migu", KEY_MG),
    ("咪咕", KEY_MG),
    ("musicmigucn", KEY_MG),
    // 汽水音乐（抖音车机协议直连）
    ("qs", KEY_QS),
    ("qishui", KEY_QS),
    ("soda", KEY_QS),
    ("sodamusic", KEY_QS),
    ("douyin", KEY_QS),
    ("抖音", KEY_QS),
    ("汽水", KEY_QS),
    ("汽水音乐", KEY_QS),
    // 本地
    ("local", KEY_LOCAL),
    ("file", KEY_LOCAL),
    ("本地", KEY_LOCAL),
    // 只登记、不实现（旧 sidecar 支持过，返回 Unsupported）
    ("gequbao", "gequbao"),
    ("yinyuedao", "yinyuedao"),
    ("xiageba", "xiageba"),
    ("fangpi", "fangpi"),
    ("fivesong", "fivesong"),
    ("kkws", "kkws"),
    ("gequhai", "gequhai"),
    ("heishan", "heishan"),
    ("htqyy", "htqyy"),
    ("twot58", "twot58"),
    ("yinyueku", "yinyueku"),
    ("gequke", "gequke"),
    ("mgmp3", "mgmp3"),
    ("leedodo", "leedodo"),
    ("sgogo", "sgogo"),
    ("xmfwav", "xmfwav"),
];

/// 只登记、不实现的源 key。
pub fn unsupported_keys() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for (_, key) in ALIASES {
        if !SUPPORTED_KEYS.contains(key) && *key != KEY_LOCAL && !out.contains(key) {
            out.push(key);
        }
    }
    out
}

/// 归一：小写、只保留字母数字，去掉 `musicclient` 后缀。
pub fn norm_key(text: &str) -> String {
    let lowered = text.trim().to_ascii_lowercase();
    let mut out: String = lowered
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if let Some(stripped) = out.strip_suffix("musicclient") {
        out = stripped.to_string();
    }
    out
}

/// 任意写法 → 源 key。
pub fn normalize_source(raw: &str) -> Option<&'static str> {
    let key = norm_key(raw);
    if key.is_empty() {
        return None;
    }
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == key)
        .map(|(_, key)| *key)
}

/// 源 key → 展示名。
pub fn key_label(key: &str) -> &'static str {
    match key {
        KEY_WY => "网易云",
        KEY_KG => "酷狗",
        KEY_KW => "酷我",
        KEY_TX => "QQ音乐",
        KEY_MG => "咪咕",
        KEY_QS => "汽水音乐",
        KEY_LOCAL => "本地",
        _ => "第三方",
    }
}

/// 已注册 key 的稳定顺序（四家直连 + 其它）。
pub fn key_order() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = SUPPORTED_KEYS.to_vec();
    out.push(KEY_TX);
    out.push(KEY_LOCAL);
    for key in unsupported_keys() {
        out.push(key);
    }
    out
}

/// `alias_of`：归一成**对外的源名**（与原版一致：netease/kugou/kuwo/qq/migu）。
///
/// 注意和 [`normalize_source`] 的分工：那个返回内部短 key（`wy`/`kg`/…），
/// 用于注册表、缓存与冷却；这个返回写进 JSON 的名字，前端按它取图标/文案。
pub fn alias_of(raw: &str) -> String {
    match normalize_source(raw) {
        Some(KEY_WY) => "netease".to_string(),
        Some(KEY_KG) => "kugou".to_string(),
        Some(KEY_KW) => "kuwo".to_string(),
        Some(KEY_TX) => "qq".to_string(),
        Some(KEY_MG) => "migu".to_string(),
        Some(KEY_QS) => "soda".to_string(),
        Some(other) => other.to_string(),
        None => raw.trim().to_string(),
    }
}

/// 解析 `sources=wy,kw` 这类入参。
///
/// 返回 `(合法 key 列表, 非法项)`；顺序保留用户输入顺序，重复项丢弃。
pub fn parse_sources(raw: Option<&str>, default: &[&str]) -> (Vec<String>, Vec<SourceErrorInfo>) {
    let mut keys: Vec<String> = Vec::new();
    let mut errors: Vec<SourceErrorInfo> = Vec::new();
    let text = raw.unwrap_or("").trim();
    if text.is_empty() {
        return (default.iter().map(|k| k.to_string()).collect(), errors);
    }
    for piece in text.split(',') {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        match normalize_source(piece) {
            Some(key) => {
                let key = key.to_string();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            None => errors.push(SourceErrorInfo {
                source: piece.to_string(),
                error: format!("unknown source: {piece}"),
                kind: Some(ErrorKind::Validation.as_str().to_string()),
            }),
        }
    }
    if keys.is_empty() {
        return (default.iter().map(|k| k.to_string()).collect(), errors);
    }
    (keys, errors)
}

/// 默认源列表：`SOURCES` 环境变量优先，否则 [`DEFAULT_KEYS`]；
/// `ENABLE_KUGOU=0` 时剔除酷狗。
pub fn default_sources() -> Vec<String> {
    let raw = std::env::var("SOURCES").ok();
    let (keys, _) = parse_sources(raw.as_deref(), DEFAULT_KEYS);
    let enable_kugou = env_flag("ENABLE_KUGOU");
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        if !SUPPORTED_KEYS.contains(&key.as_str()) {
            continue;
        }
        if key == KEY_KG && !enable_kugou {
            continue;
        }
        if !out.contains(&key) {
            out.push(key);
        }
    }
    if out.is_empty() {
        out.push(KEY_WY.to_string());
    }
    out
}

// --------------------------------------------------------------------------
// 运行时上下文
// --------------------------------------------------------------------------

/// 共享运行时：HTTP client + 配置 + 缓存。
#[derive(Clone)]
pub struct Ctx {
    pub http: reqwest::Client,
    pub cfg: Arc<Config>,
    pub caches: Arc<Caches>,
}

impl Ctx {
    pub fn new(cfg: Config) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(PREVIEW_UA)
            .timeout(cfg.http_timeout_duration())
            .connect_timeout(Duration::from_secs_f64(cfg.http_timeout.min(10.0).max(1.0)))
            .pool_max_idle_per_host(8)
            .build()
            .map_err(|e| SourceError::http(e.to_string()))?;
        let cfg = Arc::new(cfg);
        let caches = Arc::new(Caches::new(&cfg));
        Ok(Ctx { http, cfg, caches })
    }

    pub fn from_env() -> Result<Self> {
        Ctx::new(Config::from_env())
    }

    pub fn search_timeout(&self) -> Duration {
        Duration::from_secs_f64(self.cfg.search_timeout.max(1.0))
    }

    pub fn retry_policy(&self) -> RetryPolicy {
        self.cfg.retry_policy()
    }
}

/// 在线源单次上游请求的硬超时上限（秒）。
///
/// 搜索、用户搜索、用户歌单、歌单曲目、歌单等交互链路，不管 `http_timeout`
/// 配得多大，单次请求最多等 8 秒——避免某个上游卡住把整个 HTTP 接口拖到
/// 几十秒甚至分钟级。`http_timeout` 更小时以它为准（下限 1 秒）。
pub const SOURCE_HTTP_TIMEOUT_CAP_SECS: f64 = 8.0;

/// 计算在线源单次请求的超时：`clamp(http_timeout, 1s, 8s)`。
pub fn source_timeout(ctx: &Ctx) -> Duration {
    Duration::from_secs_f64(
        ctx.cfg
            .http_timeout
            .clamp(1.0, SOURCE_HTTP_TIMEOUT_CAP_SECS),
    )
}

// --------------------------------------------------------------------------
// Source trait
// --------------------------------------------------------------------------

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 解析/取链请求。
#[derive(Debug, Clone, Default)]
pub struct ResolveRequest<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub singer: &'a str,
    pub album: &'a str,
    pub quality: quality::Quality,
}

/// 每个源实现这一组能力。默认实现返回 [`ErrorKind::Unsupported`]，
/// 保证 `ALIASES` 里每个 key 都能被注册与调用而不 panic。
pub trait Source: Send + Sync {
    /// 源 key，如 `wy`。
    fn key(&self) -> &'static str;
    /// 展示名，如 `网易云`。
    fn label(&self) -> &'static str;
    /// 是否真的实现了（false = 只登记）。
    fn supported(&self) -> bool {
        true
    }

    fn search<'a>(&'a self, ctx: &'a Ctx, keyword: &'a str, limit: usize)
        -> BoxFut<'a, Result<Vec<Song>>>;

    /// 分页搜索：从第 `offset` 条开始取 `limit` 条。
    ///
    /// 默认实现回落到 [`Source::search`] 拉 `offset + limit` 条后本地切片；
    /// 支持真实分页的源（网易云/酷我/酷狗/咪咕）覆写为带 offset/page 参数的请求。
    fn search_page<'a>(
        &'a self,
        ctx: &'a Ctx,
        keyword: &'a str,
        limit: usize,
        offset: usize,
    ) -> BoxFut<'a, Result<Vec<Song>>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let want = limit.saturating_add(offset);
            let mut songs = self.search(ctx, keyword, want).await?;
            if offset >= songs.len() {
                return Ok(Vec::new());
            }
            songs.drain(..offset);
            songs.truncate(limit);
            Ok(songs)
        })
    }

    fn resolve<'a>(&'a self, ctx: &'a Ctx, req: ResolveRequest<'a>) -> BoxFut<'a, Result<Song>>;

    fn lyric<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _name: &'a str,
        _singer: &'a str,
    ) -> BoxFut<'a, Result<String>> {
        Box::pin(async move {
            Err(SourceError::unsupported(format!(
                "lyric not supported by source"
            )))
        })
    }

    /// 按源内歌曲 id 取歌词（时间轴与**所播的这一版**一致，避免按歌名搜到别的版本）。
    /// 默认返回空串，表示该源没有按 id 取词的能力，由调用方回退到 `lyric(name, singer)`。
    fn lyric_by_id<'a>(&'a self, _ctx: &'a Ctx, _id: &'a str) -> BoxFut<'a, Result<String>> {
        Box::pin(async move { Ok(String::new()) })
    }

    /// 带翻译的歌词（按歌名 + 歌手）。默认回落到 [`Source::lyric`]，翻译为空。
    fn lyric_full<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> BoxFut<'a, Result<LyricText>> {
        Box::pin(async move {
            Ok(LyricText {
                lyric: self.lyric(ctx, name, singer).await?,
                trans: String::new(),
            })
        })
    }

    /// 带翻译的歌词（按源内 id）。默认回落到 [`Source::lyric_by_id`]，翻译为空。
    fn lyric_by_id_full<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
    ) -> BoxFut<'a, Result<LyricText>> {
        Box::pin(async move {
            Ok(LyricText {
                lyric: self.lyric_by_id(ctx, id).await?,
                trans: String::new(),
            })
        })
    }

    /// 只读评论（按源内歌曲 id）。
    ///
    /// 统一收口在 `comments::fetch_comments`（网易云 / QQ 音乐 / 酷我 / 酷狗），
    /// 各源的实现只做委托；咪咕等没有公开评论能力的源沿用这里的默认实现——
    /// 返回空结果且不报错。
    fn comments<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _id: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFut<'a, Result<(Vec<netease::CommentItem>, bool)>> {
        Box::pin(async move { Ok((Vec::new(), false)) })
    }

    fn cover<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _name: &'a str,
        _singer: &'a str,
    ) -> BoxFut<'a, Result<String>> {
        Box::pin(async move { Ok(String::new()) })
    }

    fn playlist_search<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _keyword: &'a str,
        _limit: usize,
    ) -> BoxFut<'a, Result<PlaylistSearch>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "playlist search not supported by source",
            ))
        })
    }

    fn playlist<'a>(&'a self, _ctx: &'a Ctx, _id: &'a str) -> BoxFut<'a, Result<Playlist>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "playlist not supported by source",
            ))
        })
    }

    /// 搜索用户（目前网易云实现）。
    fn search_users<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _keyword: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFut<'a, Result<UserSearchPage>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "user search not supported by source",
            ))
        })
    }

    /// 用户空间歌单列表（目前网易云实现）。
    fn user_playlists<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _uid: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFut<'a, Result<UserPlaylistPage>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "user playlists not supported by source",
            ))
        })
    }

    /// 歌单曲目分页（网易云按 trackIds 切片后分批补详情，其余源默认走整单切片）。
    fn playlist_tracks_page<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _id: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFut<'a, Result<PlaylistTracksPage>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "playlist tracks page not supported by source",
            ))
        })
    }
}

/// 只注册、不实现的小众源：所有能力返回 `Unsupported`。
pub struct UnsupportedSource {
    key: &'static str,
    label: &'static str,
}

impl UnsupportedSource {
    pub fn new(key: &'static str, label: &'static str) -> Self {
        UnsupportedSource { key, label }
    }
}

impl Source for UnsupportedSource {
    fn key(&self) -> &'static str {
        self.key
    }

    fn label(&self) -> &'static str {
        self.label
    }

    fn supported(&self) -> bool {
        false
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _keyword: &'a str,
        _limit: usize,
    ) -> BoxFut<'a, Result<Vec<Song>>> {
        let key = self.key;
        Box::pin(async move {
            Err(SourceError::unsupported(format!(
                "source not implemented: {key}"
            )))
        })
    }

    fn resolve<'a>(&'a self, _ctx: &'a Ctx, _req: ResolveRequest<'a>) -> BoxFut<'a, Result<Song>> {
        let key = self.key;
        Box::pin(async move {
            Err(SourceError::unsupported(format!(
                "source not implemented: {key}"
            )))
        })
    }
}

// --------------------------------------------------------------------------
// 注册表
// --------------------------------------------------------------------------

/// key → 实现。构造时把四家直连接进来，其余 key 挂 [`UnsupportedSource`]。
pub struct Registry {
    by_key: HashMap<&'static str, Arc<dyn Source>>,
    order: Vec<&'static str>,
}

impl Registry {
    /// 生产用：四家直连 + 其余 key 的占位实现。
    pub fn new(ctx: &Ctx) -> Result<Self> {
        let mode = ctx.cfg.proxy();
        let url = ctx.cfg.proxy_url.as_str();
        let allow = |key: &str| http::source_allowed(&ctx.cfg.proxy_sources, key);
        let mut sources: Vec<Arc<dyn Source>> = vec![
            Arc::new(netease::Netease::with_policy(mode, url, allow(KEY_WY))),
            Arc::new(kuwo::Kuwo::with_policy(mode, url, allow(KEY_KW))),
            Arc::new(migu::Migu::with_policy(mode, url, allow(KEY_MG))),
            Arc::new(qs::Qishui::with_policy(mode, url, allow(KEY_QS))),
        ];
        if ctx.cfg.enable_kugou {
            sources.push(Arc::new(kugou::Kugou::with_policy(
                mode,
                url,
                allow(KEY_KG),
            )));
        }
        Ok(Registry::with_sources(sources))
    }

    /// 测试/定制用：显式给一组实现，再把剩下的 key 补成占位。
    pub fn with_sources(sources: Vec<Arc<dyn Source>>) -> Self {
        let mut by_key: HashMap<&'static str, Arc<dyn Source>> = HashMap::new();
        let mut order: Vec<&'static str> = Vec::new();
        for source in sources {
            let key = source.key();
            if by_key.contains_key(key) {
                continue;
            }
            order.push(key);
            by_key.insert(key, source);
        }
        for key in key_order() {
            if by_key.contains_key(key) {
                continue;
            }
            let label = key_label(key);
            order.push(key);
            by_key.insert(key, Arc::new(UnsupportedSource::new(key, label)));
        }
        Registry { by_key, order }
    }

    /// 任意写法 → 实现。
    pub fn get(&self, raw: &str) -> Option<Arc<dyn Source>> {
        let key = normalize_source(raw)?;
        self.by_key.get(key).cloned()
    }

    pub fn get_key(&self, key: &str) -> Option<Arc<dyn Source>> {
        self.by_key.get(key).cloned()
    }

    pub fn is_registered(&self, raw: &str) -> bool {
        self.get(raw).is_some()
    }

    pub fn is_supported(&self, raw: &str) -> bool {
        self.get(raw).map(|s| s.supported()).unwrap_or(false)
    }

    /// 已注册的全部 key（注册顺序）。
    pub fn keys(&self) -> Vec<&'static str> {
        self.order.clone()
    }

    /// 真正实现了的 key。
    pub fn supported(&self) -> Vec<&'static str> {
        self.order
            .iter()
            .copied()
            .filter(|key| self.by_key.get(key).map(|s| s.supported()).unwrap_or(false))
            .collect()
    }
}

/// `/setup/status` 的源能力矩阵。
pub fn setup_status(cfg: &Config, registry: &Registry) -> Value {
    let sources: Vec<Value> = registry
        .keys()
        .into_iter()
        .map(|key| {
            let source = registry.get_key(key);
            let supported = source.as_ref().map(|s| s.supported()).unwrap_or(false);
            serde_json::json!({
                "key": key,
                "label": key_label(key),
                "supported": supported,
            })
        })
        .collect();
    serde_json::json!({
        "ok": true,
        "sources": sources,
        "defaults": default_sources(),
        "supported": registry.supported(),
        "kugou_enabled": cfg.enable_kugou,
        "netease_cookie": !cfg.netease_cookie.trim().is_empty(),
        "download_dir": cfg.download_dir.to_string_lossy(),
        "limits": {
            "limit_default": cfg.limit_default,
            "limit_max": cfg.limit_max,
            "search_budget": cfg.search_budget,
            "playlist_max_tracks": cfg.playlist_max_tracks,
            "probe_min_bytes": cfg.probe_min_bytes,
        },
    })
}

// --------------------------------------------------------------------------
// 工具
// --------------------------------------------------------------------------

/// 32 位十六进制 token（16 字节随机）。
pub fn new_token() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 折叠所有空白为单个空格。
pub fn squeeze_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn size_text(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx + 1 < UNITS.len() {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[idx])
    }
}

/// 预算包一层：超时/取消统一映射成 `ErrorKind::Budget`。
pub async fn within_budget<F, T>(budget: Duration, label: &str, fut: F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    let budget = Budget::new(budget);
    budget::within(&budget, label, fut).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_covers_common_spellings() {
        for raw in ["wy", "WY", "netease", "NeteaseMusicClient", "163", "网易云"] {
            assert_eq!(normalize_source(raw), Some(KEY_WY), "{raw}");
        }
        for raw in ["kw", "kuwo", "KuwoMusicClient", "酷我"] {
            assert_eq!(normalize_source(raw), Some(KEY_KW), "{raw}");
        }
        assert_eq!(normalize_source("KugouMusicClient"), Some(KEY_KG));
        assert_eq!(normalize_source("qq"), Some(KEY_TX));
        assert_eq!(normalize_source("migu"), Some(KEY_MG));
        for raw in ["qs", "QS", "qishui", "soda", "SodaMusic", "汽水", "汽水音乐"] {
            assert_eq!(normalize_source(raw), Some(KEY_QS), "{raw}");
        }
        assert_eq!(alias_of("qs"), "soda");
        assert_eq!(key_label(KEY_QS), "汽水音乐");
        assert_eq!(normalize_source("local"), Some(KEY_LOCAL));
        assert_eq!(normalize_source("nope"), None);
        assert_eq!(normalize_source(""), None);
    }

    #[test]
    fn alias_of_passes_unknown_through() {
        assert_eq!(alias_of("NeteaseMusicClient"), "netease");
        assert_eq!(alias_of(" mystery "), "mystery");
    }

    #[test]
    fn parse_sources_dedups_and_reports_unknown() {
        let (keys, errors) = parse_sources(Some("kw, wy ,kw,zzz"), DEFAULT_KEYS);
        assert_eq!(keys, vec!["kw".to_string(), "wy".to_string()]);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].source, "zzz");
        assert!(errors[0].error.contains("unknown source"));
    }

    #[test]
    fn parse_sources_falls_back_to_defaults() {
        let (keys, errors) = parse_sources(None, &[KEY_WY]);
        assert_eq!(keys, vec!["wy".to_string()]);
        assert!(errors.is_empty());

        let (keys, _) = parse_sources(Some("   "), &[KEY_KW]);
        assert_eq!(keys, vec!["kw".to_string()]);
    }

    #[test]
    fn unsupported_keys_are_listed_once() {
        let keys = unsupported_keys();
        assert!(keys.contains(&"gequbao"));
        assert!(keys.contains(&"xmfwav"));
        let mut sorted = keys.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "不应有重复");
        for key in keys {
            assert!(!SUPPORTED_KEYS.contains(&key));
        }
    }

    #[test]
    fn registry_registers_every_alias_and_marks_unsupported() {
        let registry = Registry::with_sources(vec![]);
        for key in SUPPORTED_KEYS {
            let source = registry.get_key(key).expect(key);
            assert!(!source.supported(), "空注册表里应为占位实现");
        }
        assert!(registry.is_registered("netease"));
        assert!(!registry.is_supported("netease"));
        assert!(registry.is_registered("gequbao"));
        assert!(registry.get("nope").is_none());
        assert!(registry.keys().len() >= SUPPORTED_KEYS.len() + 16);
    }

    #[test]
    fn unsupported_source_errors_are_classified() {
        let src = UnsupportedSource::new("gequbao", "第三方");
        assert_eq!(src.key(), "gequbao");
        assert!(!src.supported());
    }

    #[test]
    fn setup_status_has_source_matrix() {
        let cfg = Config::default();
        let registry = Registry::with_sources(vec![]);
        let status = setup_status(&cfg, &registry);
        assert_eq!(status["ok"], true);
        let sources = status["sources"].as_array().unwrap();
        assert!(sources.iter().any(|s| s["key"] == "wy"));
        assert_eq!(status["kugou_enabled"], true);
        assert_eq!(status["netease_cookie"], false);
    }

    #[test]
    fn tokens_are_unique_and_hex() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn url_encode_handles_cjk_and_spaces() {
        assert_eq!(url_encode("晴天"), "%E6%99%B4%E5%A4%A9");
        assert_eq!(url_encode("a b"), "a%20b");
        assert_eq!(url_encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn clean_field_treats_nullish_as_empty() {
        assert_eq!(clean_field(" NULL "), "");
        assert_eq!(clean_field("None"), "");
        assert_eq!(clean_field(" 周杰伦 "), "周杰伦");
    }

    #[test]
    fn song_item_roundtrip() {
        let song = Song {
            source: KEY_WY.to_string(),
            id: "1".into(),
            name: "晴天".into(),
            singer: "周杰伦".into(),
            duration_s: Some(269),
            ext: ".mp3".into(),
            download_url: "http://x/y.mp3".into(),
            lyric: "[00:00]x".into(),
            ..Default::default()
        };
        assert!(song.has_url());
        assert_eq!(song.duration_text(), "4:29");
        assert_eq!(song.cache_key(), "wy:1");
        let item = Item::from_song(&song);
        assert_eq!(item.duration, "4:29");
        assert_eq!(item.ext, "mp3");
        assert!(item.has_lyric);
        // 对外条目用 Python 的源名，内部 Song 仍留短 key。
        assert_eq!(item.source, "netease");
        assert_eq!(song.source, "wy");
    }

    #[test]
    fn default_sources_filters_unsupported() {
        let keys = default_sources();
        assert!(!keys.is_empty());
        for key in &keys {
            assert!(SUPPORTED_KEYS.contains(&key.as_str()), "{key}");
        }
    }

    #[test]
    fn page_and_skip_aligns_offsets_to_pages() {
        assert_eq!(page_and_skip(20, 0), (1, 0));
        assert_eq!(page_and_skip(20, 20), (2, 0));
        assert_eq!(page_and_skip(20, 35), (2, 15));
        assert_eq!(page_and_skip(100, 250), (3, 50));
        assert_eq!(page_and_skip(0, 5), (6, 0), "want=0 不除零");
    }
}
