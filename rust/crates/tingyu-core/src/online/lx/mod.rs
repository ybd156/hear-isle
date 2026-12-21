//! LX 自定义音源子系统。
//!
//! # 结构
//!
//! ```text
//! types.rs     外部生态协议（源 key / 质量 / MusicInfo / 返回格式）
//! store.rs     脚本库（index.json + scripts/<id>.js）
//! fetch.rs     抓脚本（地址校验 / GitHub 镜像 / HTML 误判 / 体积上限）
//! host_api.rs  JS prelude 与宿主请求协议（embedded 与 node 共用）
//! host_script.rs 宿主脚本定位（env / data / exe / 内嵌四级）
//! embedded.rs  进程内引擎（引擎抽象 + 可用性探测）
//! node.rs      node 后端（host.mjs，端口自协商 + 进程托管）
//! resolve.rs   取链链式调度（记忆 / 单飞 / 波浪 / 降级 / 统计）
//! ```
//!
//! # 后端选择
//!
//! `--lx-backend=embedded|node|auto`（默认 `auto`）。`auto` 在**装配期**
//! 挑一个后端（编了 `lx-rquickjs` 就用进程内引擎，否则 node），之后整条链路
//! 只用它：**运行期不换后端**。换后端要改显式配置并重启 —— 静默降级会把
//! 「引擎跑不了」伪装成「node 成功」，后端语义全变，排障成本极高。

pub mod embedded;
pub mod compat;
#[cfg(feature = "lx-rquickjs")]
pub mod embedded_quickjs;
#[cfg(feature = "lx-rquickjs")]
pub mod embedded_probe;
pub mod fetch;
pub mod host;
pub mod host_api;
pub mod host_script;
pub mod node;
pub mod resolve;
pub mod store;
pub mod types;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;

use crate::online::budget::Budget;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};
use crate::online::memo::{Flight, Link, LinkMemo};
use crate::online::link::DirectPolicy;
use crate::online::stream::StreamClient;

pub use host_script::{HostScript, HostSource};
pub use compat::{
    CompatItem, CompatReport, CompatRequest, CompatStatus, CompatSummary, NodeCompare,
};
pub use resolve::{link_for, LinkQuery, LxHost};
pub use store::{
    EnabledScript, LxStat, LxStore, RoutingScript, RoutingSource, ScriptEntry, ScriptUpdateItem,
    ScriptUpdateReport, ROUTING_PLATFORMS,
};
pub use types::{
    canonical_source, declared_key_for, is_builtin_source, join_singer, music_aliases,
    normalize_quality, pick_quality, source_key, source_label, LxAction, LxItem, MusicAliases,
    MusicInfo, ScriptDecl, ScriptMeta, ScriptSource,
};

/// 宿主默认单脚本超时。
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(8);
/// 一次取链的总预算。
///
/// 必须显著大于单脚本超时（[`DEFAULT_ATTEMPT_TIMEOUT`]）：否则脚本还没跑满自己的
/// 8s 就被整链预算砍掉（旧值 12s 叠加「预算减半」曾让所有脚本在 5998ms 被截断）。
pub const DEFAULT_LINK_BUDGET: Duration = Duration::from_secs(20);
/// 每波并发脚本数。
pub const DEFAULT_WAVE: usize = 32;
/// 廉价模式只看前几个脚本。
pub const DEFAULT_CHEAP_TOP: usize = 4;
/// 试听片段判定线（kbps）。
pub const DEFAULT_MIN_KBPS: f64 = 64.0;

/// `SY_PREVIEW_MIN_KBPS` 的生效值（kbps）；`0.0` = 关闭拦截。
///
/// 对齐 Go 的 `lxPreviewFloorKbps`（`tingyu/lx.go`）：未设置/空 → 64；能解析且
/// `>= 0` → 用原值（`0` 即关闭判据）；解析失败、负数或非有限数（`NaN`/`inf`）
/// → WARN 回落 64，绝不 panic、不退出。
pub fn effective_floor(raw: Option<&str>) -> f64 {
    let raw = raw.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return DEFAULT_MIN_KBPS;
    }
    match raw.parse::<f64>() {
        Ok(f) if f.is_finite() && f >= 0.0 => {
            if f == 0.0 {
                tracing::info!(
                    "SY_PREVIEW_MIN_KBPS=0：LX 直链码率门槛拦截已关闭（低码率试听片段按正常直链放行）"
                );
            }
            f
        }
        Ok(f) => {
            tracing::warn!(
                value = raw,
                parsed = f,
                fallback = DEFAULT_MIN_KBPS,
                "SY_PREVIEW_MIN_KBPS 取值非法（要求 >= 0 的有限数），已回落默认门槛"
            );
            DEFAULT_MIN_KBPS
        }
        Err(_) => {
            tracing::warn!(
                value = raw,
                fallback = DEFAULT_MIN_KBPS,
                "SY_PREVIEW_MIN_KBPS 不是数字，已回落默认门槛"
            );
            DEFAULT_MIN_KBPS
        }
    }
}

