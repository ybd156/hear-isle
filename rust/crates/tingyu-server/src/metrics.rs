//! 进程内运行指标（t127 的 `/api/system/metrics` 数据源）。
//!
//! 三条设计红线：
//!
//! 1. **不挡请求**：全部是 `AtomicU64` 的 `fetch_add`，没有 `Mutex`、没有锁顺序
//!    问题。metrics 本身就是「高 QPS 下还要能读」的东西，用一把全局锁去数请求
//!    等于给每个请求加一次串行点。
//! 2. **不引依赖**：延迟分布用手写 256 桶直方图（`i` 号桶 = `[i, i+1)` 毫秒，
//!    255 号桶 = `≥255ms`），p95 取「累计计数第一次 ≥95% 的那只桶」。
//! 3. **只增不减**：进程启动即归零，没有 reset 接口——重启进程就是重置。
//!
//! 统计口径（写进响应注释，避免看数字的人误解）：
//! - `http.total` / `byStatus`：**已经发出的响应**（含 4xx/5xx），不含还没跑完的。
//! - `p95Ms`：从进中间件到「响应头就绪」的耗时，**不含音频/下载的 body 流式传输**
//!   （`206` 的字节是一个接一个推的，把它算进请求延迟会让 p95 变成「歌有多长」）。

use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;

/// 直方图桶数：`i` 号桶 = `[i, i+1)` 毫秒，最后一只是溢出桶（`≥255ms`）。
pub const BUCKETS: usize = 256;

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);

static HTTP_TOTAL: AtomicU64 = AtomicU64::new(0);
static HTTP_2XX: AtomicU64 = AtomicU64::new(0);
static HTTP_3XX: AtomicU64 = AtomicU64::new(0);
static HTTP_4XX: AtomicU64 = AtomicU64::new(0);
static HTTP_5XX: AtomicU64 = AtomicU64::new(0);
static HTTP_HIST: [AtomicU64; BUCKETS] = [ZERO; BUCKETS];

static ONLINE_SEARCHES: AtomicU64 = AtomicU64::new(0);
static ONLINE_RESOLVES: AtomicU64 = AtomicU64::new(0);
static ONLINE_ERRORS: AtomicU64 = AtomicU64::new(0);

/// axum 中间件：数一次请求 + 记一个延迟样本。
///
/// 挂在 `build_router` 最外层（比压缩/安全头都外），所以看到的是**最终**状态码。
pub async fn record_http(req: Request, next: Next) -> Response {
    let start = std::time::Instant::now();
    let resp = next.run(req).await;
    observe(resp.status().as_u16(), start.elapsed().as_millis() as u64);
    resp
}

/// 记一条 `(状态码, 毫秒)`。拆出来是为了单测能直接喂样本，不用起服务。
pub fn observe(status: u16, ms: u64) {
    HTTP_TOTAL.fetch_add(1, Ordering::Relaxed);
    match status / 100 {
        2 => HTTP_2XX.fetch_add(1, Ordering::Relaxed),
        3 => HTTP_3XX.fetch_add(1, Ordering::Relaxed),
        4 => HTTP_4XX.fetch_add(1, Ordering::Relaxed),
        // 5xx 与「不可能出现却被回出来」的状态（0/1xx/6xx…）都记进 5xx：
        // 少一个桶不会让人误判健康，多出来的桶却会让 `4xx+5xx != total-2xx-3xx`。
        _ => HTTP_5XX.fetch_add(1, Ordering::Relaxed),
    };
    let idx = ms.min(BUCKETS as u64 - 1) as usize;
    HTTP_HIST[idx].fetch_add(1, Ordering::Relaxed);
}

/// 累计计数的 95 分位（毫秒）。没有样本时给 0。
pub fn p95_ms() -> u64 {
    p95_from(&load_hist())
}

fn load_hist() -> [u64; BUCKETS] {
    let mut out = [0u64; BUCKETS];
    for (i, slot) in HTTP_HIST.iter().enumerate() {
        out[i] = slot.load(Ordering::Relaxed);
    }
    out
}

/// 从一份直方图算 p95。单独抽出来是为了能在单测里用固定样本验算法本身。
pub fn p95_from(hist: &[u64; BUCKETS]) -> u64 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0;
    }
    // 向上取整：`total=1` 时目标就是 1，不能让 95% 缩成 0。
    let target = (total * 95).div_ceil(100);
    let mut acc = 0u64;
    for (i, n) in hist.iter().enumerate() {
        acc += *n;
        if acc >= target {
            return i as u64;
        }
    }
    BUCKETS as u64 - 1
}

/// 当前 HTTP 计数快照：`(total, 2xx, 3xx, 4xx, 5xx, p95)`。
pub fn http_snapshot() -> (u64, u64, u64, u64, u64, u64) {
    (
        HTTP_TOTAL.load(Ordering::Relaxed),
        HTTP_2XX.load(Ordering::Relaxed),
        HTTP_3XX.load(Ordering::Relaxed),
        HTTP_4XX.load(Ordering::Relaxed),
        HTTP_5XX.load(Ordering::Relaxed),
        p95_ms(),
    )
}

