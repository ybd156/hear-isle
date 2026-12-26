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
use super::{EnabledScript, LxEngine};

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
            let rt = self.embedded.clone().ok_or_else(|| {
                OnlineError::unsupported(
                    "内嵌 JS 引擎未编入本二进制（需要 lx-rquickjs feature）",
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
            match inline {
                Ok(value) => Ok(HostResponse::ok(super::host_api::stage::REQUEST, value)),
                Err(msg) => Ok(HostResponse::err(super::host_api::stage::REQUEST, msg)),
            }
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
    use crate::online::lx::LxConfig;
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
        let cfg = LxConfig::default();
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

    /// 造一个「引擎必失败」的引擎 + 一个真脚本文件。
    fn embedded_engine(
        tag: &str,
        msg: &'static str,
    ) -> (LxEngine, std::path::PathBuf, EnabledScript) {
        let (store, dir) = temp_store(tag);
        let cfg = LxConfig::default();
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

    /// 能力缺口原样报错，不换后端。
    #[cfg(feature = "lx-rquickjs")]
    #[tokio::test]
    async fn explicit_embedded_gap_adds_hint_and_never_switches_backend() {
        let (eng, dir, script) = embedded_engine(
            "gap",
            "engine-gap: embedded 后端暂不支持 TextDecoder('gbk')",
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
        assert_eq!(eng.backend(), "embedded", "运行期不得换后端");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 普通脚本错误（接口 403 之类）原样上抛。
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