/// 从进程环境取 [`effective_floor`]（`SY_PREVIEW_MIN_KBPS`）。
///
/// 由 [`LxConfig::default`] 调用：server 侧只构造 `LxConfig::default()`
/// （`state.rs:89` / `core_backend.rs:3762` 都不走 `from_env`），与 Go 在 `init`
/// 时读一次 `lxPreviewFloorKbps` 同构。
pub fn floor_from_env() -> f64 {
    effective_floor(std::env::var("SY_PREVIEW_MIN_KBPS").ok().as_deref())
}

/// 码率判据（纯函数，便于无网络单测）：`Some(原因)` 表示判为不可播。
///
/// 与 Go 逐条对齐：`kbps > 0` 才判（体积未知/算不出就放过）、`duration_sec <= 0`
/// 不判、门槛 `0` 时关闭、`kbps == floor` 放行（Go 也是 `kbps < floor` 才拦）。
/// 非有限数一律不拦（`!(x > 0.0)` 对 `NaN` 为真），避免 `NaN` 误杀整库。
pub fn preview_verdict(kbps: f64, duration_sec: i64, floor_kbps: f64) -> Option<String> {
    if duration_sec <= 0 || !(floor_kbps > 0.0) || !(kbps > 0.0) || kbps >= floor_kbps {
        return None;
    }
    Some(format!(
        "LX 直链码率 {kbps:.0}kbps < 门槛 {floor_kbps:.0}kbps（整首 {duration_sec} 秒，多半是试听片段；\
         如需「能听就行」把 SY_PREVIEW_MIN_KBPS 设为 0）"
    ))
}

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
            // `rquickjs` 是进程内后端的具体实现名：写它等价于 `embedded`，
            // 省得运维再记一层映射（README/环境变量里两种写法都能用）。
            "embedded" | "inline" | "inproc" | "rquickjs" | "qjs" | "quickjs" => LxBackend::Embedded,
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

