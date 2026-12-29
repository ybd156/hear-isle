//! 在线音源的接入缝（integration seam）。
//!
//! 在线搜索/下载/刮削的业务实现在 t3（在线源与刮削）。HTTP 层不关心它怎么实现，
//! 只要求这里暴露稳定签名；t3 的实到位后替换 `Online::backend` 即可，路由与
//! 响应信封都不用动。当前实现是"未配置"，对外表现为 503 + 明确文案。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

/// 后端分派返回的 future 别名。`/api/online/*` 与 `/api/lx/*` 里的操作要打
/// 真实网络、要等脚本宿主，所以这条路必须是异步的；`&str`/`&Value` 用同一个
/// 生命周期，避免给每个实现都写一遍 `Pin<Box<...>>`。
pub type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 兼容别名：`call` 与既有的 `core_backend` 实现都按这个名字取类型。
pub type BackendFuture<'a> = BoxFuture<'a, Result<Value, String>>;

/// 在线源后端接口。t3 实现它，HTTP 层只调这些方法。
///
/// 这些 default 实现是「后端未配置」的兜底，真正的调用统一经 `call(op)` 分派，
/// 所以本 crate 内并非每个方法都有直接调用点（t117 正在把 HTTP 层收敛成门面）。
/// 删掉它们会丢掉契约与兜底语义，故整 trait 允许 dead_code。
#[allow(dead_code)]
pub trait OnlineBackend: Send + Sync {
    fn name(&self) -> &'static str {
        "unconfigured"
    }
    fn search<'a>(
        &'a self,
        _q: &'a str,
        _kind: &'a str,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn url<'a>(&'a self, _id: &'a str, _quality: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    /// 带元数据的取链：`{source,id,quality,name,singer,album,duration}`。
    ///
    /// 元数据齐全时才能做「试听片段码率校验」（时长决定码率）与跨源兜底
    /// （主源失败后按歌名 + 歌手去其它源搜同曲）；只给 id + quality 的旧接口
    /// 拿不到时长，这两条都开不起来。
    fn url_meta<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn cover<'a>(&'a self, _id: &'a str, _size: i64) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn lyric<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn charts<'a>(&'a self, _kind: &'a str, _limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn download<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn scrape<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn lx_search<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn lx_play<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn cover_backfill<'a>(&'a self, _limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    fn covers_enrich<'a>(&'a self, _limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    /// 搜索用户（网易云）。
    fn search_users<'a>(
        &'a self,
        _q: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    /// 用户空间歌单列表（网易云）。
    fn user_playlists<'a>(
        &'a self,
        _uid: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }
    /// 歌单曲目分页。
    fn playlist_tracks<'a>(&'a self, _req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }

    /// 通用入口：`/api/online/*` 与 `/api/lx/*` 里那些只在特定后端才有意义的
    /// 操作（health/setup/playlist/scripts/…）都从这里进，后端按 `op` 分派。
    /// 默认返回「未配置」，所以路由可以先全部注册、后端后补实现。
    fn call<'a>(&'a self, _op: &'a str, _req: &'a Value) -> BackendFuture<'a> {
        Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
    }

    /// 给返回体里的在线曲目补「已下载到本地」标识。默认无操作；
    /// 有真实后端的实现可复用按库代数缓存的本地索引。
    fn annotate_local(&self, _db: &tingyu_core::Db, _value: &mut Value) {}
}

pub const NOT_CONFIGURED: &str = "在线音源未配置";

struct Unconfigured;

impl OnlineBackend for Unconfigured {}

#[derive(Clone)]
pub struct Online {
    backend: Arc<dyn OnlineBackend>,
    pub source_timeout: Duration,
    pub source_limit: usize,
}

// 门面方法：HTTP 层当前统一走 `call(op)`，其中几条暂无直接调用点（t117 接线中）。
#[allow(dead_code)]
impl Online {
    pub fn new(source_timeout: Duration, source_limit: usize) -> Self {
        Self {
            backend: Arc::new(Unconfigured),
            source_timeout,
            source_limit: source_limit.max(1),
        }
    }

    /// 换后端（t3 接入点）。
    pub fn install(&mut self, backend: Arc<dyn OnlineBackend>) {
        self.backend = backend;
    }

