//! 对外兼容层挂载点。
//!
//! 这里挂两套**互不相干**的协议：
//!
//! | 协议 | 前缀 | 实现 | 状态 |
//! |---|---|---|---|
//! | Subsonic / OpenSubsonic | `/rest/*` | `subsonic/` | 已完成 |
//! | FNOS 音乐 API | `/music/api/v1/*` | `fnos/` | 45 端点，见 `docs/fnos-api-spec.md` |
//!
//! `main.rs` 只做一件事：`Router::new().merge(compat::router())`。新增协议时在
//! 本文件加一行 merge，不动主路由表。

pub mod fnos;
mod subsonic;

use std::sync::Arc;

use axum::Router;

use crate::state::AppState;

/// 返回兼容层路由。`state` 只给 FNOS 树的总闸用（`-no-compat` / 设置页关闭
/// 飞牛兼容模式时整棵 `/music/api/v1/*` 统一 404）。
pub fn router(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .merge(subsonic::router())
        .merge(fnos::router_with_gate(state))
}