/// 装配期检查：**解析成功 ≠ 能跑**。
///
/// `LxBackend::Embedded` 只有在 `lx-rquickjs` feature 编进来之后才真的有引擎。
/// 没编进来时必须在这里就给出可执行的动作（换 node / 重编），而不是静默回退到
/// node（那样用户以为用的是进程内引擎，实际是两个进程），也不是拖到首个脚本
/// invoke 才报一个看起来无关的解析错误。
pub fn check_backend_available(backend: LxBackend) -> Result<(), String> {
    if backend != LxBackend::Embedded {
        return Ok(());
    }
    if cfg!(feature = "lx-rquickjs") {
        return Ok(());
    }
    Err("内嵌 JS 引擎未编入本二进制（缺少 lx-rquickjs feature）：请设 TINGYU_LX_BACKEND=node，或重新以 --features lx-rquickjs 构建".to_string())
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
            host_script: host_script::DEFAULT_HOST_SCRIPT.to_string(),
            port: 0,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            link_budget: DEFAULT_LINK_BUDGET,
            wave: DEFAULT_WAVE,
            cheap_top: DEFAULT_CHEAP_TOP,
            min_kbps: floor_from_env(),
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

/// 在一个 Node 解压目录里定位可执行文件。
///
/// 官方归档解压后：Windows 是根目录 `node.exe`；Linux/macOS 是 `bin/node`。
/// 也兼容直接平铺在根目录的 `node`（手工挂载的绿色版常见）。
pub fn node_binary_in(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut candidates = vec![dir.join("bin").join("node"), dir.join("node")];
    if cfg!(windows) {
        candidates.insert(0, dir.join("node.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 设置页一键安装落盘的 Node（`<data>/tools/node`）。
pub fn local_node_path(data_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    node_binary_in(&data_dir.join("tools").join("node"))
}

/// 解析 LX node 后端的可执行文件。
///
/// 优先级：显式指定（`TINGYU_NODE` / 非默认 `cfg.node_path`）→
/// `<data>/tools/node` 一键安装目录 → 原样返回 `"node"`（交给 PATH）。
pub fn resolve_node_path(
    explicit: Option<&str>,
    data_dir: Option<&std::path::Path>,
) -> String {
    if let Some(v) = explicit.map(str::trim).filter(|v| !v.is_empty()) {
        return v.to_string();
    }
    if let Some(p) = data_dir.and_then(local_node_path) {
        return p.to_string_lossy().to_string();
    }
    "node".to_string()
}

/// LX 引擎：脚本库 + 后端 + 直链记忆。
pub struct LxEngine {
    pub store: Arc<LxStore>,
    pub cfg: LxConfig,
    pub http: Client,
    pub stream: StreamClient,
    /// 宿主脚本解析结果（路径 + 来源），解析在 [`LxEngine::new`] 里做一次。
    host_script: HostScript,
    node: Option<node::NodeBackend>,
    embedded: Option<Arc<dyn embedded::JsRuntime>>,
    memo: Mutex<LinkMemo>,
    /// 同源同曲的并发取链只打一次外部接口。
    flights: Flight<Link>,
    /// 失败脚本的短冷却：key = `source\0script_id`，避免一首歌反复重打刚失败的脚本。
    script_cooldown: Mutex<BTreeMap<String, Instant>>,
}

/// 失败脚本的冷却时长：短冷却（20s）足够挡住连续重试，又不至于让脚本长时间不可用。
pub const SCRIPT_COOLDOWN_TTL: Duration = Duration::from_secs(20);

impl LxEngine {
    pub fn new(store: Arc<LxStore>, cfg: LxConfig) -> OnlineResult<LxEngine> {
        // 运行期开关：服务端装配用的是 `LxConfig::default()`，构造点不会去读环境变量；
        // 所以这里再叠一次 `TINGYU_LX_BACKEND`（`node` / `rquickjs`），
        // 让「同一份二进制切后端」可用（node → 进程内引擎的对照就靠它）。
        let mut cfg = cfg;
        if let Ok(v) = std::env::var("TINGYU_LX_BACKEND") {
            if let Some(b) = LxBackend::parse(&v) {
                cfg.backend = b;
            }
        }
        // 装配期就拒绝「要进程内引擎但没编进来」，绝不静默降级到 node。
        check_backend_available(cfg.backend).map_err(OnlineError::internal)?;
        // 宿主脚本先定位：四级的顺序与理由见 `host_script` 模块文档。
        // 数据根目录的约定：`LxStore` 的目录就是 `<data_dir>/lx`（见
        // `OnlineConfig::lx_dir`），所以父目录即 data_dir；拿不到父目录时
        // 退化成把库目录当数据目录（脚本仍可用，只是落地位置略深一层）。
        let data_dir = store
            .dir()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| store.dir().to_path_buf());
        let explicit = host_script::env_host_script().or_else(|| {
            (cfg.host_script != host_script::DEFAULT_HOST_SCRIPT)
                .then(|| std::path::PathBuf::from(&cfg.host_script))
        });
        let resolved = host_script::resolve_host_script(
            explicit.as_deref(),
            Some(&data_dir),
            host_script::exe_dir().as_deref(),
        );
        // 解析出来的绝对路径回写给 cfg：下游（NodeBackend、诊断接口）只认一处真值。
        let mut cfg = cfg;
        cfg.host_script = resolved.path.to_string_lossy().to_string();
        if let Some(note) = &resolved.note {
            tracing::warn!(note = %note, "LX 宿主脚本解析有回退");
        }
        // Node 可执行文件同样只在这里定一次真值：显式（TINGYU_NODE 或自定义
        // cfg.node_path）优先，其次设置页一键安装的 `<data>/tools/node`，最后 PATH。
        let env_node = std::env::var("TINGYU_NODE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let explicit_node = env_node.or_else(|| {
            (cfg.node_path.trim() != "node" && !cfg.node_path.trim().is_empty())
                .then(|| cfg.node_path.clone())
        });
        cfg.node_path = resolve_node_path(explicit_node.as_deref(), Some(&data_dir));
        if let Some(p) = local_node_path(&data_dir) {
            if cfg.node_path == p.to_string_lossy() {
                tracing::info!(node = %cfg.node_path, "LX 使用设置页安装的 Node");
            }
        }

        let http = Client::builder()
            .user_agent(fetch::LX_UA)
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| OnlineError::internal(format!("创建 LX HTTP 客户端失败：{e}")))?;
        // 码率门槛（`SY_PREVIEW_MIN_KBPS`）由 LX 层判：`resolve::try_script` 拿
        // `cfg.min_kbps` 调 `preview_verdict`，所以 stream 侧门槛设 0 只做探测，
        // 避免同一件事两套阈值。体积上限仍是硬的（试听片段常常很小）。
        let stream = StreamClient::new(http.clone(), DirectPolicy::from_env())
            .with_limits(0.0, 256 * 1024);
        let node = match cfg.backend {
            LxBackend::Embedded => None,
            // 脚本沙箱（node --permission）要放行读 `<data>/lx`：脚本原文在
            // `lx/scripts/`，校验临时文件在 `lx/tmp/`（对齐 Go 的 lxRegisterReadDir）。
            _ => Some(
                node::NodeBackend::new(cfg.node_path.clone(), cfg.host_script.clone(), cfg.port)
                    .with_read_dir(store.dir())
                    .with_node_dir(data_dir.clone()),
            ),
        };
        // 进程内后端：特性编进来、且配置要它（embedded/auto）时才装。
        // `auto` 的语义是**装配期**选它；运行期不再改（t70 删掉了自动降级）。
        // 这里只装不跑：工作线程在第一次 load 时才起，`new()` 保持零副作用。
        #[cfg(feature = "lx-rquickjs")]
        let embedded: Option<Arc<dyn embedded::JsRuntime>> = match cfg.backend {
            LxBackend::Embedded | LxBackend::Auto => embedded::backend(),
            LxBackend::Node => None,
        };
        #[cfg(not(feature = "lx-rquickjs"))]
        let embedded: Option<Arc<dyn embedded::JsRuntime>> = None;
        Ok(LxEngine {
            store,
            cfg,
            http,
            stream,
            host_script: resolved,
            node,
            embedded,
            memo: Mutex::new(LinkMemo::default_sized()),
            flights: Flight::new(),
            script_cooldown: Mutex::new(BTreeMap::new()),
        })
    }

    /// 当前实际应使用的 Node 路径：显式路径优先；默认 `"node"` 时动态查
    /// `<data>/tools/node`，让设置页一键安装后无需重启即可被发现。
    pub fn effective_node_path(&self) -> String {
        let configured = self.cfg.node_path.trim();
        if !configured.is_empty() && configured != "node" {
            return self.cfg.node_path.clone();
        }
        let data_dir = self
            .store
            .dir()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.store.dir().to_path_buf());
        if let Some(p) = local_node_path(&data_dir) {
            return p.to_string_lossy().to_string();
        }
        self.cfg.node_path.clone()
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

    /// 宿主脚本解析结果（路径 / 来源 / note）。
    ///
    /// `/api/online/setup` 的 `host` 段就靠它：`installed`、`path`、`source`
    /// 都必须是解析后的真值，不能再用「相对 CWD 的默认值」猜。
    pub fn host_script(&self) -> &HostScript {
        &self.host_script
    }

    /// 宿主状态，给 `/api/lx/scripts` 的 `host` 段。
    ///
    /// 宿主是懒启动的：`running=false` 只意味着「还没取过链」，不是坏了。
    /// `can_start` 区分「能起但没起」和「这个后端就不需要宿主」。
    pub fn host_status(&self) -> (bool, Option<String>, bool) {
        // 主后端是进程内嵌时没有独立宿主：即使 `auto` 仍保留了 node 回落对象，
        // 自检也不应把「没装 node」报成阻塞项（node 只是可选兜底）。
        if self.backend() == "embedded" {
            return (false, None, false);
        }
        match self.node.as_ref() {
            Some(n) => (n.is_running(), n.base_url(), true),
            None => (true, None, false),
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
                // 声明由脚本在装载后通过 send('inited', {sources}) 提供；
                // 内嵌引擎把它记下来（[`embedded::JsRuntime::inited`]），这里回读。
                let inited = rt.inited().ok_or_else(|| {
                    OnlineError::unsupported(format!(
                        "内嵌引擎装载了 {name}，但脚本没有发出 inited（拿不到源声明）"
                    ))
                })?;
                let sources = inited
                    .get("sources")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                return Ok(ScriptDecl {
                    sources,
                    meta: None,
                });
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

    /// 从 URL 抓脚本 → 探测声明 → 入库（记住来源链接，之后可在线更新）。
    pub async fn add_from_url(&self, url: &str) -> OnlineResult<ScriptEntry> {
        let (body, used) = fetch::fetch_script(
            &self.http,
            url,
            self.cfg.max_script_bytes,
            self.cfg.fetch_timeout,
        )
        .await?;
        // 存「用户给的地址」而不是镜像地址：镜像只是加速手段，下次更新还要重新选路。
        let origin = fetch::script_url(url).unwrap_or_else(|_| url.trim().to_string());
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
        self.store
            .add_with_url(&body, Some(&hint), decl.as_ref(), &origin)
    }

    /// 用脚本里存下的 `url` 重新拉取：内容有变化就替换正文并刷新声明/版本/mtime。
    ///
    /// 返回 `(entry, changed)`；`changed = false` 表示线上内容与本地一致（只刷了检查时间）。
    /// 拉取失败时也会记一次检查时间，让自动更新按间隔重试而不是每个 tick 都打源站。
    pub async fn update_from_url(&self, id: &str) -> OnlineResult<(ScriptEntry, bool)> {
        let entry = self
            .store
            .get(id)?
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {} 不存在", id.trim())))?;
        let url = entry.url.trim().to_string();
        if url.is_empty() {
            return Err(OnlineError::new(
                ErrKind::Validation,
                "该脚本不是从 URL 添加的，无法在线更新",
            ));
        }
        let fetched = fetch::fetch_script(
            &self.http,
            &url,
            self.cfg.max_script_bytes,
            self.cfg.fetch_timeout,
        )
        .await;
        let (body, used) = match fetched {
            Ok(v) => v,
            Err(e) => {
                self.store.mark_checked(&entry.id, store::now_secs());
                return Err(e);
            }
        };
        // 正文没变就不必重新探测声明：每小时自动更新对 60 个脚本逐个装载会
        // 白白占用内嵌引擎，还可能因为单个慢脚本把后面的探测全拖到超时。
        let path = self.store.script_path(&entry.id);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        if old.trim() == body.trim() {
            self.store.mark_checked(&entry.id, store::now_secs());
            let latest = self.store.get(&entry.id)?.unwrap_or(entry);
            return Ok((latest, false));
        }
        // 声明探测失败不阻塞更新：正文照样换，源声明保留旧的（别把源清空）。
        let decl = match self.list_script(None, Some(&body)).await {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!(url = %used, error = %e, "脚本声明探测失败，仅更新正文");
                None
            }
        };
        self.store.replace_body(&entry.id, &body, decl.as_ref())
    }

    /// 批量更新所有「从 URL 添加」的脚本（手动「全部更新」）。
    pub async fn update_all(&self) -> ScriptUpdateReport {
        self.update_many(false, 0).await
    }

    /// 自动更新：只处理「带 url 且距上次检查 ≥ `min_interval_secs`」的脚本。
    pub async fn auto_update_due(&self, min_interval_secs: i64) -> ScriptUpdateReport {
        self.update_many(true, min_interval_secs.max(0)).await
    }

    async fn update_many(&self, only_due: bool, min_interval_secs: i64) -> ScriptUpdateReport {
        let mut report = ScriptUpdateReport::default();
        let entries = match self.store.list() {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "读取 LX 脚本库失败，跳过在线更新");
                return report;
            }
        };
        let now = store::now_secs();
        for entry in entries {
            if entry.url.trim().is_empty() {
                continue;
            }
            if only_due && now.saturating_sub(entry.checked_at) < min_interval_secs {
                continue;
            }
            match self.update_from_url(&entry.id).await {
                Ok((script, changed)) => {
                    report.updated += 1;
                    if changed {
                        report.changed += 1;
                        tracing::info!(script = %script.name, url = %script.url, "LX 脚本已在线更新");
                    }
                    report.items.push(ScriptUpdateItem {
                        id: script.id,
                        name: script.name,
                        ok: true,
                        changed,
                        error: String::new(),
                    });
                }
                Err(e) => {
                    report.failed += 1;
                    tracing::debug!(script = %entry.name, url = %entry.url, error = %e, "LX 脚本在线更新失败");
                    report.items.push(ScriptUpdateItem {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        ok: false,
                        changed: false,
                        error: e.to_string(),
                    });
                }
            }
        }
        report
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

    /// 立刻把宿主拉起来，返回 base URL（等价 Go `sidecar.go autoStartSidecar` 的「起」那一步）。
    ///
    /// 宿主本来就是懒启动的：这里只是把首次 `ensure` 提前到开机。
    /// 内嵌后端（`node == None`）不需要独立宿主，直接回空串。
    pub async fn start_host(&self) -> OnlineResult<String> {
        match self.node.as_ref() {
            Some(n) => n.ensure().await,
            None => Ok(String::new()),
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

/// 一次调用的超时上限：取「配置的单脚本超时」与「预算剩余」的较小者，
/// 但不少于 1.5s（太短连 TLS 握手都不够）。
///
/// 不再取「预算剩余的一半」：同波脚本是并发跑的，整链预算已经由外层
/// [`Budget`] 兜底，单次尝试应当拿满配置的超时，而不是被整链预算提前腰斩。
pub fn attempt_timeout(cfg: &LxConfig, budget: &Budget) -> Duration {
    let mut d = cfg.attempt_timeout.min(budget.remaining());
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
        // 表驱动：别名是给人用的，解析层只负责「尽量认」，不负责「能不能跑」
        // （能不能跑由 `check_backend_available` 在装配期回答）。
        let table: &[(&str, Option<LxBackend>)] = &[
            ("node", Some(LxBackend::Node)),
            (" NODE ", Some(LxBackend::Node)),
            ("process", Some(LxBackend::Node)),
            ("embedded", Some(LxBackend::Embedded)),
            ("inline", Some(LxBackend::Embedded)),
            ("inproc", Some(LxBackend::Embedded)),
            ("rquickjs", Some(LxBackend::Embedded)),
            ("rquickjs ", Some(LxBackend::Embedded)),
            (" QuickJS ", Some(LxBackend::Embedded)),
            ("qjs", Some(LxBackend::Embedded)),
            ("quickjs", Some(LxBackend::Embedded)),
            ("auto", Some(LxBackend::Auto)),
            // 空串 = 不覆盖，落到默认 auto（既有语义，改它会动 env 默认路径）。
            ("", Some(LxBackend::Auto)),
            ("nonsense", None),
        ];
        for (raw, want) in table {
            assert_eq!(LxBackend::parse(raw), *want, "raw={raw:?}");
        }
        assert_eq!(LxBackend::Auto.as_str(), "auto");
        assert_eq!(LxBackend::Embedded.as_str(), "embedded");
        assert_eq!(LxBackend::Node.as_str(), "node");
    }

    #[test]
    fn resolve_node_path_prefers_explicit_then_tools_dir() {
        let dir = tmp_dir("noderes");
        // 没有 tools/node 时回落 PATH 的 "node"。
        assert_eq!(resolve_node_path(None, Some(&dir)), "node");
        // 显式指定优先于本地安装目录。
        assert_eq!(
            resolve_node_path(Some(" /opt/node/bin/node "), Some(&dir)),
            "/opt/node/bin/node"
        );
        let node_dir = dir.join("tools").join("node");
        let (parent, exe) = if cfg!(windows) {
            (node_dir.clone(), node_dir.join("node.exe"))
        } else {
            (node_dir.join("bin"), node_dir.join("bin").join("node"))
        };
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(&exe, b"x").unwrap();
        assert_eq!(local_node_path(&dir), Some(exe.clone()));
        assert_eq!(
            resolve_node_path(None, Some(&dir)),
            exe.to_string_lossy().to_string()
        );
        assert_eq!(
            resolve_node_path(Some("explicit-node"), Some(&dir)),
            "explicit-node"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_backend_without_feature_is_rejected_at_assembly() {
        // feature 关 → 明确报错（文案给出下一步动作），不是静默回退 node；
        // feature 开 → 直接放行。
        let got = check_backend_available(LxBackend::Embedded);
        if cfg!(feature = "lx-rquickjs") {
            assert!(got.is_ok(), "feature 打开时应可用：{got:?}");
        } else {
            let err = got.expect_err("feature 关闭时 Embedded 必须在装配期被拒绝");
            assert!(err.contains("lx-rquickjs"), "{err}");
            assert!(err.contains("TINGYU_LX_BACKEND=node"), "应给出动作：{err}");
        }
        // node / auto 永远放行（auto 会在运行时按可用性选路）。
        assert!(check_backend_available(LxBackend::Node).is_ok());
        assert!(check_backend_available(LxBackend::Auto).is_ok());
    }

    #[test]
    fn attempt_timeout_shrinks_with_budget_and_keeps_floor() {
        let cfg = LxConfig::default();
        let big = Budget::new(Duration::from_secs(30));
        assert_eq!(attempt_timeout(&cfg, &big), cfg.attempt_timeout);
        // 旧实现取半预算：12s 整链预算下 4 个脚本只有 6s，全部在 5998ms 被砍。
        // 现在只要预算剩余 >= 单脚本超时，就应拿满 cfg.attempt_timeout。
        let default_budget = Budget::new(DEFAULT_LINK_BUDGET);
        assert_eq!(
            attempt_timeout(&cfg, &default_budget),
            cfg.attempt_timeout,
            "默认整链预算下单脚本应拿满 8s"
        );
        let small = Budget::new(Duration::from_secs(4));
        let got = attempt_timeout(&cfg, &small);
        assert!(got <= Duration::from_secs(4) && got >= Duration::from_millis(3990), "got={got:?}");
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

    // ── t117：SY_PREVIEW_MIN_KBPS（对齐 Go 的 lxPreviewFloorKbps）──────

    #[test]
    fn preview_floor_defaults_to_64() {
        assert_eq!(effective_floor(None), 64.0, "未设置 → 64");
        assert_eq!(effective_floor(Some("")), 64.0, "空字符串等同未设置");
        assert_eq!(effective_floor(Some("   ")), 64.0, "纯空白等同未设置");
    }

    #[test]
    fn preview_floor_accepts_explicit_values() {
        assert_eq!(effective_floor(Some("96")), 96.0);
        assert_eq!(effective_floor(Some(" 96 ")), 96.0, "两端空白要吃掉");
        assert_eq!(effective_floor(Some("64.5")), 64.5);
        assert_eq!(effective_floor(Some("0")), 0.0, "显式 0 = 关闭判据");
    }

    #[test]
    fn preview_floor_falls_back_on_bad_values() {
        for bad in ["abc", "-5", "-0.1", "NaN", "inf", "64kbps"] {
            assert_eq!(
                effective_floor(Some(bad)),
                64.0,
                "非法值 {bad} 必须回落 64（WARN，不 panic）"
            );
        }
    }

    #[test]
    fn preview_verdict_blocks_low_bitrate_by_default() {
        let reason = preview_verdict(48.0, 200, 64.0).expect("48kbps 应判不可播");
        assert!(reason.contains("48"), "原因要带实测码率：{reason}");
        assert!(reason.contains("64"), "原因要带门槛：{reason}");
        assert!(
            reason.contains("SY_PREVIEW_MIN_KBPS"),
            "原因要给出改法：{reason}"
        );
    }

    #[test]
    fn preview_verdict_allows_full_bitrate() {
        assert_eq!(preview_verdict(320.0, 200, 64.0), None, "320kbps 必须放行");
        assert_eq!(
            preview_verdict(64.0, 200, 64.0),
            None,
            "正好等于门槛放行（Go 也是 kbps < floor 才拦）"
        );
    }

    #[test]
    fn preview_verdict_off_when_floor_is_zero() {
        assert_eq!(
            preview_verdict(48.0, 200, 0.0),
            None,
            "SY_PREVIEW_MIN_KBPS=0 时不拦"
        );
        assert_eq!(preview_verdict(1.0, 200, 0.0), None);
    }

    #[test]
    fn preview_verdict_skips_unknown_duration_or_bitrate() {
        assert_eq!(preview_verdict(48.0, 0, 64.0), None, "时长未知不拦");
        assert_eq!(preview_verdict(48.0, -1, 64.0), None, "负时长不拦");
        assert_eq!(
            preview_verdict(0.0, 200, 64.0),
            None,
            "码率算不出（size 为 0）不拦"
        );
    }

    /// 真机两档（t117）：同一条 ≈49kbps 的直链，走真实 reqwest + 真实 socket。
    /// 门槛 64 判不可播（给可读原因），门槛 0（`SY_PREVIEW_MIN_KBPS=0`）放行。
    ///
    /// 覆盖「探测 → 由真实 size 算 kbps → 判据」整条链：判据就是 `resolve.rs`
    /// 用的同一个 `preview_verdict`，探测走 `StreamClient::probe`（和 LX 取链时同一份）。
    ///
    /// `cargo test -p tingyu-core --lib preview_floor_two_pass --offline -- --nocapture`
    #[tokio::test]
    async fn preview_floor_two_pass_on_real_http() {
        // 1.2 MB / 200s ≈ 49 kbps
        const CLIP: &str = "HTTP/1.1 206 Partial Content\r\n\
                            Content-Type: audio/mpeg\r\n\
                            Content-Range: bytes 0-0/1228800\r\n\
                            Content-Length: 1\r\n\
                            Connection: close\r\n\r\n\
                            X";
        const DURATION: i64 = 200;
        let budget = Budget::new(std::time::Duration::from_secs(5));
        let client = crate::online::stream::StreamClient::new(
            reqwest::Client::new(),
            crate::online::link::DirectPolicy {
                any: true,
                extra: vec![],
            },
        );

        let addr = crate::online::mock::serve_once(CLIP).await;
        let meta = client
            .probe(&format!("http://{addr}/clip.mp3"), None, &budget)
            .await
            .expect("真实 HTTP 探测应当成功");
        let kbps = meta.bitrate_kbps(DURATION);
        println!("probe      : size={} kbps={kbps:.0}", meta.size);

        let show = |v: &Option<String>| match v {
            Some(reason) => format!("Err(Validation) {reason}"),
            None => format!("Ok(size={}, quality={})", meta.size, meta.quality),
        };

        let strict = preview_verdict(kbps, DURATION, effective_floor(None));
        println!("DEFAULT(64): {}", show(&strict));
        let reason = strict.expect("默认 64 门槛应拦下 49kbps 直链");
        assert!(reason.contains("< 门槛 64kbps"), "原因要带门槛：{reason}");
        assert!(reason.contains("49"), "原因要带实测码率：{reason}");

        let loose = preview_verdict(kbps, DURATION, effective_floor(Some("0")));
        println!("FLOOR=0    : {}", show(&loose));
        assert_eq!(loose, None, "SY_PREVIEW_MIN_KBPS=0 时低码率必须放行");
        assert_eq!(meta.size, 1228800, "探测到的总长度要能算码率");
    }

    // ── 在线更新（URL 订阅 / 批量 / 自动）────────────────────────────

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let bytes: [u8; 6] = rng.gen();
        let p = std::env::temp_dir().join(format!("tingyu-lx-{tag}-{}", hex::encode(bytes)));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 测试用引擎：把宿主指到一个不存在的 node 可执行文件——`NodeBackend::ensure`
    /// 在 `spawn` 时立刻失败，`list_script` 直接回 Err（不起真子进程、不等超时），
    /// 正好覆盖「探不到声明也能更新正文」这条分支。
    fn engine_for(dir: &std::path::Path) -> LxEngine {
        let store = Arc::new(LxStore::open(dir).unwrap());
        let mut cfg = LxConfig::default();
        cfg.backend = LxBackend::Node;
        cfg.node_path = "tingyu-no-such-node-binary".to_string();
        cfg.fetch_timeout = Duration::from_secs(5);
        LxEngine::new(store, cfg).unwrap()
    }

    fn js(body: &str) -> Vec<u8> {
        crate::online::mock::full_body("application/javascript", body.as_bytes())
    }

    #[tokio::test]
    async fn add_from_url_records_url_and_update_replaces_body() {
        let dir = tmp_dir("lxupd");
        let v1 = "// v1\nvar a = 1;\n";
        let v2 = "// v2\nvar a = 2;\n";
        let srv = crate::online::mock::MockServer::start(vec![js(v1), js(v2), js(v2)]).await;
        let url = format!("{}/script.js", srv.base());
        let engine = engine_for(&dir);
        let entry = engine.add_from_url(&url).await.unwrap();
        assert_eq!(entry.url, url, "入库时要记住来源链接");
        assert_eq!(
            std::fs::read_to_string(engine.store.script_path(&entry.id))
                .unwrap()
                .trim(),
            v1.trim()
        );

        // 第一次更新：线上变了 → 换正文、changed = true
        let (got, changed) = engine.update_from_url(&entry.id).await.unwrap();
        assert!(changed);
        assert_eq!(got.url, url);
        assert_eq!(got.id, entry.id);
        assert_eq!(
            std::fs::read_to_string(engine.store.script_path(&entry.id))
                .unwrap()
                .trim(),
            v2.trim()
        );

        // 第二次更新：内容一致 → changed = false
        let (_, changed) = engine.update_from_url(&entry.id).await.unwrap();
        assert!(!changed);
        assert_eq!(srv.request_count(), 3);

        // 本地粘贴的脚本没有 url → 明确拒绝（400）
        let local = engine.store.add("var b = 1;", Some("local"), None).unwrap();
        let err = engine.update_from_url(&local.id).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
        assert!(err.to_string().contains("该脚本不是从 URL 添加的"), "{err}");
        assert!(engine.update_from_url("nope").await.unwrap_err().kind() == ErrKind::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_all_skips_local_and_auto_update_respects_interval() {
        let dir = tmp_dir("lxauto");
        let v1 = "// v1\n";
        let v2 = "// v2\n";
        let srv =
            crate::online::mock::MockServer::start(vec![js(v1), js(v2), js(v2)]).await;
        let url = format!("{}/a.js", srv.base());
        let engine = engine_for(&dir);
        let entry = engine.add_from_url(&url).await.unwrap();
        let local = engine.store.add("var b = 1;", Some("local"), None).unwrap();

        // 刚入库（checked_at = now）→ 24h 门槛内，自动更新不发请求
        let rep = engine.auto_update_due(24 * 3600).await;
        assert_eq!((rep.updated, rep.changed, rep.failed), (0, 0, 0));
        assert!(rep.items.is_empty());
        assert_eq!(srv.request_count(), 1, "未到期不该再打源站");

        // 手动全量：只更新带 url 的，本地脚本不参与
        let rep = engine.update_all().await;
        assert_eq!((rep.updated, rep.changed, rep.failed), (1, 1, 0));
        assert_eq!(rep.items.len(), 1);
        assert_eq!(rep.items[0].id, entry.id);
        assert!(rep.items[0].ok && rep.items[0].changed);
        assert!(rep.items.iter().all(|i| i.id != local.id));
        assert_eq!(srv.request_count(), 2);

        // 把检查时间拨回 2 天前 → 到期；这次线上还是 v2（未变）
        engine
            .store
            .mark_checked(&entry.id, store::now_secs() - 2 * 24 * 3600);
        let rep = engine.auto_update_due(24 * 3600).await;
        assert_eq!((rep.updated, rep.changed, rep.failed), (1, 0, 0));
        assert_eq!(srv.request_count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_failure_marks_checked_and_waits_for_next_interval() {
        let dir = tmp_dir("lxfail");
        let srv = crate::online::mock::MockServer::start(vec![
            js("// v1\n"),
            crate::online::mock::status(404, "Not Found"),
        ])
        .await;
        let url = format!("{}/b.js", srv.base());
        let engine = engine_for(&dir);
        let entry = engine.add_from_url(&url).await.unwrap();
        engine.store.mark_checked(&entry.id, 1);

        let rep = engine.update_all().await;
        assert_eq!((rep.updated, rep.failed), (0, 1));
        assert!(!rep.items[0].ok);
        assert!(rep.items[0].error.contains("404"), "{}", rep.items[0].error);
        // 失败不影响现有脚本，并且记下了检查时间 → 24h 内自动更新不再重试
        let after = engine.store.get(&entry.id).unwrap().unwrap();
        assert!(after.checked_at > 1);
        assert!(engine.store.script_path(&entry.id).exists());
        let rep = engine.auto_update_due(24 * 3600).await;
        assert!(rep.items.is_empty());
        assert_eq!(srv.request_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
