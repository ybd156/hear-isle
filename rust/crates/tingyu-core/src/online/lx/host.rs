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
            // 进程内嵌优先；它报「不支持」就记一次降级，这次仍然往下走 node
            if self.backend() == "embedded" {
                if let Some(rt) = self.embedded.as_ref() {
                    let body = self.script_body(script)?;
                    match rt.load(&script.path, &body) {
                        Ok(()) => match rt.invoke(&req) {
                            Ok(value) => {
                                return Ok(HostResponse::ok(
                                    super::host_api::stage::REQUEST,
                                    value,
                                ))
                            }
                            Err(msg) => {
                                if is_unsupported(&msg) {
                                    self.note_degrade(format!(
                                        "脚本 {} 用了内嵌引擎不支持的特性：{msg}",
                                        script.name
                                    ));
                                } else {
                                    return Ok(HostResponse::err(
                                        super::host_api::stage::REQUEST,
                                        msg,
                                    ));
                                }
                            }
                        },
                        Err(msg) => {
                            self.note_degrade(format!(
                                "内嵌引擎装载脚本 {} 失败：{msg}",
                                script.name
                            ));
                        }
                    }
                }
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

/// 内嵌引擎报的错里出现这些词，就当「引擎能力不够」处理 → 降级。
fn is_unsupported(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("unsupported")
        || m.contains("not supported")
        || m.contains("不支持")
        || m.contains("not implemented")
        || m.contains("not available")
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
    }
}
