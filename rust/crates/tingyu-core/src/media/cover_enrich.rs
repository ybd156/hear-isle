//! 批量补封面的并发引擎。
//!
//! ## 旧版的问题
//!
//! 旧版 `cover_backfill` / `cover_enrich` 用固定大小的 worker 池 + 无上限重试：
//! - 同一批里 N 个请求同时打同一个图床，图床按 IP 直接 429；
//! - 失败后 `for { if err == nil break }` 式的重试，一个坏图能卡住整批；
//! - 整批没有总时限，前端只能干等。
//!
//! ## 这里的做法
//!
//! - **并发**：`buffer_unordered(concurrency)`，在途数天然被卡住；
//! - **单 host 限速**：[`HostLimiter`] 预留式发放许可——同一个 host 同时最多
//!   `per_host` 个在途，且相邻两次发放至少隔 `interval_ms`（令牌桶的简化版：
//!   只排队、不攒桶，因为封面补全是突发式的一次性任务，攒桶没有收益）；
//! - **全局预算**：每个 target 有 `budget_ms`（单次尝试），整批有 `total_ms`；
//! - **退避**：第 `n` 次失败后等 `backoff_ms * 2^(n-1)`，且 `attempts` 硬上限 5，
//!   不存在「无界重试」这种状态。
//!
//! 不重试的错误（[`CoverError::retryable`] 为 false，比如图床明确返回 404）
//! 立刻放弃——重试只会浪费预算。

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use futures::stream::{self, StreamExt};

use super::cover::{CoverStore, MIN_COVER_BYTES};
use super::{with_budget, Clock, Sleeper, SystemClock, ThreadSleeper};

/// 默认并发度。
pub const DEFAULT_CONCURRENCY: usize = 4;
/// 默认单 host 在途上限。
pub const DEFAULT_PER_HOST: usize = 2;
/// 默认单 host 发放间隔（毫秒）。
pub const DEFAULT_HOST_INTERVAL_MS: u64 = 200;
/// 默认尝试次数。
pub const DEFAULT_ATTEMPTS: usize = 3;
/// 默认退避基数（毫秒）。
pub const DEFAULT_BACKOFF_MS: u64 = 200;
/// 默认单次尝试预算（毫秒，0 = 不限）。
pub const DEFAULT_BUDGET_MS: u64 = 3_000;
/// 默认整批预算（毫秒，0 = 不限）。
pub const DEFAULT_TOTAL_MS: u64 = 20_000;
/// 尝试次数硬上限：退避是 2 的幂，再多就不是「重试」而是「打图床」。
pub const MAX_ATTEMPTS: usize = 5;

/// 等「在途名额」的硬上限轮数。
///
/// 正常并发下几轮就能拿到；设上限是为了让「名额永远拿不到」变成
/// 有界的失败（返回 `Budget`），而不是把 tokio 线程烧穿。
pub const MAX_WAIT_ROUNDS: u32 = 1_024;

/// 一次补封面的目标（虚拟曲目 / 在线曲目都归一成这个）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoverTarget {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    /// 图片来自哪个 host（限速维度）。默认 `artist_image`。
    pub host: &'static str,
}

impl CoverTarget {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        artist: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration_ms: 0,
            host: "artist_image",
        }
    }

    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = album.into();
        self
    }

    pub fn with_duration_ms(mut self, ms: u64) -> Self {
        self.duration_ms = ms;
        self
    }

    pub fn with_host(mut self, host: &'static str) -> Self {
        self.host = host;
        self
    }
}

/// 抓图失败的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverErrorKind {
    /// 图床明确说没有这张图（404 / 空列表）。不重试。
    NotFound,
    /// 网络/5xx/限流。可重试。
    Network,
    /// 图太大。不重试（重试还是那么大）。
    TooLarge,
}

/// 抓图错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverError {
    pub kind: CoverErrorKind,
    pub message: String,
}

