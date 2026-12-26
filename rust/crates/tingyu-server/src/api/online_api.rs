//! 在线音源相关路由：只做参数整理与信封，业务在 `domain::online::OnlineBackend`。

use std::collections::HashMap;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{Stream, StreamExt};
use serde_json::{json, Value};
use tingyu_sources::search as sources_search;

use super::{auth, json_body, St};
use crate::envelope::{ok, ApiError};

/// 用户设置「只用 LX 脚本源」（`settings.lxOnly`）。
///
/// 在线取链/试听/下载/直链代理都统一读这一处：开启后 `PlayRequest.lx_only`
/// 为真，先走（且只走）自定义源脚本，不再先打原生音源接口。
fn lx_only_setting(st: &crate::AppState) -> bool {
    st.db.settings().lx_only
}

/// 用户设置的三项自定义源取链策略（优先脚本 / 固定顺序 / 只用首选脚本）。
///
/// 与 `lxOnly` 一样，只在这里读一次，拼进 `PlayRequest.lx_policy`；
/// 在线试听、解析、下载都走同一个入口，保证设置页开关对全链路生效。
fn lx_policy_setting(st: &crate::AppState) -> tingyu_core::online::LxPolicy {
    let s = st.db.settings();
    tingyu_core::online::LxPolicy {
        first: s.lx_first,
        fixed_order: s.lx_fixed_order,
        top_only: s.lx_top_only,
    }
}

/// 上游故障码前缀：core 侧封面/抓图的错误串写成 `"[404] 源站没有这张图（HTTP 404）"`，
/// 与 bridge 在 `domain::core_backend` 导出的 `error_status` / `strip_status_prefix` 同一格式。
///
/// 这里留一份**等价本地解析**是为了两边不必同时落地（谁先合都不会把树写红）；
/// 等 `core_backend::error_status` 进树后，这两支可以直接换成对它的调用。
fn parse_status_prefix(msg: &str) -> Option<(u16, &str)> {
    let rest = msg.strip_prefix('[')?;
    let (code, detail) = rest.split_once("] ")?;
    Some((code.trim().parse::<u16>().ok()?, detail))
}

fn map_err(e: String) -> ApiError {
    // 上游故障（404/403/429/502/504）要还原成真码：一律折 400 会让前端把
    // 「源站没有这张图」当成自己参数写错，而 5xx 折 400 更会掩盖故障。
    if let Some((code, detail)) = parse_status_prefix(&e) {
        let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
        return ApiError::new(status, detail.to_string());
    }
    if e == crate::domain::online::NOT_CONFIGURED {
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, e)
    } else {
        ApiError::bad_request(e)
    }
}

/// 源没给质量标签时按实际拿到扩展名反推，避免「显示 flac、文件是 mp3」。
fn quality_from_ext(ext: &str) -> String {
    match ext.trim().to_ascii_lowercase().as_str() {
        "flac" | "ape" | "wav" | "dsf" | "dff" | "aiff" => "flac".to_string(),
        "mp3" => "320k".to_string(),
        "m4a" | "aac" => "128k".to_string(),
        _ => String::new(),
    }
}

/// 下载请求里的「想要什么音质/格式」：`quality` 优先，其次 `prefer_format`，
/// 兼容键 `format` 排最后，全空给空串（= 源默认）。
fn first_wanted(quality: &str, prefer_format: &str, format: &str) -> String {
    for cand in [quality, prefer_format, format] {
        let v = cand.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    String::new()
}

/// `prefer_format` 有时直接写容器名（`flac`/`mp3`/`m4a`）；源回执没给扩展名时
/// 用它当下载落盘扩展名，避免队列按 Content-Type 猜成 `.bin`。
fn ext_from_wanted(wanted: &str) -> String {
    let v = wanted.trim().to_ascii_lowercase();
    match v.as_str() {
        "flac" | "ape" | "wav" | "dsf" | "dff" | "aiff" | "mp3" | "m4a" | "aac" | "ogg" | "opus" => v,
        _ => String::new(),
    }
}

pub async fn status(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let mut v = st.online.status();
    // `lxEnabled` 也别再写死 false：与 `/api/lx/status` 用同一份判据
    // （有启用脚本 = 可用），否则同一个页面两个接口互相打脸。
    let lx_enabled = st
        .online
        .call("lx.scripts", &json!({}))
        .await
        .ok()
        .map(|raw| shape_lx_status(Some(&raw)))
        .and_then(|s| s.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    if let Some(m) = v.as_object_mut() {
        m.insert("lxEnabled".into(), json!(lx_enabled));
        m.insert(
            "downloads".into(),
            serde_json::to_value(st.downloads.stats_for(&ctx.user, ctx.admin)).unwrap_or(json!({})),
        );
        // 直链白名单生效值：让「为什么 `?url=` 播不了」一眼能看见，而不是摸黑。
        let policy = st.cfg.direct_policy();
        let note = policy.describe();
        m.insert(
            "direct".into(),
            json!({
                "any": policy.any,
                "hosts": policy.extra,
                "official": tingyu_core::online::link::DIRECT_HOSTS.len(),
                "note": note,
            }),
        );
    }
    Ok(ok(v))
}

pub async fn search(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let term = crate::util::q_first(&q, &["q", "keyword", "name"]);
    if term.is_empty() {
        return Err(ApiError::bad_request("缺少搜索关键词"));
    }
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let (page, limit) = page_window(&q);
    let offset = (page - 1).saturating_mul(limit);
    let mut req = tingyu_core::online::search::SearchRequest::new(&term)
        .with_limit(limit)
        .with_offset(offset);
    if let Some(raw) = q.get("sources") {
        let list: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !list.is_empty() {
            req = req.with_sources(list);
        }
    }
    if let Some(prefer) = q.get("prefer") {
        if !prefer.trim().is_empty() {
            req.prefer_source = prefer.clone();
        }
    }
    let outcome = tingyu_core::online::search::collect(&core.ctx, &core.registry, &req)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    let mut body = shape_search(outcome.to_json(), page, limit);
    // 已下载过的在线曲目补 `local` / `localPath` / `localId`（列表徽标 + 本地优先播放）。
    crate::domain::core_backend::annotate_local_items(st.db.as_ref(), &mut body);
    Ok(ok(body))
}

/// 解析搜索分页窗口：`limit` 1..=200（默认 30），`page` 从 1 开始（默认 1，
/// 0/负数/非法值都按第 1 页处理）。
fn page_window(q: &HashMap<String, String>) -> (usize, usize) {
    let limit = crate::util::q_int_opt(q, "limit").unwrap_or(30).clamp(1, 200) as usize;
    let page = crate::util::q_int_opt(q, "page").unwrap_or(1).max(1) as usize;
    (page, limit)
}

/// 把源层 `Item` 的原始形状调成前端与官方 App 认的形状：
/// `duration` 统一成秒（源层是 `"3:51"` 文本 + `duration_s`），并补齐
/// `total` / `partial` / `token` / `songmid` / `cover` 这些前端直接读的键。
fn shape_search(mut v: Value, page: usize, limit: usize) -> Value {
    let mut total = 0i64;
    if let Some(arr) = v.get_mut("items").and_then(|x| x.as_array_mut()) {
        total = arr.len() as i64;
        for it in arr.iter_mut() {
            let sec = it.get("duration_s").and_then(|x| x.as_u64()).unwrap_or(0);
            it["duration"] = json!(sec as i64);
            it["duration_s"] = json!(sec as f64);
            for key in ["token", "songmid", "cover", "quality", "size"] {
                if it.get(key).map(|x| x.is_null()).unwrap_or(true) {
                    it[key] = if key == "size" { json!(0) } else { json!("") };
                }
            }
        }
    }
    v["total"] = json!(total);
    let partial = v
        .get("errors")
        .and_then(|e| e.as_array())
        .map(|e| !e.is_empty())
        .unwrap_or(false);
    v["partial"] = json!(partial);
    v["page"] = json!(page);
    v["limit"] = json!(limit);
    v["offset"] = json!((page - 1).saturating_mul(limit));
    // 满页就认为后面可能还有：宁可让前端多翻一页看到空结果，也不提前截断。
    v["has_more"] = json!(total >= limit as i64 && limit > 0);
    v
}

pub async fn url(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let id = crate::util::q_first(&q, &["id", "trackId", "onlineId"]);
    if source.is_empty() || id.is_empty() {
        return Err(ApiError::bad_request("缺少 source 或 id"));
    }
    let req = tingyu_core::online::PlayRequest {
        source,
        id,
        name: crate::util::q_trim(&q, "name").to_string(),
        singer: crate::util::q_trim(&q, "singer").to_string(),
        album: crate::util::q_trim(&q, "album").to_string(),
        duration: crate::util::q_int_opt(&q, "duration")
            .or_else(|| crate::util::q_int_opt(&q, "interval"))
            .unwrap_or(0) as i64,
        quality: crate::util::q_trim(&q, "quality"),
        stream: true,
        lx_only: lx_only_setting(&st),
        lx_policy: lx_policy_setting(&st),
    };
    let budget = tingyu_core::online::Budget::new(tingyu_core::online::RESOLVE_HARD_LIMIT);
    let played = core
        .play(&req, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({ "item": played })))
}

pub async fn cover(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::q_first(&q, &["id", "cover"]);
    if id.is_empty() {
        return Err(ApiError::bad_request("缺少 id"));
    }
    let size = crate::util::q_int_opt(&q, "size").unwrap_or(0) as i64;
    // 在线封面同样做缩略图：搜索结果/歌单行请求 size=96，卡片 160/320。
    // 首次从源站取原图后缩一次并落盘到 `.online-thumbs/`，之后直接读缓存。
    let want = matches!(size, 96 | 160 | 320).then_some(size as u32);
    if let Some(w) = want {
        let p = online_thumb_path(&st, &id, w);
        if let Ok(bytes) = tokio::fs::read(&p).await {
            return Ok(online_cover_response(bytes, Some(w)));
        }
    }
    match st.online.cover(&id, size).await {
        Ok(bytes) => {
            let mut out = bytes;
            let mut applied = None;
            if let Some(w) = want {
                if let Some((thumb, _ext)) = crate::api::media_api::resize_cover_bytes(&out, w) {
                    let p = online_thumb_path(&st, &id, w);
                    if let Some(parent) = p.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    if tokio::fs::write(&p, &thumb).await.is_ok() {
                        out = thumb;
                        applied = Some(w);
                    }
                }
            }
            Ok(online_cover_response(out, applied))
        }
        Err(e) => Ok(map_err(e).into_response()),
    }
}

fn online_thumb_path(st: &crate::AppState, id: &str, width: u32) -> std::path::PathBuf {
    let mut h = crate::sha256::Sha256::new();
    h.update(id.as_bytes());
    let name = h.finish_hex();
    st.covers()
        .dir()
        .join(".online-thumbs")
        .join(format!("{name}@{width}.img"))
}

/// 在线封面响应：`applied` 为实际缩到的宽度，`None` 表示原图。
fn online_cover_response(bytes: Vec<u8>, applied: Option<u32>) -> Response {
    let mime = crate::util::mime_for_cover(&bytes);
    let mut resp = Response::new(axum::body::Body::from(bytes));
    if let Ok(v) = header::HeaderValue::from_str(mime) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=86400"),
    );
    let applied_val = applied
        .and_then(|w| header::HeaderValue::from_str(&w.to_string()).ok())
        .unwrap_or_else(|| header::HeaderValue::from_static("none"));
    resp.headers_mut()
        .insert("X-Cover-Size-Applied", applied_val);
    resp
}

pub async fn lyric(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let name = crate::util::q_first(&q, &["name", "title"]);
    if source.is_empty() {
        return Err(ApiError::bad_request("缺少 source"));
    }
    if name.is_empty() {
        return Err(ApiError::bad_request("缺少 name"));
    }
    let singer = crate::util::q_trim(&q, "singer").to_string();
    // 所播曲目的源内 id（可选）：有就按 id 精确取词，时间轴与这一版音频一致；
    // 老客户端不带 id 时仍按 歌名 + 歌手 搜索。
    let song_id = crate::util::q_first(&q, &["id", "songId", "songmid"]);
    // 取词总预算：按 id 精确取词与按歌名兜底共用这一份额度（`lyric_by_id`
    // 内部在剩余预算内回退），避免上游慢时把前端拖到几十秒。
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(12));
    let got = if song_id.is_empty() {
        core.resolver
            .lyric_full(&source, &name, &singer, &budget)
            .await
    } else {
        core.resolver
            .lyric_full_by_id(&source, &song_id, &name, &singer, &budget)
            .await
    }
    .map_err(lyric_err)?;
    if got.lyric.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "该版本没有歌词".to_string(),
        ));
    }
    Ok(ok(lyric_body(&got.lyric, &got.trans, &source)))
}

/// `/api/online/lyric` 的响应体：保留 `lyric`/`trans`/`source`/`has_lyric`。
/// `trans` 为源返回的翻译 LRC（没有翻译时为空串）。
fn lyric_body(lyric: &str, trans: &str, source: &str) -> Value {
    json!({
        "lyric": lyric,
        "trans": trans,
        "source": source,
        "has_lyric": !lyric.trim().is_empty(),
    })
}

/// 取词错误映射：超时用 504 + 可操作文案；「源没有歌词能力 / 查不到词」
/// 统一成 404「该版本没有歌词」；其它错误保留原状态码与详情。
fn lyric_err(e: tingyu_core::online::OnlineError) -> ApiError {
    use tingyu_core::online::ErrKind;
    match e.kind() {
        ErrKind::Budget => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "取歌词超时，换一条试试".to_string(),
        ),
        ErrKind::NotFound | ErrKind::Unsupported => {
            ApiError::new(StatusCode::NOT_FOUND, "该版本没有歌词".to_string())
        }
        _ => map_err(e.to_string()),
    }
}

