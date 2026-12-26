//! `LxEngine` 作为取链宿主（`LxHost`）的实现，以及带记忆/单飞的对外入口。
//!
//! 分层的用意：`resolve.rs` 只管「怎么挑脚本、怎么并发、怎么降级」，
//! 完全不知道后端是 node 还是进程内嵌，也不知道记忆在哪。这里把两者接起来。

use std::time::Duration;

use crate::online::budget::Budget;
use crate::online::error::{OnlineError, OnlineResult};
use crate::online::memo::{memo_key, Link};
use crate::online::stream::LinkMeta;

use super::host_api::{HostRequest, HostResponse};
use super::resolve::{link_for, BoxFut, LinkQuery, LxHost};
use super::types::{canonical_source, declared_key_for, ScriptSource};
use super::{EnabledScript, LxBackend, LxEngine};

impl LxHost for LxEngine {
    fn enabled_for(&self, source: &str) -> OnlineResult<Vec<EnabledScript>> {
        self.store.enabled_for(source)
    }

    fn source_decl(&self, script_id: &str, source: &str) -> Option<ScriptSource> {
        let entry = self.store.get(script_id).ok().flatten()?;
        let key = declared_key_for(&entry.sources, source)?;
        entry.sources.get(&key).cloned()
    }

    fn invoke<'a>(
        &'a self,
        script: &'a EnabledScript,
        req: HostRequest,
        timeout: Duration,
    ) -> BoxFut<'a, OnlineResult<HostResponse>> {
        Box::pin(async move {
            // 后端是**装配期定死的**：这里只执行已选的那个，绝不因为一次失败
            // 就换后端。换后端只能靠显式配置（SY_LX_BACKEND / TINGYU_LX_BACKEND）
            // 并重启 —— 静默切换会把「引擎跑不了」变成「悄悄用 node 成功」，
            // 后端语义（子进程、host.mjs、端口）全变了，比直接报错难查十倍。
            if self.backend() == "embedded" {
                let rt = self.embedded.clone().ok_or_else(|| {
                    OnlineError::unsupported(
                        "已选后端是 embedded（rquickjs），但进程内引擎没有装上；\
                         换后端请设 SY_LX_BACKEND=node（或 TINGYU_LX_BACKEND=node）后重启生效",
                    )
                })?;
                let body = self.script_body(script)?;
                // 内嵌引擎是同步阻塞的（JS 执行 + 命令通道 recv），取链却可能
                // 等上游几秒：挪到 blocking 池，别占着 tokio worker。
                let path = script.path.clone();
                let mut payload = req.clone();
                payload.timeout = Some(timeout.as_millis().min(u64::MAX as u128) as u64);
                // 装载与派发放在同一条工作线程命令里完成：并发取链时
                // 不会出现「刚装载的脚本被另一路换掉」的竞态。
                let inline = tokio::task::spawn_blocking(move || {
                    rt.load_and_invoke(&path, &body, &payload)
                });
                // 进程内引擎是同步阻塞的：外层必须也套一次超时，否则一个卡死的
                // 脚本会拖满整个取链预算（之前只有 HostRequest.timeout 透传给 JS，
                // 调度层拿不到超时结果，单曲能拖到 20–40s）。
                // 注意：超时只是让调用方按预算放手，spawn_blocking 里的 JS 线程
                // 仍会跑完当前调用（QuickJS 中断靠 payload 的 timeout 先触发，且
                // 下次 Load/Invoke 会重新进 worker 队列）；最坏情况是后续调用排队
                // 到同一 worker，此时各自的外层 timeout 仍会按预算超时，不会无限挂。
                // 外层上限 = 尝试超时 + 脚本首次装载宽限：脚本常驻线程第一次装载
                // 可能要做版本检查等网络请求（实测约 5s），这段不能算进取链超时；
                // 装载完成后每次派发只按 payload.timeout（JS 中断处理器）计时。
                const EMBEDDED_LOAD_GRACE: Duration = Duration::from_secs(9);
                let outer = timeout + EMBEDDED_LOAD_GRACE;
                let inline = match tokio::time::timeout(outer, inline).await {
                    Ok(joined) => joined
                        .map_err(|e| OnlineError::internal(format!("内嵌引擎任务失败：{e}")))?,
                    Err(_) => {
                        tracing::warn!(
                            target: "tingyu::lx",
                            script = %script.id,
                            timeout_ms = timeout.as_millis() as u64,
                            "内嵌引擎脚本超时，放弃本次调用"
                        );
                        return Err(OnlineError::budget(format!(
                            "自定义源超时（{}ms）",
                            timeout.as_millis()
                        )));
                    }
                };
                return match inline {
                    Ok(value) => Ok(HostResponse::ok(super::host_api::stage::REQUEST, value)),
                    // auto 的**唯一**回落条件：嵌后端缺能力（判据只有 host_api::is_gap）。
                    // 脚本要 crypto.aes / zlib 而 rquickjs 没实现时，node 多半能跑通；
                    // 静默失败会让用户看到「脚本执行失败」，其实换 node 就好了。
                    Err(msg) if should_fall_back(self.cfg.backend, &msg) => {
                        let detail = super::host_api::gap_detail(&msg);
                        tracing::info!(
                            target: "tingyu::lx",
                            "后端 auto：embedded 能力缺口（{detail}），回落 node"
                        );
                        // node 要的是「脚本路径或源码」，而 embedded 走的是
                        // script_body 读文件、不看 req.script：回落时补上路径，
                        // 否则 node 只会回「缺少 script（脚本绝对路径）或 code」。
                        let mut node_req = req.clone();
                        if node_req.script.is_none() && node_req.code.is_none() {
                            node_req.script = Some(script.path.clone());
                        }
                        match self.node.as_ref() {
                            Some(node) => node.invoke(&node_req).await,
                            None => Err(OnlineError::unsupported(format!(
                                "后端 auto：embedded 能力缺口（{detail}），但 node 后端不可用：\
                                 装 node，或改用 embedded 能跑的脚本"
                            ))),
                        }
                    }
                    // 脚本自身错误（接口 403 / 源不存在…）原样上抛：**绝不回落**，
                    // 否则同一个错误会跑两遍，日志还会骗人。
                    Err(msg) => Ok(HostResponse::err(
                        super::host_api::stage::REQUEST,
                        annotate_backend_hint(msg),
                    )),
                };
            }
            let node = self
                .node
                .as_ref()
                .ok_or_else(|| OnlineError::unsupported("没有可用的 LX 后端（node 未启动）"))?;
            let _ = timeout; // node 侧超时由 HostRequest.timeout 传下去
            node.invoke(&req).await
        })
    }

    fn check_playable<'a>(
        &'a self,
        url: &'a str,
        duration_sec: i64,
        budget: &'a Budget,
    ) -> BoxFut<'a, OnlineResult<LinkMeta>> {
        Box::pin(async move {
            self.stream
                .check_playable(url, duration_sec, budget)
                .await
        })
    }

    /// 码率门槛（kbps，`0` = 不判）：阈值唯一来源是 `cfg.min_kbps`
    /// （`SY_PREVIEW_MIN_KBPS`），判据在 `resolve.rs` 里用 `preview_verdict` 判一次；
    /// `stream` 侧门槛被设成 0，只做探测。
    fn floor_kbps(&self) -> f64 {
        self.cfg.min_kbps
    }

    fn record(&self, script_id: &str, source: &str, ok: bool) {
        self.store.record_result(script_id, source, ok);
    }

    fn script_cooling(&self, script_id: &str, source: &str) -> bool {
        LxEngine::script_in_cooldown(self, script_id, source)
    }

    fn cool_script(&self, script_id: &str, source: &str) {
        LxEngine::mark_script_failed(self, script_id, source);
    }
}

