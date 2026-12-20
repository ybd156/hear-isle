//! 汽水音乐（抖音音乐，`qs`）直连。
//!
//! 走公开的**车机协议**（`LunaOpenSDK`）匿名读取，无需登录：
//! - 令牌：`GET https://open.qishui.com/api/luna/v1/platform/client/token/get/?...&trigger_type=cold_start`
//!   返回固定匿名 `client_token`（`clt.luna.is.number.one`，这里直接作为常量使用）。
//! - 业务：`POST https://open.douyin.com/api/luna/v1/platform/<path>?<公共参数>`
//!   带 `access-token` 头，JSON body 附带 `common_params: {}`。
//!
//! 已打通的能力：
//! - 搜索歌曲 `/search/`（`search_type=track`）
//! - 搜索歌单 `/search/`（`search_type=playlist`）
//! - 歌单详情 `/playlist/detail/`（游标分页）
//! - 歌词 `/media/mget/` → `display_info.lyric_info.lyric_entity`（KRC 逐字，转成 LRC）
//! - 取链 `/media/mget/` + 搜索出的 `player_info` 里筛**未加密**的明文音频
//!
//! 明确降级（匿名不可用）：
//! - 用户空间（`/me/playlist/` 需要 ticket-guard 登录）→ `Unsupported`
//! - 用户搜索 → `Unsupported`
//! - 加密音频（`encrypt_info.encrypt/spade_a`）不做解密，返回 `Unsupported`

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{
    clean_field, squeeze_ws, Ctx, Playlist, PlaylistItem, PlaylistSearch, PlaylistTrack,
    PlaylistTracksPage, ResolveRequest, Result, Song, Source, SourceError,
};
use crate::{UserPlaylistPage, UserSearchPage};

/// 汽水音乐 key。
pub const KEY_QS: &str = crate::KEY_QS;

/// 车机 SDK UA。
pub const QS_UA: &str = "LunaOpenSDK/1.0.10";
/// 车机业务网关前缀。
pub const QS_OPEN_BASE: &str = "https://open.douyin.com/api/luna/v1/platform";
/// 匿名客户端令牌（`trigger_type=cold_start` 返回的固定值）。
pub const QS_CLIENT_TOKEN: &str = "clt.luna.is.number.one";
/// 歌单详情单次上游拉取上限。
const PLAYLIST_PAGE: usize = 100;
/// 歌单详情最多翻页次数，防止上游游标异常时的死循环。
const PLAYLIST_MAX_PAGES: usize = 40;

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn u64_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty() && s != "0" && s != "false",
        _ => false,
    }
}

/// 把汽水封面对象（`url_cover` / `cover_url`）拼成可访问的 URL。
///
/// 规则：`urls[0] + uri`，若 `uri` 既没有 `~` 也没有 `?` 再补尺寸模板
/// `~<template_prefix>-crop-center:500:500.jpg`（对齐 ly 包里的 `coverFromUrlCover`）。
pub fn cover_url(v: Option<&Value>) -> String {
    let Some(obj) = v else { return String::new() };
    let uri = str_of(obj.get("uri"));
    if uri.is_empty() {
        // 有些位置直接给字符串 URL。
        return str_of(v);
    }
    let prefix = {
        let raw = str_of(obj.get("urls").and_then(|u| u.as_array()).and_then(|a| a.first()));
        if raw.is_empty() {
            String::new()
        } else {
            raw
        }
    };
    let base = if prefix.is_empty() {
        format!("https://p3-luna.douyinpic.com/img/{uri}")
    } else if prefix.ends_with('/') {
        format!("{prefix}{uri}")
    } else {
        format!("{prefix}/{uri}")
    };
    if base.contains('~') || base.contains('?') {
        return base;
    }
    let tpl = {
        let t = str_of(obj.get("template_prefix"));
        if t.is_empty() {
            "tplv-b829550vbb".to_string()
        } else {
            t
        }
    };
    format!("{base}~{tpl}-crop-center:500:500.jpg")
}

