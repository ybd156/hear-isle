//! 曲目相关：列表 / 详情 / 元数据 / 音频流 / 转码会话 / 漫游。
//!
//! 全部走 `crate::domain` 的 `Library` 与 `Playback`，这里只做参数与形状转换。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use tingyu_core::{Artist, Track};

use super::view::View;
use super::{envelope, require};
use crate::domain::library::TrackQuery;
use crate::domain::playback::{codec_for, StreamError, StreamOpts};
use crate::state::AppState;

/// 默认页大小。飞牛客户端通常显式传 `size`，这里只是兜底。
const DEF_SIZE: usize = 50;

/// FNOS 的 `sort` 取值映射到 domain 的排序名。
fn sort_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "default" | "none" => "default".to_string(),
        "title" | "name" => "title".to_string(),
        "recent" | "latest" | "createdat" | "updatedat" | "addtime" => "recent".to_string(),
        "album" => "album".to_string(),
        "artist" => "artist".to_string(),
        "duration" | "time" => "duration".to_string(),
        other => other.to_string(),
    }
}

fn page_of(q: &HashMap<String, String>) -> (usize, usize) {
    crate::util::page_params_1based(q, DEF_SIZE)
}

fn tracks_response(st: &AppState, user: &str, page: crate::domain::Page<Track>, sort: &str) -> Response {
    let v = View::new(st, user);
    let list: Vec<Value> = page.items.iter().map(|t| v.track(t)).collect();
    envelope::paged(list, page.total, sort)
}

// ── 列表 ──────────────────────────────────────────────────────────────────

/// `GET /track/list?page&size&sort`。
pub async fn list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = page_of(&q);
    let sort = sort_name(crate::util::q_get(&q, "sort"));
    let query = TrackQuery {
        sort: sort.clone(),
        limit,
        offset,
        ..Default::default()
    };
    let page = st.lib.tracks(&query);
    tracks_response(&st, &who.user, page, &sort)
}

/// `GET /track/genre-detail/list?genreGUID&page&size&sort`。
pub async fn genre_detail_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let genre = crate::util::q_first(&q, &["genreGUID", "genreGuid", "genreId", "genre"]);
    let (limit, offset) = page_of(&q);
    let sort = sort_name(crate::util::q_get(&q, "sort"));
    if genre.trim().is_empty() {
        return envelope::paged(Vec::new(), 0, &sort);
    }
    // domain 里 Genre 的 id 就是名称，直接当过滤条件用。
    let query = TrackQuery {
        genre: Some(genre.trim().to_string()),
        sort: sort.clone(),
        limit,
        offset,
        ..Default::default()
    };
    let page = st.lib.tracks(&query);
    tracks_response(&st, &who.user, page, &sort)
}

/// `GET /track/album-detail/list?albumGUID&page&size`。
pub async fn album_detail_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let id = crate::util::q_first(&q, &["albumGUID", "albumGuid", "albumId", "guid"]);
    let (limit, offset) = page_of(&q);
    if id.trim().is_empty() {
        return envelope::paged(Vec::new(), 0, "");
    }
    let query = TrackQuery {
        album_id: Some(id.trim().to_string()),
        limit,
        offset,
        ..Default::default()
    };
    let page = st.lib.tracks(&query);
    tracks_response(&st, &who.user, page, "")
}

/// `GET /track/artist-detail/list?artistGUID&page&size&sort`。
pub async fn artist_detail_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let id = crate::util::q_first(&q, &["artistGUID", "artistGuid", "artistId", "guid"]);
    let (limit, offset) = page_of(&q);
    let sort = sort_name(crate::util::q_get(&q, "sort"));
    if id.trim().is_empty() {
        return envelope::paged(Vec::new(), 0, &sort);
    }
    let query = TrackQuery {
        artist_id: Some(id.trim().to_string()),
        sort: sort.clone(),
        limit,
        offset,
        ..Default::default()
    };
    let page = st.lib.tracks(&query);
    tracks_response(&st, &who.user, page, &sort)
}

