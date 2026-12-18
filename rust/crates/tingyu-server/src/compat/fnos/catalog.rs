//! 专辑 / 歌手 / 风格 / 搜索。
//!
//! 专辑与歌手是 domain 层从曲目派生的索引（`db.albums()` / `db.artists()`），
//! 只有「新建歌手」这种飞牛侧才有的操作需要旁挂存储 —— 见本文件底部。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};
use tingyu_core::Artist;

use super::view::View;
use super::{envelope, require};
use crate::state::AppState;

const DEF_SIZE: usize = 50;

fn sort_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "default" => "default".to_string(),
        "name" | "title" => "name".to_string(),
        "recent" | "latest" | "createdat" => "recent".to_string(),
        "count" | "trackcount" => "count".to_string(),
        other => other.to_string(),
    }
}

// ── 专辑 ──────────────────────────────────────────────────────────────────

/// `GET /album/list?page&size&sort`。
pub async fn album_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let raw_sort = crate::util::q_get(&q, "sort");
    let sort = sort_name(raw_sort);
    let page = st.lib.albums(&sort, limit, offset);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = page.items.iter().map(|a| v.album(a)).collect();
    envelope::paged(list, page.total, raw_sort)
}

/// `GET /album/list-all` —— data 里**只有 list**（规格红线 7）。
pub async fn album_list_all(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let page = st.lib.albums("default", usize::MAX, 0);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = page.items.iter().map(|a| v.album(a)).collect();
    envelope::list_only(list)
}

// ── 歌手 ──────────────────────────────────────────────────────────────────

/// `GET /artist/list?page&size`。
pub async fn artist_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let mut items = all_artists(&st);
    let total = items.len();
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let slice = crate::domain::paginate(&items, limit, offset);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = slice.iter().map(|a| v.artist(a)).collect();
    envelope::ok(json!({"list": list, "total": total}))
}

/// `GET /artist/list-all` —— data 里只有 `list`。
pub async fn artist_list_all(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let mut items = all_artists(&st);
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = items.iter().map(|a| v.artist(a)).collect();
    envelope::list_only(list)
}

/// `POST /artist/create`：`{name, coverId?}` → Artist（含新 guid）。
pub async fn artist_create(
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
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
    if name.is_empty() {
        return envelope::bad_param("name required");
    }
    let cover_key = v
        .get("coverId")
        .and_then(|x| x.as_str())
        .map(super::view::strip_cover_prefix)
        .unwrap_or("")
        .to_string();
    let a = Artist {
        id: format!("ar{}", crate::util::random_hex(8)),
        name: name.to_string(),
        album_count: 0,
        track_count: 0,
        cover_key,
        ..Default::default()
    };
    remember_artist(&st, &a);
    let view = View::new(&st, &who.user);
    envelope::ok(view.artist(&a))
}

// ── 风格 ──────────────────────────────────────────────────────────────────

/// `GET /genre/list?page&size&sort`。
pub async fn genre_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let raw_sort = crate::util::q_get(&q, "sort");
    let mut items = st.lib.genres();
    if sort_name(raw_sort) == "count" {
        items.sort_by(|a, b| b.track_count.cmp(&a.track_count));
    }
    let total = items.len();
    let slice = crate::domain::paginate(&items, limit, offset);
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = slice.iter().map(|g| v.genre(g)).collect();
    envelope::paged(list, total, raw_sort)
}

// ── 搜索 ──────────────────────────────────────────────────────────────────

/// `GET /search/track?q&page&size` —— 结果带 `score`。
pub async fn search_track(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let needle = crate::util::q_first(&q, &["q", "keyword", "query", "key"]);
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    if needle.trim().is_empty() {
        return envelope::ok(json!({"list": [], "total": 0}));
    }
    // 100 是原生搜索的截断上限，两套接口保持一致。
    let res = st.lib.search(needle.trim(), 100);
    let total = res.tracks.len();
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = crate::domain::paginate(&res.tracks, limit, offset)
        .iter()
        .map(|s| v.scored_track(&s.track, s.score))
        .collect();
    envelope::ok(json!({"list": list, "total": total}))
}

/// `GET /search/album?q&page&size`。
pub async fn search_album(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let needle = crate::util::q_first(&q, &["q", "keyword", "query", "key"]);
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    if needle.trim().is_empty() {
        return envelope::ok(json!({"list": [], "total": 0}));
    }
    let res = st.lib.search(needle.trim(), 0);
    let total = res.albums.len();
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = crate::domain::paginate(&res.albums, limit, offset)
        .iter()
        .map(|a| v.album(a))
        .collect();
    envelope::ok(json!({"list": list, "total": total}))
}

/// `GET /search/artist?q&page&size`。
pub async fn search_artist(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let needle = crate::util::q_first(&q, &["q", "keyword", "query", "key"]);
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return envelope::ok(json!({"list": [], "total": 0}));
    }
    let items: Vec<Artist> = all_artists(&st)
        .into_iter()
        .filter(|a| a.name.to_lowercase().contains(&needle))
        .collect();
    let total = items.len();
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = crate::domain::paginate(&items, limit, offset)
        .iter()
        .map(|a| v.artist(a))
        .collect();
    envelope::ok(json!({"list": list, "total": total}))
}

// ── 旁挂歌手 ──────────────────────────────────────────────────────────────
//
// 歌手是「从曲目派生」的索引，`reindex()` 会把没有曲目的歌手抹掉。飞牛侧却能
// 在没歌的情况下建歌手，于是单独存一份 `<data>/fnos-artists.json`，列表时合并。

