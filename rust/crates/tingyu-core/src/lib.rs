//! 听屿核心：数据模型、持久化、扫描、元数据。
//!
//! 与 Go 版共享同一个 `library.json` 格式：字段名、省略规则、ID 推导方式
//! 全部对齐，因此新旧两版可以指向同一个 data 目录交替启动。

pub mod infra;
pub mod media;
pub mod meta;
pub mod model;
pub mod online;
pub mod scan;
pub mod share;
mod sqlite_store;
pub mod store;

pub use model::*;
pub use store::Db;
