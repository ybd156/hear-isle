//! 在线音源的接入缝（integration seam）。
//!
//! 在线搜索/下载/刮削的业务实现在 t3（在线源与刮削）。HTTP 层不关心它怎么实现，
//! 只要求这里暴露稳定签名；t3 的实到位后替换 `Online::backend` 即可，路由与
//! 响应信封都不用动。当前实现是"未配置"，对外表现为 503 + 明确文案。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

/// 在线源后端接口。t3 实现它，HTTP 层只调这些方法。
pub trait OnlineBackend: Send + Sync {
    fn name(&self) -> &'static str {
        "unconfigured"
    }
    fn search(&self, _q: &str, _kind: &str, _limit: usize) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn url(&self, _id: &str, _quality: &str) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn cover(&self, _id: &str, _size: i64) -> Result<Vec<u8>, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn lyric(&self, _id: &str) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn charts(&self, _kind: &str, _limit: usize) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn download(&self, _req: &Value) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn scrape(&self, _req: &Value) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn lx_search(&self, _req: &Value) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn lx_play(&self, _req: &Value) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn cover_backfill(&self, _limit: usize) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
    fn covers_enrich(&self, _limit: usize) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }

    /// 通用入口：`/api/online/*` 与 `/api/lx/*` 里那些只在特定后端才有意义的
    /// 操作（health/setup/playlist/scripts/…）都从这里进，后端按 `op` 分派。
    /// 默认返回「未配置」，所以路由可以先全部注册、后端后补实现。
    fn call(&self, _op: &str, _req: &Value) -> Result<Value, String> {
        Err(NOT_CONFIGURED.to_string())
    }
}

pub const NOT_CONFIGURED: &str = "在线音源未配置";

struct Unconfigured;

impl OnlineBackend for Unconfigured {}

pub struct Online {
    backend: Arc<dyn OnlineBackend>,
    pub source_timeout: Duration,
    pub source_limit: usize,
}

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

    pub fn search(&self, q: &str, kind: &str, limit: usize) -> Result<Value, String> {
        self.backend.search(q, kind, limit.min(self.source_limit.max(limit)))
    }
    pub fn url(&self, id: &str, quality: &str) -> Result<Value, String> {
        self.backend.url(id, quality)
    }
    pub fn cover(&self, id: &str, size: i64) -> Result<Vec<u8>, String> {
        self.backend.cover(id, size)
    }
    pub fn lyric(&self, id: &str) -> Result<Value, String> {
        self.backend.lyric(id)
    }
    pub fn charts(&self, kind: &str, limit: usize) -> Result<Value, String> {
        self.backend.charts(kind, limit)
    }
    pub fn download(&self, req: &Value) -> Result<Value, String> {
        self.backend.download(req)
    }
    pub fn scrape(&self, req: &Value) -> Result<Value, String> {
        self.backend.scrape(req)
    }
    pub fn lx_search(&self, req: &Value) -> Result<Value, String> {
        self.backend.lx_search(req)
    }
    pub fn lx_play(&self, req: &Value) -> Result<Value, String> {
        self.backend.lx_play(req)
    }
    pub fn cover_backfill(&self, limit: usize) -> Result<Value, String> {
        self.backend.cover_backfill(limit)
    }
    pub fn covers_enrich(&self, limit: usize) -> Result<Value, String> {
        self.backend.covers_enrich(limit)
    }
    pub fn call(&self, op: &str, req: &Value) -> Result<Value, String> {
        self.backend.call(op, req)
    }
}

impl Default for Online {
    fn default() -> Self {
        Self::new(Duration::from_secs(8), 20)
    }
}
