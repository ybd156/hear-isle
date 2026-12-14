//! 错误模型：分类 + 重试策略。
//!
//! 旧版（Python）只有 `ApiError(status, message)` 一种形状，调用方只能靠
//! 字符串猜「该不该重试」。这里把**可重试性**做成一等公民：
//!
//! | kind            | 可重试 | 说明 |
//! |-----------------|--------|------|
//! | `Network`       | ✅     | 连接失败、超时、TLS 抖动 |
//! | `Upstream(5xx)` | ✅     | 源站故障 / 限流（429 也算） |
//! | `Upstream(4xx)` | ❌     | 请求本身不对，重试只会更糟 |
//! | `Parse`         | ❌     | 响应结构变了，重试结果一样 |
//! | `Budget`        | ❌     | 本地预算耗尽，重试会挤占别的请求 |
//! | `NotFound`      | ❌     | 源站明确说没有 |
//! | `Unsupported`   | ❌     | 该源没有这个能力 |
//! | `Io`            | ✅     | 本地磁盘抖动 |
//! | `Validation`    | ⚠️ 一次 | 下回来的文件不合格 → 重下一次 |

use std::fmt;
use std::time::Duration;

/// 错误分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Network,
    Upstream(u16),
    Parse,
    Budget,
    NotFound,
    Unsupported,
    Io,
    Validation,
    Config,
}

impl ErrorKind {
    /// 网络类 / 5xx / 429 / 磁盘类可以重试；4xx、解析、预算、没有资源都不重试。
    pub fn retryable(self) -> bool {
        match self {
            ErrorKind::Network | ErrorKind::Io => true,
            ErrorKind::Upstream(status) => status >= 500 || status == 429,
            _ => false,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Network => "network",
            ErrorKind::Upstream(_) => "upstream",
            ErrorKind::Parse => "parse",
            ErrorKind::Budget => "budget",
            ErrorKind::NotFound => "not_found",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::Io => "io",
            ErrorKind::Validation => "validation",
            ErrorKind::Config => "config",
        }
    }
}

/// 统一的源错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    kind: ErrorKind,
    message: String,
}

impl SourceError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        SourceError {
            kind,
            message: message.into(),
        }
    }

    /// 按 HTTP 状态码构造：4xx/5xx 自动归类到 `Upstream`。
    pub fn api(status: u16, message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Upstream(status), message)
    }

    pub fn http(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Network, message)
    }

    pub fn parse(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Parse, message)
    }

    pub fn budget(label: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Budget, label)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::NotFound, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Unsupported, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Io, message)
    }

    pub fn validation(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Validation, message)
    }

    pub fn config(message: impl Into<String>) -> Self {
        SourceError::new(ErrorKind::Config, message)
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn retryable(&self) -> bool {
        self.kind.retryable()
    }

    /// 给 HTTP 层用的状态码。
    pub fn status(&self) -> u16 {
        match self.kind {
            ErrorKind::Network => 502,
            ErrorKind::Upstream(status) => status,
            ErrorKind::Parse => 502,
            ErrorKind::Budget => 504,
            ErrorKind::NotFound => 404,
            ErrorKind::Unsupported => 400,
            ErrorKind::Io => 500,
            ErrorKind::Validation => 400,
            ErrorKind::Config => 500,
        }
    }
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ErrorKind::Upstream(status) => write!(f, "upstream {status}: {}", self.message),
            other => write!(f, "{}: {}", other.as_str(), self.message),
        }
    }
}

impl std::error::Error for SourceError {}

impl From<reqwest::Error> for SourceError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            SourceError::new(ErrorKind::Network, format!("timeout: {err}"))
        } else if err.is_connect() {
            SourceError::new(ErrorKind::Network, format!("connect: {err}"))
        } else if let Some(status) = err.status() {
            SourceError::api(status.as_u16(), err.to_string())
        } else if err.is_decode() {
            SourceError::parse(err.to_string())
        } else {
            SourceError::new(ErrorKind::Network, err.to_string())
        }
    }
}

impl From<std::io::Error> for SourceError {
    fn from(err: std::io::Error) -> Self {
        SourceError::io(err.to_string())
    }
}

impl From<serde_json::Error> for SourceError {
    fn from(err: serde_json::Error) -> Self {
        SourceError::parse(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, SourceError>;

// ------------------------------------------------------------------ 重试

/// 重试策略：指数退避 + 上限。
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_ms: u64,
    pub max_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: 3,
            base_ms: 200,
            max_ms: 3_000,
        }
    }
}

impl RetryPolicy {
    pub fn none() -> Self {
        RetryPolicy {
            max_attempts: 1,
            ..Default::default()
        }
    }

    /// 第 `attempt` 次失败后该等多久（attempt 从 1 开始）。
    ///
    /// 纯指数在源站限流时会把一批请求同时放回来，所以叠一点确定性抖动：
    /// 抖动只依赖 attempt，不依赖随机数，方便测试复现。
    pub fn delay(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(16);
        let base = self.base_ms.saturating_mul(1u64 << shift);
        let capped = base.min(self.max_ms.max(1));
        let jitter = (capped / 10).saturating_mul(attempt as u64 % 3);
        Duration::from_millis(capped.saturating_add(jitter))
    }
}