/// `GET /api/online/comments?source=&id=&name=&singer=&limit=&offset=`
///
/// 只读评论区：网易云歌曲评论（热门在前、最新在后）。`limit` 默认 20、上限 50，
/// `offset` 默认 0。`source` 为 wy/netease 且 `id` 非空时直接按 id 取；否则按
/// `name + singer` 搜索网易云第一首匹配歌曲再取。
pub async fn online_comments(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let id = crate::util::q_first(&q, &["id", "songId", "songmid"]);
    let name = crate::util::q_first(&q, &["name", "title"]);
    let singer = crate::util::q_trim(&q, "singer").to_string();
    if id.is_empty() && name.is_empty() {
        return Err(ApiError::bad_request("缺少 id 或 name"));
    }
    let limit = crate::util::q_int_opt(&q, "limit")
        .unwrap_or(20)
        .clamp(1, 50) as i64;
    let offset = crate::util::q_int_opt(&q, "offset").unwrap_or(0).max(0) as i64;
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(12));
    let (items, has_more) = core
        .resolver
        .comments(&source, &id, &name, &singer, limit, offset, &budget)
        .await
        .map_err(comments_err)?;
    Ok(ok(json!({
        "items": items,
        "hasMore": has_more,
    })))
}

/// 取评论错误映射：预算用尽 504；查不到 404；参数/源不支持 400；上游故障 502。
fn comments_err(e: tingyu_core::online::OnlineError) -> ApiError {
    use tingyu_core::online::ErrKind;
    let status = match e.kind() {
        ErrKind::Budget | ErrKind::Cancelled => StatusCode::GATEWAY_TIMEOUT,
        ErrKind::NotFound => StatusCode::NOT_FOUND,
        ErrKind::Http4xx | ErrKind::Validation | ErrKind::Unsupported => StatusCode::BAD_REQUEST,
        ErrKind::Config => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::new(status, e.to_string())
}

pub async fn charts(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let kind = crate::util::q_first_or(&q, &["type", "kind"], "hot");
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(20).clamp(1, 100) as usize;
    let req = json!({ "kind": kind, "limit": limit });
    st.online.call("charts", &req).await.map(ok).map_err(map_err)
}

pub async fn download(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    if body.is_empty() {
        return Err(ApiError::bad_request("参数错误"));
    }
    #[derive(serde::Deserialize)]
    struct In {
        #[serde(default)]
        source: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        singer: String,
        #[serde(default)]
        album: String,
        #[serde(default)]
        duration: i64,
        #[serde(default)]
        quality: String,
        /// 期望格式/质量。Go 版下载页把「音质」和「格式」分开传，这里两者都收：
        /// `quality` 优先，其次 `prefer_format`，兼容键 `format` 排最后。
        #[serde(default)]
        prefer_format: String,
        #[serde(default)]
        format: String,
    }
    let input: In = json_body(&body, 1 << 20, "参数错误")?;
    if input.source.trim().is_empty() || input.id.trim().is_empty() {
        return Err(ApiError::bad_request("缺少源或曲目 id"));
    }
    // 与 `POST /api/online/download/batch` 同规则：quality 优先，空则退回
    // prefer_format（兼容 `format`）。之前单首只读 quality，前端传 prefer_format
    // 会被静默吞掉，取链按默认音质走 —— 用户选的无损变成 mp3 也没提示。
    let wanted = first_wanted(&input.quality, &input.prefer_format, &input.format);
    let req = tingyu_core::online::PlayRequest {
        source: input.source.clone(),
        id: input.id.clone(),
        name: input.name.clone(),
        singer: input.singer.clone(),
        album: input.album.clone(),
        duration: input.duration,
        quality: wanted.clone(),
        stream: false,
        lx_only: lx_only_setting(&st),
        lx_policy: lx_policy_setting(&st),
    };
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(45));
    let played = core.play(&req, &budget).await.map_err(|e| map_err(e.to_string()))?;
    let mut dreq = tingyu_core::online::DownloadRequest::new(
        // 源以「真的取到链的那个」为准；只有回执没带源时才退回请求里声明的。
        if played.source.trim().is_empty() { &input.source } else { &played.source },
        &played.id,
        &played.name,
        &played.singer,
        &played.url,
    );
    dreq.album = played.album.clone();
    dreq.quality = if played.quality.is_empty() {
        let from_ext = quality_from_ext(&played.ext);
        if from_ext.is_empty() { wanted.clone() } else { from_ext }
    } else {
        played.quality.clone()
    };
    dreq.ext = if played.ext.trim().is_empty() {
        ext_from_wanted(&wanted)
    } else {
        played.ext.clone()
    };
    dreq.headers = played.headers.clone();
    dreq.dest_dir = st.cfg.data_dir.join("downloads");
    dreq.user = ctx.user.clone();
    let task = st.dl_queue.enqueue(dreq).map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({ "ok": true, "task": task })))
}

pub async fn cover_backfill(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    // Go 版 handleOnlineCoverBackfill 走的是 requireAdmin：这条会批量改写曲库封面。
    admin(&st, &headers, &method, &q)?;
    // body 优先（`POST {"limit":10,"dryRun":true,"source":"kugou"}`），
    // query 兜底（老客户端是 `GET ?limit=`，参数名沿用）。
    let mut req = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_else(|_| json!({}))
    };
    if !req.is_object() {
        req = json!({});
    }
    if let Some(n) = crate::util::q_int_opt(&q, "limit") {
        if req.get("limit").is_none() {
            req["limit"] = json!(n);
        }
    }
    if req.get("dryRun").is_none() {
        if let Some(v) = q.get("dryRun").or_else(|| q.get("dry_run")) {
            let on = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
            req["dryRun"] = json!(on);
        }
    }
    if req.get("source").is_none() {
        if let Some(v) = q.get("source") {
            if !v.trim().is_empty() {
                req["source"] = json!(v);
            }
        }
    }
    st.online
        .call("cover_backfill", &req)
        .await
        .map(ok)
        .map_err(map_err)
}

pub async fn covers_enrich(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let _ = body;
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(50).clamp(1, 500) as usize;
    st.online.covers_enrich(limit).await.map(ok).map_err(map_err)
}

