//! 网易云直连。
//!
//! 对齐 Python 版 `_netease_direct` / `_netease_urls` / `_netease_direct_search` /
//! `_netease_song_id` / `_netease_lyric` / `_netease_cover` /
//! `_netease_song_row` / `_netease_songs_by_ids` / `do_playlist`(netease) /
//! `do_playlist_search`(netease)。
//!
//! 关键语义：
//! - 搜索：`/api/search/get`（`s`,`type=1`,`limit`,`offset=0`）拿 id，
//!   再 `/api/song/enhance/player/url` **批量**换直链（`br=320000`）。
//! - 单曲直链：`/api/song/enhance/player/url?id=..&ids=[..]&br=..`，`br` 由
//!   质量档位决定（999000 无损 / 320000 / 128000）。返回 `None` 表示要 VIP/已下架。
//! - VIP cookie：`NETEASE_COOKIE` 既接受整串 `MUSIC_U=xxx; os=pc`，也接受只有
//!   `MUSIC_U` 的值；同时作为 `Cookie` 头与 cookie jar 一起带上。
//! - 歌单：`/api/v6/playlist/detail?id=&n=1000&s=0`，但接口实际只回前 10 首，
//!   必须按 `trackIds` 用 `/api/song/detail?ids=[..]` 每批 100 补齐。
//! - 歌单搜索：`/api/cloudsearch/pc` 的 **POST** 表单（`type=1000`），
//!   `/api/search/get` 对歌单会回风控页。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::quality::Quality;
use crate::{
    clean_field, squeeze_ws, Ctx, Playlist, PlaylistItem, PlaylistSearch, PlaylistTrack,
    PlaylistTracksPage, ResolveRequest, Result, Song, Source, SourceError, UserPlaylistItem,
    UserPlaylistPage, UserProfile, UserSearchPage, PREVIEW_UA,
};

pub const API_BASE: &str = "https://music.163.com";
pub const SEARCH_API: &str = "https://music.163.com/api/search/get";
pub const PLAYER_URL_API: &str = "https://music.163.com/api/song/enhance/player/url";
pub const LYRIC_API: &str = "https://music.163.com/api/song/lyric";
pub const COMMENTS_API: &str = "https://music.163.com/api/v1/resource/comments/R_SO_4_";
/// 评论单页上限（服务端接口与前端共用）。
pub const COMMENTS_MAX_LIMIT: usize = 50;
/// 评论默认单页条数。
pub const COMMENTS_DEFAULT_LIMIT: usize = 20;
pub const PLAYLIST_DETAIL_API: &str = "https://music.163.com/api/v6/playlist/detail";
pub const SONG_DETAIL_API: &str = "https://music.163.com/api/song/detail";
pub const CLOUDSEARCH_API: &str = "https://music.163.com/api/cloudsearch/pc";
pub const USER_PLAYLIST_API: &str = "https://music.163.com/api/user/playlist";
pub const REFERER: &str = "https://music.163.com/";
/// 歌曲搜索单页上限（`cloudsearch/pc` 的 `limit` 实测最多 100）。
pub const SEARCH_MAX_LIMIT: usize = 100;
/// 单批 song/detail 的 id 数（Python `_SONG_DETAIL_BATCH`）。
pub const SONG_DETAIL_BATCH: usize = 100;
/// 用户搜索单页上限。
pub const USER_SEARCH_MAX_LIMIT: usize = 50;
/// 用户歌单单页上限。
pub const USER_PLAYLIST_MAX_LIMIT: usize = 100;
/// 用户歌单一次性从源站拉取的最大条数（本地切片保证 offset 语义正确）。
pub const USER_PLAYLIST_FETCH_CAP: usize = 5000;
/// 歌单曲目分页单页上限（详情每批 100，一页最多 5 批）。
pub const PLAYLIST_PAGE_MAX_LIMIT: usize = 500;

/// 一条网易云评论（只读展示用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommentItem {
    pub user: String,
    pub avatar: String,
    pub content: String,
    pub liked: i64,
    pub time: i64,
}

/// 解析单条评论；缺字段给默认值，正文为空的条目丢弃。
pub fn parse_comment_item(row: &Value) -> Option<CommentItem> {
    let content = row
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        return None;
    }
    let user = row.get("user");
    let nickname = user
        .and_then(|u| u.get("nickname"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let avatar = user
        .and_then(|u| u.get("avatarUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::charts::https_cover)
        .unwrap_or_default();
    let liked = row.get("likedCount").and_then(Value::as_i64).unwrap_or(0);
    let time = row.get("time").and_then(Value::as_i64).unwrap_or(0);
    Some(CommentItem {
        user: nickname,
        avatar,
        content,
        liked,
        time,
    })
}

/// 纯解析：合并 `hotComments`（先）与 `comments`（后）并去重，按 `limit` 截断。
///
/// 返回 `(items, has_more)`：
/// - `has_more` 优先取响应里的 `more` 布尔值；
/// - 缺 `more` 时退回 `total > offset + 本页 comments 原始条数`；
/// - 两者都没有则为 `false`。
///
/// 响应非对象、`code` 存在且不是 200、字段缺失或类型不对都按空结果容错。
pub fn parse_comments(data: &Value, limit: usize, offset: usize) -> (Vec<CommentItem>, bool) {
    if !data.is_object() {
        return (Vec::new(), false);
    }
    if let Some(code) = data.get("code").and_then(Value::as_i64) {
        if code != 200 {
            return (Vec::new(), false);
        }
    }
    let mut out: Vec<CommentItem> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut raw_page_len: usize = 0;
    for key in ["hotComments", "comments"] {
        let Some(list) = data.get(key).and_then(Value::as_array) else {
            continue;
        };
        if key == "comments" {
            raw_page_len = list.len();
        }
        for row in list {
            let Some(item) = parse_comment_item(row) else {
                continue;
            };
            let dedupe_key = row
                .get("commentId")
                .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{}\u{1f}{}\u{1f}{}", item.user, item.time, item.content));
            if seen.insert(dedupe_key) {
                out.push(item);
            }
        }
    }
    let has_more = match data.get("more").and_then(Value::as_bool) {
        Some(m) => m,
        None => data
            .get("total")
            .and_then(Value::as_u64)
            .map(|total| (offset as u64).saturating_add(raw_page_len as u64) < total)
            .unwrap_or(false),
    };
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
    }
    (out, has_more)
}

/// 把 `NETEASE_COOKIE` 拆成 cookie 对（`_netease_cookies`）。
pub fn parse_cookie(raw: &str) -> Vec<(String, String)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    if !raw.contains('=') {
        return vec![("MUSIC_U".to_string(), raw.to_string())];
    }
    let mut out = Vec::new();
    for part in raw.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                out.push((k.to_string(), v.trim().to_string()));
            }
        }
    }
    out
}

/// `Cookie` 请求头的值。
pub fn cookie_header(raw: &str) -> Option<String> {
    let pairs = parse_cookie(raw);
    if pairs.is_empty() {
        None
    } else {
        Some(
            pairs
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

fn base_headers(cookie: &str) -> reqwest::header::HeaderMap {
    let mut map = reqwest::header::HeaderMap::new();
    map.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_static(PREVIEW_UA),
    );
    map.insert(
        reqwest::header::REFERER,
        reqwest::header::HeaderValue::from_static(REFERER),
    );
    if let Some(cookie) = cookie_header(cookie) {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(&cookie) {
            map.insert(reqwest::header::COOKIE, value);
        }
    }
    map
}

/// 一首歌的直链字段（`_netease_direct` 的 player/url 行）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UrlRow {
    pub id: String,
    pub url: String,
    pub ext: String,
    pub size: u64,
    pub time_ms: u64,
    pub br: u32,
}

/// 解析 `/api/song/enhance/player/url` 的单行。
pub fn url_row(row: &Value) -> Option<UrlRow> {
    let url = row.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if url.is_empty() {
        return None;
    }
    Some(UrlRow {
        id: row
            .get("id")
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            })
            .unwrap_or_default(),
        url,
        ext: row
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("mp3")
            .trim_start_matches('.')
            .to_string(),
        size: row.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
        time_ms: row.get("time").and_then(|v| v.as_u64()).unwrap_or(0),
        br: row.get("br").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
    })
}

