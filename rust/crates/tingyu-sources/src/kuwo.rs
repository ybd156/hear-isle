//! 酷我直连。
//!
//! 对齐 Python 版 `_kuwo_*`（service.py 498-800、2892-2979）：
//!
//! - 搜索优先走 `www.kuwo.cn/api/www/search/searchMusicBykeyWord`（要 `kw_token`
//!   cookie + `csrf` 头），失败/被风控就回落到老接口 `search.kuwo.cn/r.s`；
//!   老接口返回**单引号伪 JSON**，需要宽松解析。
//! - 直链靠 `antiserver.kuwo.cn/anti.s`：302 取 `Location`，200 则从响应体里
//!   抠出第一个 http(s) 地址。
//! - 酷我是国内站，所有请求**显式绕过代理**（Python `_KUWO_NO_PROXY`）。
//! - www 接口不可用时冷却 `KUWO_WWW_COOLDOWN` 秒，避免每次搜索白等。
//!
//! 预算：`KUWO_DIRECT_BUDGET` 总预算，`KUWO_WWW_BUDGET` 给 www 的子预算；
//! 换直链超出预算的行留空，不让整次搜索卡在 anti.s 上。

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::cache::ProbeEntry;
use crate::quality::Quality;
use crate::{
    clean_field, squeeze_ws, url_encode, Ctx, Playlist, PlaylistItem, PlaylistSearch,
    PlaylistTrack, ResolveRequest, Result, Song, Source, SourceError, PREVIEW_UA,
};

pub const SEARCH_OLD: &str = "http://search.kuwo.cn/r.s";
pub const SEARCH_WWW: &str = "https://www.kuwo.cn/api/www/search/searchMusicBykeyWord";
pub const ANTI: &str = "http://antiserver.kuwo.cn/anti.s";
pub const COVER_BASE: &str = "http://img3.kuwo.cn/star/albumcover/";
/// 部分 KTV/翻唱/单曲行没有专辑封面，但旧搜索仍会给出歌手图。
pub const ARTIST_COVER_BASE: &str = "http://img3.kuwo.cn/star/starheads/";
pub const PLAYLIST_SEARCH: &str = "http://search.kuwo.cn/r.s";
pub const PLAYLIST_DETAIL: &str = "http://nplserver.kuwo.cn/pl.svc";
pub const HOME: &str = "http://www.kuwo.cn/";
/// 歌曲搜索单页上限（www 接口 `rn` 与老接口 `rn` 实测均可到 100）。
pub const SEARCH_MAX_LIMIT: usize = 100;
/// 酷我移动端歌词接口：`?musicId=<rid>` 直接回 `data.lrclist`（lineLyric + time 秒）。
pub const LYRIC_MOBILE_API: &str = "https://m.kuwo.cn/newh5/singles/songinfoandlrc";

/// 搜索命中行（Python 的 row dict）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KuwoRow {
    pub rid: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub duration_s: u32,
    pub cover: String,
    pub pay: String,
}

// --------------------------------------------------------------------------
// 文本工具
// --------------------------------------------------------------------------

/// `_kuwo_int`：宽松转整数。
pub fn kuwo_int(value: &Value, default: i64) -> i64 {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(default),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return default;
            }
            t.parse::<i64>()
                .ok()
                .or_else(|| t.parse::<f64>().ok().map(|f| f as i64))
                .unwrap_or(default)
        }
        Value::Bool(b) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => default,
    }
}

