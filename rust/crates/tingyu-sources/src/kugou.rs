//! 酷狗直连。
//!
//! 对齐 Python 版 `_kugou_lyric` / `_kugou_cover` / `_kugou_playlist_search` /
//! `_kugou_playlist_detail` / `_kugou_split_filename`，并补上 sidecar 原先交给
//! musicdl 的搜索与换链（`songsearch.kugou.com/song_search_v2` +
//! `trackercdn.kugou.com/i/v2`）。
//!
//! 换链要点：trackercdn 的 `key` 是 `md5(hash + "kgcloudv2")` 的小写十六进制，
//! Go 侧 kgcloudv2 用的是同一个算法，所以歌单/搜索里的 `id` 直接给 hash。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::Value;

use crate::quality::Quality;
use crate::{
    clean_field, squeeze_ws, Ctx, Playlist, PlaylistItem, PlaylistSearch, PlaylistTrack,
    ResolveRequest, Result, Song, Source, SourceError, KUGOU_PL_UA, KUGOU_UA, PREVIEW_UA,
};

pub const SEARCH_API: &str = "https://songsearch.kugou.com/song_search_v2";
/// 移动端搜索（v3）：`songsearch v2` 已对多数关键词返回空列表（`total:0, lists:[]`），
/// 搜索先走这个端点，返回字段在 `data.info[]`。
pub const SEARCH_MOBILE_API: &str = "http://mobilecdn.kugou.com/api/v3/search/song";
/// 歌曲搜索单页上限（mobile v3 / songsearch v2 的 `pagesize` 实测最多 100）。
pub const SEARCH_MAX_LIMIT: usize = 100;
pub const LYRIC_SEARCH_API: &str = "https://krcs.kugou.com/search";
pub const LYRIC_DOWNLOAD_API: &str = "https://lyrics.kugou.com/download";
pub const TRACKER_API: &str = "http://trackercdn.kugou.com/i/v2/";
pub const PLAYLIST_SEARCH_API: &str = "http://mobilecdn.kugou.com/api/v3/search/special";
pub const PLAYLIST_DETAIL_API: &str = "http://mobilecdn.kugou.com/api/v3/special/song";
pub const REFERER: &str = "https://www.kugou.com/";
/// 歌单详情单页上限（Python `page_size = clamp(limit,1,500)`，默认 200）。
pub const PLAYLIST_PAGE_MAX: usize = 500;
/// 翻页上限（Python `range(1, 21)`）。
pub const PLAYLIST_MAX_PAGES: usize = 20;

// ---------------------------------------------------------------- md5

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