pub async fn scrape(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    // Go `api.go:184`：`POST /api/scrape` = auth + requireAdmin —— 刮削会改写曲库
    // 标签并往磁盘写封面/歌词，普通账号不能碰。
    admin(&st, &headers, &method, &q)?;
    let req: Value = if body.is_empty() {
        json!({})
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    st.online.scrape(&req).await.map(ok).map_err(map_err)
}

pub async fn lx_status(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    // 不再返回恒定假值：宿主是否在跑、脚本库里有几个脚本、几个启用、可用源是哪几个
    // 全部现读（数据源与 `/api/lx/scripts`、`/api/lx/search` 的 `lxSources` 同一处）。
    // 形状对齐前端 `tingyu-web/src/api.rs` 的 `LxStatus`：
    // enabled / hostRunning / hostBase / scripts / enabledScripts / sources / note。
    let raw = st.online.call("lx.scripts", &json!({})).await;
    Ok(ok(shape_lx_status(raw.ok().as_ref())))
}

/// `GET /api/lx/routing`：每个在线平台当前的脚本尝试顺序 + 调度参数。
///
/// 鉴权与 `/api/lx/status` 相同（有效登录 token 即可）。回执形状：
/// `{"config":{wave,cheapTop,attemptTimeoutSecs,linkBudgetSecs,memoTtlSecs},
/// "sources":[{source,platform,native,scripts:[{id,name,version,enabled,
/// rank,ok,fail,rate,order}]}]}`。
pub async fn lx_routing(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    st.online
        .call("lx.routing", &json!({}))
        .await
        .map(ok)
        .map_err(map_err)
}

/// 把 `/api/lx/scripts` 的原始回执照成 `LxStatus`。
///
/// `raw=None` 表示后端没装（`lx.scripts` 直接报 NOT_CONFIGURED）：此时如实给
/// 「未配置」而不是伪装成「宿主没起」，两者在排障时是不同结论。
///
/// 语义分工（宿主没起 ≠ 功能坏）：
/// - `enabled`   = 至少有一个脚本在某个源上启用（功能面是否可用）
/// - `hostRunning` / `hostBase` = 子进程宿主真实状态（懒启动，没起是正常的）
/// - `scripts` / `enabledScripts` = 脚本库总数 / 至少启用一次的脚本数
/// - `sources`   = 当前可用 LX 源键（与 `/api/lx/search` 的 `lxSources` 同集合）
fn shape_lx_status(raw: Option<&Value>) -> Value {
    let Some(v) = raw else {
        return json!({
            "enabled": false,
            "hostRunning": false,
            "hostBase": "",
            "scripts": 0,
            "enabledScripts": 0,
            "sources": [],
            "note": "在线音源后端未配置（内置源与洛雪脚本都不可用）",
        });
    };

    let scripts = v
        .get("scripts")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let total = scripts.len() as i64;

    // 单个脚本是否启用：`enabled` 是 {源键: bool}；任一为 true 即算「启用中」。
    let script_enabled = |s: &Value| -> Vec<String> {
        s.get("enabled")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter(|(_, on)| on.as_bool().unwrap_or(false))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut enabled_scripts = 0i64;
    let mut live: Vec<String> = Vec::new();
    for s in scripts {
        let keys = script_enabled(s);
        if !keys.is_empty() {
            enabled_scripts += 1;
            for k in keys {
                // 脚本声明 key 可能是别名（如 bilibili/soda），而 routing 的 sources
                // 用规范 key（bili/qs）；两边先归一再比较，否则状态里会漏掉这些源。
                let canonical = tingyu_core::online::lx::canonical_source(&k);
                if !canonical.is_empty() && !live.contains(&canonical) {
                    live.push(canonical);
                }
            }
        }
    }

    // 源顺序按后端给的规范顺序（SOURCE_KEYS）过滤，保证两次请求顺序稳定。
    let sources: Vec<String> = v
        .get("sources")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|k| live.iter().any(|l| l == k))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| {
            let mut l = live.clone();
            l.sort();
            l
        });

    let running = v
        .get("host")
        .and_then(|h| h.get("running"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let base = v
        .get("host")
        .and_then(|h| h.get("base"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let can_start = v
        .get("host")
        .and_then(|h| h.get("canStart"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let host_reason = v
        .get("host")
        .and_then(|h| h.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let enabled = enabled_scripts > 0;
    let note = if total == 0 {
        "脚本库里还没有脚本，可在设置页导入".to_string()
    } else if !enabled {
        format!("已导入 {total} 个脚本，但没有在任一源上启用")
    } else if running {
        format!("宿主运行中（{base}），可用源：{}", sources.join(","))
    } else if can_start {
        if host_reason.is_empty() {
            "宿主未启动，可在设置页启动（懒启动：首次取链也会自动拉起）".to_string()
        } else {
            format!("宿主未启动：{host_reason}")
        }
    } else {
        "当前后端使用进程内宿主，不需要子进程".to_string()
    };

    json!({
        "enabled": enabled,
        "hostRunning": running,
        "hostBase": base,
        "scripts": total,
        "enabledScripts": enabled_scripts,
        "sources": sources,
        "note": note,
    })
}

pub async fn lx_search(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let req: Value = if body.is_empty() {
        json!({})
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    st.online.lx_search(&req).await.map(ok).map_err(map_err)
}

pub async fn lx_play(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let req: Value = if body.is_empty() {
        json!({})
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    st.online.lx_play(&req).await.map(ok).map_err(map_err)
}

// ── 其余 online / lx 操作：统一走 `Online::call(op, req)` ────────────────
//
// 这些接口的语义随后端而异（内置源 / sidecar / 洛雪脚本各有一套），HTTP 层
// 只负责把 query + body 合成一个请求对象交下去，后端按 `op` 分派。后端没装
// 时统一 503「在线音源未配置」——路由本身必须先存在，否则客户端会把它当成
// 「服务端版本过低」。

fn merge_req(q: &HashMap<String, String>, body: &Bytes) -> Value {
    let mut req: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
    };
    if let Some(obj) = req.as_object_mut() {
        for (k, v) in q.iter() {
            obj.entry(k.clone()).or_insert_with(|| json!(v));
        }
    }
    req
}

macro_rules! online_op {
    ($name:ident, $op:literal, $guard:ident) => {
        pub async fn $name(
            State(st): State<St>,
            headers: HeaderMap,
            method: Method,
            Query(q): Query<HashMap<String, String>>,
            body: Bytes,
        ) -> Result<Response, ApiError> {
            $guard(&st, &headers, &method, &q)?;
            let req = merge_req(&q, &body);
            st.online.call($op, &req).await.map(ok).map_err(map_err)
        }
    };
    ($name:ident, $op:literal, $guard:ident, id) => {
        pub async fn $name(
            State(st): State<St>,
            headers: HeaderMap,
            method: Method,
            Query(q): Query<HashMap<String, String>>,
            axum::extract::Path(id): axum::extract::Path<String>,
            body: Bytes,
        ) -> Result<Response, ApiError> {
            $guard(&st, &headers, &method, &q)?;
            let mut req = merge_req(&q, &body);
            if let Some(obj) = req.as_object_mut() {
                obj.insert("id".to_string(), json!(id));
            }
            st.online.call($op, &req).await.map(ok).map_err(map_err)
        }
    };
    // 带登录用户：`playlist.*` 按 `owner`/`user` 隔离，HTTP 层只做身份注入，
    // 不复制一份鉴权逻辑 —— 身份直接取 `$guard`（`auth`）已经解出的那个。
    ($name:ident, $op:literal, $guard:ident, user) => {
        pub async fn $name(
            State(st): State<St>,
            headers: HeaderMap,
            method: Method,
            Query(q): Query<HashMap<String, String>>,
            body: Bytes,
        ) -> Result<Response, ApiError> {
            let ctx = $guard(&st, &headers, &method, &q)?;
            let mut req = merge_req(&q, &body);
            inject_identity(&mut req, &ctx);
            st.online.call($op, &req).await.map(ok).map_err(map_err)
        }
    };
    // 路径参数 + 登录身份：`playlist.import.get` 之类既要 `id` 又要做归属校验的端点。
    ($name:ident, $op:literal, $guard:ident, id, user) => {
        pub async fn $name(
            State(st): State<St>,
            headers: HeaderMap,
            method: Method,
            Query(q): Query<HashMap<String, String>>,
            axum::extract::Path(id): axum::extract::Path<String>,
            body: Bytes,
        ) -> Result<Response, ApiError> {
            let ctx = $guard(&st, &headers, &method, &q)?;
            let mut req = merge_req(&q, &body);
            if let Some(obj) = req.as_object_mut() {
                obj.insert("id".to_string(), json!(id));
            }
            inject_identity(&mut req, &ctx);
            st.online.call($op, &req).await.map(ok).map_err(map_err)
        }
    };
}

/// 把登录身份写进请求对象（`playlist.import` / `playlist.favorite` 用）。
///
/// 前端传的同名键一律以服务端解出的身份为准：否则谁都能给 `owner` 塞别人的
/// 用户名，把曲目导入到别人的歌单里。
fn inject_identity(req: &mut Value, ctx: &crate::auth::Ctx) {
    if let Some(obj) = req.as_object_mut() {
        obj.insert("user".to_string(), json!(ctx.user));
        obj.insert("owner".to_string(), json!(ctx.user));
        obj.insert("admin".to_string(), json!(ctx.admin));
    }
}

use super::admin;

online_op!(online_health, "health", auth);

/// `GET /api/online/setup`：环境自检。
///
/// 与 `online_op!` 生成的直通不同，这里对 `host.canStart` 做一次**语义收正**：
/// 后端（`domain::core_backend::setup`）直接把 `host_status()` 的 canStart 透出，
/// 而那个值只表示「当前后端允许拉起子进程」，与「此刻还该不该拉起」是两回事 ——
/// 宿主已经在跑时再回 `canStart=true`，前端就会把「启动」按钮显示成可点，
/// 用户点下去得到一句「已在运行」。所以对外统一成 `installed && !running`：
/// 只有「装了 + 没在跑」才需要（也才允许）启动。
///
/// 顺带把 `host.canStart` 的旧值留在 `host.startable` 里：后端语义没被丢掉，
/// 排查时可对照，前端仍只读 `canStart`。
pub async fn online_setup(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let req = merge_req(&q, &body);
    let mut v = st.online.call("setup", &req).await.map_err(map_err)?;
    normalize_setup_host(&mut v);
    Ok(ok(v))
}

/// 把 `host.canStart` 收敛成「装了且没在跑」。
///
/// 纯函数，便于单测；字段缺失时不做任何编造（后端没给 `running`/`installed`
/// 就不改，宁可少给也不要凭空造状态）。
fn normalize_setup_host(v: &mut Value) {
    let Some(host) = v.get_mut("host").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(installed) = host.get("installed").and_then(Value::as_bool) else {
        return;
    };
    let Some(running) = host.get("running").and_then(Value::as_bool) else {
        return;
    };
    if let Some(prev) = host.get("canStart").cloned() {
        host.insert("startable".to_string(), prev);
    }
    host.insert("canStart".to_string(), json!(installed && !running));
}

// ── 流式搜索（NDJSON 逐源 flush）─────────────────────────────────────────

/// 把引擎事件映射成一行 NDJSON。
///
/// 形状对齐 Go `streamGoSearch`（`online.go:3249-3297`）：只有 `source` / `error` /
/// `done` 三类行，**没有 meta 行**，时间字段叫 `ms`。多出来的 `count` / `kind` /
/// `total` / `cancelled` 是纯附加字段：Go 的 `matchStreamWriter` 也会往 `source`
/// 行补 `count`，剩下的让前端能区分「预算超时截断」与「真的没结果」。
fn search_event_line(ev: &sources_search::SearchEvent) -> Option<Vec<u8>> {
    use sources_search::SearchEvent as Ev;
    let v = match ev {
        Ev::Meta { .. } => return None,
        Ev::Source {
            source,
            items,
            elapsed_ms,
        } => json!({
            "type": "source",
            "source": source,
            "items": items,
            "count": items.len(),
            "ms": elapsed_ms,
        }),
        Ev::Error { source, error, kind } => json!({
            "type": "error",
            "source": source,
            "error": error,
            "kind": kind,
        }),
        Ev::Done {
            total,
            elapsed_ms,
            cancelled,
        } => json!({
            "type": "done",
            "total": total,
            "ms": elapsed_ms,
            "cancelled": cancelled,
        }),
    };
    let mut line = serde_json::to_vec(&v).ok()?;
    line.push(b'\n');
    Some(line)
}

/// 事件通道 → NDJSON 字节流：每收到一个事件就产出一块，`Body::from_stream` 逐块 flush。
///
/// 客户端断开时这边的 `Receiver` 被 drop，`spawn_search_stream` 下一次 `send` 失败
/// （它用 `let _ =` 忽略），剩余源在搜索总预算内自然收尾 —— 不为已经走掉的浏览器
/// 把源站打满。
fn ndjson_stream(
    rx: tokio::sync::mpsc::Receiver<sources_search::SearchEvent>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures::stream::unfold(rx, |mut rx| async move {
        loop {
            let ev = rx.recv().await?;
            if let Some(line) = search_event_line(&ev) {
                return Some((Ok(Bytes::from(line)), rx));
            }
        }
    })
}

/// `GET /api/online/search/stream`：真流式 NDJSON（哪个源先回就先推哪一行）。
pub async fn online_search_stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let keyword = {
        let v = crate::util::q_trim(&q, "q");
        if v.is_empty() {
            crate::util::q_trim(&q, "keyword")
        } else {
            v
        }
    };
    if keyword.is_empty() {
        return Err(ApiError::bad_request("缺少搜索关键词"));
    }
    let sources: Vec<String> = crate::util::q_trim(&q, "sources")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let limit = crate::util::q_int_opt(&q, "limit")
        .unwrap_or(30)
        .clamp(1, 200) as usize;
    let mut opts = sources_search::SearchOptions::new(&keyword, sources.as_slice(), limit);
    let quality = crate::util::q_trim(&q, "quality");
    if let Some(qv) = tingyu_sources::quality::Quality::parse(&quality) {
        opts.quality = qv;
    }

    let core = st
        .core_online
        .clone()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                crate::domain::online::NOT_CONFIGURED,
            )
        })?;
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    tokio::spawn(async move {
        sources_search::spawn_search_stream(core.ctx.clone(), core.registry.clone(), opts, tx).await;
    });

    let mut resp = Response::new(Body::from_stream(ndjson_stream(rx)));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // nginx 之类的反代会攒满 buffer 再发，明确让它别攒。
    h.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(resp)
}

// ── 试听（音频字节代理，Range 透传）──────────────────────────────────────

/// `Range: bytes=START-…` 的起点。
///
/// 只认单区间、且起点是显式数字；尾段（`bytes=-N`）与多区间返回 `None`，交给
/// 上游自己解释（Range 透传后上游基本都认）。
fn range_start(raw: &str) -> Option<u64> {
    let spec = raw.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, _b) = spec.split_once('-')?;
    let a = a.trim();
    if a.is_empty() {
        return None;
    }
    a.parse::<u64>().ok()
}

/// 解析 `bytes=a-b` 的**尾偏移** `b`；`bytes=a-`（开到 EOF）/ 尾段 `bytes=-N` /
/// 多区间 / 垃圾一律 `None`（交给「切到 EOF」的默认口径）。
fn range_end(raw: &str) -> Option<u64> {
    let spec = raw.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    if a.trim().is_empty() {
        return None;
    }
    let b = b.trim();
    if b.is_empty() {
        return None;
    }
    b.parse::<u64>().ok()
}

/// 上游不认 Range 时本地裁切：丢掉前 `skip` 字节，再最多吐 `take` 字节。
///
/// `take` 用尽后流自然结束 —— drop 掉的是 reqwest 的 `bytes_stream`，上游连接
/// 随之中止，所以「只要 1KB 的 seek」不会把整首 5MB 拉完。
fn slice_stream(
    inner: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>,
    skip: u64,
    take: Option<u64>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
    futures::stream::unfold(
        (inner, skip, take),
        |(mut s, mut left, mut room)| async move {
            loop {
                if matches!(room, Some(0)) {
                    return None;
                }
                match s.next().await {
                    None => return None,
                    Some(Err(e)) => return Some((Err(e), (s, left, room))),
                    Some(Ok(chunk)) => {
                        // 1) 先丢掉前缀
                        let mut out = chunk;
                        if left > 0 {
                            let n = out.len() as u64;
                            if n <= left {
                                left -= n;
                                continue;
                            }
                            out = out.slice(left as usize..);
                            left = 0;
                        }
                        // 2) 再按余量截断 —— 两步都要做：同一块里既有前缀又有余量的情况
                        //    （mock 一次给整段 body、真实上游给大块）最常见。
                        if let Some(r) = room {
                            if (r as usize) < out.len() {
                                room = Some(0);
                                out = out.slice(..r as usize);
                                return Some((Ok(out), (s, left, room)));
                            }
                            room = Some(r - out.len() as u64);
                        }
                        return Some((Ok(out), (s, left, room)));
                    }
                }
            }
        },
    )
}

/// 把上游响应收尾成 `Response`：`head_only` 只回头，否则接上流。
fn finish_preview(
    b: axum::http::response::Builder,
    resp: reqwest::Response,
    head_only: bool,
    slice: Option<(u64, u64)>,
) -> Result<Response, PreviewFault> {
    if head_only {
        return b.body(Body::empty()).map_err(PreviewFault::internal);
    }
    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>> =
        Box::pin(
            resp.bytes_stream()
                .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))),
        );
    let body = match slice {
        Some((skip, end)) => Body::from_stream(slice_stream(
            stream,
            skip,
            Some(end.saturating_sub(skip) + 1),
        )),
        _ => Body::from_stream(stream),
    };
    b.body(body).map_err(PreviewFault::internal)
}

/// 试听的超时预算：`connect_timeout` 之外的两层兜底共用同一个 30 秒
/// （单次读间隔超时 + 整体超时），避免两处各写一个魔数漂移。
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);

/// 试听代理：上游字节流原样搬给客户端，Range 透传，不整段读进内存。
///
/// 两种上游行为都要扛住：
/// * 上游认 Range → 状态/`Content-Range`/长度全部原样透传；
/// * 上游不认 Range（不少源站对直链一律回 200）→ 本地丢掉前 `start` 字节，
///   回 206 + 正确的 `Content-Range`。不这么做，浏览器拖进度条会把整首当成
///   新资源、进度直接跳回 0（Go 同策略，见 `online.go:1747-1802`）。
async fn preview_proxy(
    client: &reqwest::Client,
    url: &str,
    extra: &[(String, String)],
    range: Option<&str>,
    head_only: bool,
) -> Result<Response, PreviewFault> {
    let mut rb = client.get(url).header(header::CACHE_CONTROL, "no-store");
    // 源站对 Referer/UA/Cookie 敏感，解析结果里带了哪些就原样带上哪些。
    for (k, v) in extra {
        if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v))
        {
            rb = rb.header(name, val);
        }
    }
    if let Some(raw) = range {
        if let Ok(val) = HeaderValue::from_str(raw) {
            rb = rb.header(header::RANGE, val);
        }
    }
    // 两种「拿不到响应」在 `send_fault` 里按语义分开，**不要**再按状态码猜：
    // · `Timeout`：TCP 连上了，但预算内一个字节都不回（半开连接 / 源站挂起）
    //   → 504「源站响应超时」。这是「源站不理我们」。
    // · `Connect`：DNS / TCP / TLS 失败，或连接被重置
    //   → 502「源站不可达」。这是「源站坏/连不上」。
    let resp = rb.send().await.map_err(send_fault)?;
    let status = resp.status();
    if !status.is_success() {
        // 4xx 原码透传（416 带 `Content-Range: bytes */N`），5xx 才折 502：
        // 见 `ProxyFault::outward_status` 的注释。
        return Err(PreviewFault::upstream(ProxyFault::of(
            status,
            resp.headers(),
            resp.content_length(),
        )));
    }
    let ctype = {
        let raw = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_string();
        if raw.is_empty() {
            "audio/mpeg".to_string()
        } else {
            raw
        }
    };
    let upstream_len = resp
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let upstream_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if status == reqwest::StatusCode::PARTIAL_CONTENT {
        let mut b = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, &ctype)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "no-store");
        if let Some(cr) = upstream_range {
            b = b.header(header::CONTENT_RANGE, cr);
        }
        if let Some(n) = upstream_len {
            b = b.header(header::CONTENT_LENGTH, n.to_string());
        }
        return finish_preview(b, resp, head_only, None);
    }

    let from = range.and_then(range_start).unwrap_or(0);
    let want_end = range.and_then(range_end);
    if from > 0 || want_end.is_some() {
        if let Some(total) = upstream_len {
            let last = total.saturating_sub(1);
            // 起点在总长之外，或尾偏移小于起点 —— 都是不可满足的区间。
            if (from > 0 && from >= total) || want_end.map(|e| e < from).unwrap_or(false) {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                    .body(Body::empty())
                    .map_err(PreviewFault::internal);
            }
            // 上游回 200 说明它没理 Range：本地切。有尾偏移就精确切到尾，
            // 否则切到 EOF（`bytes=100-` 的老口径不变）。
            let end = want_end.map(|e| e.min(last)).unwrap_or(last);
            if from > 0 || end < last {
                let len = end - from + 1;
                let b = Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, &ctype)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CACHE_CONTROL, "no-store")
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {from}-{end}/{total}"),
                    )
                    .header(header::CONTENT_LENGTH, len.to_string());
                return finish_preview(b, resp, head_only, Some((from, end)));
            }
        }
        // 拿不到总长度时宁可不切：给出错误的 Content-Range 比不切更糟。
    }

    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, &ctype)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(n) = upstream_len {
        b = b.header(header::CONTENT_LENGTH, n.to_string());
    }
    finish_preview(b, resp, head_only, None)
}

