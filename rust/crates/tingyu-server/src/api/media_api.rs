//! 媒体面：音频流、封面、歌词、图片代理、上传、转码会话、漫游。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{auth, json_body, St};
use crate::domain::playback::{StreamOpts, TranscodeSession};
use crate::domain::sharing::{parse_multipart, UploadedFile};
use crate::envelope::{ok, ApiError};

fn stream_opts(q: &HashMap<String, String>, headers: &HeaderMap) -> StreamOpts {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
    StreamOpts {
        format: crate::util::q_trim(q, "format"),
        bitrate: crate::util::q_trim(q, "bitrate"),
        download: crate::util::q_flag(q, "download"),
        range: get("range").unwrap_or_default(),
        if_range: get("if-range").unwrap_or_default(),
        head_only: false,
    }
}

pub async fn stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // 音频流要能被 <audio> 直接引用，所以认证失败回纯文本 401 而不是 JSON。
    let ctx = match st.auth(&headers, &method, &q) {
        Ok(c) => c,
        Err(_) => {
            return Ok((StatusCode::UNAUTHORIZED, "未登录或登录已过期\n").into_response());
        }
    };
    let _ = ctx;
    let id = if id.trim().is_empty() {
        crate::util::q_trim(&q, "trackId").to_string()
    } else {
        id.trim().to_string()
    };
    let Some(track) = st.lib.track(&id) else {
        return Ok((StatusCode::NOT_FOUND, "曲目不存在\n").into_response());
    };
    let mut opts = stream_opts(&q, &headers);
    opts.head_only = method == Method::HEAD;
    match st.play.stream(&track, &opts).await {
        Ok(resp) => Ok(resp),
        Err(e) => Ok(crate::domain::playback::stream_error_response(e)),
    }
}

pub async fn cover(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = match st.auth(&headers, &method, &q) {
        Ok(c) => c,
        Err(_) => return Ok((StatusCode::UNAUTHORIZED, "未登录或登录已过期\n").into_response()),
    };
    let _ = ctx;
    let key = key.trim().to_string();
    if key.is_empty() || key.contains("..") || key.contains('/') || key.contains('\\') {
        return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response());
    }
    let path = st.covers_dir().join(&key);
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(_) => return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response()),
    };
    let ext = tingyu_core::media::cover::sniff_ext(&data);
    let mime = mime_static(crate::util::mime_for_ext(ext));
    let mut resp = Response::new(axum::body::Body::from(data));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    Ok(resp)
}

fn mime_static(m: &str) -> &'static str {
    match m {
        "image/png" => "image/png",
        "image/webp" => "image/webp",
        "image/gif" => "image/gif",
        "image/bmp" => "image/bmp",
        _ => "image/jpeg",
    }
}

pub async fn lyric(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(track) = st.lib.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let doc = st.play.lyric(&track).await;
    Ok(ok(json!({ "lyric": doc.lyric })))
}

pub async fn proxy_image(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let url = crate::util::q_trim(&q, "url").to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(ApiError::bad_request("url 参数不合法"));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|_| ApiError::internal("网络组件初始化失败"))?;
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => return Err(ApiError::internal(format!("拉取失败：{e}"))),
    };
    let status = resp.status();
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ApiError::internal(format!("读取失败：{e}")))?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(ApiError::bad_request("图片过大"));
    }
    let mut out = Response::new(axum::body::Body::from(bytes));
    let h = out.headers_mut();
    if let Ok(v) = header::HeaderValue::from_str(&mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=86400"),
    );
    if !status.is_success() {
        *out.status_mut() = StatusCode::from_u16(502).unwrap_or(StatusCode::BAD_GATEWAY);
    }
    Ok(out)
}

// ── 上传 ─────────────────────────────────────────────────────────────────

pub async fn upload(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !ct.to_ascii_lowercase().starts_with("multipart/form-data") {
        return Err(ApiError::bad_request("需要 multipart/form-data"));
    }
    let sub = crate::util::q_trim(&q, "sub").to_string();
    let parts = parse_multipart(&ct, &body);
    let mut files: Vec<UploadedFile> = Vec::new();
    for p in parts {
        if p.filename.is_empty() {
            continue;
        }
        match st.uploads.save(&p.filename, &p.data, &sub) {
            Ok(f) => files.push(f),
            Err(e) => return Err(ApiError::bad_request(e)),
        }
    }
    Ok(ok(json!({"total": files.len(), "items": files})))
}