fn md5_k(index: usize) -> u32 {
    ((index as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32
}

/// 纯 Rust MD5（避免为换链引入额外 crate）。
pub fn md5(input: &[u8]) -> [u8; 16] {
    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let mut data = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in data.chunks(64) {
        let mut m = [0u32; 16];
        for (i, word) in chunk.chunks(4).enumerate() {
            m[i] = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f
                .wrapping_add(a)
                .wrapping_add(md5_k(i))
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(MD5_S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

/// `md5` 的小写十六进制。
pub fn md5_hex(input: &[u8]) -> String {
    md5(input).iter().map(|b| format!("{b:02x}")).collect()
}

/// trackercdn 的 `key`：`md5(hash + "kgcloudv2")`。
pub fn track_key(hash: &str) -> String {
    md5_hex(format!("{}kgcloudv2", hash.trim().to_lowercase()).as_bytes())
}

// ---------------------------------------------------------------- 解析

/// 搜索结果行（songsearch v2 的 `data.lists[]`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KugouRow {
    pub hash: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub duration_s: u32,
    pub ext: String,
    pub cover: String,
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn int_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_i64().map(|i| i.max(0) as u64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

/// 酷狗封面 URL 的 `{size}` 占位替换（`_kugou_pl_cover`）。
pub fn cover_sized(url: &str, size: usize) -> String {
    let u = url.trim();
    if u.is_empty() {
        String::new()
    } else {
        u.replace("{size}", &size.to_string())
    }
}

/// 从 `FileName` 猜扩展名（`"歌手 - 歌名.flac"` → `flac`）。
pub fn ext_of_filename(filename: &str) -> String {
    let name = filename.trim();
    match name.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.len() <= 5 => {
            let ext = ext.to_ascii_lowercase();
            if ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                ext
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// 解析 songsearch v2 响应。
pub fn search_rows(data: &Value) -> Vec<KugouRow> {
    let lists = data
        .get("data")
        .and_then(|d| d.get("lists"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in lists {
        let hash = {
            let h = str_of(row.get("FileHash"));
            if h.is_empty() {
                str_of(row.get("EMixSongID"))
            } else {
                h
            }
        };
        if hash.is_empty() {
            continue;
        }
        let filename = str_of(row.get("FileName"));
        let mut ext = ext_of_filename(&filename);
        if ext.is_empty() {
            ext = "mp3".to_string();
        }
        let name = {
            let n = str_of(row.get("SongName"));
            if n.is_empty() {
                // FileName 形如「歌手 - 歌名」，退回拆名
                split_filename(&filename).0
            } else {
                n
            }
        };
        out.push(KugouRow {
            hash,
            name,
            singer: str_of(row.get("SingerName")),
            album: str_of(row.get("AlbumName")),
            duration_s: int_of(row.get("Duration")) as u32,
            ext,
            cover: cover_sized(
                &{
                    let img = str_of(row.get("Image"));
                    if img.is_empty() {
                        str_of(row.get("AlbumImage"))
                    } else {
                        img
                    }
                },
                240,
            ),
        });
    }
    out
}

/// 解析移动端 v3 搜索响应（`data.info[]`）。
///
/// 行字段：`hash`（128k 音频 hash）、`songname`、`singername`、`album_name`、
/// `duration`（秒）、`extname`、`filename`（「歌手 - 歌名」）、
/// `trans_param.union_cover`（`http://imge.kugou.com/stdmusic/{size}/...jpg`）。
pub fn search_rows_mobile(data: &Value) -> Vec<KugouRow> {
    let infos = data
        .get("data")
        .and_then(|d| d.get("info"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in infos {
        let hash = str_of(row.get("hash"));
        if hash.is_empty() {
            continue;
        }
        let filename = str_of(row.get("filename"));
        let mut ext = str_of(row.get("extname"))
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if ext.is_empty() {
            ext = ext_of_filename(&filename);
        }
        if ext.is_empty() {
            ext = "mp3".to_string();
        }
        let name = {
            let n = str_of(row.get("songname"));
            if n.is_empty() {
                split_filename(&filename).0
            } else {
                n
            }
        };
        let cover = cover_sized(
            &str_of(row.get("trans_param").and_then(|t| t.get("union_cover"))),
            240,
        );
        out.push(KugouRow {
            hash,
            name,
            singer: str_of(row.get("singername")),
            album: str_of(row.get("album_name")),
            duration_s: int_of(row.get("duration")) as u32,
            ext,
            cover,
        });
    }
    out
}

/// 酷狗歌单只给「歌手 - 歌名」的 filename，拆成 (歌名, 歌手)（`_kugou_split_filename`）。
pub fn split_filename(name: &str) -> (String, String) {
    // 先剥扩展名：`B.mp3` 要拆出 `B` 而不是 `B.mp3`（原版 re.sub(r"\.[A-Za-z0-9]{2,5}$")）。
    let text = strip_ext(name.trim());
    for sep in [" - ", " – ", "-"] {
        if let Some((left, right)) = text.split_once(sep) {
            let (left, right) = (left.trim(), right.trim());
            if !left.is_empty() && !right.is_empty() {
                return (right.to_string(), left.to_string());
            }
        }
    }
    (text.to_string(), String::new())
}

/// 去掉结尾的 `.mp3` / `.flac` 之类（2–5 位字母数字）。
fn strip_ext(name: &str) -> &str {
    if let Some(dot) = name.rfind('.') {
        let ext = &name[dot + 1..];
        if (2..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return &name[..dot];
        }
    }
    name
}

fn song_from_row(row: &KugouRow) -> Song {
    Song {
        source: crate::KEY_KG.to_string(),
        id: row.hash.clone(),
        name: row.name.clone(),
        singer: row.singer.clone(),
        album: row.album.clone(),
        ext: if row.ext.is_empty() {
            "mp3".to_string()
        } else {
            row.ext.clone()
        },
        duration_s: if row.duration_s > 0 {
            Some(row.duration_s)
        } else {
            None
        },
        cover: row.cover.clone(),
        download_url: String::new(),
        bitrate: 0,
        size: None,
        lyric: String::new(),
        headers: vec![
            ("User-Agent".to_string(), KUGOU_UA.to_string()),
            ("Referer".to_string(), REFERER.to_string()),
        ],
    }
}

/// trackercdn 响应 → (url, ext, size, br)。
pub fn tracker_row(data: &Value) -> Option<(String, String, u64, u32)> {
    let url = str_of(data.get("url"));
    if url.is_empty() {
        return None;
    }
    let ext = {
        let e = str_of(data.get("extName")).trim_start_matches('.').to_ascii_lowercase();
        if e.is_empty() {
            "mp3".to_string()
        } else {
            e
        }
    };
    Some((
        url,
        ext,
        int_of(data.get("fileSize")),
        int_of(data.get("bitRate")) as u32,
    ))
}

/// 质量档位 → trackercdn 的 `br` 参数序列（由高到低）。
pub fn br_chain(quality: Quality) -> Vec<&'static str> {
    match quality {
        Quality::Lossless => vec!["flac", "320", "128"],
        Quality::K320 => vec!["320", "128"],
        Quality::K128 => vec!["128"],
        Quality::Auto => vec!["320", "128"],
    }
}

pub struct Kugou {
    client: reqwest::Client,
}

impl Default for Kugou {
    fn default() -> Self {
        Kugou::new()
    }
}

impl Kugou {
    pub fn new() -> Self {
        Self::with_policy(crate::http::ProxyMode::Env, "", true)
    }

    /// 按代理策略构造。
    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, KUGOU_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        Kugou { client }
    }

    fn timeout(&self, ctx: &Ctx) -> Duration {
        // 单次上游请求硬上限 8s。
        crate::source_timeout(ctx)
    }

    /// 换链（trackercdn）。全部档位都失败返回 `Ok(None)`。
    pub async fn direct(&self, ctx: &Ctx, hash: &str, quality: Quality) -> Result<Option<Song>> {
        let hash = hash.trim();
        if hash.is_empty() {
            return Ok(None);
        }
        for br in br_chain(quality) {
            let key = track_key(hash);
            let resp = self
                .client
                .get(TRACKER_API)
                .query(&[
                    ("key", key),
                    ("hash", hash.to_string()),
                    ("br", br.to_string()),
                    ("appid", "1005".to_string()),
                    ("pid", "2".to_string()),
                    ("cmd", "25".to_string()),
                    ("behavior", "play".to_string()),
                ])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            let Ok(resp) = resp else { continue };
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            if let Some((url, ext, size, bitrate)) = tracker_row(&data) {
                return Ok(Some(Song {
                    source: crate::KEY_KG.to_string(),
                    id: hash.to_string(),
                    name: String::new(),
                    singer: String::new(),
                    album: String::new(),
                    ext,
                    duration_s: None,
                    cover: String::new(),
                    download_url: url,
                    bitrate,
                    size: if size > 0 { Some(size) } else { None },
                    lyric: String::new(),
                    headers: vec![
                        ("User-Agent".to_string(), KUGOU_UA.to_string()),
                        ("Referer".to_string(), REFERER.to_string()),
                    ],
                }));
            }
        }
        let _ = ctx;
        Ok(None)
    }

    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        map.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(KUGOU_UA),
        );
        map.insert(
            reqwest::header::REFERER,
            reqwest::header::HeaderValue::from_static(REFERER),
        );
        map
    }

    fn pl_headers(&self) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        map.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(KUGOU_PL_UA),
        );
        map.insert(
            reqwest::header::REFERER,
            reqwest::header::HeaderValue::from_static(REFERER),
        );
        map
    }

    /// 按酷狗歌曲 hash（可附带关键词）取歌词：krcs 搜索必须带 `hash`，否则返回 0 候选。
    async fn lyric_by_hash(&self, keyword: &str, hash: &str) -> Result<String> {
        if keyword.trim().is_empty() && hash.trim().is_empty() {
            return Ok(String::new());
        }
        let resp = self
            .client
            .get(LYRIC_SEARCH_API)
            .query(&[
                ("ver", "1".to_string()),
                ("man", "yes".to_string()),
                ("client", "mobi".to_string()),
                ("keyword", keyword.trim().to_string()),
                ("duration", String::new()),
                ("hash", hash.trim().to_string()),
            ])
            .headers(self.headers())
            .timeout(Duration::from_secs(8))
            .send()
            .await;
        let Ok(resp) = resp else { return Ok(String::new()) };
        if !resp.status().is_success() {
            return Ok(String::new());
        }
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        let top = data
            .get("candidates")
            .and_then(|v| v.as_array())
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or(Value::Null);
        let id = str_of(top.get("id"));
        let accesskey = str_of(top.get("accesskey"));
        if id.is_empty() {
            return Ok(String::new());
        }
        let resp = self
            .client
            .get(LYRIC_DOWNLOAD_API)
            .query(&[
                ("ver", "1".to_string()),
                ("client", "pc".to_string()),
                ("id", id),
                ("accesskey", accesskey),
                ("fmt", "lrc".to_string()),
                ("charset", "utf8".to_string()),
            ])
            .headers(self.headers())
            .timeout(Duration::from_secs(8))
            .send()
            .await;
        let Ok(resp) = resp else { return Ok(String::new()) };
        if !resp.status().is_success() {
            return Ok(String::new());
        }
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        let content = str_of(data.get("content"));
        Ok(decode_lyric_b64(&content))
    }
}

impl Source for Kugou {
    fn key(&self) -> &'static str {
        crate::KEY_KG
    }

    fn label(&self) -> &'static str {
        "酷狗"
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
        _ctx: &'a Ctx,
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
            // 两个接口的 `page` 都从 1 开始；按 pagesize 对齐后本地切掉页内偏移。
            let (page, skip) = crate::page_and_skip(want, offset);
            let slice = |mut rows: Vec<KugouRow>| -> Vec<KugouRow> {
                if skip > 0 {
                    if skip >= rows.len() {
                        return Vec::new();
                    }
                    rows.drain(..skip);
                }
                rows.truncate(want);
                rows
            };
            // ① 移动端 v3 搜索：结果更全（含版权下架后的原版曲目），先走它。
            let mobile = self
                .client
                .get(SEARCH_MOBILE_API)
                .query(&[
                    ("format", "json".to_string()),
                    ("keyword", kw.to_string()),
                    ("page", page.to_string()),
                    ("pagesize", want.to_string()),
                    ("showtype", "1".to_string()),
                ])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            if let Ok(resp) = mobile {
                let data: Value = resp.json().await.unwrap_or(Value::Null);
                let rows = slice(search_rows_mobile(&data));
                if !rows.is_empty() {
                    return Ok(rows.iter().map(song_from_row).collect());
                }
            }
            // ② 旧版 songsearch v2 兜底。
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("keyword", kw.to_string()),
                    ("page", page.to_string()),
                    ("pagesize", want.to_string()),
                    ("platform", "WebFilter".to_string()),
                    ("userid", "-1".to_string()),
                    ("clientver", "2000".to_string()),
                    ("iscorrection", "1".to_string()),
                    ("privilege_filter", "0".to_string()),
                ])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await?;
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            let rows = slice(search_rows(&data));
            Ok(rows.iter().map(song_from_row).collect())
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: ResolveRequest<'a>,
    ) -> crate::BoxFut<'a, Result<Song>> {
        Box::pin(async move {
            let hash = req.id.trim();
            if hash.is_empty() {
                return Err(SourceError::api(400, "kugou: missing hash"));
            }
            let Some(mut song) = self.direct(ctx, hash, req.quality).await? else {
                return Err(SourceError::not_found(format!(
                    "kugou: no playable url for {hash}"
                )));
            };
            if !req.name.trim().is_empty() {
                song.name = req.name.to_string();
            }
            if !req.singer.trim().is_empty() {
                song.singer = req.singer.to_string();
            }
            if !req.album.trim().is_empty() {
                song.album = req.album.to_string();
            }
            if song.name.trim().is_empty() {
                song.name = hash.to_string();
            }
            Ok(song)
        })
    }

    fn lyric<'a>(
        &'a self,
        _ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = kw_for(name, singer);
            if kw.is_empty() {
                return Ok(String::new());
            }
            self.lyric_by_hash(&kw, "").await
        })
    }

    fn lyric_by_id<'a>(
        &'a self,
        _ctx: &'a Ctx,
        id: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            if id.trim().is_empty() {
                return Ok(String::new());
            }
            self.lyric_by_hash("", id).await
        })
    }

    fn comments<'a>(
        &'a self,
        ctx: &'a Ctx,
        id: &'a str,
        limit: usize,
        offset: usize,
    ) -> crate::BoxFut<'a, Result<(Vec<crate::comments::CommentItem>, bool)>> {
        Box::pin(async move {
            crate::comments::fetch_comments(ctx, crate::KEY_KG, id, limit, offset).await
        })
    }

    fn cover<'a>(
        &'a self,
        _ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = kw_for(name, singer);
            if kw.is_empty() {
                return Ok(String::new());
            }
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("keyword", kw),
                    ("page", "1".to_string()),
                    ("pagesize", "3".to_string()),
                    ("platform", "WebFilter".to_string()),
                    ("userid", "-1".to_string()),
                    ("clientver", "2000".to_string()),
                    ("iscorrection", "1".to_string()),
                    ("privilege_filter", "0".to_string()),
                ])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            let Ok(resp) = resp else { return Ok(String::new()) };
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
            let resp = self
                .client
                .get(PLAYLIST_SEARCH_API)
                .query(&[
                    ("format", "json".to_string()),
                    ("keyword", kw.clone()),
                    ("page", "1".to_string()),
                    ("pagesize", want.to_string()),
                ])
                .headers(self.pl_headers())
                .timeout(self.timeout(ctx))
                .send()
                .await
                .map_err(|e| SourceError::api(502, format!("kugou playlist search failed: {e}")))?;
            let data: Value = resp
                .json()
                .await
                .map_err(|e| SourceError::api(502, format!("kugou playlist search failed: {e}")))?;
            let body = data.get("data").cloned().unwrap_or(Value::Null);
            let list = body
                .get("info")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut items = Vec::new();
            for pl in list {
                let sid = str_of(pl.get("specialid"));
                if sid.is_empty() {
                    continue;
                }
                let count = int_of(pl.get("songcount"));
                let img = {
                    let a = str_of(pl.get("imgurl"));
                    if a.is_empty() {
                        str_of(pl.get("img"))
                    } else {
                        a
                    }
                };
                items.push(PlaylistItem {
                    id: sid,
                    name: str_of(pl.get("specialname")),
                    cover: cover_sized(&img, 400),
                    track_count: count,
                    count: Some(count),
                    creator: str_of(pl.get("nickname")),
                    play_count: Some(int_of(pl.get("playcount"))),
                });
            }
            Ok(PlaylistSearch {
                count: items.len(),
                items,
                total: Some(int_of(body.get("total"))),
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
            let page_size = ctx.cfg.playlist_max_tracks.clamp(1, PLAYLIST_PAGE_MAX);
            let mut tracks: Vec<PlaylistTrack> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            let mut total: u64 = 0;
            let mut creator_nickname = String::new();
            let mut creator_avatar = String::new();
            let mut creator_id = String::new();
            let deadline = Instant::now() + self.timeout(ctx).saturating_mul(2);
            for page in 1..=PLAYLIST_MAX_PAGES {
                let left = deadline.saturating_duration_since(Instant::now());
                if left < Duration::from_millis(50) {
                    break;
                }
                let resp = self
                    .client
                    .get(PLAYLIST_DETAIL_API)
                    .query(&[
                        ("format", "json".to_string()),
                        ("specialid", pid.to_string()),
                        ("page", page.to_string()),
                        ("pagesize", page_size.to_string()),
                        ("version", "9108".to_string()),
                        ("area_code", "1".to_string()),
                        ("plat", "0".to_string()),
                    ])
                    .headers(self.pl_headers())
                    .timeout(left)
                    .send()
                    .await;
                let data: Value = match resp {
                    Ok(r) => match r.json().await {
                        Ok(v) => v,
                        Err(err) => {
                            if page == 1 {
                                return Err(SourceError::api(
                                    502,
                                    format!("kugou playlist fetch failed: {err}"),
                                ));
                            }
                            tracing::warn!("[playlist] 酷狗翻页解析失败 page={page}: {err}");
                            break;
                        }
                    },
                    Err(err) => {
                        if page == 1 {
                            return Err(SourceError::api(
                                502,
                                format!("kugou playlist fetch failed: {err}"),
                            ));
                        }
                        tracing::warn!("[playlist] 酷狗翻页失败 page={page}: {err}");
                        break;
                    }
                };
                let body = data.get("data").cloned().unwrap_or(Value::Null);
                if page == 1 {
                    total = int_of(body.get("total"));
                    if let Some(obj) = body.as_object() {
                        let (nick, avatar, uid) = playlist_creator_of(obj);
                        creator_nickname = nick;
                        creator_avatar = avatar;
                        creator_id = uid;
                    }
                }
                let before = tracks.len();
                for m in body
                    .get("info")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
                {
                    let hash = str_of(m.get("hash"));
                    if hash.is_empty() || seen.contains(&hash) {
                        continue;
                    }
                    seen.insert(hash.clone());
                    let filename = {
                        let f = str_of(m.get("filename"));
                        if f.is_empty() {
                            str_of(m.get("songname"))
                        } else {
                            f
                        }
                    };
                    let (title, singer) = split_filename(&filename);
                    let singer = if singer.is_empty() {
                        str_of(m.get("singername"))
                    } else {
                        singer
                    };
                    let ext = {
                        let e = str_of(m.get("extname")).trim_start_matches('.').to_string();
                        if e.is_empty() {
                            ext_of_filename(&filename)
                        } else {
                            e
                        }
                    };
                    tracks.push(PlaylistTrack {
                        source: crate::KEY_KG.to_string(),
                        id: hash,
                        name: title,
                        singer,
                        album: str_of(m.get("album_name")),
                        cover: String::new(),
                        duration_s: int_of(m.get("duration")) as u32,
                        has_lyric: true,
                        ext: if ext.is_empty() { None } else { Some(ext) },
                    });
                }
                if tracks.len() == before || (total > 0 && tracks.len() as u64 >= total) {
                    break;
                }
            }
            Ok(Playlist {
                name: String::new(),
                cover: String::new(),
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

/// 从酷狗歌单详情 `data` 对象取创建者 `(nickname, avatar, uid)`：
/// 有则取、没有就留空（绝不用歌单封面/首曲封面冒充），头像 `http://` → `https://`。
pub fn playlist_creator_of(obj: &serde_json::Map<String, Value>) -> (String, String, String) {
    let nickname = {
        let a = str_of(obj.get("nickname"));
        if a.is_empty() {
            str_of(obj.get("username"))
        } else {
            a
        }
    };
    let avatar = {
        let a = str_of(obj.get("user_pic"));
        if a.is_empty() {
            str_of(obj.get("avatar"))
        } else {
            a
        }
    };
    let avatar = crate::comments::https_url(&avatar);
    let id = {
        let a = str_of(obj.get("userid"));
        if a.is_empty() {
            str_of(obj.get("uid"))
        } else {
            a
        }
    };
    (nickname, avatar, id)
}

/// 歌词正文 base64 解码（Python `b64decode(content).decode("utf-8","ignore")`）。
pub fn decode_lyric_b64(content: &str) -> String {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match base64::engine::general_purpose::STANDARD.decode(trimmed) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).to_string(),
        Err(_) => String::new(),
    }
}

/// 便捷：从歌名/歌手拼关键词（`_kw_for`）。
pub fn kw_for(name: &str, singer: &str) -> String {
    squeeze_ws(&format!("{} {}", clean_field(name), clean_field(singer)))
}

/// 未使用的 UA 常量引用点，避免 `PREVIEW_UA` 在本模块被判 dead。
pub fn preview_ua() -> &'static str {
    PREVIEW_UA
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_known_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        // 64 字节整块边界
        let block = "a".repeat(64);
        assert_eq!(md5_hex(block.as_bytes()), "014842d480b571495a4a0363793f7367");
    }

    #[test]
    fn track_key_is_md5_of_hash_plus_suffix() {
        // 小写化后再拼 kgcloudv2
        assert_eq!(
            track_key("ABC123"),
            md5_hex("abc123kgcloudv2".as_bytes())
        );
        assert_eq!(track_key(" abc "), md5_hex(b"abckgcloudv2"));
    }

    #[test]
    fn split_filename_prefers_longest_sep() {
        assert_eq!(
            split_filename("周杰伦 - 晴天"),
            ("晴天".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            split_filename("周杰伦 – 晴天"),
            ("晴天".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            split_filename("A-B"),
            ("B".to_string(), "A".to_string())
        );
        // 没有分隔符 → 全部当歌名
        assert_eq!(split_filename(" 晴天 "), ("晴天".to_string(), String::new()));
        // 空串
        assert_eq!(split_filename(""), (String::new(), String::new()));
        // 左侧为空不算
        assert_eq!(split_filename(" - 晴天"), ("- 晴天".to_string(), String::new()));
    }

    #[test]
    fn ext_of_filename_handles_case_and_junk() {
        assert_eq!(ext_of_filename("a - b.flac"), "flac");
        assert_eq!(ext_of_filename("a - b.MP3"), "mp3");
        assert_eq!(ext_of_filename("no-ext"), "");
        assert_eq!(ext_of_filename("weird.toolongext"), "");
        assert_eq!(ext_of_filename("trailing."), "");
    }

    #[test]
    fn cover_sized_replaces_placeholder() {
        assert_eq!(
            cover_sized("http://img/{size}/x.jpg", 400),
            "http://img/400/x.jpg"
        );
        assert_eq!(cover_sized("", 400), "");
        assert_eq!(cover_sized("http://img/x.jpg", 240), "http://img/x.jpg");
    }

    #[test]
    fn search_rows_maps_fields() {
        let data = serde_json::json!({"data": {"lists": [{
            "FileHash": "HASH1",
            "SongName": "晴天",
            "SingerName": "周杰伦",
            "AlbumName": "叶惠美",
            "Duration": 269,
            "FileName": "周杰伦 - 晴天.flac",
            "Image": "http://img/{size}/cover.jpg"
        }]}});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hash, "HASH1");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].duration_s, 269);
        assert_eq!(rows[0].ext, "flac");
        assert_eq!(rows[0].cover, "http://img/240/cover.jpg");
    }

    #[test]
    fn search_rows_falls_back_to_filename_and_album_image() {
        let data = serde_json::json!({"data": {"lists": [{
            "FileHash": "H2",
            "FileName": "A - B.mp3",
            "AlbumImage": "http://i/{size}.jpg",
            "Duration": "0"
        }]}});
        let rows = search_rows(&data);
        assert_eq!(rows[0].name, "B", "SongName 缺失时从 FileName 拆");
        assert_eq!(rows[0].ext, "mp3");
        assert_eq!(rows[0].cover, "http://i/240.jpg");
    }

    #[test]
    fn search_rows_skips_rows_without_hash() {
        let data = serde_json::json!({"data": {"lists": [
            {"SongName": "无 hash"},
            {"FileHash": "ok"}
        ]}});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hash, "ok");
        assert_eq!(rows[0].ext, "mp3", "无 FileName 时默认 mp3");
    }

    #[test]
    fn search_rows_handles_missing_data() {
        assert!(search_rows(&serde_json::json!({})).is_empty());
        assert!(search_rows(&serde_json::json!({"data": {}})).is_empty());
    }

    #[test]
    fn search_rows_mobile_maps_fields() {
        let data = serde_json::json!({"data": {"info": [{
            "hash": "b3a52a7a958bf0aed0ebfba2e9a818b7",
            "songname": "晴天",
            "singername": "周杰伦",
            "album_name": "叶惠美",
            "duration": 269,
            "extname": "mp3",
            "filename": "周杰伦 - 晴天",
            "trans_param": {"union_cover": "http://imge.kugou.com/stdmusic/{size}/x.jpg"}
        }, {"songname": "无 hash"}]}});
        let rows = search_rows_mobile(&data);
        assert_eq!(rows.len(), 1, "无 hash 的行要跳过");
        assert_eq!(rows[0].hash, "b3a52a7a958bf0aed0ebfba2e9a818b7");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].duration_s, 269);
        assert_eq!(rows[0].ext, "mp3");
        assert_eq!(rows[0].cover, "http://imge.kugou.com/stdmusic/240/x.jpg");
    }

    #[test]
    fn tracker_row_parses_and_requires_url() {
        assert!(tracker_row(&serde_json::json!({"url": ""})).is_none());
        let (url, ext, size, br) = tracker_row(&serde_json::json!({
            "url": "http://fs/1.flac", "extName": ".flac", "fileSize": 300, "bitRate": 999
        }))
        .unwrap();
        assert_eq!(url, "http://fs/1.flac");
        assert_eq!(ext, "flac");
        assert_eq!(size, 300);
        assert_eq!(br, 999);

        let (_, ext, _, _) = tracker_row(&serde_json::json!({"url": "http://fs/2"})).unwrap();
        assert_eq!(ext, "mp3", "extName 缺失默认 mp3");
    }

    #[test]
    fn br_chain_degrades() {
        assert_eq!(br_chain(Quality::Lossless), vec!["flac", "320", "128"]);
        assert_eq!(br_chain(Quality::K320), vec!["320", "128"]);
        assert_eq!(br_chain(Quality::K128), vec!["128"]);
        assert_eq!(br_chain(Quality::Auto), vec!["320", "128"]);
    }

    #[test]
    fn lyric_b64_decodes_utf8_and_tolerates_junk() {
        // "晴天" 的 base64
        let b64 = base64::engine::general_purpose::STANDARD.encode("[00:00.00]晴天");
        assert_eq!(decode_lyric_b64(&b64), "[00:00.00]晴天");
        assert_eq!(decode_lyric_b64(""), "");
        assert_eq!(decode_lyric_b64("!!!not-base64!!!"), "");
    }

    #[test]
    fn kw_for_squeezes_spaces() {
        // 原版是 f"{name} {singer}".strip()：只去首尾空白，中间保留一个空格。
        assert_eq!(kw_for(" 晴天 ", " 周杰伦 "), "晴天 周杰伦");
        assert_eq!(kw_for("", ""), "");
    }

    #[test]
    fn playlist_creator_of_reads_fields_and_upgrades_avatar() {
        let data = serde_json::json!({
            "total": 3,
            "nickname": "酷狗创建者",
            "user_pic": "http://imge.kugou.com/creator.jpg",
            "userid": "10086"
        });
        let obj = data.as_object().unwrap();
        let (nick, avatar, id) = playlist_creator_of(obj);
        assert_eq!(nick, "酷狗创建者");
        assert_eq!(avatar, "https://imge.kugou.com/creator.jpg");
        assert_eq!(id, "10086");
    }

    #[test]
    fn playlist_creator_of_leaves_empty_without_creator_fields() {
        let data = serde_json::json!({
            "total": 3,
            "info": [{ "hash": "abc", "filename": "晴天 - 周杰伦" }]
        });
        let obj = data.as_object().unwrap();
        let (nick, avatar, id) = playlist_creator_of(obj);
        assert!(nick.is_empty());
        assert!(avatar.is_empty());
        assert!(id.is_empty());
        assert!(!avatar.contains("info"));
    }
}
