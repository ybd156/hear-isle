//! 可播性探测（对应 Python `probe_song` / `_probe_one` / `do_probe` / `_total_size`）。
//!
//! 目的：让前端在渲染列表时就知道哪些歌点了也放不出来，而不是等用户点了试听、
//! 等 20 秒、再拿到一个 502。
//!
//! 判据（与原版逐条对齐）：HTTP 200/206、Content-Type 不是 HTML/JSON/XML、
//! 真能吐字节、总长度不小于 `PROBE_MIN_BYTES`（默认 200KB，挡住试听碎片）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::ProbeEntry;
use crate::{
    alias_of, clean_field, normalize_source, resolve::resolve_song, Ctx, Registry, Result,
    SourceError, Song, PREVIEW_UA,
};

/// 一次探测最多处理多少条（Python `PROBE_MAX_ITEMS`）。
pub const PROBE_MAX_ITEMS: usize = 60;

/// 单条探测结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeResult {
    pub playable: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub size: u64,
    /// 响应 Content-Type（不含 `; charset=`）。
    pub ctype: String,
    pub status: u16,
    pub ms: u64,
}

/// `/probe` 的一条请求。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProbeRequest {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub singer: String,
}

impl ProbeRequest {
    /// 前端没给 key 时用 `source:id` 兜底（同 Python）。
    pub fn cache_key(&self) -> String {
        let key = self.key.trim();
        if !key.is_empty() {
            return key.to_string();
        }
        // 归一到对外源名，`wy` 与 `netease` 命中同一份缓存。
        format!("{}:{}", alias_of(&self.source), self.id.trim())
    }
}

/// `/probe` 返回的一条（带 key / 是否定论 / 是否命中缓存）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeItem {
    pub key: String,
    pub playable: bool,
    /// 超时得到的结果不是定论，不写缓存。
    pub definitive: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub size: u64,
    pub ctype: String,
    pub status: u16,
    pub ms: u64,
    #[serde(skip_serializing_if = "is_false")]
    pub cached: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeResponse {
    pub items: Vec<ProbeItem>,
    pub budget: f64,
}

/// 从 `Content-Range: bytes 0-1/12345` 取总长度；没有就退回 `Content-Length`。
pub fn total_size(headers: &reqwest::header::HeaderMap) -> u64 {
    if let Some(raw) = headers.get("content-range").and_then(|v| v.to_str().ok()) {
        if let Some((_, total)) = raw.rsplit_once('/') {
            if let Ok(size) = total.trim().parse::<u64>() {
                return size;
            }
        }
    }
    headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// 判断 Content-Type 是不是「错误页」而不是音频。
pub fn looks_like_text(ctype: &str) -> bool {
    ctype.starts_with("text/")
        || ctype.contains("html")
        || ctype.contains("json")
        || ctype.contains("xml")
}

fn now_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

/// 探一首歌：能真的吐出字节、不是 HTML/JSON 错误页、不是试听碎片。
pub async fn probe_song(ctx: &Ctx, song: &Song) -> ProbeResult {
    let url = song.download_url.trim();
    if url.is_empty() {
        return ProbeResult {
            playable: false,
            reason: "没有直链".into(),
            ..Default::default()
        };
    }
    let started = Instant::now();
    let mut req = ctx
        .http
        .get(url)
        .header(reqwest::header::USER_AGENT, PREVIEW_UA)
        .header(reqwest::header::ACCEPT, "*/*")
        .header(reqwest::header::RANGE, "bytes=0-1")
        .timeout(Duration::from_secs(12));
    for (name, value) in &song.headers {
        if let (Ok(h), Ok(v)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            req = req.header(h, v);
        }
    }

    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return ProbeResult {
                playable: false,
                reason: format!("连接失败 {}", short_err(&err)),
                ms: now_ms(started),
                ..Default::default()
            }
        }
    };

    let status = resp.status().as_u16();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let size = total_size(resp.headers());
    let mut out = ProbeResult {
        playable: false,
        reason: String::new(),
        size,
        ctype: ctype.clone(),
        status,
        ms: 0,
    };

    if status != 200 && status != 206 {
        out.reason = format!("上游 {status}");
        out.ms = now_ms(started);
        return out;
    }
    if looks_like_text(&ctype) {
        let shown = if ctype.is_empty() { "未知类型" } else { &ctype };
        out.reason = format!("返回的不是音频（{shown}）");
        out.ms = now_ms(started);
        return out;
    }

    let mut resp = resp;
    let head = match resp.chunk().await {
        Ok(Some(chunk)) => chunk,
        Ok(None) => {
            out.reason = "空响应".into();
            out.ms = now_ms(started);
            return out;
        }
        Err(err) => {
            out.reason = format!("连接失败 {}", short_err(&err));
            out.ms = now_ms(started);
            return out;
        }
    };
    if head.is_empty() {
        out.reason = "空响应".into();
        out.ms = now_ms(started);
        return out;
    }
    let min_bytes = ctx.cfg.probe_min_bytes;
    if size > 0 && size < min_bytes {
        out.reason = format!("只有试听片段（{size} 字节）");
        out.ms = now_ms(started);
        return out;
    }
    out.playable = true;
    out.reason = String::new();
    out.ms = now_ms(started);
    out
}

