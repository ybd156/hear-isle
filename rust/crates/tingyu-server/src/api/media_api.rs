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
    if !cover_key_ok(&key) {
        return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response());
    }
    // 走 `AppState` 里那份唯一的 `CoverStore`：查索引 + 一次读盘，
    // 不再每次请求 stat / 扫目录（与 FNOS `static/cover` 同一解析路径）。
    let data = match st.covers().read(&key) {
        Some(d) => d,
        None => return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response()),
    };
    let mime = cover_mime(&data);
    let mut resp = Response::new(axum::body::Body::from(data));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    Ok(resp)
}

/// 路径参数里的 key 能不能拼磁盘路径。
///
/// 这里只管「不能逃出封面目录」，不管 key 长什么样：带扩展名的旧链接
/// （`/api/cover/v3ab….jpg`）历史上就有，必须继续放行。
fn cover_key_ok(key: &str) -> bool {
    !key.is_empty() && !key.contains("..") && !key.contains('/') && !key.contains('\\')
}

/// `/api/cover` 的 `Content-Type`。
///
/// 之前这里是 `mime_for_ext(sniff_ext(bytes))` + 一张只认 png/webp/gif/bmp 的
/// 白名单，`avif`/`svg` 与嗅探失败一律退成 `image/jpeg` —— 浏览器按 jpeg 解码
/// 会直接白屏。`util::mime_for_cover` 已经做了「魔数 → 扩展名限 image/* → 兜底」，
/// 这里只补它不认的文本型 SVG（`<svg` / `<?xml … <svg`）再交给它。
fn cover_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"<svg") || (data.starts_with(b"<?xml") && find_svg_tag(data)) {
        return "image/svg+xml";
    }
    crate::util::mime_for_cover(data)
}

/// SVG 是文本，魔数只在开头几百字节里有效（XML 声明 + DOCTYPE + 注释都可能先行）。
fn find_svg_tag(data: &[u8]) -> bool {
    data.windows(4).take(1024).any(|w| w == b"<svg")
}

