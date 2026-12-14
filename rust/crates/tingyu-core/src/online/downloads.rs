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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, Semaphore};

use crate::online::budget::CancelToken;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};

use super::download_meta::{ext_of, unique_path};

/// 队列里最多排这么多任务，超了直接拒绝（防止误操作把磁盘写满）。
pub const DEFAULT_MAX_QUEUE: usize = 200;
/// 默认并发下载数。
pub const DEFAULT_CONCURRENCY: usize = 3;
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
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Queued => "queued",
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
        matches!(self, TaskState::Queued | TaskState::Running)
    }
}

/// 一次下载请求。
#[derive(Debug, Clone, Default)]
pub struct DownloadRequest {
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
    pub running: i32,
    pub done: i32,
    pub failed: i32,
    pub cancelled: i32,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

impl QueueStats {
    pub fn active(&self) -> i32 {
        self.queued + self.running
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
        self.concurrency = n.max(1);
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
    events: broadcast::Sender<DownloadEvent>,
    idle: Arc<tokio::sync::Notify>,
    in_flight: AtomicU64,
}

impl Queue {
    pub fn new(cfg: QueueConfig, downloader: Arc<dyn Downloader>, verify: VerifyFn) -> Arc<Queue> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Queue {
            permits: Arc::new(Semaphore::new(cfg.concurrency.max(1))),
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
            source: req.source.clone(),
            track_id: req.track_id.clone(),
            name: req.name.clone(),
            singer: req.singer.clone(),
            album: req.album.clone(),
            quality: req.quality.clone(),
            state: TaskState::Queued,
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
        // 排队中的直接落终态；进行中的由 run_task 收尾
        if task.snap.state == TaskState::Queued {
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
        // 拿并发额度；拿不到就一直排队（Semaphore 是公平的，FIFO）
        let permit = match self.permits.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => {
                self.finish(&id, TaskState::Failed, "队列已关闭");
                return;
            }
        };

        // 排队期间被取消了就别干了
        let (cancel, req, part, final_path) = {
            let inner = match self.inner.lock() {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            match inner.tasks.get(&id) {
                Some(t) if t.snap.state == TaskState::Queued => {
                    (t.cancel.clone(), t.req.clone(), t.part.clone(), t.final_path.clone())
                }
                _ => {
                    drop(inner);
                    drop(permit);
                    self.settle_idle();
                    return;
                }
            }
        };

        self.update(&id, |s| {
            s.state = TaskState::Running;
            s.started_at = now_secs();
        });

        if req.url.trim().is_empty() {
            self.finish(&id, TaskState::Failed, "没有可用的直链");
            drop(permit);
            self.settle_idle();
            return;
        }

        if let Some(dir) = final_path.parent() {
            if let Err(e) = tokio::fs::create_dir_all(dir).await {
                self.finish(&id, TaskState::Failed, format!("创建目录失败：{e}"));
                drop(permit);
                self.settle_idle();
                return;
            }
        }

        let mut attempt = 0u32;
        let mut verify_fails = 0u32;
        loop {
            attempt += 1;
            self.update(&id, |s| s.attempts = attempt);

            let resume_from = tokio::fs::metadata(&part)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let progress = self.progress_hook(&id);
            let got = self
                .downloader
                .download(
                    &req.url,
                    &req.headers,
                    &part,
                    resume_from,
                    progress,
                    cancel.clone(),
                )
                .await;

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
                            break;
                        }
                        self.update(&id, |s| {
                            s.bytes_done = 0;
                            s.error = format!("校验失败，重新下载：{}", e.message());
                        });
                        continue;
                    }
                    // 改名落位
                    match tokio::fs::rename(&part, &final_path).await {
                        Ok(()) => {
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
                    break;
                }
                Err(e) => {
                    if e.kind() == ErrKind::Cancelled || cancel.is_cancelled() {
                        let _ = tokio::fs::remove_file(&part).await;
                        self.finish(&id, TaskState::Cancelled, "已取消");
                        break;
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
                        break;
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
                            break;
                        }
                    }
                }
            }
        }

        drop(permit);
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
}