/// `GET /track/playlist-detail/list?playlistGUID&page&size`。
///
/// 歌单里已失效的曲目照样返回，靠 `accessStatus==3` 让客户端显示灰条。
pub async fn playlist_detail_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let id = crate::util::q_first(&q, &["playlistGUID", "playlistGuid", "playlistId", "guid"]);
    let (limit, offset) = page_of(&q);
    if id.trim().is_empty() {
        return envelope::paged(Vec::new(), 0, "");
    }
    let Some(p) = st.db.playlist(id.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "playlist not found");
    };
    let mut tracks = st.lib.tracks_by_ids(&p.track_ids);
    tracks.retain(|t| !t.hidden);
    let total = tracks.len();
    let slice = crate::domain::paginate(&tracks, limit, offset);
    tracks_response(&st, &who.user, crate::domain::Page::new(total, slice), "")
}

// ── 元数据 ────────────────────────────────────────────────────────────────

/// `GET /track/metadata?guid=`。
pub async fn metadata_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "trackGUID", "trackGuid", "id"]);
    let Some(t) = st.lib.track(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };
    let v = View::new(&st, &who.user);
    envelope::ok(json!({"track": v.track(&t), "audioSpec": v.audio_spec(&t)}))
}

/// `POST /track/metadata`：改标题/专辑/歌手/风格/封面/碟号/音轨号/年份。
pub async fn metadata_set(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(mut t) = st.db.track(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };

    if let Some(title) = v.get("title").and_then(|x| x.as_str()) {
        let title = title.trim();
        if !title.is_empty() {
            t.title = title.to_string();
        }
    }
    // album 可以是对象 {guid,name}，也可以直接是字符串。
    match v.get("album") {
        Some(Value::Object(o)) => {
            if let Some(name) = o.get("name").and_then(|x| x.as_str()) {
                t.album = name.trim().to_string();
            }
            if let Some(g) = o.get("guid").and_then(|x| x.as_str()) {
                if !g.trim().is_empty() {
                    t.album_id = g.trim().to_string();
                }
            }
        }
        Some(Value::String(s)) => t.album = s.trim().to_string(),
        _ => {}
    }
    if let Some(list) = v.get("artistGUIDs").and_then(|x| x.as_array()) {
        let all: Vec<Artist> = st.db.artists();
        let mut names: Vec<String> = Vec::new();
        let mut first_id = String::new();
        for id in list.iter().filter_map(|x| x.as_str()) {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            if first_id.is_empty() {
                first_id = id.to_string();
            }
            match all.iter().find(|a| a.id == id) {
                Some(a) => names.push(a.name.clone()),
                None => names.push(id.to_string()),
            }
        }
        if !names.is_empty() {
            t.artist = names.join("/");
            t.artist_id = first_id;
        }
    }
    if let Some(list) = v.get("genreGUIDs").and_then(|x| x.as_array()) {
        let names: Vec<String> = list
            .iter()
            .filter_map(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        t.genre = names.join("/");
    }
    // coverGUID 是 key，coverId 是带前缀的 id。
    let mut cover_key = v
        .get("coverGUID")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if let Some(id) = v.get("coverId").and_then(|x| x.as_str()) {
        let bare = super::view::strip_cover_prefix(id);
        if cover_key.is_empty() {
            cover_key = bare.to_string();
        }
    }
    if !cover_key.is_empty() {
        t.cover_key = cover_key;
        t.has_cover = true;
    }
    if let Some(n) = v.get("discNo").and_then(|x| x.as_i64()) {
        t.disc_no = n as i32;
    }
    if let Some(n) = v.get("trackNo").and_then(|x| x.as_i64()) {
        t.track_no = n as i32;
    }
    if let Some(n) = v.get("year").and_then(|x| x.as_i64()) {
        t.year = n as i32;
    }

    st.db.upsert_track(t.clone());
    st.db.reindex_and_save();
    let view = View::new(&st, &who.user);
    envelope::ok(json!({"track": view.track(&t)}))
}

// ── 音频流 ────────────────────────────────────────────────────────────────

/// `GET /track/stream?guid=` —— 支持 Range/206；在线曲目 302 到源站。
pub async fn stream(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let _ = who;
    let guid = crate::util::q_first(&q, &["guid", "trackGUID", "trackGuid", "id"]);
    let Some(track) = st.lib.track(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };

    // 在线曲目（无本地文件）：交给在线层取链，302 过去。
    if st.play.local_path(&track).is_none() && !track.online_id.trim().is_empty() {
        let quality = crate::util::q_first(&q, &["quality", "level"]);
        match st.online.url(&track.online_id, quality.trim()) {
            Ok(v) => {
                if let Some(url) = v.get("url").and_then(|x| x.as_str()) {
                    if !url.trim().is_empty() {
                        return axum::response::Redirect::temporary(url).into_response();
                    }
                }
                return envelope::fail(envelope::CODE_INTERNAL, "online url unavailable");
            }
            Err(e) => return envelope::fail(envelope::CODE_INTERNAL, e),
        }
    }

    let opts = StreamOpts {
        format: crate::util::q_first(&q, &["format", "codec"]),
        bitrate: crate::util::q_first(&q, &["bitrate"]),
        download: false,
        range: headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        if_range: headers
            .get(header::IF_RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        head_only: false,
    };
    match st.play.stream(&track, &opts).await {
        Ok(resp) => resp,
        Err(e) => stream_error(e),
    }
}

fn stream_error(e: StreamError) -> Response {
    match e {
        StreamError::NotFound => envelope::fail(envelope::CODE_NOT_FOUND, "audio file not found"),
        StreamError::Unreadable => envelope::fail(envelope::CODE_NOT_FOUND, "audio file unreadable"),
        StreamError::BadFormat => envelope::fail(envelope::CODE_BAD_PARAM, "unsupported format"),
        StreamError::Busy => envelope::fail(envelope::CODE_INTERNAL, "transcoder busy, retry later"),
    }
}

// ── 转码会话 ──────────────────────────────────────────────────────────────

/// `POST /track/transcode`：`{guid, output:{codec,channel,bitrate}}` → `{url}`。
pub async fn transcode_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(track) = st.lib.track(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };
    if st.play.local_path(&track).is_none() {
        return envelope::fail(envelope::CODE_NOT_FOUND, "audio file not found");
    }
    let output = v.get("output").cloned().unwrap_or(Value::Null);
    let codec = output
        .get("codec")
        .and_then(|x| x.as_str())
        .unwrap_or("mp3")
        .trim()
        .to_ascii_lowercase();
    // bitrate 只在 codec=flac 时下发音质参数；mp3/opus 带了会掉音质，规格 §4.2。
    let bitrate = output.get("bitrate").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    let channel = output.get("channel").and_then(|x| x.as_i64()).unwrap_or(2) as i32;
    if codec_for(&codec).is_none() {
        return envelope::fail(envelope::CODE_BAD_PARAM, "unsupported codec");
    }
    let s = st
        .play
        .session_create(&track.id, &codec, channel.max(1), if codec == "flac" { bitrate } else { 0 });
    envelope::ok(json!({
        "url": format!("/music/api/v1/track/transcode/stream?sid={}", s.id),
        "sessionId": s.id,
        "codec": s.codec,
    }))
}

/// `GET /track/transcode/stream?sid=` —— `data.url` 落点，边转边发。
pub async fn transcode_stream(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let sid = crate::util::q_first(&q, &["sid", "sessionId", "id"]);
    let Some(s) = st.play.sessions().into_iter().find(|s| s.id == sid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "transcode session not found");
    };
    st.play.session_heartbeat(&s.id, crate::util::now_unix());
    let Some(track) = st.lib.track(&s.track_id) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };
    let Some(path) = st.play.local_path(&track) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "audio file not found");
    };
    let bitrate = if s.bitrate > 0 {
        format!("{}k", s.bitrate)
    } else {
        String::new()
    };
    // 没装 ffmpeg 时转不了码：退回直接发原文件（App 至少还能放），
    // 而不是给一个 200 + 空 body。
    if !st.play.ffmpeg_available() {
        let opts = crate::domain::playback::StreamOpts {
            range: headers
                .get(axum::http::header::RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string(),
            ..Default::default()
        };
        return match st.play.stream(&track, &opts).await {
            Ok(resp) => resp,
            Err(e) => stream_error(e),
        };
    }
    match st.play.transcode(&path, &s.codec, &bitrate).await {
        Ok(resp) => resp,
        Err(e) => stream_error(e),
    }
}