impl CoverError {
    pub fn new(kind: CoverErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(CoverErrorKind::NotFound, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(CoverErrorKind::Network, message)
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(CoverErrorKind::TooLarge, message)
    }

    /// 这个错误值得再试一次吗。
    pub fn retryable(&self) -> bool {
        matches!(self.kind, CoverErrorKind::Network)
    }
}

impl fmt::Display for CoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for CoverError {}

/// 取图：由上层注入（真实实现走 HTTP + Referer，见 `postprocess::referer_for`）。
///
/// `self: Arc<Self>` 是为了让返回的 future 能 `'static` 地塞进 `buffer_unordered`。
pub trait CoverFetcher: Send + Sync {
    fn fetch(
        self: Arc<Self>,
        target: CoverTarget,
    ) -> BoxFuture<'static, Result<Vec<u8>, CoverError>>;
}

/// 一个 target 的结局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverOutcome {
    /// 已入库，附带 key。
    Stored(String),
    /// 图床没有这张图（不重试）。
    NoImage,
    /// 抓到了但太小，没入库。
    TooSmall,
    /// 重试次数用尽。
    Exhausted,
    /// 其他不可重试的错误（超大图 / 存储写失败）。
    Unavailable,
    /// 单次尝试超预算。
    Timeout,
    /// 整批预算用尽。
    Budget,
}

impl CoverOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            CoverOutcome::Stored(_) => "stored",
            CoverOutcome::NoImage => "no_image",
            CoverOutcome::TooSmall => "too_small",
            CoverOutcome::Exhausted => "exhausted",
            CoverOutcome::Unavailable => "unavailable",
            CoverOutcome::Timeout => "timeout",
            CoverOutcome::Budget => "budget",
        }
    }

    pub fn key(&self) -> Option<&str> {
        match self {
            CoverOutcome::Stored(k) => Some(k),
            _ => None,
        }
    }

    pub fn is_stored(&self) -> bool {
        matches!(self, CoverOutcome::Stored(_))
    }
}

/// 单个 target 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichResult {
    pub id: String,
    pub outcome: CoverOutcome,
}

/// 统计（原子计数，`enrich` 返回后读快照）。
#[derive(Debug, Default)]
pub struct EnrichStats {
    requested: AtomicU64,
    stored: AtomicU64,
    fetched: AtomicU64,
    failed: AtomicU64,
    timeouts: AtomicU64,
    too_small: AtomicU64,
    exhausted: AtomicU64,
    budget_exhausted: AtomicU64,
    sleeps: AtomicU64,
}

impl EnrichStats {
    pub fn snapshot(&self) -> EnrichStatsSnapshot {
        EnrichStatsSnapshot {
            requested: self.requested.load(Ordering::SeqCst),
            stored: self.stored.load(Ordering::SeqCst),
            fetched: self.fetched.load(Ordering::SeqCst),
            failed: self.failed.load(Ordering::SeqCst),
            timeouts: self.timeouts.load(Ordering::SeqCst),
            too_small: self.too_small.load(Ordering::SeqCst),
            exhausted: self.exhausted.load(Ordering::SeqCst),
            budget_exhausted: self.budget_exhausted.load(Ordering::SeqCst),
            sleeps: self.sleeps.load(Ordering::SeqCst),
        }
    }

    fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::SeqCst);
    }
}

/// 统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnrichStatsSnapshot {
    pub requested: u64,
    pub stored: u64,
    pub fetched: u64,
    pub failed: u64,
    pub timeouts: u64,
    pub too_small: u64,
    pub exhausted: u64,
    pub budget_exhausted: u64,
    pub sleeps: u64,
}

#[derive(Debug, Default)]
struct HostSlot {
    next_free_ms: u64,
    in_flight: usize,
}

/// 单 host 预留式限速器。
///
/// 为什么不是令牌桶：封面补全是一次性突发任务，桶里攒的令牌会让前 N 个请求
/// 瞬间打出去，正好撞上图床的瞬时限流。预留式（先占位再发）能保证任意窗口内
/// 的发放速率都不超过 `1/interval_ms`。
#[derive(Debug)]
pub struct HostLimiter {
    state: Mutex<HashMap<&'static str, HostSlot>>,
    interval_ms: u64,
    per_host: usize,
}