/// 解析批量换链响应：id → [`UrlRow`]。
pub fn url_rows(data: &Value) -> HashMap<String, UrlRow> {
    let mut out = HashMap::new();
    if let Some(list) = data.get("data").and_then(|v| v.as_array()) {
        for row in list {
            if let Some(parsed) = url_row(row) {
                if !parsed.id.is_empty() {
                    out.insert(parsed.id.clone(), parsed);
                }
            }
        }
    }
    out
}

/// 搜索命中行（`_netease_direct_search` 的中间结构）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchRow {
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    pub duration_s: u32,
}

/// 解析搜索响应：`/api/cloudsearch/pc`（`al`/`ar`/`dt`）与老
/// `/api/search/get`（`album`/`artists`/`duration`）两种形状都认。
///
/// 为什么要兼容两种：老接口回的 `album` 只有 `picId`、**没有 `picUrl`**，
/// 于是搜索条目的 `cover` 恒空（前端缩略图全是占位）；`cloudsearch/pc` 给
/// `al.picUrl`。两条都解析，才能既不改搜索入口、又把封面补上。
pub fn search_rows(data: &Value) -> Vec<SearchRow> {
    let songs = data
        .get("result")
        .and_then(|r| r.get("songs"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for song in songs {
        let sid = song
            .get("id")
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        if sid.is_empty() {
            continue;
        }
        let artists = song
            .get("ar")
            .or_else(|| song.get("artists"))
            .cloned()
            .unwrap_or(Value::Null);
        let singer = artists
            .as_array()
            .map(|artists| {
                artists
                    .iter()
                    .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                    .filter(|n| !n.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default();
        let album = song
            .get("al")
            .or_else(|| song.get("album"))
            .cloned()
            .unwrap_or(Value::Null);
        let cover = album
            .get("picUrl")
            .and_then(|v| v.as_str())
            .map(crate::charts::https_cover)
            .unwrap_or_default();
        let duration_ms = song
            .get("dt")
            .and_then(|v| v.as_u64())
            .or_else(|| song.get("duration").and_then(|v| v.as_u64()))
            .unwrap_or(0);
        rows.push(SearchRow {
            id: sid,
            name: song
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            singer,
            album: album
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            cover,
            duration_s: (duration_ms / 1000) as u32,
        });
    }
    rows
}

/// 单曲详情 → 歌单行（`_netease_song_row`）：v6 给 `ar/al/dt`，老接口给
/// `artists/album/duration`。
pub fn playlist_track(t: &Value, pl_cover: &str) -> Option<PlaylistTrack> {
    let id = t
        .get("id")
        .map(|v| match v {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    let ar = match t.get("ar") {
        Some(Value::Array(list)) => list.clone(),
        _ => t
            .get("artists")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
    };
    let al = match t.get("al") {
        Some(Value::Object(map)) => Value::Object(map.clone()),
        _ => t.get("album").cloned().unwrap_or(Value::Null),
    };
    let singer = ar
        .iter()
        .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    let dt = t
        .get("dt")
        .and_then(|v| v.as_u64())
        .or_else(|| t.get("duration").and_then(|v| v.as_u64()))
        .unwrap_or(0);
    let cover = al
        .get("picUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(pl_cover)
        .to_string();
    Some(PlaylistTrack {
        source: crate::KEY_WY.to_string(),
        id,
        name: t
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        singer,
        album: al
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        cover,
        duration_s: (dt / 1000) as u32,
        has_lyric: true,
        ext: Some("mp3".to_string()),
    })
}

/// `ids` 拼成接口要的 JSON 数组（数字 id，紧凑格式）。
pub fn ids_json(ids: &[String]) -> String {
    let nums: Vec<String> = ids
        .iter()
        .filter(|id| id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty())
        .cloned()
        .collect();
    format!("[{}]", nums.join(","))
}

/// 从歌单 id 列表里切批。
pub fn chunk_ids(ids: &[String], batch: usize) -> Vec<Vec<String>> {
    let batch = batch.max(1);
    ids.chunks(batch)
        .map(|c| c.iter().filter(|id| id.chars().all(|c| c.is_ascii_digit())).cloned().collect())
        .filter(|c: &Vec<String>| !c.is_empty())
        .collect()
}

/// JSON 里的 id（数字或字符串）统一成字符串。
fn id_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 解析用户搜索响应：`result.userprofiles[]`（cloudsearch 与 search/get 同形）。
///
/// 兼容 `result.users` 这种旧形状；没有 userId 的行跳过。
pub fn user_profiles(data: &Value) -> Vec<UserProfile> {
    let result = data.get("result").unwrap_or(&Value::Null);
    let list = result
        .get("userprofiles")
        .or_else(|| result.get("users"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in list {
        let uid = id_text(row.get("userId"));
        if uid.is_empty() {
            continue;
        }
        let avatar = row
            .get("avatarUrl")
            .and_then(Value::as_str)
            .map(crate::charts::https_cover)
            .unwrap_or_default();
        out.push(UserProfile {
            source: crate::KEY_WY.to_string(),
            uid,
            nickname: row
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            avatar,
            signature: row
                .get("signature")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            playlist_count: row.get("playlistCount").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    out
}

/// 用户搜索的总命中数（`result.userprofileCount`，旧形状 `result.userCount`）。
pub fn user_search_total(data: &Value) -> u64 {
    let result = data.get("result").unwrap_or(&Value::Null);
    result
        .get("userprofileCount")
        .or_else(|| result.get("userCount"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// 把从 0 取回的整段用户歌单按 `limit/offset` 切片（源站 offset 有 off-by-one）。
pub fn slice_user_playlists(    all: Vec<UserPlaylistItem>,
    api_more: bool,
    limit: usize,
    offset: usize,
) -> UserPlaylistPage {
    let api_total = all.len();
    let start = offset.min(api_total);
    let end = start.saturating_add(limit).min(api_total);
    let items: Vec<UserPlaylistItem> = all[start..end].to_vec();
    let more = api_more || end < api_total;
    UserPlaylistPage {
        items,
        more,
        limit,
        offset,
    }
}

/// 空用户搜索页：上游超时/异常结构时的兜底结果（正确回显 limit/offset）。
pub fn empty_user_search_page(limit: usize, offset: usize) -> UserSearchPage {
    UserSearchPage {
        items: Vec::new(),
        total: 0,
        limit,
        offset,
        has_more: false,
    }
}

/// 空用户歌单页：上游超时/异常结构时的兜底结果。
pub fn empty_user_playlist_page(limit: usize, offset: usize) -> UserPlaylistPage {
    UserPlaylistPage {
        items: Vec::new(),
        more: false,
        limit,
        offset,
    }
}

/// 把 `/api/user/playlist` 响应解析成分页对象。
///
/// 非 JSON 对象、错误码且缺 `playlist`、`playlist` 不是数组/为空时一律回空页，
/// 保证接口不会因为上游改版/风控（如 `code:-460`）向调用方抛 502。
pub fn parse_user_playlist_page(data: &Value, limit: usize, offset: usize) -> UserPlaylistPage {
    if !data.is_object() {
        return empty_user_playlist_page(limit, offset);
    }
    let code = data.get("code").and_then(Value::as_u64);
    if data.get("playlist").is_none() && code != Some(200) {
        return empty_user_playlist_page(limit, offset);
    }
    let all = user_playlist_items(data);
    if all.is_empty() {
        return empty_user_playlist_page(limit, offset);
    }
    let api_more = data.get("more").and_then(Value::as_bool).unwrap_or(false);
    slice_user_playlists(all, api_more, limit, offset)
}

/// 解析用户歌单响应：`playlist[]`（id/name/coverImgUrl/trackCount/playCount/
/// creator.nickname/description/subscribed）。没有 id 的行跳过。
pub fn user_playlist_items(data: &Value) -> Vec<UserPlaylistItem> {
    let list = data
        .get("playlist")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for pl in list {
        let id = id_text(pl.get("id"));
        if id.is_empty() {
            continue;
        }
        let creator = pl.get("creator");
        let cover = pl
            .get("coverImgUrl")
            .and_then(Value::as_str)
            .map(crate::charts::https_cover)
            .unwrap_or_default();
        out.push(UserPlaylistItem {
            id,
            name: pl
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            cover,
            track_count: pl.get("trackCount").and_then(Value::as_u64).unwrap_or(0),
            play_count: pl.get("playCount").and_then(Value::as_u64),
            creator: creator
                .and_then(|c| c.get("nickname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            creator_uid: creator
                .and_then(|c| c.get("userId"))
                .map(|v| id_text(Some(v)))
                .unwrap_or_default(),
            description: pl
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            subscribed: pl.get("subscribed").and_then(Value::as_bool),
        });
    }
    out
}

/// 从 `/api/v6/playlist/detail` 的 `playlist` 对象里取元信息：
/// `(name, cover, trackIds, total, tracks)`。
///
/// `total` 以 `trackCount` 为准（>0 时），否则退回 `trackIds` 长度。
pub fn playlist_detail_meta(pl: &Value) -> (String, String, Vec<String>, u64, Vec<PlaylistTrack>) {
    let cover = pl
        .get("coverImgUrl")
        .and_then(Value::as_str)
        .map(crate::charts::https_cover)
        .unwrap_or_default();
    let name = pl
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ids: Vec<String> = pl
        .get("trackIds")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|x| {
                    let id = id_text(x.get("id"));
                    if id.is_empty() { None } else { Some(id) }
                })
                .collect()
        })
        .unwrap_or_default();
    let tracks: Vec<PlaylistTrack> = pl
        .get("tracks")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| playlist_track(t, &cover))
                .collect()
        })
        .unwrap_or_default();
    let total = pl
        .get("trackCount")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .unwrap_or(ids.len() as u64);
    (name, cover, ids, total, tracks)
}

/// 歌单曲目分页切片：给定完整 id 顺序与总曲目数，算出本页要取详情的 id、
/// 归一后的 limit/offset 与 `has_more`。
pub fn page_slice(
    ids: &[String],
    total: u64,
    limit: usize,
    offset: usize,
) -> (Vec<String>, usize, usize, bool) {
    let limit = limit.clamp(1, PLAYLIST_PAGE_MAX_LIMIT);
    let len = ids.len() as u64;
    let start = offset.min(len as usize);
    let end = start.saturating_add(limit).min(ids.len());
    let page: Vec<String> = ids[start..end].to_vec();
    let has_more = (end as u64) < total.max(len);
    (page, limit, offset, has_more)
}

/// 从 `/api/song/detail` 响应里取第一首的封面地址（`al.picUrl` / `album.picUrl`）。
pub fn detail_cover(data: &Value) -> Option<String> {
    let song = data.get("songs")?.as_array()?.first()?;
    let al = song.get("al").or_else(|| song.get("album"))?;
    let pic = al.get("picUrl").and_then(Value::as_str)?;
    let u = crate::charts::https_cover(pic);
    if u.is_empty() {
        None
    } else {
        Some(u)
    }
}

/// 按 id 取封面地址：`/api/song/detail?ids=[id]` → 第一首的 `al.picUrl`。
///
/// `/api/online/cover?id=wy:<id>` 的直达路径。此前它只有「把 id 当关键词搜」
/// 和 `resolve`（要直链）两条路：前者搜不到，后者给的 `cover` 为空 ⇒ 404。
pub async fn cover_by_id(client: &reqwest::Client, id: &str) -> Option<String> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let api = format!("{SONG_DETAIL_API}?ids={}", ids_json(&[id.to_string()]));
    let resp = client
        .get(&api)
        .headers(base_headers(""))
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    let data: Value = resp.json().await.ok()?;
    detail_cover(&data)
}

pub struct Netease {
    client: reqwest::Client,
}

impl Default for Netease {
    fn default() -> Self {
        Netease::new()
    }
}

impl Netease {
    pub fn new() -> Self {
        Self::with_policy(crate::http::ProxyMode::Env, "", true)
    }

    /// 按代理策略构造。`url` 仅 `Custom` 模式使用；`allow=false` 时强制直连。
    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, PREVIEW_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        Netease { client }
    }

    fn timeout(&self, ctx: &Ctx) -> Duration {
        // 单次上游请求硬上限 8s（不受 http_timeout=30s 影响）。
        crate::source_timeout(ctx)
    }

    /// 单曲直链（`_netease_direct`）。拿不到直链返回 `Ok(None)`（VIP/下架）。
    pub async fn direct(
        &self,
        ctx: &Ctx,
        sid: &str,
        name: &str,
        singer: &str,
        album: &str,
        cover: &str,
        quality: Quality,
    ) -> Result<Option<Song>> {
        let br = quality.netease_br();
        let api = format!(
            "{PLAYER_URL_API}?id={sid}&ids=[{sid}]&br={br}"
        );
        let resp = self
            .client
            .get(&api)
            .headers(base_headers(&ctx.cfg.netease_cookie))
            .timeout(self.timeout(ctx))
            .send()
            .await?;
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        let first = data
            .get("data")
            .and_then(|v| v.as_array())
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or(Value::Null);
        let Some(row) = url_row(&first) else {
            return Ok(None);
        };
        let mut song = Song {
            source: crate::KEY_WY.to_string(),
            id: if row.id.is_empty() { sid.to_string() } else { row.id.clone() },
            name: if name.is_empty() { sid.to_string() } else { name.to_string() },
            singer: singer.to_string(),
            album: album.to_string(),
            ext: if row.ext.is_empty() { "mp3".to_string() } else { row.ext.clone() },
            duration_s: if row.time_ms > 0 {
                Some((row.time_ms / 1000) as u32)
            } else {
                None
            },
            cover: cover.to_string(),
            download_url: row.url.clone(),
            bitrate: row.br,
            size: if row.size > 0 { Some(row.size) } else { None },
            lyric: String::new(),
            headers: vec![
                ("User-Agent".to_string(), PREVIEW_UA.to_string()),
                ("Referer".to_string(), REFERER.to_string()),
            ],
        };
        if song.name.trim().is_empty() {
            song.name = sid.to_string();
        }
        Ok(Some(song))
    }

    /// 批量换链（`_netease_urls`），`br=320000`。
    pub async fn urls(&self, ctx: &Ctx, ids: &[String]) -> Result<HashMap<String, UrlRow>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let body = ids_json(ids);
        let resp = self
            .client
            .get(PLAYER_URL_API)
            .query(&[("ids", body), ("br", "320000".to_string())])
            .headers(base_headers(&ctx.cfg.netease_cookie))
            .timeout(Duration::from_secs(8))
            .send()
            .await?;
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(url_rows(&data))
    }

    /// 关键词搜歌 id（`_netease_song_id`）。
    pub async fn song_id(&self, _ctx: &Ctx, name: &str, singer: &str) -> Result<String> {
        let kw = squeeze_ws(&format!("{name} {singer}"));
        if kw.is_empty() {
            return Ok(String::new());
        }
        let resp = self
            .client
            .get(SEARCH_API)
            .query(&[
                ("s", kw),
                ("type", "1".to_string()),
                ("limit", "5".to_string()),
                ("offset", "0".to_string()),
            ])
            .headers(base_headers(""))
            .timeout(Duration::from_secs(8))
            .send()
            .await?;
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(search_rows(&data)
            .into_iter()
            .next()
            .map(|r| r.id)
            .unwrap_or_default())
    }

    /// 按网易云歌曲 id 直接取原文 + 翻译（`/api/song/lyric`）。
    /// 按 id 取到的歌词时间轴对应的是**这一版**歌曲，不会像按歌名搜索那样
    /// 把原版/DJ 版/翻唱版的歌词张冠李戴。
    pub async fn lyric_pair_by_sid(&self, sid: &str) -> Result<crate::LyricText> {
        let sid = sid.trim();
        if sid.is_empty() {
            return Ok(crate::LyricText::default());
        }
        let resp = self
            .client
            .get(LYRIC_API)
            .query(&[
                ("id", sid.to_string()),
                ("lv", "-1".to_string()),
                ("kv", "-1".to_string()),
                ("tv", "-1".to_string()),
            ])
            .headers(base_headers(""))
            .timeout(Duration::from_secs(8))
            .send()
            .await?;
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(parse_lyric_response(&data))
    }

    /// 按网易云歌曲 id 取评论（热门在前、最新在后，去重）。
    ///
    /// `limit` 夹到 `1..=COMMENTS_MAX_LIMIT`，`offset` 负数按 0。
    pub async fn fetch_comments(
        &self,
        ctx: &Ctx,
        sid: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<CommentItem>, bool)> {
        let sid = sid.trim();
        if sid.is_empty() {
            return Err(SourceError::api(400, "缺少网易云歌曲 id"));
        }
        let limit = if limit == 0 {
            COMMENTS_DEFAULT_LIMIT
        } else {
            limit.min(COMMENTS_MAX_LIMIT)
        };
        let offset = offset.min(usize::MAX / 2);
        let url = format!("{COMMENTS_API}{sid}");
        let cookie = ctx.cfg.netease_cookie.clone();
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("offset", offset.to_string()),
                ("limit", limit.to_string()),
            ])
            .headers(base_headers(&cookie))
            .timeout(self.timeout(ctx))
            .send()
            .await
            .map_err(|e| SourceError::api(502, format!("网易云评论请求失败：{e}")))?;
        if !resp.status().is_success() {
            return Err(SourceError::api(
                502,
                format!("网易云评论接口返回 HTTP {}", resp.status().as_u16()),
            ));
        }
        let data: Value = resp
            .json()
            .await
            .map_err(|e| SourceError::api(502, format!("网易云评论响应解析失败：{e}")))?;
        Ok(parse_comments(&data, limit, offset))
    }

    /// 按网易云歌曲 id 直接取 LRC（仅原文，兼容旧调用）。
    pub async fn lyric_by_sid(&self, sid: &str) -> Result<String> {
        Ok(self.lyric_pair_by_sid(sid).await?.lyric)
    }

/// 按 id 批量补曲目详情（`_netease_songs_by_ids`），单批失败跳过。
    pub async fn songs_by_ids(
        &self,
        ctx: &Ctx,
        ids: &[String],
        pl_cover: &str,
    ) -> Vec<PlaylistTrack> {
        let deadline = Instant::now() + self.timeout(ctx);
        self.songs_by_ids_until(ctx, ids, pl_cover, deadline).await
    }

    /// 按 id 批量补曲目详情，所有批次共享一个 `deadline`。
    ///
    /// 单批最多等 `min(8s, 剩余预算)`；预算用完直接跳过剩余批次并返回已取到的
    /// 部分结果，避免大歌单（1000 首 = 10 批）在上游变慢时拖到几十秒。
    pub async fn songs_by_ids_until(
        &self,
        ctx: &Ctx,
        ids: &[String],
        pl_cover: &str,
        deadline: Instant,
    ) -> Vec<PlaylistTrack> {
        let mut out = Vec::new();
        for chunk in chunk_ids(ids, SONG_DETAIL_BATCH) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(50) {
                break;
            }
            let api = format!("{SONG_DETAIL_API}?ids={}", ids_json(&chunk));
            let resp = self
                .client
                .get(&api)
                .headers(base_headers(&ctx.cfg.netease_cookie))
                .timeout(left)
                .send()
                .await;
            let Ok(resp) = resp else { continue };
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            if let Some(songs) = data.get("songs").and_then(|v| v.as_array()) {
                for t in songs {
                    if let Some(track) = playlist_track(t, pl_cover) {
                        out.push(track);
                    }
                }
            }
        }
        out
    }
}

impl Source for Netease {
    fn key(&self) -> &'static str {
        crate::KEY_WY
    }

    fn label(&self) -> &'static str {
        "网易云"
    }

    fn search<'a>(
        &'a self,
        ctx: &'a Ctx,
        keyword: &'a str,
        limit: usize,
    ) -> crate::BoxFut<'a, Result<Vec<Song>>> {
        self.search_page(ctx, keyword, limit, 0)
    }

    fn search_page<'a>(
        &'a self,
        ctx: &'a Ctx,
        keyword: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<Vec<Song>>> {
        Box::pin(async move {
            let kw = keyword.trim();
            if kw.is_empty() {
                return Ok(Vec::new());
            }
            let want = limit.clamp(1, SEARCH_MAX_LIMIT);
            // 先走 `cloudsearch/pc`：只有它回 `al.picUrl`（老 `/api/search/get`
            // 的 `album` 只有 `picId`，搜索条目因此没有封面）。限流/改版时退回
            // 老接口——那时封面会是空，但结果本身还在。
            let resp = self
                .client
                .post(CLOUDSEARCH_API)
                .form(&[
                    ("s", kw.to_string()),
                    ("type", "1".to_string()),
                    ("limit", want.to_string()),
                    ("offset", offset.to_string()),
                ])
                .headers(base_headers(""))
                .timeout(Duration::from_secs(8))
                .send()
                .await?;
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            let mut rows = search_rows(&data);
            if rows.is_empty() {
                let resp = self
                    .client
                    .get(SEARCH_API)
                    .query(&[
                        ("s", kw.to_string()),
                        ("type", "1".to_string()),
                        ("limit", want.to_string()),
                        ("offset", offset.to_string()),
                    ])
                    .headers(base_headers(""))
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await?;
                let fallback: Value = resp.json().await.unwrap_or(Value::Null);
                rows = search_rows(&fallback);
            }
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
            let urls = self.urls(ctx, &ids).await.unwrap_or_default();
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let url = urls.get(&row.id);
                let ext = url
                    .map(|u| u.ext.clone())
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| "mp3".to_string());
                let secs = url
                    .map(|u| u.time_ms / 1000)
                    .filter(|s| *s > 0)
                    .unwrap_or(row.duration_s as u64);
                out.push(Song {
                    source: crate::KEY_WY.to_string(),
                    id: row.id.clone(),
                    name: row.name.clone(),
                    singer: row.singer.clone(),
                    album: row.album.clone(),
                    ext,
                    duration_s: if secs > 0 { Some(secs as u32) } else { None },
                    cover: row.cover.clone(),
                    download_url: url.map(|u| u.url.clone()).unwrap_or_default(),
                    bitrate: url.map(|u| u.br).unwrap_or(0),
                    size: url.and_then(|u| if u.size > 0 { Some(u.size) } else { None }),
                    lyric: String::new(),
                    headers: vec![
                        ("User-Agent".to_string(), PREVIEW_UA.to_string()),
                        ("Referer".to_string(), REFERER.to_string()),
                    ],
                });
            }
            Ok(out)
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: ResolveRequest<'a>,
    ) -> crate::BoxFut<'a, Result<Song>> {
        Box::pin(async move {
            if req.id.trim().is_empty() {
                return Err(SourceError::api(400, "netease: missing song id"));
            }
            // 先按请求档位要；拿不到再按 320k / 128k 退一档（VIP cookie 缺失时常见）。
            let mut tried: Vec<Quality> = vec![req.quality];
            for q in [Quality::K320, Quality::K128] {
                if !tried.contains(&q) {
                    tried.push(q);
                }
            }
            for quality in tried {
                if let Some(song) = self
                    .direct(
                        ctx,
                        req.id,
                        req.name,
                        req.singer,
                        req.album,
                        "",
                        quality,
                    )
                    .await?
                {
                    return Ok(song);
                }
            }
            Err(SourceError::not_found(format!(
                "netease: no playable url for {} (VIP or removed)",
                req.id
            )))
        })
    }

    fn lyric<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let sid = self.song_id(ctx, name, singer).await?;
            self.lyric_by_sid(&sid).await
        })
    }

    fn lyric_by_id<'a>(&'a self, _ctx: &'a Ctx, id: &'a str) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move { self.lyric_by_sid(id).await })
    }

    fn lyric_full<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<crate::LyricText>> {
        Box::pin(async move {
            let sid = self.song_id(ctx, name, singer).await?;
            self.lyric_pair_by_sid(&sid).await
        })
    }

    fn lyric_by_id_full<'a>(
        &'a self,
        _ctx: &'a Ctx,
        id: &'a str,
    ) -> crate::BoxFut<'a, Result<crate::LyricText>> {
        Box::pin(async move { self.lyric_pair_by_sid(id).await })
    }

    fn comments<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<(Vec<CommentItem>, bool)>> {
        Box::pin(async move { self.fetch_comments(ctx, id, limit, offset).await })
    }

    fn cover<'a>(
        &'a self,
        _ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!("{name} {singer}"));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("s", kw),
                    ("type", "1".to_string()),
                    ("limit", "3".to_string()),
                    ("offset", "0".to_string()),
                ])
                .headers(base_headers(""))
                .timeout(Duration::from_secs(8))
                .send()
                .await?;
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            Ok(search_rows(&data)
                .into_iter()
                .map(|r| r.cover)
                .find(|c| !c.is_empty())
                .unwrap_or_default())
        })
    }

    fn playlist_search<'a>(
        &'a self,
        ctx: &'a Ctx,
        keyword: &'a str,
        limit: usize,
    ) -> crate::BoxFut<'a, Result<PlaylistSearch>> {
        Box::pin(async move {
            let kw = keyword.trim().to_string();
            if kw.is_empty() {
                return Err(SourceError::api(400, "q is required"));
            }
            if kw.chars().count() > 60 {
                return Err(SourceError::api(400, "q is too long"));
            }
            let want = limit.clamp(1, 50);
            let form = [
                ("s", kw.clone()),
                ("type", "1000".to_string()),
                ("limit", want.to_string()),
                ("offset", "0".to_string()),
                ("total", "true".to_string()),
            ];
            let mut headers = base_headers(&ctx.cfg.netease_cookie);
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
            let resp = self
                .client
                .post(CLOUDSEARCH_API)
                .form(&form)
                .headers(headers)
                .timeout(self.timeout(ctx))
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist search failed: {e}")))?;
            let data: Value = resp
                .json()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist search failed: {e}")))?;
            if !data.is_object() {
                return Err(SourceError::api(
                    502,
                    "playlist search failed: 源站返回的不是 JSON 对象",
                ));
            }
            let raw_pls = data
                .get("result")
                .and_then(|r| r.get("playlists"))
                .cloned()
                .unwrap_or(Value::Null);
            let list = match raw_pls {
                Value::Array(a) => a,
                Value::Object(o) => o
                    .get("list")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let mut items = Vec::new();
            for pl in list {
                let id = pl
                    .get("id")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                items.push(PlaylistItem {
                    id,
                    name: pl
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    cover: pl
                        .get("coverImgUrl")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    track_count: pl.get("trackCount").and_then(|v| v.as_u64()).unwrap_or(0),
                    count: None,
                    creator: pl
                        .get("creator")
                        .and_then(|c| c.get("nickname"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    play_count: pl.get("playCount").and_then(|v| v.as_u64()),
                });
            }
            Ok(PlaylistSearch {
                count: items.len(),
                items,
                total: None,
                keyword: kw,
            })
        })
    }

    fn playlist<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
    ) -> crate::BoxFut<'a, Result<Playlist>> {
        Box::pin(async move {
            let pid = id.trim();
            if pid.is_empty() {
                return Err(SourceError::api(400, "url or id is required"));
            }
            // 详情 + trackIds 分批补齐共享一个总预算（每批仍受单请求 8s 限制）。
            let deadline = Instant::now() + self.timeout(ctx).saturating_mul(2);
            let api = format!("{PLAYLIST_DETAIL_API}?id={pid}&n=1000&s=0");
            let resp = self
                .client
                .get(&api)
                .headers(base_headers(&ctx.cfg.netease_cookie))
                .timeout(self.timeout(ctx))
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist fetch failed: {e}")))?;
            let data: Value = resp
                .json()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist fetch failed: {e}")))?;
            let pl = data.get("playlist").cloned().unwrap_or(Value::Null);
            if !pl.is_object() || pl.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                return Err(SourceError::api(404, "playlist not found or private"));
            }
            let pl_cover = pl
                .get("coverImgUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut tracks: Vec<PlaylistTrack> = pl
                .get("tracks")
                .and_then(|v| v.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|t| playlist_track(t, &pl_cover))
                        .collect()
                })
                .unwrap_or_default();

            // 详情接口只回前 10 首，按 trackIds 补齐。
            let ids: Vec<String> = pl
                .get("trackIds")
                .and_then(|v| v.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|x| {
                            x.get("id").map(|v| match v {
                                Value::String(s) => s.trim().to_string(),
                                other => other.to_string(),
                            })
                        })
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let want = pl
                .get("trackCount")
                .and_then(|v| v.as_u64())
                .filter(|n| *n > 0)
                .unwrap_or(ids.len() as u64) as usize;
            let cap = ctx.cfg.playlist_max_tracks;
            if !ids.is_empty() && tracks.len() < want.min(cap) {
                let have: std::collections::HashSet<String> =
                    tracks.iter().map(|t| t.id.clone()).collect();
                let missing: Vec<String> = ids
                    .iter()
                    .filter(|id| !have.contains(*id))
                    .take(cap.saturating_sub(tracks.len()))
                    .cloned()
                    .collect();
                let extra = self
                    .songs_by_ids_until(ctx, &missing, &pl_cover, deadline)
                    .await;
                if !extra.is_empty() {
                    let pos: HashMap<String, usize> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, id)| (id.clone(), i))
                        .collect();
                    tracks.extend(extra);
                    let fallback = pos.len();
                    tracks.sort_by_key(|t| *pos.get(&t.id).unwrap_or(&fallback));
                }
            }
            if tracks.len() > cap {
                tracks.truncate(cap);
            }
            Ok(Playlist {
                name: pl
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                cover: pl_cover,
                count: tracks.len(),
                tracks,
                total: Some(want as u64),
            })
        })
    }

    fn search_users<'a>(
        &'a self,
        ctx: &'a Ctx,
        keyword: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<UserSearchPage>> {
        Box::pin(async move {
            let kw = keyword.trim().to_string();
            if kw.is_empty() {
                return Err(SourceError::api(400, "q is required"));
            }
            if kw.chars().count() > 60 {
                return Err(SourceError::api(400, "q is too long"));
            }
            let limit = limit.clamp(1, USER_SEARCH_MAX_LIMIT);
            let form = [
                ("s", kw.clone()),
                ("type", "1002".to_string()),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ];
            let mut headers = base_headers(&ctx.cfg.netease_cookie);
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
            // 主接口与兜底接口共享一个总预算（≤8s）：主接口最多用 5s，剩下的留给
            // `/api/search/get` 回退；两者都超时/失败就回空页，不把错误抛给前端。
            let deadline = Instant::now() + self.timeout(ctx);
            let primary_budget = self
                .timeout(ctx)
                .min(Duration::from_millis(5000))
                .max(Duration::from_millis(200));
            let mut items = Vec::new();
            let mut total = 0u64;
            let primary = self
                .client
                .post(CLOUDSEARCH_API)
                .form(&form)
                .headers(headers)
                .timeout(primary_budget)
                .send()
                .await;
            if let Ok(resp) = primary {
                let data: Value = resp.json().await.unwrap_or(Value::Null);
                items = user_profiles(&data);
                total = user_search_total(&data);
            }
            // 限流/改版/超时：在剩余预算内退回 GET /api/search/get?type=1002。
            if items.is_empty() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left >= Duration::from_millis(200) {
                    let limit_s = limit.to_string();
                    let offset_s = offset.to_string();
                    let fallback = self
                        .client
                        .get(SEARCH_API)
                        .query(&[
                            ("s", kw.as_str()),
                            ("type", "1002"),
                            ("limit", limit_s.as_str()),
                            ("offset", offset_s.as_str()),
                        ])
                        .headers(base_headers(&ctx.cfg.netease_cookie))
                        .timeout(left)
                        .send()
                        .await;
                    if let Ok(resp) = fallback {
                        let fb: Value = resp.json().await.unwrap_or(Value::Null);
                        let fb_items = user_profiles(&fb);
                        if !fb_items.is_empty() || total == 0 {
                            items = fb_items;
                            total = user_search_total(&fb);
                        }
                    }
                }
            }
            if total == 0 && !items.is_empty() {
                // 源站没给总数时，至少保证本页翻页判断正确。
                total = (offset + items.len()) as u64;
            }
            let has_more = (offset.saturating_add(items.len()) as u64) < total;
            Ok(UserSearchPage {
                items,
                total,
                limit,
                offset,
                has_more,
            })
        })
    }

    fn user_playlists<'a>(
        &'a self,
        ctx: &'a Ctx,
        uid: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<UserPlaylistPage>> {
        Box::pin(async move {
            let uid = uid.trim();
            if uid.is_empty() {
                return Err(SourceError::api(400, "uid is required"));
            }
            let limit = limit.clamp(1, USER_PLAYLIST_MAX_LIMIT);
            // 源站 `/api/user/playlist` 的 offset 存在 off-by-one（实测 uid=639943
            // 时 offset=5 从第 6 条开始返回），直接透传会漏歌单。这里固定从 0
            // 取到 `offset + limit`，在本地切片，分页语义完全由我们保证。
            let want = offset.saturating_add(limit).clamp(1, USER_PLAYLIST_FETCH_CAP);
            let limit_s = want.to_string();
            let resp = self
                .client
                .get(USER_PLAYLIST_API)
                .query(&[
                    ("uid", uid),
                    ("limit", limit_s.as_str()),
                    ("offset", "0"),
                ])
                .headers(base_headers(&ctx.cfg.netease_cookie))
                .timeout(self.timeout(ctx))
                .send()
                .await;
            let Ok(resp) = resp else {
                return Ok(empty_user_playlist_page(limit, offset));
            };
            let Ok(data) = resp.json::<Value>().await else {
                return Ok(empty_user_playlist_page(limit, offset));
            };
            Ok(parse_user_playlist_page(&data, limit, offset))
        })
    }

    fn playlist_tracks_page<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<PlaylistTracksPage>> {
        Box::pin(async move {
            let pid = id.trim();
            if pid.is_empty() {
                return Err(SourceError::api(400, "url or id is required"));
            }
            // 单页最多 500 首（5 批 song/detail），共享一个总预算；每批请求硬上限 8s。
            let deadline = Instant::now() + self.timeout(ctx).saturating_mul(2);
            let api = format!("{PLAYLIST_DETAIL_API}?id={pid}&n=1000&s=0");
            let resp = self
                .client
                .get(&api)
                .headers(base_headers(&ctx.cfg.netease_cookie))
                .timeout(self.timeout(ctx))
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist fetch failed: {e}")))?;
            let data: Value = resp
                .json()
                .await
                .map_err(|e| SourceError::api(502, format!("playlist fetch failed: {e}")))?;
            let pl = data.get("playlist").cloned().unwrap_or(Value::Null);
            if !pl.is_object() || pl.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                return Err(SourceError::api(404, "playlist not found or private"));
            }
            let (name, cover, ids, raw_total, inline_tracks) = playlist_detail_meta(&pl);
            let (page_ids, limit, offset, has_more) =
                page_slice(&ids, raw_total, limit, offset);
            let total = raw_total.max(ids.len() as u64);
            let mut items: Vec<PlaylistTrack> = Vec::new();
            if ids.is_empty() {
                // 极端情况：详情里没有 trackIds，只能对已回传的 tracks 切片。
                let start = offset.min(inline_tracks.len());
                let end = start.saturating_add(limit).min(inline_tracks.len());
                items.extend(inline_tracks[start..end].iter().cloned());
            } else if !page_ids.is_empty() {
                // 详情自带的前 10 首直接复用，其余按本页 id 顺序分批 song/detail 补齐。
                let mut have: HashMap<String, PlaylistTrack> = inline_tracks
                    .into_iter()
                    .map(|t| (t.id.clone(), t))
                    .collect();
                let missing: Vec<String> = page_ids
                    .iter()
                    .filter(|id| !have.contains_key(*id))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    for t in self.songs_by_ids_until(ctx, &missing, &cover, deadline).await {
                        have.entry(t.id.clone()).or_insert(t);
                    }
                }
                for id in &page_ids {
                    if let Some(t) = have.remove(id) {
                        items.push(t);
                    }
                }
            }
            Ok(PlaylistTracksPage {
                source: crate::KEY_WY.to_string(),
                id: pid.to_string(),
                name,
                cover,
                items,
                total,
                limit,
                offset,
                has_more,
            })
        })
    }
}