/// `/api/proxy-image` 的 `Content-Type`：上游给了 `image/*` 就照用，否则按字节判定。
///
/// 上游的 `Content-Type` 属于「它自己说的」，可能缺失 / `application/octet-stream`
/// / `text/plain`（图床常见），这时只有字节可信。
fn pick_mime(upstream_type: &str, bytes: &[u8]) -> String {
    if upstream_type.starts_with("image/") {
        upstream_type.to_string()
    } else {
        cover_mime(bytes).to_string()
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
    proxy_fetch(&url).await
}

/// 上游状态码 → 我们的状态码。
///
/// 4xx（404 居多：封面在源站被删）**原样透传** —— 前端据此走「没图」分支；
/// 5xx / 其它非成功一律 `502`：那是「上游坏了」，不是「这张图不存在」，
/// 混成 404 会让前端把临时故障当成永久缺失缓存下来。
fn proxy_status(upstream: reqwest::StatusCode) -> StatusCode {
    if upstream.is_client_error() {
        StatusCode::from_u16(upstream.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY)
    } else if upstream.is_success() {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    }
}

/// 拉取 + 转成响应（不含鉴权，便于单测直接打）。
async fn proxy_fetch(url: &str) -> Result<Response, ApiError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|_| ApiError::internal("网络组件初始化失败"))?;
    let resp = match client.get(url).send().await {
        Ok(r) => r,
        // 连接失败/超时：网关类错误，别报 500（那是「我们代码崩了」）。
        Err(e) => return Err(ApiError::new(StatusCode::BAD_GATEWAY, format!("拉取失败：{e}"))),
    };
    let status = resp.status();
    // 上游声明 image/* 就照用（可能是嗅探认不出的格式，如 svg+xml / heic）；
    // 否则按字节判定 —— 很多图床/CDN 对 png/jpeg 也回 application/octet-stream
    // 或干脆不给头，之前直接兜底 image/jpeg 会把 PNG 当 jpeg 交出去。
    let upstream_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bytes = resp
        .bytes()
        .await
        // 连上了但读一半断掉（远端 reset/挂了）：同样是网关侧故障，不是本机 500。
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取失败：{e}")))?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(ApiError::bad_request("图片过大"));
    }
    // 成功响应才去「猜图」；非 2xx 交给上游自己的 Content-Type —— 那多半是
    // 一段 HTML 错误页/纯文本，按图片魔数兜底成 `image/jpeg` 反而误导前端。
    let mime = if status.is_success() {
        pick_mime(&upstream_type, &bytes)
    } else if upstream_type.is_empty() {
        "text/plain".to_string()
    } else {
        upstream_type
    };
    let mut out = Response::new(axum::body::Body::from(bytes));
    let h = out.headers_mut();
    if let Ok(v) = header::HeaderValue::from_str(&mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=86400"),
    );
    *out.status_mut() = proxy_status(status);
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
    // 落盘统一交给 `CoverStore::put()`：文件名带后缀（`key + sniff_ext`）、索引
    // 增量更新。于是「刚上传的图」读侧立刻可见，不用等重扫目录；`/api/cover/<key>`
    // 的「无后缀补全」也不再依赖读侧的兜底分支。
    if st.covers().put(&data).is_none() {
        return Err(ApiError::internal("封面写盘失败"));
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    // 四组真实封面字节（只取魔数够用的前缀）。
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1];
    const AVIF: &[u8] = &[0, 0, 0, 0x20, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f'];
    const SVG: &[u8] = b"<?xml version=\"1.0\"?>\n<!-- logo -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    /// `/api/cover` 的关键回归：png/avif/svg 不能再被当成 image/jpeg 发出去。
    #[test]
    fn cover_mime_does_not_fall_back_to_jpeg() {
        assert_eq!(cover_mime(PNG), "image/png");
        assert_eq!(cover_mime(AVIF), "image/avif");
        assert_eq!(cover_mime(SVG), "image/svg+xml");
        assert_ne!(cover_mime(PNG), "image/jpeg");
        assert_ne!(cover_mime(AVIF), "image/jpeg");
        assert_ne!(cover_mime(SVG), "image/jpeg");
        // jpeg 本身当然是 jpeg（区分「正确识别」与「兜底」）。
        assert_eq!(cover_mime(JPEG), "image/jpeg");
        // 纯文本 <svg 不在开头 1KB 内时不当 SVG；认不出的字节仍走 util 的兜底。
        let mut late = vec![b' '; 1024];
        late.extend_from_slice(b"<svg/>");
        assert_eq!(cover_mime(&late), "image/jpeg");
    }

    /// `/api/proxy-image`：上游头可信就用它，不可信就按字节判定。
    #[test]
    fn pick_mime_prefers_upstream_image_type() {
        assert_eq!(pick_mime("image/svg+xml", PNG), "image/svg+xml");
        assert_eq!(pick_mime("image/heic", PNG), "image/heic");
        assert_eq!(pick_mime("application/octet-stream", PNG), "image/png");
        assert_eq!(pick_mime("text/plain; charset=utf-8", AVIF), "image/avif");
        assert_eq!(pick_mime("", JPEG), "image/jpeg");
        // 上游什么都没说、字节也认不出：保持既有兜底不变。
        assert_eq!(pick_mime("", b"<html>404</html>"), "image/jpeg");
    }

    /// `find_svg_tag` 只在前 1024 字节里找 `<svg`。
    #[test]
    fn find_svg_tag_is_bounded() {
        assert!(find_svg_tag(b"<svg/>"));
        assert!(find_svg_tag(b"<?xml version=\"1.0\"?><svg/>"));
        assert!(!find_svg_tag(b"<?xml version=\"1.0\"?><html/>"));
        assert!(!find_svg_tag(b""));
    }

    /// 每个用例一个干净目录（没有 tempfile dev-dep，就用进程号 + 标签）。
    fn scratch(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-cover-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 形状必须过 `tingyu_core::media::cover::valid_key`：`v3` + 29 位小写 hex（共 32）。
    /// 旧用例用的是 25 位短 key（`read_cover_bytes` 不校验所以能过），换成
    /// `CoverStore` 后校验在索引侧，key 形状不对会直接查不到 —— 用例跟着规范化。
    const KEY: &str = "v30123456789abcdef0123456789abcd";

    fn store(dir: &std::path::Path) -> tingyu_core::media::cover::CoverStore {
        tingyu_core::media::cover::CoverStore::open(dir).expect("封面目录应能打开")
    }

    /// 主回归：库里存的是无扩展名 key，磁盘上是 `key.png` —— 必须能取到。
    #[test]
    fn read_cover_bytes_completes_missing_extension() {
        let dir = scratch("noext");
        std::fs::write(dir.join(format!("{KEY}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), Some(PNG.to_vec()));
        // 补全出来的字节应当是图片本身，而不是目录列表之类的东西。
        assert_eq!(cover_mime(&s.read(KEY).unwrap()), "image/png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 兼容性：带扩展名的旧链接（`/api/cover/<key>.jpg`）仍要 200。
    #[test]
    fn read_cover_bytes_accepts_legacy_extended_key() {
        let dir = scratch("withext");
        std::fs::write(dir.join(format!("{KEY}.jpg")), JPEG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(&format!("{KEY}.jpg")), Some(JPEG.to_vec()));
        // 无扩展名同时也要能命中同一个文件（两种链接共存）。
        assert_eq!(s.read(KEY), Some(JPEG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真不存在的 key 仍然是 404，不能因为补全逻辑变成「读出别的东西」。
    #[test]
    fn read_cover_bytes_missing_key_is_none() {
        let dir = scratch("missing");
        // 目录里放一张「别人的图」（形状合法但 key 不同），再查 KEY 必须查不到。
        const OTHER: &str = "v3000000000000000000000000000000";
        std::fs::write(dir.join(format!("{OTHER}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), None);
        // 同目录里存在的那个 key 反而要能读到（证明返回 None 不是「目录读不到」）。
        assert_eq!(s.read(OTHER), Some(PNG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 安全拦截在拼路径之前：`..`、`/`、`\` 一个都不许过。
    #[test]
    fn cover_key_guard_rejects_traversal() {
        assert!(cover_key_ok(KEY));
        assert!(cover_key_ok(&format!("{KEY}.jpg")));
        assert!(!cover_key_ok(""));
        assert!(!cover_key_ok(".."));
        assert!(!cover_key_ok("../secret"));
        assert!(!cover_key_ok("a/b"));
        assert!(!cover_key_ok("a\\b"));
        assert!(!cover_key_ok(&format!("{KEY}/../secret")));
    }

    // ── /api/proxy/image（t54 的容错契约）────────────────────────────────

    /// 拼一条「上游」原始 HTTP 响应，给 [`tingyu_core::online::mock::MockServer`] 用。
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

    async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体")
            .to_vec()
    }

    /// t54 契约①：上游 404 要**原样透传** —— 状态 404、Content-Type 用上游的、
    /// body 非空。以前统一改成 502，前端会把「这张图不存在」当「上游故障」反复重试。
    #[tokio::test]
    async fn proxy_image_passes_upstream_404_through() {
        use tingyu_core::online::mock;
        let body = b"<html>404 not found</html>";
        let srv = mock::MockServer::start(vec![raw_response(
            "404 Not Found",
            &[("Content-Type", "text/html")],
            body,
        )])
        .await;

        let resp = proxy_fetch(&format!("{}/missing.png", srv.base()))
            .await
            .expect("上游 404 不是我们的内部错误");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "上游 404 必须原样透传");
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            ct.starts_with("text/html"),
            "Content-Type 应沿用上游声明，实际: {ct}"
        );
        let got = body_bytes(resp).await;
        assert!(!got.is_empty(), "404 也要把上游 body 交出去，不能空");
        assert_eq!(got, body, "body 必须与上游一致");
    }

    /// t54 契约②：连不上上游 → 502（网关类），不是 500，也不是 404。
    #[tokio::test]
    async fn proxy_image_connection_failure_is_bad_gateway() {
        // 绑一个端口再立刻释放：该端口基本不可能被别的进程抢到，于是稳定报连接失败。
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("绑临时端口");
            l.local_addr().expect("取端口").port()
        };
        let err = proxy_fetch(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .expect_err("连不上必须报错");
        assert_eq!(
            err.status,
            StatusCode::BAD_GATEWAY,
            "连接失败应是 502，实际 {} ({})",
            err.status,
            err.message
        );
    }

    /// 上游 5xx 归到 502（「上游坏了」），与 4xx 的透传区分开。
    #[test]
    fn proxy_status_maps_server_errors_to_502() {
        use reqwest::StatusCode as R;
        assert_eq!(proxy_status(R::OK), StatusCode::OK);
        assert_eq!(proxy_status(R::NOT_FOUND), StatusCode::NOT_FOUND);
        assert_eq!(proxy_status(R::FORBIDDEN), StatusCode::FORBIDDEN);
        assert_eq!(proxy_status(R::INTERNAL_SERVER_ERROR), StatusCode::BAD_GATEWAY);
        assert_eq!(proxy_status(R::BAD_GATEWAY), StatusCode::BAD_GATEWAY);
    }
}
