//! 在线源体系的统一错误。
//!
//! 与 `tingyu_sources::SourceError` 的关系：源层负责「这一次请求为什么失败」，
//! 这里负责「上层该怎么处置」。两者分开的好处是重试策略只有一处定义
//! （[`ErrKind::retryable`]），下载队列、取链编排、搜索聚合都读同一个判据，
//! 不会出现「搜索在重试、下载不重试」这种各写一套的漂移。

use std::fmt;

use tingyu_sources::{ErrorKind, SourceError};

/// 错误分类。可重试性由 [`ErrKind::retryable`] 统一裁决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrKind {
    /// 本地预算（总超时）用尽。重试只会挤占别的请求。
    Budget,
    /// 调用方主动取消。
    Cancelled,
    /// 连接失败 / TLS 抖动 / 超时。
    Network,
    /// 4xx：请求本身不对，重试只会更糟。
    Http4xx,
    /// 5xx 与 429：源站故障或限流。
    Http5xx,
    /// 响应结构变了，重试结果一样。
    Parse,
    /// 文件不合格（校验失败）——**重下一次**，不是原样重试。
    Validation,
    /// 该源没有这个能力。
    Unsupported,
    /// 源站明确说没有。
    NotFound,
    /// 本地磁盘抖动。
    Io,
    /// 配置不对（缺 key、路径非法），重试无意义。
    Config,
    /// 兜底。
    Internal,
}

impl ErrKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrKind::Budget => "budget",
            ErrKind::Cancelled => "cancelled",
            ErrKind::Network => "network",
            ErrKind::Http4xx => "http_4xx",
            ErrKind::Http5xx => "http_5xx",
            ErrKind::Parse => "parse",
            ErrKind::Validation => "validation",
            ErrKind::Unsupported => "unsupported",
            ErrKind::NotFound => "not_found",
            ErrKind::Io => "io",
            ErrKind::Config => "config",
            ErrKind::Internal => "internal",
        }
    }

    /// 网络错 / 5xx / 429 / 磁盘错可重试；4xx、解析、预算、取消都不重试。
    ///
    /// 校验失败（[`ErrKind::Validation`]）刻意**不**算可重试：它的处置是
    /// 「重新下载一次」（见 [`ErrKind::needs_redownload`]），跟「同一请求再发一次」
    /// 是两种动作，混在一起会让队列把 4xx 也重下发。
    pub fn retryable(self) -> bool {
        matches!(self, ErrKind::Network | ErrKind::Http5xx | ErrKind::Io)
    }

    /// 校验失败要重下一次。
    pub fn needs_redownload(self) -> bool {
        matches!(self, ErrKind::Validation)
    }

    /// HTTP 状态码 → 分类。
    pub fn from_status(status: u16) -> Self {
        match status {
            429 => ErrKind::Http5xx,
            s if (400..500).contains(&s) => ErrKind::Http4xx,
            s if s >= 500 => ErrKind::Http5xx,
            _ => ErrKind::Internal,
        }
    }

    /// 对外 HTTP 状态码（server 层直接透传）。
    pub fn status(self) -> u16 {
        match self {
            ErrKind::Budget => 504,
            ErrKind::Cancelled => 499,
            ErrKind::Network | ErrKind::Http5xx => 502,
            ErrKind::Http4xx => 400,
            ErrKind::Parse => 502,
            ErrKind::Validation => 400,
            ErrKind::Unsupported => 400,
            ErrKind::NotFound => 404,
            ErrKind::Io | ErrKind::Config | ErrKind::Internal => 500,
        }
    }
}

/// 在线源体系的统一错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlineError {
    kind: ErrKind,
    message: String,
}

impl OnlineError {
    pub fn new(kind: ErrKind, message: impl Into<String>) -> Self {
        OnlineError {
            kind,
            message: message.into(),
        }
    }

    pub fn budget(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Budget, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Cancelled, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Network, message)
    }

    pub fn validation(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Validation, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Unsupported, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::NotFound, message)
    }

    pub fn config(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Config, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::Internal, message)
    }

    pub fn http_status(status: u16, message: impl Into<String>) -> Self {
        OnlineError::new(ErrKind::from_status(status), message)
    }

    pub fn kind(&self) -> ErrKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn retryable(&self) -> bool {
        self.kind.retryable()
    }

    pub fn status(&self) -> u16 {
        self.kind.status()
    }

    /// 补一段上下文（保持分类不变）。用于「脚本 X：底层错误」这类包装。
    pub fn context(self, prefix: impl fmt::Display) -> Self {
        OnlineError {
            kind: self.kind,
            message: format!("{prefix}：{}", self.message),
        }
    }
}

impl fmt::Display for OnlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OnlineError {}

impl From<SourceError> for OnlineError {
    fn from(e: SourceError) -> Self {
        let kind = match e.kind() {
            ErrorKind::Network => ErrKind::Network,
            ErrorKind::Upstream(status) => ErrKind::from_status(status),
            ErrorKind::Parse => ErrKind::Parse,
            ErrorKind::Budget => ErrKind::Budget,
            ErrorKind::NotFound => ErrKind::NotFound,
            ErrorKind::Unsupported => ErrKind::Unsupported,
            ErrorKind::Io => ErrKind::Io,
            ErrorKind::Validation => ErrKind::Validation,
            ErrorKind::Config => ErrKind::Config,
        };
        OnlineError::new(kind, e.message().to_string())
    }
}

impl From<std::io::Error> for OnlineError {
    fn from(e: std::io::Error) -> Self {
        OnlineError::new(ErrKind::Io, e.to_string())
    }
}

impl From<serde_json::Error> for OnlineError {
    fn from(e: serde_json::Error) -> Self {
        OnlineError::new(ErrKind::Parse, e.to_string())
    }
}

pub type OnlineResult<T> = Result<T, OnlineError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_classification_matches_contract() {
        assert!(ErrKind::Network.retryable());
        assert!(ErrKind::Http5xx.retryable());
        assert!(ErrKind::Io.retryable());
        // 429 算可重试（限流，退避后再来）
        assert!(ErrKind::from_status(429).retryable());
        // 4xx 不重试
        assert!(!ErrKind::from_status(404).retryable());
        assert!(!ErrKind::from_status(403).retryable());
        // 校验失败是「重下一次」而不是「重试同一请求」
        assert!(!ErrKind::Validation.retryable());
        assert!(ErrKind::Validation.needs_redownload());
        // 预算/取消绝不重试
        assert!(!ErrKind::Budget.retryable());
        assert!(!ErrKind::Cancelled.retryable());
    }

    #[test]
    fn source_error_maps_kind_and_message() {
        let e = SourceError::api(503, "upstream down");
        let mapped: OnlineError = e.into();
        assert_eq!(mapped.kind(), ErrKind::Http5xx);
        assert_eq!(mapped.message(), "upstream down");
        assert!(mapped.retryable());

        let e = SourceError::budget("取链预算用完了");
        let mapped: OnlineError = e.into();
        assert_eq!(mapped.kind(), ErrKind::Budget);
        assert_eq!(mapped.status(), 504);
    }

    #[test]
    fn context_keeps_classification() {
        let e = OnlineError::network("connection reset").context("脚本 a.js");
        assert_eq!(e.kind(), ErrKind::Network);
        assert_eq!(e.to_string(), "脚本 a.js：connection reset");
        assert!(e.retryable());
    }
}
