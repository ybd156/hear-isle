//! 曲库读接口：统计、专辑、艺术家、曲目、搜索、目录浏览、曲库根、扫描、设置、日志。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Value};
use tingyu_core::model::Track;

use super::{admin, auth, json_body, St};
use crate::domain::library::{PlaylistHit, TrackQuery};
use crate::domain::{Page, ScoredTrack};
use crate::envelope::{ok, ApiError};
use tingyu_core::{Album, Artist};

fn track_query(q: &HashMap<String, String>) -> TrackQuery {
    let mut tq = TrackQuery::default();
    tq.album_id = crate::util::q_opt(q, "albumId");
    tq.artist_id = crate::util::q_opt(q, "artistId");
    tq.genre = crate::util::q_opt(q, "genre");
    tq.format = crate::util::q_opt(q, "format");
    tq.q = crate::util::q_opt(q, "q");
    tq.dup_only = crate::util::q_flag(q, "dup");
    tq.include_hidden = crate::util::q_flag(q, "hidden");
    tq.sort = crate::util::q_str(q, "sort", "default");
    let (limit, offset) = crate::util::page_params(q, 500);
    tq.limit = limit;
    tq.offset = offset;
    tq
}

pub async fn stats(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    // Go 的 db.Stats() 把 LastScan 一并塞进响应（前端首页直接读 scan.running 判扫描态），
    // 这里保持同构，不是冗余字段。
    let mut s = st.ops.stats(st.settings().charts_in_library);
    s["scan"] = serde_json::to_value(st.ops.scan_state()).unwrap_or(serde_json::Value::Null);
    Ok(ok(s))
}

pub async fn albums(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let sort = crate::util::q_str(&q, "sort", "name").to_string();
    let (limit, offset) = crate::util::page_params(&q, 200);
    let page = st.lib.albums(&sort, limit, offset);
    Ok(ok(page))
}

pub async fn album(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::normalize_sub(&id).ok_or_else(|| ApiError::bad_request("路径非法"))?;
    let Some(a) = st.lib.album(&id) else {
        return Err(ApiError::not_found("专辑不存在"));
    };
    let tracks = st.lib.album_tracks(&id);
    Ok(ok(json!({
        "album": a,
        "cover": st.lib.album_online_cover(&id),
        "tracks": tracks,
    })))
}

pub async fn delete_album(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // 曲库是所有人共享的：删专辑/删文件是管理员级操作。
    admin(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.lib.album(&id).is_none() {
        return Err(ApiError::not_found("专辑不存在"));
    }
    let ids: Vec<String> = st.lib.album_tracks(&id).into_iter().map(|t| t.id).collect();
    Ok(ok(delete_tracks(&st, &ids, &q).await))
}

pub async fn artists(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let sort = crate::util::q_str(&q, "sort", "name").to_string();
    let (limit, offset) = crate::util::page_params(&q, 500);
    Ok(ok(st.lib.artists(&sort, limit, offset)))
}

pub async fn artist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::normalize_sub(&id).ok_or_else(|| ApiError::bad_request("路径非法"))?;
    let Some(a) = st.lib.artist(&id) else {
        return Err(ApiError::not_found("艺术家不存在"));
    };
    Ok(ok(json!({
        "artist": a,
        "albums": st.lib.artist_albums(&id),
        "tracks": st.lib.artist_tracks(&id),
    })))
}

pub async fn delete_artist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.lib.artist(&id).is_none() {
        return Err(ApiError::not_found("艺术家不存在"));
    }
    let ids: Vec<String> = st.lib.artist_tracks(&id).into_iter().map(|t| t.id).collect();
    Ok(ok(delete_tracks(&st, &ids, &q).await))
}

pub async fn artist_rules(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    Ok(ok(artist_rules_body(&st)))
}

/// 用户可编辑的艺术家规则文件（`<data>/artist-alias.json`）。
const ARTIST_ALIAS_FILE: &str = "artist-alias.json";

/// 规则文件不存在时给前端看的示例（与旧版 `artistAliasExample` 一致）。
const ARTIST_ALIAS_EXAMPLE: &str = r#"{
  "aliases": {
    "周杰伦": ["周杰倫", "Jay Chou"],
    "蒋雪儿": ["蒋雪儿Snow.J", "Snow.J"]
  },
  "drop": ["群星", "Various Artists", "佚名"],
  "strip": ["官方", "退网", "翻唱"]
}"#;

/// 规则文件内容 + 编译后的三张表，一次性下发给前端。
///
/// 原始文本一并返回：前端保存时要在原文上只改三个字段，整份重建会把手写的
/// 其它键悄悄吃掉（保存接口只收整份 JSON 文本）。
fn artist_rules_body(st: &St) -> Value {
    use tingyu_core::media::norm::{self, ArtistRules};

    let path = st.data_dir().join(ARTIST_ALIAS_FILE);
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    let builtin = ArtistRules::builtin();
    let rules = if content.trim().is_empty() {
        builtin.clone()
    } else {
        // 文件写坏了不能让面板打不开：退回内置规则，content 原样带出去让人修。
        builtin.with_user_json(&content).unwrap_or_else(|_| builtin.clone())
    };
    let user: Value = serde_json::from_str(&content).unwrap_or(Value::Null);
    let list_of = |key: &str, fallback: &[&str]| -> Vec<Value> {
        match user.get(key).and_then(|v| v.as_array()) {
            Some(a) => a.clone(),
            None => fallback.iter().map(|s| json!(s)).collect(),
        }
    };
    json!({
        "path": path.to_string_lossy(),
        "content": content,
        "aliases": rules.aliases(),
        "drop": list_of("drop", norm::DROP_NAMES),
        "strip": list_of("strip", norm::STRIP_WORDS),
        "unknown": norm::ARTIST_UNKNOWN,
        "example": ARTIST_ALIAS_EXAMPLE,
    })
}