/// 从一首 `track` 对象里取歌手名（`related_info.artist_links[].name`）。
fn artists_of(track: &Value) -> String {
    let links = track
        .get("related_info")
        .and_then(|r| r.get("artist_links"))
        .and_then(|a| a.as_array());
    let mut names: Vec<String> = Vec::new();
    if let Some(list) = links {
        for a in list {
            let name = str_of(a.get("name"));
            if name.is_empty() {
                continue;
            }
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.join(" / ")
}

/// 取 `display_info.lyric_info.lyric_entity.content`。
fn lyric_raw_of(obj: &Value) -> (String, String) {
    let ent = obj
        .get("display_info")
        .and_then(|d| d.get("lyric_info"))
        .and_then(|l| l.get("lyric_entity"));
    let content = str_of(ent.and_then(|e| e.get("content")));
    let kind = str_of(ent.and_then(|e| e.get("type")));
    (content, kind)
}

/// 把汽水 KRC 逐字歌词转成普通 LRC 行：`[mm:ss.xx]文本`。
///
/// KRC 行格式：`[起始ms,时长ms]<字相对ms,字时长ms,0>字<...>字...`。
/// 已是标准 LRC 或纯文本的内容原样保留（只清理行尾空白）。
pub fn krc_to_lrc(content: &str) -> String {
    if content.trim().is_empty() {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    for line in content.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        // 行头 [start,dur]：只在逗号分隔且两边都是数字时按 KRC 处理。
        let body = if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                let head = &line[1..end];
                let parts: Vec<&str> = head.split(',').collect();
                if parts.len() == 2
                    && parts[0].trim().parse::<u64>().is_ok()
                    && parts[1].trim().parse::<u64>().is_ok()
                {
                    let start_ms = parts[0].trim().parse::<u64>().unwrap_or(0);
                    let rest = &line[end + 1..];
                    let text = krc_text(rest);
                    let mins = start_ms / 60_000;
                    let secs = (start_ms % 60_000) / 1000;
                    let cs = (start_ms % 1000) / 10;
                    out.push(format!("[{mins:02}:{secs:02}.{cs:02}]{text}"));
                    continue;
                }
            }
            // 标准 LRC 行（含逐字标签的 <..> 也顺手清掉）。
            if line.contains('<') {
                out.push(krc_strip_angles(line));
            } else {
                out.push(line.to_string());
            }
            continue;
        };
        // 没有时间轴的纯文本行：仍清掉逐字标签。
        out.push(krc_strip_angles(line));
        let _ = body;
    }
    out.join("\n")
}

