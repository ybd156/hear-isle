//! 咪咕直连。
//!
//! Python sidecar 里咪咕走的是 musicdl 的 `MiguMusicClient`（`_search_other_sources`），
//! 这里换成直连，语义对齐 musicdl 的三件事：搜索、换链（tone 降级）、歌词。
//!
//! 端点（2026-12 实测）：
//! - 搜索：`https://app.u.nf.migu.cn/pc/resource/song/item/search/v1.0`
//!   （`text`,`pageNo`,`pageSize=20`），返回根数组，带 `contentId`/`copyrightId`/
//!   `songName`/`singerList`/`album`/`img1..3`/`lrcUrl`。旧 `search_all.do`
//!   在部分出口（如 NAS）会返回空的 `{"code":"000000","info":"success"}`，
//!   所以优先用 PC 搜索；解析层仍兼容 `songResultData.result[]` 与 `musics[]`。
//! - 换链：`https://c.musicapp.migu.cn/strategy/listen-url/h5/v2.4`
//!   （`contentId`,`copyrightId`,`resourceType`,`toneFlag`），响应可能按
//!   `MAGIC + seed + cipher` 混淆，`data.url` 才是音频地址。
//! - 歌词：直接 GET 搜索行里的 `lyricUrl`（纯 LRC 文本）。
//!
//! 歌单：Python 版 `do_playlist` 只有酷我/酷狗/网易云三个分支，咪咕会落到网易云
//! 兜底，所以这里明确返回 `Unsupported`，由 playlist 调度层决定是否兜底。

use std::time::Duration;

use serde_json::Value;

use crate::quality::Quality;
use crate::{
    clean_field, squeeze_ws, Ctx, Playlist, PlaylistSearch, ResolveRequest, Result, Song, Source,
    SourceError, PREVIEW_UA,
};

pub const SEARCH_API: &str = "https://app.u.nf.migu.cn/pc/resource/song/item/search/v1.0";
/// 歌曲搜索单页上限。
pub const SEARCH_MAX_LIMIT: usize = 100;
/// 新搜索接口实际每页最多返回 20 条（pageSize 传更大也无效）。
const SEARCH_PAGE_SIZE: usize = 20;
pub const LISTEN_API: &str = "https://c.musicapp.migu.cn/strategy/listen-url/h5/v2.4";
pub const REFERER: &str = "https://h5.nf.migu.cn/";
/// PC 搜索接口要求的站点来源（与 v2.4 换链的 H5 来源不同）。
pub const SEARCH_REFERER: &str = "https://music.migu.cn/";
/// PC 搜索返回的封面是 `/data/oss/...` 相对路径，实际图片在 d 域名。
pub const COVER_BASE: &str = "https://d.musicapp.migu.cn";
/// v2.4 换链响应体的异或混淆密钥。
const LISTEN_KEY: &[u8] = b"Jk8qzuePiJ1qE3mDYhLQ3T73DtDoAhLP";
const LISTEN_MAGIC: [u8; 3] = [0xab, 0xcd, 0x01];

/// 咪咕搜索行。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MiguRow {
    /// 对前端公开的复合 id：`contentId:copyrightId`。
    pub id: String,
    pub content_id: String,
    pub copyright_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub duration_s: u32,
    pub cover: String,
    pub mp3: String,
    pub lyric_url: String,
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn num_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

/// 时长归一：>10000 视为毫秒，否则视为秒。
pub fn duration_secs(raw: u64) -> u32 {
    if raw == 0 {
        0
    } else if raw > 10_000 {
        (raw / 1000) as u32
    } else {
        raw as u32
    }
}

/// 前端只需传一个 id；把 contentId 与 copyrightId 一起编码进去，换链时再拆开。
pub fn encode_id(content_id: &str, copyright_id: &str) -> String {
    let c = content_id.trim();
    let r = copyright_id.trim();
    match (c.is_empty(), r.is_empty()) {
        (false, true) => c.to_string(),
        (true, false) => r.to_string(),
        (false, false) if c == r => c.to_string(),
        (false, false) => format!("{c}:{r}"),
        (true, true) => String::new(),
    }
}