/// 保存规则文件并立即生效（不必重启）。
///
/// `changed` 在旧版是 `RenormalizeArtists()` 的返回值；Rust 侧没有那个入口，
/// 用「重扫后艺术家数量是否变化」作为近似，前端只拿它做提示文案。
pub async fn artist_rules_save(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct In {
        content: String,
    }
    let inp: In = json_body(&body, 1 << 20, "参数错误")?;
    if let Err(e) = tingyu_core::media::norm::ArtistRules::builtin().with_user_json(&inp.content) {
        return Err(ApiError::bad_request(format!("规则不是合法 JSON：{e}")));
    }
    let dir = st.data_dir().to_path_buf();
    let path = dir.join(ARTIST_ALIAS_FILE);
    let tmp = dir.join(format!("{ARTIST_ALIAS_FILE}.tmp"));
    std::fs::write(&tmp, inp.content.as_bytes())
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ApiError::internal(format!("写规则文件失败：{e}"))
        })?;
    let before = st.lib.artists("name", 1, 0).total;
    st.db.reindex();
    let artists = st.lib.artists("name", 1, 0).total;
    Ok(ok(json!({
        "changed": if artists == before { 0 } else { artists },
        "artists": artists,
        "path": path.to_string_lossy(),
    })))
}

pub async fn artist_renormalize(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    st.db.reindex_and_save();
    Ok(ok(json!({"ok": true})))
}

/// `/api/tracks` 的响应体直写器：**与 `ok(Page<Track>)` 逐字节等价**，但不在
/// `serde_json::Value` 中间树上绕一圈。
///
/// 来龙去脉：`envelope::ok()` 的链路是 `to_value(data)` → `json!{code,data,message}`
/// → `to_string(&Value)`。`serde_json` 默认的 `Map` 是 `BTreeMap<String, Value>`，
/// 于是每首歌都要在树里插 ~30 个键、每个字符串都被复制一次，最后再把整棵树再扫一遍
/// 转成文本 —— 500 首一页实测 27µs/首（t141：13.93ms vs Go 5.88ms，唯一还慢的读路径）。
///
/// 这里改成一次性 `to_writer`：只借字段、不建树、不复制字符串。为了 **byte-identical**，
/// 键序必须照抄 `BTreeMap` 的字典序（也就是线上 JSON 现在的键序），并且保留
/// `Track` 上 `skip_serializing_if` 的语义（`hidden=false`、空的 `online*` 不出现）。
/// 一致性由单测 `tracks_page_body_is_byte_identical_to_value_path` 用 sha256 钉住。
mod fast_page {
    use super::*;

    /// 一页 `Track`，按字典序写出（键序 = Value 路径的键序）。
    pub(super) struct PageView<'a>(pub(super) &'a Page<Track>);

    impl Serialize for PageView<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            // `Page` 只有两个字段：字典序 items < total。
            let mut st = s.serialize_struct("Page", 2)?;
            let views: Vec<TrackView<'_>> = self.0.items.iter().map(TrackView).collect();
            st.serialize_field("items", &views)?;
            st.serialize_field("total", &self.0.total)?;
            st.end()
        }
    }

    /// `Track` 的键数（`serialize_struct` 的长度提示；`hidden`/`online*`/`origin*` 可能不出现）。
    const TRACK_FIELDS: usize = 32;

    struct TrackView<'a>(&'a Track);

    impl Serialize for TrackView<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let t = self.0;
            let mut st = s.serialize_struct("Track", TRACK_FIELDS)?;
            st.serialize_field("addedAt", &t.added_at)?;
            st.serialize_field("album", &t.album)?;
            st.serialize_field("albumArtist", &t.album_artist)?;
            st.serialize_field("albumId", &t.album_id)?;
            st.serialize_field("artist", &t.artist)?;
            st.serialize_field("artistId", &t.artist_id)?;
            st.serialize_field("bitrate", &t.bitrate)?;
            st.serialize_field("bitsPerSample", &t.bits_per_sample)?;
            st.serialize_field("channels", &t.channels)?;
            st.serialize_field("coverKey", &t.cover_key)?;
            st.serialize_field("discNo", &t.disc_no)?;
            st.serialize_field("duration", &t.duration)?;
            st.serialize_field("format", &t.format)?;
            st.serialize_field("genre", &t.genre)?;
            st.serialize_field("hasCover", &t.has_cover)?;
            // 条件字段也必须落在自己的字典序位置上。
            if t.hidden {
                st.serialize_field("hidden", &true)?;
            }
            st.serialize_field("id", &t.id)?;
            st.serialize_field("lyricPath", &t.lyric_path)?;
            st.serialize_field("mtime", &t.mtime)?;
            if !t.online_cover.is_empty() {
                st.serialize_field("onlineCover", &t.online_cover)?;
            }
            if !t.online_id.is_empty() {
                st.serialize_field("onlineId", &t.online_id)?;
            }
            if !t.online_source.is_empty() {
                st.serialize_field("onlineSource", &t.online_source)?;
            }
            if !t.origin_id.is_empty() {
                st.serialize_field("originId", &t.origin_id)?;
            }
            if !t.origin_source.is_empty() {
                st.serialize_field("originSource", &t.origin_source)?;
            }
            st.serialize_field("path", &t.path)?;
            st.serialize_field("relPath", &t.rel_path)?;
            st.serialize_field("root", &t.root)?;
            st.serialize_field("sampleRate", &t.sample_rate)?;
            st.serialize_field("size", &t.size)?;
            st.serialize_field("title", &t.title)?;
            st.serialize_field("trackNo", &t.track_no)?;
            st.serialize_field("year", &t.year)?;
            st.end()
        }
    }

    /// 曲目表一行里最长的一条（用于估算容量，避免反复 realloc）。
    const TRACK_BYTES_GUESS: usize = 640;

    /// 生成 `{"code":0,"data":<Page>,"message":"ok"}` 的 UTF-8 字节。
    pub(super) fn body(page: &Page<Track>) -> Result<Vec<u8>, ApiError> {
        let mut buf = Vec::with_capacity(64 + page.items.len() * TRACK_BYTES_GUESS);
        buf.extend_from_slice(b"{\"code\":0,\"data\":");
        serde_json::to_writer(&mut buf, &PageView(page))
            .map_err(|_| ApiError::internal("序列化失败"))?;
        buf.extend_from_slice(b",\"message\":\"ok\"}");
        Ok(buf)
    }
}