impl HostLimiter {
    pub fn new(per_host: usize, interval_ms: u64) -> Self {
        Self {
            state: Mutex::new(HashMap::new()),
            interval_ms,
            per_host: per_host.max(1),
        }
    }

    /// 申请一个许可。
    ///
    /// 返回 `(应当开跑的时刻, 是否拿到了名额)`。拿不到名额时**不占用**任何东西，
    /// 调用方应睡到该时刻再申请一次。
    pub fn reserve(&self, host: &'static str, now: u64) -> (u64, bool) {
        let mut map = self.state.lock().unwrap();
        let slot = map.entry(host).or_default();
        if slot.in_flight < self.per_host {
            let at = slot.next_free_ms.max(now);
            slot.in_flight += 1;
            slot.next_free_ms = at.saturating_add(self.interval_ms);
            (at, true)
        } else {
            (slot.next_free_ms.max(now), false)
        }
    }

    /// 归还许可。
    pub fn release(&self, host: &'static str) {
        let mut map = self.state.lock().unwrap();
        if let Some(slot) = map.get_mut(host) {
            slot.in_flight = slot.in_flight.saturating_sub(1);
        }
    }

    pub fn in_flight(&self, host: &'static str) -> usize {
        self.state
            .lock()
            .unwrap()
            .get(host)
            .map(|s| s.in_flight)
            .unwrap_or(0)
    }

    pub fn per_host(&self) -> usize {
        self.per_host
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }
}

/// 许可守卫：`Drop` 时归还在途名额（提前 return 也不会漏）。
struct HostGuard<'a> {
    limiter: &'a HostLimiter,
    host: &'static str,
}

impl Drop for HostGuard<'_> {
    fn drop(&mut self) {
        self.limiter.release(self.host);
    }
}

/// 申请许可的结果。
enum Slot<'a> {
    /// 名额到手；第二个字段是「开跑前还要先等这么多毫秒」（限速间隔）。
    ///
    /// 名额**不归还**：占着名额睡，才是真正的「每 interval 发放一个」。
    /// 早期版本是「归还名额 → 睡 → 重新申请」，在时钟不前进的环境里会退化成
    /// 无限自旋（实测把内存吃爆），改成持槽等待后彻底消除这条路径。
    Ready(HostGuard<'a>, u64),
    /// 还要等这么多毫秒。
    Wait(u64),
}

/// 并发补封面引擎。
pub struct CoverEnricher {
    fetcher: Arc<dyn CoverFetcher>,
    store: Arc<CoverStore>,
    clock: Arc<dyn Clock>,
    sleeper: Arc<dyn Sleeper>,
    limiter: HostLimiter,
    concurrency: usize,
    attempts: usize,
    backoff_ms: u64,
    budget_ms: u64,
    total_ms: u64,
    stats: Arc<EnrichStats>,
}