/// 按 `guid` 找会话：先当 track_id 找，再当 session id 找。
fn find_sessions(st: &AppState, guid: &str) -> Vec<String> {
    let guid = guid.trim();
    if guid.is_empty() {
        return Vec::new();
    }
    st.play
        .sessions()
        .into_iter()
        .filter(|s| s.track_id == guid || s.id == guid)
        .map(|s| s.id)
        .collect()
}

/// `POST /track/transcode/heartbeat`：`{guid,timestamp}`。
pub async fn transcode_heartbeat(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("");
    let ts = v.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
    let ids = find_sessions(&st, guid);
    if ids.is_empty() {
        return envelope::fail(envelope::CODE_NOT_FOUND, "transcode session not found");
    }
    let mut renewed = 0;
    for id in &ids {
        // timestamp 非零才算有效心跳（规格 §4.2）。
        if st.play.session_heartbeat(id, if ts > 0 { ts } else { 0 }) {
            renewed += 1;
        }
    }
    envelope::ok(json!({"renewed": renewed}))
}

/// `POST /track/transcode/quit`：`{guid}`。
pub async fn transcode_quit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("");
    let ids = find_sessions(&st, guid);
    if ids.is_empty() {
        return envelope::ok(json!({"released": 0}));
    }
    let mut released = 0;
    for id in &ids {
        if st.play.session_quit(id) {
            released += 1;
        }
    }
    envelope::ok(json!({"released": released}))
}

