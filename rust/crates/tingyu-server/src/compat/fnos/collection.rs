//! 歌单 / 收藏 / 播放历史。
//!
//! 歌单的归属、可见性、去重全在 `domain::collections` 里；这里只把飞牛的「一个
//! 个 guid」翻译成 domain 的批量接口。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};
use tingyu_core::Playlist;

use super::view::View;
use super::{envelope, require};
use crate::domain::collections::VirtualTrack;
use crate::state::AppState;

const DEF_SIZE: usize = 50;

fn body_json(body: &Bytes) -> Option<Value> {
    serde_json::from_slice(body).ok()
}

pub(super) fn playlist_json(st: &AppState, p: &Playlist) -> Value {
    // 封面判定与 Web / 列表同口径：显式 cover、首曲 cover_key、首曲在线封面都算有封面。
    let has_cover = !st.coll.cover_url(p).trim().is_empty();
    json!({
        "guid": p.id,
        "name": p.name,
        "coverId": playlist_cover_id(&p.id, has_cover),
        "trackCount": p.track_ids.len(),
        "createdAt": p.created_at,
        "updatedAt": p.updated_at,
    })
}

/// 歌单封面 id 带版本后缀：飞牛 App 会按 URL 长期缓存封面，早期返回过错误响应的
/// `playlist_<guid>` 已被客户端记成坏图；换一个 URL（`..._v2`）强制客户端重新拉取，
/// 服务端在 `static/cover` 解析时会剥掉这个后缀。
pub(super) fn playlist_cover_id(id: &str, has_cover: bool) -> Value {
    if has_cover {
        Value::String(format!("playlist_{id}_v2"))
    } else {
        Value::Null
    }
}

/// 歌单里是否含在线虚拟曲目（`path` 为空、`online_id` 非空的曲目）——即「在线歌单」。
fn is_online_playlist(st: &AppState, p: &Playlist) -> bool {
    p.track_ids.iter().any(|id| {
        st.db
            .track(id)
            .map(|t| t.path.trim().is_empty() && !t.online_id.trim().is_empty())
            .unwrap_or(false)
    })
}

/// 设置 `fnosShowOnlinePlaylists=false` 时，飞牛兼容层隐藏在线歌单。
fn hide_online_playlists(st: &AppState) -> bool {
    !st.settings().fnos_show_online_playlists
}

/// 客户端回传的 `coverId` → 存储用的封面 key（剥前缀与 `_v2` 版本后缀）。
fn playlist_cover_key(raw: &str) -> &str {
    let s = super::view::strip_cover_prefix(raw);
    s.strip_suffix("_v2").unwrap_or(s)
}

fn guids_of(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

// ── 歌单 ──────────────────────────────────────────────────────────────────

/// `GET /playlist/list?page&size`（`size=-1` 全量）。
pub async fn playlist_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let mut items = st.coll.playlists_for(&who.user, who.admin);
    if hide_online_playlists(&st) {
        items.retain(|s| {
            st.db
                .playlist(&s.id)
                .map(|p| !is_online_playlist(&st, &p))
                .unwrap_or(true)
        });
    }
    let mut list: Vec<Value> = items
        .iter()
        .map(|s| {
            // `PlaylistSummary.cover` 已经是 `cover_url` 口径（显式封面/首曲封面/
            // 首曲在线封面），与 detail 的 coverId 判定一致；时间戳同 detail 用秒。
            json!({
                "guid": s.id,
                "name": s.name,
                "coverId": playlist_cover_id(&s.id, !s.cover.trim().is_empty()),
                "trackCount": s.track_count,
                "createdAt": s.created_at,
                "updatedAt": s.updated_at,
            })
        })
        .collect();
    // 在线榜单伪装成只读歌单（飞牛协议里没有榜单接口）：开关打开时追加在用户歌单后面。
    // 与用户歌单一起分页（客户端 playlist/list 默认 size=50）。
    if st.settings().fnos_show_online_charts {
        for c in super::charts::catalog(&st) {
            list.push(super::charts::playlist_json(&c));
        }
    }
    let total = list.len();
    let page: Vec<Value> = crate::domain::paginate(&list, limit, offset).to_vec();
    envelope::ok(json!({"list": page, "total": total}))
}

