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
use std::time::Duration;

use serde_json::Value;

use crate::quality::Quality;
use crate::{
    clean_field, squeeze_ws, Ctx, Playlist, PlaylistItem, PlaylistSearch, PlaylistTrack,
    ResolveRequest, Result, Song, Source, SourceError, PREVIEW_UA,
};

pub const API_BASE: &str = "https://music.163.com";
pub const SEARCH_API: &str = "https://music.163.com/api/search/get";
pub const PLAYER_URL_API: &str = "https://music.163.com/api/song/enhance/player/url";
pub const LYRIC_API: &str = "https://music.163.com/api/song/lyric";
pub const PLAYLIST_DETAIL_API: &str = "https://music.163.com/api/v6/playlist/detail";
pub const SONG_DETAIL_API: &str = "https://music.163.com/api/song/detail";
pub const CLOUDSEARCH_API: &str = "https://music.163.com/api/cloudsearch/pc";
pub const REFERER: &str = "https://music.163.com/";
/// 单批 song/detail 的 id 数（Python `_SONG_DETAIL_BATCH`）。
pub const SONG_DETAIL_BATCH: usize = 100;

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
        Duration::from_secs_f64(ctx.cfg.http_timeout.max(8.0))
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

    /// 按网易云歌曲 id 直接取 LRC（`/api/song/lyric`）。
    /// 按 id 取到的歌词时间轴对应的是**这一版**歌曲，不会像按歌名搜索那样
    /// 把原版/DJ 版/翻唱版的歌词张冠李戴。
    pub async fn lyric_by_sid(&self, sid: &str) -> Result<String> {
        let sid = sid.trim();
        if sid.is_empty() {
            return Ok(String::new());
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
        Ok(data
            .get("lrc")
            .and_then(|l| l.get("lyric"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    }

/// 按 id 批量补曲目详情（`_netease_songs_by_ids`），单批失败跳过。
pub async fn songs_by_ids(
        &self,
        ctx: &Ctx,
        ids: &[String],
        pl_cover: &str,
    ) -> Vec<PlaylistTrack> {
        let mut out = Vec::new();
        for chunk in chunk_ids(ids, SONG_DETAIL_BATCH) {
            let api = format!("{SONG_DETAIL_API}?ids={}", ids_json(&chunk));
            let resp = self
                .client
                .get(&api)
                .headers(base_headers(&ctx.cfg.netease_cookie))
                .timeout(self.timeout(ctx))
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
        Box::pin(async move {
            let kw = keyword.trim();
            if kw.is_empty() {
                return Ok(Vec::new());
            }
            let want = limit.clamp(1, 50);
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
                    ("offset", "0".to_string()),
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
                        ("offset", "0".to_string()),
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
                let extra = self.songs_by_ids(ctx, &missing, &pl_cover).await;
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
}

/// 便捷：从歌名/歌手拼关键词（`_kw_for`）。
pub fn kw_for(name: &str, singer: &str) -> String {
    squeeze_ws(&format!("{} {}", clean_field(name), clean_field(singer)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
