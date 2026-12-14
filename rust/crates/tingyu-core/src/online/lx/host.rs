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
use super::types::ScriptSource;
use super::{EnabledScript, LxEngine};

impl LxHost for LxEngine {
    fn enabled_for(&self, source: &str) -> OnlineResult<Vec<EnabledScript>> {
        self.store.enabled_for(source)
    }

    fn source_decl(&self, script_id: &str, source: &str) -> Option<ScriptSource> {
        self.store
            .get(script_id)
            .ok()
            .flatten()
            .and_then(|e| e.sources.get(source).cloned())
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
                let payload = req.clone();
                let inline = tokio::task::spawn_blocking(move || match rt.load(&path, &body) {
                    Ok(()) => rt.invoke(&payload),
                    Err(msg) => Err(msg),
                })
                .await
                .map_err(|e| OnlineError::internal(format!("内嵌引擎任务失败：{e}")))?;
                // 脚本级错误原样上抛；看起来像「引擎缺能力」的，只在文案后面
                // 补一句诊断，**不改后端**。
                return match inline {
                    Ok(value) => Ok(HostResponse::ok(super::host_api::stage::REQUEST, value)),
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

    fn record(&self, script_id: &str, source: &str, ok: bool) {
        self.store.record_result(script_id, source, ok);
    }
}

/// 换后端要重启，文案必须说清这一点（改环境变量不会热切）。
const BACKEND_HINT: &str = "（该能力在 rquickjs 后端不可用；如需 node 后端请设 \
SY_LX_BACKEND=node 或 TINGYU_LX_BACKEND=node 后重启生效）";

/// 错误文案分类器：这条错误看起来像不像「进程内引擎缺某个能力」。
///
/// **只加提示，不参与控制流**。t70 删掉了「识别到引擎能力标记就自动降级 node」
/// 那条路：全仓没有任何地方产那个标记，留着就是一条永远不触发、却随时可能被
/// 人误改成静默切换的死分支。
fn is_unsupported(msg: &str) -> bool {
    let m = msg.to_lowercase();
    // 脚本自己抛的「这个源不支持」是业务错误（4a30 就抛 `source not supported`），
    // 不能当引擎缺能力来提示，否则会把用户引向无意义的换后端。
    if m.contains("source not supported") || m.contains("源不支持") || m.contains("音源不支持") {
        return false;
    }
    m.contains("unsupported feature")
        || m.contains("not implemented")
        || m.contains("该特性不支持")
        || m.contains("不支持的特性")
}

/// 给脚本错误补一句「可以换后端，但必须重启」的诊断。没命中就原样返回。
fn annotate_backend_hint(msg: String) -> String {
    if is_unsupported(&msg) {
        format!("{msg}{BACKEND_HINT}")
    } else {
        msg
    }
}

impl LxEngine {
    /// 对外统一入口：记忆 → 单飞 → 脚本链。
    ///
    /// 单飞（`Flight`）是关键：同一首歌同时被播放器和预取请求时只打一次外部接口，
    /// 其余请求等同一个结果。旧版没有这层，一首热门歌能同时起十几次取链。
    pub async fn resolve_link(&self, q: &LinkQuery, budget: &Budget) -> OnlineResult<Link> {
        if let Some(hit) = self.memo_get(&q.source, &q.id) {
            if !hit.is_empty() {
                return Ok(hit);
            }
        }
        let key = memo_key(&q.source, &q.id);
        let link = self
            .flights
            .run(key, || async {
                let got = link_for(self, &self.cfg, q, budget).await?;
                self.memo_put(&q.source, &q.id, got.clone());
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
        eng.memo_put("wy", "42", Link::new("https://a.test/x.flac"));
        let budget = Budget::new(Duration::from_secs(5));
        let q = LinkQuery::new("wy", "42", "同花顺", "某某");
        let link = eng.resolve_link(&q, &budget).await.expect("memo hit");
        assert_eq!(link.url, "https://a.test/x.flac");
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
    fn unsupported_detection() {
        assert!(is_unsupported("Error: unsupported feature"));
        assert!(is_unsupported("该特性不支持"));
        assert!(is_unsupported("not implemented"));
        assert!(!is_unsupported("接口 403"));
        // 脚本级「源不支持」不能被当成引擎缺能力（t57 真脚本踩到过）。
        assert!(!is_unsupported("Error: source not supported"));
        assert!(!is_unsupported("该音源不支持"));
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
        let (store, dir) = temp_store(tag);
        let cfg = LxConfig {
            backend: LxBackend::Auto,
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
            rank: 1,
            rate: 0.5,
        };
        (engine, dir, script)
    }

    /// t70 回归：引擎报「能力不支持」时**只能**加一句诊断提示，
    /// 不得改变已选后端、不得顺手把 node 宿主拉起来。
    #[tokio::test]
    async fn engine_gap_only_adds_hint_and_never_switches_backend() {
        let (eng, dir, script) =
            embedded_engine("gap", "unsupported feature: TextDecoder('gbk')");
        assert_eq!(eng.backend(), "embedded");

        let resp = eng
            .invoke(&script, HostRequest::default(), Duration::from_secs(5))
            .await
            .expect("invoke");
        assert!(!resp.ok, "引擎失败必须如实报错");
        assert!(
            resp.error.contains("unsupported feature: TextDecoder"),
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
        let _ = std::fs::remove_dir_all(dir);
    }
}