/// 任意层反斜杠 + `uXXXX` 还原（酷我把 `&` 转义成了 `\\u0026`，实测能到四层）。
pub fn unescape_u_sequences(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\\' {
            // 数一下连续反斜杠
            let mut j = i;
            while j < chars.len() && chars[j] == '\\' {
                j += 1;
            }
            // 反斜杠后是否紧跟 u + 4 位 hex
            if j + 4 < chars.len() + 1
                && j < chars.len()
                && chars[j] == 'u'
                && j + 4 < chars.len()
                && chars[j + 1..=j + 4].iter().all(|c| c.is_ascii_hexdigit())
            {
                let hex: String = chars[j + 1..=j + 4].iter().collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                        i = j + 5;
                        continue;
                    }
                }
            }
            // 普通反斜杠：原样保留
            out.push(chars[i]);
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// HTML 实体还原（`&amp;` `&nbsp;` `&#39;` `&#x27;` 等常用项）。
pub fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some(end) = chars[i..].iter().position(|c| *c == ';').map(|p| i + p) {
                if end - i <= 10 {
                    let entity: String = chars[i + 1..end].iter().collect();
                    let decoded = match entity.as_str() {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" | "#39" => Some('\''),
                        "nbsp" => Some(' '),
                        _ => {
                            if let Some(rest) = entity.strip_prefix('#') {
                                let code = if let Some(hex) = rest.strip_prefix('x') {
                                    u32::from_str_radix(hex, 16).ok()
                                } else {
                                    rest.parse::<u32>().ok()
                                };
                                code.and_then(char::from_u32)
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(ch) = decoded {
                        out.push(ch);
                        i = end + 1;
                        continue;
                    }
                }
            }
            out.push('&');
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `_kuwo_clean_text`：反转义 → HTML 实体 → `\xa0` → 压缩空白。
pub fn clean_text(value: &Value) -> String {
    let raw = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let text = unescape_u_sequences(&raw);
    let text = html_unescape(&text).replace('\u{a0}', " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// --------------------------------------------------------------------------
// 伪 JSON 解析
// --------------------------------------------------------------------------

struct Pseudo<'a> {
    chars: Vec<char>,
    pos: usize,
    _src: &'a str,
}

/// 解析酷我老接口的单引号伪 JSON（等价 `ast.literal_eval` 的宽松子集）。
///
/// 支持：`{...}` / `[...]` / `'...'` / `"..."` / 整数 / 浮点 / `True` `False`
/// `None` / 裸标识符（当字符串，容忍未加引号的键）。
pub fn parse_pseudo_json(text: &str) -> Result<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let mut p = Pseudo {
        chars: trimmed.chars().collect(),
        pos: 0,
        _src: text,
    };
    let value = p
        .parse_value()
        .map_err(|e| SourceError::parse(format!("kuwo pseudo-json unparsable: {e}")))?;
    p.skip_ws();
    // 尾部残留内容不算错（有的响应带分号或注释尾巴）。
    Ok(value)
}

impl<'a> Pseudo<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> std::result::Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('\'') | Some('"') => Ok(Value::String(self.parse_string()?)),
            Some(c) if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' => self.parse_number(),
            Some(_) => self.parse_word(),
            None => Err("unexpected end of input".to_string()),
        }
    }

    fn parse_object(&mut self) -> std::result::Result<Value, String> {
        self.next(); // {
        let mut map = serde_json::Map::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some('}') => {
                    self.next();
                    return Ok(Value::Object(map));
                }
                None => return Err("unterminated object".to_string()),
                _ => {}
            }
            // key：带引号或裸词
            let key = match self.peek() {
                Some('\'') | Some('"') => self.parse_string()?,
                _ => self.parse_bare_key()?,
            };
            self.skip_ws();
            if self.peek() == Some(':') {
                self.next();
            }
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.next();
                }
                Some('}') => {
                    self.next();
                    return Ok(Value::Object(map));
                }
                None => return Err("unterminated object".to_string()),
                Some(c) => return Err(format!("unexpected char {c:?} in object")),
            }
        }
    }

    fn parse_array(&mut self) -> std::result::Result<Value, String> {
        self.next(); // [
        let mut list = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some(']') => {
                    self.next();
                    return Ok(Value::Array(list));
                }
                None => return Err("unterminated array".to_string()),
                _ => {}
            }
            list.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.next();
                }
                Some(']') => {
                    self.next();
                    return Ok(Value::Array(list));
                }
                None => return Err("unterminated array".to_string()),
                Some(c) => return Err(format!("unexpected char {c:?} in array")),
            }
        }
    }

    fn parse_string(&mut self) -> std::result::Result<String, String> {
        let quote = self.next().ok_or("expected quote")?;
        let mut out = String::new();
        loop {
            let c = self.next().ok_or("unterminated string")?;
            if c == quote {
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let esc = self.next().ok_or("unterminated escape")?;
            match esc {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '\'' => out.push('\''),
                '"' => out.push('"'),
                '/' => out.push('/'),
                'u' => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        hex.push(self.next().ok_or("bad \\u escape")?);
                    }
                    let code =
                        u32::from_str_radix(&hex, 16).map_err(|e| format!("bad \\u escape: {e}"))?;
                    out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                }
                other => out.push(other),
            }
        }
    }

    fn parse_number(&mut self) -> std::result::Result<Value, String> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw: String = self.chars[start..self.pos].iter().collect();
        if let Ok(i) = raw.parse::<i64>() {
            return Ok(Value::Number(i.into()));
        }
        if let Ok(f) = raw.parse::<f64>() {
            if let Some(n) = serde_json::Number::from_f64(f) {
                return Ok(Value::Number(n));
            }
        }
        Err(format!("bad number {raw:?}"))
    }

    fn parse_bare_key(&mut self) -> std::result::Result<String, String> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '$' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if start == self.pos {
            return Err("expected key".to_string());
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn parse_word(&mut self) -> std::result::Result<Value, String> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if start == self.pos {
            return Err(format!("unexpected char {:?}", self.peek()));
        }
        let word: String = self.chars[start..self.pos].iter().collect();
        Ok(match word.to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "none" | "null" | "nan" => Value::Null,
            _ => Value::String(word),
        })
    }
}

/// 从文本里抠出第一个 http(s) 地址（`_kuwo_direct_url` 用）。
pub fn extract_http_url(text: &str) -> Option<String> {
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest: String = bytes[i..].iter().take(8).collect();
        let lower = rest.to_ascii_lowercase();
        let skip = if lower.starts_with("https://") {
            8
        } else if lower.starts_with("http://") {
            7
        } else {
            i += 1;
            continue;
        };
        let scheme: String = bytes[i..(i + skip).min(bytes.len())].iter().collect();
        let mut j = i + skip;
        let mut url = String::new();
        while j < bytes.len() {
            let c = bytes[j];
            if c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '\\') {
                break;
            }
            url.push(c);
            j += 1;
        }
        if !url.is_empty() {
            return Some(format!("{scheme}{url}"));
        }
        i += skip;
    }
    None
}

// --------------------------------------------------------------------------
// 行映射
// --------------------------------------------------------------------------

