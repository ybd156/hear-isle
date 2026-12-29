//! 曲目相关：列表 / 详情 / 元数据 / 音频流 / 转码会话 / 漫游。
//!
//! 全部走 `crate::domain` 的 `Library` 与 `Playback`，这里只做参数与形状转换。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use tingyu_core::{Artist, Track};

use super::view::{audio_spec, is_lossless_format, View};
use super::{envelope, require, require_admin};
use crate::domain::library::TrackQuery;
use crate::domain::playback::{StreamError, StreamOpts};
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

// 技术参数块（`audioSpec`）和容器无损判定都搬到了 `view`：
// `view::audio_spec` / `view::is_lossless_format`。
//
// 这两份以前在 `track.rs` 里各有一份**互相漂移**的副本 —— 那正是 Go 重构掉的
// 东西（`compat.go:845-847` 的注释：以前三个端点各拼一次，客户端码率一边 bps
// 一边 kbps）。现在全层只有一份实现，`track/list`、`track/metadata`、
// `track/audio-info` 都调它，口径不可能再分开。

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
        // 榜单曲目进不进飞牛客户端歌曲库（`track/list` 就是飞牛客户端的歌曲库列表，
        // 由独立开关 `fnosChartsInLibrary` 控制；网页端由 `chartsInLibrary` 控制）。
        include_online: st.settings().fnos_charts_in_library,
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
    // 在线榜单（只读歌单 `fnchart-<source>-<id>`）。
    if let Some((source, cid)) = super::charts::parse_chart_guid(id.trim()) {
        if !st.settings().fnos_show_online_charts {
            return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
        }
        return match super::charts::load_chart_playlist(&st, &source, &cid).await {
            Ok((_name, _cover, ids)) => {
                let mut tracks: Vec<Track> = st
                    .lib
                    .tracks_by_ids(&ids)
                    .into_iter()
                    .map(|t| prefer_local(&st, t))
                    .collect();
                tracks.retain(|t| !t.hidden);
                let total = tracks.len();
                let slice = crate::domain::paginate(&tracks, limit, offset);
                tracks_response(&st, &who.user, crate::domain::Page::new(total, slice), "")
            }
            Err(e) => envelope::fail(envelope::CODE_INTERNAL, format!("取不到这个榜单：{e}")),
        };
    }
    let Some(p) = st.db.playlist(id.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    // Go `compat.go:1378` 的 canEditPlaylist：非 owner 连「歌单存在 + 成员 id +
    // 分页总数」都不该看到（t62 实测 bob 曾拿到 code:0 的空列表）。
    if !st.coll.can_view(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权访问该歌单");
    }
    let mut tracks: Vec<Track> = st
        .lib
        .tracks_by_ids(&p.track_ids)
        .into_iter()
        .map(|t| prefer_local(&st, t))
        .collect();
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
    // 已下载的在线曲目：元数据/参数也按本地曲目返回（与 audio-info/stream 一致）。
    let t = prefer_local(&st, t);
    let v = View::new(&st, &who.user);
    // `audioSpec` 与内嵌 `track.audioSpec` 是**同一个函数**的同一个结果
    // （Go `compat.go:1120-1134`），客户端拿哪份都对得上。
    envelope::ok(json!({"track": v.track(&t), "audioSpec": audio_spec(&t)}))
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

/// 在线曲目已下载时的本地优先替换（与 `Playback::local_for_online` 同一口径）。
///
/// 飞牛客户端拿到的曲目对象、正在播放信息（`audio-info`/`metadata`）与音频流都
/// 应当指向已落地的本地文件及其真实参数，而不是继续拿虚拟在线曲目去换链。
pub(super) fn prefer_local(st: &AppState, t: Track) -> Track {
    match st.play.local_for_online(&t) {
        Some(mut local) => {
            // 兜底路径命中的本地曲目可能还带着 online_source/online_id（老数据 / 扫库
            // 写在本地曲目上的在线身份）。兼容层以 `online_id` 判「虚拟曲目」，替换后
            // 要按本地曲目出参数与真实文件路径，这里清掉在线身份（guid 仍是本地 id）。
            local.online_source.clear();
            local.online_id.clear();
            local
        }
        None => t,
    }
}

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
    // 在线曲目若已经下载过（`online_refs` 映射或库里同源同 id 的本地曲目），
    // 直接换成本地曲目走本地 Range/206，不再去在线层取链 302。
    let track = prefer_local(&st, track);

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
        raw: false,
    };

    // 在线曲目（无本地文件）：缓存命中走本地文件，否则交给在线层取链，302 过去。
    if st.play.local_path(&track).is_none() && !track.online_id.trim().is_empty() {
        // 1) 「缓存飞牛听过的音乐」已经缓存的曲目：把 path 指到缓存文件走 Range/206。
        if let (Some(entry), Some(path)) = (
            super::cache::entry_for(&st, &track.id),
            super::cache::cached_path(&st, &track.id),
        ) {
            // 旧缓存里可能躺着试听片段（例如 20kbps 的 m4a）：清掉它、重新取链，
            // 不能一直拿试听片段冒充整首。
            if super::cache::looks_like_preview(entry.bitrate_kbps) {
                super::cache::evict(&st, &track.id);
            } else {
                let mut local = track.clone();
                local.path = path.to_string_lossy().to_string();
                if !entry.format.trim().is_empty() {
                    local.format = entry.format.clone();
                }
                if entry.bitrate_kbps > 0 {
                    local.bitrate = entry.bitrate_kbps as i32;
                }
                if entry.size > 0 {
                    local.size = entry.size as i64;
                }
                if entry.duration > 0 {
                    local.duration = entry.duration as i32;
                }
                return match st.play.stream(&local, &opts).await {
                    Ok(resp) => envelope::no_sniff(resp),
                    Err(e) => stream_error(e),
                };
            }
        }
        // 飞牛客户端默认不带 quality（「原始音质」）：显式请求无损，源站没有无损时
        // 在线层按 Lossless → 320k → 128k 逐档降级，始终拿到源站能给的最高音质。
        let requested = crate::util::q_first(&q, &["quality", "level"]);
        let quality = if requested.trim().is_empty() {
            "lossless"
        } else {
            requested.trim()
        };
        let reference = online_reference(&track.online_source, &track.online_id);
        // 带歌名 / 歌手 / 时长取链：时长让「试听片段」码率校验生效，主源全失败时
        // 还能按歌名 + 歌手去其它源搜同一首兜底（不再直接报错）。
        let resolved = if track.online_source.trim().is_empty() {
            st.online.url(&reference, quality).await
        } else {
            let meta = serde_json::json!({
                "source": track.online_source.trim(),
                "id": track.online_id.trim(),
                "quality": quality,
                "name": track.title,
                "singer": track.artist,
                "album": track.album,
                "duration": track.duration,
            });
            st.online.url_meta(&meta).await
        };
        match resolved {
            Ok(v) => {
                if let Some(url) = v.get("url").and_then(|x| x.as_str()) {
                    let url = url.trim();
                    if !url.is_empty() {
                        // 开关打开时后台缓存音频并回写真实技术信息（不阻塞 302）。
                        super::cache::spawn_cache(&st, &track, url.to_string());
                        let mut resp = axum::response::Redirect::temporary(url).into_response();
                        resp.headers_mut().insert(
                            header::CACHE_CONTROL,
                            HeaderValue::from_static("no-store"),
                        );
                        return resp;
                    }
                }
                return envelope::fail(envelope::CODE_INTERNAL, "online url unavailable");
            }
            Err(e) => return envelope::fail(envelope::CODE_INTERNAL, e),
        }
    }

    match st.play.stream(&track, &opts).await {
        // 音频流也是原始字节：兼容层以前没有任何 `X-Content-Type-Options`，
        // 浏览器/壳子会把「被声明成音频的文件」按内容再嗅一遍（t98）。
        Ok(resp) => envelope::no_sniff(resp),
        Err(e) => stream_error(e),
    }
}