#[cfg(test)]
mod cover_id_tests {
    use super::*;

    #[test]
    fn playlist_cover_id_versions_and_round_trips() {
        assert_eq!(
            playlist_cover_id("plabc", true),
            Value::String("playlist_plabc_v2".to_string())
        );
        assert_eq!(playlist_cover_id("plabc", false), Value::Null);
        // 客户端回传 coverId 时要剥回存储 key
        assert_eq!(playlist_cover_key("playlist_plabc_v2"), "plabc");
        assert_eq!(playlist_cover_key("playlist_plabc"), "plabc");
        assert_eq!(playlist_cover_key("rawkey"), "rawkey");
    }
}

/// `POST /playlist/create`：`{name, coverId?}`。
pub async fn playlist_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
    let p = match st.coll.create(name, &who.user, &[]) {
        Ok(p) => p,
        Err(e) => return envelope::bad_param(e),
    };
    if let Some(cid) = v.get("coverId").and_then(|x| x.as_str()) {
        let key = playlist_cover_key(cid);
        if !key.is_empty() {
            st.coll.set_cover(&p.id, key);
        }
    }
    let p = st.db.playlist(&p.id).unwrap_or(p);
    envelope::ok(playlist_json(&st, &p))
}

/// `POST /playlist/delete`：`{guid}`。
pub async fn playlist_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(p) = st.db.playlist(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权删除该歌单");
    }
    st.coll.delete(guid);
    envelope::ok_empty()
}

/// `POST /playlist/edit`：`{guid, name?, coverId?}`。
pub async fn playlist_edit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(p) = st.db.playlist(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    let name = v.get("name").and_then(|x| x.as_str());
    st.coll.update(guid, name, None);
    if let Some(cid) = v.get("coverId").and_then(|x| x.as_str()) {
        let key = playlist_cover_key(cid);
        if !key.is_empty() {
            st.coll.set_cover(guid, key);
        }
    }
    match st.db.playlist(guid) {
        Some(p) => envelope::ok(playlist_json(&st, &p)),
        None => envelope::ok_empty(),
    }
}

