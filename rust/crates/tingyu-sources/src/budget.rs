//! 预算与取消传播。
//!
//! 旧版每个源各自 `timeout=25s`，最慢的源决定整次请求的耗时，且用户断开后
//! 后台线程还在跑。这里把「一次请求只有一个总预算」做成类型：所有阶段共享
//! 同一个 [`Budget`]，到点统一 `cancel()`，在飞的 future 被 `abort()` 丢弃。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::{Result, SourceError};

/// 一次请求的总预算（deadline + 取消旗标），`Clone` 后可分发到各并发分支。
#[derive(Debug, Clone)]
pub struct Budget {
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}

impl Budget {
    pub fn new(total: Duration) -> Self {
        Budget {
            deadline: Instant::now() + total,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 从已有 deadline 续用（子阶段想少花一点时用 `Budget::shrink`）。
    pub fn until(deadline: Instant) -> Self {
        Budget {
            deadline,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 共享同一个 deadline 与取消旗标，但最多再花 `cap`。
    pub fn shrink(&self, cap: Duration) -> Budget {
        let capped = Instant::now() + cap;
        let deadline = if capped < self.deadline {
            capped
        } else {
            self.deadline
        };
        Budget {
            deadline,
            cancelled: self.cancelled.clone(),
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// 剩余时间（已过期返回 0）。
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn expired(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.remaining().is_zero()
    }

    /// 取消整棵调用树：所有 `Budget` 克隆立即看到。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// 预算还够不够做一件事（不足 `min` 就别开新跳，避免必然超时）。
    pub fn has(&self, min: Duration) -> bool {
        !self.expired() && self.remaining() >= min
    }

    /// 把剩余时间换算成秒（给日志与响应体用）。
    pub fn remaining_secs(&self) -> f64 {
        self.remaining().as_secs_f64()
    }
}

/// 在预算内跑一个 future：到点返回 `Budget` 错误，已取消则立刻返回。
pub async fn within<F, T>(budget: &Budget, label: &str, fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    if budget.cancelled() {
        return Err(SourceError::budget(format!("{label}: cancelled")));
    }
    let left = budget.remaining();
    if left.is_zero() {
        return Err(SourceError::budget(label));
    }
    match tokio::time::timeout(left, fut).await {
        Ok(result) => result,
        Err(_) => Err(SourceError::budget(label)),
    }
}

/// 与 [`within`] 相同，但给一个更紧的上限（子阶段限时）。
pub async fn within_cap<F, T>(budget: &Budget, cap: Duration, label: &str, fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    let sub = budget.shrink(cap);
    within(&sub, label, fut).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn remaining_shrinks_and_expires() {
        let budget = Budget::new(Duration::from_millis(80));
        let first = budget.remaining();
        assert!(first > Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(90));
        assert!(budget.expired());
        assert_eq!(budget.remaining(), Duration::ZERO);
        assert!(!budget.has(Duration::from_millis(1)));
    }

    #[test]
    fn cancel_propagates_to_clones() {
        let budget = Budget::new(Duration::from_secs(5));
        let child = budget.shrink(Duration::from_secs(2));
        assert!(!child.cancelled());
        budget.cancel();
        assert!(child.cancelled(), "克隆共享取消旗标");
        assert!(child.expired());
    }

    #[test]
    fn shrink_caps_at_parent_deadline() {
        let parent = Budget::new(Duration::from_millis(60));
        let wide = parent.shrink(Duration::from_secs(30));
        assert!(wide.remaining() <= parent.remaining() + Duration::from_millis(5));
        let narrow = parent.shrink(Duration::from_millis(10));
        assert!(narrow.remaining() <= Duration::from_millis(12));
    }

    #[tokio::test]
    async fn within_returns_budget_error_on_timeout() {
        let budget = Budget::new(Duration::from_millis(30));
        let out: Result<()> = within(&budget, "slow", async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            Ok(())
        })
        .await;
        let err = out.unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::Budget);
    }

    #[tokio::test]
    async fn within_short_circuits_when_cancelled() {
        let budget = Budget::new(Duration::from_secs(5));
        budget.cancel();
        let out: Result<u8> = within(&budget, "x", async { Ok(1) }).await;
        assert!(out.is_err());
    }

    #[tokio::test]
    async fn within_cap_is_tighter_than_parent() {
        let budget = Budget::new(Duration::from_secs(5));
        let out: Result<()> = within_cap(&budget, Duration::from_millis(20), "cap", async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(())
        })
        .await;
        assert!(out.is_err());
        assert!(!budget.cancelled(), "子阶段超时不影响父预算");
    }
}