fn get_str(item: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(v) = item.get(*key) {
            let s = clean_text(v);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn get_int(item: &serde_json::Map<String, Value>, keys: &[&str]) -> u32 {
    for key in keys {
        if let Some(v) = item.get(*key) {
            let n = kuwo_int(v, 0);
            if n > 0 {
                return n as u32;
            }
        }
    }
    0
}

/// `_kuwo_cover_of`：优先绝对地址，`web_albumpic_short` / `web_artistpic_short`
/// 是相对路径；没有专辑封面时退回歌手图，避免整行落到统一的占位图。
pub fn cover_of(item: &serde_json::Map<String, Value>) -> String {
    for key in ["albumpic", "pic", "web_albumpic_short", "web_artistpic_short"] {
        let value = item
            .get(key)
            .map(clean_text)
            .unwrap_or_default();
        if value.is_empty() {
            continue;
        }
        if value.starts_with("http") {
            return value;
        }
        if key == "web_albumpic_short" || key == "web_artistpic_short" {
            let base = if key == "web_artistpic_short" {
                ARTIST_COVER_BASE
            } else {
                COVER_BASE
            };
            return format!("{base}{}", value.trim_start_matches('/'));
        }
    }
    String::new()
}

fn strip_music_prefix(raw: &str) -> String {
    raw.trim().trim_start_matches("MUSIC_").trim().to_string()
}

/// `_kuwo_rows_from_old`：老接口 `abslist[]`。
pub fn rows_from_old(data: &Value) -> Vec<KuwoRow> {
    let list = data
        .get("abslist")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for item in list {
        let Some(obj) = item.as_object() else { continue };
        let rid = strip_music_prefix(&get_str(obj, &["MUSICRID", "DC_TARGETID", "MKVRID"]));
        let name = get_str(obj, &["SONGNAME", "NAME"]);
        if rid.is_empty() || name.is_empty() {
            continue;
        }
        rows.push(KuwoRow {
            rid,
            name,
            singer: get_str(obj, &["ARTIST"]),
            album: get_str(obj, &["ALBUM"]),
            duration_s: get_int(obj, &["DURATION"]),
            cover: cover_of(obj),
            pay: {
                let pay = get_str(obj, &["PAY"]);
                if pay.is_empty() {
                    "0".to_string()
                } else {
                    pay
                }
            },
        });
    }
    rows
}

/// `_kuwo_rows_from_www`：`{"data": {"list": [...]}}`。
pub fn rows_from_www(data: &Value) -> Vec<KuwoRow> {
    let list = data
        .get("data")
        .and_then(|d| d.get("list"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for item in list {
        let Some(obj) = item.as_object() else { continue };
        let rid = strip_music_prefix(&get_str(obj, &["rid", "musicrid", "MUSICRID"]));
        let name = get_str(obj, &["name", "songName", "SONGNAME"]);
        if rid.is_empty() || name.is_empty() {
            continue;
        }
        rows.push(KuwoRow {
            rid,
            name,
            singer: get_str(obj, &["artist", "ARTIST"]),
            album: get_str(obj, &["album", "ALBUM"]),
            duration_s: get_int(obj, &["duration", "DURATION"]),
            cover: cover_of(obj),
            pay: {
                let pay = get_str(obj, &["pay", "PAY"]);
                if pay.is_empty() {
                    "0".to_string()
                } else {
                    pay
                }
            },
        });
    }
    rows
}

fn headers() -> Vec<(String, String)> {
    vec![
        ("User-Agent".to_string(), PREVIEW_UA.to_string()),
        ("Referer".to_string(), HOME.to_string()),
        ("Accept".to_string(), "*/*".to_string()),
    ]
}

/// 行 → [`Song`]（`_kuwo_song_from_row`）。
pub fn song_from_row(row: &KuwoRow, download_url: &str) -> Song {
    Song {
        source: crate::KEY_KW.to_string(),
        id: row.rid.clone(),
        name: row.name.clone(),
        singer: row.singer.clone(),
        album: row.album.clone(),
        ext: "mp3".to_string(),
        duration_s: if row.duration_s > 0 {
            Some(row.duration_s)
        } else {
            None
        },
        cover: row.cover.clone(),
        download_url: download_url.to_string(),
        bitrate: 0,
        size: None,
        lyric: String::new(),
        headers: headers(),
    }
}

// --------------------------------------------------------------------------
// 实现
// --------------------------------------------------------------------------

pub struct Kuwo {
    /// 显式 no_proxy 的客户端（酷我是国内站）。
    client: reqwest::Client,
}

impl Default for Kuwo {
    fn default() -> Self {
        Kuwo::new()
    }
}

impl Kuwo {
    pub fn new() -> Self {
        Self::with_policy(crate::http::ProxyMode::Env, "", true)
    }

    /// 按代理策略构造。酷我是国内站，默认走 `Env`（与 Go 原版一致）；
    /// 若要它跳过代理，配 `PROXY_SOURCES=netease,kg,mg` 把 `kw` 排除在外。
    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, PREVIEW_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        Kuwo { client }
    }

    fn timeout_for(&self, deadline: Instant) -> Duration {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let secs = remaining.as_secs_f64().max(1.0).min(10.0);
        Duration::from_secs_f64(secs)
    }

    /// `_kuwo_old_search`：老接口（伪 JSON）。
    async fn old_search(
        &self,
        ctx: &Ctx,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<KuwoRow>> {
        let deadline = Instant::now() + Duration::from_secs_f64(ctx.cfg.kuwo_direct_budget);
        let rn = limit.clamp(1, SEARCH_MAX_LIMIT);
        let page = offset / rn;
        let skip = offset % rn;
        let resp = self
            .client
            .get(SEARCH_OLD)
            .query(&[
                ("all", keyword.to_string()),
                ("ft", "music".to_string()),
                ("itemset", "web_2013".to_string()),
                ("client", "kt".to_string()),
                ("pn", page.to_string()),
                ("rn", rn.to_string()),
                ("rformat", "json".to_string()),
                ("encoding", "utf8".to_string()),
            ])
            .headers(headers_to_map(&headers()))
            .timeout(self.timeout_for(deadline))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(SourceError::http(format!(
                "kuwo old search status {}",
                resp.status()
            )));
        }
        let text = resp.text().await?;
        let mut rows = rows_from_old(&parse_pseudo_json(&text)?);
        if skip >= rows.len() {
            return Ok(Vec::new());
        }
        rows.drain(..skip);
        rows.truncate(rn);
        Ok(rows)
    }

    /// 按酷我 rid 取歌词：移动端 `songinfoandlrc` → 转成标准 LRC 文本。
    async fn lyric_by_rid(&self, rid: &str) -> Result<String> {
        let rid = rid.trim().trim_start_matches("MUSIC_").trim();
        if rid.is_empty() {
            return Ok(String::new());
        }
        let resp = self
            .client
            .get(LYRIC_MOBILE_API)
            .query(&[("musicId", rid)])
            .headers(headers_to_map(&headers()))
            .timeout(Duration::from_secs(8))
            .send()
            .await;
        let Ok(resp) = resp else { return Ok(String::new()) };
        if !resp.status().is_success() {
            return Ok(String::new());
        }
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(kuwo_lrclist_to_lrc(&data))
    }

    /// `_kuwo_www_search`：先拿 `kw_token` cookie，再带 `csrf` 头请求。
    async fn www_search(
        &self,
        ctx: &Ctx,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Vec<KuwoRow> {
        if ctx.caches.kuwo_www_remaining() > 0.0 {
            return Vec::new();
        }
        let deadline =
            Instant::now() + Duration::from_secs_f64(ctx.cfg.kuwo_www_budget.max(0.5));
        let mut failed = false;
        let mut rows: Vec<KuwoRow> = Vec::new();
        let rn = limit.clamp(1, SEARCH_MAX_LIMIT);
        // www 接口 `pn` 从 1 开始，按 rn 对齐后本地切掉页内偏移。
        let (page, skip) = crate::page_and_skip(rn, offset);

        // 1) 拿 cookie
        let mut token = String::new();
        match self
            .client
            .get(HOME)
            .headers(headers_to_map(&headers()))
            .timeout(self.timeout_for(deadline))
            .send()
            .await
        {
            Ok(resp) => {
                for value in resp.headers().get_all(reqwest::header::SET_COOKIE).iter() {
                    if let Ok(text) = value.to_str() {
                        if let Some(rest) = text.split("kw_token=").nth(1) {
                            token = rest.split(';').next().unwrap_or("").trim().to_string();
                        }
                    }
                }
            }
            Err(_) => failed = true,
        }
        if Instant::now() >= deadline {
            ctx.caches.kuwo_www_mark(ctx.cfg.kuwo_www_cooldown);
            return Vec::new();
        }
        if !token.is_empty() {
            let req = self
                .client
                .get(SEARCH_WWW)
                .query(&[
                    ("key", keyword.to_string()),
                    ("pn", page.to_string()),
                    ("rn", rn.to_string()),
                    ("httpsStatus", "1".to_string()),
                ])
                .header(reqwest::header::USER_AGENT, PREVIEW_UA)
                .header(reqwest::header::REFERER, HOME)
                .header(reqwest::header::ACCEPT, "application/json, text/plain, */*")
                .header("csrf", token.clone())
                .header(reqwest::header::COOKIE, format!("kw_token={token}"))
                .timeout(self.timeout_for(deadline));
            if let Ok(resp) = req.send().await {
                if resp.status().is_success() {
                    match resp.json::<Value>().await {
                        Ok(data) => {
                            rows = rows_from_www(&data);
                            if data.get("success").and_then(|v| v.as_bool()) == Some(false) {
                                failed = true;
                            }
                        }
                        Err(_) => failed = true,
                    }
                } else {
                    failed = true;
                }
            } else {
                failed = true;
            }
        } else if !failed {
            failed = true;
        }
        if failed {
            ctx.caches.kuwo_www_mark(ctx.cfg.kuwo_www_cooldown);
        }
        if skip > 0 {
            if skip >= rows.len() {
                return Vec::new();
            }
            rows.drain(..skip);
        }
        rows.truncate(rn);
        rows
    }

    /// `_kuwo_direct_url`：rid → 直链。
    pub async fn direct_url(&self, _ctx: &Ctx, rid: &str, deadline: Instant) -> String {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let secs = remaining.as_secs_f64().clamp(0.8, 2.5);
        let resp = match self
            .client
            .get(ANTI)
            .query(&[
                ("type", "convert_url".to_string()),
                ("format", "mp3".to_string()),
                ("response", "url".to_string()),
                ("rid", format!("MUSIC_{rid}")),
            ])
            .headers(headers_to_map(&headers()))
            .timeout(Duration::from_secs_f64(secs))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return String::new(),
        };
        let status = resp.status();
        if status.is_redirection() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .trim()
                .to_string();
            return if location.starts_with("http") { location } else { String::new() };
        }
        if status != reqwest::StatusCode::OK {
            return String::new();
        }
        match resp.text().await {
            Ok(text) => extract_http_url(&text).unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// 解析时用：先 anti.s，再按名字回搜。
    pub async fn resolve_url(&self, ctx: &Ctx, req: &ResolveRequest<'_>) -> Result<Song> {
        if req.id.trim().is_empty() {
            return Err(SourceError::api(400, "kuwo: missing rid"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(ctx.cfg.kuwo_direct_budget);
        let url = self.direct_url(ctx, req.id, deadline).await;
        if !url.is_empty() {
            let row = KuwoRow {
                rid: req.id.to_string(),
                name: req.name.to_string(),
                singer: req.singer.to_string(),
                album: req.album.to_string(),
                duration_s: 0,
                cover: String::new(),
                pay: "0".to_string(),
            };
            return Ok(song_from_row(&row, &url));
        }
        // 兜底：按「歌名 + 歌手」回搜，命中 rid 再换一次。
        let keyword = squeeze_ws(&format!("{} {}", req.name, req.singer));
        if keyword.is_empty() {
            return Err(SourceError::not_found("kuwo: no direct url".to_string()));
        }
        let rows = self.old_search(ctx, &keyword, 3, 0).await?;
        if let Some(row) = rows.first() {
            let url = self.direct_url(ctx, &row.rid, deadline).await;
            if !url.is_empty() {
                return Ok(song_from_row(row, &url));
            }
        }
        Err(SourceError::not_found("kuwo: no direct url".to_string()))
    }
}

fn headers_to_map(pairs: &[(String, String)]) -> reqwest::header::HeaderMap {
    let mut map = reqwest::header::HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            map.insert(name, value);
        }
    }
    map
}

/// 把酷我 `songinfoandlrc` 的 `data.lrclist` 转成标准 LRC 文本。
pub fn kuwo_lrclist_to_lrc(v: &Value) -> String {
    let Some(list) = v
        .get("data")
        .and_then(|d| d.get("lrclist"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut rows: Vec<(f64, String)> = Vec::new();
    for it in list {
        let text = it
            .get("lineLyric")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let sec = it
            .get("time")
            .map(|t| match t {
                Value::String(s) => s.trim().parse::<f64>().unwrap_or(-1.0),
                Value::Number(n) => n.as_f64().unwrap_or(-1.0),
                _ => -1.0,
            })
            .unwrap_or(-1.0);
        if sec >= 0.0 && sec.is_finite() && !text.is_empty() {
            rows.push((sec, text));
        }
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = String::new();
    for (sec, text) in rows {
        let m = (sec / 60.0).floor() as i64;
        let s = sec - (m as f64) * 60.0;
        out.push_str(&format!("[{:02}:{:05.2}]{}\n", m, s, text));
    }
    out
}

impl Source for Kuwo {
    fn key(&self) -> &'static str {
        crate::KEY_KW
    }

    fn label(&self) -> &'static str {
        "酷我"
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
            let want = limit.max(1);
            let deadline = Instant::now() + Duration::from_secs_f64(ctx.cfg.kuwo_direct_budget);

            let mut rows = self.www_search(ctx, kw, want, offset).await;
            if rows.is_empty() {
                rows = match self.old_search(ctx, kw, want, offset).await {
                    Ok(rows) => rows,
                    Err(err) => {
                        // 老接口抖动一次就重试（预算还够时），否则交给上层记错。
                        if Instant::now() + Duration::from_millis(1500) >= deadline {
                            return Err(err);
                        }
                        self.old_search(ctx, kw, want, offset).await?
                    }
                };
            }
            rows.truncate(want);
            if rows.is_empty() {
                return Ok(Vec::new());
            }

            // 并发换直链（上限 kuwo_url_workers），超预算的留空。
            let mut urls: Vec<String> = vec![String::new(); rows.len()];
            let workers = ctx.cfg.kuwo_url_workers.max(1).min(rows.len());
            let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(workers));
            let mut handles = Vec::new();
            for (idx, row) in rows.iter().enumerate() {
                let rid = row.rid.clone();
                let sem = semaphore.clone();
                let client = self.client.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = match sem.acquire_owned().await {
                        Ok(p) => p,
                        Err(_) => return (idx, String::new()),
                    };
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.as_secs_f64() <= 0.2 {
                        return (idx, String::new());
                    }
                    let secs = remaining.as_secs_f64().clamp(0.8, 2.5);
                    let rid_param = format!("MUSIC_{rid}");
                    let resp = client
                        .get(ANTI)
                        .query(&[
                            ("type", "convert_url"),
                            ("format", "mp3"),
                            ("response", "url"),
                            ("rid", rid_param.as_str()),
                        ])
                        .headers(headers_to_map(&headers()))
                        .timeout(Duration::from_secs_f64(secs))
                        .send()
                        .await;
                    let Ok(resp) = resp else { return (idx, String::new()) };
                    let status = resp.status();
                    if status.is_redirection() {
                        let loc = resp
                            .headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        return (idx, if loc.starts_with("http") { loc } else { String::new() });
                    }
                    if status != reqwest::StatusCode::OK {
                        return (idx, String::new());
                    }
                    let text = resp.text().await.unwrap_or_default();
                    (idx, extract_http_url(&text).unwrap_or_default())
                }));
            }
            for handle in handles {
                if let Ok((idx, url)) = handle.await {
                    if !url.is_empty() {
                        urls[idx] = url;
                    }
                }
            }
            // 漏掉的串行补一次（anti.s 对并发敏感）。
            for (idx, row) in rows.iter().enumerate() {
                if !urls[idx].is_empty() || Instant::now() + Duration::from_millis(500) >= deadline {
                    continue;
                }
                let url = self.direct_url(ctx, &row.rid, deadline).await;
                if !url.is_empty() {
                    urls[idx] = url;
                }
            }

            Ok(rows
                .iter()
                .enumerate()
                .map(|(idx, row)| song_from_row(row, &urls[idx]))
                .collect())
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: ResolveRequest<'a>,
    ) -> crate::BoxFut<'a, Result<Song>> {
        Box::pin(async move { self.resolve_url(ctx, &req).await })
    }

    fn lyric<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!("{} {}", name.trim(), singer.trim()));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let rows = self.old_search(ctx, &kw, 1, 0).await.unwrap_or_default();
            let Some(row) = rows.first() else {
                return Ok(String::new());
            };
            self.lyric_by_rid(&row.rid).await
        })
    }

    fn lyric_by_id<'a>(
        &'a self,
        _ctx: &'a Ctx,
        id: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move { self.lyric_by_rid(id).await })
    }

    fn comments<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<(Vec<crate::comments::CommentItem>, bool)>> {
        Box::pin(async move {
            crate::comments::fetch_comments(ctx, crate::KEY_KW, id, limit, offset).await
        })
    }

    fn cover<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!("{name} {singer}"));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let rows = self.old_search(ctx, &kw, 3, 0).await.unwrap_or_default();
            Ok(rows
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
            let rn = limit.clamp(1, 50);
            let resp = self
                .client
                .get(PLAYLIST_SEARCH)
                .query(&[
                    ("all", kw.clone()),
                    ("ft", "playlist".to_string()),
                    ("rn", rn.to_string()),
                    ("pn", "0".to_string()),
                    ("rformat", "json".to_string()),
                    ("encoding", "utf8".to_string()),
                ])
                .header(reqwest::header::USER_AGENT, PREVIEW_UA)
                .timeout(crate::source_timeout(ctx))
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("kuwo playlist search failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SourceError::api(
                    502,
                    format!("kuwo playlist search failed: status {}", resp.status()),
                ));
            }
            let text = resp.text().await.unwrap_or_default();
            let data = parse_pseudo_json(&text)
                .map_err(|e| SourceError::api(502, format!("kuwo playlist search failed: {e}")))?;
            if !data.is_object() {
                return Err(SourceError::api(
                    502,
                    "kuwo playlist search failed: 源站返回的不是对象",
                ));
            }
            let mut items = Vec::new();
            for pl in data
                .get("abslist")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
            {
                let Some(obj) = pl.as_object() else { continue };
                let track_count = ["songnum", "total", "musicnum", "songcount", "count"]
                    .iter()
                    .map(|k| obj.get(*k).map(|v| kuwo_int(v, 0)).unwrap_or(0))
                    .find(|n| *n > 0)
                    .unwrap_or(0) as u64;
                items.push(PlaylistItem {
                    id: get_str(obj, &["playlistid", "DC_TARGETID", "id"]),
                    name: get_str(obj, &["name"]),
                    cover: get_str(obj, &["pic", "hts_pic"]),
                    track_count,
                    count: Some(track_count),
                    creator: get_str(obj, &["nickname", "userName"]),
                    play_count: None,
                });
            }
            let total = ["TOTAL", "HIT"]
                .iter()
                .map(|k| data.get(*k).map(|v| kuwo_int(v, 0)).unwrap_or(0))
                .find(|n| *n > 0)
                .unwrap_or(0) as u64;
            Ok(PlaylistSearch {
                count: items.len(),
                items,
                total: Some(total),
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
                return Err(SourceError::api(400, "kuwo: missing playlist id"));
            }
            let page_size = 200usize;
            let mut tracks: Vec<PlaylistTrack> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut title = String::new();
            let mut pl_cover = String::new();
            let mut total = 0u64;
            let mut creator_nickname = String::new();
            let mut creator_avatar = String::new();
            let mut creator_id = String::new();

            let deadline = Instant::now() + crate::source_timeout(ctx).saturating_mul(2);
            for pn in 0..20 {
                let left = deadline.saturating_duration_since(Instant::now());
                if left < Duration::from_millis(50) {
                    break;
                }
                let resp = self
                    .client
                    .get(PLAYLIST_DETAIL)
                    .query(&[
                        ("op", "getlistinfo".to_string()),
                        ("pid", pid.to_string()),
                        ("encode", "utf8".to_string()),
                        ("keyset", "pl2012".to_string()),
                        ("identity", "kuwo".to_string()),
                        ("pcmp4", "1".to_string()),
                        ("vipver", "MUSIC_9.1.0".to_string()),
                        ("pn", pn.to_string()),
                        ("rn", page_size.to_string()),
                    ])
                    .header(reqwest::header::USER_AGENT, PREVIEW_UA)
                    .timeout(left)
                    .send()
                    .await;
                let data: Value = match resp {
                    Ok(r) => {
                        let text = r.text().await.unwrap_or_default();
                        match serde_json::from_str::<Value>(&text) {
                            Ok(v) => v,
                            Err(_) => parse_pseudo_json(&text).unwrap_or(Value::Null),
                        }
                    }
                    Err(err) => {
                        if pn == 0 {
                            return Err(SourceError::api(
                                502,
                                format!("kuwo playlist fetch failed: {err}"),
                            ));
                        }
                        break;
                    }
                };
                if !data.is_object() {
                    break;
                }
                if pn == 0 {
                    title = data
                        .get("title")
                        .map(clean_text)
                        .unwrap_or_default();
                    pl_cover = data.get("pic").map(clean_text).unwrap_or_default();
                    total = data.get("total").map(|v| kuwo_int(v, 0)).unwrap_or(0) as u64;
                    if let Some(obj) = data.as_object() {
                        let (nick, avatar, uid) = playlist_creator_of(obj);
                        creator_nickname = nick;
                        creator_avatar = avatar;
                        creator_id = uid;
                    }
                }
                let before = tracks.len();
                for m in data
                    .get("musiclist")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
                {
                    let Some(obj) = m.as_object() else { continue };
                    let sid = get_str(obj, &["id", "rid", "musicrid"]);
                    if sid.is_empty() || !seen.insert(sid.clone()) {
                        continue;
                    }
                    let cover = {
                        let own = get_str(obj, &["pic", "albumpic", "musicPic"]);
                        if own.is_empty() {
                            pl_cover.clone()
                        } else {
                            own
                        }
                    };
                    tracks.push(PlaylistTrack {
                        source: crate::KEY_KW.to_string(),
                        id: sid,
                        name: get_str(obj, &["name"]),
                        singer: get_str(obj, &["artist"]),
                        album: get_str(obj, &["album"]),
                        cover,
                        duration_s: obj
                            .get("duration")
                            .map(|v| kuwo_int(v, 0).max(0) as u32)
                            .unwrap_or(0),
                        has_lyric: true,
                        ext: Some("mp3".to_string()),
                    });
                }
                if tracks.len() == before || (total > 0 && tracks.len() as u64 >= total) {
                    break;
                }
            }
            let cap = ctx.cfg.playlist_max_tracks;
            if tracks.len() > cap {
                tracks.truncate(cap);
            }
            Ok(Playlist {
                name: title,
                cover: pl_cover,
                count: tracks.len(),
                tracks,
                total: Some(total),
                creator_nickname,
                creator_avatar,
                creator_id,
            })
        })
    }
}

