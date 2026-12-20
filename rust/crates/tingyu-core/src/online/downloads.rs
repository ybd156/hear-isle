//! 下载队列：并发、重试、可观测、可取消。
//!
//! # 和旧版的差别
//!
//! 旧版是一个 goroutine 池 + 一个 map，状态只在内存里闪一下，前端要「下载进度」
//! 只能轮询一个总数字。这里：
//!
//! * **每个任务一个明确状态机**：`Queued → Running → Done | Failed | Cancelled`，
//!   任何变更都通过 `broadcast` 发事件，前端订阅即可，不用轮询；
//! * **重试分类**：网络错 / 5xx / IO 重试（指数退避 + 抖动），4xx 直接失败，
//!   校验不过**重下一次**（不是同一个坏文件反复校验）；
//! * **可取消**：每个任务一个 `CancelToken`，取消时连正在进行的 HTTP 一起断；
//! * **断点续传**：先写 `.part`，有残留就带 `Range` 接着下，成功才改名；
//! * **文件名预留**：同名任务在开始前就把最终路径占住，避免两个任务写同一个文件。
//!
//! 传输本身由 [`Downloader`] 负责，队列只做调度。这样单测能注入一个不联网的
//! 假下载器，把状态机、重试、取消全部跑一遍。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch, Semaphore};

use crate::online::budget::CancelToken;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};

use super::download_meta::{ext_of, unique_path};

/// 队列里最多排这么多任务，超了直接拒绝（防止误操作把磁盘写满）。
pub const DEFAULT_MAX_QUEUE: usize = 200;
/// 默认并发下载数。
pub const DEFAULT_CONCURRENCY: usize = 3;
/// 并发上限（再高也吃不满带宽，只会把磁盘/连接数拖垮）。
pub const MAX_CONCURRENCY: usize = 8;
/// 默认最大尝试次数（含首次）。
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
/// 退避基数。
pub const DEFAULT_BACKOFF_BASE: Duration = Duration::from_millis(500);
/// 退避上限。
pub const DEFAULT_BACKOFF_MAX: Duration = Duration::from_secs(8);
/// 未完成文件的临时后缀。
pub const PART_SUFFIX: &str = ".part";

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskState {
    /// 等并发额度（不占 HTTP 连接）。
    Queued,
    /// 全局暂停：流已经断掉，`.part` 留着等恢复（与 `Queued` 的区别是
    /// 前者在等额度、后者在等人按 resume）。
    Paused,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Queued => "pending",
            TaskState::Paused => "paused",
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
        }
    }

    /// 终态：不会再变。
    pub fn is_terminal(self) -> bool {
        matches!(self, TaskState::Done | TaskState::Failed | TaskState::Cancelled)
    }

    /// 是否还占着并发额度。
    pub fn is_active(self) -> bool {
        matches!(self, TaskState::Queued | TaskState::Paused | TaskState::Running)
    }
}

/// 一次下载请求。
#[derive(Debug, Clone, Default)]
pub struct DownloadRequest {
    /// 发起下载的登录用户（HTTP 层注入）；空 = 旧调用方/未归属。
    pub user: String,
    /// 源 key（`wy`/`kw`/… 或 `lx:脚本id`）。
    pub source: String,
    /// 源站曲目 id。
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    /// 直链。空 = 还没取链（队列会在开始前再问一次）。
    pub url: String,
    /// 下载时要带的请求头（Referer / UA / Cookie）。
    pub headers: Vec<(String, String)>,
    /// 期望扩展名（`flac`/`mp3`…），空则由响应 Content-Type 或 URL 推。
    pub ext: String,
    /// 质量标签（展示用）。
    pub quality: String,
    /// 目标目录；空则用队列默认目录。
    pub dest_dir: PathBuf,
    /// 直接指定文件名（不含目录）；空则由曲目信息生成。
    pub file_name: String,
}

impl DownloadRequest {
    pub fn new(source: &str, track_id: &str, name: &str, singer: &str, url: &str) -> Self {
        DownloadRequest {
            source: source.to_string(),
            track_id: track_id.to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            url: url.to_string(),
            ..Default::default()
        }
    }
}

/// 任务快照（对外只读）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub id: String,
    /// 发起下载的登录用户；旧任务/内部调用为空，只对管理员可见。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    pub source: String,
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub quality: String,
    pub state: TaskState,
    pub bytes_done: u64,
    /// 0 = 未知（响应没给 Content-Length）。
    pub bytes_total: u64,
    pub attempts: u32,
    pub error: String,
    /// 最终文件路径（Done 之后才有意义）。
    pub path: String,
    pub created_at: i64,
    pub started_at: i64,
    pub ended_at: i64,
}

impl TaskSnapshot {
    /// 0.0 ~ 1.0；总量未知时返回 None。
    pub fn progress(&self) -> Option<f64> {
        if self.bytes_total == 0 {
            return None;
        }
        Some((self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0))
    }

    /// 0 ~ 100 的整数百分比，直接给前端进度条用。
    ///
    /// 与 [`TaskSnapshot::progress`] 的差别只在两个边界：已完成的任务恒为 100
    /// （最后一次进度回调可能停在 99，不能让它卡住），总量未知时给 0 而不是
    /// `None`（前端拿不到 `Content-Length` 时进度条应显示「不确定」的 0，而不是 NaN）。
    pub fn percent(&self) -> i64 {
        if self.state == TaskState::Done {
            return 100;
        }
        if self.bytes_total == 0 {
            return 0;
        }
        let pct = (self.bytes_done as f64 / self.bytes_total as f64) * 100.0;
        pct.round().clamp(0.0, 100.0) as i64
    }

    pub fn state_str(&self) -> &'static str {
        self.state.as_str()
    }
}

impl Default for TaskState {
    fn default() -> Self {
        TaskState::Queued
    }
}

/// 状态变更事件。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEvent {
    pub id: String,
    pub state: TaskState,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub attempts: u32,
    pub error: String,
    pub path: String,
}

/// 队列汇总。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStats {
    pub queued: i32,
    pub paused: i32,
    pub running: i32,
    pub done: i32,
    pub failed: i32,
    pub cancelled: i32,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

impl QueueStats {
    pub fn active(&self) -> i32 {
        self.queued + self.paused + self.running
    }
}

/// 全局字节令牌桶（下载限速）。
///
/// 只做「按块摊平」这一件事：每个写盘块记一次账，超出额度就 sleep 到该有的
/// 时间点。刻意不用精确到毫秒的令牌数——下载是长流，1 秒粒度完全够用，
/// 而且 sleep 被 pause/取消打断时不会留下负额度。
pub struct RateLimiter {
    kbps: AtomicU32,
    state: Mutex<RateState>,
}

#[derive(Default)]
struct RateState {
    /// 本轮计费窗口的起点（第一次记账时建立）。
    start: Option<tokio::time::Instant>,
    /// 本窗口已记账的字节数。
    bytes: u64,
}

impl RateLimiter {
    pub fn new(kbps: u32) -> Self {
        RateLimiter {
            kbps: AtomicU32::new(kbps),
            state: Mutex::new(RateState::default()),
        }
    }

