//! 领域服务层。
//!
//! 这一层是「听屿原生 `/api/*`」和「飞牛兼容 `/music/api/v1/*`」共用的业务面：
//! handler 只做参数解析 + 信封，真正的过滤/分页/排序/持久化都在这里，
//! 两边调同一套方法，语义不会漂。
//!
//! 约定：
//! - 所有方法都只依赖 `Arc<Db>` 与少量文件系统状态，可以自由复制给别的模块用；
//! - 返回 `Page<T>` 的地方，`total` 是**过滤后**的总数（不是当前页长度）；
//! - 分页参数用 `usize::MAX` 表示「不分页」，别用 0 表示。

pub mod collections;
pub mod core_backend;
pub mod library;
pub mod online;
pub mod ops;
pub mod playback;
pub mod sharing;

use serde::Serialize;

/// 一页数据。`total` 是过滤后的总数。
#[derive(Debug, Clone, Serialize)]
pub struct Page<T> {
    pub total: usize,
    pub items: Vec<T>,
}

impl<T> Page<T> {
    pub fn new(total: usize, items: Vec<T>) -> Self {
        Self { total, items }
    }
    pub fn empty() -> Self {
        Self {
            total: 0,
            items: Vec::new(),
        }
    }
}

/// 切片分页：`limit == usize::MAX` 表示全量。
pub fn paginate<T: Clone>(items: &[T], limit: usize, offset: usize) -> Vec<T> {
    if offset >= items.len() {
        return Vec::new();
    }
    if limit == usize::MAX {
        return items[offset..].to_vec();
    }
    let end = offset.saturating_add(limit).min(items.len());
    items[offset..end].to_vec()
}

/// 搜索命中项（track 带 score，飞牛的 `/search` 需要）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoredTrack {
    #[serde(flatten)]
    pub track: tingyu_core::Track,
    pub score: f64,
}

/// 搜索聚合结果。
#[derive(Debug, Clone, Serialize, Default)]
pub struct SearchResult {
    pub tracks: Vec<ScoredTrack>,
    pub albums: Vec<tingyu_core::Album>,
    pub artists: Vec<tingyu_core::Artist>,
}

/// 文件夹视图里的一项。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderDir {
    pub name: String,
    pub path: String,
    pub track_count: usize,
}

/// 文件夹视图。
#[derive(Debug, Clone, Serialize)]
pub struct FolderView {
    pub root: String,
    pub path: String,
    pub dirs: Vec<FolderDir>,
    pub tracks: Vec<tingyu_core::Track>,
    pub total: usize,
}

/// 流派（听屿没有独立实体，按曲目的 genre 字段聚合，id 即名称）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Genre {
    pub id: String,
    pub name: String,
    pub track_count: usize,
    pub album_count: usize,
}

/// 小写化辅助：所有「包含匹配」都用它，避免每次写 `to_lowercase()`。
pub fn lower(s: &str) -> String {
    s.to_lowercase()
}