/// 便捷：从歌名/歌手拼关键词（`_kw_for`）。
pub fn kw_for(name: &str, singer: &str) -> String {
    squeeze_ws(&format!("{} {}", clean_field(name), clean_field(singer)))
}

/// 解析 `/api/song/lyric` 响应：`lrc.lyric` 原文 + `tlyric.lyric` 翻译。
/// 翻译缺失（无 `tlyric` / 空串 / 非字符串）时 `trans` 为空串。
pub fn parse_lyric_response(data: &Value) -> crate::LyricText {
    let field = |key: &str| {
        data.get(key)
            .and_then(|l| l.get("lyric"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    crate::LyricText {
        lyric: field("lrc"),
        trans: field("tlyric"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_comments_merges_hot_first_and_dedupes() {
        let data = serde_json::json!({
            "code": 200,
            "more": true,
            "total": 100,
            "hotComments": [
                {
                    "commentId": 101,
                    "user": {"nickname": "热门甲", "avatarUrl": "http://p1.music.126.net/a.jpg"},
                    "content": "热门评论",
                    "likedCount": 999,
                    "time": 1700000000000i64
                }
            ],
            "comments": [
                {
                    "commentId": 101,
                    "user": {"nickname": "热门甲", "avatarUrl": "http://p1.music.126.net/a.jpg"},
                    "content": "热门评论",
                    "likedCount": 999,
                    "time": 1700000000000i64
                },
                {
                    "commentId": 102,
                    "user": {"nickname": "最新乙", "avatarUrl": "https://p2.music.126.net/b.jpg"},
                    "content": "最新评论",
                    "likedCount": 7,
                    "time": 1700000001000i64
                }
            ]
        });
        let (items, has_more) = parse_comments(&data, 20, 0);
        assert!(has_more);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].user, "热门甲");
        assert_eq!(items[0].content, "热门评论");
        assert_eq!(items[0].avatar, "https://p1.music.126.net/a.jpg");
        assert_eq!(items[0].liked, 999);
        assert_eq!(items[0].time, 1700000000000);
        assert_eq!(items[1].user, "最新乙");
        assert_eq!(items[1].avatar, "https://p2.music.126.net/b.jpg");
        assert_eq!(items[1].liked, 7);
    }

    #[test]
    fn parse_comments_truncates_to_limit() {
        let rows: Vec<Value> = (0..5)
            .map(|i| {
                serde_json::json!({
                    "commentId": i,
                    "user": {"nickname": format!("u{i}")},
                    "content": format!("c{i}"),
                    "likedCount": i,
                    "time": i,
                })
            })
            .collect();
        let data = serde_json::json!({"code": 200, "comments": rows, "more": true});
        let (items, has_more) = parse_comments(&data, 3, 0);
        assert_eq!(items.len(), 3);
        assert_eq!(items[2].content, "c2");
        assert!(has_more);
    }

    #[test]
    fn parse_comments_tolerates_empty_and_missing_fields() {
        // 非对象 / null / 空对象
        assert_eq!(parse_comments(&Value::Null, 20, 0), (Vec::new(), false));
        assert_eq!(parse_comments(&serde_json::json!([]), 20, 0), (Vec::new(), false));
        assert_eq!(parse_comments(&serde_json::json!({}), 20, 0), (Vec::new(), false));
        // code 非 200
        let bad = serde_json::json!({"code": -460, "comments": [{"content": "x"}]});
        assert_eq!(parse_comments(&bad, 20, 0), (Vec::new(), false));
        // 缺字段 / 类型错误 / 空正文
        let data = serde_json::json!({
            "code": 200,
            "hotComments": "not-an-array",
            "comments": [
                null,
                42,
                {"content": "   "},
                {"user": {"nickname": "只有昵称"}, "content": "正文A"},
                {"user": {"nickname": null, "avatarUrl": 123}, "content": "正文B", "likedCount": "oops", "time": null}
            ]
        });
        let (items, has_more) = parse_comments(&data, 20, 0);
        assert!(!has_more);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].user, "只有昵称");
        assert_eq!(items[0].avatar, "");
        assert_eq!(items[0].content, "正文A");
        assert_eq!(items[0].liked, 0);
        assert_eq!(items[0].time, 0);
        assert_eq!(items[1].user, "");
        assert_eq!(items[1].avatar, "");
        assert_eq!(items[1].content, "正文B");
        assert_eq!(items[1].liked, 0);
    }

    #[test]
    fn parse_comments_has_more_rules() {
        // 显式 more 优先
        let d = serde_json::json!({"code": 200, "comments": [{"content": "a"}], "more": true, "total": 1});
        assert!(parse_comments(&d, 20, 0).1);
        let d = serde_json::json!({"code": 200, "comments": [{"content": "a"}], "more": false, "total": 999});
        assert!(!parse_comments(&d, 20, 0).1);
        // 无 more 时按 total 与 offset + 本页条数判断
        let d = serde_json::json!({"code": 200, "comments": [{"content": "a"}, {"content": "b"}], "total": 10});
        assert!(parse_comments(&d, 20, 0).1);
        assert!(parse_comments(&d, 20, 7).1);
        assert!(!parse_comments(&d, 20, 8).1);
        assert!(!parse_comments(&d, 20, 10).1);
        // total 缺失 → false
        let d = serde_json::json!({"code": 200, "comments": [{"content": "a"}]});
        assert!(!parse_comments(&d, 20, 0).1);
    }

    #[test]
    fn parse_lyric_response_reads_lrc_and_tlyric() {
        let data = serde_json::json!({
            "lrc": {"lyric": "[00:01.00]안녕하세요\n[00:02.00]사랑해"},
            "tlyric": {"lyric": "[00:01.00]你好\n[00:02.00]我爱你"}
        });
        let got = parse_lyric_response(&data);
        assert_eq!(got.lyric, "[00:01.00]안녕하세요\n[00:02.00]사랑해");
        assert_eq!(got.trans, "[00:01.00]你好\n[00:02.00]我爱你");
    }

    #[test]
    fn parse_lyric_response_without_tlyric_keeps_trans_empty() {
        let data = serde_json::json!({
            "lrc": {"lyric": "[00:01.00]晴天"},
            "tlyric": {"lyric": ""}
        });
        let got = parse_lyric_response(&data);
        assert_eq!(got.lyric, "[00:01.00]晴天");
        assert!(got.trans.is_empty());

        let only_lrc = serde_json::json!({"lrc": {"lyric": "[00:01.00]晴天"}});
        let got = parse_lyric_response(&only_lrc);
        assert_eq!(got.lyric, "[00:01.00]晴天");
        assert!(got.trans.is_empty());
    }

    #[test]
    fn cookie_parsing() {
        assert!(parse_cookie("").is_empty());
        assert_eq!(
            parse_cookie("MUSIC_U=abc").len(),
            1,
            "整串带 key 时按分号拆"
        );
        assert_eq!(
            parse_cookie("abc123def").first().unwrap().0,
            "MUSIC_U",
            "只给值时装成 MUSIC_U"
        );
        let pairs = parse_cookie("MUSIC_U=abc; os=pc; __csrf=zz");
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0], ("MUSIC_U".into(), "abc".into()));
        assert_eq!(pairs[1], ("os".into(), "pc".into()));
        assert_eq!(
            cookie_header("MUSIC_U=abc; os=pc").as_deref(),
            Some("MUSIC_U=abc; os=pc")
        );
        assert!(cookie_header("").is_none());
    }

    #[test]
    fn url_row_requires_url() {
        let row = serde_json::json!({"id": 1, "url": null, "type": "mp3", "size": 10});
        assert!(url_row(&row).is_none());
        let row = serde_json::json!({"id": 2, "url": "https://m/1.mp3", "type": ".flac",
                                     "size": 100, "time": 269000, "br": 999000});
        let parsed = url_row(&row).unwrap();
        assert_eq!(parsed.id, "2");
        assert_eq!(parsed.ext, "flac");
        assert_eq!(parsed.time_ms, 269_000);
        assert_eq!(parsed.br, 999_000);
        assert_eq!(parsed.size, 100);
    }

    #[test]
    fn url_rows_indexes_by_id_and_skips_vip() {
        let data = serde_json::json!({"data": [
            {"id": 11, "url": "https://m/11.mp3", "type": "mp3", "br": 320000},
            {"id": 12, "url": "", "type": "mp3"},
            {"id": 13, "url": "https://m/13.flac", "type": "flac", "br": 999000}
        ]});
        let map = url_rows(&data);
        assert_eq!(map.len(), 2);
        assert!(map.contains_key("11"));
        assert!(map.contains_key("13"));
        assert!(!map.contains_key("12"), "无直链的行（VIP/下架）不入表");
    }

    #[test]
    fn detail_cover_reads_al_and_album_and_upgrades_https() {
        let d = serde_json::json!({"songs": [{"al": {"picUrl": "http://p1.music.126.net/a.jpg?param=1"}}]});
        assert_eq!(detail_cover(&d).as_deref(), Some("https://p1.music.126.net/a.jpg"));
        let d = serde_json::json!({"songs": [{"album": {"picUrl": "https://p2/b.jpg"}}]});
        assert_eq!(detail_cover(&d).as_deref(), Some("https://p2/b.jpg"));
        assert_eq!(detail_cover(&serde_json::json!({"songs": []})), None);
        assert_eq!(detail_cover(&serde_json::json!({"code": 404})), None);
    }

    #[test]
    fn search_rows_maps_artists_and_album() {
        let data = serde_json::json!({"result": {"songs": [{
            "id": 186016,
            "name": "晴天",
            "artists": [{"name": "周杰伦"}],
            "album": {"name": "叶惠美", "picUrl": "http://p/1.jpg"},
            "duration": 269000
        }]}});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "186016");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        // 封面地址统一升 https（老接口回的是 http，混合内容会被浏览器拦）。
        assert_eq!(rows[0].cover, "https://p/1.jpg");
        assert_eq!(rows[0].duration_s, 269);
    }

    #[test]
    fn search_rows_reads_cloudsearch_shape_with_cover() {
        // `/api/cloudsearch/pc` 的形状：`al.picUrl` 有值、`ar`/`dt` 而非 `artists`/`duration`。
        let data = serde_json::json!({"result": {"songs": [{
            "id": 186016,
            "name": "晴天",
            "ar": [{"name": "周杰伦"}],
            "al": {"name": "叶惠美", "picUrl": "http://p2.music.126.net/abc.jpg?param=130y130"},
            "dt": 269000
        }]}});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].cover, "https://p2.music.126.net/abc.jpg");
        assert_eq!(rows[0].duration_s, 269);
    }

    #[test]
    fn search_rows_joins_multiple_artists() {
        let data = serde_json::json!({"result": {"songs": [{
            "id": "1", "name": "x",
            "artists": [{"name": "A"}, {"name": "B"}], "album": {}
        }]}});
        assert_eq!(search_rows(&data)[0].singer, "A / B");
    }

    #[test]
    fn search_rows_handles_empty() {
        assert!(search_rows(&serde_json::json!({})).is_empty());
        assert!(search_rows(&serde_json::json!({"result": {}})).is_empty());
    }

    #[test]
    fn playlist_track_supports_v6_and_legacy_shapes() {
        // v6：ar / al / dt
        let v6 = serde_json::json!({
            "id": 5, "name": "夜曲",
            "ar": [{"name": "周杰伦"}],
            "al": {"name": "十一月的萧邦", "picUrl": "http://c/1.jpg"},
            "dt": 226000
        });
        let t = playlist_track(&v6, "http://pl.jpg").unwrap();
        assert_eq!(t.id, "5");
        assert_eq!(t.singer, "周杰伦");
        assert_eq!(t.album, "十一月的萧邦");
        assert_eq!(t.cover, "http://c/1.jpg");
        assert_eq!(t.duration_s, 226);

        // 老接口：artists / album / duration，且无专辑图 → 退歌单封面
        let legacy = serde_json::json!({
            "id": "6", "name": "x",
            "artists": [{"name": "A"}, {"name": "B"}],
            "album": {"name": "Al"},
            "duration": 100000
        });
        let t = playlist_track(&legacy, "http://pl.jpg").unwrap();
        assert_eq!(t.singer, "A,B");
        assert_eq!(t.cover, "http://pl.jpg");
        assert_eq!(t.duration_s, 100);

        assert!(playlist_track(&serde_json::json!({"name": "无id"}), "").is_none());
    }

    #[test]
    fn ids_json_is_compact_and_numeric_only() {
        let ids = vec!["1".to_string(), "22".to_string(), "abc".to_string(), "".to_string()];
        assert_eq!(ids_json(&ids), "[1,22]");
        assert_eq!(ids_json(&[]), "[]");
    }

    #[test]
    fn chunk_ids_batches_and_drops_non_numeric() {
        let ids: Vec<String> = (1..=205).map(|i| i.to_string()).collect();
        let chunks = chunk_ids(&ids, SONG_DETAIL_BATCH);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 100);
        assert_eq!(chunks[2].len(), 5);

        let mixed = vec!["1".to_string(), "x".to_string()];
        let chunks = chunk_ids(&mixed, 100);
        assert_eq!(chunks, vec![vec!["1".to_string()]]);
    }

    #[test]
    fn kw_for_squeezes() {
        // 原版是 f"{name} {singer}".strip()：只去首尾空白，中间保留一个空格。
        assert_eq!(kw_for(" 晴天 ", " 周杰伦 "), "晴天 周杰伦");
        assert_eq!(kw_for("", ""), "");
        assert_eq!(kw_for("a", ""), "a");
    }

    #[test]
    fn quality_maps_to_br() {
        assert_eq!(Quality::Lossless.netease_br(), 999_000);
        assert_eq!(Quality::K320.netease_br(), 320_000);
    }

    #[test]
    fn user_profiles_maps_cloudsearch_shape() {
        let data = serde_json::json!({"result": {
            "userprofileCount": 301,
            "userprofiles": [
                {"userId": 639943, "nickname": "周杰伦", "avatarUrl": "http://p1.music.126.net/a.jpg",
                 "signature": "哎哟不错哦", "playlistCount": 12},
                {"userId": "42", "nickname": "无头像", "avatarUrl": ""},
                {"nickname": "缺 id"}
            ]
        }});
        let rows = user_profiles(&data);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].uid, "639943");
        assert_eq!(rows[0].nickname, "周杰伦");
        assert_eq!(rows[0].avatar, "https://p1.music.126.net/a.jpg");
        assert_eq!(rows[0].signature, "哎哟不错哦");
        assert_eq!(rows[0].playlist_count, 12);
        assert_eq!(rows[0].source, "wy");
        assert_eq!(rows[1].uid, "42");
        assert_eq!(rows[1].playlist_count, 0);
        assert_eq!(user_search_total(&data), 301);
        assert!(user_profiles(&serde_json::json!({})).is_empty());
        assert_eq!(user_search_total(&serde_json::json!({"result": {"userCount": 7}})), 7);
    }

    #[test]
    fn user_playlist_items_maps_fields() {
        let data = serde_json::json!({
            "more": true,
            "code": 200,
            "playlist": [
                {"id": 123, "name": "我喜欢的音乐", "coverImgUrl": "http://p2/b.jpg",
                 "trackCount": 88, "playCount": 1024, "subscribed": false,
                 "description": "收藏", "creator": {"nickname": "小明", "userId": 9}},
                {"name": "缺 id"}
            ]
        });
        let rows = user_playlist_items(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "123");
        assert_eq!(rows[0].name, "我喜欢的音乐");
        assert_eq!(rows[0].cover, "https://p2/b.jpg");
        assert_eq!(rows[0].track_count, 88);
        assert_eq!(rows[0].play_count, Some(1024));
        assert_eq!(rows[0].creator, "小明");
        assert_eq!(rows[0].creator_uid, "9");
        assert_eq!(rows[0].description, "收藏");
        assert_eq!(rows[0].subscribed, Some(false));
        assert!(user_playlist_items(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn slice_user_playlists_has_exact_offset_semantics() {
        let mk = |i: usize| UserPlaylistItem {
            id: i.to_string(),
            name: format!("p{i}"),
            ..Default::default()
        };
        let all: Vec<UserPlaylistItem> = (1..=12).map(mk).collect();
        let p1 = slice_user_playlists(all.clone(), false, 5, 0);
        assert_eq!(p1.items.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4", "5"]);
        assert!(p1.more);
        let p2 = slice_user_playlists(all.clone(), false, 5, 5);
        assert_eq!(p2.items[0].id, "6");
        assert_eq!(p2.items.len(), 5);
        assert!(p2.more);
        let p3 = slice_user_playlists(all, false, 5, 10);
        assert_eq!(p3.items.len(), 2);
        assert!(!p3.more);
        // 源站说还有更多时，即便本地切片到末尾也保持 more=true。
        let p4 = slice_user_playlists(Vec::new(), true, 5, 0);
        assert!(p4.items.is_empty());
        assert!(p4.more);
    }

    #[test]
    fn playlist_detail_meta_reads_track_ids_and_total() {
        let pl = serde_json::json!({
            "name": "大歌单", "coverImgUrl": "http://p3/c.jpg", "trackCount": 2500,
            "trackIds": [{"id": 1}, {"id": 2}, {"id": "3"}],
            "tracks": [{"id": 1, "name": "a", "ar": [], "al": {"picUrl": ""}}]
        });
        let (name, cover, ids, total, tracks) = playlist_detail_meta(&pl);
        assert_eq!(name, "大歌单");
        assert_eq!(cover, "https://p3/c.jpg");
        assert_eq!(ids, vec!["1", "2", "3"]);
        assert_eq!(total, 2500);
        assert_eq!(tracks.len(), 1);
        // 没有 trackCount 时退回 trackIds 长度
        let pl2 = serde_json::json!({"trackIds": [{"id": 7}, {"id": 8}]});
        assert_eq!(playlist_detail_meta(&pl2).3, 2);
    }

    #[test]
    fn page_slice_pages_and_clamps() {
        let ids: Vec<String> = (1..=1200).map(|i| i.to_string()).collect();
        let (page, limit, offset, more) = page_slice(&ids, 1200, 500, 0);
        assert_eq!(page.len(), 500);
        assert_eq!((limit, offset, more), (500, 0, true));
        let (page, _, offset, more) = page_slice(&ids, 1200, 500, 500);
        assert_eq!(page[0], "501");
        assert_eq!(offset, 500);
        assert!(more);
        let (page, _, _, more) = page_slice(&ids, 1200, 500, 1000);
        assert_eq!(page.len(), 200);
        assert!(!more);
        // offset 超出范围 → 空页，不 panic
        let (page, _, _, more) = page_slice(&ids, 1200, 100, 5000);
        assert!(page.is_empty());
        assert!(!more);
        // limit 被夹到上限
        let (page, limit, _, _) = page_slice(&ids, 1200, 9999, 0);
        assert_eq!(limit, PLAYLIST_PAGE_MAX_LIMIT);
        assert_eq!(page.len(), 500);
        // total 比 ids 多时仍以 ids 为切片边界，has_more 反映 total
        let (page, _, _, more) = page_slice(&ids[..10], 100, 10, 0);
        assert_eq!(page.len(), 10);
        assert!(more);
    }

    #[test]
    fn parse_user_playlist_page_degrades_on_abnormal_structures() {
        // 非对象 / 风控错误码 / playlist 类型不对 → 空页，回显 limit/offset，more=false
        for bad in [
            serde_json::json!(null),
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({"code": -460, "msg": "Cheating"}),
            serde_json::json!({"code": 200, "playlist": "oops"}),
            serde_json::json!({"playlist": {"id": 1}}),
        ] {
            let page = parse_user_playlist_page(&bad, 30, 60);
            assert!(page.items.is_empty(), "bad={bad}");
            assert!(!page.more, "bad={bad}");
            assert_eq!((page.limit, page.offset), (30, 60), "bad={bad}");
        }
        // 正常响应：按 offset 本地切片（源站 offset 有 off-by-one）
        let ok = serde_json::json!({
            "code": 200,
            "more": false,
            "playlist": [
                {"id": 11, "name": "A", "coverImgUrl": "http://p/a.jpg", "trackCount": 3,
                 "creator": {"userId": 7, "nickname": "u"}},
                {"id": "12", "name": "B", "trackCount": 5, "creator": {"nickname": "v"}}
            ]
        });
        let page = parse_user_playlist_page(&ok, 1, 1);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, "12");
        assert_eq!(page.items[0].name, "B");
        assert!(!page.more);
        assert_eq!((page.limit, page.offset), (1, 1));
    }

    #[test]
    fn empty_pages_echo_limit_and_offset() {
        let s = empty_user_search_page(20, 40);
        assert!(s.items.is_empty());
        assert_eq!(s.total, 0);
        assert!(!s.has_more);
        assert_eq!((s.limit, s.offset), (20, 40));
        let p = empty_user_playlist_page(30, 60);
        assert!(p.items.is_empty());
        assert!(!p.more);
        assert_eq!((p.limit, p.offset), (30, 60));
    }

    #[test]
    fn source_timeout_is_hard_capped_at_8s() {
        let mk = |http_timeout: f64| {
            let cfg = crate::Config {
                http_timeout,
                ..Default::default()
            };
            crate::Ctx::new(cfg).expect("ctx")
        };
        // 默认 http_timeout=30s，单次请求仍被压到 8s
        assert_eq!(
            crate::source_timeout(&mk(30.0)),
            Duration::from_secs(8),
            "http_timeout=30 必须被封顶到 8s"
        );
        assert_eq!(crate::source_timeout(&mk(3.0)), Duration::from_secs(3));
        assert_eq!(
            crate::source_timeout(&mk(0.2)),
            Duration::from_secs(1),
            "低于 1s 的配置抬到 1s"
        );
    }
}