const EXTRA_FILE: &str = "fnos-artists.json";

fn extra_artists(st: &AppState) -> Vec<Artist> {
    let p = st.data_dir().join(EXTRA_FILE);
    let Ok(text) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Artist>>(&text).unwrap_or_default()
}

fn remember_artist(st: &AppState, a: &Artist) {
    let mut items = extra_artists(st);
    items.retain(|x| x.id != a.id);
    items.push(a.clone());
    let p = st.data_dir().join(EXTRA_FILE);
    if let Ok(text) = serde_json::to_string_pretty(&items) {
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// 派生歌手 + 旁挂歌手，按 id 去重。
fn all_artists(st: &AppState) -> Vec<Artist> {
    let mut items = st.db.artists();
    for a in extra_artists(st) {
        if !items.iter().any(|x| x.id == a.id) {
            items.push(a);
        }
    }
    items
}

// ── 专辑 / 歌手详情（App 的详情页首屏）────────────────────────────────────

/// `GET /album/detail?guid=` —— data 就是专辑对象本身（Go 没有包裹层）。
pub async fn album_detail(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "albumGUID", "albumGuid", "id"]);
    let Some(a) = st.lib.album(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "专辑不存在");
    };
    let v = View::new(&st, &who.user);
    envelope::ok(v.album(&a))
}

/// `GET /artist/detail?guid=` —— data 就是歌手对象本身。
pub async fn artist_detail(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "artistGUID", "artistGuid", "id"]);
    let guid = guid.trim();
    let Some(a) = pick_artist(all_artists(&st), guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "艺术家不存在");
    };
    let v = View::new(&st, &who.user);
    envelope::ok(v.artist(&a))
}

/// 按 id 在（派生 + 旁挂）歌手表里定位。抽出来是为了能单测「旁挂歌手也能被详情页找到」。
fn pick_artist(items: Vec<Artist>, guid: &str) -> Option<Artist> {
    items.into_iter().find(|a| a.id == guid)
}

// ── 其它列表变体 ──────────────────────────────────────────────────────────

/// `GET /album/artist-detail/list?artistGUID=` —— 某歌手的专辑，按年份倒序。
pub async fn album_artist_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["artistGUID", "artistGuid", "guid", "id"]);
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    let mut items = st.lib.artist_albums(guid.trim());
    // 发行日期在本地只有年份可用；同年的保持索引顺序（稳定排序）。
    items.sort_by(|a, b| b.year.cmp(&a.year));
    let total = items.len();
    let v = View::new(&st, &who.user);
    let list: Vec<Value> = crate::domain::paginate(&items, limit, offset)
        .iter()
        .map(|a| v.album(a))
        .collect();
    envelope::paged(list, total, "releaseDate,desc")
}

/// `GET /search/suggest?q=` —— 搜索框联想。
///
/// 键名是**单数**（`track` / `album` / `artist`），每项最多 10 条，
/// `playlist` 恒为空数组（Go `compat.go:1468` 就是这么返回的）。
pub async fn search_suggest(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let needle = crate::util::q_first(&q, &["q", "keyword", "query", "key"]);
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return envelope::ok(json!({
            "track": [],
            "album": [],
            "artist": [],
            "playlist": [],
        }));
    }
    let v = View::new(&st, &who.user);
    let res = st.lib.search(&needle, 10);
    let track: Vec<Value> = res
        .tracks
        .iter()
        .take(10)
        .map(|s| v.scored_track(&s.track, s.score))
        .collect();
    let album: Vec<Value> = res.albums.iter().take(10).map(|a| v.album(a)).collect();
    let artist: Vec<Value> = all_artists(&st)
        .into_iter()
        .filter(|a| a.name.to_lowercase().contains(&needle))
        .take(10)
        .map(|a| v.artist(&a))
        .collect();
    envelope::ok(json!({
        "track": track,
        "album": album,
        "artist": artist,
        "playlist": [],
    }))
}

/// `GET /search/playlist?q&page&size` —— 只按歌单名匹配。
pub async fn search_playlist(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let needle = crate::util::q_first(&q, &["q", "keyword", "query", "key"]);
    let needle = needle.trim().to_lowercase();
    let (limit, offset) = crate::util::page_params_1based(&q, DEF_SIZE);
    if needle.is_empty() {
        return envelope::ok(json!({"list": [], "total": 0}));
    }
    let all = st.db.playlists();
    let hits: Vec<tingyu_core::Playlist> = all
        .into_iter()
        .filter(|p| st.coll.can_view(p, &who.user, who.admin))
        .filter(|p| p.name.to_lowercase().contains(&needle))
        .collect();
    let total = hits.len();
    let list: Vec<Value> = crate::domain::paginate(&hits, limit, offset)
        .iter()
        .map(|p| super::collection::playlist_json(&st, p))
        .collect();
    envelope::ok(json!({"list": list, "total": total}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(id: &str, name: &str) -> Artist {
        Artist {
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn pick_artist_matches_by_id_not_name() {
        // 同名不同 id（feat. / 群星）在真实库里很常见：定位必须按 id。
        let items = vec![artist("a1", "群星"), artist("a2", "群星"), artist("a3", "别的")];
        assert_eq!(pick_artist(items.clone(), "a2").map(|a| a.id), Some("a2".into()));
        assert!(pick_artist(items, "a9").is_none());
    }
}