/// 换后端要重启，文案必须说清这一点（改环境变量不会热切）。
const BACKEND_HINT: &str = "（该能力在 rquickjs 后端不可用；如需 node 后端请设 \
SY_LX_BACKEND=node 或 TINGYU_LX_BACKEND=node 后重启生效）";

/// `auto` 后端的决策表（t86 D12）：
///
/// | 失败类型 | 判定 | 动作 |
/// |---|---|---|
/// | 嵌后端缺能力（带 [`GAP_MARKER`]） | `is_gap` 为真 | 回落 node，打一条 INFO |
/// | 脚本自身报错（403/源不存在…） | `is_gap` 为假 | 原样上抛，不回落 |
/// | node 不可用 | 回落时 `node` 为 `None` | `Unsupported` 错误，说清「缺口 + 没 node」 |
///
/// 显式 `embedded` 不回落（运行期不换后端，换后端只能改配置 + 重启）。
fn should_fall_back(backend: LxBackend, msg: &str) -> bool {
    matches!(backend, LxBackend::Auto) && super::host_api::is_gap(msg)
}

/// 给脚本错误补一句「可以换后端，但必须重启」的诊断。没命中就原样返回。
fn annotate_backend_hint(msg: String) -> String {
    if super::host_api::is_gap(&msg) {
        format!("{msg}{BACKEND_HINT}")
    } else {
        msg
    }
}