/// 在线层要 `源:id` 才会按「该源」解析并应用 LX 策略（`lxOnly` / `lxFirst`）；
/// 只给裸 id 会走 `url_by_id`（逐原生源试，完全绕开 LX 脚本）。
pub(super) fn online_reference(source: &str, id: &str) -> String {
    let source = source.trim();
    let id = id.trim();
    if source.is_empty() || id.contains(':') {
        id.to_string()
    } else {
        format!("{source}:{id}")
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

/// `POST /track/transcode`：`{guid, output:{codec,bitrate,channel}}`。
///
/// Go 语义（`tingyu/compat.go:2210-2324`）：**建或复用一份 HLS 会话**，返回
/// `{status:"ready"|"processing", guid, playlist:"preset.m3u8", codec, bitrate}`；
/// 客户端拿到 ready 后自己去拉 `GET track/hls/{guid}/preset.m3u8`。
/// 早期 Rust 版自作主张返回 `{url: /transcode/stream?sid=}`（Go 没有这条路径，
/// 客户端也不会走），已随本轮对齐删除。
pub async fn transcode_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return envelope::bad_param("请求体不是合法 JSON");
    };
    let guid = v
        .get("guid")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let Some(track) = st.lib.track(&guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "曲目不存在");
    };
    if !st.play.ffmpeg_available() {
        return envelope::fail(envelope::CODE_INTERNAL, "服务端未安装 ffmpeg，无法转码");
    }
    let opts = transcode_opts(&st, &track, &v);
    // Go 不预先查本地文件：文件缺失时 ffmpeg 起不来、等不满 hlsReadyWait，
    // 于是也是 `status:"processing"`（`compat.go:2323`）。这里保持同款可观测行为。
    let ready = match st.play.local_path(&track) {
        Some(src) => super::hls::ensure(&st, &guid, &src, opts.clone()).await.is_some(),
        None => false,
    };
    envelope::ok(json!({
        "status": if ready { "ready" } else { "processing" },
        "guid": guid,
        "playlist": "preset.m3u8",
        "codec": opts.codec,
        "bitrate": opts.bitrate,
    }))
}

