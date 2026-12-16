//! 业务逻辑层：视图只调用这里，不直接拼 URL、不直接改 store。
//!
//! - 传输：`api.rs`
//! - 状态：`state.rs`
//! - 本层：一次用户动作 = 一串 api 调用 + 错误处理 + store 更新
//!
//! 视图层（`views/`）可替换，本层不依赖任何 DOM 组件。

pub mod account;
pub mod library;
pub mod online;
pub mod par;
pub mod playlists;
pub mod settings;
