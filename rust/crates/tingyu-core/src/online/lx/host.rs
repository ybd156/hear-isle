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
                if let Some(rt) = self.embedded.clone() {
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
                    match inline {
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

/// 内嵌引擎**自己**说「这个能力我没有」时才降级。
///
/// 判据是引擎打的标记 `engine-unsupported:`，不是普通短语匹配 —— 脚本作者
/// 完全可能抛 `new Error('source not supported')`（4a30 就干了这个），那属于
/// **脚本级错误**，必须原样报给调用方，而不是把整个引擎切成 node。
fn is_unsupported(msg: &str) -> bool {
    let m = msg.to_lowercase();
    // 脚本自己抛的「这个源不支持」是业务错误，先排除，避免误判成引擎能力不足
    // 而把整个后端降级到 node（4a30 的 `new Error('source not supported')`）。
    if m.contains("source not supported") || m.contains("源不支持") || m.contains("音源不支持") {
        return false;
    }
    m.contains("engine-unsupported")
        || m.contains("unsupported feature")
        || m.contains("not implemented")
        || m.contains("该特性不支持")
        || m.contains("不支持的特性")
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
        assert!(is_unsupported("engine-unsupported: Proxy"));
        assert!(!is_unsupported("接口 403"));
        // 脚本级「源不支持」不能把引擎切成 node（t57 真脚本踩到过）。
        assert!(!is_unsupported("Error: source not supported"));
        assert!(!is_unsupported("该音源不支持"));
    }
}
