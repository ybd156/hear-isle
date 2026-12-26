//! LX 脚本兼容性自检（`POST /api/lx/compat-check`）。
//!
//! 对每个已安装脚本做**装载级探针**：在隔离的内嵌 QuickJS 会话里装载脚本、
//! 等它发出 `inited` 并读取源声明，**不派发任何 `request`（不解析歌曲、不取链）**。
//! 结论三态：
//!
//! * `ok`           内嵌引擎装载成功并拿到 inited 声明；
//! * `load_failed`  脚本自身装载失败（语法错误、抛异常、超时/未发 inited）；
//! * `unsupported`  内嵌引擎缺能力（engine-gap），或当前构建没编入内嵌引擎。
//!
//! 每个脚本用**独立**的 `RquickjsBackend`（独立工作线程 + Runtime），互不阻塞，
//! 单个脚本卡死只会在自己的超时点被打断；并发度与单脚本超时都可调，默认并发 4、
//! 超时 8s。脚本很多时按 `offset`/`limit` 分页，响应带 `total`/`truncated`。

use std::time::{Duration, Instant};

use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::embedded;
#[cfg(feature = "lx-rquickjs")]
use super::embedded::JsRuntime;
use super::host_api::is_gap;
use super::{LxEngine, ScriptEntry};
use crate::online::error::{OnlineError, OnlineResult};

/// 单脚本默认超时（毫秒）。
pub const DEFAULT_TIMEOUT_MS: u64 = 8_000;
/// 单脚本最小超时（毫秒）。
pub const MIN_TIMEOUT_MS: u64 = 500;
/// 单脚本最大超时（毫秒）。
pub const MAX_TIMEOUT_MS: u64 = 30_000;
/// 默认并发数。
pub const DEFAULT_CONCURRENCY: usize = 4;
/// 最大并发数（内嵌每个并发 = 一个工作线程 + 一个 QuickJS Runtime）。
pub const MAX_CONCURRENCY: usize = 8;
/// 单次请求默认最多探测的脚本数。
pub const DEFAULT_LIMIT: usize = 100;
/// 单次请求最多探测的脚本数。
pub const MAX_LIMIT: usize = 200;

/// 请求体（全部可选；也接受 `ids` 指定子集）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompatRequest {
    /// 只探测这些脚本 id（按脚本库顺序过滤）；省略 = 全部。
    pub ids: Option<Vec<String>>,
    /// 单脚本超时（毫秒），默认 8000，夹在 500..=30000。
    pub timeout_ms: Option<u64>,
    /// 并发数，默认 4，夹在 1..=8。
    pub concurrency: Option<usize>,
    /// 兼容旧请求体：Node 后端已移除，该字段被忽略。
    pub probe_node: Option<bool>,
    /// 分页偏移（对过滤后的脚本列表）。
    pub offset: Option<usize>,
    /// 分页大小，默认 100，夹在 1..=200。
    pub limit: Option<usize>,
}

/// 三态结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatStatus {
    Ok,
    LoadFailed,
    Unsupported,
}

impl CompatStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CompatStatus::Ok => "ok",
            CompatStatus::LoadFailed => "load_failed",
            CompatStatus::Unsupported => "unsupported",
        }
    }
}

/// 一次装载探针的原始结果（纯数据，便于单测分类逻辑）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Ok { sources: Vec<String> },
    Gap(String),
    Timeout(String),
    Failed(String),
    Unavailable(String),
}

impl ProbeOutcome {
    pub fn message(&self) -> String {
        match self {
            ProbeOutcome::Ok { sources } => format!("声明 {} 个源", sources.len()),
            ProbeOutcome::Gap(m)
            | ProbeOutcome::Timeout(m)
            | ProbeOutcome::Failed(m)
            | ProbeOutcome::Unavailable(m) => m.clone(),
        }
    }
}