/// 从酷我歌单详情对象取创建者 `(nickname, avatar, uid)`：
/// 有则取、没有就留空（绝不用歌单封面/首曲封面冒充），头像 `http://` → `https://`。
pub fn playlist_creator_of(obj: &serde_json::Map<String, Value>) -> (String, String, String) {
    let nickname = get_str(obj, &["nickname", "userName", "uname", "creator", "username"]);
    let avatar = crate::comments::https_url(&get_str(
        obj,
        &["userpic", "userPic", "avatar", "headimg", "creator_avatar"],
    ));
    let id = get_str(obj, &["uid", "userid", "userId", "creator_id"]);
    (nickname, avatar, id)
}

/// 探测结果构造（供 `/probe` 与下载前校验复用，纯逻辑，便于单测）。
pub fn probe_hint(size: Option<u64>, min_bytes: u64) -> ProbeEntry {
    let playable = matches!(size, Some(s) if s >= min_bytes);
    ProbeEntry {
        playable,
        size,
        bitrate: 0,
        content_type: "audio/mpeg".to_string(),
        reason: if playable {
            String::new()
        } else {
            "size too small or unknown".to_string()
        },
    }
}

/// 质量档位（酷我 anti.s 只给 mp3，所以最高 320k）。
pub fn quality_hint() -> Quality {
    Quality::K320
}