/// `?url=` 直链的入口闸：对齐 Go `onlineDirectAllowed`（白名单是**允许列表**）。
///
/// 判定完全交给 [`tingyu_core::online::link::DirectPolicy`]：内置源站域名 +
/// 配置/环境里追加的主机名，`host == d || host.ends_with(".d")`；没有通配/正则/CIDR。
/// 因此空配置时 127.0.0.1 / 192.168.* / 10.* / localhost 一律落在白名单外（默认拒），
/// 只有显式写进 `onlineDirectHosts` 的自建 NAS 才转发。
fn guard_direct_url(
    raw: &str,
    policy: &tingyu_core::online::link::DirectPolicy,
) -> Result<(), ApiError> {
    policy.check(raw).map(|_| ()).map_err(|why| {
        ApiError::bad_request(format!(
            "{why}：自建 NAS / 内网直链请把主机名写进 config.json 的 onlineDirectHosts（或环境变量 {}）后重启",
            tingyu_core::online::link::DIRECT_HOSTS_ENV
        ))
    })
}

/// `GET /api/online/preview`：代理音频字节流，支持 Range 透传 / 302 跟随。
///
/// 取链优先用 `?url=`（调用方已经解析好），否则按 `source` + `id` 走解析链。
pub async fn online_preview(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let head_only = method == Method::HEAD;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let quality = crate::util::q_trim(&q, "quality");
    let raw_url = crate::util::q_trim(&q, "url");
    let (url, extra) = if !raw_url.trim().is_empty() {
        guard_direct_url(raw_url.trim(), &st.cfg.direct_policy())?;
        (raw_url.trim().to_string(), Vec::new())
    } else {
        let id = crate::util::q_first(&q, &["id", "trackId"]);
        if id.trim().is_empty() {
            return Err(ApiError::bad_request("缺少 id 或 url"));
        }
        let source = crate::util::q_trim(&q, "source");
        // 带元数据取链：`name/singer/duration` 齐了以后，服务端才能判「试听片段」
        // （时长决定码率）并在主源全失败时按歌名 + 歌手跨源兜底。
        let (src_key, track_id) = if !source.trim().is_empty() {
            (source.trim().to_string(), id.trim().to_string())
        } else if let Some((s, r)) = id.trim().split_once(':') {
            (s.trim().to_string(), r.trim().to_string())
        } else {
            (String::new(), id.trim().to_string())
        };
        // 同一首在线曲目已经下载过：直接出本地文件，不再去取 LX 直链。
        // 播放器手里还是虚拟在线曲目（队列/「正在播放」没换成本地 Track）时，
        // 试听也照样落到本地文件；Range/HEAD 与 `/api/stream` 同一套实现。
        if let Some(local) = st.play.local_copy_for_online(&src_key, &track_id) {
            let opts = crate::domain::playback::StreamOpts {
                range: range.clone().unwrap_or_default(),
                if_range: headers
                    .get(header::IF_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string(),
                head_only,
                ..Default::default()
            };
            return match st.play.stream(&local, &opts).await {
                Ok(r) => Ok(r),
                Err(e) => Ok(crate::domain::playback::stream_error_response(e)),
            };
        }
        let info = if src_key.is_empty() {
            st.online.url(&track_id, &quality).await.map_err(map_err)?
        } else {
            let meta = json!({
                "source": src_key,
                "id": track_id,
                "quality": quality,
                "stream": true,
                "name": crate::util::q_trim(&q, "name"),
                "singer": crate::util::q_trim(&q, "singer"),
                "album": crate::util::q_trim(&q, "album"),
                "duration": crate::util::q_int_opt(&q, "duration")
                    .or_else(|| crate::util::q_int_opt(&q, "interval"))
                    .unwrap_or(0),
            });
            st.online.url_meta(&meta).await.map_err(map_err)?
        };
        let url = info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if url.is_empty() {
            return Err(ApiError::bad_request("解析结果里没有可播直链"));
        }
        let extra = info
            .get("headers")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let pair = row.as_array()?;
                        Some((
                            pair.first()?.as_str()?.to_string(),
                            pair.get(1)?.as_str()?.to_string(),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (url, extra)
    };

    // 只有 `connect_timeout` 时，**连上之后**上游不再吐字节（半开连接/源站挂起）
    // 会一直挂在这里，客户端永远等不到 504。两层兜住：
    // * `read_timeout`：任意两次读之间 30s 没字节就断（只管单次读，不会截断正常长曲）；
    // * 外层 `tokio::time::timeout`：头部迟迟不回时直接把这次试听判超时。
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(PREVIEW_TIMEOUT)
        .build()
        .map_err(|_| ApiError::internal("网络组件初始化失败"))?;
    // 上游 4xx 原码透传（416 带 `Content-Range`、429 带 `Retry-After`），
    // 只有 5xx/连接失败才 502，超时是 504。
    match tokio::time::timeout(
        PREVIEW_TIMEOUT,
        preview_proxy(&client, &url, &extra, range.as_deref(), head_only),
    )
    .await
    {
        // preview 是**缓冲式**的：整个响应（含状态码与所有头）在这里才交给 axum，
        // 一字节都还没写给客户端，所以「头是否已发出」恒为 false，可以安全改状态码。
        // 流式路径（`online_stream`）不是这样，见那里对 `HeadersSent` 的处理。
        Ok(Ok(r)) => Ok(r),
        Ok(Err(f)) => f.into_result(&url),
        // 外层超时到点：与 read_timeout 同源，走同一个语义分支（504 + 同一句文案）。
        Err(_) => PreviewFault::Timeout.into_result(&url),
    }
}

/// `GET /api/online/local?source=&id=…`：在线曲目若已下载，返回本地曲目。
///
/// 响应 `{"track": Track | null}`，命中时是完整本地 Track（id/path/标题/歌手/
/// 格式/码率/采样率/大小/封面键/来源字段…）。下载完成后前端用它把队列里的
/// 虚拟在线曲目原位换成真正的本地 Track：之后播放走 `/api/stream/{id}`，
/// 底栏与右侧面板显示本地文件与本地参数。
/// `id` 可带 `source:` 前缀（与 `/api/online/preview` 同规则），也可直接传
/// 虚拟曲目 id `online:<source>:<id>`。
pub async fn online_local(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::q_first(&q, &["id", "trackId"]);
    if id.trim().is_empty() {
        return Err(ApiError::bad_request("缺少 id"));
    }
    let source = crate::util::q_trim(&q, "source");
    let (src_key, track_id) = if !source.trim().is_empty() {
        (source.trim().to_string(), id.trim().to_string())
    } else if let Some(rest) = id.trim().strip_prefix("online:") {
        match rest.split_once(':') {
            Some((s, r)) => (s.trim().to_string(), r.trim().to_string()),
            None => (String::new(), id.trim().to_string()),
        }
    } else if let Some((s, r)) = id.trim().split_once(':') {
        (s.trim().to_string(), r.trim().to_string())
    } else {
        (String::new(), id.trim().to_string())
    };
    let track = st
        .play
        .local_track_for_online_ready(&src_key, &track_id)
        .await;
    Ok(ok(json!({ "track": track })))
}

online_op!(online_setup_install, "setup.install", admin);
online_op!(online_artists, "artists", auth);
online_op!(online_alternatives, "alternatives", auth);
online_op!(online_probe, "probe", admin);
online_op!(online_meta, "meta", auth);
online_op!(online_playlist, "playlist", auth);
online_op!(online_playlist_search, "playlist.search", auth);
online_op!(online_playlist_tracks, "playlist.tracks", auth);
online_op!(online_user_search, "user.search", auth);
online_op!(online_user_playlists, "user.playlists", auth);
online_op!(online_playlist_import, "playlist.import", auth, user);
online_op!(online_playlist_import_get, "playlist.import.get", auth, id, user);
online_op!(online_playlist_favorite, "playlist.favorite", auth, user);
online_op!(online_enrich, "enrich", auth);
/// `GET /api/online/resolve`：按源取一条可播放直链。
///
/// 返回 `{item: Playable}`，与 Go 版同形。跨源兜底由 `Resolver::play` 内部做
/// （它自带替代源链路），这里不再叠一层。
pub async fn online_resolve(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let id = crate::util::q_first(&q, &["id"]);
    if source.is_empty() || id.is_empty() {
        return Err(ApiError::bad_request("缺少 source 或 id"));
    }
    let req = tingyu_core::online::PlayRequest {
        source,
        id,
        name: crate::util::q_trim(&q, "name").to_string(),
        singer: crate::util::q_trim(&q, "singer").to_string(),
        album: crate::util::q_trim(&q, "album").to_string(),
        duration: crate::util::q_int_opt(&q, "interval")
            .or_else(|| crate::util::q_int_opt(&q, "duration"))
            .unwrap_or(0) as i64,
        quality: crate::util::q_trim(&q, "quality"),
        stream: true,
        lx_only: lx_only_setting(&st),
        lx_policy: lx_policy_setting(&st),
    };
    // 与 core 的整次取链硬上限对齐：主源 + 跨源兜底都算在这 45s 里。
    let budget = tingyu_core::online::Budget::new(tingyu_core::online::RESOLVE_HARD_LIMIT);
    let played = core
        .play(&req, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    // 「边听边存」的触发点之一，对齐 Go `online.go:2065/2086/2141/2215`。
    // 试听响应**不等**入库：Go 也是起 goroutine，任何失败只记日志。
    maybe_autosave(&st, &ctx.user, &played);
    Ok(ok(json!({ "item": played })))
}
/// `GET /api/online/warm`：预热一首在线曲目（把直链写进 play_memo，切歌时秒开）。
///
/// 与 `/api/online/resolve` 同一套鉴权与参数；命中记忆时零网络直接返回。
pub async fn online_warm(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let id = crate::util::q_first(&q, &["id"]);
    if source.is_empty() || id.is_empty() {
        return Err(ApiError::bad_request("缺少 source 或 id"));
    }
    let req = tingyu_core::online::PlayRequest {
        source,
        id,
        name: crate::util::q_trim(&q, "name").to_string(),
        singer: crate::util::q_trim(&q, "singer").to_string(),
        album: crate::util::q_trim(&q, "album").to_string(),
        duration: crate::util::q_int_opt(&q, "interval")
            .or_else(|| crate::util::q_int_opt(&q, "duration"))
            .unwrap_or(0) as i64,
        quality: crate::util::q_trim(&q, "quality"),
        stream: true,
        lx_only: lx_only_setting(&st),
        lx_policy: lx_policy_setting(&st),
    };
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(30));
    let played = core
        .warm(&req, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({ "item": played })))
}
online_op!(online_chart, "chart", auth);
/// `POST /api/online/download/batch`
///
/// 批量下载不再在请求线程里逐首取链：校验后立刻放进「等待下载」列表，由后台
/// worker 逐首解析直链再进下载队列，接口马上返回。前端不会因为一批歌取链
/// 慢而卡住；等待/解析/失败状态在 `/api/downloads` 的 `pending` 里看。
pub async fn online_download_batch(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(_core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };

    #[derive(serde::Deserialize)]
    struct Item {
        #[serde(default)]
        source: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        singer: String,
        #[serde(default)]
        album: String,
        #[serde(default)]
        cover: String,
        #[serde(default)]
        duration: i64,
    }
    #[derive(serde::Deserialize)]
    struct In {
        #[serde(default)]
        items: Vec<Item>,
        #[serde(default)]
        prefer_format: String,
        #[serde(default)]
        quality: String,
    }

    let input: In = json_body(&body, 4 << 20, "参数错误")?;
    if input.items.is_empty() {
        return Err(ApiError::bad_request("没有要下载的曲目"));
    }
    if input.items.len() > 200 {
        return Err(ApiError::bad_request("一次最多下载 200 首，请分批"));
    }
    let quality = if input.quality.is_empty() {
        input.prefer_format
    } else {
        input.quality
    };

    let lx_only = lx_only_setting(&st);
    let lx_policy = lx_policy_setting(&st);
    let items: Vec<crate::domain::download_pending::NewItem> = input
        .items
        .into_iter()
        .map(|it| crate::domain::download_pending::NewItem {
            source: it.source,
            track_id: it.id,
            name: it.name,
            singer: it.singer,
            album: it.album,
            cover: it.cover,
            duration: it.duration,
        })
        .collect();
    let active = crate::domain::download_pending::active_keys(&st.dl_queue, &ctx.user);
    let res = st
        .pending_dl
        .add_batch(&ctx.user, &quality, lx_only, lx_policy, items, &active)
        .map_err(ApiError::bad_request)?;
    let failed: Vec<Value> = res
        .failed
        .into_iter()
        .map(|(id, name, error)| json!({"id": id, "name": name, "error": error}))
        .collect();
    let waiting = res.added.len();
    let pending_ids: Vec<String> = res.added.iter().map(|x| x.id.clone()).collect();
    Ok(ok(json!({
        "ok": true,
        // 旧字段保留为 0：请求返回时还没有任何歌完成取链、进下载队列；
        // 新前端读 `waiting` 提示「已加入等待下载」。
        "queued": 0,
        "waiting": waiting,
        "pending": waiting,
        "pendingIds": pending_ids,
        "tasks": [],
        "failed": failed,
        "skipped": res.skipped,
    })))
}
online_op!(lx_scripts, "lx.scripts", auth);
online_op!(lx_scripts_save, "lx.scripts.save", admin);
online_op!(lx_scripts_export, "lx.scripts.export", admin);
online_op!(lx_scripts_import, "lx.scripts.import", admin);
online_op!(lx_scripts_delete, "lx.scripts.delete", admin, id);
online_op!(lx_scripts_enable, "lx.scripts.enable", admin, id);
online_op!(lx_scripts_test, "lx.scripts.test", admin, id);
online_op!(lx_scripts_update, "lx.scripts.update", admin, id);
online_op!(lx_scripts_update_all, "lx.scripts.update.all", admin);
online_op!(lx_order, "lx.order", admin);
online_op!(lx_compat_check, "lx.compat.check", admin);

// ── 边听边存（tee）：服务端代理 + 落盘（t29）────────────────────────────

/// 落盘管家。进程内单例：`data_dir` 启动后不再变，所以第一次调用时定路径。
///
/// `None` 表示目录建不出来（只读盘 / 权限不足）——那种情况下退化成纯代理，
/// 试听照样能用，只是不落盘。绝不因为「存不了」把播放打挂。
static TEE: std::sync::OnceLock<Option<tingyu_core::online::tee::TeeStore>> =
    std::sync::OnceLock::new();

fn tee_store(st: &crate::state::AppState) -> Option<&'static tingyu_core::online::tee::TeeStore> {
    if !tingyu_core::online::tee::enabled() {
        return None;
    }
    TEE.get_or_init(|| {
        tingyu_core::online::tee::TeeStore::open(st.cfg.data_dir.join("tee")).ok()
    })
    .as_ref()
}

/// 给一首已解析的曲目挂上落盘句柄；同一首正在写时返回 `None`（走纯代理）。
fn tee_session(
    st: &crate::state::AppState,
    played: &tingyu_core::online::resolve::Playable,
) -> Option<std::sync::Arc<tingyu_core::online::tee::TeeSession>> {
    let store = tee_store(st)?;
    // 顺手清理过期 `.part`（限频 1 小时，内部自己判）。
    store.sweep_if_due();
    let key = tingyu_core::online::tee::part_key(&played.source, &played.id);
    match store.acquire(&key, false) {
        Ok(s) => Some(s),
        Err(tingyu_core::online::tee::TeeError::Busy) => None,
        Err(e) => {
            tracing::warn!(target: "tingyu::tee", "{e}");
            None
        }
    }
}

/// 把 `.part` 转正进曲库：`<roots[0]>/在线/<歌名> - <歌手> [<专辑>].<ext>`。
///
/// 对齐 Go `tee.go:387`（`teePromote`）的两条硬约束：重名**绝不覆盖**；搬完才
/// 触发扫描。搬运用 [`tingyu_core::online::tee::move_file`]，跨卷自动退回复制。
fn promote_tee(
    st: &std::sync::Arc<crate::state::AppState>,
    played: &tingyu_core::online::resolve::Playable,
    sess: &std::sync::Arc<tingyu_core::online::tee::TeeSession>,
    content_type: &str,
) {
    use tingyu_core::online::tee;
    let Some(root) = st.db.roots().into_iter().next() else {
        tracing::warn!(target: "tingyu::tee", "曲库根为空，{} 留在 .part", sess.key());
        return;
    };
    let ext = tee::ext_for_content_type(content_type);
    let stem = tee::file_stem(&played.name, &played.singer, &played.album, &played.id);
    let dir = std::path::Path::new(&root).join("在线");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(target: "tingyu::tee", "建目录失败 {}：{e}", dir.display());
        return;
    }
    let dst = tee::unique_path(&dir, &stem, ext);
    let part = sess.part().to_path_buf();
    sess.flush();
    let moved = tee::move_file(&part, &dst);
    let st2 = st.clone();
    let ok = moved.is_ok();
    match moved {
        Ok(()) => tracing::info!(
            target: "tingyu::tee",
            "已入库：{} - {}（{}）",
            played.singer, played.name, dst.display()
        ),
        Err(e) => tracing::warn!(target: "tingyu::tee", "转正失败 {}：{e}", dst.display()),
    }
    if ok {
        // 让扫描把新文件收进索引（Go 同样是 go enrich + sc.Start()）。
        st2.ops.start_scan(false);
    }
}