fn short_err(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "Timeout".to_string()
    } else if err.is_connect() {
        "ConnectError".to_string()
    } else {
        err.to_string()
    }
}

/// 一条请求 → 一首歌（token 优先，其次 source+id 回源）。
async fn probe_one(ctx: &Ctx, registry: &Registry, raw: &ProbeRequest) -> Result<ProbeResult> {
    let token = raw.token.trim();
    let song = if !token.is_empty() {
        ctx.caches.get_token(token)
    } else {
        None
    };
    let song = match song {
        Some(song) => song,
        None => {
            let class = normalize_source(&raw.source).ok_or_else(|| {
                SourceError::api(400, "缺少 token 或 source+id")
            })?;
            let sid = raw.id.trim();
            if sid.is_empty() {
                return Err(SourceError::api(400, "缺少 token 或 source+id"));
            }
            resolve_song(
                ctx,
                registry,
                class,
                sid,
                &clean_field(&raw.name),
                &clean_field(&raw.singer),
            )
            .await?
        }
    };
    Ok(probe_song(ctx, &song).await)
}

fn entry_of(result: &ProbeResult) -> ProbeEntry {
    ProbeEntry {
        playable: result.playable,
        size: if result.size > 0 {
            Some(result.size)
        } else {
            None
        },
        bitrate: 0,
        content_type: result.ctype.clone(),
        reason: result.reason.clone(),
    }
}

fn item_from_entry(key: String, entry: &ProbeEntry) -> ProbeItem {
    ProbeItem {
        key,
        playable: entry.playable,
        definitive: true,
        reason: entry.reason.clone(),
        size: entry.size.unwrap_or(0),
        ctype: entry.content_type.clone(),
        status: 0,
        ms: 0,
        cached: true,
    }
}

/// `/probe`：批量探活，命中缓存直接返回，到点没解析出来的标 `definitive=false`。
pub async fn do_probe(
    ctx: &Ctx,
    registry: Arc<Registry>,
    items: Vec<ProbeRequest>,
    budget: f64,
) -> Result<ProbeResponse> {
    if items.is_empty() {
        return Err(SourceError::api(400, "items is required"));
    }
    let budget = if budget.is_finite() {
        budget.clamp(3.0, 30.0)
    } else {
        12.0
    };

    let mut results: Vec<ProbeItem> = Vec::new();
    let mut pending: Vec<ProbeRequest> = Vec::new();
    for raw in items.into_iter().take(PROBE_MAX_ITEMS) {
        let key = raw.cache_key();
        if let Some(entry) = ctx.caches.get_probe(&key) {
            results.push(item_from_entry(key, &entry));
            continue;
        }
        pending.push(ProbeRequest { key, ..raw });
    }
    if pending.is_empty() {
        return Ok(ProbeResponse {
            items: results,
            budget,
        });
    }

    let deadline = Instant::now() + Duration::from_secs_f64(budget);
    let workers = ctx.cfg.probe_workers.max(1);
    let sem = Arc::new(tokio::sync::Semaphore::new(workers));
    let mut set: tokio::task::JoinSet<(String, Result<ProbeResult>)> = tokio::task::JoinSet::new();
    let mut inflight: HashMap<tokio::task::Id, String> = HashMap::new();

    for raw in pending {
        let ctx = ctx.clone();
        let registry = registry.clone();
        let sem = sem.clone();
        let key = raw.key.clone();
        let inflight_key = key.clone();
        let handle = set.spawn(async move {
            let _permit = sem.acquire().await;
            let res = probe_one(&ctx, &registry, &raw).await;
            (key, res)
        });
        inflight.insert(handle.id(), inflight_key);
    }

    while !inflight.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, set.join_next_with_id()).await {
            Ok(Some(Ok((id, (key, res))))) => {
                inflight.remove(&id);
                let item = match res {
                    Ok(result) => {
                        ctx.caches.put_probe(&key, &entry_of(&result));
                        ProbeItem {
                            key,
                            playable: result.playable,
                            definitive: true,
                            reason: result.reason,
                            size: result.size,
                            ctype: result.ctype,
                            status: result.status,
                            ms: result.ms,
                            cached: false,
                        }
                    }
                    Err(err) => ProbeItem {
                        key,
                        playable: false,
                        definitive: true,
                        reason: err.to_string(),
                        ..Default::default()
                    },
                };
                results.push(item);
            }
            Ok(Some(Err(err))) => {
                let key = inflight.remove(&err.id()).unwrap_or_default();
                results.push(ProbeItem {
                    key,
                    playable: false,
                    definitive: true,
                    reason: err.to_string(),
                    ..Default::default()
                });
            }
            Ok(None) => break,
            Err(_elapsed) => break,
        }
    }

    // 到点还没解析出来：对用户来说就是「点了也放不出来」，但这是超时而非定论。
    let reason = format!("解析超时（>{} 秒）", budget as i64);
    let mut leftovers: Vec<String> = inflight.into_values().collect();
    leftovers.sort();
    for key in leftovers {
        results.push(ProbeItem {
            key,
            playable: false,
            definitive: false,
            reason: reason.clone(),
            ..Default::default()
        });
    }
    set.abort_all();

    tracing::info!("probe results={} budget={:.1}s", results.len(), budget);
    Ok(ProbeResponse {
        items: results,
        budget,
    })
}