/// 按策略重试一个异步操作；只重试 `retryable()` 的错误。
///
/// 用 `FnMut() -> Fut` 而不是 `for<'a> FnMut() -> BoxFut<'a, _>`：后者要求
/// 返回类型里的生命周期出现在入参中，Rust 不接受；前者每次调用产生同一个
/// future 类型，闭包捕获的借用也能正常传递。
pub async fn retry<F, Fut, T>(policy: RetryPolicy, label: &str, mut op: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    retry_with(policy, label, |err: &SourceError| err.retryable(), &mut op).await
}

/// 同上，但重试判据可自定义（下载校验失败要重下，但解析失败不必）。
pub async fn retry_with<F, Fut, T, P>(
    policy: RetryPolicy,
    label: &str,
    should_retry: P,
    mut op: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
    P: Fn(&SourceError) -> bool,
{
    let max = policy.max_attempts.max(1);
    let mut attempt: u32 = 1;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if attempt >= max || !should_retry(&err) {
                    return Err(err);
                }
                let delay = policy.delay(attempt);
                tracing::warn!(
                    "{} 第 {}/{} 次失败（{}），{}ms 后重试",
                    label,
                    attempt,
                    max,
                    err,
                    delay.as_millis()
                );
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping() {
        assert_eq!(SourceError::api(502, "x").status(), 502);
        assert_eq!(SourceError::api(404, "x").status(), 404);
        assert_eq!(SourceError::http("x").status(), 502);
        assert_eq!(SourceError::parse("x").status(), 502);
        assert_eq!(SourceError::budget("x").status(), 504);
        assert_eq!(SourceError::unsupported("x").status(), 400);
        assert_eq!(SourceError::validation("x").status(), 400);
        assert_eq!(SourceError::config("x").status(), 500);
    }

    #[test]
    fn retryable_classification() {
        assert!(SourceError::http("x").retryable());
        assert!(SourceError::api(500, "x").retryable());
        assert!(SourceError::api(503, "x").retryable());
        assert!(SourceError::api(429, "x").retryable());
        assert!(SourceError::io("x").retryable());

        assert!(!SourceError::api(400, "x").retryable());
        assert!(!SourceError::api(404, "x").retryable());
        assert!(!SourceError::parse("x").retryable());
        assert!(!SourceError::budget("x").retryable());
        assert!(!SourceError::not_found("x").retryable());
        assert!(!SourceError::unsupported("x").retryable());
        assert!(!SourceError::validation("x").retryable());
    }

    #[test]
    fn display_shape() {
        assert_eq!(SourceError::api(502, "boom").to_string(), "upstream 502: boom");
        assert_eq!(SourceError::parse("bad").to_string(), "parse: bad");
        assert_eq!(SourceError::budget("search").to_string(), "budget: search");
    }

    #[test]
    fn backoff_grows_and_caps() {
        let policy = RetryPolicy {
            max_attempts: 6,
            base_ms: 100,
            max_ms: 1_000,
        };
        let d1 = policy.delay(1).as_millis();
        let d2 = policy.delay(2).as_millis();
        let d3 = policy.delay(3).as_millis();
        assert!(d1 >= 100 && d1 < 200, "d1={d1}");
        assert!(d2 >= 200, "d2={d2}");
        assert!(d3 >= 400, "d3={d3}");
        // 上限约束：不超过 max_ms + 抖动
        for attempt in 1..=10 {
            let d = policy.delay(attempt).as_millis();
            assert!(d <= 1_100 + 300, "attempt {attempt} -> {d}");
        }
        // 第 0 次/第 1 次不 panic
        assert!(policy.delay(0).as_millis() >= 100);
    }

    #[tokio::test]
    async fn retry_stops_on_non_retryable() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = AtomicU32::new(0);
        let out: Result<()> = retry(RetryPolicy::default(), "t", || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(SourceError::api(400, "nope"))
                } else {
                    Ok(())
                }
            })
        })
        .await;
        assert!(out.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "4xx 不重试");
    }

    #[tokio::test]
    async fn retry_recovers_after_5xx() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = AtomicU32::new(0);
        let policy = RetryPolicy {
            max_attempts: 3,
            base_ms: 1,
            max_ms: 5,
        };
        let out: Result<u32> = retry(policy, "t", || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n < 2 {
                    Err(SourceError::api(503, "busy"))
                } else {
                    Ok(7)
                }
            })
        })
        .await;
        assert_eq!(out.unwrap(), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn retry_with_handles_validation_once() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = AtomicU32::new(0);
        let policy = RetryPolicy {
            max_attempts: 2,
            base_ms: 1,
            max_ms: 2,
        };
        let out: Result<u32> = retry_with(policy, "dl", |err| err.kind() == ErrorKind::Validation, || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(SourceError::validation("short file"))
                } else {
                    Ok(1)
                }
            })
        })
        .await;
        assert_eq!(out.unwrap(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