    pub fn kbps(&self) -> u32 {
        self.kbps.load(Ordering::Relaxed)
    }

    /// 改额度；0 表示不限。改完重置计费窗口（否则新额度会拿旧账惩罚用户）。
    pub fn set_kbps(&self, kbps: u32) {
        self.kbps.store(kbps, Ordering::Relaxed);
        let mut st = match self.state.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        st.start = None;
        st.bytes = 0;
    }

    /// 记 `bytes` 个字节；超出额度就睡到该有的时间点。
    pub async fn throttle(&self, bytes: u64) {
        let kbps = self.kbps.load(Ordering::Relaxed);
        if kbps == 0 || bytes == 0 {
            return;
        }
        let per_sec = u64::from(kbps) * 1024;
        let wait = {
            let mut st = match self.state.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            let now = tokio::time::Instant::now();
            let start = *st.start.get_or_insert(now);
            st.bytes = st.bytes.saturating_add(bytes);
            let elapsed = now.saturating_duration_since(start);
            let expected = Duration::from_secs_f64(st.bytes as f64 / per_sec as f64);
            expected.saturating_sub(elapsed)
        };
        if wait > Duration::ZERO {
            // 单次最多睡 1s：再长的话 pause/取消要等太久才生效。
            tokio::time::sleep(wait.min(Duration::from_secs(1))).await;
        }
    }
}

/// 下载器抽象：把字节落到 `dest`，返回总字节与内容类型。
pub type ProgressFn = Arc<dyn Fn(u64, u64) + Send + Sync>;
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 一次传输的结果。
#[derive(Debug, Clone, Default)]
pub struct FetchOutcome {
    pub bytes: u64,
    pub total: u64,
    pub ctype: String,
}

pub trait Downloader: Send + Sync {
    /// 把 `url` 下到 `dest`。`resume_from` > 0 时表示 `dest` 已有这么多字节。
    fn download<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
        dest: &'a Path,
        resume_from: u64,
        progress: ProgressFn,
        cancel: CancelToken,
    ) -> BoxFut<'a, OnlineResult<FetchOutcome>>;
}

/// 校验钩子：下载完先验，再改名。失败会让任务重下一次。
pub type VerifyFn = Arc<dyn Fn(&Path, &FetchOutcome) -> OnlineResult<()> + Send + Sync>;

/// 队列配置。
#[derive(Debug, Clone)]
pub struct QueueConfig {
    pub concurrency: usize,
    /// 全局限速（KB/s），0 = 不限。
    pub rate_kbps: u32,
    pub max_queue: usize,
    pub max_attempts: u32,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    pub dir: PathBuf,
}

impl Default for QueueConfig {
    fn default() -> Self {
        QueueConfig {
            concurrency: DEFAULT_CONCURRENCY,
            rate_kbps: 0,
            max_queue: DEFAULT_MAX_QUEUE,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            backoff_base: DEFAULT_BACKOFF_BASE,
            backoff_max: DEFAULT_BACKOFF_MAX,
            dir: PathBuf::from("downloads"),
        }
    }
}

impl QueueConfig {
    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    pub fn with_concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.clamp(1, MAX_CONCURRENCY);
        self
    }

    pub fn with_rate_kbps(mut self, kbps: u32) -> Self {
        self.rate_kbps = kbps;
        self
    }
}

/// 内部可变状态。
#[derive(Default)]
struct Inner {
    tasks: BTreeMap<String, Task>,
    /// 已预留的最终路径（防止同名任务互相覆盖）。
    reserved: BTreeSet<PathBuf>,
    seq: u64,
}

struct Task {
    snap: TaskSnapshot,
    req: DownloadRequest,
    cancel: CancelToken,
    part: PathBuf,
    final_path: PathBuf,
    /// 每次校验失败会 +1，用来决定「重下」而不是「重试同一份」。
    #[allow(dead_code)] // 计数保留在任务内部，重下判定用的是局部变量
    verify_fails: u32,
}

/// 下载队列。
pub struct Queue {
    cfg: QueueConfig,
    downloader: Arc<dyn Downloader>,
    verify: VerifyFn,
    /// 用 `Arc` 包一层，好让进度回调跨任务持有（回调里只做很短的加锁）。
    inner: Arc<Mutex<Inner>>,
    permits: Arc<Semaphore>,
    /// 当前并发上限（`set_concurrency` 会改）。
    concurrency: AtomicU64,
    /// 全局暂停开关。
    paused: AtomicBool,
    /// 暂停状态广播：`true` = 暂停。任务在等额度、下载中都用它等待/中断。
    pause_tx: watch::Sender<bool>,
    /// 限速器（与 `HttpDownloader` 共用同一个实例）。
    rate: Mutex<Arc<RateLimiter>>,
    events: broadcast::Sender<DownloadEvent>,
    idle: Arc<tokio::sync::Notify>,
    in_flight: AtomicU64,
}

impl Queue {
    pub fn new(cfg: QueueConfig, downloader: Arc<dyn Downloader>, verify: VerifyFn) -> Arc<Queue> {
        let (events, _) = broadcast::channel(256);
        let (pause_tx, _) = watch::channel(false);
        let concurrency = cfg.concurrency.clamp(1, MAX_CONCURRENCY);
        Arc::new(Queue {
            permits: Arc::new(Semaphore::new(concurrency)),
            concurrency: AtomicU64::new(concurrency as u64),
            paused: AtomicBool::new(false),
            pause_tx,
            rate: Mutex::new(Arc::new(RateLimiter::new(cfg.rate_kbps))),
            cfg,
            downloader,
            verify,
            inner: Arc::new(Mutex::new(Inner::default())),
            events,
            idle: Arc::new(tokio::sync::Notify::new()),
            in_flight: AtomicU64::new(0),
        })
    }

    /// 订阅状态事件。
    pub fn subscribe(&self) -> broadcast::Receiver<DownloadEvent> {
        self.events.subscribe()
    }

    pub fn config(&self) -> &QueueConfig {
        &self.cfg
    }

    /// 当前并发上限。
    pub fn concurrency(&self) -> usize {
        self.concurrency.load(Ordering::SeqCst) as usize
    }

    /// 运行时改并发上限（1..=8）。超出部分等正在跑的任务自然还回额度后再收走，
    /// 不会砍断正在进行的下载。
    pub fn set_concurrency(&self, n: usize) {
        let want = n.clamp(1, MAX_CONCURRENCY);
        let cur = self.concurrency.load(Ordering::SeqCst) as usize;
        if want == cur {
            return;
        }
        self.concurrency.store(want as u64, Ordering::SeqCst);
        if want > cur {
            self.permits.add_permits(want - cur);
            return;
        }
        let sem = self.permits.clone();
        tokio::spawn(async move {
            let mut held = Vec::new();
            for _ in 0..(cur - want) {
                match sem.clone().acquire_owned().await {
                    Ok(p) => held.push(p),
                    Err(_) => break,
                }
            }
            // 有意不放回：这些额度就是从池子里永久拿掉的。
            for p in held {
                p.forget();
            }
        });
    }