/// 探活并给出「是否可用 + 原因」的简短结论（给 `/preview` 与前端徽标用）。
pub fn hint_of(result: &ProbeResult) -> (bool, String) {
    if result.playable {
        return (true, String::new());
    }
    let reason = if result.reason.is_empty() {
        "不可播放".to_string()
    } else {
        result.reason.clone()
    };
    (false, reason)
}

/// 把探测结果映射成缓存条目（供 server 侧复用）。
pub fn cache_entry(result: &ProbeResult) -> ProbeEntry {
    entry_of(result)
}

/// 从 JSON 里宽松读一个字符串（`/probe` 的 items 可能来自前端任意结构）。
pub fn json_str(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 给日志用：`alias:id` 的短描述。
pub fn describe(song: &Song) -> String {
    format!("{}:{}", alias_of(&song.source), song.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_prefers_explicit_key() {
        let raw = ProbeRequest {
            key: " k1 ".into(),
            source: crate::KEY_WY.into(),
            id: "123".into(),
            ..Default::default()
        };
        assert_eq!(raw.cache_key(), "k1");
        let raw = ProbeRequest {
            source: crate::KEY_WY.into(),
            id: "123".into(),
            ..Default::default()
        };
        assert_eq!(raw.cache_key(), "netease:123");
    }

    #[test]
    fn text_content_types_are_rejected() {
        assert!(looks_like_text("text/html"));
        assert!(looks_like_text("application/json"));
        assert!(looks_like_text("application/xml"));
        assert!(looks_like_text("text/plain"));
        assert!(!looks_like_text("audio/mpeg"));
        assert!(!looks_like_text("application/octet-stream"));
        assert!(!looks_like_text(""));
    }

    #[test]
    fn total_size_reads_content_range_first() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("content-range", "bytes 0-1/12345".parse().unwrap());
        headers.insert("content-length", "2".parse().unwrap());
        assert_eq!(total_size(&headers), 12345);

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("content-length", "2048".parse().unwrap());
        assert_eq!(total_size(&headers), 2048);

        // 非法 Content-Range 退回 Content-Length
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("content-range", "bytes 0-1/*".parse().unwrap());
        headers.insert("content-length", "77".parse().unwrap());
        assert_eq!(total_size(&headers), 77);

        assert_eq!(total_size(&reqwest::header::HeaderMap::new()), 0);
    }

    #[test]
    fn hint_of_reports_reason() {
        let ok = ProbeResult {
            playable: true,
            ..Default::default()
        };
        assert_eq!(hint_of(&ok), (true, String::new()));
        let bad = ProbeResult {
            playable: false,
            reason: "上游 404".into(),
            ..Default::default()
        };
        assert_eq!(hint_of(&bad), (false, "上游 404".to_string()));
        let empty = ProbeResult::default();
        assert_eq!(hint_of(&empty), (false, "不可播放".to_string()));
    }

    #[test]
    fn json_str_is_lenient() {
        let value: Value = serde_json::json!({"a": " x ", "b": 7, "c": null});
        assert_eq!(json_str(&value, "a"), "x");
        assert_eq!(json_str(&value, "b"), "7");
        assert_eq!(json_str(&value, "c"), "");
        assert_eq!(json_str(&value, "missing"), "");
    }

    #[test]
    fn entry_roundtrip_keeps_reason() {
        let result = ProbeResult {
            playable: false,
            reason: "只有试听片段（1024 字节）".into(),
            size: 1024,
            ctype: "audio/mpeg".into(),
            status: 206,
            ms: 12,
        };
        let entry = cache_entry(&result);
        assert!(!entry.playable);
        assert_eq!(entry.size, Some(1024));
        assert_eq!(entry.content_type, "audio/mpeg");
        let item = item_from_entry("k".into(), &entry);
        assert_eq!(item.reason, "只有试听片段（1024 字节）");
        assert!(item.cached);
        assert!(item.definitive);
    }

    #[test]
    fn describe_uses_alias() {
        let song = Song {
            source: crate::KEY_WY.into(),
            id: "42".into(),
            ..Default::default()
        };
        assert_eq!(describe(&song), "netease:42");
    }
}