    pub fn status(&self) -> Value {
        // Go 的 handleSettings 里 online 段是 {configured, healthy, musicdl?, error?}：
        // 它是「外部 musicdl 服务」的健康探针。Rust 把源内嵌进了进程，所以
        // configured 看后端是否接线、healthy 直接跟随 configured（没有可探的远端）。
        // 额外保留 backend/sourceTimeout/sourceLimit 供设置页显示，前端不读也不影响。
        let configured = self.backend.name() != "unconfigured";
        json!({
            "configured": configured,
            "healthy": configured,
            "musicdl": Value::Null,
            "backend": self.backend.name(),
            "sourceTimeout": self.source_timeout.as_secs(),
            "sourceLimit": self.source_limit,
        })
    }

    pub async fn search(&self, q: &str, kind: &str, limit: usize) -> Result<Value, String> {
        counted(
            "search",
            self.backend
            .search(q, kind, limit.min(self.source_limit.max(limit)))
            .await,
        )
    }
    pub async fn url(&self, id: &str, quality: &str) -> Result<Value, String> {
        counted("url", self.backend.url(id, quality).await)
    }
    pub async fn url_meta(&self, req: &Value) -> Result<Value, String> {
        counted("url", self.backend.url_meta(req).await)
    }
    pub async fn cover(&self, id: &str, size: i64) -> Result<Vec<u8>, String> {
        self.backend.cover(id, size).await
    }
    pub async fn lyric(&self, id: &str) -> Result<Value, String> {
        self.backend.lyric(id).await
    }
    pub async fn charts(&self, kind: &str, limit: usize) -> Result<Value, String> {
        self.backend.charts(kind, limit).await
    }
    pub async fn download(&self, req: &Value) -> Result<Value, String> {
        self.backend.download(req).await
    }
    pub async fn scrape(&self, req: &Value) -> Result<Value, String> {
        self.backend.scrape(req).await
    }
    pub async fn lx_search(&self, req: &Value) -> Result<Value, String> {
        counted("lx.search", self.backend.lx_search(req).await)
    }
    pub async fn lx_play(&self, req: &Value) -> Result<Value, String> {
        counted("lx.play", self.backend.lx_play(req).await)
    }
    pub async fn cover_backfill(&self, limit: usize) -> Result<Value, String> {
        self.backend.cover_backfill(limit).await
    }
    pub async fn covers_enrich(&self, limit: usize) -> Result<Value, String> {
        self.backend.covers_enrich(limit).await
    }
    pub async fn search_users(&self, q: &str, limit: usize, offset: usize) -> Result<Value, String> {
        counted(
            "user.search",
            self.backend.search_users(q, limit, offset).await,
        )
    }
    pub async fn user_playlists(&self, uid: &str, limit: usize, offset: usize) -> Result<Value, String> {
        counted(
            "user.playlists",
            self.backend.user_playlists(uid, limit, offset).await,
        )
    }
    pub async fn playlist_tracks(&self, req: &Value) -> Result<Value, String> {
        counted("playlist.tracks", self.backend.playlist_tracks(req).await)
    }
    pub async fn call(&self, op: &str, req: &Value) -> Result<Value, String> {
        counted(op, self.backend.call(op, req).await)
    }

    pub fn annotate_local(&self, db: &tingyu_core::Db, value: &mut Value) {
        self.backend.annotate_local(db, value);
    }
}

/// 在线调用计数（t127）：先按 op 归类，失败再单独 +1。
///
/// 放在 `domain::Online` 而不是各 handler 里：在线链路的**所有**出口都是这 5 个方法，
/// 挂在 handler 上必然漏掉其中几条（compat 层、Subsonic、后台回填都直接调这里）。
/// 失败时"归类 + 错误"两个数都加：`errors` 是**子集**语义，不是另外一类 op。
fn counted<T>(op: &str, r: Result<T, String>) -> Result<T, String> {
    crate::metrics::bump_online_op(op);
    if r.is_err() {
        crate::metrics::bump_online_error();
    }
    r
}

impl Default for Online {
    fn default() -> Self {
        Self::new(Duration::from_secs(8), 20)
    }
}