/// 单个脚本的自检结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatItem {
    pub id: String,
    pub name: String,
    pub status: CompatStatus,
    pub reason: String,
    pub elapsed_ms: u64,
    /// 脚本声明的源（装载成功时有值）。
    pub sources: Vec<String>,
}

/// 状态聚合。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatSummary {
    pub total: usize,
    pub ok: usize,
    pub load_failed: usize,
    pub unsupported: usize,
}

/// 自检报告。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatReport {
    pub items: Vec<CompatItem>,
    pub summary: CompatSummary,
    /// 当前服务端生效的 LX 后端名（embedded | unavailable）。
    pub backend: String,
    /// 本二进制是否编入并可运行内嵌引擎。
    pub embedded_available: bool,
    pub timeout_ms: u64,
    pub elapsed_ms: u64,
    /// 过滤后（分页前）的脚本总数。
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    /// 还有剩余未探测的脚本（可用 offset/limit 继续取）。
    pub truncated: bool,
}

/// 错误信息 → 探针结果：能力缺口 / 超时（含 Promise 未决、被中断）/ 一般装载失败。
pub fn classify_error(msg: &str) -> ProbeOutcome {
    let m = msg.trim();
    if m.is_empty() {
        return ProbeOutcome::Failed("未知错误".to_string());
    }
    let lower = m.to_ascii_lowercase();
    if is_gap(m)
        || m.contains("engine-gap:")
        || m.contains("不支持")
        || lower.contains("not supported")
        || lower.contains("unsupported")
        || lower.contains("is not a function")
        || lower.contains("is not defined")
    {
        return ProbeOutcome::Gap(m.to_string());
    }
    if m.contains("超时")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("interrupted")
        || m.contains("死锁")
        || m.contains("没有发出 inited")
    {
        return ProbeOutcome::Timeout(m.to_string());
    }
    ProbeOutcome::Failed(m.to_string())
}