/// 解析 `contentId:copyrightId`；没有冒号的旧 id 两边都当同一个值。
pub fn decode_id(raw: &str) -> (String, String) {
    let s = raw.trim();
    if let Some((c, r)) = s.split_once(':') {
        let c = c.trim();
        let r = r.trim();
        if c.is_empty() {
            (r.to_string(), r.to_string())
        } else if r.is_empty() {
            (c.to_string(), c.to_string())
        } else {
            (c.to_string(), r.to_string())
        }
    } else {
        (s.to_string(), s.to_string())
    }
}

fn joined_names(value: Option<&Value>) -> String {
    let Some(list) = value.and_then(Value::as_array) else {
        return String::new();
    };
    list.iter()
        .filter_map(|item| {
            let name = str_of(item.get("name"));
            let name = if name.is_empty() {
                str_of(Some(item))
            } else {
                name
            };
            (!name.is_empty()).then_some(name)
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

fn pick_cover(m: &Value) -> String {
    if let Some(items) = m.get("imgItems").and_then(Value::as_array) {
        for size in ["03", "02", "01"] {
            if let Some(url) = items
                .iter()
                .find(|item| str_of(item.get("imgSizeType")) == size)
                .map(|item| str_of(item.get("img")))
                .filter(|url| !url.is_empty())
            {
                return url;
            }
        }
        if let Some(url) = items
            .iter()
            .map(|item| str_of(item.get("img")))
            .find(|url| !url.is_empty())
        {
            return url;
        }
    }
    // PC 搜索行把封面拆成 img1/2/3（img3 最大）；旧形状用 cover。
    for key in ["img3", "img2", "img1", "cover"] {
        let url = str_of(m.get(key));
        if !url.is_empty() {
            return if url.starts_with('/') {
                format!("{COVER_BASE}{url}")
            } else {
                url
            };
        }
    }
    String::new()
}

/// 解析咪咕搜索结果；兼容 PC 根数组、`songResultData.result[]` 与老 `musics[]`。
pub fn search_rows(data: &Value) -> Vec<MiguRow> {
    let list = data
        .pointer("/songResultData/result")
        .and_then(Value::as_array)
        .or_else(|| data.get("musics").and_then(Value::as_array))
        .or_else(|| data.as_array());
    let Some(list) = list else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in list {
        let mut content_id = str_of(m.get("contentId"));
        let mut copyright_id = str_of(m.get("copyrightId"));
        if content_id.is_empty() && copyright_id.is_empty() {
            let old_id = str_of(m.get("id"));
            if content_id.is_empty() {
                content_id = old_id.clone();
            }
            if copyright_id.is_empty() {
                copyright_id = old_id;
            }
        }
        if content_id.is_empty() {
            content_id = copyright_id.clone();
        }
        if copyright_id.is_empty() {
            copyright_id = content_id.clone();
        }
        let id = encode_id(&content_id, &copyright_id);
        if id.is_empty() {
            continue;
        }
        let name = {
            let n = str_of(m.get("name"));
            if n.is_empty() {
                str_of(m.get("songName"))
            } else {
                n
            }
        };
        let singer = {
            let s = joined_names(m.get("singers"));
            if s.is_empty() {
                let s = joined_names(m.get("singerList"));
                if s.is_empty() {
                    let s = str_of(m.get("singerName"));
                    if s.is_empty() {
                        str_of(m.get("singer"))
                    } else {
                        s
                    }
                } else {
                    s
                }
            } else {
                s
            }
        };
        let album = m
            .get("albums")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .map(|a| str_of(a.get("name")))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| {
                let a = str_of(m.get("albumName"));
                if a.is_empty() {
                    str_of(m.get("album"))
                } else {
                    a
                }
            });
        out.push(MiguRow {
            id,
            content_id,
            copyright_id,
            name,
            singer,
            album,
            duration_s: duration_secs(num_of(m.get("duration"))),
            cover: pick_cover(m),
            mp3: str_of(m.get("mp3")),
            lyric_url: {
                let url = str_of(m.get("lyricUrl"));
                if url.is_empty() {
                    str_of(m.get("lrcUrl"))
                } else {
                    url
                }
            },
        });
    }
    out
}

/// 质量档位 → 咪咕 tone 序列（由高到低）。
pub fn tone_chain(quality: Quality) -> Vec<&'static str> {
    match quality {
        Quality::Lossless => vec!["SQ", "HQ", "PQ"],
        Quality::K320 => vec!["HQ", "PQ"],
        Quality::K128 => vec!["PQ"],
        Quality::Auto => vec!["HQ", "PQ"],
    }
}

/// tone → 扩展名（SQ 一般是 flac，其余 mp3）。
pub fn tone_ext(tone: &str) -> &'static str {
    if tone.eq_ignore_ascii_case("SQ") {
        "flac"
    } else {
        "mp3"
    }
}

