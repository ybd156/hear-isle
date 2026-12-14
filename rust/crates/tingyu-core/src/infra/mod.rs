//! 通用基础设施：路径边界、原子写、口令摘要、密钥封装、出站网络防线、
//! 反代子路径、文件名规则、设置默认值、日志与后台任务兜底。
//!
//! 逐文件对应 Go 版：pathsafe.go / atomicfile.go / password.go / secret.go /
//! netguard.go / basepath.go / filename_rule.go / settings_defaults.go /
//! logs.go / logfile.go / gosafe.go / proxytrust.go / netinfo.go。
//!
//! 边界语义保持一致：
//! - 路径越界一律报错而不是静默改指（Go 的 errPathOutside）；
//! - 写文件先写唯一临时名再 rename，绝不共用一个固定 `.tmp`；
//! - 出站连接既校验入口 URL 也校验解析结果，重定向逐跳复检；
//! - 日志轮转失败只降级，不把日志问题升级成服务故障。
//!
//! 工具链离线（registry 里只有当前构建用到的 crate），所以 sha256 / AES-GCM /
//! base64 都是自带实现，不引外部依赖；它们只服务于本模块的用途。

pub mod aesgcm;
pub mod atomicfile;
pub mod b64;
pub mod basepath;
pub mod filename_rule;
pub mod gosafe;
pub mod logfile;
pub mod logs;
pub mod netguard;
pub mod netinfo;
pub mod password;
pub mod pathsafe;
pub mod proxytrust;
pub mod secret;
pub mod settings_defaults;
pub mod sha256;

use std::fmt;

/// 基础设施层的统一错误。
///
/// `PathOutside` 对应 Go 的 `errPathOutside`：只要路径可能越出授权目录，
/// 一律返回它，绝不静默改指别的目录（历史 bug：compat 层把根外绝对路径
/// 静默改指 roots[0]，客户端拿这个 path 去删除，删的是另一个目录里的东西）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InfraError {
    PathOutside,
    Message(String),
}

impl InfraError {
    pub fn msg(s: impl Into<String>) -> Self {
        InfraError::Message(s.into())
    }

    pub fn is_path_outside(&self) -> bool {
        matches!(self, InfraError::PathOutside)
    }
}

impl fmt::Display for InfraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InfraError::PathOutside => f.write_str("路径超出授权目录"),
            InfraError::Message(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for InfraError {}

impl From<std::io::Error> for InfraError {
    fn from(e: std::io::Error) -> Self {
        InfraError::Message(e.to_string())
    }
}

impl From<InfraError> for std::io::Error {
    fn from(e: InfraError) -> Self {
        let kind = if e.is_path_outside() {
            std::io::ErrorKind::PermissionDenied
        } else {
            std::io::ErrorKind::Other
        };
        std::io::Error::new(kind, e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_outside_display_matches_go_message() {
        assert_eq!(InfraError::PathOutside.to_string(), "路径超出授权目录");
        assert!(InfraError::PathOutside.is_path_outside());
        assert!(!InfraError::msg("其它").is_path_outside());
        let io: std::io::Error = InfraError::PathOutside.into();
        assert_eq!(io.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