/// `POST /playlist/add-track`：`{guid, trackGUIDs}`，也接受在线曲目 `tracks:[{…}]`。
pub async fn playlist_add_track(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(p) = st.db.playlist(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    let mut ids = guids_of(&v, "trackGUIDs");
    // 在线源直塞：先登记虚拟曲目，再按生成的 id 入库。
    if let Some(arr) = v.get("tracks").and_then(|x| x.as_array()) {
        for item in arr {
            let Ok(vt) = serde_json::from_value::<VirtualTrack>(item.clone()) else {
                continue;
            };
            if let Some(id) = st.coll.register_virtual_track(&vt) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return envelope::bad_param("trackGUIDs required");
    }
    match st.coll.add_tracks(guid, &ids) {
        Some(added) => envelope::ok(json!({"added": added})),
        None => envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在"),
    }
}

/// `POST /playlist/remove-track`：`{guid, trackGUIDs}`（批量）。
pub async fn playlist_remove_track(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(p) = st.db.playlist(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    let ids = guids_of(&v, "trackGUIDs");
    if ids.is_empty() {
        return envelope::bad_param("trackGUIDs required");
    }
    let mut removed = 0usize;
    for id in &ids {
        if let Some(true) = st.coll.remove_track(guid, id) {
            removed += 1;
        }
    }
    envelope::ok(json!({"removed": removed}))
}

/// 歌单里「失效」的曲目 id：库里没有，或文件已经没了。
fn invalid_ids(st: &AppState, playlist_id: &str) -> Vec<String> {
    let Some(p) = st.db.playlist(playlist_id) else {
        return Vec::new();
    };
    p.track_ids
        .iter()
        .filter(|id| match st.db.track(id) {
            None => true,
            Some(t) => {
                !t.online_id.trim().is_empty()
                    || t.path.trim().is_empty()
                    || !std::path::Path::new(t.path.trim()).is_file()
            }
        })
        .cloned()
        .collect()
}

/// `GET /playlist/purge-track-count?guid=` —— **只查数**，不动数据。
pub async fn playlist_purge_count(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "playlistGUID", "playlistGuid", "id"]);
    let Some(p) = st.db.playlist(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    // Go `compat.go:2672` 的 canEditPlaylist：只查数量也不能让非 owner 看到
    // 「这个歌单有多少失效曲目」（隐私级泄漏，t62 实测 bob 曾拿到 total）。
    if !st.coll.can_view(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权访问该歌单");
    }
    let ids = invalid_ids(&st, guid.trim());
    envelope::ok(json!({"total": ids.len()}))
}

/// `POST /playlist/purge-track`：`{guid}` —— 真删。
pub async fn playlist_purge(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(p) = st.db.playlist(guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    let ids = invalid_ids(&st, guid);
    let mut removed = 0usize;
    for id in &ids {
        if let Some(true) = st.coll.remove_track(guid, id) {
            removed += 1;
        }
    }
    envelope::ok(json!({"removed": removed}))
}

// ── 收藏 ──────────────────────────────────────────────────────────────────

fn favorite_set(state: &Arc<AppState>, who: &super::auth::Who, v: &Value, on: bool) -> Response {
    let id = v
        .get("trackGUID")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("guid").and_then(|x| x.as_str()))
        .unwrap_or("")
        .trim();
    if id.is_empty() {
        return envelope::bad_param("trackGUID required");
    }
    if state.db.track(id).is_none() {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    }
    state.coll.set_favorite(&who.user, id, on);
    envelope::ok_empty()
}

/// `POST /favorite-track/create`：`{trackGUID}`。
pub async fn favorite_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    favorite_set(&st, &who, &v, true)
}

/// `POST /favorite-track/delete`：`{trackGUID}`。
pub async fn favorite_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    favorite_set(&st, &who, &v, false)
}

/// `GET /favorite-track/list?page&size`（`size=-1` 全量）。
pub async fn favorite_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let page = st.coll.favorites(&who.user);
    let total = page.total;
    let slice = crate::domain::paginate(&page.items, limit, offset);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = slice.iter().map(|t| v.track(t)).collect();
    envelope::ok(json!({"list": list, "total": total}))
}

// ── 播放历史 ──────────────────────────────────────────────────────────────

/// `GET /play-history/list?page&size` —— 按曲目去重（同一首只留最近一次）。
pub async fn history_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let entries = st.coll.history(&who.user, usize::MAX);
    let mut seen: Vec<String> = Vec::new();
    for e in entries {
        if !seen.iter().any(|x| x == &e.track_id) {
            seen.push(e.track_id);
        }
    }
    let tracks = st.lib.visible_tracks_by_ids(&seen);
    let total = tracks.len();
    let slice = crate::domain::paginate(&tracks, limit, offset);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = slice.iter().map(|t| v.track(t)).collect();
    envelope::ok(json!({"list": list, "total": total}))
}

/// `POST /play-history/delete`：`{trackGUIDs}`（批量）。
pub async fn history_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(v) = body_json(&body) else {
        return envelope::bad_param("invalid json body");
    };
    let ids = guids_of(&v, "trackGUIDs");
    if ids.is_empty() {
        return envelope::bad_param("trackGUIDs required");
    }
    let removed = st.coll.delete_history(&who.user, &ids);
    envelope::ok(json!({"removed": removed}))
}

// ── 歌单详情 / 批量详情 ───────────────────────────────────────────────────