pub async fn upload_cover(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let parts = parse_multipart(&ct, &body);
    let mut file: Option<(String, Vec<u8>)> = None;
    let mut track_id = crate::util::q_trim(&q, "trackId").to_string();
    let mut playlist_id = crate::util::q_trim(&q, "playlistId").to_string();
    for p in parts {
        if !p.filename.is_empty() {
            if file.is_none() {
                file = Some((p.filename.clone(), p.data));
            }
        } else if p.name == "trackId" {
            track_id = String::from_utf8_lossy(&p.data).trim().to_string();
        } else if p.name == "playlistId" {
            playlist_id = String::from_utf8_lossy(&p.data).trim().to_string();
        }
    }
    let Some((_name, data)) = file else {
        return Err(ApiError::bad_request("缺少图片文件"));
    };
    if data.len() < tingyu_core::media::cover::MIN_COVER_BYTES {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    if tingyu_core::media::cover::sniff_ext(&data).is_empty() {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    let key = tingyu_core::media::cover::cover_key(&data);
    if key.is_empty() {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    let dir = st.covers_dir();
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    std::fs::write(dir.join(&key), &data).map_err(|e| ApiError::internal(e.to_string()))?;

    let mut cover_id = format!("cover_{key}");
    if !track_id.is_empty() {
        if let Some(mut t) = st.db.track(&track_id) {
            t.cover_key = key.clone();
            t.has_cover = true;
            st.db.upsert_track(t);
            st.db.save();
            cover_id = format!("track_{track_id}");
        }
    } else if !playlist_id.is_empty() {
        if st.coll.set_cover(&playlist_id, &key) {
            cover_id = format!("playlist_{playlist_id}");
        }
    }
    Ok(ok(json!({"coverId": cover_id, "coverGUID": key, "coverKey": key})))
}

// ── 曲目元数据写入 ───────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct MetaBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default, alias = "artistIds", alias = "artists")]
    artist_guids: Option<Vec<String>>,
    #[serde(default, alias = "genres")]
    genre_guids: Option<Vec<String>>,
    #[serde(default, alias = "coverGUID")]
    cover_guid: Option<String>,
    #[serde(default, alias = "coverId")]
    cover_id: Option<String>,
    #[serde(default, alias = "discNo")]
    disc_no: Option<i64>,
    #[serde(default, alias = "trackNo")]
    track_no: Option<i64>,
    #[serde(default)]
    year: Option<i64>,
}

pub async fn update_track_meta(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(mut t) = st.db.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let b: MetaBody = json_body(&body, 1 << 20, "参数错误")?;
    if let Some(v) = b.title {
        let v = v.trim().to_string();
        if !v.is_empty() {
            t.title = v;
        }
    }
    if let Some(v) = b.album {
        t.album = v.trim().to_string();
    }
    let names = |ids: &[String]| -> Vec<String> {
        let all = st.db.artists();
        ids.iter()
            .map(|g| {
                all.iter()
                    .find(|a| &a.id == g)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| g.clone())
            })
            .collect()
    };
    if let Some(ids) = b.artist_guids {
        let list = names(&ids);
        if !list.is_empty() {
            t.artist = list.join(" / ");
        }
    } else if let Some(v) = b.artist {
        t.artist = v.trim().to_string();
    }
    if let Some(ids) = b.genre_guids {
        if !ids.is_empty() {
            t.genre = ids.join(" / ");
        }
    }
    if let Some(k) = b.cover_guid.or(b.cover_id) {
        let k = k.trim().to_string();
        let k = if let Some(rest) = k.strip_prefix("cover_") {
            rest.to_string()
        } else if let Some(rest) = k.strip_prefix("track_") {
            // track_<guid> 表示"该曲目自己的封面"，沿用当前 key。
            let _ = rest;
            t.cover_key.clone()
        } else {
            k
        };
        if !k.is_empty() {
            t.cover_key = k;
            t.has_cover = true;
        }
    }
    if let Some(v) = b.disc_no {
        t.disc_no = v.max(0) as i32;
    }
    if let Some(v) = b.track_no {
        t.track_no = v.max(0) as i32;
    }
    if let Some(v) = b.year {
        t.year = v.max(0) as i32;
    }
    st.db.upsert_track(t.clone());
    st.db.reindex_and_save();
    Ok(ok(json!({"ok": true, "track": t})))
}

// ── 转码会话 ─────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct TranscodeBody {
    #[serde(default, alias = "trackGUID")]
    track_id: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    channel: Option<i64>,
    #[serde(default)]
    bitrate: Option<i64>,
}