/// 解密 v2.4 换链响应体；未混淆的响应原样返回。
pub fn decrypt_listen_body(raw: &[u8]) -> String {
    if raw.len() >= 4 && raw[..3] == LISTEN_MAGIC {
        let seed = raw[3];
        let plain: Vec<u8> = raw[4..]
            .iter()
            .enumerate()
            .map(|(i, b)| {
                b.wrapping_add(seed)
                    .wrapping_sub(LISTEN_KEY[i % LISTEN_KEY.len()])
            })
            .collect();
        String::from_utf8_lossy(&plain).into_owned()
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

/// 从 302 `Location` 或换链 JSON（`/data/url`，兼容根 `url`）里抠音频地址。
pub fn listen_url(location: Option<&str>, body: &Value) -> String {
    if let Some(loc) = location {
        let loc = loc.trim();
        if loc.starts_with("http") {
            return loc.to_string();
        }
    }
    let from_json = {
        let u = str_of(body.get("url"));
        if u.is_empty() {
            str_of(body.pointer("/data/url"))
        } else {
            u
        }
    };
    if from_json.starts_with("http") {
        return from_json;
    }
    String::new()
}

fn song_from_row(row: &MiguRow) -> Song {
    let has_direct = !row.mp3.is_empty();
    Song {
        source: crate::KEY_MG.to_string(),
        id: row.id.clone(),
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
        download_url: row.mp3.clone(),
        bitrate: 0,
        size: None,
        lyric: String::new(),
        headers: vec![
            ("User-Agent".to_string(), PREVIEW_UA.to_string()),
            ("Referer".to_string(), REFERER.to_string()),
        ],
    }
    .tap_has_direct(has_direct)
}

/// 小工具：搜索结果带直链时把 bitrate 估成 128k 起步，方便前端展示。
trait TapDirect {
    fn tap_has_direct(self, has_direct: bool) -> Self;
}

impl TapDirect for Song {
    fn tap_has_direct(mut self, has_direct: bool) -> Self {
        if has_direct && self.bitrate == 0 {
            self.bitrate = 128_000;
        }
        self
    }
}

pub struct Migu {
    /// 搜索、换链、歌词共用的客户端。
    client: reqwest::Client,
}

impl Default for Migu {
    fn default() -> Self {
        Migu::new()
    }
}

impl Migu {
    pub fn new() -> Self {
        Self::with_policy(crate::http::ProxyMode::Env, "", true)
    }

    /// 按代理策略构造。
    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, PREVIEW_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        Migu { client }
    }

    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        map.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(PREVIEW_UA),
        );
        map.insert(
            reqwest::header::REFERER,
            reqwest::header::HeaderValue::from_static(REFERER),
        );
        for (name, value) in [
            ("Origin", "https://h5.nf.migu.cn"),
            ("ua", "Android_migu"),
            ("version", "6.8.8"),
            ("channel", "014021I"),
            ("subchannel", "014021I"),
            ("Content-Type", "application/json;charset=UTF-8"),
            ("birth", "h5page"),
            ("signature", "1"),
        ] {
            map.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                reqwest::header::HeaderValue::from_static(value),
            );
        }
        map
    }

    /// PC 搜索接口的请求头：在公共头基础上把来源换成 PC 站点。
    fn search_headers(&self) -> reqwest::header::HeaderMap {
        let mut map = self.headers();
        map.insert(
            reqwest::header::REFERER,
            reqwest::header::HeaderValue::from_static(SEARCH_REFERER),
        );
        map.insert(
            reqwest::header::HeaderName::from_static("origin"),
            reqwest::header::HeaderValue::from_static("https://music.migu.cn"),
        );
        map
    }

    fn timeout(&self, ctx: &Ctx) -> Duration {
        // 单次上游请求硬上限 8s。
        crate::source_timeout(ctx)
    }

    async fn search_first(&self, ctx: &Ctx, keyword: &str) -> Vec<MiguRow> {
        let resp = self
            .client
            .get(SEARCH_API)
            .query(&[
                ("text", keyword.to_string()),
                ("pageNo", "1".to_string()),
                ("pageSize", SEARCH_PAGE_SIZE.to_string()),
            ])
            .headers(self.search_headers())
            .timeout(self.timeout(ctx))
            .send()
            .await;
        let Ok(resp) = resp else { return Vec::new() };
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        search_rows(&data)
    }

    /// 换链（tone 降级）。全部失败返回 `Ok(None)`。
    pub async fn direct(
        &self,
        ctx: &Ctx,
        content_id: &str,
        copyright_id: &str,
        quality: Quality,
    ) -> Result<Option<Song>> {
        let cid = content_id.trim();
        if cid.is_empty() {
            return Ok(None);
        }
        let rid = {
            let r = copyright_id.trim();
            if r.is_empty() {
                cid
            } else {
                r
            }
        };
        let id = encode_id(cid, rid);
        for tone in tone_chain(quality) {
            let resource_type = if tone.eq_ignore_ascii_case("SQ") {
                "E"
            } else {
                "2"
            };
            let resp = self
                .client
                .get(LISTEN_API)
                .query(&[
                    ("contentId", cid.to_string()),
                    ("copyrightId", rid.to_string()),
                    ("resourceType", resource_type.to_string()),
                    ("netType", "01".to_string()),
                    ("toneFlag", tone.to_string()),
                    ("scene", String::new()),
                    ("lowerQualityContentId", cid.to_string()),
                ])
                .headers(self.headers())
                .timeout(self.timeout(ctx))
                .send()
                .await;
            let Ok(resp) = resp else { continue };
            if !resp.status().is_success() {
                continue;
            }
            let raw = resp.bytes().await.unwrap_or_default();
            let text = decrypt_listen_body(&raw);
            let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let mut url = str_of(body.pointer("/data/url"));
            if url.is_empty() {
                continue;
            }
            // 匿名 v2.4 的 SQ/HQ 常返回 128k 路径；同一文件名的 320k 路径通常可直接取。
            if !tone.eq_ignore_ascii_case("PQ") && url.contains("MP3_128_16_Stero") {
                url = url.replace("MP3_128_16_Stero", "MP3_320_16_Stero");
            }
            let ext = if url.contains(".flac") || url.contains("FLAC") {
                "flac"
            } else {
                "mp3"
            };
            let bitrate = if ext == "flac" {
                999_000
            } else if url.contains("MP3_320") {
                320_000
            } else {
                128_000
            };
            return Ok(Some(Song {
                source: crate::KEY_MG.to_string(),
                id: id.clone(),
                name: String::new(),
                singer: String::new(),
                album: String::new(),
                ext: ext.to_string(),
                duration_s: None,
                cover: String::new(),
                download_url: url,
                bitrate,
                size: None,
                lyric: String::new(),
                headers: vec![
                    ("User-Agent".to_string(), PREVIEW_UA.to_string()),
                    ("Referer".to_string(), REFERER.to_string()),
                ],
            }));
        }
        Ok(None)
    }
}