    /// 共享同一个限速器（`HttpDownloader` 也要用它，否则只在队列里记账没用）。
    pub fn rate_limiter(&self) -> Arc<RateLimiter> {
        match self.rate.lock() {
            Ok(v) => Arc::clone(&v),
            Err(e) => Arc::clone(&e.into_inner()),
        }
    }

    pub fn install_limiter(&self, limiter: Arc<RateLimiter>) {
        match self.rate.lock() {
            Ok(mut v) => *v = limiter,
            Err(e) => *e.into_inner() = limiter,
        }
    }

    pub fn rate_kbps(&self) -> u32 {
        self.rate_limiter().kbps()
    }

    pub fn set_rate_kbps(&self, kbps: u32) {
        self.rate_limiter().set_kbps(kbps);
    }

    /// 全局是否暂停。
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// 全局暂停：在跑的流会被立刻打断（`.part` 保留），排队的直接标 `paused`。
    /// 返回 true 表示状态真的从「未暂停」翻成「暂停」。
    pub fn pause(&self) -> bool {
        if self.paused.swap(true, Ordering::SeqCst) {
            return false;
        }
        let _ = self.pause_tx.send(true);
        let snaps: Vec<TaskSnapshot> = {
            let mut inner = match self.inner.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            inner
                .tasks
                .values_mut()
                .filter(|t| t.snap.state == TaskState::Queued)
                .map(|t| {
                    t.snap.state = TaskState::Paused;
                    t.snap.clone()
                })
                .collect()
        };
        for s in &snaps {
            self.emit(s);
        }
        true
    }

    /// 全局恢复：`paused` 的任务重新排队，从 `.part` 的续传点接着下。
    pub fn resume(&self) -> bool {
        if !self.paused.swap(false, Ordering::SeqCst) {
            return false;
        }
        let snaps: Vec<TaskSnapshot> = {
            let mut inner = match self.inner.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            inner
                .tasks
                .values_mut()
                .filter(|t| t.snap.state == TaskState::Paused)
                .map(|t| {
                    t.snap.state = TaskState::Queued;
                    t.snap.clone()
                })
                .collect()
        };
        let _ = self.pause_tx.send(false);
        for s in &snaps {
            self.emit(s);
        }
        true
    }