/// Go `compatTranscode` 的输出参数归一化（`tingyu/compat.go:2232-2259`）。
///
/// `pub(super)` 只为让 `compat::fnos::tests` 能直接验归一化规则（码率/声道/编码器），
/// 不经 HTTP 也能测。
pub(super) fn transcode_opts(st: &AppState, track: &Track, body: &Value) -> super::hls::Options {
    let output = body.get("output").cloned().unwrap_or(Value::Null);
    // 只有明确要 opus 才用 opus，其余（aac/mp3/flac/空/未知）统一 aac。
    let wanted = output
        .get("codec")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let codec = if wanted == "opus" { "opus" } else { "aac" }.to_string();
    let mut bitrate = output.get("bitrate").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    if bitrate <= 0 {
        bitrate = super::hls::Options::parse_kbps(&st.db.settings().transcode_bitrate);
    }
    bitrate = bitrate.clamp(64, 320);
    // 有损源不要转出比源更高的码率：128k 源转 320k 只是虚标。
    if track.bitrate > 0 && !is_lossless_format(&track.format) && bitrate > track.bitrate {
        bitrate = track.bitrate;
    }
    let channel = output.get("channel").and_then(|x| x.as_i64()).unwrap_or(2) as i32;
    let channel = if channel == 1 || channel == 2 { channel } else { 2 };
    super::hls::Options {
        codec,
        bitrate,
        channel,
    }
}

/// `POST /track/transcode/heartbeat`：`{guid,timestamp}` → `{ok:true}`。
///
/// Go `compatTranscodeHeartbeat`（`tingyu/compat.go:2383-2397`）：按 `guid|` 前缀
/// 给 HLS 会话续期，**没有会话也回 `{ok:true}`**（`timestamp` 解出来但没用）。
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
    let _ = super::hls::beat(&st, guid);
    envelope::ok(json!({"ok": true}))
}

/// `POST /track/transcode/quit`：`{guid}` → `{ok:true}`。
///
/// Go `compatTranscodeQuit`（`tingyu/compat.go:2400-2418`）：杀进程 + 删分片目录，
/// 无论有没有会话都回 `{ok:true}`。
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
    super::hls::stop(guid.trim()).await;
    envelope::ok(json!({"ok": true}))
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