impl CoverEnricher {
    pub fn new(fetcher: Arc<dyn CoverFetcher>, store: Arc<CoverStore>) -> Self {
        Self {
            fetcher,
            store,
            clock: Arc::new(SystemClock),
            sleeper: Arc::new(ThreadSleeper),
            limiter: HostLimiter::new(DEFAULT_PER_HOST, DEFAULT_HOST_INTERVAL_MS),
            concurrency: DEFAULT_CONCURRENCY,
            attempts: DEFAULT_ATTEMPTS,
            backoff_ms: DEFAULT_BACKOFF_MS,
            budget_ms: DEFAULT_BUDGET_MS,
            total_ms: DEFAULT_TOTAL_MS,
            stats: Arc::new(EnrichStats::default()),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }

    pub fn with_concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    pub fn with_per_host(mut self, n: usize) -> Self {
        let interval = self.limiter.interval_ms;
        self.limiter = HostLimiter::new(n, interval);
        self
    }

    pub fn with_host_interval_ms(mut self, ms: u64) -> Self {
        let per_host = self.limiter.per_host;
        self.limiter = HostLimiter::new(per_host, ms);
        self
    }

    pub fn with_attempts(mut self, n: usize) -> Self {
        self.attempts = n.clamp(1, MAX_ATTEMPTS);
        self
    }

    pub fn with_backoff_ms(mut self, ms: u64) -> Self {
        self.backoff_ms = ms;
        self
    }

    pub fn with_budget_ms(mut self, ms: u64) -> Self {
        self.budget_ms = ms;
        self
    }

    pub fn with_total_ms(mut self, ms: u64) -> Self {
        self.total_ms = ms;
        self
    }

    pub fn stats(&self) -> EnrichStatsSnapshot {
        self.stats.snapshot()
    }

    /// 第 `attempt`（从 1 开始）次失败后的退避时长。
    fn backoff_for(&self, attempt: usize) -> u64 {
        let shift = (attempt.saturating_sub(1)).min(16) as u32;
        self.backoff_ms.saturating_mul(1u64 << shift)
    }

    /// 批量补封面：结果顺序不保证（`buffer_unordered`），需要顺序请按 `id` 自取。
    pub async fn enrich(&self, targets: Vec<CoverTarget>) -> Vec<EnrichResult> {
        let me = self;
        stream::iter(targets)
            .map(|t| async move {
                let id = t.id.clone();
                let outcome = me.enrich_one(t).await;
                EnrichResult { id, outcome }
            })
            .buffer_unordered(self.concurrency)
            .collect()
            .await
    }

    /// 单个 target 的完整流程（含整批预算）。
    pub async fn enrich_one(&self, target: CoverTarget) -> CoverOutcome {
        EnrichStats::bump(&self.stats.requested);
        if self.total_ms == 0 {
            return self.try_target(&target).await;
        }
        let fut = self.try_target(&target);
        match with_budget(fut, self.sleeper.clone(), self.total_ms).await {
            Some(v) => v,
            None => {
                EnrichStats::bump(&self.stats.budget_exhausted);
                CoverOutcome::Budget
            }
        }
    }

    async fn try_target(&self, target: &CoverTarget) -> CoverOutcome {
        let host = target.host;
        let mut last = CoverOutcome::Exhausted;
        for attempt in 1..=self.attempts {
            // 等一个 host 许可：既要有在途名额，也要等到发放时刻
            let mut waited = 0u64;
            let mut rounds = 0u32;
            let (guard, pace) = loop {
                match self.acquire(host) {
                    Slot::Ready(g, w) => break (g, w),
                    Slot::Wait(ms) => {
                        // 等许可本身也可能撞上预算
                        if self.budget_ms > 0 && waited + ms > self.budget_ms {
                            EnrichStats::bump(&self.stats.budget_exhausted);
                            return CoverOutcome::Budget;
                        }
                        // 硬闸：名额全被别的任务占着时，等待必须有上限。
                        // 没有它，一旦调用方忘了释放（或时钟被 clamp 到不动），
                        // 这里会一直自旋。
                        rounds += 1;
                        if rounds > MAX_WAIT_ROUNDS {
                            EnrichStats::bump(&self.stats.budget_exhausted);
                            return CoverOutcome::Budget;
                        }
                        waited += ms;
                        self.sleep(ms).await;
                    }
                }
            };
            if pace > 0 {
                if self.budget_ms > 0 && waited + pace > self.budget_ms {
                    drop(guard);
                    EnrichStats::bump(&self.stats.budget_exhausted);
                    return CoverOutcome::Budget;
                }
                self.sleep(pace).await;
            }
            let fut = self.fetcher.clone().fetch(target.clone());
            let got = with_budget(fut, self.sleeper.clone(), self.budget_ms).await;
            drop(guard);

            match got {
                None => {
                    EnrichStats::bump(&self.stats.timeouts);
                    last = CoverOutcome::Timeout;
                    if attempt < self.attempts {
                        self.sleep(self.backoff_for(attempt)).await;
                    }
                }
                Some(Ok(bytes)) => {
                    EnrichStats::bump(&self.stats.fetched);
                    if bytes.len() < MIN_COVER_BYTES {
                        EnrichStats::bump(&self.stats.too_small);
                        return CoverOutcome::TooSmall;
                    }
                    return match self.store.put(&bytes) {
                        Some(key) => {
                            EnrichStats::bump(&self.stats.stored);
                            CoverOutcome::Stored(key)
                        }
                        None => CoverOutcome::Unavailable,
                    };
                }
                Some(Err(e)) => {
                    EnrichStats::bump(&self.stats.failed);
                    if !e.retryable() {
                        return match e.kind {
                            CoverErrorKind::NotFound => CoverOutcome::NoImage,
                            _ => CoverOutcome::Unavailable,
                        };
                    }
                    last = CoverOutcome::Exhausted;
                    if attempt < self.attempts {
                        self.sleep(self.backoff_for(attempt)).await;
                    }
                }
            }
        }
        // 走完所有尝试仍未成功：统一记一次「尝试用尽」，`last` 保留最后一次
        // 的失败原因（超时 / 网络），调用方既能判终态也能知道为什么。
        EnrichStats::bump(&self.stats.exhausted);
        last
    }

    /// 申请许可：名额到手即 `Ready`，同时给出「还要先等多久」的限速间隔。
    ///
    /// 不在这里睡、也不在这里归还名额：调用方拿到 `(guard, pace)` 后先睡
    /// `pace` 再发请求，守卫在请求结束（或提前返回）时 drop 归还。
    fn acquire(&self, host: &'static str) -> Slot<'_> {
        let now = self.clock.now_ms();
        let (at, immediate) = self.limiter.reserve(host, now);
        if !immediate {
            return Slot::Wait(at.saturating_sub(now).max(1));
        }
        Slot::Ready(
            HostGuard {
                limiter: &self.limiter,
                host,
            },
            at.saturating_sub(now),
        )
    }

    async fn sleep(&self, ms: u64) {
        EnrichStats::bump(&self.stats.sleeps);
        self.sleeper.sleep(ms).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{RecordingSleeper, Sleeper, VirtualClock};
    use futures::FutureExt;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    /// 第一次 poll 返回 Pending 并自唤醒，用来制造「真的在途」的并发窗口。
    struct PendingOnce {
        done: bool,
    }

    impl PendingOnce {
        fn new() -> Self {
            Self { done: false }
        }
    }

    impl Future for PendingOnce {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.done {
                Poll::Ready(())
            } else {
                self.done = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    /// 会推进虚拟时钟的 sleeper：这样「限速等待」在测试里是可推演的。
    struct AdvancingSleeper {
        clock: Arc<VirtualClock>,
        requested: Mutex<Vec<u64>>,
    }

    impl AdvancingSleeper {
        fn new(clock: Arc<VirtualClock>) -> Arc<Self> {
            Arc::new(Self {
                clock,
                requested: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<u64> {
            self.requested.lock().unwrap().clone()
        }
    }

    impl Sleeper for AdvancingSleeper {
        fn sleep(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.requested.lock().unwrap().push(ms);
            self.clock.advance(ms);
            Box::pin(async {})
        }
    }

    struct FakeFetcher {
        calls: AtomicUsize,
        fail_first: usize,
        size: usize,
        pending_once: bool,
        never: bool,
        kind: CoverErrorKind,
        cur: AtomicUsize,
        max: AtomicUsize,
    }

    impl FakeFetcher {
        fn new(size: usize) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                fail_first: 0,
                size,
                pending_once: false,
                never: false,
                kind: CoverErrorKind::Network,
                cur: AtomicUsize::new(0),
                max: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn max_in_flight(&self) -> usize {
            self.max.load(Ordering::SeqCst)
        }
    }

    impl CoverFetcher for FakeFetcher {
        fn fetch(
            self: Arc<Self>,
            _target: CoverTarget,
        ) -> BoxFuture<'static, Result<Vec<u8>, CoverError>> {
            let me = self.clone();
            async move {
                let n = me.calls.fetch_add(1, Ordering::SeqCst) + 1;
                let cur = me.cur.fetch_add(1, Ordering::SeqCst) + 1;
                me.max.fetch_max(cur, Ordering::SeqCst);
                if me.pending_once {
                    PendingOnce::new().await;
                }
                if me.never {
                    // 永不完成：只用来测预算
                    futures::future::pending::<()>().await;
                }
                me.cur.fetch_sub(1, Ordering::SeqCst);
                if n <= me.fail_first {
                    return Err(CoverError::new(me.kind, format!("fail #{n}")));
                }
                // 内容随调用序号变化：每个 target 得到不同的图，便于验证
                // 「8 个 target → 8 份文件」而不是被内容寻址合成 1 份。
                let mut bytes = vec![0x42u8; me.size];
                if bytes.len() >= 4 {
                    bytes[..4].copy_from_slice(&(n as u32).to_le_bytes());
                }
                Ok(bytes)
            }
            .boxed()
        }
    }

    fn store() -> (Arc<CoverStore>, std::path::PathBuf) {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "tingyu-cover-enrich-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let store = Arc::new(CoverStore::open(&dir).unwrap());
        (store, dir)
    }

    fn target(id: &str) -> CoverTarget {
        CoverTarget::new(id, "游京", "DJ筱轩")
    }

    #[test]
    fn host_limiter_caps_in_flight_and_spaces_grants() {
        let lim = HostLimiter::new(2, 200);
        assert_eq!(lim.reserve("h", 0), (0, true));
        // 第二个名额到手，但按间隔要排到 200ms 才发
        assert_eq!(lim.reserve("h", 0), (200, true));
        // 第三个：名额满了
        let (at, ok) = lim.reserve("h", 0);
        assert!(!ok);
        assert_eq!(at, 400);
        assert_eq!(lim.in_flight("h"), 2);
        // 归还一个 → 名额有了，但要等到 next_free（间隔限速仍生效）
        lim.release("h");
        assert_eq!(lim.in_flight("h"), 1);
        let (at, ok) = lim.reserve("h", 0);
        assert!(ok);
        assert_eq!(at, 400);
    }

    #[test]
    fn host_limiter_isolates_hosts() {
        let lim = HostLimiter::new(1, 500);
        assert!(lim.reserve("a", 0).1);
        assert!(!lim.reserve("a", 0).1);
        assert!(lim.reserve("b", 0).1, "不同 host 互不影响");
    }

    #[test]
    fn backoff_is_exponential_and_bounded_by_attempts() {
        let (store, dir) = store();
        let enricher = CoverEnricher::new(FakeFetcher::new(2048), store)
            .with_attempts(99)
            .with_backoff_ms(200)
            .with_sleeper(RecordingSleeper::new())
            .with_host_interval_ms(0);
        assert_eq!(enricher.attempts, MAX_ATTEMPTS);
        assert_eq!(enricher.backoff_for(1), 200);
        assert_eq!(enricher.backoff_for(2), 400);
        assert_eq!(enricher.backoff_for(3), 800);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enrich_stores_cover_and_reports_key() {
        let (store, dir) = store();
        let f = FakeFetcher::new(2048);
        let sleeper = RecordingSleeper::new();
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(sleeper.clone())
            .with_total_ms(0)
            .with_budget_ms(0)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich(vec![target("a")]));
        assert_eq!(out.len(), 1);
        assert!(out[0].outcome.is_stored(), "{:?}", out[0].outcome);
        let key = out[0].outcome.key().unwrap();
        assert!(crate::media::cover::valid_key(key));
        assert_eq!(store.count(), 1);
        assert!(store.path(key).is_some());
        let snap = enricher.stats();
        assert_eq!(snap.requested, 1);
        assert_eq!(snap.stored, 1);
        assert_eq!(snap.fetched, 1);
        assert_eq!(snap.sleeps, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn small_image_is_rejected_without_storing() {
        let (store, dir) = store();
        let enricher = CoverEnricher::new(FakeFetcher::new(10), store.clone())
            .with_sleeper(RecordingSleeper::new())
            .with_total_ms(0)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        assert_eq!(out, CoverOutcome::TooSmall);
        assert_eq!(store.count(), 0);
        assert_eq!(enricher.stats().too_small, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn retries_with_exponential_backoff_then_succeeds() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        Arc::get_mut(&mut f).unwrap().fail_first = 2;
        let sleeper = RecordingSleeper::new();
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(sleeper.clone())
            .with_attempts(3)
            .with_backoff_ms(200)
            .with_total_ms(0)
            .with_budget_ms(0)
            // 本用例只测退避，关掉限速间隔，免得间隔睡眠混进 requests()
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        assert!(out.is_stored(), "{out:?}");
        assert_eq!(f.calls(), 3);
        assert_eq!(sleeper.requests(), vec![200, 400], "指数退避");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gives_up_after_attempts_and_never_loops_forever() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        Arc::get_mut(&mut f).unwrap().fail_first = 99;
        let sleeper = RecordingSleeper::new();
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(sleeper.clone())
            .with_attempts(3)
            .with_total_ms(0)
            .with_budget_ms(0)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        assert_eq!(out, CoverOutcome::Exhausted);
        assert_eq!(f.calls(), 3, "重试次数有硬上限");
        assert_eq!(sleeper.count(), 2, "最后一次失败不再退避");
        assert_eq!(enricher.stats().exhausted, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn not_found_is_not_retried() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        {
            let m = Arc::get_mut(&mut f).unwrap();
            m.fail_first = 99;
            m.kind = CoverErrorKind::NotFound;
        }
        let sleeper = RecordingSleeper::new();
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(sleeper.clone())
            .with_attempts(5)
            .with_total_ms(0)
            .with_budget_ms(0)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        assert_eq!(out, CoverOutcome::NoImage);
        assert_eq!(f.calls(), 1);
        assert_eq!(sleeper.count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn per_attempt_budget_marks_timeout_and_retries() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        Arc::get_mut(&mut f).unwrap().never = true;
        let sleeper = RecordingSleeper::new();
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(sleeper.clone())
            .with_attempts(3)
            .with_budget_ms(500)
            .with_total_ms(0)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        // 最后一次尝试的失败原因是超时：保留原因，同时记一次「尝试用尽」
        assert_eq!(out, CoverOutcome::Timeout);
        let snap = enricher.stats();
        assert_eq!(snap.timeouts, 3);
        assert_eq!(snap.exhausted, 1);
        assert_eq!(f.calls(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn total_budget_caps_the_whole_run() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        Arc::get_mut(&mut f).unwrap().never = true;
        let enricher = CoverEnricher::new(f, store.clone())
            .with_sleeper(RecordingSleeper::new())
            .with_budget_ms(0)
            .with_total_ms(5_000)
            .with_host_interval_ms(0);
        let out = futures::executor::block_on(enricher.enrich_one(target("a")));
        assert_eq!(out, CoverOutcome::Budget);
        assert_eq!(enricher.stats().budget_exhausted, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrency_cap_limits_in_flight_fetches() {
        let (store, dir) = store();
        let mut f = FakeFetcher::new(2048);
        Arc::get_mut(&mut f).unwrap().pending_once = true;
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_sleeper(RecordingSleeper::new())
            .with_concurrency(3)
            .with_per_host(64)
            .with_host_interval_ms(0)
            .with_total_ms(0)
            .with_budget_ms(0);
        let targets: Vec<CoverTarget> = (0..8).map(|i| target(&format!("t{i}"))).collect();
        let out = futures::executor::block_on(enricher.enrich(targets));
        assert_eq!(out.len(), 8);
        assert!(out.iter().all(|r| r.outcome.is_stored()));
        assert_eq!(f.max_in_flight(), 3, "在途数被 buffer_unordered 卡住");
        assert_eq!(store.count(), 8);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn same_host_is_paced_by_interval() {
        let (store, dir) = store();
        let f = FakeFetcher::new(2048);
        let clock = Arc::new(VirtualClock::new(1_000));
        let sleeper = AdvancingSleeper::new(clock.clone());
        let enricher = CoverEnricher::new(f.clone(), store.clone())
            .with_clock(clock.clone())
            .with_sleeper(sleeper.clone())
            .with_concurrency(1)
            .with_per_host(1)
            .with_host_interval_ms(200)
            .with_total_ms(0)
            .with_budget_ms(0);
        let out = futures::executor::block_on(enricher.enrich(vec![
            target("a"),
            target("b"),
            target("c"),
        ]));
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|r| r.outcome.is_stored()));
        // 第一次立刻开跑，之后每次都要等满一个间隔
        assert_eq!(sleeper.requests(), vec![200, 200]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