pub async fn transcode_create(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: TranscodeBody = json_body(&body, 1 << 20, "参数错误")?;
    let id = b.track_id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("缺少 trackGUID"));
    }
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    let s = st.play.session_create(
        &id,
        &b.codec,
        b.channel.unwrap_or(2) as i32,
        b.bitrate.unwrap_or(0) as i32,
    );
    let _ = ctx;
    Ok(ok(json!({
        "sessionId": s.id,
        "id": s.id,
        "trackGUID": s.track_id,
        "codec": s.codec,
        "channel": s.channel,
        "bitrate": s.bitrate,
        "url": format!("/api/stream/{id}?format={}&transcode={}", s.codec, s.id),
    })))
}

pub async fn transcode_heartbeat(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    if st.play.session_heartbeat(&id, 0) {
        Ok(ok(json!({"ok": true, "sessionId": id})))
    } else {
        Err(ApiError::not_found("转码会话不存在或已过期"))
    }
}

pub async fn transcode_quit(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let gone = st.play.session_quit(&id);
    Ok(ok(json!({"ok": true, "removed": gone})))
}

/// compat 层用：直接拿会话列表。
pub fn sessions(st: &crate::state::AppState) -> Vec<TranscodeSession> {
    st.play.sessions()
}

// ── 漫游 ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct RoamBody {
    #[serde(default, alias = "deviceGUID")]
    device_id: String,
    #[serde(default)]
    relative_roam_id: Option<i64>,
}

pub async fn roam_start(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: RoamBody = json_body(&body, 1 << 20, "参数错误")?;
    let dev = if b.device_id.trim().is_empty() {
        crate::util::q_str(&q, "deviceId", "default").to_string()
    } else {
        b.device_id.trim().to_string()
    };
    let items: Vec<tingyu_core::Track> = st.play.roam_start(&dev).into_iter().collect();
    let total = items.len();
    Ok(ok(json!({
        "deviceId": dev,
        "relativeRoamId": 0,
        "total": total,
        "items": items,
    })))
}

pub async fn roam_next(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: RoamBody = json_body(&body, 1 << 20, "参数错误")?;
    let dev = if b.device_id.trim().is_empty() {
        crate::util::q_str(&q, "deviceId", "default").to_string()
    } else {
        b.device_id.trim().to_string()
    };
    let rel = b
        .relative_roam_id
        .or_else(|| crate::util::q_int_opt(&q, "relativeRoamId").map(|v| v as i64))
        .unwrap_or(0);
    let rel_key = rel.to_string();
    match st.play.roam_next(&dev, &rel_key) {
        Some(t) => Ok(ok(json!({"track": t, "relativeRoamId": rel + 1}))),
        None => Ok(ok(json!({"track": null, "relativeRoamId": rel}))),
    }
}

// ── 兼容风格别名：`/api/cover/get`、`/api/lyric/get` ──────────────────────
//
// 第三方客户端按查询参数写的这两条，行为与路径参数版一致；唯一差别是
// 曲目查不到时 lyric/get 回空歌词而不是 404（Go 版就是这么分的）。

pub async fn cover_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let key = crate::util::q_trim(&q, "key");
    cover(State(st), headers, method, Query(q), Path(key)).await
}

pub async fn lyric_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::q_trim(&q, "trackId");
    let Some(track) = st.lib.track(&id) else {
        return Ok(ok(json!({"lyric": ""})));
    };
    let doc = st.play.lyric(&track).await;
    Ok(ok(json!({ "lyric": doc.lyric })))
}

/// 公开分享流的单曲播放：不需要登录，但曲目必须在分享范围内。
pub async fn share_stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path((token, track_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let now = crate::util::now_unix();
    let Some(share) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    };
    if st.shares.expired(&share, now) {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    }
    let mut ids: Vec<String> = share.track_ids.clone();
    if !share.playlist_id.trim().is_empty() {
        if let Some(detail) = st
            .coll
            .detail(&share.playlist_id, "", true)
            .ok()
        {
            for t in detail.tracks.iter() {
                ids.push(t.id.clone());
            }
        }
    }
    let wanted = track_id.trim();
    if !ids.iter().any(|i| i == wanted) {
        return Err(ApiError::forbidden("该曲目不在分享范围内"));
    }
    let Some(track) = st.lib.track(wanted) else {
        return Err(ApiError::forbidden("该曲目不在分享范围内"));
    };
    let mut opts = stream_opts(&q, &headers);
    opts.head_only = method == Method::HEAD;
    match st.play.stream(&track, &opts).await {
        Ok(resp) => Ok(resp),
        Err(e) => Ok(crate::domain::playback::stream_error_response(e)),
    }
}