/// 从 KRC 行正文里提取纯文本（丢掉 `<...>` 标签）。
fn krc_text(rest: &str) -> String {
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            // 跳到 '>'
            for n in chars.by_ref() {
                if n == '>' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// 清理夹杂在标准 LRC 行里的 `<...>` 标签。
fn krc_strip_angles(line: &str) -> String {
    if !line.contains('<') {
        return line.trim_end().to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut inside = false;
    for c in line.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.trim_end().to_string()
}

/// 把 `track` 对象转成歌曲（搜索/歌单曲目共用）。无 id 返回 `None`。
pub fn song_from_track(track: &Value) -> Option<Song> {
    let base = track.get("base_info");
    let id = str_of(base.and_then(|b| b.get("id")));
    if id.is_empty() {
        return None;
    }
    let name = {
        let main = str_of(base.and_then(|b| b.get("name")));
        let sub = str_of(base.and_then(|b| b.get("sub_name")));
        if !sub.is_empty() && sub != main {
            format!("{main}（{sub}）")
        } else {
            main
        }
    };
    let duration_ms = u64_of(base.and_then(|b| b.get("duration_ms")));
    let cover = {
        let c = cover_url(track.get("display_info").and_then(|d| d.get("cover_url")));
        if c.is_empty() {
            cover_url(
                track
                    .get("related_info")
                    .and_then(|r| r.get("album_link"))
                    .and_then(|a| a.get("url_cover")),
            )
        } else {
            c
        }
    };
    Some(Song {
        source: KEY_QS.to_string(),
        id,
        name: clean_field(&name),
        singer: clean_field(&artists_of(track)),
        album: clean_field(&str_of(
            track
                .get("related_info")
                .and_then(|r| r.get("album_link"))
                .and_then(|a| a.get("name")),
        )),
        ext: "m4a".to_string(),
        duration_s: if duration_ms > 0 {
            Some((duration_ms / 1000) as u32)
        } else {
            None
        },
        cover,
        download_url: String::new(),
        bitrate: 0,
        size: None,
        lyric: String::new(),
        headers: Vec::new(),
    })
}

/// 歌单曲目对象（`PlaylistTrack`）。
pub fn playlist_track_from_track(track: &Value) -> Option<PlaylistTrack> {
    let song = song_from_track(track)?;
    let (lyric_raw, _) = lyric_raw_of(track);
    Some(PlaylistTrack {
        source: KEY_QS.to_string(),
        id: song.id,
        name: song.name,
        singer: song.singer,
        album: song.album,
        cover: song.cover,
        duration_s: song.duration_s.unwrap_or(0),
        has_lyric: !lyric_raw.trim().is_empty(),
        ext: Some("m4a".to_string()),
    })
}

/// 把 `player_info` 里的明文音频候选挑出来：`(url, bitrate_bps, quality_tag)`。
fn plaintext_video_candidates(video_model_info: &Value) -> Vec<(String, u32, String)> {
    let mut out: Vec<(String, u32, String)> = Vec::new();
    let Some(vm) = video_model_info.get("video_model") else {
        return out;
    };
    let parsed: Value = match vm {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v) => v,
            Err(_) => return out,
        },
        other => other.clone(),
    };
    let Some(list) = parsed.get("video_list").and_then(|v| v.as_array()) else {
        return out;
    };
    for item in list {
        let url = str_of(item.get("main_url"));
        if url.is_empty() {
            continue;
        }
        let enc = item.get("encrypt_info");
        let encrypted = truthy(enc.and_then(|e| e.get("encrypt")))
            || truthy(enc.and_then(|e| e.get("spade_a")))
            || truthy(item.get("PlayAuth"))
            || u64_of(item.get("Encrypt")) > 0;
        if encrypted {
            continue;
        }
        let meta = item.get("video_meta");
        let quality = str_of(meta.and_then(|m| m.get("quality")));
        let mut bitrate = u64_of(meta.and_then(|m| m.get("bitrate"))) as u32;
        if bitrate > 0 && bitrate < 10_000 {
            bitrate *= 1000;
        }
        out.push((url, bitrate, quality));
    }
    out
}

/// 尝试从 `player_info` 直接取明文；返回 `(url, bitrate, quality_tag, is_preview)`。
fn pick_plaintext_from_player_info(player_info: &Value) -> Option<(String, u32, String, bool)> {
    for variant in ["full", "preview"] {
        let Some(vmi) = player_info
            .get(variant)
            .and_then(|p| p.get("video_model_info"))
        else {
            continue;
        };
        let mut candidates = plaintext_video_candidates(vmi);
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by(|a, b| b.1.cmp(&a.1));
        let (url, bitrate, quality) = candidates.remove(0);
        return Some((url, bitrate, quality, variant == "preview"));
    }
    None
}

/// 汽水音乐直连源。
pub struct Qishui {
    client: reqwest::Client,
    device_id: String,
}

impl Default for Qishui {
    fn default() -> Self {
        Qishui::new()
    }
}

impl Qishui {
    pub fn new() -> Self {
        Self::with_policy(crate::http::ProxyMode::Env, "", true)
    }

    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, QS_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        Qishui {
            client,
            device_id: random_device_id(),
        }
    }

    fn timeout(&self, ctx: &Ctx) -> Duration {
        crate::source_timeout(ctx)
    }

    /// 车机公共查询参数。
    fn common_pairs(&self) -> Vec<(&'static str, String)> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let nonce = random_nonce();
        let dev = self.device_id.clone();
        vec![
            ("aid", "765213".to_string()),
            ("app_id", "765213".to_string()),
            ("app_name", "byte_autoservice_lite".to_string()),
            ("version_code", "100010".to_string()),
            ("version_name", "1.0.10".to_string()),
            ("channel", "bydSong".to_string()),
            ("sdk_aid", "753999".to_string()),
            ("caller_name", "luna_open_sdk".to_string()),
            ("sdk_version_code", "100000100".to_string()),
            ("sdk_version_name", "0.0.1".to_string()),
            ("sdk_channel", "Test".to_string()),
            ("vehicle_type", "BYD".to_string()),
            ("device_brand", "BYD".to_string()),
            ("device_type", "BYD".to_string()),
            ("device_platform", "android".to_string()),
            ("resolution", "1920x1080".to_string()),
            ("os_version", "13".to_string()),
            ("ac", "wifi".to_string()),
            ("device_id", dev.clone()),
            ("did", dev.clone()),
            ("iid", dev.clone()),
            ("vehicle_id", format!("qishui-{dev}")),
            ("_timestamp", ts.to_string()),
            ("_nonce", nonce.to_string()),
        ]
    }

    /// 调车机网关：返回响应里的 `data` 对象。
    async fn platform(&self, ctx: &Ctx, path: &str, body: Value) -> Result<Value> {
        let url = format!("{QS_OPEN_BASE}{path}");
        let mut last_err: Option<SourceError> = None;
        for attempt in 0..2 {
            let mut payload = body.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.entry("common_params").or_insert_with(|| json!({}));
            }
            let resp = self
                .client
                .post(&url)
                .query(&self.common_pairs())
                .header(reqwest::header::USER_AGENT, QS_UA)
                .header("access-token", QS_CLIENT_TOKEN)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .timeout(self.timeout(ctx))
                .body(payload.to_string())
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("qs: request {path} failed: {e}")))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(SourceError::api(
                    502,
                    format!("qs: {path} HTTP {}", status.as_u16()),
                ));
            }
            let text = resp.text().await.unwrap_or_default();
            let value: Value = serde_json::from_str(&text)
                .map_err(|e| SourceError::api(502, format!("qs: {path} invalid json: {e}")))?;
            let code = u64_of(value.get("err_no"))
                .max(u64_of(value.get("data").and_then(|d| d.get("error_code"))));
            if code != 0 {
                let msg = str_of(value.get("err_msg"))
                    .chars()
                    .take(120)
                    .collect::<String>();
                let err = if matches!(code, 28001003 | 28001007 | 28001008 | 10007) {
                    SourceError::api(401, format!("qs: {path} auth required ({code}) {msg}"))
                } else {
                    SourceError::api(502, format!("qs: {path} upstream error ({code}) {msg}"))
                };
                // 28001008 = client_token 过期：重试一次。
                if code == 28001008 && attempt == 0 {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
            let data = value.get("data").cloned().unwrap_or(Value::Null);
            return Ok(data);
        }
        Err(last_err.unwrap_or_else(|| SourceError::api(502, format!("qs: {path} failed"))))
    }

    /// 搜索（track / playlist）分页循环，返回 `(items, has_more)`。
    async fn search_raw(
        &self,
        ctx: &Ctx,
        keyword: &str,
        search_type: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<Value>, bool)> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Ok((Vec::new(), false));
        }
        let want = limit.clamp(1, 100);
        let search_id = random_uuid_like();
        let mut cursor = offset;
        let mut items: Vec<Value> = Vec::new();
        let mut more = false;
        let group_id = format!("{search_type}s");
        for _ in 0..40 {
            let body = json!({
                "q": kw,
                "cursor": cursor.to_string(),
                "search_id": search_id,
                "from_search_id": search_id,
                "search_method": "input",
                "search_type": search_type,
                "search_scene": "normal",
                "scene_name": "search",
                "ab_param": "",
                "last_viewed_media": {},
                "common_params": {},
            });
            let data = self.platform(ctx, "/search/", body).await?;
            let groups = data
                .get("result_groups")
                .and_then(|g| g.as_array())
                .cloned()
                .unwrap_or_default();
            let group = groups
                .iter()
                .find(|g| str_of(g.get("id")) == group_id)
                .or_else(|| groups.first());
            let Some(group) = group else { break };
            let batch: Vec<Value> = group
                .get("data")
                .and_then(|d| d.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|row| {
                            row.get("entity")
                                .and_then(|e| e.get(search_type))
                                .filter(|v| v.is_object())
                                .cloned()
                        })
                        .collect()
                })
                .unwrap_or_default();
            let remaining = want.saturating_sub(items.len());
            let take = batch.len().min(remaining);
            items.extend(batch.iter().take(take).cloned());
            more = batch.len() > remaining || truthy(group.get("has_more"));
            if batch.is_empty() || !more || items.len() >= want {
                break;
            }
            let next = u64_of(group.get("next_cursor"));
            if next <= cursor as u64 {
                break;
            }
            cursor = next as usize;
        }
        let has_more = more && !items.is_empty();
        Ok((items, has_more))
    }

    /// 歌单详情（游标翻页拉取全部曲目）。
    async fn playlist_detail(&self, ctx: &Ctx, id: &str) -> Result<(Value, Vec<Value>, bool)> {
        let pid = id.trim();
        if pid.is_empty() {
            return Err(SourceError::validation("qs: missing playlist id"));
        }
        let mut cursor = "0".to_string();
        let mut seen: Vec<String> = Vec::new();
        let mut playlist: Option<Value> = None;
        let mut entities: Vec<Value> = Vec::new();
        let mut more = false;
        for page in 0..PLAYLIST_MAX_PAGES {
            if seen.iter().any(|c| c == &cursor) {
                break;
            }
            seen.push(cursor.clone());
            let body = json!({
                "playlist_id": pid,
                "owner_id": "",
                "count": PLAYLIST_PAGE,
                "cursor": cursor,
                "type": Value::Null,
                "common_params": {},
            });
            let data = self.platform(ctx, "/playlist/detail/", body).await?;
            if playlist.is_none() {
                playlist = data.get("playlist").cloned();
            }
            let batch = data
                .get("media_entities")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            let empty = batch.is_empty();
            entities.extend(batch);
            more = truthy(data.get("has_more"));
            let next = str_of(data.get("next_cursor"));
            if !more || next.is_empty() || next == cursor || page + 1 == PLAYLIST_MAX_PAGES {
                more = more && !empty && page + 1 != PLAYLIST_MAX_PAGES;
                break;
            }
            cursor = next;
        }
        let playlist = playlist.ok_or_else(|| SourceError::not_found("qs: playlist not found"))?;
        Ok((playlist, entities, more))
    }
}