/// 在线源接口计数快照：`(searches, resolves, errors)`。
pub fn online_snapshot() -> (u64, u64, u64) {
    (
        ONLINE_SEARCHES.load(Ordering::Relaxed),
        ONLINE_RESOLVES.load(Ordering::Relaxed),
        ONLINE_ERRORS.load(Ordering::Relaxed),
    )
}

/// 一次在线搜索（`online.search` / `lx.search` 这类）。
pub fn bump_search() {
    ONLINE_SEARCHES.fetch_add(1, Ordering::Relaxed);
}

/// 一次取链/播放地址解析（`url` / `play` / `resolve`）。
pub fn bump_resolve() {
    ONLINE_RESOLVES.fetch_add(1, Ordering::Relaxed);
}

/// 一次在线操作失败（失败同时也会记进 searches/resolves，两个口径不互斥）。
pub fn bump_online_error() {
    ONLINE_ERRORS.fetch_add(1, Ordering::Relaxed);
}

/// 按 op 名归类：任务书要的是「搜索/取链/失败」三个数，而不是每个 op 一个计数器。
///
/// 用前缀匹配而不是穷举 op 名单：后端还会继续加 op（`charts` / `scrape` /
/// `cover_backfill` …），穷举会随新增 op 静默漏计。
pub fn bump_online_op(op: &str) {
    let op = op.to_ascii_lowercase();
    if op.contains("search") {
        bump_search();
    } else if op.contains("play") || op.contains("url") || op.contains("resolve") {
        bump_resolve();
    }
}

/// 进程常驻内存（RSS，字节）。
///
/// 直接 `extern "system"` 声明 Win32，不引 `windows-sys`：离线 registry 里未必有，
/// 而这里只需要一个函数。非 Windows 返回 0（信噪比优先，不假装有数）。
#[cfg(windows)]
pub fn rss_bytes() -> u64 {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }

    extern "system" {
        fn GetCurrentProcess() -> isize;
        // Win7 起在 kernel32 里以 K32 前缀导出（`GetProcessMemoryInfo` 只是 psapi 别名）。
        fn K32GetProcessMemoryInfo(
            handle: isize,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut c: ProcessMemoryCounters = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok == 0 {
        0
    } else {
        c.WorkingSetSize as u64
    }
}

#[cfg(not(windows))]
pub fn rss_bytes() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 直方图算法本身：每个桶记的是「落在 `[i, i+1)` 毫秒」的样本数，
    /// p95 必须取「累计第一次 ≥95%」的那只桶。
    #[test]
    fn p95_picks_the_bucket_where_cumulative_reaches_95_percent() {
        let mut h = [0u64; BUCKETS];
        assert_eq!(p95_from(&h), 0, "没有样本时 p95=0");

        // 100 个样本：95 个 10ms、5 个 300ms（溢出桶 255）。
        h[10] = 95;
        h[255] = 5;
        assert_eq!(p95_from(&h), 10, "累计到 95 就在 10 号桶");

        // 只要有一个样本越过 95% 线，p95 就跳到那只桶。
        let mut h2 = [0u64; BUCKETS];
        h2[4] = 94;
        h2[200] = 6;
        assert_eq!(p95_from(&h2), 200, "94+6 才过 95%，落在 200");

        // 单个样本：p95 就是它自己（`div_ceil` 不能把 1 缩成 0）。
        let mut h3 = [0u64; BUCKETS];
        h3[7] = 1;
        assert_eq!(p95_from(&h3), 7);
    }

    /// `observe` 的分档：2xx/3xx/4xx 进各自桶，5xx 与异常状态一起进 5xx 桶，
    /// 且 `total` 恒等于四者之和。
    #[test]
    fn observe_fills_status_buckets_and_histogram() {
        let before = http_snapshot();
        observe(200, 3);
        observe(206, 999); // 超上限的延迟要落进溢出桶，不能越界
        observe(304, 1);
        observe(404, 2);
        observe(503, 0);
        let after = http_snapshot();
        assert_eq!(after.0 - before.0, 5, "total 加 5");
        assert_eq!(after.1 - before.1, 2, "200/206 → 2xx");
        assert_eq!(after.2 - before.2, 1, "304 → 3xx");
        assert_eq!(after.3 - before.3, 1, "404 → 4xx");
        assert_eq!(after.4 - before.4, 1, "503 → 5xx");
        assert_eq!(
            after.0 - before.0,
            (after.1 - before.1)
                + (after.2 - before.2)
                + (after.3 - before.3)
                + (after.4 - before.4),
            "四档之和必须等于 total（否则看数字的人会对不上账）"
        );
    }

    /// op 归类：只按语义前缀分，不穷举 op 名单。
    #[test]
    fn online_op_classification() {
        let before = online_snapshot();
        bump_online_op("lx.search");
        bump_online_op("search");
        bump_online_op("lx.play");
        bump_online_op("url");
        bump_online_op("cover_backfill"); // 两类都不算
        let after = online_snapshot();
        assert_eq!(after.0 - before.0, 2, "两个 search 类");
        assert_eq!(after.1 - before.1, 2, "play + url 两个取链类");

        bump_online_error();
        assert_eq!(online_snapshot().2 - before.2, 1, "错误单独计");
    }
}