pub async fn tracks(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let mut tq = track_query(&q);
    // 榜单曲目进不进网页端歌曲库：由设置 `chartsInLibrary` 决定（关掉后歌曲库列表
    // 不列在线虚拟曲目；榜单、歌单与播放不受影响）。
    tq.include_online = st.settings().charts_in_library;
    let page = st.lib.tracks(&tq);
    // 与 `envelope::json_response` 同款响应头，只是 body 直接是字节。
    let body = fast_page::body(&page)?;
    let mut resp = (StatusCode::OK, body).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub async fn track(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(t) = st.lib.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let lyric = st.play.lyric(&t).await;
    Ok(ok(json!({"track": t, "lyric": lyric})))
}

/// `/api/search` 的响应体。
///
/// **前三个字段的名字与顺序与改前逐字节一致**（改前直接序列化
/// `domain::SearchResult`，声明序是 tracks → albums → artists）；`playlists`
/// 追加在末尾，老前端只读前三个字段，多一个键不影响它反序列化。
/// `serde(default)` 是给「以后有人加 `Deserialize`」留的向后兼容位。
#[derive(Debug, Serialize)]
struct SearchResponse {
    tracks: Vec<ScoredTrack>,
    albums: Vec<Album>,
    artists: Vec<Artist>,
    #[serde(default)]
    playlists: Vec<PlaylistHit>,
}

pub async fn search(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let term = crate::util::q_trim(&q, "q").to_string();
    if term.is_empty() {
        // 空关键词走 `json!`（`Map` 是 BTreeMap，键按字典序输出）：改前这里就是
        // `{"albums","artists","tracks"}` 的字典序，保持它、只在中间插入
        // `playlists`，别顺手改成结构体序。
        return Ok(ok(
            json!({"tracks": [], "albums": [], "artists": [], "playlists": []}),
        ));
    }
    let r = st.lib.search(&term, 100);
    let playlists: Vec<PlaylistHit> = st
        .lib
        .search_playlists(&term, 100)
        .into_iter()
        // 可见性与歌单列表页同一口径（`Collections::playlists_for`）：
        // 管理员看全部，普通用户只看 owner 为空（公共歌单）或自己的。
        .filter(|h| ctx.admin || h.owner.is_empty() || h.owner == ctx.user)
        .collect();
    Ok(ok(SearchResponse {
        tracks: r.tracks,
        albums: r.albums,
        artists: r.artists,
        playlists,
    }))
}

pub async fn folders(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let root_raw = crate::util::q_trim(&q, "root").to_string();
    let path = crate::util::q_trim(&q, "path").to_string();
    // Go 的 handleFolders：不传 root 时回落到第一个曲库根，空库直接列空；
    // 只有「显式传了 root 且越界」才 403。原来的实现拿拼好的 sub 去校验，
    // 空库（没有 root）下必然 403，与 Go 不一致。
    let root = if root_raw.is_empty() {
        st.db.roots().into_iter().next().unwrap_or_default()
    } else {
        if !st.ops.within_roots(&root_raw) {
            return Err(ApiError::forbidden("目录不在曲库范围内"));
        }
        root_raw
    };
    // t167：`path` 是「相对 root 的子路径」，空 = root 这一层本身。
    // 旧实现把空 path 填成 `root.clone()`（`/music`），再经 `normalize_sub`
    // 变成 `music`，于是按前缀 `music/` 去比 `rel_path`（`在线/…`）一条也
    // 匹配不上——线上 /api/folders 恒回 `dirs:[], tracks:[], total:0`
    // （2026-12-16 巡检「#/folders 这个目录下没有曲目」）。与 Go 的
    // handleFolders 对齐：sub 只来自 path 参数。
    let sub = if path.is_empty() {
        String::new()
    } else if root.is_empty() {
        path
    } else {
        crate::util::join_under(&root, &path)
            .to_string_lossy()
            .to_string()
    };
    if crate::util::normalize_sub(&sub).is_none() {
        return Err(ApiError::bad_request("路径非法"));
    }
    Ok(ok(st.lib.folder_view(&root, &sub)))
}

pub async fn fs_dirs(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let raw = crate::util::q_trim(&q, "path").to_string();
    match st.ops.fs_dirs(&raw) {
        Ok(v) => Ok(ok(v)),
        Err(e) => {
            let _ = ctx;
            Err(ApiError::bad_request(e))
        }
    }
}

pub async fn roots(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let items = st.ops.roots();
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn add_root(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        path: String,
    }
    let b: B = json_body(&body, 1 << 20, "参数错误")?;
    match st.ops.add_root(&b.path) {
        Ok(v) => Ok(ok(v)),
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn remove_root(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let path = crate::util::q_trim(&q, "path").to_string();
    if path.is_empty() {
        return Err(ApiError::bad_request("缺少 path 参数"));
    }
    let removed = st.ops.remove_root(&path);
    Ok(ok(json!({"removed": removed, "path": path})))
}

pub async fn scan_state(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    Ok(ok(st.ops.scan_state()))
}

pub async fn start_scan(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let force = crate::util::q_flag(&q, "force");
    let started = st.ops.start_scan(force);
    Ok(ok(json!({
        "started": started,
        "force": force,
        "state": st.ops.scan_state(),
    })))
}

pub async fn stop_scan(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let stopping = st.ops.stop_scan();
    Ok(ok(json!({
        "stopping": stopping,
        "state": st.ops.scan_state(),
    })))
}

pub async fn get_settings(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    // Go 的 handleSettings 返回的是「运行时面板」而不是裸配置：前端 auth.js:54
    // 直接读 s.weakPassword 决定是否显示改密横幅，views-online.js:355 读 s.settings
    // 里的在线源字段。只回 db.settings() 前端会静默拿不到这些值。
    let stats = st.ops.stats(st.settings().charts_in_library);
    Ok(ok(json!({
        "version": crate::config::VERSION,
        "user": ctx.user,
        "roots": st.ops.roots(),
        "settings": st.settings(),
        "weakPassword": st.weak_admin_password(),
        "dataDir": st.cfg.data_dir.to_string_lossy(),
        "ffmpeg": st.play.ffmpeg_path(),
        "transcode": st.play.ffmpeg_available(),
        "online": st.online.status(),
        // 兼容层「实际生效值」：进程用 -no-compat / SY_FNOS_COMPAT=0 强制关闭时，
        // 设置里的 fnosCompat 即使是 true 也不会生效，前端据此提示。
        "fnosCompatEffective": st.fnos_compat(),
        "stats": {
            "tracks": stats["tracks"].clone(),
            "albums": stats["albums"].clone(),
            "artists": stats["artists"].clone(),
            "hidden": stats["hidden"].clone(),
        },
    })))
}

pub async fn put_settings(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let patch: HashMap<String, Value> = json_body(&body, 1 << 20, "参数错误")?;
    for key in patch.keys() {
        let group = crate::auth::setting_group(key);
        if !ctx.can(group) {
            return Err(ApiError::forbidden("没有修改该设置的权限"));
        }
    }
    let patch: serde_json::Map<String, Value> = patch.into_iter().collect();
    match st.ops.update_settings(&patch) {
        Ok(s) => {
            // 设置写入成功后立刻作用到活着的队列：并发数与限速都不需要重启。
            st.dl_queue
                .set_concurrency(s.download_concurrency.clamp(1, 8) as usize);
            st.dl_queue.set_rate_kbps(s.download_rate_kbps.max(0) as u32);
            // 飞牛兼容模式：保存即生效（无需重启）；启动参数强制关闭时保持关闭。
            st.apply_settings(&s);
            Ok(ok(s))
        }
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

/// 未配置文件日志时 `note` 的人话（本任务 t154 指定文案，前端可直接展示）。
pub const LOGS_NOTE_UNCONFIGURED: &str = "未启用文件日志（设 SY_LOG 后重启）";
/// 配了文件、但文件还没产生内容（首次写入后才出现）。
pub const LOGS_NOTE_NOT_BORN: &str = "日志文件还没产生内容（首次写入后出现）";

/// `/api/logs` 的统一响应体。
///
/// **为什么要兼容两套字段**：同一份 JSON 有两个读法，谁都不能弄坏。
/// - 前端日志页 `LogsResp`（`rust/crates/tingyu-web/src/api.rs:1428`）读 `lines`/`enabled`/`path`；
/// - t154 起的汇总读法读 `items`/`total`/`configured`/`note`（`items` 与 `lines` 同源同值）。
///
/// 代价是 `lines` 被复制一次（≤2000 行的字符串数组，单次约几十 KB）。刻意选复制而不是
/// 让前端改字段：t150 正在改前端，服务端字段只加不减是两端唯一安全的顺序。
fn logs_payload(
    lines: Vec<String>,
    enabled: bool,
    configured: bool,
    path: &str,
    note: &str,
) -> Value {
    let total = lines.len();
    json!({
        "lines": lines.clone(),
        "enabled": enabled,
        "path": path,
        "items": lines,
        "total": total,
        "configured": configured,
        "note": note,
    })
}

/// `GET /api/logs?lines=N`：tail 文件日志。
///
/// **未配置文件日志不是错误**：设置页把非 2xx 渲染成红色错误横幅（读的是 `Err(e)` 分支），
/// 而「没开文件日志」只是配置状态 —— 所以这里回 **200 + 空列表 + `configured:false`**，
/// 由界面按 `configured`/`note` 显示提示。配了文件但文件还没产生内容同理（`configured:true`）。
/// 真正的读盘失败（权限/IO）仍是 400，那不是配置状态。
pub async fn logs(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let tail = crate::util::q_int_opt(&q, "lines").unwrap_or(200);
    let tail = tail.clamp(1, 2000) as usize;
    // ① 没配（或配了空串）：200 空列表，configured:false。
    let Some(log_path) = st
        .cfg
        .log_file
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    else {
        return Ok(ok(logs_payload(
            Vec::new(),
            false,
            false,
            "",
            LOGS_NOTE_UNCONFIGURED,
        )));
    };
    // ② 配了：正常 tail。文件还没产生时 `Ops::logs` 自己回 enabled=false + 空行。
    match st.ops.logs(&log_path, tail) {
        Ok(v) => {
            let path = v
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let lines: Vec<String> = v
                .get("lines")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let note = if enabled { "" } else { LOGS_NOTE_NOT_BORN };
            Ok(ok(logs_payload(lines, enabled, true, &path, note)))
        }
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn system_info(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let stats = st.ops.stats(st.settings().charts_in_library);
    Ok(ok(json!({
        "version": crate::config::VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "dataDir": st.cfg.data_dir.to_string_lossy(),
        "webDist": st.cfg.web_dist.as_ref().map(|p| p.to_string_lossy().to_string()),
        "ffmpeg": st.play.ffmpeg_available(),
        "startedAt": st.started_at,
        "tracks": stats.get("tracks").cloned().unwrap_or(json!(0)),
        "albums": stats.get("albums").cloned().unwrap_or(json!(0)),
        "artists": stats.get("artists").cloned().unwrap_or(json!(0)),
    })))
}

pub async fn restart(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    st.request_restart();
    let st2 = st.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        if st2.restart_requested() {
            // 这是**有意的**退出（前端点「重启」），但同样必须留痕：
            // 否则运维只能看到进程消失，分不清是崩溃还是重启。
            tracing::warn!(
                "[exit] 按 /api/restart 请求退出（设计如此：exit(0)，由外部守护/新进程接管）pid={}",
                std::process::id()
            );
            // 重启/退出都会 `process::exit`（不跑 Drop）：数据目录锁必须显式放掉，
            // 否则下一个进程要被自己的上一代挡住。
            crate::instlock::release_current();
            std::process::exit(0);
        }
    });
    Ok(ok(json!({"ok": true, "restarting": true})))
}

// ── 删除（单条 / 批量，供专辑、艺术家复用） ──────────────────────────────

pub async fn delete_track(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    Ok(ok(delete_tracks(&st, &[id], &q).await))
}

#[derive(Deserialize)]
struct BatchBody {
    #[serde(default, alias = "ids", alias = "trackGUIDs")]
    track_ids: Vec<String>,
}

pub async fn batch_delete(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: BatchBody = json_body(&body, 1 << 20, "参数错误")?;
    if b.track_ids.is_empty() {
        return Err(ApiError::bad_request("没有要删除的曲目"));
    }
    if b.track_ids.len() > 500 {
        return Err(ApiError::bad_request("一次最多删除 500 首"));
    }
    Ok(ok(delete_tracks(&st, &b.track_ids, &q).await))
}

/// 删除语义：`mode=lib` 只出库；`file` 只删文件；其它（默认）先移入回收站。
/// 返回 `{ok, removed, files[, failed, error]}`。
async fn delete_tracks(
    st: &crate::state::AppState,
    ids: &[String],
    q: &HashMap<String, String>,
) -> Value {
    let mode = st.ops.delete_mode(&crate::util::q_trim(q, "mode"));
    let mut removed = 0usize;
    let mut files = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    // 成功删掉/移走文件的曲目，其下载记录一并清理（lib 模式文件仍在，保留记录）。
    let mut gone_paths: Vec<String> = Vec::new();
    // 先解析出曲目快照：删除改为循环结束后一次性摘除 + 重建索引，
    // 避免 500 首批量删除时每首都重建整套索引（O(k²·n)）。
    let tracks: Vec<(String, tingyu_core::Track)> = ids
        .iter()
        .filter_map(|id| st.db.track(id).map(|t| (id.clone(), t)))
        .collect();
    let mut to_remove: Vec<String> = Vec::with_capacity(tracks.len());

    for (id, track) in &tracks {
        let path = st.play.local_path(track);
        let mut file_gone = false;
        if mode != "lib" {
            if let Some(p) = &path {
                let res: Result<(), String> = if mode == "file" {
                    std::fs::remove_file(p).map(|_| ()).map_err(|e| e.to_string())
                } else {
                    st.trash
                        .move_in(p)
                        .map(|_| ())
                        .ok_or_else(|| "移入回收站失败".to_string())
                };
                match res {
                    Ok(()) => {
                        files += 1;
                        file_gone = true;
                        gone_paths.push(p.to_string_lossy().to_string());
                        // 永久删除：连同名歌词 / 封面侧车与标签备份一起清掉
                        // （回收站模式由 `Trash::move_in` 把侧车一起搬走）。
                        if mode == "file" {
                            if let Some(ps) = p.to_str() {
                                crate::domain::download_sidecars::remove_track_sidecars(ps);
                            }
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        if first_err.is_none() {
                            first_err = Some(e.to_string());
                        }
                    }
                }
            }
        }
        if mode == "file" && !file_gone && path.is_some() {
            // 删文件失败时不出库，避免出现"记录还在、文件没了"的半状态。
            continue;
        }
        to_remove.push(id.clone());
        st.coll.purge_track_refs(id);
        // 播放统计跟着曲目走（t127）。这里用**不落盘**的 `forget_play_stat`：
        // 删专辑会一次删几十首，逐首 `save_locked` 等于把整个 `library.json`
        // 重写几十遍；循环末尾的 `reindex_and_save()` 一次落盘就够。
        // 读接口仍会跳过查不到曲目的 id（双保险，见 `stats_api` 文件头）。
        st.db.forget_play_stat(id);
        removed += 1;
    }
    let download_records = st.downloads.remove_by_paths(&gone_paths);
    if !to_remove.is_empty() {
        st.db.remove_tracks_deferred(&to_remove);
    }
    st.db.reindex_and_save();

    let mut v = json!({
        "ok": failed == 0,
        "removed": removed,
        "files": files,
        "downloadRecords": download_records,
    });
    if failed > 0 {
        if let Some(m) = v.as_object_mut() {
            m.insert("failed".into(), json!(failed));
            m.insert("error".into(), json!(first_err.unwrap_or_default()));
        }
    }
    v
}

// ── /api/tracks 直写器的闸门 ────────────────────────────────────────────────
//
// `fast_page` 换掉的是 `/api/tracks` 的序列化路径，**输出必须逐字节不变**：
// 键序、条件字段（`hidden=false` / 空 `online*` 不出现）、转义规则全都要与
// `envelope::ok()`（`to_value` + `json!` + `to_string`）一致。
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// 故意塞满「容易出错」的内容：中文、引号、反斜杠、换行、制表、控制字符、
    /// emoji、空串、负数、i64 大值，以及两条条件字段（`hidden` / `online*`）。
    fn samples() -> Vec<Track> {
        let mut v = Vec::new();
        for i in 0..20 {
            let mut t = Track {
                id: format!("t{i:03}"),
                path: format!("C:\\音乐\\专辑{i}\\曲目 \"quote\" \\back\\slash.flac"),
                root: "C:\\音乐".into(),
                rel_path: format!("专辑{i}/曲目{i}.flac"),
                title: format!("夜航船 {i} — 测试\u{1}控制符\t制表"),
                artist: "未知艺术家".into(),
                album_artist: "群星".into(),
                album: format!("精选集 {i}"),
                genre: "民谣/流行".into(),
                year: 1990 + i as i32,
                track_no: i as i32 + 1,
                disc_no: 1,
                duration: 200 + i as i32,
                bitrate: 999_000,
                sample_rate: 44_100,
                channels: 2,
                bits_per_sample: 16,
                format: "flac".into(),
                size: 9_000_000_000 + i as i64,
                mtime: 1_700_000_000 + i as i64,
                cover_key: format!("c{i}"),
                has_cover: i % 2 == 0,
                lyric_path: String::new(),
                added_at: 1_700_000_100 + i as i64,
                hidden: i % 3 == 0,
                online_source: if i % 4 == 0 { "netease".into() } else { String::new() },
                online_id: if i % 4 == 0 { format!("{i}") } else { String::new() },
                origin_source: if i % 6 == 0 { "qq".into() } else { String::new() },
                origin_id: if i % 6 == 0 { format!("o{i}") } else { String::new() },
                online_cover: if i % 5 == 0 { "https://x/y?a=1&b=2".into() } else { String::new() },
                album_id: format!("al{i}"),
                artist_id: format!("ar{i}"),
            };
            // 空字段与 emoji
            if i == 7 {
                t.title = "🎵 只有 emoji 的标题".into();
                t.genre = String::new();
            }
            v.push(t);
        }
        v
    }

    /// 现行 `ok()` 链路产出的 JSON 文本（`to_value` + `json!` + `to_string`）。
    fn legacy_body(page: &Page<Track>) -> String {
        let value = serde_json::to_value(page).unwrap();
        let env = json!({"code": 0, "message": "ok", "data": value});
        serde_json::to_string(&env).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        // 不引入新依赖：用简单的 FNV-1a 64 位指纹做「同一份字节」的自证，
        // 真正的 sha256 对照在真机验收脚本里用 Get-FileHash/curl 做。
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        format!("{h:016x}")
    }

    #[test]
    fn tracks_page_body_is_byte_identical_to_value_path() {
        for n in [0usize, 1, 7, 20] {
            let page = Page::new(5000, samples().into_iter().take(n).collect());
            let want = legacy_body(&page);
            let got = fast_page::body(&page).unwrap();
            assert_eq!(
                String::from_utf8(got.clone()).unwrap(),
                want,
                "n={n}：直写器与 ok() 链路不一致（键序/转义/条件字段）"
            );
            assert_eq!(got, want.into_bytes(), "n={n}：字节不等");
            eprintln!("EQ|n={n}|len={}|fnv={}", got.len(), hex(&got));
        }
    }

    /// 全字段与「只有 id」的稀疏曲目都要覆盖：前者 32 个键，后者 26 个
    /// （`hidden` / `online*` / `origin*` 被跳过）。字段数一旦变动，这条会先红，提醒同步 `fast_page`。
    #[test]
    fn track_json_key_count_and_order_still_hold() {
        // `samples()[0]`：hidden=true、online_source/id/cover 与 origin_source/id 都非空 → 32 个键全在。
        let full = serde_json::to_value(&samples()[0]).unwrap();
        let full_keys: Vec<String> = full.as_object().unwrap().keys().cloned().collect();
        let mut sorted = full_keys.clone();
        sorted.sort();
        assert_eq!(full_keys, sorted, "Value 的键不再是字典序，直写器的键序假设失效");
        assert_eq!(full_keys.len(), 32, "全字段曲目应有 32 个键，实际 {full_keys:?}");

        let sparse = Track {
            id: "only-id".into(),
            ..Track::default()
        };
        let sk = serde_json::to_value(&sparse).unwrap();
        let sparse_keys: Vec<String> = sk.as_object().unwrap().keys().cloned().collect();
        assert_eq!(sparse_keys.len(), 26, "稀疏曲目应有 26 个键，实际 {sparse_keys:?}");
        let page = Page::new(1, vec![sparse]);
        assert_eq!(
            String::from_utf8(fast_page::body(&page).unwrap()).unwrap(),
            legacy_body(&page),
            "稀疏曲目（条件字段被跳过）的字节不一致"
        );
    }

    fn pcts(mut v: Vec<f64>) -> (f64, f64) {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let at = |p: f64| v[((v.len() as f64 - 1.0) * p).round() as usize];
        (at(0.50), at(0.95))
    }

    /// 产线路径分段量（release、5000 首、limit=500、n=30）：
    /// `cargo test --release -p tingyu-server --offline bench_page_serialization -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_page_serialization() {
        const N: usize = 30;
        let all = {
            let base = samples();
            (0..5000)
                .map(|i| {
                    let mut t = base[i % base.len()].clone();
                    t.id = format!("t{i}");
                    t.title = format!("夜航船 {i} — 第 {i} 曲");
                    t
                })
                .collect::<Vec<Track>>()
        };
        let want: Vec<Track> = all[..500].to_vec();

        let mut p_clone = Vec::new(); // 分页 clone（500 首）
        let mut p_value = Vec::new(); // to_value(Page<Track>)
        let mut p_env = Vec::new(); // json!({code,data,message})
        let mut p_tostr = Vec::new(); // to_string(&Value)
        let mut p_direct = Vec::new(); // to_vec(&Page)（声明序，不建树）
        let mut p_writer = Vec::new(); // 直写器（本实现）
        let mut p_total = Vec::new(); // clone→value→env→string 全链

        for _ in 0..(N + 5) {
            let t0 = Instant::now();
            let items = want.clone();
            let page = Page::new(all.len(), items);
            p_clone.push(t0.elapsed().as_secs_f64() * 1e3);

            let t1 = Instant::now();
            let value = serde_json::to_value(&page).unwrap();
            p_value.push(t1.elapsed().as_secs_f64() * 1e3);

            let t2 = Instant::now();
            let env = json!({"code": 0, "message": "ok", "data": value});
            p_env.push(t2.elapsed().as_secs_f64() * 1e3);

            let t3 = Instant::now();
            let text = serde_json::to_string(&env).unwrap();
            p_tostr.push(t3.elapsed().as_secs_f64() * 1e3);

            let t4 = Instant::now();
            let direct = serde_json::to_vec(&page).unwrap();
            p_direct.push(t4.elapsed().as_secs_f64() * 1e3);

            let t5 = Instant::now();
            let fast = fast_page::body(&page).unwrap();
            p_writer.push(t5.elapsed().as_secs_f64() * 1e3);

            let t6 = Instant::now();
            let full = serde_json::to_string(&json!({
                "code": 0, "message": "ok",
                "data": serde_json::to_value(&Page::new(all.len(), want.clone())).unwrap()
            }))
            .unwrap();
            p_total.push(t6.elapsed().as_secs_f64() * 1e3);
            assert_eq!(fast, text.into_bytes());
            assert!(direct.len() > 0 && full.len() > 0);
        }

        for (name, v) in [
            ("page_clone_500", p_clone),
            ("to_value(page)", p_value),
            ("json!envelope", p_env),
            ("to_string(&Value)", p_tostr),
            ("to_vec(&page) (声明序)", p_direct),
            ("fast_page::body", p_writer),
            ("全链 clone+value+env+string", p_total),
        ] {
            let v = v[v.len() - N..].to_vec();
            let (p50, p95) = pcts(v);
            eprintln!("BENCH|{name}|p50={p50:.3}ms|p95={p95:.3}ms");
        }
    }

    /// `/api/search` 四个字段：前三个的形状与顺序与改前逐字节一致，
    /// `playlists` 追加在末尾；歌单项 camelCase、空 cover 不占位。
    #[test]
    fn search_response_has_four_fields_in_order() {
        let body = SearchResponse {
            tracks: Vec::new(),
            albums: Vec::new(),
            artists: Vec::new(),
            playlists: vec![PlaylistHit {
                id: "p1".to_string(),
                name: "同花顺进行曲".to_string(),
                owner: "admin".to_string(),
                track_count: 2,
                cover: String::new(),
                matched: "name".to_string(),
            }],
        };
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"tracks":[],"albums":[],"artists":[],"playlists":[{"id":"p1","name":"同花顺进行曲","owner":"admin","trackCount":2,"matched":"name"}]}"#,
            "前三个字段顺序不许动，playlists 追加在末尾"
        );
    }

    /// 空关键词分支：保持改前的字典序（`json!` 的 Map 是 BTreeMap），
    /// 只在中间插入 `playlists: []`。
    #[test]
    fn empty_search_keeps_key_order_and_returns_empty_playlists() {
        assert_eq!(
            json!({"tracks": [], "albums": [], "artists": [], "playlists": []}).to_string(),
            r#"{"albums":[],"artists":[],"playlists":[],"tracks":[]}"#
        );
    }

    // ── t154：`/api/logs` 未启用文件日志 = 200 空列表，不是错误横幅 ──────────

    /// 起一个最小实例 + 登录，返回 `(router, token, data_dir)`。
    ///
    /// `log_file` 由调用方给：测的就是「配置了 / 没配置」两支。
    async fn logs_harness(
        tag: &str,
        log_file: Option<std::path::PathBuf>,
    ) -> (axum::Router, String, std::path::PathBuf) {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "tingyu-logs-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        cfg.log_file = log_file;
        let st = Arc::new(
            crate::state::AppState::boot(cfg)
                .await
                .expect("boot 应成功"),
        );
        let app = crate::build_router(st.clone());
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/login")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"username":"admin","pw":"admin12345"}"#))
            .expect("造登录请求");
        let resp = app.clone().oneshot(req).await.expect("登录应有响应");
        let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
        let v: Value = serde_json::from_slice(&bytes).expect("登录回 JSON");
        let token = v["data"]["token"]
            .as_str()
            .expect("登录应回 token")
            .to_string();
        (app, token, dir)
    }

    /// 打一次 `GET /api/logs?lines=400`（就是设置页日志面板的那次请求）。
    async fn fetch_logs(app: axum::Router, token: &str) -> (u16, Value) {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let req = Request::builder()
            .uri("/api/logs?lines=400")
            .header("cookie", format!("ty_token={token}"))
            .body(Body::empty())
            .expect("造请求");
        let resp = app.oneshot(req).await.expect("取响应");
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
        (status, serde_json::from_slice(&bytes).expect("日志接口回 JSON"))
    }

    #[tokio::test]
    async fn logs_without_log_file_is_200_empty_not_error() {
        let (app, token, dir) = logs_harness("unset", None).await;
        let (status, v) = fetch_logs(app, &token).await;
        let d = &v["data"];
        assert_eq!(status, 200, "未配置日志文件不是错误，必须是 200：{v}");
        assert_eq!(d["configured"], json!(false), "configured 必须是 false：{v}");
        assert_eq!(d["items"], json!([]), "items 必须是空数组：{v}");
        assert_eq!(d["total"], json!(0), "total 必须是 0：{v}");
        // 旧字段一个不少（前端日志页读的是这三个）。
        assert_eq!(d["lines"], json!([]), "lines 必须仍为空数组：{v}");
        assert_eq!(d["enabled"], json!(false), "enabled 必须是 false：{v}");
        assert_eq!(d["path"], json!(""), "path 必须为空串：{v}");
        assert_eq!(
            d["note"],
            json!(LOGS_NOTE_UNCONFIGURED),
            "note 必须是人话提示：{v}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn logs_with_configured_but_missing_file_is_200_configured_true() {
        // 专门放在不存在的子目录：`boot` 若顺手建了文件，就在 boot 之后删掉，
        // 确保测的正是「配了路径、但文件还没产生」这一支。
        let probe = std::env::temp_dir().join(format!(
            "tingyu-logs-probe-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let path = probe.join("nested").join("tingyu.log");
        let (app, token, dir) = logs_harness("configured", Some(path.clone())).await;
        let _ = std::fs::remove_file(&path);
        assert!(!path.is_file(), "前提：这一刻日志文件不存在");

        let (status, v) = fetch_logs(app, &token).await;
        let d = &v["data"];
        assert_eq!(status, 200, "文件没产生也不是错误：{v}");
        assert_eq!(d["configured"], json!(true), "configured 必须是 true：{v}");
        assert_eq!(d["items"], json!([]), "items 必须是空数组：{v}");
        assert_eq!(d["total"], json!(0), "total 必须是 0：{v}");
        assert_eq!(d["enabled"], json!(false), "enabled 跟着文件状态走：{v}");
        assert_eq!(
            d["note"],
            json!(LOGS_NOTE_NOT_BORN),
            "note 必须说明文件还没产生：{v}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&probe);
    }

    // ── 关闭榜单曲目入库后，/api/stats 与 /api/settings 的统计同步剔除在线曲目 ──

    async fn stats_harness(
        tag: &str,
    ) -> (axum::Router, String, std::path::PathBuf, crate::api::St) {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "tingyu-stats-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let st = std::sync::Arc::new(
            crate::state::AppState::boot(cfg)
                .await
                .expect("boot 应成功"),
        );
        let app = crate::build_router(st.clone());
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/login")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"username":"admin","pw":"admin12345"}"#))
            .expect("造登录请求");
        let resp = app.clone().oneshot(req).await.expect("登录应有响应");
        let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
        let v: Value = serde_json::from_slice(&bytes).expect("登录回 JSON");
        let token = v["data"]["token"]
            .as_str()
            .expect("登录应回 token")
            .to_string();
        (app, token, dir, st)
    }

    async fn fetch_stats(app: axum::Router, token: &str, uri: &str) -> (u16, Value) {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let req = Request::builder()
            .uri(uri)
            .header("cookie", format!("ty_token={token}"))
            .body(Body::empty())
            .expect("造请求");
        let resp = app.oneshot(req).await.expect("取响应");
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
        (status, serde_json::from_slice(&bytes).expect("接口回 JSON"))
    }

    #[tokio::test]
    async fn stats_endpoint_respects_charts_in_library() {
        let (app, token, dir, st) = stats_harness("charts").await;
        let local = Track {
            id: "t-local".into(),
            path: "/music/a.flac".into(),
            root: "/music".into(),
            rel_path: "a.flac".into(),
            title: "本地歌".into(),
            artist: "本地歌手".into(),
            album: "本地专辑".into(),
            duration: 180,
            format: "flac".into(),
            ..Track::default()
        };
        let online = Track {
            id: "on-1".into(),
            title: "榜单歌".into(),
            artist: "榜单歌手".into(),
            album: "榜单专辑".into(),
            duration: 200,
            format: "mp3".into(),
            online_source: "netease".into(),
            online_id: "123".into(),
            ..Track::default()
        };
        st.db.upsert_track(local);
        st.db.upsert_track(online);
        st.db.reindex();

        let (status, v) = fetch_stats(app.clone(), &token, "/api/stats").await;
        assert_eq!(status, 200);
        assert_eq!(v["data"]["tracks"], json!(2), "默认开启时含在线虚拟曲目");
        assert_eq!(v["data"]["albums"], json!(1));
        assert_eq!(v["data"]["artists"], json!(1));

        let mut body = serde_json::Map::new();
        body.insert("chartsInLibrary".to_string(), json!(false));
        st.ops.update_settings(&body).expect("关闭 chartsInLibrary");

        let (status, v) = fetch_stats(app.clone(), &token, "/api/stats").await;
        assert_eq!(status, 200);
        assert_eq!(
            v["data"]["tracks"],
            json!(1),
            "/api/stats 关闭后不含在线虚拟曲目"
        );
        assert_eq!(v["data"]["albums"], json!(1));
        assert_eq!(v["data"]["artists"], json!(1));
        assert_eq!(v["data"]["duration"], json!(180));

        let (status, v) = fetch_stats(app, &token, "/api/settings").await;
        assert_eq!(status, 200);
        assert_eq!(
            v["data"]["stats"]["tracks"],
            json!(1),
            "/api/settings 统计同步"
        );
        assert_eq!(v["data"]["stats"]["albums"], json!(1));
        assert_eq!(v["data"]["stats"]["artists"], json!(1));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