/// `GET /api/online/stream?source=&id=…`：把在线曲目经本服务转出去，边播边存。
///
/// 为什么需要这条：Go 的 `/api/online/preview` 本身就是「代理 + tee」
/// （`online.go:1800-1860`），Rust 版的 `/api/online/preview` 只把 sidecar 的
/// JSON 转出来、让浏览器直连源站 —— 那样 `.part` 永远没有机会被写。
///
/// 三条与 Go 对齐的行为约束（`tee.go` 文件头注释）：
/// 1. 请求带非零 `Range`（拖进度条）→ **纯代理不落盘**，否则 `.part` 会出现空洞；
/// 2. 落盘只写不读源站第二次：本条请求的字节流本身就是 `.part` 的内容；
/// 3. 转正要求「读完」且「≥ 预期长度 90%」，源站只给试听片段时保留 `.part`。
pub async fn online_stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::domain::online::NOT_CONFIGURED.to_string(),
        ));
    };
    let source = crate::util::q_trim(&q, "source").to_string();
    let id = crate::util::q_first(&q, &["id"]);
    if source.is_empty() || id.is_empty() {
        return Err(ApiError::bad_request("缺少 source 或 id"));
    }
    let req = tingyu_core::online::PlayRequest {
        source,
        id,
        name: crate::util::q_trim(&q, "name").to_string(),
        singer: crate::util::q_trim(&q, "singer").to_string(),
        album: crate::util::q_trim(&q, "album").to_string(),
        duration: crate::util::q_int_opt(&q, "interval")
            .or_else(|| crate::util::q_int_opt(&q, "duration"))
            .unwrap_or(0) as i64,
        quality: crate::util::q_trim(&q, "quality"),
        stream: true,
        lx_only: lx_only_setting(&st),
        lx_policy: lx_policy_setting(&st),
    };
    let budget = tingyu_core::online::Budget::new(tingyu_core::online::RESOLVE_HARD_LIMIT);
    let played = core
        .play(&req, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    if played.is_empty() {
        return Err(ApiError::bad_request("没有解析到可播地址"));
    }
    // 自动入库（边听边存）与「本条请求是否落盘」是两件事，这里只做后者。
    maybe_autosave(&st, &ctx.user, &played);

    let client_range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|raw| !tingyu_core::online::tee::is_zero_range(raw));
    let sess = if client_range.is_none() {
        tee_session(&st, &played)
    } else {
        None
    };

    let mut up = reqwest::Client::new().get(&played.url);
    for (k, v) in &played.headers {
        up = up.header(k.as_str(), v.as_str());
    }
    if let Some(raw) = client_range.as_deref() {
        up = up.header(header::RANGE, raw);
    }
    // 这里同样按语义分（`send_fault`）：超时（连上了不回包）→ 504，其它连不上 → 502。
    // 注意此时**响应头还一字节没发**（我们才刚拿到上游响应），改码是安全的。
    let resp = up
        .send()
        .await
        .map_err(|e| send_fault(e).into_result(&played.url).unwrap_err())?;
    let status = resp.status();
    if !status.is_success() {
        if let (Some(store), Some(s)) = (tee_store(&st), sess.as_ref()) {
            store.release(s);
        }
        return PreviewFault::upstream(ProxyFault::of(
            status,
            resp.headers(),
            resp.content_length(),
        ))
        .into_result(&played.url);
    }
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/mpeg")
        .to_string();
    let content_range = resp
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let expected = match content_range.as_deref() {
        Some(raw) => tingyu_core::online::tee::parse_content_range_total(raw),
        None => resp.content_length().unwrap_or(0),
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let st2 = st.clone();
    let played2 = played.clone();
    let ct2 = content_type.clone();
    tokio::spawn(async move {
        let mut stream = resp.bytes_stream();
        let mut complete = false;
        // 已经转发给客户端的字节数：出错时用它判断「头是否早就发出去了」。
        let mut sent_bytes: u64 = 0;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(b) => {
                    if let Some(s) = sess.as_ref() {
                        if s.write(&b).is_err() {
                            break;
                        }
                    }
                    sent_bytes += b.len() as u64;
                    if tx.send(Ok(b)).await.is_err() {
                        // 客户端主动断开：不转正，但 `.part` 留着给下次续传。
                        complete = false;
                        break;
                    }
                }
                Err(e) => {
                    // 走到这里时**响应头早已发出**（`Response` 在 1616 行就交给 axum 了，
                    // 状态码 200/206 已在线路上）——不能再改状态码，唯一能做的是记 WARN
                    // 并把这个错误推进流里，让连接断开，客户端据此感知「截断」。
                    PreviewFault::HeadersSent {
                        status,
                        sent: sent_bytes,
                        reason: e.to_string(),
                    }
                    .log(&played2.url);
                    let _ = tx
                        .send(Err(std::io::Error::new(
                            std::io::ErrorKind::Other,
                            e.to_string(),
                        )))
                        .await;
                    break;
                }
            }
            complete = true;
        }
        let Some(s) = sess else { return };
        let wrote = s.size();
        let enough = expected == 0 || wrote * 10 >= (expected as i64) * 9;
        if complete && wrote > 0 && enough {
            promote_tee(&st2, &played2, &s, &ct2);
            if let Some(store) = tee_store(&st2) {
                store.release(&s);
            }
        } else {
            s.flush();
            let why = if !complete {
                "未读完"
            } else if !enough {
                "不足预期长度的 90%，疑似试听片段"
            } else {
                "没有写入任何字节"
            };
            tracing::info!(target: "tingyu::tee", "保留 .part（{why}）：{}", s.key());
            if let Some(store) = tee_store(&st2) {
                store.release(&s);
            }
        }
    });

    let body_stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut out = Response::builder()
        .status(if status == StatusCode::PARTIAL_CONTENT {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(raw) = content_range {
        out = out.header(header::CONTENT_RANGE, raw);
    }
    let resp = out
        .body(Body::from_stream(body_stream))
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(resp)
}

/// 代理层故障：保留上游状态，才能把 4xx 原码透传（416 还要带 `Content-Range`）。
///
/// 抽出来是因为**当初把上游 4xx 一律折成 502**：`Range: bytes=<总长>-` 在真机
/// 回 502 而不是 416，客户端拿不到 416 就不知道该重发整段；而当时的单测只覆盖
/// 「本机切片」那条路径，一直是绿的（verify 真机抓到的 bug）。
#[derive(Debug)]
struct ProxyFault {
    status: StatusCode,
    message: String,
    /// 416 时回给客户端的 `Content-Range: bytes */<total>`，从上游头/长度取。
    total: Option<u64>,
    /// 429/503 的 `Retry-After`。限流的源站靠它告诉客户端「等几秒再来」，
    /// 透传时丢掉这个头，客户端只能立刻重试 —— 正好把限流撞成封禁。
    retry_after: Option<String>,
    /// 上游声明过 `Accept-Ranges: bytes` 就一并透传：客户端据此知道能拖进度条。
    accept_ranges: bool,
}

impl ProxyFault {
    fn of(
        status: StatusCode,
        headers: &HeaderMap,
        content_length: Option<u64>,
    ) -> ProxyFault {
        // `parse_content_range_total` 解析不到时返回 0（不是 Option），
        // 所以先 map 再滤掉 0，避免拼出 `bytes */0`。
        let from_header = headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(tingyu_core::online::tee::parse_content_range_total)
            .filter(|n| *n > 0);
        let total = from_header
            // `Content-Length: 0` 也是合法值，但拿它当总长会拼出 `bytes */0`，
            // 反而把客户端的重试逻辑带偏，所以只认正数。
            .or(content_length.filter(|n| *n > 0));
        let head = |name: header::HeaderName| -> Option<String> {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        ProxyFault {
            status,
            message: format!("源站返回 {}", status.as_u16()),
            total,
            retry_after: head(header::RETRY_AFTER),
            accept_ranges: head(header::ACCEPT_RANGES)
                .map(|v| v.eq_ignore_ascii_case("bytes"))
                .unwrap_or(false),
        }
    }

    /// 对外状态码：4xx 原码透传；5xx 折 502，**唯独 504 保留**。
    ///
    /// 客户端/运维靠 504 区分「源站活着但不回字节」与「根本连不上」：
    /// 折成 502 会把排查方向从「上游挂起」误导到「本机网络配置」。
    fn outward_status(&self) -> StatusCode {
        if self.status.is_client_error() {
            return self.status;
        }
        if self.status == StatusCode::GATEWAY_TIMEOUT {
            return StatusCode::GATEWAY_TIMEOUT;
        }
        StatusCode::BAD_GATEWAY
    }

    /// 4xx → 原码透传（416 补 `Content-Range: bytes */N`）；5xx → 502。
    fn into_result(self) -> Result<Response, ApiError> {
        if !self.status.is_client_error() {
            return Err(ApiError::new(self.outward_status(), self.message));
        }
        let (status, message) = if self.status == StatusCode::RANGE_NOT_SATISFIABLE {
            (
                StatusCode::RANGE_NOT_SATISFIABLE,
                "请求区间不可满足（Range Not Satisfiable）",
            )
        } else {
            (self.status, self.message.as_str())
        };
        let mut r = crate::envelope::err_response(status, message);
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if let Some(n) = self.total {
                if let Ok(v) = HeaderValue::from_str(&format!("bytes */{n}")) {
                    r.headers_mut().insert(header::CONTENT_RANGE, v);
                }
            }
        }
        if let Some(raw) = self.retry_after.as_deref() {
            if let Ok(v) = HeaderValue::from_str(raw) {
                r.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        if self.accept_ranges {
            r.headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        }
        Ok(r)
    }
}

/// 试听取流的故障语义：**状态码、文案、日志级别都从这里派生**，不要在别处再拍一次。
///
/// 为什么单独建模：曾经只用一个 `ProxyFault` + `status` 字段表示所有失败，于是
/// 「源站连上了但 30s 不回包」和「源站 500」都被折成 502、都被记成 ERROR。结果是
/// 客户端分不出该重试还是该报源站故障，日志里 ERROR 也不再等于「我们自己坏了」。
#[derive(Debug)]
enum PreviewFault {
    /// 连不上：DNS / TCP / TLS 失败，或连接被重置 —— 「源站坏」。
    Connect(String),
    /// 连上了但预算内没回包 / 没读完 —— 「源站不理我们」。
    Timeout,
    /// 上游回了非 2xx：4xx 原码透传，5xx 折 502。
    Upstream(Box<ProxyFault>),
    /// 我们自己的问题（构造响应失败）：这才配 ERROR。
    Internal(String),
    /// **响应头已经写给客户端之后**才出错。
    ///
    /// 流式代理一旦把头写出去，状态码就固定在线上了：此时超时只能中断连接让客户端
    /// 看到截断（已收到的字节仍是合法的），**不能**再改成 504 —— 那等于把一个正在
    /// 传输的 200/206 换掉，HTTP 协议上做不到。这条分支只记 WARN。
    HeadersSent {
        /// 已经发出去的状态码（200/206），保留下来只用于日志与断言。
        status: StatusCode,
        /// 已经转发给客户端的字节数。
        sent: u64,
        reason: String,
    },
}

/// 把 `reqwest::Error` 归到「挂起」还是「不可达」。判据顺序：先 `is_connect()`
/// 再 `is_timeout()`。
///
/// 两个口径都是实测出来的（Windows 本机，见 `mod tests` 的三条用例）：
///
/// | 场景 | `is_connect` | `is_timeout` | 我们报 |
/// |------|--------------|--------------|--------|
/// | DNS 解析失败（`*.invalid`） | true | false | 502 源站不可达 |
/// | 已建连但上游不吐数据（半开） | false | true | 504 源站响应超时 |
/// | loopback 死端口（OS 丢 SYN） | false | true | 504 源站响应超时 |
///
/// 第三行是这台机器上的真实行为：Windows 不主动回 RST，于是「连接被拒」在
/// reqwest 眼里就是一次建连超时。**不去猜它到底是不是连上了**——客户端看到
/// 504 + 「源站响应超时」已经能正确行动（重试/换源），而我们也不会为了漂亮的
/// 分类去伪造一个「不可达」。
fn send_fault(e: reqwest::Error) -> PreviewFault {
    if e.is_connect() {
        PreviewFault::connect(e)
    } else if e.is_timeout() {
        PreviewFault::Timeout
    } else {
        PreviewFault::connect(e)
    }
}

impl PreviewFault {
    fn connect(e: impl std::fmt::Display) -> PreviewFault {
        PreviewFault::Connect(e.to_string())
    }

    fn upstream(f: ProxyFault) -> PreviewFault {
        PreviewFault::Upstream(Box::new(f))
    }

    fn internal(e: impl std::fmt::Display) -> PreviewFault {
        PreviewFault::Internal(e.to_string())
    }

    /// 对外状态码：超时 504、连不上 502、上游按 [`ProxyFault::outward_status`] 折算。
    fn status(&self) -> StatusCode {
        match self {
            PreviewFault::Timeout => StatusCode::GATEWAY_TIMEOUT,
            PreviewFault::Connect(_) | PreviewFault::Internal(_) => StatusCode::BAD_GATEWAY,
            PreviewFault::Upstream(f) => f.outward_status(),
            // 头已发出：码已经在线上了，这里返回的是「原本发出去的那个码」，
            // 只用于日志/断言，调用方不得拿它去改响应。
            PreviewFault::HeadersSent { status, .. } => *status,
        }
    }

    /// 对外文案。**超时与不可达必须读起来不一样**，否则客户端只能一律重试。
    fn message(&self, url: &str) -> String {
        match self {
            PreviewFault::Timeout => format!(
                "源站响应超时（{}s）：{}",
                PREVIEW_TIMEOUT.as_secs(),
                clip_url(url)
            ),
            PreviewFault::Connect(e) => format!("源站不可达：{e}"),
            PreviewFault::Upstream(f) => f.message.clone(),
            PreviewFault::Internal(e) => format!("试听响应构造失败：{e}"),
            PreviewFault::HeadersSent { sent, reason, .. } => {
                format!("试听流中断（响应头已发出、已转发 {sent} 字节）：{reason}")
            }
        }
    }

    /// 日志级别：上游慢/坏/连不上都是 **WARN**（不是我们的 bug），
    /// 只有 [`PreviewFault::Internal`] 记 **ERROR**（我们自己坏了）。
    /// 与 `main.rs` 的 TraceLayer 口径一致：ERROR 必须对应真 bug。
    fn log(&self, url: &str) {
        match self {
            PreviewFault::Timeout => tracing::warn!(
                target: "tingyu::online",
                url = %clip_url(url),
                budget_s = PREVIEW_TIMEOUT.as_secs(),
                "试听上游超时：源站连上了但预算内没有回包"
            ),
            PreviewFault::Connect(e) => tracing::warn!(
                target: "tingyu::online",
                url = %clip_url(url),
                error = %e,
                "试听上游不可达"
            ),
            PreviewFault::Upstream(f) => tracing::warn!(
                target: "tingyu::online",
                url = %clip_url(url),
                status = f.status.as_u16(),
                "试听上游返回非 2xx"
            ),
            PreviewFault::Internal(e) => tracing::error!(
                target: "tingyu::online",
                url = %clip_url(url),
                error = %e,
                "试听响应构造失败（本地缺陷）"
            ),
            PreviewFault::HeadersSent {
                status,
                sent,
                reason,
            } => tracing::warn!(
                target: "tingyu::online",
                url = %clip_url(url),
                status = status.as_u16(),
                sent_bytes = sent,
                reason = %reason,
                "试听流中断：响应头已发出，改不了状态码，只能断开由客户端感知截断"
            ),
        }
    }

    /// 转成 HTTP 响应（**仅在响应头尚未发出时调用**）。
    fn into_result(self, url: &str) -> Result<Response, ApiError> {
        self.log(url);
        match self {
            PreviewFault::Upstream(f) => {
                // 上游 CDN 常对过期直链 / 防盗链回 401/403。若把这两码原样透传，
                // 浏览器 <audio> 会把它当成「听鱼未登录」，播不了且看不出原因；
                // 折成 502 并给出中文原因（与「源站坏」同层，不再冒充鉴权失败）。
                if f.status == StatusCode::UNAUTHORIZED || f.status == StatusCode::FORBIDDEN {
                    return Err(ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        format!(
                            "源站拒绝访问直链（HTTP {}）：直链可能已过期或受防盗链限制，请重新解析或换源",
                            f.status.as_u16()
                        ),
                    ));
                }
                f.into_result()
            }
            PreviewFault::Internal(e) => Err(ApiError::internal(format!("试听响应构造失败：{e}"))),
            PreviewFault::HeadersSent { status, reason, .. } => {
                // 走到这里说明调用方用错了 API（头已发出就不该再要响应）；
                // 保守回 502，但把原因写清楚，别让它悄悄变成 504。
                Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    format!("试听流已开始传输（{status}）后才出错：{reason}"),
                ))
            }
            other => Err(ApiError::new(other.status(), other.message(url))),
        }
    }
}