fn random_device_id() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let n: u64 = rng.gen_range(1_000_000_000_000_000_000u64..9_000_000_000_000_000_000u64);
    n.to_string()
}

fn random_nonce() -> u16 {
    use rand::Rng;
    rand::thread_rng().gen_range(0..=u16::MAX)
}

fn random_uuid_like() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let b: [u8; 16] = rng.gen();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-4{:01x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6] & 0x0f, b[7], (b[8] & 0x3f) | 0x80, b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// 播放档位：汽水的 `standard/high/lossless/hires`。
fn rank_quality(tag: &str) -> i32 {
    match tag {
        "standard" => 0,
        "high" => 1,
        "lossless" => 2,
        "hires" => 3,
        _ => 0,
    }
}

impl Source for Qishui {
    fn key(&self) -> &'static str {
        KEY_QS
    }

    fn label(&self) -> &'static str {
        "汽水音乐"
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
            if limit == 0 {
                return Ok(Vec::new());
            }
            let (items, _) = self
                .search_raw(ctx, keyword, "track", limit, offset)
                .await?;
            Ok(items.iter().filter_map(song_from_track).collect())
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: ResolveRequest<'a>,
    ) -> crate::BoxFut<'a, Result<Song>> {
        Box::pin(async move {
            let id = req.id.trim();
            if id.is_empty() {
                return Err(SourceError::validation("qs: missing track id"));
            }
            // 1. 详情（歌名/歌手/时长/歌词）
            let mget = self
                .platform(
                    ctx,
                    "/media/mget/",
                    json!({ "media_list": [{ "id": id, "type": "track" }], "card_context": {}, "common_params": {} }),
                )
                .await?;
            let entity = mget
                .get("media_list")
                .and_then(|m| m.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find_map(|row| row.get("track_entity").cloned())
                        .or_else(|| arr.first().cloned())
                });
            let mut song = entity
                .as_ref()
                .and_then(song_from_track)
                .unwrap_or_else(|| Song {
                    source: KEY_QS.to_string(),
                    id: id.to_string(),
                    name: String::new(),
                    singer: String::new(),
                    album: String::new(),
                    ext: "m4a".to_string(),
                    ..Default::default()
                });
            if !req.name.trim().is_empty() {
                song.name = req.name.to_string();
            }
            if !req.singer.trim().is_empty() {
                song.singer = req.singer.to_string();
            }
            if !req.album.trim().is_empty() {
                song.album = req.album.to_string();
            }
            // 2. 用歌名+歌手搜一次，拿到带 player_info 的同 id 曲目
            let kw = squeeze_ws(&format!("{} {}", song.name, song.singer));
            let mut plain: Option<(String, u32, String, bool)> = None;
            if !kw.trim().is_empty() {
                if let Ok((rows, _)) = self.search_raw(ctx, &kw, "track", 10, 0).await {
                    let mut exact: Option<&Value> = None;
                    let mut any: Option<&Value> = None;
                    for row in &rows {
                        let rid = str_of(row.pointer("/base_info/id"));
                        if rid == id {
                            exact = Some(row);
                            break;
                        }
                        if any.is_none() && row.get("player_info").is_some() {
                            any = Some(row);
                        }
                    }
                    let chosen = exact.or(any);
                    if let Some(track) = chosen {
                        if let Some(pi) = track.get("player_info") {
                            plain = pick_plaintext_from_player_info(pi);
                        }
                        // 用搜索到的曲目补齐封面（mget 无 player_info，但封面通常有）。
                        if song.cover.is_empty() {
                            song.cover = song_from_track(track)
                                .map(|s| s.cover)
                                .unwrap_or_default();
                        }
                    }
                }
            }
            // 3. 明文判断
            match plain {
                Some((url, bitrate, quality_tag, is_preview)) => {
                    let _ = rank_quality(&quality_tag);
                    let _ = is_preview;
                    song.download_url = url;
                    song.bitrate = bitrate;
                    song.ext = "m4a".to_string();
                    Ok(song)
                }
                None => Err(SourceError::unsupported(
                    "qs: 汽水音乐匿名仅返回加密音频，暂不支持直接播放",
                )),
            }
        })
    }

    fn lyric_by_id_full<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
    ) -> crate::BoxFut<'a, Result<crate::LyricText>> {
        Box::pin(async move {
            let id = id.trim();
            if id.is_empty() {
                return Ok(Default::default());
            }
            let mget = self
                .platform(
                    ctx,
                    "/media/mget/",
                    json!({ "media_list": [{ "id": id, "type": "track" }], "card_context": {}, "common_params": {} }),
                )
                .await?;
            let Some(entity) = mget
                .get("media_list")
                .and_then(|m| m.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find_map(|row| row.get("track_entity").cloned())
                        .or_else(|| arr.first().cloned())
                })
            else {
                return Ok(Default::default());
            };
            let (content, kind) = lyric_raw_of(&entity);
            if content.trim().is_empty() {
                return Ok(Default::default());
            }
            let lyric = if kind.eq_ignore_ascii_case("krc") || content.contains('<') {
                krc_to_lrc(&content)
            } else {
                content
            };
            Ok(crate::LyricText {
                lyric,
                trans: String::new(),
            })
        })
    }

    fn lyric_by_id<'a>(&'a self, ctx: &'a Ctx, id: &'a str) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            Ok(self.lyric_by_id_full(ctx, id).await?.lyric)
        })
    }

    fn lyric<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!("{} {}", clean_field(name), clean_field(singer)));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let Ok((items, _)) = self.search_raw(ctx, &kw, "track", 1, 0).await else {
                return Ok(String::new());
            };
            let Some(first) = items.first() else {
                return Ok(String::new());
            };
            let id = str_of(first.pointer("/base_info/id"));
            if id.is_empty() {
                return Ok(String::new());
            }
            Ok(self.lyric_by_id_full(ctx, &id).await?.lyric)
        })
    }

    fn cover<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!("{} {}", clean_field(name), clean_field(singer)));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let Ok((items, _)) = self.search_raw(ctx, &kw, "track", 3, 0).await else {
                return Ok(String::new());
            };
            let cover = items
                .iter()
                .filter_map(song_from_track)
                .map(|s| s.cover)
                .find(|c| !c.is_empty())
                .unwrap_or_default();
            Ok(cover)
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
                return Err(SourceError::validation("qs: missing playlist search keyword"));
            }
            let (items, has_more) = self
                .search_raw(ctx, &kw, "playlist", limit.clamp(1, 100), 0)
                .await?;
            let mut out: Vec<PlaylistItem> = Vec::new();
            for pl in &items {
                let base = pl.get("base_info");
                let id = str_of(base.and_then(|b| b.get("id")));
                if id.is_empty() {
                    continue;
                }
                let track_count = {
                    let cnt = u64_of(pl.pointer("/resource_cnt/track_cnt"));
                    if cnt > 0 {
                        cnt
                    } else {
                        u64_of(pl.pointer("/resource_cnt/media_count"))
                    }
                };
                let owner = pl.get("relation_info").and_then(|r| r.get("owner"));
                out.push(PlaylistItem {
                    id,
                    name: clean_field(&str_of(base.and_then(|b| b.get("title")))),
                    cover: cover_url(pl.get("display_info").and_then(|d| d.get("url_cover"))),
                    track_count,
                    count: Some(track_count),
                    creator: clean_field(&str_of(owner.and_then(|o| o.get("nickname")))),
                    play_count: {
                        let n = u64_of(pl.pointer("/stats/count_played"));
                        if n > 0 {
                            Some(n)
                        } else {
                            None
                        }
                    },
                });
            }
            let count = out.len();
            let total = if has_more {
                None
            } else {
                Some(count as u64)
            };
            Ok(PlaylistSearch {
                items: out,
                count,
                total,
                keyword: kw,
            })
        })
    }

    fn playlist<'a>(&'a self, ctx: &'a Ctx, id: &'a str) -> crate::BoxFut<'a, Result<Playlist>> {
        Box::pin(async move {
            let (pl, entities, _) = self.playlist_detail(ctx, id).await?;
            let base = pl.get("base_info");
            let owner = pl.get("relation_info").and_then(|r| r.get("owner"));
            let tracks: Vec<PlaylistTrack> = entities
                .iter()
                .filter_map(|row| {
                    row.get("track_entity")
                        .and_then(playlist_track_from_track)
                        .or_else(|| playlist_track_from_track(row))
                })
                .collect();
            let total = {
                let cnt = u64_of(pl.pointer("/resource_cnt/track_cnt"));
                if cnt > 0 {
                    cnt
                } else {
                    tracks.len() as u64
                }
            }
            .max(tracks.len() as u64);
            let creator_avatar = {
                let medium = cover_url(owner.and_then(|o| o.get("medium_avatar_url")));
                if medium.is_empty() {
                    cover_url(owner.and_then(|o| o.get("thumb_avatar_url")))
                } else {
                    medium
                }
            };
            Ok(Playlist {
                name: clean_field(&str_of(base.and_then(|b| b.get("title")))),
                cover: cover_url(pl.get("display_info").and_then(|d| d.get("url_cover"))),
                count: tracks.len(),
                tracks,
                total: Some(total),
                creator_nickname: clean_field(&str_of(owner.and_then(|o| o.get("nickname")))),
                creator_avatar,
                creator_id: str_of(owner.and_then(|o| o.get("id"))),
            })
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
            let pl = self.playlist(ctx, id).await?;
            let limit = limit.clamp(1, 500);
            let total = pl.total.unwrap_or(pl.tracks.len() as u64).max(pl.tracks.len() as u64);
            let start = offset.min(pl.tracks.len());
            let end = start.saturating_add(limit).min(pl.tracks.len());
            let items = pl.tracks[start..end].to_vec();
            Ok(PlaylistTracksPage {
                source: KEY_QS.to_string(),
                id: id.trim().to_string(),
                name: pl.name,
                cover: pl.cover,
                items,
                total,
                limit,
                offset,
                has_more: (end as u64) < total,
                creator_nickname: pl.creator_nickname,
                creator_avatar: pl.creator_avatar,
                creator_id: pl.creator_id,
            })
        })
    }

    fn search_users<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _keyword: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> crate::BoxFut<'a, Result<UserSearchPage>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "qs: 汽水音乐用户搜索需要登录，暂不支持",
            ))
        })
    }

    fn user_playlists<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _uid: &'a str,
        _limit: usize,
        _offset: usize,
    ) -> crate::BoxFut<'a, Result<UserPlaylistPage>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "qs: 汽水音乐用户空间需要登录，暂不支持",
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_url_joins_prefix_and_appends_template() {
        let v = json!({
            "uri": "tos-cn-v-2774c002/abc",
            "urls": ["https://p3-luna.douyinpic.com/img/"],
            "template_prefix": "tplv-b829550vbb"
        });
        assert_eq!(
            cover_url(Some(&v)),
            "https://p3-luna.douyinpic.com/img/tos-cn-v-2774c002/abc~tplv-b829550vbb-crop-center:500:500.jpg"
        );
        let has_q = json!({ "uri": "x~tplv-1.jpg", "urls": ["https://a/"] });
        assert_eq!(cover_url(Some(&has_q)), "https://a/x~tplv-1.jpg");
        assert_eq!(cover_url(None), "");
    }

    #[test]
    fn krc_to_lrc_strips_char_tags_and_keeps_timestamps() {
        let krc = "[16389,3639]<0,421,0>雨<960,421,0>下<1480,331,0>了\n[20029,3839]<0,331,0>你<331,140,0>走";
        let lrc = krc_to_lrc(krc);
        let lines: Vec<&str> = lrc.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "[00:16.38]雨下了");
        assert_eq!(lines[1], "[00:20.02]你走");
    }

    #[test]
    fn krc_to_lrc_passes_standard_lrc_through() {
        let lrc = "[00:12.34]hello\n[00:15.00]world";
        assert_eq!(krc_to_lrc(lrc), lrc);
    }

    #[test]
    fn song_from_track_maps_fields() {
        let track = json!({
            "base_info": { "id": "7711446756395255843", "name": "晴天", "duration_ms": 172920 },
            "related_info": {
                "album_link": { "name": "专辑A" },
                "artist_links": [ { "name": "周杰伦" }, { "name": "方文山" }, { "name": "周杰伦" } ]
            },
            "display_info": {
                "cover_url": { "uri": "c1", "urls": ["https://p3/"] },
                "lyric_info": { "lyric_entity": { "content": "[1,2]<0,1,0>词", "type": "krc" } }
            }
        });
        let song = song_from_track(&track).unwrap();
        assert_eq!(song.source, "qs");
        assert_eq!(song.id, "7711446756395255843");
        assert_eq!(song.name, "晴天");
        assert_eq!(song.singer, "周杰伦 / 方文山");
        assert_eq!(song.album, "专辑A");
        assert_eq!(song.duration_s, Some(172));
        assert!(song.cover.contains("https://p3/c1"));
        assert!(song.download_url.is_empty());
    }

    #[test]
    fn plaintext_player_info_skips_encrypted_entries() {
        let pi = json!({
            "full": {
                "video_model_info": {
                    "video_model": {
                        "video_list": [
                            { "main_url": "https://enc/1", "video_meta": { "quality": "higher", "bitrate": 132 }, "encrypt_info": { "encrypt": true, "spade_a": "x" } },
                            { "main_url": "https://plain/2", "video_meta": { "quality": "medium", "bitrate": 68 }, "encrypt_info": {} }
                        ]
                    }
                }
            }
        });
        let picked = pick_plaintext_from_player_info(&pi).unwrap();
        assert_eq!(picked.0, "https://plain/2");
        assert_eq!(picked.1, 68_000);
        assert_eq!(picked.2, "medium");
        assert!(!picked.3);
    }

    #[test]
    fn plaintext_player_info_handles_string_video_model() {
        let vm = json!({ "video_list": [ { "main_url": "https://plain/1" } ] }).to_string();
        let pi = json!({ "preview": { "video_model_info": { "video_model": vm } } });
        let picked = pick_plaintext_from_player_info(&pi).unwrap();
        assert_eq!(picked.0, "https://plain/1");
        assert!(picked.3);
    }

    #[test]
    fn plaintext_player_info_returns_none_when_all_encrypted() {
        let pi = json!({
            "full": { "video_model_info": { "video_model": { "video_list": [ { "main_url": "https://e/1", "encrypt_info": { "encrypt": true } } ] } } }
        });
        assert!(pick_plaintext_from_player_info(&pi).is_none());
    }

    /// 真实网络探针（默认不跑）：
    /// `$env:TINGYU_NET_TESTS=1; cargo test -p tingyu-sources --lib qs::tests::live_qs_probe -- --nocapture`
    #[tokio::test]
    async fn live_qs_probe() {
        if std::env::var("TINGYU_NET_TESTS").as_deref() != Ok("1") {
            eprintln!("skip: TINGYU_NET_TESTS != 1");
            return;
        }
        let ctx = crate::Ctx::new(crate::Config::default()).expect("ctx");
        let src = Qishui::new();
        // 1) 搜歌
        let songs = src.search(&ctx, "晴天 周杰伦", 5).await.expect("qs search");
        eprintln!(
            "qs.search songs={} first={:?}",
            songs.len(),
            songs
                .first()
                .map(|s| (s.id.clone(), s.name.clone(), s.singer.clone(), s.duration_s, s.cover.clone()))
        );
        assert!(!songs.is_empty(), "qs 搜索应返回歌曲");
        // 2) 搜歌单
        let pls = src
            .playlist_search(&ctx, "周杰伦", 5)
            .await
            .expect("qs playlist_search");
        eprintln!(
            "qs.playlist_search count={} first={:?}",
            pls.items.len(),
            pls.items
                .first()
                .map(|p| (p.id.clone(), p.name.clone(), p.track_count, p.creator.clone(), p.cover.clone()))
        );
        assert!(!pls.items.is_empty(), "qs 歌单搜索应返回歌单");
        // 3) 歌单详情
        let pid = pls.items[0].id.clone();
        let pl = src.playlist(&ctx, &pid).await.expect("qs playlist");
        eprintln!(
            "qs.playlist id={} name={:?} count={} total={:?} creator={:?} first_track={:?}",
            pid,
            pl.name,
            pl.count,
            pl.total,
            pl.creator_nickname,
            pl.tracks
                .first()
                .map(|t| (t.id.clone(), t.name.clone(), t.singer.clone(), t.has_lyric))
        );
        assert!(pl.count > 0, "歌单详情应有曲目");
        // 4) 歌词（KRC→LRC）
        if let Some(track) = pl.tracks.iter().find(|t| t.has_lyric).or(pl.tracks.first()) {
            let lt = src
                .lyric_by_id_full(&ctx, &track.id)
                .await
                .expect("qs lyric");
            eprintln!(
                "qs.lyric track={} lines={} sample={:?}",
                track.name,
                lt.lyric.lines().count(),
                lt.lyric.lines().take(3).collect::<Vec<_>>()
            );
            // 5) 匿名取链：预期 Unsupported（加密音频）
            let r = src
                .resolve(
                    &ctx,
                    ResolveRequest {
                        id: &track.id,
                        name: &track.name,
                        singer: &track.singer,
                        album: "",
                        quality: crate::quality::Quality::Auto,
                    },
                )
                .await;
            eprintln!(
                "qs.resolve track={} => {}",
                track.name,
                match &r {
                    Ok(s) => format!("OK url={} bitrate={}", s.download_url, s.bitrate),
                    Err(e) => format!("ERR {e}"),
                }
            );
        }
    }
}