/// 便于 HTTP 层：酷我搜索关键字编码。
pub fn search_url(keyword: &str) -> String {
    format!(
        "{SEARCH_OLD}?all={}&ft=music&itemset=web_2013&client=kt&pn=0&rn=10&rformat=json&encoding=utf8",
        url_encode(keyword)
    )
}

/// `clean_field` 的别名（保持与 lib 一致的清洗口径）。
pub fn tidy(text: &str) -> String {
    clean_field(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pseudo_json_single_quotes() {
        let text = "{'abslist':[{'MUSICRID':'MUSIC_123','SONGNAME':'晴天','ARTIST':'周杰伦',\
                    'ALBUM':'叶惠美','DURATION':'269','PAY':'0'}],'TOTAL':'1'}";
        let data = parse_pseudo_json(text).unwrap();
        let rows = rows_from_old(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].rid, "123");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].duration_s, 269);
    }

    #[test]
    fn pseudo_json_accepts_python_literals() {
        let data = parse_pseudo_json("{'a': True, 'b': False, 'c': None, 'd': 1.5, 'e': [1,2]}").unwrap();
        assert_eq!(data["a"], Value::Bool(true));
        assert_eq!(data["b"], Value::Bool(false));
        assert!(data["c"].is_null());
        assert_eq!(data["d"].as_f64(), Some(1.5));
        assert_eq!(data["e"], serde_json::json!([1, 2]));
    }

    #[test]
    fn pseudo_json_tolerates_bare_keys_and_trailing() {
        let data = parse_pseudo_json("{abslist: [], TOTAL: '9'};").unwrap();
        assert_eq!(data["TOTAL"], "9");
        assert!(data["abslist"].as_array().unwrap().is_empty());
    }

    #[test]
    fn pseudo_json_empty_is_empty_object() {
        assert!(parse_pseudo_json("   ").unwrap().is_object());
    }

    #[test]
    fn pseudo_json_bad_input_errors() {
        let err = parse_pseudo_json("{'a': 'unterminated}").unwrap_err();
        assert!(err.to_string().contains("kuwo pseudo-json unparsable"));
    }

    #[test]
    fn clean_text_unescapes_layers_and_entities() {
        // 实测歌名「DJ杨洋\\u0026何友」：服务端转义了四层
        assert_eq!(clean_text(&Value::String("DJ杨洋\\\\\\\\u0026何友".into())), "DJ杨洋&何友");
        assert_eq!(clean_text(&Value::String("a&amp;b".into())), "a&b");
        assert_eq!(clean_text(&Value::String("x\u{a0}y".into())), "x y");
        assert_eq!(clean_text(&Value::String("  a   b  ".into())), "a b");
        assert_eq!(clean_text(&Value::Null), "");
        assert_eq!(clean_text(&Value::Number(42.into())), "42");
    }

    #[test]
    fn cover_of_handles_relative_path() {
        let mut obj = serde_json::Map::new();
        obj.insert("web_albumpic_short".into(), Value::String("120/47/xx.jpg".into()));
        assert_eq!(cover_of(&obj), format!("{COVER_BASE}120/47/xx.jpg"));
        obj.insert("web_albumpic_short".into(), Value::String("/120/47/xx.jpg".into()));
        assert_eq!(cover_of(&obj), format!("{COVER_BASE}120/47/xx.jpg"));
        obj.insert("albumpic".into(), Value::String("http://x/y.jpg".into()));
        assert_eq!(cover_of(&obj), "http://x/y.jpg");
        assert_eq!(cover_of(&serde_json::Map::new()), "");
    }

    #[test]
    fn cover_of_falls_back_to_artist_pic() {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "web_artistpic_short".into(),
            Value::String("120/s4s56/58/291211030.jpg".into()),
        );
        assert_eq!(
            cover_of(&obj),
            format!("{ARTIST_COVER_BASE}120/s4s56/58/291211030.jpg")
        );
        obj.insert("web_albumpic_short".into(), Value::String("120/a.jpg".into()));
        assert_eq!(cover_of(&obj), format!("{COVER_BASE}120/a.jpg"));
    }

    #[test]
    fn rows_from_www_maps_clean_fields() {
        let data = serde_json::json!({
            "data": {"list": [
                {"rid": "MUSIC_77", "name": "夜曲", "artist": "周杰伦", "album": "十一月的萧邦",
                 "duration": 226, "pay": "1"}
            ]}
        });
        let rows = rows_from_www(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].rid, "77");
        assert_eq!(rows[0].duration_s, 226);
        assert_eq!(rows[0].pay, "1");
    }

    #[test]
    fn rows_skip_incomplete_entries() {
        let data = serde_json::json!({"abslist": [
            {"MUSICRID": "", "SONGNAME": "无id"},
            {"MUSICRID": "MUSIC_1", "SONGNAME": ""},
            {"MUSICRID": "MUSIC_2", "SONGNAME": "ok"}
        ]});
        let rows = rows_from_old(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].rid, "2");
    }

    #[test]
    fn kuwo_int_is_lenient() {
        assert_eq!(kuwo_int(&Value::String("269".into()), 0), 269);
        assert_eq!(kuwo_int(&Value::String("269.9".into()), 0), 269);
        assert_eq!(kuwo_int(&Value::String(" 12 ".into()), 0), 12);
        assert_eq!(kuwo_int(&Value::String("abc".into()), 7), 7);
        assert_eq!(kuwo_int(&Value::Null, 5), 5);
        assert_eq!(kuwo_int(&serde_json::json!(3.7), 0), 3);
    }

    #[test]
    fn extract_url_from_anti_response() {
        assert_eq!(
            extract_http_url("url=http://mobi.kuwo.cn/mobi.s?f=kuwo&q=abc\r\n").as_deref(),
            Some("http://mobi.kuwo.cn/mobi.s?f=kuwo&q=abc")
        );
        assert_eq!(
            extract_http_url("{\"url\":\"https://x/y.mp3\"}").as_deref(),
            Some("https://x/y.mp3")
        );
        assert_eq!(extract_http_url("no url here"), None);
        assert_eq!(extract_http_url(""), None);
    }

    #[test]
    fn song_from_row_sets_headers_and_fields() {
        let row = KuwoRow {
            rid: "123".into(),
            name: "晴天".into(),
            singer: "周杰伦".into(),
            album: "叶惠美".into(),
            duration_s: 269,
            cover: "http://c/1.jpg".into(),
            pay: "0".into(),
        };
        let song = song_from_row(&row, "http://m/1.mp3");
        // Song 内部用短 key，对外由 Item::from_song 转成 "kuwo"。
        assert_eq!(song.source, "kw");
        assert_eq!(song.id, "123");
        assert_eq!(song.ext, "mp3");
        assert_eq!(song.duration_s, Some(269));
        assert_eq!(song.header("Referer"), Some(HOME));
        assert_eq!(song.duration_text(), "4:29");
        assert!(song.has_url());
    }

    #[test]
    fn search_url_encodes_keyword() {
        let url = search_url("晴天");
        assert!(url.contains("%E6%99%B4%E5%A4%A9"));
        assert!(url.starts_with(SEARCH_OLD));
    }

    #[test]
    fn probe_hint_flags_small_files() {
        assert!(probe_hint(Some(500 * 1024), 200 * 1024).playable);
        assert!(!probe_hint(Some(10 * 1024), 200 * 1024).playable);
        assert!(!probe_hint(None, 200 * 1024).playable);
    }

    #[test]
    fn playlist_search_parse_shape() {
        // 只测行映射：构造伪 JSON 走 parse + 手工映射路径
        let text = "{'abslist':[{'playlistid':'9','name':'热歌','pic':'http://p/1.jpg',\
                    'songnum':'88','nickname':'小明'}],'TOTAL':'3'}";
        let data = parse_pseudo_json(text).unwrap();
        let pl = &data["abslist"][0];
        assert_eq!(pl["playlistid"], "9");
        assert_eq!(kuwo_int(&pl["songnum"], 0), 88);
    }

    #[test]
    fn playlist_detail_track_mapping_fields() {
        let data = serde_json::json!({
            "title": "我的歌单", "pic": "http://p.jpg", "total": 2,
            "musiclist": [
                {"id": "1", "name": "A", "artist": "X", "album": "Al", "duration": 100},
                {"id": "2", "name": "B", "artist": "Y", "album": "", "duration": 0,
                 "albumpic": "http://b.jpg"}
            ]
        });
        let mut obj = data.as_object().unwrap().clone();
        assert_eq!(obj.get("title").map(clean_text).unwrap(), "我的歌单");
        let list = obj.get_mut("musiclist").unwrap().as_array().unwrap().clone();
        let second = list[1].as_object().unwrap();
        assert_eq!(get_str(second, &["pic", "albumpic", "musicPic"]), "http://b.jpg");
        assert_eq!(get_int(second, &["duration"]), 0);
    }

    #[test]
    fn kuwo_lrclist_converts_to_lrc_lines() {
        let v = serde_json::json!({
            "status": 200,
            "data": { "lrclist": [
                {"lineLyric": "第二句", "time": "65.5"},
                {"lineLyric": "第一句", "time": "1.7"},
                {"lineLyric": "", "time": "2.0"},
                {"lineLyric": "坏时间", "time": "abc"}
            ]}
        });
        let lrc = kuwo_lrclist_to_lrc(&v);
        assert_eq!(lrc, "[00:01.70]第一句\n[01:05.50]第二句\n");
        assert_eq!(kuwo_lrclist_to_lrc(&serde_json::json!({})), "");
    }

    #[test]
    fn playlist_creator_of_reads_fields_and_upgrades_avatar() {
        let data = serde_json::json!({
            "title": "我的歌单",
            "pic": "http://p1.kuwo.cn/cover.jpg",
            "nickname": "酷我创建者",
            "userpic": "http://img4.kuwo.cn/star/userhead/1.jpg",
            "uid": "8848"
        });
        let obj = data.as_object().unwrap();
        let (nick, avatar, id) = playlist_creator_of(obj);
        assert_eq!(nick, "酷我创建者");
        assert_eq!(avatar, "https://img4.kuwo.cn/star/userhead/1.jpg");
        assert_eq!(id, "8848");
    }

    #[test]
    fn playlist_creator_of_leaves_empty_without_creator_fields() {
        let data = serde_json::json!({
            "title": "无创建者",
            "pic": "http://p1.kuwo.cn/cover.jpg",
            "musiclist": [{ "id": "1", "pic": "http://p1.kuwo.cn/song.jpg" }]
        });
        let obj = data.as_object().unwrap();
        let (nick, avatar, id) = playlist_creator_of(obj);
        assert!(nick.is_empty());
        assert!(avatar.is_empty());
        assert!(id.is_empty());
        assert!(!avatar.contains("cover") && !avatar.contains("song"));
    }
}