impl LxEngine {
    fn script_cooldown_key(source: &str, script_id: &str) -> String {
        let src = canonical_source(source);
        format!("{src}\u{0}{}", script_id.trim())
    }

    /// 这个脚本在这个源上是否刚失败过（短冷却内）。
    pub fn script_in_cooldown(&self, script_id: &str, source: &str) -> bool {
        let key = Self::script_cooldown_key(source, script_id);
        let mut g = self
            .script_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match g.get(&key) {
            Some(at) => {
                if at.elapsed() >= super::SCRIPT_COOLDOWN_TTL {
                    g.remove(&key);
                    false
                } else {
                    true
                }
            }
            None => false,
        }
    }

    /// 记一次脚本失败（短冷却）。
    pub fn mark_script_failed(&self, script_id: &str, source: &str) {
        let key = Self::script_cooldown_key(source, script_id);
        self.script_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, std::time::Instant::now());
    }

    /// 清空脚本失败冷却（测试/换脚本配置后用）。
    pub fn clear_script_cooldowns(&self) {
        self.script_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// 对外统一入口：记忆 → 单飞 → 脚本链。
    ///
    /// 单飞（`Flight`）是关键：同一首歌同时被播放器和预取请求时只打一次外部接口，
    /// 其余请求等同一个结果。旧版没有这层，一首热门歌能同时起十几次取链。
    pub async fn resolve_link(&self, q: &LinkQuery, budget: &Budget) -> OnlineResult<Link> {
        // 不同策略（固定顺序 / 只用首选脚本）的结果分开记：改了开关不该命中旧脚本的直链。
        // 音质也进键：auto/320k 取到的低档直链不能拿来应付 flac 请求。
        let quality_key = if q.smooth {
            "smooth"
        } else {
            super::types::normalize_quality(&q.quality).unwrap_or("auto")
        };
        let memo_src = if q.fixed_order || q.top_only {
            format!(
                "{}#q{}#f{}t{}",
                q.source, quality_key, q.fixed_order as u8, q.top_only as u8
            )
        } else {
            format!("{}#q{}", q.source, quality_key)
        };
        if let Some(hit) = self.memo_get(&memo_src, &q.id) {
            if !hit.is_empty() {
                return Ok(hit);
            }
        }
        let key = memo_key(&memo_src, &q.id);
        let link = self
            .flights
            .run(key, || async {
                let got = link_for(self, &self.cfg, q, budget).await?;
                self.memo_put(&memo_src, &q.id, got.clone());
                Ok(got)
            })
            .await?;
        Ok(link)
    }

    /// 单飞表当前有多少在飞（观测用）。
    pub fn in_flight(&self) -> usize {
        self.flights.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::lx::store::LxStore;
    use crate::online::lx::{LxBackend, LxConfig};
    use std::sync::Arc;

    fn temp_store(tag: &str) -> (LxStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-lx-host-{}-{}-{}",
            tag,
            std::process::id(),
            crate::online::lx::store::now_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (LxStore::open(&dir).expect("open store"), dir)
    }

    fn engine(tag: &str) -> (LxEngine, std::path::PathBuf) {
        let (store, dir) = temp_store(tag);
        let cfg = LxConfig {
            backend: LxBackend::Node,
            ..Default::default()
        };
        (
            LxEngine::new(Arc::new(store), cfg).expect("engine"),
            dir,
        )
    }

    fn sample_script() -> String {
        r#"lx.on('inited', () => {})
lx.on('request', (source, action, info) => {})
"#
        .to_string()
    }

    #[test]
    fn enabled_for_and_source_decl_come_from_store() {
        let (eng, dir) = engine("decl");
        let entry = eng
            .store
            .add(&sample_script(), Some("甲"), None)
            .expect("add");
        eng.store.set_enabled(&entry.id, "wy", true).expect("enable");
        let list = eng.enabled_for("wy").expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, entry.id);
        // 没声明时返回 None（不是 panic）
        assert!(eng.source_decl(&entry.id, "wy").is_none());
        assert!(eng.source_decl("不存在", "wy").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn memo_hit_skips_the_chain() {
        let (eng, dir) = engine("memo");
        // 没有启用任何脚本：如果真去取链会 NotFound
        eng.memo_put("wy#qauto", "42", Link::new("https://a.test/x.flac"));
        let budget = Budget::new(Duration::from_secs(5));
        let q = LinkQuery::new("wy", "42", "同花顺", "某某");
        let link = eng.resolve_link(&q, &budget).await.expect("memo hit");
        assert_eq!(link.url, "https://a.test/x.flac");
        // auto 记住的直链不能被 flac 请求复用（会悄悄退回低档）
        let mut qf = LinkQuery::new("wy", "42", "同花顺", "某某");
        qf.quality = "flac".to_string();
        let err = eng.resolve_link(&qf, &budget).await.unwrap_err();
        assert_eq!(err.kind(), crate::online::error::ErrKind::NotFound);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn memo_miss_without_scripts_is_not_found() {
        let (eng, dir) = engine("miss");
        let budget = Budget::new(Duration::from_secs(5));
        let q = LinkQuery::new("wy", "42", "同花顺", "某某");
        let err = eng.resolve_link(&q, &budget).await.unwrap_err();
        assert_eq!(err.kind(), crate::online::error::ErrKind::NotFound);
        assert!(err.message().contains("没有启用的自定义源脚本"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gap_detection_uses_the_shared_marker() {
        use crate::online::lx::host_api::{gap_message, is_gap};
        // 标记是唯一判据：prelude 那句「embedded 后端暂不支持 …」现在带标记了，
        // 这正是 t86 D12 要修的点（改前 is_unsupported 认不出它 → 不回落 node）。
        assert!(is_gap(&gap_message(
            "embedded 后端暂不支持 lx.utils.crypto.aesEncrypt"
        )));
        assert!(is_gap("Error: unsupported feature"));
        assert!(is_gap("该特性不支持"));
        assert!(is_gap("not implemented"));
        assert!(!is_gap("接口 403"));
        // 脚本级「源不支持」不能被当成引擎缺能力（t57 真脚本踩到过）。
        assert!(!is_gap("Error: source not supported"));
        assert!(!is_gap("该音源不支持"));
        // 去掉标记后是给人看的说明。
        assert_eq!(
            gap_detail_of(&gap_message("embedded 后端暂不支持 zlib")),
            "embedded 后端暂不支持 zlib"
        );
    }

    fn gap_detail_of(msg: &str) -> String {
        crate::online::lx::host_api::gap_detail(msg)
    }

    /// t86 D12 决策表：只有 `auto` + 能力缺口才回落；其它组合一律不回落。
    #[test]
    fn auto_only_falls_back_on_capability_gap() {
        use crate::online::lx::host_api::gap_message;
        let gap = gap_message("embedded 后端暂不支持 crypto.aesEncrypt");
        assert!(should_fall_back(LxBackend::Auto, &gap), "auto + 缺口 → 回落 node");
        assert!(
            !should_fall_back(LxBackend::Auto, "接口 403"),
            "auto + 脚本自身错误 → 绝不回落（否则同一个错误跑两遍）"
        );
        assert!(
            !should_fall_back(LxBackend::Auto, "Error: source not supported"),
            "脚本级「源不支持」不是缺口"
        );
        assert!(
            !should_fall_back(LxBackend::Embedded, &gap),
            "显式 embedded 不回落：换后端只能改配置 + 重启"
        );
        assert!(!should_fall_back(LxBackend::Node, &gap));
    }

    /// 能力缺口必须报成「缺口 + 怎么修」，不能只剩一句「脚本执行失败」。
    #[test]
    fn gap_error_names_the_missing_capability_and_the_fix() {
        let msg = annotate_backend_hint(crate::online::lx::host_api::gap_message(
            "embedded 后端暂不支持 crypto.createHash('sha256')",
        ));
        assert!(msg.contains("createHash('sha256')"), "原始缺口要说清：{msg}");
        assert!(msg.contains("rquickjs 后端不可用"), "要能定位后端：{msg}");
        assert!(msg.contains("重启生效"), "换后端要重启：{msg}");
        // 普通脚本错误不加误导性提示
        assert_eq!(annotate_backend_hint("接口 403".into()), "接口 403");
    }

    /// 一个永远报错的进程内引擎：用来验证「引擎失败 ≠ 换后端」。
    struct FailingRuntime {
        msg: &'static str,
    }

    impl crate::online::lx::embedded::JsRuntime for FailingRuntime {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn load(&self, _script_name: &str, _code: &str) -> Result<(), String> {
            Ok(())
        }
        fn invoke(&self, _req: &HostRequest) -> Result<serde_json::Value, String> {
            Err(self.msg.to_string())
        }
    }

    /// 造一个「后端=embedded、引擎必失败」的引擎 + 一个真脚本文件。
    ///
    /// 用 `Auto` 而不是 `Embedded` 是为了在没编 `lx-rquickjs` 的默认构建里也能跑
    /// （`Embedded` 会被 `check_backend_available` 在装配期拒掉）。
    fn embedded_engine(
        tag: &str,
        msg: &'static str,
    ) -> (LxEngine, std::path::PathBuf, EnabledScript) {
        embedded_engine_with(tag, msg, LxBackend::Auto)
    }

    fn embedded_engine_with(
        tag: &str,
        msg: &'static str,
        backend: LxBackend,
    ) -> (LxEngine, std::path::PathBuf, EnabledScript) {
        let (store, dir) = temp_store(tag);
        let cfg = LxConfig {
            backend,
            ..Default::default()
        };
        let engine = LxEngine::new(Arc::new(store), cfg)
            .expect("engine")
            .with_runtime(Arc::new(FailingRuntime { msg }));
        let path = dir.join("s1.js");
        std::fs::write(&path, sample_script()).expect("write script");
        let script = EnabledScript {
            id: "s1".into(),
            name: "甲".into(),
            path: path.to_string_lossy().to_string(),
            source: "wy".into(),
            rank: 1,
            rate: 0.5,
            cooling: false,
        };
        (engine, dir, script)
    }

    /// t86 决策表之后的 **显式 embedded** 语义：缺口只补诊断，
    /// 不得改变已选后端、不得顺手把 node 宿主拉起来（`auto` 才会回落，见下）。
    #[cfg(feature = "lx-rquickjs")]
    #[tokio::test]
    async fn explicit_embedded_gap_adds_hint_and_never_switches_backend() {
        let (eng, dir, script) = embedded_engine_with(
            "gap",
            "engine-gap: embedded 后端暂不支持 TextDecoder('gbk')",
            LxBackend::Embedded,
        );
        assert_eq!(eng.backend(), "embedded");

        let resp = eng
            .invoke(&script, HostRequest::default(), Duration::from_secs(5))
            .await
            .expect("invoke");
        assert!(!resp.ok, "引擎失败必须如实报错");
        assert!(
            resp.error.contains("TextDecoder('gbk')"),
            "脚本/引擎原始原因要保留：{}",
            resp.error
        );
        assert!(
            resp.error.contains("rquickjs 后端不可用"),
            "要给出可执行的诊断：{}",
            resp.error
        );
        assert!(
            resp.error.contains("重启生效"),
            "换后端必须说清要重启：{}",
            resp.error
        );
        assert_eq!(eng.backend(), "embedded", "运行期不得换后端");
        let (_, base, _) = eng.host_status();
        assert!(base.is_none(), "不该顺手拉起 node 宿主：{base:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 普通脚本错误（接口 403 之类）原样上抛，不能加「换后端」的误导提示。
    #[tokio::test]
    async fn script_level_error_passes_through_without_hint() {
        let (eng, dir, script) = embedded_engine("plain", "接口 403");
        let resp = eng
            .invoke(&script, HostRequest::default(), Duration::from_secs(5))
            .await
            .expect("invoke");
        assert!(!resp.ok);
        assert_eq!(resp.error, "接口 403");
        // 关键：auto 下也没回落 —— node 不该被顺手拉起来（否则同一个错误跑两遍）。
        let (_, base, _) = eng.host_status();
        assert!(base.is_none(), "脚本自身错误不得回落 node：{base:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// t86 D12 端到端：`auto` 下嵌后端报能力缺口 → 真回落到 node 并跑通。
    ///
    /// 用真 node 宿主（本机 v24）验证「回落之后能成功」，不是只看决策函数。
    #[tokio::test]
    #[ignore = "需要本机装 node 与 lxhost/host.mjs"]
    async fn auto_gap_falls_back_to_node_and_succeeds() {
        use serde_json::json;

        let (store, dir) = temp_store("fallback");
        let cfg = LxConfig {
            backend: LxBackend::Auto,
            ..Default::default()
        };
        let eng = LxEngine::new(Arc::new(store), cfg)
            .expect("engine")
            .with_runtime(Arc::new(FailingRuntime {
                msg: "engine-gap: embedded 后端暂不支持 lx.utils.crypto.aesEncrypt",
            }));
        assert_eq!(eng.backend(), "embedded", "回落前是 embedded");

        let path = dir.join("s1.js");
        std::fs::write(
            &path,
            r#"lx.on('request', (data) => {
  if (data && data.action === 'musicUrl') return 'https://example.test/fallback.mp3';
  return null;
});
lx.send(lx.EVENT_NAMES.inited, {
  sources: { wy: { name: '网易云音乐', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } },
});
"#,
        )
        .expect("write script");
        let script = EnabledScript {
            id: "s1".into(),
            name: "甲".into(),
            path: path.to_string_lossy().to_string(),
            source: "wy".into(),
            rank: 1,
            rate: 0.5,
            cooling: false,
        };
        let req = HostRequest {
            source: "wy".into(),
            action: "musicUrl".into(),
            info: Some(json!({"type": "128k", "musicInfo": {"name": "晴天", "singer": "周杰伦"}})),
            ..Default::default()
        };
        let resp = eng
            .invoke(&script, req, Duration::from_secs(15))
            .await
            .expect("invoke");
        assert!(resp.ok, "auto 回落 node 后应当跑通：{:?}", resp.error);
        assert_eq!(
            resp.result.as_ref().and_then(|v| v.as_str()),
            Some("https://example.test/fallback.mp3")
        );
        let (_, base, _) = eng.host_status();
        assert!(base.is_some(), "回落必须真的起了 node 宿主");
        eng.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }
}