impl Source for Migu {
    fn key(&self) -> &'static str {
        crate::KEY_MG
    }

    fn label(&self) -> &'static str {
        "咪咕"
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
            // 新接口固定每页最多 20 条（pageSize 传更大也无效）；pageNo 从 1 开始。
            // 按 20 条对齐页号，再在本地切掉页内偏移，want > 20 时继续翻页。
            let mut page = offset / SEARCH_PAGE_SIZE + 1;
            let first_page = page;
            let skip = offset % SEARCH_PAGE_SIZE;
            let mut rows: Vec<MiguRow> = Vec::new();
            loop {
                let sent = self
                    .client
                    .get(SEARCH_API)
                    .query(&[
                        ("text", kw.to_string()),
                        ("pageNo", page.to_string()),
                        ("pageSize", SEARCH_PAGE_SIZE.to_string()),
                    ])
                    .headers(self.search_headers())
                    .timeout(self.timeout(ctx))
                    .send()
                    .await;
                let resp = match sent {
                    Ok(resp) => resp,
                    // 首页失败照常上报；后续页失败时保留已拿到的结果。
                    Err(err) if page == first_page => return Err(err.into()),
                    Err(_) => break,
                };
                let data: Value = resp.json().await.unwrap_or(Value::Null);
                let got = search_rows(&data);
                let got_len = got.len();
                rows.extend(got);
                if rows.len() >= skip + want || got_len < SEARCH_PAGE_SIZE {
                    break;
                }
                page += 1;
            }
            if skip > 0 {
                if skip >= rows.len() {
                    return Ok(Vec::new());
                }
                rows.drain(..skip);
            }
            Ok(rows.iter().take(want).map(song_from_row).collect())
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: ResolveRequest<'a>,
    ) -> crate::BoxFut<'a, Result<Song>> {
        Box::pin(async move {
            if req.id.trim().is_empty() {
                return Err(SourceError::api(400, "migu: missing id"));
            }
            let (content_id, copyright_id) = decode_id(req.id);
            if content_id.is_empty() {
                return Err(SourceError::api(400, "migu: missing contentId"));
            }
            let Some(mut song) = self
                .direct(ctx, &content_id, &copyright_id, req.quality)
                .await?
            else {
                return Err(SourceError::not_found(format!(
                    "migu: no playable url for {}",
                    req.id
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
                song.name = req.id.to_string();
            }
            Ok(song)
        })
    }

    fn lyric<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!(
                "{} {}",
                clean_field(name),
                clean_field(singer)
            ));
            if kw.is_empty() {
                return Ok(String::new());
            }
            let Some(row) = self
                .search_first(ctx, &kw)
                .await
                .into_iter()
                .find(|r| !r.lyric_url.is_empty())
            else {
                return Ok(String::new());
            };
            let resp = self
                .client
                .get(&row.lyric_url)
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            let Ok(resp) = resp else { return Ok(String::new()) };
            Ok(resp.text().await.unwrap_or_default())
        })
    }

    fn cover<'a>(
        &'a self,
        ctx: &'a Ctx,
        name: &'a str,
        singer: &'a str,
    ) -> crate::BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let kw = squeeze_ws(&format!(
                "{} {}",
                clean_field(name),
                clean_field(singer)
            ));
            if kw.is_empty() {
                return Ok(String::new());
            }
            Ok(self
                .search_first(ctx, &kw)
                .await
                .into_iter()
                .map(|r| r.cover)
                .find(|c| !c.is_empty())
                .unwrap_or_default())
        })
    }

    fn playlist_search<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _keyword: &'a str,
        _limit: usize,
    ) -> crate::BoxFut<'a, Result<PlaylistSearch>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "migu: playlist search not implemented (sidecar fell back to netease)".to_string(),
            ))
        })
    }

    fn playlist<'a>(&'a self, _ctx: &'a Ctx, _id: &'a str) -> crate::BoxFut<'a, Result<Playlist>> {
        Box::pin(async move {
            Err(SourceError::unsupported(
                "migu: playlist detail not implemented (sidecar fell back to netease)".to_string(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_rows_maps_fields() {
        let data = serde_json::json!({"songResultData": {"result": [{
            "contentId": "600902000006889366",
            "copyrightId": "60054701923",
            "name": "晴天",
            "singers": [{"name": "周杰伦"}],
            "albums": [{"name": "叶惠美"}],
            "duration": 269000,
            "imgItems": [
                {"imgSizeType": "01", "img": "http://c/small.jpg"},
                {"imgSizeType": "03", "img": "http://c/big.jpg"}
            ],
            "lyricUrl": "https://c.migu.cn/lyric/1.lrc",
            "mp3": "http://m/1.mp3"
        }]}});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "600902000006889366:60054701923");
        assert_eq!(rows[0].content_id, "600902000006889366");
        assert_eq!(rows[0].copyright_id, "60054701923");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].duration_s, 269);
        assert_eq!(rows[0].cover, "http://c/big.jpg");
        assert_eq!(rows[0].lyric_url, "https://c.migu.cn/lyric/1.lrc");
        assert_eq!(rows[0].mp3, "http://m/1.mp3");
    }

    #[test]
    fn search_rows_parses_pc_root_array() {
        // 咪咕 PC 搜索接口直接返回数组，字段名也与 H5 search_all.do 不同。
        let data = serde_json::json!([{
            "contentId": "600902000006889366",
            "copyrightId": "60054701923",
            "songName": "晴天",
            "singerList": [{"name": "周杰伦"}],
            "album": "叶惠美",
            "duration": "270",
            "img1": "/data/oss/1.jpg",
            "img3": "/data/oss/3.jpg",
            "lrcUrl": "https://d.migu.cn/lrc/1.lrc"
        }]);
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "600902000006889366:60054701923");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].album, "叶惠美");
        assert_eq!(rows[0].duration_s, 270);
        assert_eq!(
            rows[0].cover, "https://d.musicapp.migu.cn/data/oss/3.jpg",
            "img3 优先，相对路径补全到 d 域名"
        );
        assert_eq!(rows[0].lyric_url, "https://d.migu.cn/lrc/1.lrc");
    }

    #[test]
    fn search_rows_falls_back_id_to_copyright() {
        let data = serde_json::json!({"musics": [{
            "copyrightId": "C1", "songName": "x", "singer": "A", "duration": "269000"
        }]});
        let rows = search_rows(&data);
        assert_eq!(rows[0].id, "C1");
        assert_eq!(rows[0].content_id, "C1");
        assert_eq!(rows[0].copyright_id, "C1");
        assert_eq!(rows[0].singer, "A", "singerName 缺失退 singer");
        assert_eq!(rows[0].duration_s, 269, "毫秒归一成秒");
    }

    #[test]
    fn encode_decode_id_roundtrip() {
        assert_eq!(encode_id("C1", "R1"), "C1:R1");
        assert_eq!(encode_id("same", "same"), "same");
        assert_eq!(decode_id("C1:R1"), ("C1".to_string(), "R1".to_string()));
        assert_eq!(decode_id("legacy"), ("legacy".to_string(), "legacy".to_string()));
        assert_eq!(encode_id("C1", ""), "C1");
    }

    #[test]
    fn search_rows_skips_without_id() {
        let data = serde_json::json!({"musics": [{"songName": "no id"}]});
        assert!(search_rows(&data).is_empty());
        assert!(search_rows(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn duration_normalization() {
        assert_eq!(duration_secs(0), 0);
        assert_eq!(duration_secs(269), 269);
        assert_eq!(duration_secs(269_000), 269);
        assert_eq!(duration_secs(10_001), 10);
    }

    #[test]
    fn tone_chain_degrades() {
        assert_eq!(tone_chain(Quality::Lossless), vec!["SQ", "HQ", "PQ"]);
        assert_eq!(tone_chain(Quality::K320), vec!["HQ", "PQ"]);
        assert_eq!(tone_chain(Quality::K128), vec!["PQ"]);
        assert_eq!(tone_ext("SQ"), "flac");
        assert_eq!(tone_ext("hq"), "mp3");
    }

    #[test]
    fn listen_url_prefers_location_then_json() {
        assert_eq!(
            listen_url(Some("http://fs/1.flac"), &Value::Null),
            "http://fs/1.flac"
        );
        assert_eq!(
            listen_url(None, &serde_json::json!({"data": {"url": "http://fs/2.mp3"}})),
            "http://fs/2.mp3"
        );
        assert_eq!(
            listen_url(None, &serde_json::json!({"url": "http://fs/3.mp3"})),
            "http://fs/3.mp3"
        );
        assert_eq!(listen_url(Some("/relative"), &Value::Null), "");
        assert_eq!(listen_url(None, &Value::Null), "");
    }

    #[test]
    fn decrypt_listen_body_roundtrip() {
        let plain = r#"{"code":"000000","data":{"url":"http://x/1.mp3"}}"#;
        let seed = 0x5au8;
        let mut raw = LISTEN_MAGIC.to_vec();
        raw.push(seed);
        raw.extend(plain.as_bytes().iter().enumerate().map(|(i, b)| {
            b.wrapping_sub(seed)
                .wrapping_add(LISTEN_KEY[i % LISTEN_KEY.len()])
        }));
        assert_eq!(decrypt_listen_body(&raw), plain);
        assert_eq!(decrypt_listen_body(plain.as_bytes()), plain);
    }

    #[test]
    fn song_from_row_sets_direct_flag() {
        let row = MiguRow {
            id: "1".into(),
            content_id: "1".into(),
            copyright_id: "1".into(),
            name: "n".into(),
            singer: "s".into(),
            album: "a".into(),
            duration_s: 200,
            cover: "c".into(),
            mp3: "http://m/1.mp3".into(),
            lyric_url: String::new(),
        };
        let song = song_from_row(&row);
        assert_eq!(song.download_url, "http://m/1.mp3");
        assert_eq!(song.bitrate, 128_000, "有直链时给个起步码率");
        assert_eq!(song.duration_s, Some(200));

        let mut row2 = row.clone();
        row2.mp3 = String::new();
        let song2 = song_from_row(&row2);
        assert!(song2.download_url.is_empty());
        assert_eq!(song2.bitrate, 0);
    }
}
