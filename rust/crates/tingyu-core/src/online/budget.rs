//! 预算与取消。
//!
//! 两条硬要求，旧版都没有：
//!
//! 1. **每个对外请求都带总预算**：一次搜索/取链有整体 deadline，子步骤只能
//!    在剩余额度内做（[`within_budget`]），额度不够就直接失败，而不是让最后一
//!    步拖到浏览器超时。
//! 2. **取消要传递**：用户关掉页面、切歌、前端 abort，整个任务树一起停
//!    （[`CancelToken`] 是 `Arc<AtomicBool>`，子任务共享同一份）。
//!
//! 这里不自己造 deadline：直接用 `tingyu_sources::budget::Budget`（它已经带
//! `cancel()` / `remaining()`），只补上「取消 + 预算」的合并判定与错误映射，
//! 免得两个 crate 各写一套。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tingyu_sources::budget::within;
pub use tingyu_sources::budget::Budget;

use super::error::{OnlineError, OnlineResult};

/// 可共享的取消信号。克隆出来的都是同一面旗。
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        CancelToken(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// 子任务拿到的句柄（同一个旗）。
    /// 异步等取消。取消不是高频路径，20ms 轮询够用且不引入额外同步原语。
    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    pub fn child(&self) -> CancelToken {
        self.clone()
    }
}

/// 离开作用域即取消。给「请求处理函数」用：handler 提前 return 也不会漏取消。
#[derive(Debug, Default)]
pub struct CancelOnDrop(Option<CancelToken>);

impl CancelOnDrop {
    pub fn new(token: CancelToken) -> Self {
        CancelOnDrop(Some(token))
    }

    pub fn token(&self) -> Option<&CancelToken> {
        self.0.as_ref()
    }

    /// 正常结束：解除守卫，不触发取消。
    pub fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(t) = &self.0 {
            t.cancel();
        }
    }
}

/// 预算 + 取消的合并检查。子步骤开工前调一次。
pub fn ensure_alive(budget: &Budget, token: &CancelToken) -> OnlineResult<()> {
    if token.is_cancelled() {
        return Err(OnlineError::cancelled("请求已取消"));
    }
    if budget.cancelled() {
        return Err(OnlineError::cancelled("请求已取消"));
    }
    if budget.expired() {
        return Err(OnlineError::budget("总预算已用完"));
    }
    Ok(())
}

/// 在预算内跑一个 future；超预算映射成 [`super::error::ErrKind::Budget`]。
pub async fn within_budget<F, T>(budget: &Budget, label: &str, fut: F) -> OnlineResult<T>
where
    F: std::future::Future<Output = tingyu_sources::Result<T>>,
{
    within(budget, label, fut).await.map_err(OnlineError::from)
}

/// 在预算内跑一个返回 [`OnlineResult`] 的 future。
///
/// 与 [`within_budget`] 的区别：这里不碰源层错误，用于本模块自己的 HTTP 调用。
pub async fn within_online<F, T>(budget: &Budget, label: &str, fut: F) -> OnlineResult<T>
where
    F: std::future::Future<Output = OnlineResult<T>>,
{
    if budget.expired() {
        return Err(OnlineError::budget(format!("{label}：总预算已用完")));
    }
    let left = budget.remaining();
    match tokio::time::timeout(left, fut).await {
        Ok(v) => v,
        Err(_) => Err(OnlineError::budget(format!("{label}：超时"))),
    }
}

/// 在「剩余预算」与给定上限里取小者，做一次子请求。
pub async fn within_cap<F, T>(
    budget: &Budget,
    cap: Duration,
    label: &str,
    fut: F,
) -> OnlineResult<T>
where
    F: std::future::Future<Output = OnlineResult<T>>,
{
    let left = budget.remaining();
    let cap = if cap.is_zero() || cap > left { left } else { cap };
    if cap.is_zero() {
        return Err(OnlineError::budget(format!("{label}：没有剩余预算")));
    }
    match tokio::time::timeout(cap, fut).await {
        Ok(v) => v,
        Err(_) => Err(OnlineError::budget(format!("{label}：超时"))),
    }
}

/// 剩余预算（秒，诊断用）。
pub fn remaining_secs(budget: &Budget) -> f64 {
    budget.remaining_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_propagates_to_children() {
        let root = CancelToken::new();
        let a = root.child();
        let b = a.child();
        assert!(!b.is_cancelled());
        root.cancel();
        assert!(a.is_cancelled(), "子句柄共享同一面旗");
        assert!(b.is_cancelled());
    }

    #[test]
    fn guard_cancels_on_drop_and_disarm_prevents_it() {
        let t = CancelToken::new();
        {
            let _g = CancelOnDrop::new(t.clone());
        }
        assert!(t.is_cancelled(), "守卫离开作用域应取消");

        let t2 = CancelToken::new();
        CancelOnDrop::new(t2.clone()).disarm();
        assert!(!t2.is_cancelled(), "disarm 后不取消");
    }

    #[test]
    fn ensure_alive_reports_cancel_then_budget() {
        let token = CancelToken::new();
        let budget = Budget::new(Duration::from_secs(5));
        assert!(ensure_alive(&budget, &token).is_ok());

        token.cancel();
        let err = ensure_alive(&budget, &token).unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Cancelled);
        assert_eq!(err.status(), 499);

        let token = CancelToken::new();
        let expired = Budget::new(Duration::ZERO);
        // 睡一小会儿确保 deadline 已过
        std::thread::sleep(Duration::from_millis(5));
        let err = ensure_alive(&expired, &token).unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Budget);
        assert_eq!(err.status(), 504);
    }

    #[tokio::test]
    async fn within_online_times_out_at_budget() {
        let budget = Budget::new(Duration::from_millis(30));
        let err = within_online(&budget, "probe", async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok::<(), OnlineError>(())
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Budget);
        assert!(err.message().contains("probe"), "{}", err.message());
    }

    #[tokio::test]
    async fn within_online_passes_value_through() {
        let budget = Budget::new(Duration::from_secs(5));
        let v: u8 = within_online(&budget, "ok", async { Ok(9) }).await.unwrap();
        assert_eq!(v, 9);
    }

    #[tokio::test]
    async fn within_cap_uses_smaller_of_cap_and_remaining() {
        let budget = Budget::new(Duration::from_secs(30));
        let started = std::time::Instant::now();
        let err = within_cap(&budget, Duration::from_millis(20), "cap", async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok::<(), OnlineError>(())
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Budget);
        assert!(started.elapsed() < Duration::from_secs(2), "应被 cap 截断");
    }

    #[tokio::test]
    async fn within_cap_rejects_zero_budget() {
        let budget = Budget::new(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(5));
        let err = within_cap(&budget, Duration::from_secs(1), "x", async {
            Ok::<(), OnlineError>(())
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Budget);
    }
}
