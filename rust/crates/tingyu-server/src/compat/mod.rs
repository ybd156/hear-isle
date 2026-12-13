//! FNOS 音乐 API 兼容层挂载点。
//!
//! `/music/api/v1/*`（45 条）由 t8 在本目录内实现，`main.rs` 只负责把
//! `compat::router()` 合并进主路由。当前是空壳，保证工作区可编译。

use std::sync::Arc;

use axum::Router;

use crate::state::AppState;

/// 返回兼容层路由；未实现时为空 Router。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
}