/// 文案里的 URL 截断：直链常带上千字符签名，整条打进日志/响应体会淹掉正文。
fn clip_url(url: &str) -> String {
    const MAX: usize = 120;
    if url.chars().count() <= MAX {
        return url.to_string();
    }
    let head: String = url.chars().take(MAX).collect();
    format!("{head}…")
}

/// 自动入库（边听边存）的触发点，对齐 Go `online.go:931`（`maybeAutoSavePreview`）。
///
/// 与 Go 的两处差异，写在这里免得后来人以为漏了：
/// - Go 判 `item["direct"] == true`（sidecar 只回 token 的条目不入库）；Rust 的
///   `Playable` 只要 `url` 非空就一定是直链，`direct` 字段含义是「出自自定义源脚本」，
///   所以这里用 [`tingyu_core::online::resolve::Playable::is_empty`] 判。
/// - Go 是「起 goroutine 调 downloadOnline」；Rust 的下载链路已收敛成进程内
///   `dl_queue`，入队即返回，进度在前端 `/api/downloads` 可见。
fn maybe_autosave(
    st: &crate::state::AppState,
    user: &str,
    played: &tingyu_core::online::resolve::Playable,
) {
    use std::sync::Mutex;
    use std::time::Instant;

    /// 同一首 10 分钟内只入队一次（Go `autoSavePreviewTTL`）。
    const TTL: Duration = Duration::from_secs(600);
    static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

    if played.is_empty() || !st.settings().autosave_preview {
        return;
    }
    let key = format!("{}:{}", played.source, played.id);
    {
        let mut guard = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        let now = Instant::now();
        if let Some(at) = map.get(&key) {
            if now.duration_since(*at) < TTL {
                return;
            }
        }
        if map.len() > 2000 {
            map.retain(|_, at| now.duration_since(*at) < TTL);
        }
        map.insert(key, now);
    }
    let mut dreq = tingyu_core::online::DownloadRequest::new(
        &played.source,
        &played.id,
        &played.name,
        &played.singer,
        &played.url,
    );
    dreq.album = played.album.clone();
    dreq.quality = if played.quality.is_empty() {
        quality_from_ext(&played.ext)
    } else {
        played.quality.clone()
    };
    dreq.ext = played.ext.clone();
    dreq.headers = played.headers.clone();
    dreq.dest_dir = st.cfg.data_dir.join("downloads");
    dreq.user = user.to_string();
    match st.dl_queue.enqueue(dreq) {
        Ok(id) => tracing::info!(
            target: "tingyu::tee",
            "自动入库入队：{} - {}（task {id}）",
            played.singer,
            played.name
        ),
        Err(e) => tracing::warn!(
            target: "tingyu::tee",
            "自动入库入队失败 {} - {}：{e}",
            played.singer,
            played.name
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 归属注入：前端传的 `owner`/`user` 一律被服务端解出的身份覆盖。
    #[test]
    fn inject_identity_overrides_client_owner() {
        let mut req = json!({ "owner": "victim", "user": "victim", "admin": false, "name": "歌单" });
        let ctx = crate::auth::Ctx {
            user: "alice".to_string(),
            token: "tk".to_string(),
            admin: false,
            perms: Vec::new(),
        };
        inject_identity(&mut req, &ctx);
        assert_eq!(req["owner"], "alice", "前端塞的 owner 必须被覆盖");
        assert_eq!(req["user"], "alice");
        assert_eq!(req["name"], "歌单", "其它字段不能被动");
    }

    // ── 流式搜索 / 试听代理 ─────────────────────────────────────────────

    use tingyu_core::online::mock;

    fn item(source: &str, id: &str) -> tingyu_sources::Item {
        tingyu_sources::Item {
            source: source.to_string(),
            id: id.to_string(),
            name: "歌".to_string(),
            ..Default::default()
        }
    }

    fn lines_of(chunk: &[u8]) -> Value {
        serde_json::from_slice(chunk).expect("每块应当是一行合法 JSON")
    }

    fn raw_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        head.push_str("Connection: close\r\n\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn page_window_defaults_and_clamps_page() {
        let q = HashMap::new();
        assert_eq!(page_window(&q), (1, 30));

        let mut q = HashMap::new();
        q.insert("page".to_string(), "3".to_string());
        q.insert("limit".to_string(), "50".to_string());
        let (page, limit) = page_window(&q);
        assert_eq!((page, limit), (3, 50));
        assert_eq!((page - 1) * limit, 100);

        // page=0 / 负数 / 非法值一律回落到第 1 页；limit 越界被夹到 1..=200。
        for bad in ["0", "-3", "abc", ""] {
            let mut q = HashMap::new();
            q.insert("page".to_string(), bad.to_string());
            q.insert("limit".to_string(), "500".to_string());
            assert_eq!(page_window(&q), (1, 200), "page={bad:?}");
        }
        let mut q = HashMap::new();
        q.insert("limit".to_string(), "0".to_string());
        assert_eq!(page_window(&q), (1, 1));
    }

    #[test]
    fn shape_search_exposes_page_limit_offset_and_has_more() {
        let full = shape_search(
            json!({"items": [{"id": "1"}, {"id": "2"}], "errors": []}),
            2,
            2,
        );
        assert_eq!(full["page"], 2);
        assert_eq!(full["limit"], 2);
        assert_eq!(full["offset"], 2);
        assert_eq!(full["has_more"], true, "满页应提示可能还有下一页");
        assert_eq!(full["total"], 2);
        assert_eq!(full["partial"], false);
        assert_eq!(full["items"][0]["duration"], 0);
        assert_eq!(full["items"][0]["cover"], "");

        let last = shape_search(
            json!({"items": [{"id": "3"}], "errors": [{"source": "wy", "error": "x"}]}),
            3,
            2,
        );
        assert_eq!(last["page"], 3);
        assert_eq!(last["offset"], 4);
        assert_eq!(last["has_more"], false, "不满页说明已到末页");
        assert_eq!(last["partial"], true);
        assert_eq!(last["total"], 1);
    }

    #[test]
    fn search_event_lines_match_go_shape() {
        use sources_search::SearchEvent as Ev;

        let line = search_event_line(&Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "1"), item("kw", "2")],
            elapsed_ms: 42,
        })
        .expect("source 事件要出行");
        assert_eq!(*line.last().unwrap(), b'\n', "NDJSON 每行必须以换行结尾");
        let v = lines_of(&line);
        assert_eq!(v["type"], "source");
        assert_eq!(v["source"], "kw");
        assert_eq!(v["count"], 2);
        assert_eq!(v["ms"], 42);
        assert_eq!(v["items"].as_array().unwrap().len(), 2);

        // Go 的流里没有 meta 行：它只能当进度提示，直接吞掉。
        assert!(search_event_line(&Ev::Meta {
            keyword: "x".into(),
            sources: vec!["kw".into()],
            limit: 30,
        })
        .is_none());

        let err = lines_of(
            &search_event_line(&Ev::Error {
                source: "wy".into(),
                error: "超时".into(),
                kind: "timeout".into(),
            })
            .expect("error 事件要出行"),
        );
        assert_eq!(err["type"], "error");
        assert_eq!(err["kind"], "timeout");

        let done = lines_of(
            &search_event_line(&Ev::Done {
                total: 3,
                elapsed_ms: 1200,
                cancelled: false,
            })
            .expect("done 事件要出行"),
        );
        assert_eq!(done["type"], "done");
        assert_eq!(done["total"], 3);
        assert_eq!(done["ms"], 1200);
    }

    #[tokio::test]
    async fn ndjson_stream_flushes_each_event_as_it_arrives() {
        use sources_search::SearchEvent as Ev;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let mut stream = Box::pin(ndjson_stream(rx));

        tx.send(Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "1")],
            elapsed_ms: 10,
        })
        .await
        .unwrap();

        // 关键：tx 还开着，第一行就必须已经取得到（不是收齐再吐）。
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("事件到达后应当立刻产出字节块")
            .expect("流不该提前结束")
            .expect("不该有 IO 错误");
        assert_eq!(lines_of(&first)["type"], "source");

        tx.send(Ev::Done {
            total: 1,
            elapsed_ms: 11,
            cancelled: false,
        })
        .await
        .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(lines_of(&second)["type"], "done");

        drop(tx);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .is_none(),
            "发送端关闭后流应当结束"
        );
    }

    #[tokio::test]
    async fn ndjson_stream_keeps_going_after_source_error() {
        use sources_search::SearchEvent as Ev;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tx.send(Ev::Error {
            source: "wy".into(),
            error: "502".into(),
            kind: "network".into(),
        })
        .await
        .unwrap();
        tx.send(Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "9")],
            elapsed_ms: 30,
        })
        .await
        .unwrap();
        tx.send(Ev::Done {
            total: 1,
            elapsed_ms: 31,
            cancelled: false,
        })
        .await
        .unwrap();
        drop(tx);

        let collected: Vec<Vec<u8>> = ndjson_stream(rx)
            .map(|r| r.unwrap().to_vec())
            .collect()
            .await;
        let types: Vec<String> = collected
            .iter()
            .map(|l| lines_of(l)["type"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(types, vec!["error", "source", "done"]);
    }

    #[test]
    fn range_start_parses_only_open_ended_numeric_offsets() {
        assert_eq!(range_start("bytes=400-"), Some(400));
        assert_eq!(range_start("bytes=0-1023"), Some(0));
        assert_eq!(range_start(" bytes=100-499 "), Some(100));
        // 尾段 / 多区间 / 垃圾一律交给上游自己解释。
        assert_eq!(range_start("bytes=-500"), None);
        assert_eq!(range_start("bytes=0-10,20-30"), None);
        assert_eq!(range_start("items=0-10"), None);
        assert_eq!(range_start("bytes=abc-"), None);
    }

    #[test]
    fn range_end_parses_only_bounded_numeric_ends() {
        assert_eq!(range_end("bytes=400-499"), Some(499));
        assert_eq!(range_end(" bytes=100-499 "), Some(499));
        assert_eq!(range_end("bytes=0-1023"), Some(1023));
        // 开到 EOF / 尾段 / 多区间 / 垃圾：都不给尾偏移，走「切到 EOF」。
        assert_eq!(range_end("bytes=400-"), None);
        assert_eq!(range_end("bytes=-500"), None);
        assert_eq!(range_end("bytes=0-10,20-30"), None);
        assert_eq!(range_end("items=0-10"), None);
        assert_eq!(range_end("bytes=0-abc"), None);
    }

    #[test]
    fn direct_url_guard_blocks_internal_targets() {
        // 空配置 = Go `onlineDirectAllowed` 的默认口径：只有内置源站域名，内网默认拒。
        let policy = tingyu_core::online::link::DirectPolicy::default();
        for bad in [
            "http://localhost/a.mp3",
            "http://127.0.0.1/a.mp3",
            "http://10.1.2.3/a.mp3",
            "http://192.168.0.9/a.mp3",
            "http://172.20.3.4/a.mp3",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/a.mp3",
            "ftp://example.com/a.mp3",
            "file:///etc/passwd",
            // 白名单是允许列表：非内置、未配置的公网域名同样拒（与 Go 一致）
            "http://example.com/a.mp3",
            "http://172.32.0.1/a.mp3",
        ] {
            assert!(
                guard_direct_url(bad, &policy).is_err(),
                "{bad} 应当被协议/内网白名单拦下"
            );
        }
        assert!(guard_direct_url("https://m801.music.126.net/x.mp3?a=1", &policy).is_ok());
    }

    /// 配了自建 NAS 才能转发它（Go `SY_ONLINE_DIRECT_HOSTS` 等价能力）。
    #[test]
    fn direct_url_guard_honours_configured_nas_host() {
        let policy = tingyu_core::online::link::DirectPolicy::resolve(false, &["192.168.1.5"]);
        assert!(
            guard_direct_url("http://192.168.1.5:5005/music/a.mp3", &policy).is_ok(),
            "白名单里的主机必须放行"
        );
        let err = guard_direct_url("http://192.168.1.9/x.mp3", &policy).unwrap_err();
        let msg = format!("{err:?}");
        assert!(msg.contains("不在直链白名单"), "{msg}");
        assert!(msg.contains("onlineDirectHosts"), "错误里要给出配置入口：{msg}");
    }

    #[tokio::test]
    async fn preview_passes_through_upstream_range() {
        let body: Vec<u8> = (0..400u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "206 Partial Content",
            &[
                ("Content-Type", "audio/mpeg"),
                ("Content-Range", "bytes 100-499/500"),
            ],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=100-499"),
            false,
        )
        .await
        .expect("上游 206 应当原样透传");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 100-499/500"),
            "上游自己给了 Content-Range 就不要改写"
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 400);
        assert_eq!(&got[..4], &body[..4]);
    }

    #[tokio::test]
    async fn preview_slices_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=400-"),
            false,
        )
        .await
        .expect("上游不认 Range 时要本地切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 400-999/1000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("600")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 600);
        assert_eq!(&got[..], &body[400..]);
    }

    /// 上游不认 Range、而请求带**尾偏移**时，要精确切到 `b`，别把余下的几 MB 全吐出去。
    #[tokio::test]
    async fn preview_slices_exact_tail_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=400-499"),
            false,
        )
        .await
        .expect("上游不认 Range 时要本地精确切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 400-499/1000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("100")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 100);
        assert_eq!(&got[..], &body[400..500]);
    }

    /// `bytes=0-N` 也要本地切（起点是 0 不等于「没有 Range」）。
    #[tokio::test]
    async fn preview_slices_from_zero_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=0-1023"),
            false,
        )
        .await
        .expect("bytes=0-N 也要切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 0-1023/2000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("1024")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 1024);
        assert_eq!(&got[..], &body[..1024]);
    }

    /// 尾偏移越过 EOF 时按总长截断（RFC 9110 §14.1.2），不报错也不多吐。
    #[tokio::test]
    async fn preview_clamps_tail_past_eof_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=900-999999"),
            false,
        )
        .await
        .expect("尾偏移越界要截断");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 900-999/1000")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 100);
        assert_eq!(&got[..], &body[900..]);
    }

    #[tokio::test]
    async fn preview_range_past_eof_is_416() {
        let body: Vec<u8> = vec![7u8; 100];
        let resp = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=500-"),
            false,
        )
        .await
        .expect("越界不是错误，是 416");
        assert_eq!(out.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */100")
        );
    }

    /// 回归（verify 真机抓到）：上游 416 必须**原码透传**，并带上
    /// `Content-Range: bytes */<总长>`；曾经这里把 4xx 一律折成 502，
    /// 而当时的单测只打「本机切片」那条路径（`preview_range_past_eof_is_416`），
    /// 所以代理层这条一直没人测到。
    #[tokio::test]
    async fn preview_passes_upstream_416_through() {
        let resp = raw_response(
            "416 Range Not Satisfiable",
            &[("Content-Range", "bytes */4332717")],
            b"",
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=4432717-"),
            false,
        )
        .await
        .expect_err("上游 416 不应被当成成功");
        assert_eq!(fault.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        let out = fault
            .into_result("http://up/x.mp3")
            .expect("4xx 应透传成响应而不是 502");
        assert_eq!(out.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */4332717")
        );
    }

    /// 上游限流 429 同样原码透传（只有 5xx/连接失败才是 502）。
    #[tokio::test]
    async fn preview_passes_upstream_429_through() {
        let resp = raw_response("429 Too Many Requests", &[("Retry-After", "3")], b"");
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            None,
            false,
        )
        .await
        .expect_err("上游 429 不应被当成成功");
        assert_eq!(fault.status(), StatusCode::TOO_MANY_REQUESTS);
        let out = fault.into_result("http://up/x.mp3").expect("4xx 应透传");
        assert_eq!(out.status(), StatusCode::TOO_MANY_REQUESTS);
        // 限流响应丢了 `Retry-After`，客户端只会立刻重试，越撞越封。
        assert_eq!(
            out.headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("3")
        );
    }

    /// 封面/抓图的上游故障串（`"[404] …"`）要还原成真码：bridge 在 core 侧统一
    /// 用这个前缀格式（`error_status` / `strip_status_prefix`），两边必须一致。
    #[test]
    fn map_err_restores_upstream_status_prefix() {
        let status = |m: &str| map_err(m.to_string()).status;
        assert_eq!(status("[404] 源站没有这张图（HTTP 404）"), StatusCode::NOT_FOUND);
        assert_eq!(status("[403] 防盗链，上游 403"), StatusCode::FORBIDDEN);
        assert_eq!(status("[502] 源站返回 500"), StatusCode::BAD_GATEWAY);
        assert_eq!(status("[504] 连接失败"), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(status("[503] 在线音源后端未配置"), StatusCode::SERVICE_UNAVAILABLE);
        // 非前缀串维持旧语义：参数错 400。
        assert_eq!(status("缺少 source 或 id"), StatusCode::BAD_REQUEST);
        // 前缀里不是数字（别人家的日志串）也不能把 400 兜底弄丢。
        assert_eq!(status("[abc] 怪串"), StatusCode::BAD_REQUEST);
    }

    /// 取词错误映射：预算用尽给 504 + 可操作文案；没歌词 / 源不支持给 404
    /// 「该版本没有歌词」；其它错误保留原状态码。
    #[test]
    fn lyric_err_maps_timeout_and_empty_lyric() {
        use tingyu_core::online::OnlineError;
        let e = lyric_err(OnlineError::budget("lyric:wy: 总预算已用完"));
        assert_eq!(e.status, StatusCode::GATEWAY_TIMEOUT);
        assert!(e.message.contains("超时"), "{}", e.message);

        let e = lyric_err(OnlineError::not_found("该版本没有歌词"));
        assert_eq!(e.status, StatusCode::NOT_FOUND);
        assert!(e.message.contains("没有歌词"), "{}", e.message);

        let e = lyric_err(OnlineError::unsupported("kuwo: no lyric api"));
        assert_eq!(e.status, StatusCode::NOT_FOUND);
        assert!(e.message.contains("没有歌词"), "{}", e.message);

        let e = lyric_err(OnlineError::network("连接失败"));
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
    }

    /// 5xx 仍按网关故障处理（语义不变，别把 502 也改成透传）。
    #[tokio::test]
    async fn preview_upstream_5xx_is_bad_gateway() {
        let resp = raw_response("500 Internal Server Error", &[], b"");
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            None,
            false,
        )
        .await
        .expect_err("上游 500 不应被当成成功");
        let err = fault
            .into_result("http://up/x.mp3")
            .expect_err("5xx 应折成 502");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn preview_follows_redirect_to_audio() {
        let body: Vec<u8> = (0..256u32).map(|i| i as u8).collect();
        let first = mock::redirect("/audio.mp3");
        let second = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![first, second]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(&client, &format!("{}/s.mp3", server.base()), &[], None, false)
            .await
            .expect("源站 302 到 CDN 要跟随");
        assert_eq!(out.status(), StatusCode::OK);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 256);
        assert_eq!(server.request_count(), 2, "应当打两次：原始 + 跟随后的地址");
    }

    #[tokio::test]
    async fn preview_head_returns_headers_without_body() {
        let body: Vec<u8> = vec![1u8; 4096];
        let resp = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(&client, &format!("{}/a.mp3", server.base()), &[], None, true)
            .await
            .expect("HEAD 只要头");
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("4096")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert!(got.is_empty(), "HEAD 不返回响应体");
    }

    // ── 故障语义：超时 504 / 连不上 502 / 上游 5xx 502（t69）─────────────

    /// 超时相关的用例不能等 30 秒：用短 `read_timeout` 的客户端打同一个
    /// `preview_proxy`，走的是完全相同的分支（reqwest 的 `is_timeout()`）。
    fn quick_client() -> reqwest::Client {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(800))
            .read_timeout(Duration::from_millis(300))
            .build()
            .expect("测试客户端应当构造成功")
    }

    /// 「连上就不说话」的上游：accept 之后只读请求头，永不写一个字节。
    /// 这正是 verify 在 t66 里用 `/silent` 造出来的半开连接。
    async fn spawn_half_open() -> String {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("测试端口应当可绑");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    // 读到请求就沉默，把超时判定完全交给客户端设置。
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
            }
        });
        format!("http://{addr}/silent")
    }

    #[tokio::test]
    async fn half_open_upstream_is_504_with_timeout_wording() {
        let url = spawn_half_open().await;
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("半开连接必须报错，不能一直挂着");
        assert_eq!(
            fault.status(),
            StatusCode::GATEWAY_TIMEOUT,
            "「源站不理我们」必须是 504；折成 502 会让人去查本机网络"
        );
        let msg = fault.message(&url);
        assert!(
            msg.starts_with("源站响应超时（"),
            "504 的文案要能一眼认出是超时，实际：{msg}"
        );
        assert!(
            !msg.starts_with("源站不可达"),
            "超时不能套用「不可达」文案：{msg}"
        );
        let err = fault.into_result(&url).expect_err("504 走 ApiError 分支");
        assert_eq!(err.status, StatusCode::GATEWAY_TIMEOUT, "落到响应上也必须还是 504");
        assert!(err.message.starts_with("源站响应超时（"));
    }

    #[tokio::test]
    async fn upstream_500_is_502_with_upstream_wording() {
        let resp = raw_response("500 Internal Server Error", &[], b"boom");
        let server = mock::MockServer::start(vec![resp]).await;
        let url = format!("{}/x.mp3", server.base());
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("上游 5xx 必须报错");
        assert_eq!(
            fault.status(),
            StatusCode::BAD_GATEWAY,
            "上游自己坏了才是 502"
        );
        let msg = fault.message(&url);
        assert!(
            msg.starts_with("源站返回 500"),
            "502 的文案要指明上游状态，实际：{msg}"
        );
        let err = fault.into_result(&url).expect_err("5xx 折 502");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    /// 建连阶段就失败（DNS 解析不到）→ 502「源站不可达」。
    /// 用 `.invalid` 顶级域：RFC 2606 保证它永远解析不到，离线也成立。
    #[tokio::test]
    async fn dns_failure_is_502_with_unreachable_wording() {
        let url = "http://does-not-exist.invalid/x.mp3";
        let fault = preview_proxy(&quick_client(), url, &[], None, false)
            .await
            .expect_err("DNS 必须失败");
        assert_eq!(fault.status(), StatusCode::BAD_GATEWAY);
        let msg = fault.message(url);
        assert!(
            msg.starts_with("源站不可达："),
            "连不上的文案要与超时区分，实际：{msg}"
        );
        assert!(
            !msg.starts_with("源站响应超时"),
            "连不上不能被说成超时：{msg}"
        );
    }

    /// 已建连不吐数据的邻居语义（loopback 死端口）。
    ///
    /// 这台 Windows 上 OS 不给 RST，于是 reqwest 把它报成建连超时——所以本用例
    /// 锁的是「**不要**硬把它说成 502/不可达」：504 + 超时文案才是真实现状。
    /// 哪天真能区分开（Linux 上会回 RST），改 `send_fault` 即可，本断言会提醒。
    #[tokio::test]
    async fn dead_loopback_port_is_504_not_502() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("测试端口应当可绑");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        let url = format!("http://{addr}/x.mp3");
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("死端口必须报错");
        assert_eq!(
            fault.status(),
            StatusCode::GATEWAY_TIMEOUT,
            "Windows 丢 SYN ⇒ reqwest 报建连超时，我们如实回 504"
        );
        let msg = fault.message(&url);
        assert!(msg.starts_with("源站响应超时（"), "实际：{msg}");
    }

    /// 响应头已发出时**状态码不能再改**：流式代理只能中断连接让客户端看截断。
    #[test]
    fn headers_sent_fault_never_rewrites_status() {
        let fault = PreviewFault::HeadersSent {
            status: StatusCode::PARTIAL_CONTENT,
            sent: 4096,
            reason: "connection reset by peer".into(),
        };
        assert_eq!(
            fault.status(),
            StatusCode::PARTIAL_CONTENT,
            "头已发出后状态码必须保持原值，不能变成 504"
        );
        assert!(
            fault.message("http://up/x.mp3").contains("响应头已发出"),
            "文案要说清「已经发出去了、改不了」"
        );
        let err = fault.into_result("http://up/x.mp3").expect_err("只能以错误结束流");
        assert_eq!(
            err.status,
            StatusCode::BAD_GATEWAY,
            "误用兜底也不能假装成 504（客户端拿到 504 会以为还能重试整套）"
        );
    }

    #[test]
    fn clip_url_keeps_logs_readable() {
        // 临时探针：看清 Windows 上「连接被拒」究竟落在哪个分类上。
        // 探完就删（见 t69 记录）。
        let short = "http://up/x.mp3";
        assert_eq!(clip_url(short), short, "短 URL 原样返回");
        let long = format!("http://up/x.mp3?sign={}", "a".repeat(400));
        let got = clip_url(&long);
        assert!(got.ends_with('…'), "超长要截断并加省略号");
        assert_eq!(got.chars().count(), 121, "120 字符 + 省略号");
    }

    /// 源返回的翻译要原样透传到 `/api/online/lyric` 的 `trans` 字段，
    /// 同时保留 `lyric`/`source`/`has_lyric` 兼容字段。
    #[tokio::test]
    async fn online_lyric_returns_trans_from_source() {
        use tingyu_sources::{
            BoxFut, Ctx, LyricText, Registry, ResolveRequest, Result as SrcResult, Song, Source,
            SourceError,
        };

        struct FakeTransSource;
        impl Source for FakeTransSource {
            fn key(&self) -> &'static str {
                tingyu_sources::KEY_WY
            }
            fn label(&self) -> &'static str {
                "假翻译源"
            }
            fn search<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _keyword: &'a str,
                _limit: usize,
            ) -> BoxFut<'a, SrcResult<Vec<Song>>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn resolve<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _req: ResolveRequest<'a>,
            ) -> BoxFut<'a, SrcResult<Song>> {
                Box::pin(async { Err(SourceError::unsupported("fake resolve")) })
            }
            fn lyric_full<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _name: &'a str,
                _singer: &'a str,
            ) -> BoxFut<'a, SrcResult<LyricText>> {
                Box::pin(async {
                    Ok(LyricText {
                        lyric: "[00:01.00]안녕하세요".to_string(),
                        trans: "[00:01.00]你好".to_string(),
                    })
                })
            }
            fn lyric_by_id_full<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _id: &'a str,
            ) -> BoxFut<'a, SrcResult<LyricText>> {
                Box::pin(async {
                    Ok(LyricText {
                        lyric: "[00:01.00]안녕하세요".to_string(),
                        trans: "[00:01.00]你好".to_string(),
                    })
                })
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "tingyu-online-lyric-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let mut st = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        let mut core = tingyu_core::online::Online::new(
            tingyu_core::online::OnlineConfig::default().with_data_dir(dir.join("online-test")),
        )
        .await
        .expect("在线体系初始化应成功");
        let ctx = core.ctx.clone();
        let src: std::sync::Arc<dyn Source> = std::sync::Arc::new(FakeTransSource);
        core.resolver = std::sync::Arc::new(tingyu_core::online::Resolver::new(
            ctx,
            std::sync::Arc::new(Registry::with_sources(vec![src])),
        ));
        st.core_online = Some(std::sync::Arc::new(core));
        st.put_token("tk-lyric-trans", "admin", 0);
        let st = std::sync::Arc::new(st);

        let mut q = HashMap::new();
        q.insert("source".to_string(), "wy".to_string());
        q.insert("name".to_string(), "测试".to_string());
        q.insert("id".to_string(), "42".to_string());
        q.insert("token".to_string(), "tk-lyric-trans".to_string());
        let resp = lyric(State(st.clone()), HeaderMap::new(), Method::GET, Query(q))
            .await
            .expect("取词应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        let v: Value = serde_json::from_slice(&bytes).expect("响应应为 JSON");
        assert_eq!(v["data"]["lyric"], "[00:01.00]안녕하세요", "{v}");
        assert_eq!(v["data"]["trans"], "[00:01.00]你好", "{v}");
        assert_eq!(v["data"]["source"], "wy", "{v}");
        assert_eq!(v["data"]["has_lyric"], true, "{v}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyric_body_keeps_legacy_fields_with_trans() {
        let v = lyric_body("[00:01.00]원문", "[00:01.00]译文", "wy");
        assert_eq!(v["lyric"], "[00:01.00]원문");
        assert_eq!(v["trans"], "[00:01.00]译文");
        assert_eq!(v["source"], "wy");
        assert_eq!(v["has_lyric"], true);
        let empty = lyric_body("", "", "wy");
        assert_eq!(empty["trans"], "");
        assert_eq!(empty["has_lyric"], false);
    }

    // ── 下载后本地优先：/api/online/local 与 /api/online/preview ─────────

    /// 起一份真 AppState：曲库里有一条本地 track，`online_refs` 记下
    /// `(kugou, hash-1) → 该文件`（下载任务终态做的就是这个），返回 `(st, path, 数据目录)`。
    /// 不配任何在线源：走回在线取链就会失败。
    async fn boot_with_downloaded(
        tag: &str,
        bytes: &[u8],
    ) -> (std::sync::Arc<crate::AppState>, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-online-local-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = dir.join("dl");
        std::fs::create_dir_all(&dl).expect("建临时下载目录");
        let file = dl.join("晴天.flac");
        std::fs::write(&file, bytes).expect("写本地音频文件");
        let path = file.to_string_lossy().to_string();

        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let st = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        let track = tingyu_core::Track {
            id: "local-dl-1".to_string(),
            path: path.clone(),
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            duration: 269,
            format: "flac".to_string(),
            bitrate: 320000,
            sample_rate: 44100,
            channels: 2,
            bits_per_sample: 16,
            size: bytes.len() as i64,
            ..Default::default()
        };
        st.db.upsert_track(track);
        assert!(st.db.set_online_ref("kugou", "hash-1", &path));
        st.put_token("tk-local-1", "admin", 0);
        (std::sync::Arc::new(st), path, dir)
    }

    async fn json_body(resp: Response) -> Value {
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        serde_json::from_slice(&body).expect("响应应为 JSON")
    }

    /// 回归（反馈 2）：在线曲目已下载时 `/api/online/local` 返回完整本地 Track
    /// （本地路径 + 本地参数，不带 onlineSource），前端据此把队列项换成本地曲目；
    /// 没下载过的返回 null。
    #[tokio::test]
    async fn online_local_returns_downloaded_track_with_params() {
        let bytes = b"FLAC-LOCAL-FILE-DATA".to_vec();
        let (st, path, dir) = boot_with_downloaded("track", &bytes).await;

        let mut q = HashMap::new();
        q.insert("source".to_string(), "kugou".to_string());
        q.insert("id".to_string(), "hash-1".to_string());
        q.insert("token".to_string(), "tk-local-1".to_string());
        let resp = online_local(State(st.clone()), HeaderMap::new(), Method::GET, Query(q))
            .await
            .expect("查本地副本应成功");
        let v = json_body(resp).await;
        assert_eq!(v["code"], 0, "{v}");
        let t = &v["data"]["track"];
        assert_eq!(t["id"], "local-dl-1", "{v}");
        assert_eq!(t["path"], path.as_str(), "必须是本地文件路径");
        assert_eq!(t["format"], "flac");
        assert_eq!(t["bitrate"], 320000, "本地参数应随曲目返回");
        assert_eq!(t["sampleRate"], 44100);
        assert_eq!(t["title"], "晴天");
        assert!(
            t.get("onlineSource").is_none(),
            "本地曲目不能带 onlineSource（前端按 online_source 判在线）: {v}"
        );
        assert_eq!(t["originSource"], "kugou", "保留下载来源供找回歌词/评论: {v}");
        assert_eq!(t["originId"], "hash-1", "{v}");

        // 也接受虚拟曲目 id `online:<source>:<id>`（播放队列里存的就是它）。
        let mut q2 = HashMap::new();
        q2.insert("id".to_string(), "online:kugou:hash-1".to_string());
        q2.insert("token".to_string(), "tk-local-1".to_string());
        let resp2 = online_local(State(st.clone()), HeaderMap::new(), Method::GET, Query(q2))
            .await
            .expect("虚拟 id 也应能查");
        let v2 = json_body(resp2).await;
        assert_eq!(v2["data"]["track"]["id"], "local-dl-1", "{v2}");

        // 没有下载记录的在线曲目：track = null（前端保持虚拟曲目继续走在线）。
        let mut q3 = HashMap::new();
        q3.insert("source".to_string(), "kugou".to_string());
        q3.insert("id".to_string(), "hash-none".to_string());
        q3.insert("token".to_string(), "tk-local-1".to_string());
        let t0 = std::time::Instant::now();
        let resp3 = online_local(State(st), HeaderMap::new(), Method::GET, Query(q3))
            .await
            .expect("查询应成功");
        let v3 = json_body(resp3).await;
        assert!(v3["data"]["track"].is_null(), "{v3}");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "没有映射应立即返回 null，不等扫库观察窗"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归（反馈 2）：已下载的在线曲目，`/api/online/preview` 直接出本地文件
    /// （不取 LX 直链），Range 照常可用；后端没配任何在线源也能成功就是证据。
    #[tokio::test]
    async fn online_preview_serves_local_file_for_downloaded_track() {
        let bytes = b"0123456789LOCAL-AUDIO-TAIL".to_vec();
        let (st, _path, dir) = boot_with_downloaded("preview", &bytes).await;
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        let mut q = HashMap::new();
        q.insert("source".to_string(), "kugou".to_string());
        q.insert("id".to_string(), "hash-1".to_string());
        q.insert("token".to_string(), "tk-local-1".to_string());
        let resp = online_preview(State(st), headers, Method::GET, Query(q))
            .await
            .expect("已下载曲目的试听应走本地文件");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|x| x.to_str().ok()),
            Some("audio/flac")
        );
        assert!(
            resp.headers().get(header::CONTENT_RANGE).is_some(),
            "Range 响应应带 Content-Range"
        );
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        assert_eq!(body.as_ref(), &bytes[..4], "返回的是本地文件对应切片");
        let _ = std::fs::remove_dir_all(&dir);
    }

}
