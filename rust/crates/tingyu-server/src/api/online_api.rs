//! 在线音源相关路由：只做参数整理与信封，业务在 `domain::online::OnlineBackend`。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use super::{auth, json_body, St};
use crate::envelope::{ok, ApiError};

fn map_err(e: String) -> ApiError {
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

pub async fn status(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let mut v = st.online.status();
    if let Some(m) = v.as_object_mut() {
        m.insert("lxEnabled".into(), json!(false));
        m.insert(
            "downloads".into(),
            serde_json::to_value(st.downloads.stats()).unwrap_or(json!({})),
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
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(30).clamp(1, 200) as usize;
    let mut req = tingyu_core::online::search::SearchRequest::new(&term).with_limit(limit);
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
    Ok(ok(shape_search(outcome.to_json())))
}

/// 把源层 `Item` 的原始形状调成前端与官方 App 认的形状：
/// `duration` 统一成秒（源层是 `"3:51"` 文本 + `duration_s`），并补齐
/// `total` / `partial` / `token` / `songmid` / `cover` 这些前端直接读的键。
fn shape_search(mut v: Value) -> Value {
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
        quality: crate::util::q_trim(&q, "quality").to_string(),
        lx_only: false,
    };
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(45));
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
    match st.online.cover(&id, size) {
        Ok(bytes) => {
            let ext = tingyu_core::media::cover::sniff_ext(&bytes);
            let mime = crate::util::mime_for_ext(ext);
            let mime = if mime.starts_with("image/") { mime } else { "image/jpeg" };
            let mut resp = Response::new(axum::body::Body::from(bytes));
            if let Ok(v) = header::HeaderValue::from_str(mime) {
                resp.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("public, max-age=86400"),
            );
            Ok(resp)
        }
        Err(e) => Ok(map_err(e).into_response()),
    }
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
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(30));
    let text = core
        .resolver
        .lyric(&source, &name, &singer, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({
        "lyric": text,
        // 源层歌词接口目前只给原文；译文由前端按需再查，这里留空占位。
        "trans": "",
        "source": source,
        "has_lyric": !text.trim().is_empty(),
    })))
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
    st.online.charts(&kind, limit).map(ok).map_err(map_err)
}

pub async fn download(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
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
    }
    let input: In = json_body(&body, 1 << 20, "参数错误")?;
    if input.source.trim().is_empty() || input.id.trim().is_empty() {
        return Err(ApiError::bad_request("缺少源或曲目 id"));
    }
    let req = tingyu_core::online::PlayRequest {
        source: input.source.clone(),
        id: input.id.clone(),
        name: input.name.clone(),
        singer: input.singer.clone(),
        album: input.album.clone(),
        duration: input.duration,
        quality: input.quality.clone(),
        lx_only: false,
    };
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(45));
    let played = core.play(&req, &budget).await.map_err(|e| map_err(e.to_string()))?;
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
    let task = st.dl_queue.enqueue(dreq).map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({ "ok": true, "task": task })))
}

pub async fn cover_backfill(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(50).clamp(1, 500) as usize;
    st.online.cover_backfill(limit).map(ok).map_err(map_err)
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
    st.online.covers_enrich(limit).map(ok).map_err(map_err)
}

pub async fn scrape(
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
    st.online.scrape(&req).map(ok).map_err(map_err)
}

pub async fn lx_status(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    Ok(ok(json!({"enabled": false, "sources": [], "note": "洛雪源未配置"})))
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
    st.online.lx_search(&req).map(ok).map_err(map_err)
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
    st.online.lx_play(&req).map(ok).map_err(map_err)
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
            st.online.call($op, &req).map(ok).map_err(map_err)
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
            st.online.call($op, &req).map(ok).map_err(map_err)
        }
    };
}

use super::admin;

online_op!(online_health, "health", auth);
online_op!(online_setup, "setup", auth);
online_op!(online_setup_install, "setup.install", admin);
online_op!(online_artists, "artists", auth);
online_op!(online_search_stream, "search.stream", auth);
online_op!(online_alternatives, "alternatives", auth);
online_op!(online_probe, "probe", admin);
online_op!(online_meta, "meta", auth);
online_op!(online_preview, "preview", auth);
online_op!(online_playlist, "playlist", auth);
online_op!(online_playlist_search, "playlist.search", auth);
online_op!(online_playlist_import, "playlist.import", auth);
online_op!(online_playlist_import_get, "playlist.import.get", auth, id);
online_op!(online_playlist_favorite, "playlist.favorite", auth);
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
        quality: crate::util::q_trim(&q, "quality").to_string(),
        lx_only: false,
    };
    let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(60));
    let played = core
        .play(&req, &budget)
        .await
        .map_err(|e| map_err(e.to_string()))?;
    Ok(ok(json!({ "item": played })))
}
online_op!(online_chart, "chart", auth);
/// `POST /api/online/download/batch`
///
/// 每首曲目先经在线解析拿到直链，再进进程内下载队列。单曲失败不拖垮整批：
/// 失败的放进 `failed` 让前端逐条提示。Go 版是把整批丢给 sidecar，这里改成
/// 边解析边入队，进度更早可见。
pub async fn online_download_batch(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(core) = st.core_online.clone() else {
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

    let mut tasks: Vec<String> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for it in input.items {
        if it.source.trim().is_empty() || it.id.trim().is_empty() {
            continue;
        }
        let req = tingyu_core::online::PlayRequest {
            source: it.source.clone(),
            id: it.id.clone(),
            name: it.name.clone(),
            singer: it.singer.clone(),
            album: it.album.clone(),
            duration: it.duration,
            quality: quality.clone(),
            lx_only: false,
        };
        let budget = tingyu_core::online::Budget::new(std::time::Duration::from_secs(45));
        let played = match core.play(&req, &budget).await {
            Ok(p) => p,
            Err(e) => {
                failed.push(json!({"id": it.id, "name": it.name, "error": e.to_string()}));
                continue;
            }
        };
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
        match st.dl_queue.enqueue(dreq) {
            Ok(id) => tasks.push(id),
            Err(e) => failed.push(json!({"id": it.id, "name": it.name, "error": e.to_string()})),
        }
    }
    Ok(ok(json!({
        "ok": true,
        "queued": tasks.len(),
        "tasks": tasks,
        "failed": failed,
    })))
}
online_op!(lx_scripts, "lx.scripts", auth);
online_op!(lx_scripts_save, "lx.scripts.save", admin);
online_op!(lx_scripts_delete, "lx.scripts.delete", admin, id);
online_op!(lx_scripts_enable, "lx.scripts.enable", admin, id);
online_op!(lx_scripts_test, "lx.scripts.test", admin, id);
online_op!(lx_order, "lx.order", admin);
online_op!(lx_host_start, "lx.host.start", admin);
