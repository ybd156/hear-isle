//! LX 自定义音源子系统。
//!
//! # 结构
//!
//! ```text
//! types.rs     外部生态协议（源 key / 质量 / MusicInfo / 返回格式）
//! store.rs     脚本库（index.json + scripts/<id>.js）
//! fetch.rs     抓脚本（地址校验 / GitHub 镜像 / HTML 误判 / 体积上限）
//! host_api.rs  JS prelude 与宿主请求协议（embedded 与 node 共用）
//! embedded.rs  进程内引擎（引擎抽象 + 可用性探测）
//! node.rs      node 后端（host.mjs，端口自协商 + 进程托管）
//! resolve.rs   取链链式调度（记忆 / 单飞 / 波浪 / 降级 / 统计）
//! ```
//!
//! # 后端选择
//!
//! `--lx-backend=embedded|node|auto`（默认 `auto`）。`auto` 先试进程内嵌，
//! 初始化失败或脚本用了内嵌引擎不支持的特性 → 记一次降级，之后都走 node。
//! 降级只记一次（[`LxEngine::backend_note`]），不会每次都刷日志。

pub mod embedded;
pub mod fetch;
pub mod host;
pub mod host_api;
pub mod node;
pub mod resolve;
pub mod store;
pub mod types;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Client;

use crate::online::budget::Budget;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};
use crate::online::memo::{Flight, Link, LinkMemo};
use crate::online::link::DirectPolicy;
use crate::online::stream::StreamClient;

pub use resolve::{link_for, LinkQuery, LxHost};
pub use store::{EnabledScript, LxStat, LxStore, ScriptEntry};
pub use types::{
    join_singer, normalize_quality, pick_quality, source_key, LxAction, LxItem, MusicInfo,
    ScriptDecl, ScriptMeta, ScriptSource,
};

/// 宿主默认单脚本超时。
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(8);
/// 一次取链的总预算。
pub const DEFAULT_LINK_BUDGET: Duration = Duration::from_secs(12);
/// 每波并发脚本数。
pub const DEFAULT_WAVE: usize = 32;
/// 廉价模式只看前几个脚本。
pub const DEFAULT_CHEAP_TOP: usize = 4;
/// 试听片段判定线（kbps）。
pub const DEFAULT_MIN_KBPS: f64 = 64.0;

/// 后端选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LxBackend {
    /// 进程内嵌（无端口、无子进程）。
    Embedded,
    /// node 子进程（兼容回落）。
    Node,
    /// 先试内嵌，失败降级 node。
    Auto,
}

impl LxBackend {
    pub fn parse(raw: &str) -> Option<LxBackend> {
        Some(match raw.trim().to_lowercase().as_str() {
            "embedded" | "inline" | "inproc" => LxBackend::Embedded,
            "node" | "process" | "host" => LxBackend::Node,
            "auto" | "" => LxBackend::Auto,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LxBackend::Embedded => "embedded",
            LxBackend::Node => "node",
            LxBackend::Auto => "auto",
        }
    }
}

/// LX 运行配置。
#[derive(Debug, Clone)]
pub struct LxConfig {
    pub backend: LxBackend,
    pub node_path: String,
    pub host_script: String,
    pub port: u16,
    pub attempt_timeout: Duration,
    pub link_budget: Duration,
    pub wave: usize,
    pub cheap_top: usize,
    pub min_kbps: f64,
    pub fetch_timeout: Duration,
    pub max_script_bytes: usize,
}

impl Default for LxConfig {
    fn default() -> Self {
        LxConfig {
            backend: LxBackend::Auto,
            node_path: "node".to_string(),
            host_script: "lxhost/host.mjs".to_string(),
            port: 0,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            link_budget: DEFAULT_LINK_BUDGET,
            wave: DEFAULT_WAVE,
            cheap_top: DEFAULT_CHEAP_TOP,
            min_kbps: DEFAULT_MIN_KBPS,
            fetch_timeout: fetch::FETCH_TIMEOUT,
            max_script_bytes: fetch::MAX_SCRIPT_BYTES,
        }
    }
}

impl LxConfig {
    /// 从环境变量读配置（`TINGYU_LX_*`）。
    pub fn from_env() -> Self {
        let mut cfg = LxConfig::default();
        if let Ok(v) = std::env::var("TINGYU_LX_BACKEND") {
            if let Some(b) = LxBackend::parse(&v) {
                cfg.backend = b;
            }
        }
        if let Ok(v) = std::env::var("TINGYU_NODE") {
            if !v.trim().is_empty() {
                cfg.node_path = v;
            }
        }
        if let Ok(v) = std::env::var("TINGYU_LX_HOST") {
            if !v.trim().is_empty() {
                cfg.host_script = v;
            }
        }
        if let Ok(v) = std::env::var("TINGYU_LX_PORT") {
            if let Ok(p) = v.trim().parse::<u16>() {
                cfg.port = p;
            }
        }
        cfg
    }
}

/// LX 引擎：脚本库 + 后端 + 直链记忆。
pub struct LxEngine {
    pub store: Arc<LxStore>,
    pub cfg: LxConfig,
    pub http: Client,
    pub stream: StreamClient,
    node: Option<node::NodeBackend>,
    embedded: Option<Arc<dyn embedded::JsRuntime>>,
    memo: Mutex<LinkMemo>,
    /// 同源同曲的并发取链只打一次外部接口。
    flights: Flight<Link>,
    /// 降级记录：只写一次，读的时候给前端看。
    degrade: Mutex<Option<String>>,
}

impl LxEngine {
    pub fn new(store: Arc<LxStore>, cfg: LxConfig) -> OnlineResult<LxEngine> {
        let http = Client::builder()
            .user_agent(fetch::LX_UA)
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| OnlineError::internal(format!("创建 LX HTTP 客户端失败：{e}")))?;
        let stream = StreamClient::new(http.clone(), DirectPolicy::from_env())
            .with_limits(cfg.min_kbps, 256 * 1024);
        let node = match cfg.backend {
            LxBackend::Embedded => None,
            _ => Some(
                node::NodeBackend::new(cfg.node_path.clone(), cfg.host_script.clone(), cfg.port),
            ),
        };
        Ok(LxEngine {
            store,
            cfg,
            http,
            stream,
            node,
            embedded: None,
            memo: Mutex::new(LinkMemo::default_sized()),
            flights: Flight::new(),
            degrade: Mutex::new(None),
        })
    }