/// `GET /playlist/detail?guid=`（也认 `playlistGUID`）。
///
/// 三个错误分支的 code 与文案照 Go `compat.go:1341`：不存在 404、无权 403，
/// 都还是 HTTP 200 + 信封。
pub async fn playlist_detail(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let id = crate::util::q_first(&q, &["guid", "playlistGUID", "playlistGuid", "id"]);
    let id = id.trim();
    if id.is_empty() {
        return envelope::bad_param("guid required");
    }
    // 在线榜单（fnchart-<source>-<id>）：伪装成只读歌单，曲目首次打开时登记为虚拟曲目。
    if let Some((source, cid)) = super::charts::parse_chart_guid(id) {
        if !st.settings().fnos_show_online_charts {
            return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
        }
        return match super::charts::load_chart_playlist(&st, &source, &cid).await {
            Ok((name, cover, ids)) => {
                // 在线榜单里的虚拟曲目若已下载到本地，详情直接给出本地曲目及其参数
                // （与普通歌单 `coll.detail` 的本地优先一致）。
                let tracks: Vec<tingyu_core::Track> = st
                    .lib
                    .tracks_by_ids(&ids)
                    .into_iter()
                    .map(|t| super::track::prefer_local(&st, t))
                    .collect();
                let v = View::new(&st, &who.user);
                let track_json: Vec<Value> = tracks.iter().map(|t| v.track(t)).collect();
                let entry = super::charts::find_entry(&st, &source, &cid);
                let now = crate::util::now_unix();
                let (created, updated) = entry
                    .as_ref()
                    .map(|e| (e.updated_at, e.updated_at))
                    .unwrap_or((now, now));
                let cover_id = if cover.trim().is_empty() {
                    Value::Null
                } else {
                    Value::String(format!("playlist_{id}_v2"))
                };
                envelope::ok(json!({
                    "guid": id,
                    "name": name,
                    "coverId": cover_id,
                    "trackCount": track_json.len(),
                    "createdAt": created,
                    "updatedAt": updated,
                    "tracks": track_json,
                }))
            }
            Err(e) => envelope::fail(envelope::CODE_INTERNAL, format!("取不到这个榜单：{e}")),
        };
    }
    match st.coll.detail(id, &who.user, who.admin) {
        Ok(d) if hide_online_playlists(&st) && is_online_playlist(&st, &d.playlist) => {
            envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在")
        }
        Ok(d) => {
            // 真实 fnOS 的 `playlist/detail` 返回的歌单对象带 `tracks`（docs/fnos.md:657）。
            // 飞牛音乐 1.1.3 的客户端直接从详情里的 `tracks` 渲染歌单曲目，
            // 只回元数据会让歌单页显示为空。
            let v = View::new(&st, &who.user);
            let tracks: Vec<Value> = d.tracks.iter().map(|t| v.track(t)).collect();
            let mut obj = playlist_json(&st, &d.playlist);
            if let Some(map) = obj.as_object_mut() {
                map.insert("tracks".to_string(), Value::Array(tracks));
            }
            envelope::ok(obj)
        }
        Err(crate::domain::collections::ViewError::NotFound) => {
            envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在")
        }
        Err(crate::domain::collections::ViewError::Forbidden) => {
            envelope::fail(envelope::CODE_FORBIDDEN, "无权访问该歌单")
        }
    }
}

/// `GET /playlist/batch-detail?guids=a,b,c` —— 找不到 / 无权的静默跳过。
///
/// data 里**只有 `list`**（Go `compat.go:1354` 没有 total，客户端按数组长度算）。
pub async fn playlist_batch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let raw = crate::util::q_first(&q, &["guids", "playlistGUIDs", "ids"]);
    let mut list: Vec<Value> = Vec::new();
    for id in raw.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        // 在线榜单（只读歌单）：只在目录缓存里能查到且开关打开时返回。
        if let Some((source, cid)) = super::charts::parse_chart_guid(id) {
            if st.settings().fnos_show_online_charts {
                if let Some(e) = super::charts::find_entry(&st, &source, &cid) {
                    list.push(super::charts::playlist_json(&e));
                }
            }
            continue;
        }
        let Some(p) = st.db.playlist(id) else {
            continue;
        };
        if !st.coll.can_view(&p, &who.user, who.admin) {
            continue;
        }
        if hide_online_playlists(&st) && is_online_playlist(&st, &p) {
            continue;
        }
        list.push(playlist_json(&st, &p));
    }
    envelope::ok(json!({"list": list}))
}