// ── 详情 / 删除 / 漫游回溯 / HLS ──────────────────────────────────────────

/// `GET /track/audio-info?guid=` —— App 播放前必问；缺了就被判「版本过低」。
pub async fn audio_info(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "trackGUID", "trackGuid", "id"]);
    let Some(t) = st.lib.track(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "曲目不存在");
    };
    // 在线曲目已下载到本地时，正在播放信息（曲目对象、audioSpec、streamUrl 的
    // guid）一律按本地曲目及其真实参数返回，避免 App 底栏继续显示在线曲目/直链。
    let mut t = prefer_local(&st, t);
    // 文件在服务端被替换后（即使还没重扫），audio-info 返回最新的 updatedAt/size；
    // 客户端据此判断缓存过期，配合带版本号的 streamUrl 重新取流。
    if let Some((secs, _nanos, size)) = stream_stamp(&st, &t) {
        t.mtime = secs;
        if size > 0 {
            t.size = size;
        }
    }
    let lossless = is_lossless_format(&t.format);
    // Go 里 `data.track.audioSpec`（`compatTrackObj` 951）和 `data.audioSpec`
    // （`compatAudioInfo` 1128）调的是**同一个** `compatAudioSpec`，所以这里
    // 不再需要「先渲染再覆盖内嵌字段」那一步 —— `View::track` 内嵌的已经是
    // `view::audio_spec` 的结果，两份逐字相同。
    let track = View::new(&st, &_who.user).track(&t);
    envelope::ok(json!({
        "guid": t.id,
        "track": track,
        "audioSpec": audio_spec(&t),
        "lossless": lossless,
        "streamUrl": stream_url(&st, &t),
    }))
}

/// 文件内容版本印记（mtime 秒、纳秒、大小）。文件不存在返回 None。
fn path_stamp(path: &str) -> Option<(i64, u32, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    Some((secs as i64, nanos, meta.len() as i64))
}

/// 该曲目实际会被流出的文件版本（与 `stream` 的优先级一致）：
/// 本地文件 / 在线曲目映射的已下载文件 / 飞牛缓存文件。
fn stream_stamp(st: &AppState, t: &Track) -> Option<(i64, u32, i64)> {
    if let Some(local) = st.play.local_for_online(t) {
        if let Some(stamp) = path_stamp(&local.path) {
            return Some(stamp);
        }
    }
    if let Some(p) = st.play.local_path(t) {
        if let Some(stamp) = path_stamp(&p.to_string_lossy()) {
            return Some(stamp);
        }
    }
    if let Some(p) = super::cache::cached_path(st, &t.id) {
        if let Some(stamp) = path_stamp(&p.to_string_lossy()) {
            return Some(stamp);
        }
    }
    None
}

/// `audio-info` 返回的播放地址：带内容版本 `v=<mtime>-<size>`。
/// 服务端替换音频后版本变化，客户端即使按 URL 缓存也会重新取流。
fn stream_url(st: &AppState, t: &Track) -> String {
    let mut url = format!("/music/api/v1/track/stream?guid={}", t.id);
    if let Some((secs, nanos, size)) = stream_stamp(st, t) {
        url.push_str(&format!("&v={secs}-{nanos}-{size}"));
    }
    url
}