    /// 注入一个进程内引擎（测试用，或将来接 rquickjs 时用）。
    pub fn with_runtime(mut self, rt: Arc<dyn embedded::JsRuntime>) -> Self {
        self.embedded = Some(rt);
        self
    }

    /// 实际生效的后端名。
    pub fn backend(&self) -> &'static str {
        if self.embedded.is_some()
            && matches!(self.cfg.backend, LxBackend::Embedded | LxBackend::Auto)
        {
            "embedded"
        } else {
            "node"
        }
    }

    /// 是否发生过降级，原因是什么。
    pub fn backend_note(&self) -> Option<String> {
        self.degrade.lock().ok().and_then(|d| d.clone())
    }

    fn note_degrade(&self, reason: impl Into<String>) {
        let reason = reason.into();
        if let Ok(mut slot) = self.degrade.lock() {
            if slot.is_none() {
                tracing::warn!(reason = %reason, "LX 内嵌后端降级到 node");
                *slot = Some(reason);
            }
        }
    }

    /// 读脚本正文。
    pub fn script_body(&self, script: &EnabledScript) -> OnlineResult<String> {
        std::fs::read_to_string(&script.path)
            .map_err(|e| OnlineError::internal(format!("读取脚本 {} 失败：{e}", script.path)))
    }

    /// 探测脚本声明（`/list`）。
    pub async fn list_script(
        &self,
        script_path: Option<&str>,
        code: Option<&str>,
    ) -> OnlineResult<ScriptDecl> {
        // 进程内嵌可用时不需要子进程：装载后问它 inited 里报了哪些源
        if self.backend() == "embedded" {
            if let Some(rt) = &self.embedded {
                let (name, body) = match (script_path, code) {
                    (Some(p), _) => (
                        p.to_string(),
                        std::fs::read_to_string(p).map_err(|e| {
                            OnlineError::internal(format!("读取脚本 {p} 失败：{e}"))
                        })?,
                    ),
                    (None, Some(c)) => ("inline.js".to_string(), c.to_string()),
                    _ => {
                        return Err(OnlineError::new(
                            ErrKind::Validation,
                            "list 需要 script 或 code",
                        ))
                    }
                };
                rt.load(&name, &body)
                    .map_err(|e| OnlineError::unsupported(format!("内嵌引擎装载失败：{e}")))?;
                // 声明由宿主在装载后通过 send('inited', …) 提供；此处取引擎记录
                return Err(OnlineError::unsupported(
                    "内嵌引擎的 inited 声明通道尚未接上（见 host_api 的 send 原语）",
                ));
            }
        }
        let node = self
            .node
            .as_ref()
            .ok_or_else(|| OnlineError::unsupported("没有可用的 LX 后端"))?;
        let resp = node.list(script_path, code).await?;
        if !resp.ok {
            return Err(OnlineError::unsupported(format!(
                "探测脚本失败：{}",
                if resp.error.is_empty() {
                    "宿主未给出原因"
                } else {
                    resp.error.as_str()
                }
            )));
        }
        Ok(ScriptDecl {
            sources: resp.sources,
            meta: resp.meta,
        })
    }

    /// 从 URL 抓脚本 → 探测声明 → 入库。
    pub async fn add_from_url(&self, url: &str) -> OnlineResult<ScriptEntry> {
        let (body, used) = fetch::fetch_script(
            &self.http,
            url,
            self.cfg.max_script_bytes,
            self.cfg.fetch_timeout,
        )
        .await?;
        let hint = used
            .rsplit('/')
            .next()
            .unwrap_or("script.js")
            .trim_end_matches(".js")
            .to_string();
        // 探测失败不阻塞入库：脚本能存，只是不知道该在哪些源上启用
        let decl = match self.list_script(None, Some(&body)).await {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!(url = %used, error = %e, "脚本声明探测失败，仍入库");
                None
            }
        };
        self.store.add(&body, Some(&hint), decl.as_ref())
    }

    /// 重新探测库里某个脚本的声明。
    pub async fn refresh_decl(&self, id: &str) -> OnlineResult<ScriptDecl> {
        let entry = self
            .store
            .get(id)?
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {id} 不存在")))?;
        let path = self.store.script_path(&entry.id);
        let path = path.to_string_lossy().to_string();
        let decl = self.list_script(Some(&path), None).await?;
        self.store.update_decl(id, &decl)?;
        Ok(decl)
    }

    /// 关掉后端（node 子进程）。
    pub async fn shutdown(&self) {
        if let Some(node) = &self.node {
            node.stop().await;
        }
    }

    /// 取链记忆（读）。
    pub fn memo_get(&self, source: &str, id: &str) -> Option<crate::online::memo::Link> {
        self.memo.lock().ok()?.get(source, id)
    }

    /// 取链记忆（写）。
    pub fn memo_put(&self, source: &str, id: &str, link: crate::online::memo::Link) {
        if let Ok(mut memo) = self.memo.lock() {
            memo.put(source, id, link);
        }
    }

    /// 让记忆失效（比如用户投诉「放不了」）。
    pub fn memo_forget(&self, source: &str, id: &str) {
        if let Ok(mut memo) = self.memo.lock() {
            memo.forget(source, id);
        }
    }
}