// ── 漫游 ──────────────────────────────────────────────────────────────────

fn roam_track(v: &View<'_>, t: &Track) -> Value {
    let roam_id = format!("{}@{}", t.id, crate::util::now_millis());
    json!({"roamId": roam_id, "track": v.track(t)})
}

/// `GET /track/roam-start?deviceId=`。
pub async fn roam_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let device = crate::util::q_first(&q, &["deviceId", "device", "deviceID"]);
    let device = if device.trim().is_empty() {
        "anonymous".to_string()
    } else {
        device.trim().to_string()
    };
    let Some(t) = st.play.roam_start(&device) else {
        return envelope::ok(json!({"current": Value::Null, "next": Value::Null}));
    };
    let v = View::new(&st, &who.user);
    envelope::ok(json!({
        "current": roam_track(&v, &t),
        "next": Value::Null,
    }))
}

/// `GET /track/roam-next?deviceId&relativeRoamId`。
pub async fn roam_next(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let device = crate::util::q_first(&q, &["deviceId", "device", "deviceID"]);
    let device = if device.trim().is_empty() {
        "anonymous".to_string()
    } else {
        device.trim().to_string()
    };
    // relativeRoamId 形如 `<trackId>@<毫秒>`，取 `@` 前的曲目 id 作定位。
    let rel_raw = crate::util::q_first(&q, &["relativeRoamId", "roamId", "relativeId"]);
    let rel = rel_raw.split('@').next().unwrap_or("").trim().to_string();
    let Some(t) = st.play.roam_next(&device, &rel) else {
        return envelope::ok(json!({
            "previous": Value::Null,
            "current": Value::Null,
            "next": Value::Null,
        }));
    };
    let v = View::new(&st, &who.user);
    envelope::ok(json!({
        "previous": Value::Null,
        "current": roam_track(&v, &t),
        "next": Value::Null,
    }))
}
