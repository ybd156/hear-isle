//! 媒体处理层：封面、歌词、刮削、艺术家/专辑归一、去重、转码策略、下载后补全。
//!
//! 这一层是**重写**，不是 Go 版的逐行移植：数据模型与目录边界都按领域重新划过。
//! 判断依据只有一条——「这个项目原本想解决什么问题」。旧版里那些为了兼容
//! 老数据/老接口而长出来的分支，一律不搬。
//!
//! 目录：
//! - [`cover`] 封面内容寻址存储（key 算法见该文件文档）
//! - [`cover_enrich`] 批量补封面的并发引擎（限速 / 预算 / 退避）
//! - [`cover_backfill`] 在线虚拟曲目的补票任务（进度状态机 + 复用同一引擎）
//! - [`lyric`] LRC 解析（含解析/跳过计数）、质量判定、时间轴重排
//! - [`lyricfetch`] 多源抓词：请求级去重 + 打分 + 命中即停
//! - [`scrape`] 字段刮削：字段白名单、多源优先级、字段合并计划
//! - [`norm`] 艺术家 / 专辑归一（数据驱动规则表）
//! - [`dedupe`] 去重键与质量排序
//! - [`transcode_policy`] 播放/下载格式策略与转码并发上限
//! - [`postprocess`] 下载落盘后的补全计划（标签 / 同名 .lrc / 内嵌封面）
//!
//! 本层不直接发 HTTP、不直接起 ffmpeg：网络与进程由上层注入（[`cover_enrich::CoverFetcher`]
//! 之类），这样并发策略、限速、退避、打分这些**会出错的地方**可以脱离网络单测。

pub mod cover;
pub mod cover_backfill;
pub mod cover_enrich;
pub mod dedupe;
pub mod lyric;
pub mod lyricfetch;
pub mod norm;
pub mod postprocess;
pub mod scrape;
pub mod tags_write;
pub mod transcode_policy;

#[cfg(test)]
mod bench;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 可注入的时钟。
///
/// 限速、预算、退避都要读时间；把它们绑死在 `SystemTime` 上，测试就只能靠
/// `sleep` 等待真实时间，慢且会抖。测试里换成 [`VirtualClock`] 即可断言
/// 「同一个 host 的第二次请求排到了 300ms 之后」这类事实。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// 真实时钟（Unix 毫秒）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// 可手动推进的时钟，给单测用。
#[derive(Debug, Default)]
pub struct VirtualClock {
    now: AtomicU64,
}

impl VirtualClock {
    pub fn new(start_ms: u64) -> Self {
        Self {
            now: AtomicU64::new(start_ms),
        }
    }

    pub fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// 可注入的等待。
///
/// 生产实现 [`ThreadSleeper`] 直接 `thread::sleep`：它只应该在**专用线程**上被
/// 调用（服务端用 tokio 时应换成基于 `tokio::time::sleep` 的实现，见
/// `tingyu-server`）。测试用 [`RecordingSleeper`]：只记录「打算等多久」，
/// 不真的等。
pub trait Sleeper: Send + Sync {
    fn sleep(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// 阻塞式等待（见 [`Sleeper`] 的线程说明）。
#[derive(Debug, Clone, Copy, Default)]
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            if ms > 0 {
                std::thread::sleep(Duration::from_millis(ms));
            }
        })
    }
}

/// 记录式等待：不消耗真实时间，只把请求的毫秒数记下来。
#[derive(Debug, Default)]
pub struct RecordingSleeper {
    requested: std::sync::Mutex<Vec<u64>>,
}

impl RecordingSleeper {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn requests(&self) -> Vec<u64> {
        self.requested.lock().unwrap().clone()
    }

    pub fn total_ms(&self) -> u64 {
        self.requested.lock().unwrap().iter().sum()
    }

    pub fn count(&self) -> usize {
        self.requested.lock().unwrap().len()
    }
}

impl Sleeper for RecordingSleeper {
    fn sleep(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.requested.lock().unwrap().push(ms);
        Box::pin(async {})
    }
}

/// 秒 → 毫秒的保护性换算：负数/NaN/超大都收敛到 `[0, u64::MAX]`。
///
/// 对外暴露：配置里的预算常写成秒（浮点），换算时不能信任输入
/// （`0`/负数/`NaN`/`inf` 都可能来自手改的配置文件）。
pub fn ms_from_secs(secs: f64) -> u64 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let ms = secs * 1000.0;
    if ms >= u64::MAX as f64 {
        u64::MAX
    } else {
        ms as u64
    }
}

/// 给 future 套一个时间预算。
///
/// `ms == 0` 表示**不设预算**（照常跑完）；否则超时返回 `None`。
/// 预算用的是注入的 [`Sleeper`]，所以测试里不会真的等。
pub(crate) async fn with_budget<F, T>(fut: F, sleeper: Arc<dyn Sleeper>, ms: u64) -> Option<T>
where
    F: Future<Output = T>,
{
    if ms == 0 {
        return Some(fut.await);
    }
    let mut fut = std::pin::pin!(fut);
    match futures::future::select(fut.as_mut(), sleeper.sleep(ms)).await {
        futures::future::Either::Left((v, _)) => Some(v),
        // 睡眠先醒：可能是真的超时，也可能只是「虚拟时钟不推进」的测试环境
        // （RecordingSleeper 立刻返回、now 不动）。再 poll 一次——已经就绪就
        // 直接取结果，仍挂起才算超时。这一步不额外睡眠，所以不会改变
        // 各用例对 `sleeper.requests()` 的断言。
        futures::future::Either::Right(_) => match poll_once(fut.as_mut()) {
            Poll::Ready(v) => Some(v),
            Poll::Pending => None,
        },
    }
}

/// 用空 waker 手动 poll 一次。
///
/// 只给 [`with_budget`] 的「睡眠先醒」分支用：这里不等待真实 I/O 唤醒，
/// 而是立刻再看一眼——避免把「一次挂起」误判成超时。
pub(crate) fn poll_once<F: Future>(fut: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    let waker = futures::task::noop_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    fut.poll(&mut cx)
}