/// 从 `inited` 载荷里取声明的源 key 列表。
pub fn parse_sources(inited: &Value) -> Vec<String> {
    inited
        .get("sources")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

fn short(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() <= 180 {
        t.to_string()
    } else {
        let cut: String = t.chars().take(180).collect();
        format!("{cut}…")
    }
}

/// 判定口径（纯函数）。
pub fn classify(embedded: &ProbeOutcome) -> (CompatStatus, String) {
    use ProbeOutcome::*;
    match embedded {
        Ok { sources } => {
            let reason = if sources.is_empty() {
                "内嵌引擎装载成功，但脚本未声明任何源".to_string()
            } else {
                format!(
                    "内嵌引擎装载成功，声明 {} 个源（{}）",
                    sources.len(),
                    sources.join(", ")
                )
            };
            (CompatStatus::Ok, reason)
        }
        Gap(g) => (
            CompatStatus::Unsupported,
            format!("内嵌引擎缺少脚本所需能力：{}", short(g)),
        ),
        Timeout(t) => (
            CompatStatus::LoadFailed,
            format!("内嵌引擎装载超时/未决：{}", short(t)),
        ),
        Failed(f) => (
            CompatStatus::LoadFailed,
            format!("脚本装载失败：{}", short(f)),
        ),
        Unavailable(u) => (
            CompatStatus::Unsupported,
            format!("内嵌引擎不可用：{}", short(u)),
        ),
    }
}

/// 聚合一组结果。
pub fn summarize(items: &[CompatItem]) -> CompatSummary {
    let mut s = CompatSummary {
        total: items.len(),
        ..Default::default()
    };
    for it in items {
        match it.status {
            CompatStatus::Ok => s.ok += 1,
            CompatStatus::LoadFailed => s.load_failed += 1,
            CompatStatus::Unsupported => s.unsupported += 1,
        }
    }
    s
}

/// 在隔离的内嵌会话里装载脚本并回读 inited（阻塞操作放进 spawn_blocking）。
async fn probe_embedded(code: String, timeout: Duration) -> ProbeOutcome {
    let (available, why) = embedded::availability();
    if !available {
        return ProbeOutcome::Unavailable(why.to_string());
    }
    let res = tokio::task::spawn_blocking(move || -> Result<Option<Value>, String> {
        #[cfg(feature = "lx-rquickjs")]
        {
            // 每个脚本一个独立后端实例（独立工作线程 + Runtime）：互不阻塞，
            // 探针会话用完即丢，不污染生产取链会话。
            let rt = embedded::RquickjsBackend::new();
            rt.probe_load("compat.js", &code, timeout)
        }
        #[cfg(not(feature = "lx-rquickjs"))]
        {
            let _ = (&code, timeout);
            Err(why.to_string())
        }
    })
    .await;
    match res {
        Err(join_err) => ProbeOutcome::Failed(format!("探针任务异常：{join_err}")),
        Ok(Err(e)) => classify_error(&e),
        Ok(Ok(None)) => ProbeOutcome::Timeout(format!(
            "脚本在 {}ms 内没有发出 inited（疑似 Promise 死锁或脚本未调用 lx.send(inited)）",
            timeout.as_millis().max(1)
        )),
        Ok(Ok(Some(inited))) => ProbeOutcome::Ok {
            sources: parse_sources(&inited),
        },
    }
}

impl LxEngine {
    /// 兼容性自检：逐个脚本装载探针。
    pub async fn compat_check(&self, req: &CompatRequest) -> OnlineResult<CompatReport> {
        let started = Instant::now();
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        let timeout = Duration::from_millis(timeout_ms);
        let concurrency = req
            .concurrency
            .unwrap_or(DEFAULT_CONCURRENCY)
            .clamp(1, MAX_CONCURRENCY);
        let offset = req.offset.unwrap_or(0);
        let limit = req.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

        let all = self
            .store
            .list()
            .map_err(|e| OnlineError::internal(format!("读取脚本库失败：{e}")))?;
        let mut missing: Vec<String> = Vec::new();
        let selected: Vec<ScriptEntry> = if let Some(ids) = &req.ids {
            let wanted: std::collections::BTreeSet<&str> =
                ids.iter().map(|s| s.as_str()).collect();
            let found: std::collections::BTreeSet<String> =
                all.iter().map(|s| s.id.clone()).collect();
            for id in ids {
                if !found.contains(id) {
                    missing.push(id.clone());
                }
            }
            all.into_iter().filter(|s| wanted.contains(s.id.as_str())).collect()
        } else {
            all
        };
        let total = selected.len();
        let page: Vec<ScriptEntry> = selected
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();

        // 读取正文（失败的直接记 Failed）。
        let mut outcomes: Vec<Option<ProbeOutcome>> = vec![None; page.len()];
        let mut to_probe: Vec<(usize, String)> = Vec::new();
        for (i, s) in page.iter().enumerate() {
            match std::fs::read_to_string(self.store.script_path(&s.id)) {
                Ok(code) => to_probe.push((i, code)),
                Err(e) => {
                    outcomes[i] = Some(ProbeOutcome::Failed(format!("读取脚本正文失败：{e}")));
                }
            }
        }

        let probed: Vec<(usize, ProbeOutcome, u64)> = stream::iter(to_probe)
            .map(|(i, code)| async move {
                let t0 = Instant::now();
                let out = probe_embedded(code, timeout).await;
                (i, out, t0.elapsed().as_millis() as u64)
            })
            .buffer_unordered(concurrency)
            .collect()
            .await;
        let mut elapsed_ms: Vec<u64> = vec![0; page.len()];
        for (i, out, ms) in probed {
            outcomes[i] = Some(out);
            elapsed_ms[i] = ms;
        }
        let outcomes: Vec<ProbeOutcome> = outcomes
            .into_iter()
            .map(|o| o.unwrap_or_else(|| ProbeOutcome::Failed("探针未返回结果".to_string())))
            .collect();

        let mut items: Vec<CompatItem> = Vec::with_capacity(page.len() + missing.len());
        for (i, s) in page.iter().enumerate() {
            let out = &outcomes[i];
            let (status, reason) = classify(out);
            let sources = match out {
                ProbeOutcome::Ok { sources } => sources.clone(),
                _ => Vec::new(),
            };
            items.push(CompatItem {
                id: s.id.clone(),
                name: s.name.clone(),
                status,
                reason,
                elapsed_ms: elapsed_ms[i],
                sources,
            });
        }
        for id in missing {
            items.push(CompatItem {
                id,
                name: String::new(),
                status: CompatStatus::LoadFailed,
                reason: "未找到该脚本（可能已被删除）".to_string(),
                elapsed_ms: 0,
                sources: Vec::new(),
            });
        }
        let summary = summarize(&items);
        Ok(CompatReport {
            items,
            summary,
            backend: self.backend().to_string(),
            embedded_available: embedded::availability().0,
            timeout_ms,
            elapsed_ms: started.elapsed().as_millis() as u64,
            total,
            offset,
            limit,
            truncated: offset + page.len() < total,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, status: CompatStatus) -> CompatItem {
        CompatItem {
            id: id.to_string(),
            name: id.to_string(),
            status,
            reason: String::new(),
            elapsed_ms: 1,
            sources: vec![],
        }
    }

    #[test]
    fn classify_error_distinguishes_gap_timeout_and_failure() {
        assert!(matches!(
            classify_error("engine-gap: lx.utils.request is not supported in embedded engine"),
            ProbeOutcome::Gap(_)
        ));
        assert!(matches!(
            classify_error("fetch is not supported"),
            ProbeOutcome::Gap(_)
        ));
        assert!(matches!(
            classify_error("内嵌引擎装载超时（8000ms）"),
            ProbeOutcome::Timeout(_)
        ));
        assert!(matches!(
            classify_error("Promise timed out"),
            ProbeOutcome::Timeout(_)
        ));
        assert!(matches!(
            classify_error("脚本执行失败: SyntaxError: unexpected token"),
            ProbeOutcome::Failed(_)
        ));
        assert!(matches!(
            classify_error("TypeError: cannot read property 'x' of undefined"),
            ProbeOutcome::Failed(_)
        ));
        assert!(matches!(classify_error(""), ProbeOutcome::Failed(_)));
    }

    #[test]
    fn classify_ok_when_embedded_loads_and_inits() {
        let emb = ProbeOutcome::Ok {
            sources: vec!["kw".into(), "wy".into()],
        };
        let (st, reason) = classify(&emb);
        assert_eq!(st, CompatStatus::Ok);
        assert!(reason.contains("2 个源"), "{reason}");
        assert!(reason.contains("kw, wy"), "{reason}");
    }

    #[test]
    fn classify_gap_is_unsupported() {
        let gap = ProbeOutcome::Gap("engine-gap: lx.request 不支持".into());
        let (st, reason) = classify(&gap);
        assert_eq!(st, CompatStatus::Unsupported);
        assert!(reason.contains("缺少脚本所需能力"), "{reason}");
    }

    #[test]
    fn classify_timeout_and_failure_are_load_failed() {
        let t = ProbeOutcome::Timeout("内嵌引擎装载超时（8000ms）".into());
        let (st, reason) = classify(&t);
        assert_eq!(st, CompatStatus::LoadFailed);
        assert!(reason.contains("超时"), "{reason}");

        let f = ProbeOutcome::Failed("脚本执行失败: SyntaxError".into());
        let (st, reason) = classify(&f);
        assert_eq!(st, CompatStatus::LoadFailed);
        assert!(reason.contains("SyntaxError"), "{reason}");
    }

    #[test]
    fn classify_unavailable_is_unsupported() {
        let u = ProbeOutcome::Unavailable("缺少 lx-rquickjs feature".into());
        let (st, reason) = classify(&u);
        assert_eq!(st, CompatStatus::Unsupported);
        assert!(reason.contains("内嵌引擎不可用"), "{reason}");
    }

    #[test]
    fn summary_aggregates_three_states() {
        let items = vec![
            item("a", CompatStatus::Ok),
            item("b", CompatStatus::Ok),
            item("c", CompatStatus::LoadFailed),
            item("d", CompatStatus::Unsupported),
        ];
        let s = summarize(&items);
        assert_eq!(s.total, 4);
        assert_eq!(s.ok, 2);
        assert_eq!(s.load_failed, 1);
        assert_eq!(s.unsupported, 1);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["loadFailed"], 1);
        assert_eq!(v["total"], 4);
    }

    #[test]
    fn parse_sources_reads_inited_keys() {
        let inited = json!({"openDevTools": false, "sources": {"kw": {"name": "a"}, "wy": {"name": "b"}}});
        let mut keys = parse_sources(&inited);
        keys.sort();
        assert_eq!(keys, vec!["kw", "wy"]);
        assert!(parse_sources(&json!({"openDevTools": false})).is_empty());
        assert!(parse_sources(&json!(null)).is_empty());
    }

    #[test]
    fn status_serializes_as_snake_case_and_item_camel_case() {
        let v = serde_json::to_value(CompatStatus::LoadFailed).unwrap();
        assert_eq!(v, "load_failed");
        let it = item("x", CompatStatus::Ok);
        let v = serde_json::to_value(&it).unwrap();
        assert!(v.get("elapsedMs").is_some(), "{v}");
        assert!(v.get("sources").is_some(), "{v}");
        assert!(v.get("node").is_none(), "{v}");
    }

    #[test]
    fn request_defaults_and_camel_case_aliases() {
        let r: CompatRequest = serde_json::from_value(json!({})).unwrap();
        assert!(r.ids.is_none());
        assert!(r.timeout_ms.is_none());
        let r: CompatRequest =
            serde_json::from_value(json!({"ids": ["a"], "timeoutMs": 3000, "probeNode": false}))
                .unwrap();
        assert_eq!(r.ids.unwrap(), vec!["a"]);
        assert_eq!(r.timeout_ms, Some(3000));
        assert_eq!(r.probe_node, Some(false));
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use crate::online::lx::{LxConfig, LxStore};
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "tingyu-lx-compat-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn engine_with_scripts(
        tag: &str,
        scripts: &[(&str, &str)],
    ) -> (LxEngine, std::path::PathBuf) {
        let dir = temp_dir(tag);
        let store = Arc::new(LxStore::open(&dir).expect("打开脚本库"));
        for (name, code) in scripts {
            store.add(code, Some(name), None).expect("入库脚本");
        }
        let engine = LxEngine::new(store, LxConfig::default()).expect("建引擎");
        (engine, dir)
    }

    /// 默认构建（未编入 lx-rquickjs）：内嵌引擎不可用，脚本一律 unsupported，
    /// 但接口/聚合/分页契约仍要成立。
    #[cfg(not(feature = "lx-rquickjs"))]
    #[tokio::test]
    async fn compat_check_reports_unsupported_without_embedded_engine() {
        let (engine, dir) = engine_with_scripts(
            "no-feature",
            &[
                ("a", "lx.send(lx.EVENT_NAMES.inited, {sources:{}});"),
                ("b", "this is not js"),
            ],
        );
        let req = CompatRequest::default();
        let report = engine.compat_check(&req).await.expect("compat");
        assert!(!report.embedded_available);
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.unsupported, 2, "{report:?}");
        assert!(report
            .items
            .iter()
            .all(|i| i.status == CompatStatus::Unsupported && i.reason.contains("内嵌引擎不可用")));
        assert!(!report.truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打开 lx-rquickjs：真实装载 4 个脚本，验证三态分类 + 超时打断 + 隔离。
    #[cfg(feature = "lx-rquickjs")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compat_check_classifies_real_scripts_in_embedded_engine() {
        let mini = r#"
const sources = { kw: { name: 'mini', actions: ['musicUrl'], qualitys: ['128k'] } };
lx.on(lx.EVENT_NAMES.request, () => '');
lx.send(lx.EVENT_NAMES.inited, { openDevTools: false, sources });
"#;
        let bad = "lx.send(lx.EVENT_NAMES.inited, {";
        let gap = r#"
const key = Buffer.from('000102030405060708090a0b0c0d0e0f', 'hex');
lx.utils.crypto.aesEncrypt('x', 'aes-128-ctr', key, Buffer.alloc(16));
lx.send(lx.EVENT_NAMES.inited, { sources: {} });
"#;
        let hang = "while (true) {}";
        let (engine, dir) = engine_with_scripts(
            "real",
            &[("mini", mini), ("bad", bad), ("gap", gap), ("hang", hang)],
        );
        let req = CompatRequest {
            timeout_ms: Some(800),
            ..Default::default()
        };
        let report = engine.compat_check(&req).await.expect("compat");
        assert!(report.embedded_available);
        let by_name: std::collections::HashMap<&str, &CompatItem> = report
            .items
            .iter()
            .map(|i| (i.name.as_str(), i))
            .collect();

        let ok = by_name.get("mini").expect("mini");
        assert_eq!(ok.status, CompatStatus::Ok, "{}", ok.reason);
        assert_eq!(ok.sources, vec!["kw".to_string()]);

        let bad_item = by_name.get("bad").expect("bad");
        assert_eq!(bad_item.status, CompatStatus::LoadFailed, "{}", bad_item.reason);
        assert!(bad_item.sources.is_empty());

        let gap_item = by_name.get("gap").expect("gap");
        assert_eq!(gap_item.status, CompatStatus::Unsupported, "{}", gap_item.reason);
        assert!(gap_item.reason.contains("engine-gap"), "{}", gap_item.reason);

        let hang_item = by_name.get("hang").expect("hang");
        assert_eq!(hang_item.status, CompatStatus::LoadFailed, "{}", hang_item.reason);
        assert!(hang_item.reason.contains("超时"), "{}", hang_item.reason);
        assert!(hang_item.elapsed_ms < 5_000, "超时未及时打断：{}ms", hang_item.elapsed_ms);

        assert_eq!(report.summary.total, 4);
        assert_eq!(report.summary.ok, 1);
        assert_eq!(report.summary.load_failed, 2);
        assert_eq!(report.summary.unsupported, 1);
        assert_eq!(report.total, 4);
        assert!(!report.truncated);

        // 分页：offset/limit 对过滤后的列表生效
        let page = engine
            .compat_check(&CompatRequest {
                timeout_ms: Some(800),
                offset: Some(2),
                limit: Some(2),
                ..Default::default()
            })
            .await
            .expect("compat page");
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.total, 4);
        assert_eq!(page.offset, 2);
        assert_eq!(page.limit, 2);
        assert!(!page.truncated);

        // 指定不存在的 id：给出 load_failed 而不是丢行
        let missing = engine
            .compat_check(&CompatRequest {
                ids: Some(vec!["no-such-id".to_string()]),
                ..Default::default()
            })
            .await
            .expect("compat missing");
        assert_eq!(missing.items.len(), 1);
        assert_eq!(missing.items[0].status, CompatStatus::LoadFailed);
        assert!(missing.items[0].reason.contains("未找到"), "{}", missing.items[0].reason);
        assert_eq!(missing.total, 0);

        // 探针不污染生产会话：探测完 hang/gap 后普通装载仍然正常
        let probe = r#"
lx.send(lx.EVENT_NAMES.inited, { sources: { kw: { name: 'again', actions: ['musicUrl'], qualitys: ['128k'] } } });
"#;
        let decl = engine
            .list_script(None, Some(probe))
            .await
            .expect("探针后 list_script 仍应正常");
        assert!(decl.sources.contains_key("kw"), "{decl:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