/// 一次调用的超时上限：取「配置的单脚本超时」与「预算剩余的一半」的较小者，
/// 但不少于 1.5s（太短连 TLS 握手都不够）。
pub fn attempt_timeout(cfg: &LxConfig, budget: &Budget) -> Duration {
    let half = budget.remaining() / 2;
    let mut d = cfg.attempt_timeout.min(half);
    if d < Duration::from_millis(1500) {
        d = Duration::from_millis(1500);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_parse_and_names() {
        assert_eq!(LxBackend::parse("embedded"), Some(LxBackend::Embedded));
        assert_eq!(LxBackend::parse(" NODE "), Some(LxBackend::Node));
        assert_eq!(LxBackend::parse(""), Some(LxBackend::Auto));
        assert_eq!(LxBackend::parse("quickjs"), None);
        assert_eq!(LxBackend::Auto.as_str(), "auto");
    }

    #[test]
    fn attempt_timeout_shrinks_with_budget_and_keeps_floor() {
        let cfg = LxConfig::default();
        let big = Budget::new(Duration::from_secs(30));
        assert_eq!(attempt_timeout(&cfg, &big), cfg.attempt_timeout);
        let small = Budget::new(Duration::from_secs(4));
        // 半预算 = 2s；Duration 除法会截断到 1999ms，所以给 2ms 容差
        let got = attempt_timeout(&cfg, &small).as_millis() as i64;
        assert!((got - 2000).abs() <= 2, "got={got}ms");
        let tiny = Budget::new(Duration::from_millis(200));
        assert_eq!(
            attempt_timeout(&cfg, &tiny),
            Duration::from_millis(1500),
            "预算再紧也要给 1.5s"
        );
    }

    #[test]
    fn config_defaults_are_sane() {
        let cfg = LxConfig::default();
        assert_eq!(cfg.backend, LxBackend::Auto);
        assert_eq!(cfg.wave, 32);
        assert_eq!(cfg.cheap_top, 4);
        assert_eq!(cfg.port, 0, "默认让宿主自己挑端口");
    }
}