    /// 等到全局不再暂停。
    async fn wait_unpaused(&self) {
        if !self.is_paused() {
            return;
        }
        let mut rx = self.pause_tx.subscribe();
        while *rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// 暂停信号：已经暂停时立刻返回，否则等下一次翻成 `true`。
    async fn pause_signal(&self) {
        let mut rx = self.pause_tx.subscribe();
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// 入队。返回任务 id。
    pub fn enqueue(self: &Arc<Self>, req: DownloadRequest) -> OnlineResult<String> {
        let mut inner = self.lock()?;
        let active = inner.tasks.values().filter(|t| t.snap.state.is_active()).count();
        if active >= self.cfg.max_queue {
            return Err(OnlineError::validation(format!(
                "下载队列已满（{} 个任务在排队或进行中），先等一等",
                self.cfg.max_queue
            )));
        }
        inner.seq += 1;
        let id = format!("dl{}-{}", now_millis(), inner.seq);
        let dir = if req.dest_dir.as_os_str().is_empty() {
            self.cfg.dir.clone()
        } else {
            req.dest_dir.clone()
        };
        let stem = if req.file_name.trim().is_empty() {
            super::download_meta::file_stem(&req.name, &req.singer)
        } else {
            req.file_name.trim().to_string()
        };
        let ext = if req.ext.trim().is_empty() {
            ext_of(&req.url)
        } else {
            req.ext.trim().to_string()
        };
        let final_path = unique_path(&dir, &stem, &ext, &inner.reserved);
        inner.reserved.insert(final_path.clone());
        let part = PathBuf::from(format!("{}{}", final_path.to_string_lossy(), PART_SUFFIX));

        let snap = TaskSnapshot {
            id: id.clone(),
            user: req.user.clone(),
            source: req.source.clone(),
            track_id: req.track_id.clone(),
            name: req.name.clone(),
            singer: req.singer.clone(),
            album: req.album.clone(),
            quality: req.quality.clone(),
            // 全局暂停期间入队的任务不会去抢额度，直接就是 paused，
            // 前端一眼能看出「它在等人按 resume」而不是「卡在排队」。
            state: if self.is_paused() {
                TaskState::Paused
            } else {
                TaskState::Queued
            },
            created_at: now_secs(),
            path: final_path.to_string_lossy().to_string(),
            ..Default::default()
        };
        inner.tasks.insert(
            id.clone(),
            Task {
                snap: snap.clone(),
                req,
                cancel: CancelToken::new(),
                part,
                final_path,
                verify_fails: 0,
            },
        );
        drop(inner);
        self.emit(&snap);
        self.in_flight.fetch_add(1, Ordering::SeqCst);

        let queue = Arc::clone(self);
        let task_id = id.clone();
        tokio::spawn(async move {
            queue.run_task(task_id).await;
        });
        Ok(id)
    }

    /// 取消一个任务。返回是否真的取消到了。
    pub fn cancel(&self, id: &str) -> bool {
        let mut inner = match self.inner.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        let Some(task) = inner.tasks.get_mut(id) else {
            return false;
        };
        if task.snap.state.is_terminal() {
            return false;
        }
        task.cancel.cancel();
        // 排队/暂停中的直接落终态；进行中的由 run_task 收尾
        if matches!(task.snap.state, TaskState::Queued | TaskState::Paused) {
            task.snap.state = TaskState::Cancelled;
            task.snap.ended_at = now_secs();
            task.snap.error = "已取消".to_string();
            let snap = task.snap.clone();
            drop(inner);
            self.emit(&snap);
        }
        true
    }

    /// 取消全部未完成任务。
    pub fn cancel_all(&self) -> usize {
        let ids: Vec<String> = {
            let inner = match self.inner.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            inner
                .tasks
                .iter()
                .filter(|(_, t)| t.snap.state.is_active())
                .map(|(id, _)| id.clone())
                .collect()
        };
        ids.iter().filter(|id| self.cancel(id)).count()
    }

    /// 全部任务快照（按入队顺序）。
    pub fn tasks(&self) -> Vec<TaskSnapshot> {
        let inner = match self.inner.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        let mut out: Vec<TaskSnapshot> = inner.tasks.values().map(|t| t.snap.clone()).collect();
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.id.cmp(&b.id))
        });
        out
    }

    pub fn task(&self, id: &str) -> Option<TaskSnapshot> {
        let inner = match self.inner.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        inner.tasks.get(id).map(|t| t.snap.clone())
    }

    pub fn stats(&self) -> QueueStats {
        let inner = match self.inner.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        let mut s = QueueStats::default();
        for t in inner.tasks.values() {
            match t.snap.state {
                TaskState::Queued => s.queued += 1,
                TaskState::Paused => s.paused += 1,
                TaskState::Running => s.running += 1,
                TaskState::Done => s.done += 1,
                TaskState::Failed => s.failed += 1,
                TaskState::Cancelled => s.cancelled += 1,
            }
            if t.snap.state == TaskState::Done {
                s.bytes_done += t.snap.bytes_done;
                s.bytes_total += t.snap.bytes_total.max(t.snap.bytes_done);
            }
        }
        s
    }

    /// 清掉所有终态任务（前端「清空已完成」）。
    pub fn clear_finished(&self) -> usize {
        let mut inner = match self.inner.lock() {
            Ok(v) => v,
            Err(e) => e.into_inner(),
        };
        let ids: Vec<String> = inner
            .tasks
            .iter()
            .filter(|(_, t)| t.snap.state.is_terminal())
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            if let Some(t) = inner.tasks.remove(id) {
                inner.reserved.remove(&t.final_path);
            }
        }
        ids.len()
    }

    /// 等到队列空闲（测试与优雅关闭用）。超时返回 false。
    pub async fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.stats().active() == 0 {
                return true;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let _ = tokio::time::timeout_at(deadline, self.idle.notified()).await;
        }
    }

    fn lock(&self) -> OnlineResult<std::sync::MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| OnlineError::internal("下载队列锁被毒化"))
    }

    fn emit(&self, snap: &TaskSnapshot) {
        // 没人订阅不算错
        let _ = self.events.send(DownloadEvent {
            id: snap.id.clone(),
            state: snap.state,
            bytes_done: snap.bytes_done,
            bytes_total: snap.bytes_total,
            attempts: snap.attempts,
            error: snap.error.clone(),
            path: snap.path.clone(),
        });
    }

    /// 改状态并发事件。
    fn update<F>(&self, id: &str, f: F)
    where
        F: FnOnce(&mut TaskSnapshot),
    {
        let snap = {
            let mut inner = match self.inner.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            let Some(task) = inner.tasks.get_mut(id) else {
                return;
            };
            f(&mut task.snap);
            task.snap.clone()
        };
        self.emit(&snap);
    }

    async fn run_task(self: Arc<Self>, id: String) {
        // 外层是「全局闸门」：每次进循环都先确认没被暂停、再抢一个并发额度。
        // 暂停恢复后会重新走一遍，续传点由 `.part` 的长度决定。
        'gate: loop {
            self.wait_unpaused().await;

            // 拿并发额度；拿不到就一直排队（Semaphore 是公平的，FIFO）
            let permit = match self.permits.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => {
                    self.finish(&id, TaskState::Failed, "队列已关闭");
                    break 'gate;
                }
            };
            // 抢额度期间可能刚好被暂停：额度还回去，回到闸门重新等
            if self.is_paused() {
                drop(permit);
                continue 'gate;
            }

            // 排队期间被取消（或已终止）就别干了
            let (cancel, req, part, mut final_path) = {
                let inner = match self.inner.lock() {
                    Ok(v) => v,
                    Err(e) => e.into_inner(),
                };
                match inner.tasks.get(&id) {
                    Some(t) if matches!(t.snap.state, TaskState::Queued | TaskState::Paused) => {
                        (t.cancel.clone(), t.req.clone(), t.part.clone(), t.final_path.clone())
                    }
                    _ => {
                        drop(inner);
                        drop(permit);
                        break 'gate;
                    }
                }
            };

            self.update(&id, |s| {
                s.state = TaskState::Running;
                if s.started_at == 0 {
                    s.started_at = now_secs();
                }
            });

            if req.url.trim().is_empty() {
                self.finish(&id, TaskState::Failed, "没有可用的直链");
                drop(permit);
                break 'gate;
            }

            if let Some(dir) = final_path.parent() {
                if let Err(e) = tokio::fs::create_dir_all(dir).await {
                    self.finish(&id, TaskState::Failed, format!("创建目录失败：{e}"));
                    drop(permit);
                    break 'gate;
                }
            }

            let mut attempt = 0u32;
            let mut verify_fails = 0u32;
            'attempt: loop {
                attempt += 1;
                self.update(&id, |s| s.attempts = attempt);

                let resume_from = tokio::fs::metadata(&part)
                    .await
                    .map(|m| m.len())
                    .unwrap_or(0);
                let progress = self.progress_hook(&id);
                // 暂停 = 真的把这个 future 丢掉（连接随之关掉），`.part` 里已写的
                // 字节留在盘上，恢复时靠 `resume_from` 续传。
                let got = tokio::select! {
                    r = self.downloader.download(
                        &req.url,
                        &req.headers,
                        &part,
                        resume_from,
                        progress,
                        cancel.clone(),
                    ) => Some(r),
                    _ = self.pause_signal() => None,
                };

                let Some(got) = got else {
                    self.update(&id, |s| s.state = TaskState::Paused);
                    drop(permit);
                    continue 'gate;
                };

                match got {
                Ok(outcome) => {
                    // 校验：不通过就当「这份文件坏了」，重下（不是重试同一份）
                    let verdict = (self.verify)(&part, &outcome);
                    if let Err(e) = verdict {
                        verify_fails += 1;
                        let _ = tokio::fs::remove_file(&part).await;
                        if verify_fails >= self.cfg.max_attempts {
                            self.finish(
                                &id,
                                TaskState::Failed,
                                format!("校验失败：{}", e.message()),
                            );
                            break 'attempt;
                        }
                        self.update(&id, |s| {
                            s.bytes_done = 0;
                            s.error = format!("校验失败，重新下载：{}", e.message());
                        });
                        continue 'attempt;
                    }
                    // 改名落位
                    match tokio::fs::rename(&part, &final_path).await {
                        Ok(()) => {
                            // 收尾：纠正与内容不符的扩展名 + 把平台给的歌名/歌手/专辑
                            // 补进文件标签（只补文件里缺的字段），失败不影响下载结果。
                            final_path = postprocess_download(&req, &final_path);
                            self.update(&id, |s| {
                                s.bytes_done = outcome.bytes;
                                s.bytes_total = outcome.total.max(outcome.bytes);
                                s.path = final_path.to_string_lossy().to_string();
                                s.error.clear();
                            });
                            self.finish(&id, TaskState::Done, "");
                        }
                        Err(e) => {
                            self.finish(&id, TaskState::Failed, format!("写入文件失败：{e}"));
                        }
                    }
                    break 'attempt;
                }
                Err(e) => {
                    if e.kind() == ErrKind::Cancelled || cancel.is_cancelled() {
                        let _ = tokio::fs::remove_file(&part).await;
                        self.finish(&id, TaskState::Cancelled, "已取消");
                        break 'attempt;
                    }
                    let retryable = retryable(&e);
                    let last = attempt >= self.cfg.max_attempts;
                    if !retryable || last {
                        let _ = tokio::fs::remove_file(&part).await;
                        let msg = if retryable && last {
                            format!("重试 {} 次仍失败：{}", attempt, e.message())
                        } else {
                            e.message().to_string()
                        };
                        self.finish(&id, TaskState::Failed, msg);
                        break 'attempt;
                    }
                    let wait = self.backoff(attempt);
                    self.update(&id, |s| {
                        s.error = format!(
                            "第 {} 次失败，{}ms 后重试：{}",
                            attempt,
                            wait.as_millis(),
                            e.message()
                        );
                    });
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = cancel.cancelled() => {
                            let _ = tokio::fs::remove_file(&part).await;
                            self.finish(&id, TaskState::Cancelled, "已取消");
                            break 'attempt;
                        }
                    }
                }
            }
            }

            drop(permit);
            break 'gate;
        }

        self.settle_idle();
    }

    fn progress_hook(&self, id: &str) -> ProgressFn {
        let queue = Arc::clone(&self.inner);
        let events = self.events.clone();
        let task_id = id.to_string();
        Arc::new(move |done: u64, total: u64| {
            let Ok(mut inner) = queue.lock() else {
                return;
            };
            let Some(task) = inner.tasks.get_mut(&task_id) else {
                return;
            };
            // 进度事件太密会淹掉前端：只在跨过 256KB 或总量变化时发
            let step = 256 * 1024;
            let changed = done / step != task.snap.bytes_done / step || total != task.snap.bytes_total;
            task.snap.bytes_done = done;
            if total > 0 {
                task.snap.bytes_total = total;
            }
            if changed {
                let snap = task.snap.clone();
                drop(inner);
                let _ = events.send(DownloadEvent {
                    id: snap.id,
                    state: snap.state,
                    bytes_done: snap.bytes_done,
                    bytes_total: snap.bytes_total,
                    attempts: snap.attempts,
                    error: snap.error,
                    path: snap.path,
                });
            }
        })
    }

    fn backoff(&self, attempt: u32) -> Duration {
        let base = self.cfg.backoff_base.as_millis() as u64;
        let exp = base.saturating_mul(1u64 << attempt.min(6));
        let capped = exp.min(self.cfg.backoff_max.as_millis() as u64);
        // 抖动：用时钟纳秒取 0..25%，避免同一批任务同时重试
        let jitter = (now_millis() as u64 % (capped / 4 + 1).max(1)) as u64;
        Duration::from_millis(capped + jitter)
    }

    fn finish(&self, id: &str, state: TaskState, error: impl Into<String>) {
        let error = error.into();
        self.update(id, |s| {
            s.state = state;
            s.ended_at = now_secs();
            if !error.is_empty() {
                s.error = error;
            }
        });
    }

    fn settle_idle(&self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.idle.notify_waiters();
    }
}