/// `POST /track/delete`：`{guid, trackGUIDs[], isPermanent, deleteFiles}`。
///
/// `isPermanent || deleteFiles` 才是物理删除，否则进回收站（Go `compat.go:1170`）。
/// 删到东西才重建索引与重扫，否则空转一次扫描太贵。
pub async fn track_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点：Go `compat.go:102` 用的是 `compatAdmin`。
    // 注意错误必须**原样透传**：401 是掉线，403 才是「不是管理员」。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let permanent = v
        .get("isPermanent")
        .and_then(|x| x.as_bool())
        .unwrap_or(false)
        || v.get("deleteFiles")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
    let mut ids: Vec<String> = v
        .get("trackGUIDs")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        let one = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
        if !one.is_empty() {
            ids.push(one.to_string());
        }
    }

    let roots = st.db.roots();
    let mut deleted = 0usize;
    let mut files = 0usize;
    let mut ok_ids: Vec<String> = Vec::new();
    let mut failed = 0usize;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for id in &ids {
        let Some(t) = st.db.track(id) else {
            failed += 1;
            continue;
        };
        if !seen.insert(id.clone()) {
            failed += 1;
            continue;
        }
        let path = t.path.trim().to_string();
        if !path.is_empty() && crate::util::within_any(&roots, &path) {
            let p = std::path::Path::new(&path);
            if permanent {
                if std::fs::remove_file(p).is_ok() {
                    files += 1;
                    crate::domain::download_sidecars::remove_track_sidecars(&path);
                }
            } else if st.trash.move_in(p).is_some() {
                files += 1;
            }
        }
        ok_ids.push(id.clone());
    }
    if !ok_ids.is_empty() {
        deleted = st.db.remove_tracks_deferred(&ok_ids);
        st.db.reindex_and_save();
    }
    let task_id = super::task::add("deleteTrack", "删除曲目", ids.len(), ok_ids.len(), failed);
    envelope::ok(json!({
        "deleted": deleted,
        "files": files,
        "permanent": permanent,
        "taskId": task_id,
        "successCount": ok_ids.len(),
        "failCount": failed,
    }))
}

/// 一首曲目的漫游窗口（Go `compatRoamWindow`）。
fn roam_window(st: &AppState, rel: &str) -> (Option<Track>, Option<Track>, Option<Track>) {
    let items = st.db.visible_tracks();
    if items.is_empty() {
        return (None, None, None);
    }
    let idx = items.iter().position(|t| t.id == rel);
    let cur = match idx {
        Some(i) => i,
        // 定位不到就退回最后一个 —— 往回翻的语义下这是「从头开始」的镜像。
        None => items.len() - 1,
    };
    let prev = if cur > 0 { Some(items[cur - 1].clone()) } else { None };
    let cur_t = Some(items[cur].clone());
    let next = items.get(cur + 1).cloned();
    (prev, cur_t, next)
}

fn roam_slot(v: &View<'_>, t: &Option<Track>) -> Value {
    match t {
        Some(t) => roam_track(v, t),
        None => json!({"roamId": "", "track": Value::Null}),
    }
}

/// `GET /track/roam-previous?deviceId&relativeRoamId`。
///
/// Go 侧三个窗口字段（`previous/current/next`）恒存在，另外把 current 平铺一份到顶层
/// （`roamId` + `track`）—— 客户端两种读法都有。
pub async fn roam_previous(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let rel_raw = crate::util::q_first(&q, &["relativeRoamId", "roamId", "relativeId"]);
    let rel = rel_raw.split('@').next().unwrap_or("").trim().to_string();
    let (prev, cur, next) = roam_window(&st, &rel);
    let v = View::new(&st, &who.user);
    let current = roam_slot(&v, &cur);
    envelope::ok(json!({
        "previous": roam_slot(&v, &prev),
        "current": current,
        "next": roam_slot(&v, &next),
        "roamId": current["roamId"].clone(),
        "track": current["track"].clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_detection_covers_go_table() {
        // Go `isLosslessFormat`（compat.go:836）的表：漏一个会让 App 把无损显示成有损。
        for f in ["flac", "FLAC", ".flac", "ape", "wav", "alac", "dsf", "dff", "aiff"] {
            assert!(is_lossless_format(f), "{f} 应判无损");
        }
        for f in ["mp3", "aac", "m4a", "ogg", "opus", ""] {
            assert!(!is_lossless_format(f), "{f} 不应判无损");
        }
    }

    #[test]
    fn online_reference_prefixes_source_for_lx_routing() {
        // 虚拟曲目的 online_source + online_id 拼成 `源:id`，取链才会走
        // `play_from`（尊重 lxOnly / lxFirst），而不是只试原生源的裸 id 路径。
        assert_eq!(online_reference("netease", "12345"), "netease:12345");
        assert_eq!(online_reference("", "12345"), "12345");
        assert_eq!(online_reference("netease", "wy:12345"), "wy:12345");
    }
}