/// 这个错值不值得重试。
///
/// 关键判断：4xx 是「服务端明确拒绝」（403 防盗链、404 资源没了），重试只会
/// 白等；5xx 和网络抖动是暂时的。预算错也算可重试——下一轮会有新预算。
pub fn retryable(e: &OnlineError) -> bool {
    match e.kind() {
        ErrKind::Network | ErrKind::Http5xx | ErrKind::Budget | ErrKind::Io => true,
        _ => false,
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 下载完成后的收尾（同步、尽力而为）：
/// 1. 按文件头魔数纠正扩展名 —— 源站/CDN 经常把 flac/ogg 标成 `.mp3`，只信 URL
///    扩展名会让扫描器按错格式解析、时长/码率/采样率全成 0（列表显示 0:00 和空白）；
/// 2. 把平台给的歌名/歌手/专辑补进文件标签，只补文件里缺的字段，已有标签不覆盖。
/// 任何一步出错都只记日志，不影响下载成功落盘。
fn postprocess_download(req: &DownloadRequest, final_path: &Path) -> PathBuf {
    let mut path = final_path.to_path_buf();

    // ── 1. 扩展名对齐真实格式 ────────────────────────────────────────────
    if let Some(actual) = crate::meta::sniff_format(&path) {
        let want = match actual {
            "aac" => "m4a",
            other => other,
        };
        let cur_ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if cur_ext != want {
            let corrected = path.with_extension(want);
            let target = if corrected.exists() {
                let dir = path.parent().unwrap_or_else(|| Path::new("."));
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "track".to_string());
                unique_path(dir, &stem, want, &BTreeSet::new())
            } else {
                corrected
            };
            match std::fs::rename(&path, &target) {
                Ok(()) => {
                    tracing::debug!(
                        "[download] 扩展名按真实格式纠正：{} → {}",
                        path.display(),
                        target.display()
                    );
                    path = target;
                }
                Err(e) => {
                    tracing::debug!(
                        "[download] 扩展名纠正改名为 {} 失败，保持原名：{e}",
                        target.display()
                    );
                }
            }
        }
    }

    // ── 2. 补标签（只补缺的字段）────────────────────────────────────────
    if crate::media::tags_write::is_writable(&path) {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let parsed = crate::meta::parse_audio(&path, &ext).ok();
        let (title, artist, album) = match &parsed {
            Some(m) => (
                if m.title.trim().is_empty() { req.name.clone() } else { String::new() },
                if m.artist.trim().is_empty() { req.singer.clone() } else { String::new() },
                if m.album.trim().is_empty() { req.album.clone() } else { String::new() },
            ),
            None => (req.name.clone(), req.singer.clone(), req.album.clone()),
        };
        let values = crate::media::tags_write::TagValues {
            title: title.trim().to_string(),
            artist: artist.trim().to_string(),
            album: album.trim().to_string(),
            ..Default::default()
        };
        if !values.is_empty() {
            let r = crate::media::tags_write::write_tags(&path, &values);
            if !r.ok {
                tracing::debug!(
                    "[download] 补标签失败（不影响播放）：{} ({})",
                    path.display(),
                    r.error
                );
            }
        }
    }

    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    /// 可编程的假下载器：按脚本给出「失败/成功」序列。
    struct FakeDownloader {
        /// 每个任务的调用序列：true=成功，false=网络错
        plan: Mutex<Vec<bool>>,
        calls: AtomicU32,
        bytes: u64,
        ctype: String,
        hang: bool,
    }

    impl FakeDownloader {
        fn new(plan: Vec<bool>) -> Arc<FakeDownloader> {
            Arc::new(FakeDownloader {
                plan: Mutex::new(plan),
                calls: AtomicU32::new(0),
                bytes: 4096,
                ctype: "audio/flac".to_string(),
                hang: false,
            })
        }

        fn hanging() -> Arc<FakeDownloader> {
            Arc::new(FakeDownloader {
                plan: Mutex::new(vec![]),
                calls: AtomicU32::new(0),
                bytes: 0,
                ctype: String::new(),
                hang: true,
            })
        }
    }

    impl Downloader for FakeDownloader {
        fn download<'a>(
            &'a self,
            _url: &'a str,
            _headers: &'a [(String, String)],
            dest: &'a Path,
            _resume_from: u64,
            progress: ProgressFn,
            cancel: CancelToken,
        ) -> BoxFut<'a, OnlineResult<FetchOutcome>> {
            let n = self.calls.fetch_add(1, AtomicOrdering::SeqCst);
            Box::pin(async move {
                if self.hang {
                    // 一直等，直到被取消
                    cancel.cancelled().await;
                    return Err(OnlineError::cancelled("下载已取消"));
                }
                let ok = self
                    .plan
                    .lock()
                    .ok()
                    .and_then(|p| p.get(n as usize).copied())
                    .unwrap_or(true);
                if !ok {
                    return Err(OnlineError::network("连接被重置"));
                }
                progress(self.bytes / 2, self.bytes);
                if let Some(dir) = dest.parent() {
                    let _ = tokio::fs::create_dir_all(dir).await;
                }
                tokio::fs::write(dest, vec![0u8; self.bytes as usize])
                    .await
                    .map_err(|e| OnlineError::internal(e.to_string()))?;
                progress(self.bytes, self.bytes);
                Ok(FetchOutcome {
                    bytes: self.bytes,
                    total: self.bytes,
                    ctype: self.ctype.clone(),
                })
            })
        }
    }

    fn ok_verify() -> VerifyFn {
        Arc::new(|_p: &Path, _o: &FetchOutcome| Ok(()))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-dl-{}-{}-{}",
            tag,
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn req() -> DownloadRequest {
        DownloadRequest::new("wy", "42", "同花顺", "某某", "https://a.test/x.flac")
    }

    #[tokio::test]
    async fn successful_download_moves_to_final_path() {
        let dir = temp_dir("ok");
        let dl = FakeDownloader::new(vec![true]);
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl.clone(), ok_verify());
        let id = q.enqueue(req()).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Done);
        assert_eq!(snap.bytes_done, 4096);
        assert_eq!(snap.progress(), Some(1.0));
        assert!(Path::new(&snap.path).exists(), "最终文件应该存在：{}", snap.path);
        assert!(!dir.join(format!("x.flac{PART_SUFFIX}")).exists(), ".part 应被改名");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn network_error_retries_then_succeeds() {
        let dir = temp_dir("retry");
        let dl = FakeDownloader::new(vec![false, false, true]);
        let q = Queue::new(
            QueueConfig {
                backoff_base: Duration::from_millis(1),
                backoff_max: Duration::from_millis(2),
                ..QueueConfig::default().with_dir(&dir)
            },
            dl.clone(),
            ok_verify(),
        );
        let id = q.enqueue(req()).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Done, "第三次应该成功");
        assert_eq!(snap.attempts, 3);
        assert_eq!(dl.calls.load(AtomicOrdering::SeqCst), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let dir = temp_dir("giveup");
        let dl = FakeDownloader::new(vec![false, false, false, false]);
        let q = Queue::new(
            QueueConfig {
                max_attempts: 3,
                backoff_base: Duration::from_millis(1),
                backoff_max: Duration::from_millis(2),
                ..QueueConfig::default().with_dir(&dir)
            },
            dl,
            ok_verify(),
        );
        let id = q.enqueue(req()).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Failed);
        assert_eq!(snap.attempts, 3);
        assert!(snap.error.contains("重试 3 次仍失败"), "{}", snap.error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn verify_failure_redownloads_and_can_succeed() {
        let dir = temp_dir("verify");
        let dl = FakeDownloader::new(vec![true, true]);
        let calls = AtomicU32::new(0);
        let verify: VerifyFn = Arc::new(move |_p: &Path, _o: &FetchOutcome| {
            let n = calls.fetch_add(1, AtomicOrdering::SeqCst);
            if n == 0 {
                Err(OnlineError::validation("不是音频"))
            } else {
                Ok(())
            }
        });
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl, verify);
        let id = q.enqueue(req()).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Done, "校验失败应重下并成功");
        assert_eq!(snap.attempts, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn verify_failure_gives_up_after_max_attempts() {
        let dir = temp_dir("verify-bad");
        let dl = FakeDownloader::new(vec![true, true, true, true]);
        let verify: VerifyFn = Arc::new(|_p: &Path, _o: &FetchOutcome| {
            Err(OnlineError::validation("不是音频"))
        });
        let q = Queue::new(
            QueueConfig {
                max_attempts: 2,
                ..QueueConfig::default().with_dir(&dir)
            },
            dl,
            verify,
        );
        let id = q.enqueue(req()).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Failed);
        assert!(snap.error.contains("校验失败"), "{}", snap.error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancel_running_task_stops_it() {
        let dir = temp_dir("cancel");
        let dl = FakeDownloader::hanging();
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl, ok_verify());
        let id = q.enqueue(req()).expect("enqueue");
        // 等它真的跑起来
        for _ in 0..100 {
            if q.task(&id).map(|s| s.state) == Some(TaskState::Running) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(q.cancel(&id));
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn queue_limit_rejects_extra_work() {
        let dir = temp_dir("limit");
        let dl = FakeDownloader::hanging();
        let q = Queue::new(
            QueueConfig {
                max_queue: 1,
                concurrency: 1,
                ..QueueConfig::default().with_dir(&dir)
            },
            dl,
            ok_verify(),
        );
        let first = q.enqueue(req()).expect("first");
        let err = q.enqueue(req()).unwrap_err();
        assert!(err.message().contains("队列已满"), "{err}");
        q.cancel(&first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn same_name_gets_distinct_paths() {
        let dir = temp_dir("dup");
        let dl = FakeDownloader::new(vec![true, true]);
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl, ok_verify());
        let a = q.enqueue(req()).expect("a");
        let b = q.enqueue(req()).expect("b");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let pa = q.task(&a).unwrap().path;
        let pb = q.task(&b).unwrap().path;
        assert_ne!(pa, pb, "同名任务不能互相覆盖");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn empty_url_fails_fast() {
        let dir = temp_dir("nourl");
        let dl = FakeDownloader::new(vec![true]);
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl.clone(), ok_verify());
        let mut r = req();
        r.url.clear();
        let id = q.enqueue(r).expect("enqueue");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Failed);
        assert!(snap.error.contains("没有可用的直链"));
        assert_eq!(dl.calls.load(AtomicOrdering::SeqCst), 0, "不该发起传输");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn events_are_broadcast() {
        let dir = temp_dir("events");
        let dl = FakeDownloader::new(vec![true]);
        let q = Queue::new(QueueConfig::default().with_dir(&dir), dl, ok_verify());
        let mut rx = q.subscribe();
        let _id = q.enqueue(req()).expect("enqueue");
        let mut seen = Vec::new();
        while let Ok(ev) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
            let Ok(ev) = ev else { break };
            let last = ev.state;
            seen.push(ev.state);
            if last == TaskState::Done {
                break;
            }
        }
        assert!(seen.contains(&TaskState::Queued));
        assert!(seen.contains(&TaskState::Running));
        assert_eq!(seen.last(), Some(&TaskState::Done));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_classification() {
        assert!(retryable(&OnlineError::network("x")));
        assert!(retryable(&OnlineError::http_status(503, "x")));
        assert!(!retryable(&OnlineError::http_status(403, "x")));
        assert!(!retryable(&OnlineError::validation("x")));
        assert!(!retryable(&OnlineError::not_found("x")));
    }

    /// `/api/downloads` 的 `percent` 字段：整数、0-100、边界不外溢。
    #[test]
    fn percent_is_int_in_range() {
        let mut snap = TaskSnapshot::default();
        assert_eq!(snap.percent(), 0, "总量未知给 0，不能是 NaN/None");

        snap.bytes_total = 1000;
        snap.bytes_done = 0;
        assert_eq!(snap.percent(), 0);
        snap.bytes_done = 333;
        assert_eq!(snap.percent(), 33);
        snap.bytes_done = 999;
        assert_eq!(snap.percent(), 100, "四舍五入但不超过 100");
        snap.bytes_done = 5000;
        assert_eq!(snap.percent(), 100, "超出总量也钳到 100");

        // 已完成的最后一次进度回调可能停在 99，任务行必须显示 100。
        snap.bytes_done = 990;
        snap.state = TaskState::Done;
        assert_eq!(snap.percent(), 100);

        // 失败/取消的原样反映已传输比例，方便前端区分「失败前下了多少」。
        snap.state = TaskState::Failed;
        snap.bytes_done = 250;
        assert_eq!(snap.percent(), 25);
    }

    #[test]
    fn stats_and_clear_finished() {
        let dir = temp_dir("stats");
        let dl = FakeDownloader::new(vec![true]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let q = Queue::new(QueueConfig::default().with_dir(&dir), dl, ok_verify());
            let id = q.enqueue(req()).expect("enqueue");
            assert!(q.wait_idle(Duration::from_secs(5)).await);
            let s = q.stats();
            assert_eq!(s.done, 1);
            assert_eq!(s.active(), 0);
            assert!(s.bytes_done > 0);
            assert_eq!(q.tasks().len(), 1);
            assert_eq!(q.clear_finished(), 1);
            assert!(q.task(&id).is_none());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// t17：队列任务快照要带发起人（HTTP 层据此做按用户过滤），
    /// 未归属的旧任务序列化时不写 `user` 字段。
    #[tokio::test]
    async fn task_snapshot_carries_request_user() {
        let dir = temp_dir("user");
        let q = Queue::new(
            QueueConfig::default().with_dir(&dir),
            FakeDownloader::new(vec![true]),
            ok_verify(),
        );
        let mut r = req();
        r.user = "alice".into();
        let id = q.enqueue(r).expect("enqueue");
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.user, "alice");
        let v = serde_json::to_value(&snap).unwrap();
        assert_eq!(v["user"], serde_json::json!("alice"));
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let _ = std::fs::remove_dir_all(&dir);

        let legacy = TaskSnapshot::default();
        let v = serde_json::to_value(&legacy).unwrap();
        assert!(v.get("user").is_none(), "空归属不落字段，旧前端无感");
    }

    /// 边写边等的假下载器：用来观察「同时在跑几个」和「暂停有没有真的断流」。
    /// `resume_from` 会被记账，方便断言恢复后是续传而不是从头下。
    struct SlowDownloader {
        chunk: u64,
        chunks: u64,
        gap: Duration,
        max_resume: AtomicU64,
        /// 每块写完歇一下，模拟真实网络的分块到达。
        calls: AtomicU32,
    }

    impl SlowDownloader {
        fn new(chunk: u64, chunks: u64, gap_ms: u64) -> Arc<SlowDownloader> {
            Arc::new(SlowDownloader {
                chunk,
                chunks,
                gap: Duration::from_millis(gap_ms),
                max_resume: AtomicU64::new(0),
                calls: AtomicU32::new(0),
            })
        }
    }

    impl Downloader for SlowDownloader {
        fn download<'a>(
            &'a self,
            _url: &'a str,
            _headers: &'a [(String, String)],
            dest: &'a Path,
            resume_from: u64,
            progress: ProgressFn,
            cancel: CancelToken,
        ) -> BoxFut<'a, OnlineResult<FetchOutcome>> {
            self.calls.fetch_add(1, AtomicOrdering::SeqCst);
            self.max_resume.fetch_max(resume_from, AtomicOrdering::SeqCst);
            Box::pin(async move {
                let total = self.chunk * self.chunks;
                let mut done = resume_from;
                for _ in (resume_from / self.chunk)..self.chunks {
                    if cancel.is_cancelled() {
                        return Err(OnlineError::cancelled("下载已取消"));
                    }
                    let mut f = tokio::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(dest)
                        .await
                        .map_err(|e| OnlineError::internal(e.to_string()))?;
                    tokio::io::AsyncWriteExt::write_all(&mut f, &vec![7u8; self.chunk as usize])
                        .await
                        .map_err(|e| OnlineError::internal(e.to_string()))?;
                    tokio::io::AsyncWriteExt::flush(&mut f)
                        .await
                        .map_err(|e| OnlineError::internal(e.to_string()))?;
                    done += self.chunk;
                    progress(done, total);
                    // 这一觉就是「暂停能插进来的窗口」：future 被丢掉时连接也就断了。
                    tokio::time::sleep(self.gap).await;
                }
                Ok(FetchOutcome {
                    bytes: done,
                    total,
                    ctype: "audio/flac".into(),
                })
            })
        }
    }

    #[tokio::test]
    async fn concurrency_gate_never_runs_more_than_the_limit() {
        let dir = temp_dir("gate");
        let dl = SlowDownloader::new(8, 6, 15);
        let q = Queue::new(
            QueueConfig::default().with_dir(&dir).with_concurrency(3),
            dl,
            ok_verify(),
        );
        for _ in 0..8 {
            q.enqueue(req()).expect("enqueue");
        }
        let mut peak = 0;
        for _ in 0..40 {
            let s = q.stats();
            assert!(s.running <= 3, "同时在跑 {} 个，超过并发上限 3", s.running);
            peak = peak.max(s.running);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(peak >= 2, "并发 3 却从没跑过 2 个，闸门可能根本没放开");
        assert!(q.wait_idle(Duration::from_secs(20)).await);
        assert_eq!(q.stats().done, 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pause_stops_streams_and_resume_continues_from_part() {
        let dir = temp_dir("pause");
        // 20 块 × 4KB、每块 20ms：整个任务约 400ms，够中途按暂停。
        let dl = SlowDownloader::new(4096, 20, 20);
        let q = Queue::new(
            QueueConfig::default().with_dir(&dir).with_concurrency(2),
            dl.clone(),
            ok_verify(),
        );
        let id = q.enqueue(req()).expect("enqueue");
        let part = PathBuf::from(format!("{}{}", q.task(&id).unwrap().path, PART_SUFFIX));

        // 等它真的开始写
        for _ in 0..50 {
            if tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(q.pause(), "第一次 pause 应返回 true");
        assert!(q.is_paused());
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(q.stats().running, 0, "暂停后 running 必须归零");
        assert_eq!(q.task(&id).unwrap().state, TaskState::Paused);

        let size1 = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        assert!(size1 > 0, "暂停前应已收到字节");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let size2 = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        assert_eq!(size1, size2, ".part 在暂停期间不能继续增长");

        assert!(q.resume(), "第一次 resume 应返回 true");
        assert!(q.wait_idle(Duration::from_secs(20)).await);
        let snap = q.task(&id).expect("task");
        assert_eq!(snap.state, TaskState::Done, "err={}", snap.error);
        assert_eq!(snap.bytes_done, 4096 * 20, "最终字节数应与不暂停一致");
        assert!(
            dl.max_resume.load(AtomicOrdering::SeqCst) > 0,
            "恢复后必须带 Range 续传，不能从头下"
        );
        assert!(!part.exists(), "完成后 .part 应被改名");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真机验收（默认忽略）：用真 HTTP 下载跑三件事 —— 并发闸门、暂停/恢复
    /// 续传、全局限速。靠 `TINGYU_DL_URL` 指一个能按字节服的地址（本地静态
    /// 服务就够），不联网也能复现。
    ///
    /// ```text
    /// TINGYU_DL_URL=http://127.0.0.1:8111/big.bin \
    ///   cargo test -p tingyu-core --offline --lib -- --ignored live_gate_acceptance --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "真机验收：需要 TINGYU_DL_URL 指向一个可下载的大文件"]
    async fn live_gate_acceptance() {
        let Ok(url) = std::env::var("TINGYU_DL_URL") else {
            eprintln!("跳过：没有 TINGYU_DL_URL");
            return;
        };
        let dir = temp_dir("live");
        let sha = |p: PathBuf| -> String {
            let bytes = std::fs::read(&p).unwrap_or_default();
            crate::infra::sha256::sha256(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let build = |tag: &str, kbps: u32| {
            let limiter = Arc::new(RateLimiter::new(kbps));
            let dl: Arc<dyn Downloader> = Arc::new(
                crate::online::HttpDownloader::new(reqwest::Client::new())
                    .with_limiter(limiter.clone()),
            );
            let q = Queue::new(
                QueueConfig::default()
                    .with_dir(dir.join(tag))
                    .with_concurrency(3)
                    .with_rate_kbps(kbps),
                dl,
                ok_verify(),
            );
            q.install_limiter(limiter);
            q
        };

        // ① 并发闸门：6 个任务，同时 running 不能超过 3
        // 本地静态服务太快，不限速的话 5MB 几十毫秒就完了，采样看不到并发；
        // 用 256 KB/s 把每个任务拉长到 ~20s，才能真的观察「同时几个在跑」。
        let q = build("gate", 256);
        let ids: Vec<String> = (0..6)
            .map(|i| {
                let mut r = DownloadRequest::new("wy", &format!("{i}"), &format!("t{i}"), "x", &url);
                r.file_name = format!("t{i}");
                q.enqueue(r).expect("enqueue")
            })
            .collect();
        let mut peak = 0;
        let mut samples = Vec::new();
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let s = q.stats();
            peak = peak.max(s.running);
            samples.push(format!(
                "running={} pending={} paused={} done={}",
                s.running, s.queued, s.paused, s.done
            ));
        }
        eprintln!("并发采样: {}", samples.join(" | "));
        assert!(peak <= 3, "同时 running 峰值 {peak} > 3");
        assert!(q.wait_idle(Duration::from_secs(600)).await);
        let first_sha = sha(PathBuf::from(&q.task(&ids[0]).unwrap().path));
        eprintln!("未暂停基准 sha256 = {first_sha}");

        // ② 暂停/恢复：中途 pause，.part 不再增长；resume 后 sha 与基准一致
        let q2 = build("pause", 256);
        let id = q2
            .enqueue(DownloadRequest::new("wy", "p", "p", "x", &url))
            .expect("enqueue");
        let part = PathBuf::from(format!("{}{}", q2.task(&id).unwrap().path, PART_SUFFIX));
        for _ in 0..400 {
            if tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        q2.pause();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let a = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let b = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        eprintln!("暂停采样: running={} part={a} → {b}", q2.stats().running);
        assert_eq!(q2.stats().running, 0, "暂停后 running 必须归零");
        assert_eq!(a, b, "暂停期间 .part 不能继续增长");
        q2.resume();
        assert!(q2.wait_idle(Duration::from_secs(600)).await);
        let snap = q2.task(&id).unwrap();
        let paused_sha = sha(PathBuf::from(&snap.path));
        eprintln!("暂停恢复 sha256 = {paused_sha}（state={}）", snap.state_str());
        assert_eq!(snap.state, TaskState::Done);
        assert_eq!(first_sha, paused_sha, "暂停恢复后的文件必须与基准逐字节一致");

        // ③ 限速：512 KB/s，5 MiB 应约 10s
        let total = std::fs::metadata(Path::new(&snap.path)).map(|m| m.len()).unwrap_or(0);
        let q3 = build("rate", 512);
        let t0 = std::time::Instant::now();
        let id3 = q3
            .enqueue(DownloadRequest::new("wy", "r", "r", "x", &url))
            .expect("enqueue");
        assert!(q3.wait_idle(Duration::from_secs(900)).await);
        let took = t0.elapsed();
        let got = q3.task(&id3).map(|t| t.bytes_done).unwrap_or(0);
        eprintln!(
            "限速采样: {} 字节用时 {:.2}s（{:.0} KB/s）",
            got,
            took.as_secs_f64(),
            got as f64 / 1024.0 / took.as_secs_f64()
        );
        assert!(got >= total, "限速下载字节数应不少于基准文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn post_tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-dl-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 回归：源站把 flac 标成 .mp3 下载下来，收尾要按内容纠正扩展名并补标签，
    /// 这样扫库解析出的时长/码率/采样率/格式才完整。
    #[test]
    fn postprocess_fixes_mislabeled_ext_and_fills_missing_tags() {
        let dir = post_tmp("post-mislabeled");
        let path = dir.join("晴天.mp3");
        std::fs::write(&path, include_bytes!("../media/testdata/tone.flac")).unwrap();

        let mut req = DownloadRequest::new(
            "netease",
            "1",
            "晴天",
            "周杰伦",
            "https://example.test/a.mp3",
        );
        req.album = "叶惠美".to_string();
        let out = postprocess_download(&req, &path);

        assert_eq!(
            out.extension().and_then(|e| e.to_str()),
            Some("flac"),
            "扩展名应按真实内容纠正"
        );
        assert!(!path.exists(), "旧 .mp3 路径应已改名");
        let m = crate::meta::parse_audio(&out, "flac").unwrap();
        assert_eq!(m.format, "flac");
        assert!(m.sample_rate > 0);
        assert!(m.bitrate > 0);
        assert_eq!(m.title, "晴天", "缺的标题应补进标签");
        assert_eq!(m.artist, "周杰伦");
        assert_eq!(m.album, "叶惠美");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文件里已有标签时只补缺的字段，不覆盖原有标题/歌手/专辑。
    #[test]
    fn postprocess_keeps_existing_tags() {
        let dir = post_tmp("post-keep");
        let path = dir.join("song.flac");
        std::fs::write(&path, include_bytes!("../media/testdata/tone.flac")).unwrap();
        let w = crate::media::tags_write::write_tags(
            &path,
            &crate::media::tags_write::TagValues {
                title: "原曲名".into(),
                artist: "原唱".into(),
                album: "原专辑".into(),
                ..Default::default()
            },
        );
        assert!(w.ok, "预置标签失败：{}", w.error);

        let mut req = DownloadRequest::new("netease", "2", "平台名", "平台歌手", "https://example.test/b");
        req.album = "平台专辑".to_string();
        let out = postprocess_download(&req, &path);

        let m = crate::meta::parse_audio(&out, "flac").unwrap();
        assert_eq!(m.title, "原曲名");
        assert_eq!(m.artist, "原唱");
        assert_eq!(m.album, "原专辑");
        assert!(m.sample_rate > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
