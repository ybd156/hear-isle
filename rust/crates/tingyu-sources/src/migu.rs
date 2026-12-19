//! 咪咕直连。
//!
//! Python sidecar 里咪咕走的是 musicdl 的 `MiguMusicClient`（`_search_other_sources`），
//! 这里换成直连，语义对齐 musicdl 的三件事：搜索、换链（tone 降级）、歌词。
//!
//! 端点：
//! - 搜索：`https://m.music.migu.cn/migu/remoting/scr_search_tag`
//!   （`keyword`,`type=2`,`rows`,`pgc=1`），`musics[]` 里带 `id`/`copyrightId`/
//!   `songName`/`singerName`/`albumName`/`mp3`/`cover`/`duration`。
//! - 换链：`https://app.c.nf.migu.cn/MIGUM2.0/v1.0/content/sub/listenSong.do`
//!   （`toneFlag` 取 `SQ`/`HQ`/`PQ`，`resourceType=2`），成功时 **302** 到真实音频，
//!   所以要手动跟 `Location`。
//! - 歌词：`https://music.migu.cn/v3/api/music/audioPlayer/getLyric?copyrightId=`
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

pub const SEARCH_API: &str = "https://m.music.migu.cn/migu/remoting/scr_search_tag";
/// 歌曲搜索单页上限。
pub const SEARCH_MAX_LIMIT: usize = 100;
pub const LISTEN_API: &str = "https://app.c.nf.migu.cn/MIGUM2.0/v1.0/content/sub/listenSong.do";
pub const LYRIC_API: &str = "https://music.migu.cn/v3/api/music/audioPlayer/getLyric";
pub const REFERER: &str = "https://m.music.migu.cn/";

/// 咪咕搜索行。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MiguRow {
    pub id: String,
    pub copyright_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub duration_s: u32,
    pub cover: String,
    pub mp3: String,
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

/// 解析 `scr_search_tag` 响应。
pub fn search_rows(data: &Value) -> Vec<MiguRow> {
    let musics = data
        .get("musics")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for m in musics {
        let id = {
            let a = str_of(m.get("id"));
            if a.is_empty() {
                str_of(m.get("copyrightId"))
            } else {
                a
            }
        };
        if id.is_empty() {
            continue;
        }
        out.push(MiguRow {
            id,
            copyright_id: {
                let c = str_of(m.get("copyrightId"));
                if c.is_empty() {
                    str_of(m.get("id"))
                } else {
                    c
                }
            },
            name: str_of(m.get("songName")),
            singer: {
                let s = str_of(m.get("singerName"));
                if s.is_empty() {
                    str_of(m.get("singer"))
                } else {
                    s
                }
            },
            album: str_of(m.get("albumName")),
            duration_s: duration_secs(num_of(m.get("duration"))),
            cover: str_of(m.get("cover")),
            mp3: str_of(m.get("mp3")),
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

/// 从 listenSong 的 302 `Location` 或 JSON 体里抠音频地址。
pub fn listen_url(location: Option<&str>, body: &Value) -> String {
    if let Some(loc) = location {
        let loc = loc.trim();
        if loc.starts_with("http") {
            return loc.to_string();
        }
    }
    let from_json = str_of(body.get("url"));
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
    /// 跟随重定向的客户端（取歌词/搜索）。
    client: reqwest::Client,
    /// 不跟随重定向的客户端（listenSong 靠 302 拿直链）。
    no_redirect: reqwest::Client,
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

    /// 按代理策略构造。两个 client（普通 / 不跟随重定向）共用同一策略。
    pub fn with_policy(mode: crate::http::ProxyMode, url: &str, allow: bool) -> Self {
        let client = crate::http::build(mode, url, PREVIEW_UA, allow)
            .unwrap_or_else(|_| reqwest::Client::new());
        let no_redirect = crate::http::build_with(mode, url, PREVIEW_UA, allow, true)
            .unwrap_or_else(|_| reqwest::Client::new());
        Migu {
            client,
            no_redirect,
        }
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
        map
    }

    fn timeout(&self, ctx: &Ctx) -> Duration {
        Duration::from_secs_f64(ctx.cfg.http_timeout.max(8.0))
    }

    /// 换链（tone 降级）。全部失败返回 `Ok(None)`。
    pub async fn direct(&self, ctx: &Ctx, copyright_id: &str, quality: Quality) -> Result<Option<Song>> {
        let cid = copyright_id.trim();
        if cid.is_empty() {
            return Ok(None);
        }
        for tone in tone_chain(quality) {
            let resp = self
                .no_redirect
                .get(LISTEN_API)
                .query(&[
                    ("toneFlag", tone.to_string()),
                    ("netType", "00".to_string()),
                    ("userId", "0".to_string()),
                    ("ua", "Android_migu".to_string()),
                    ("channel", "0".to_string()),
                    ("copyrightId", cid.to_string()),
                    ("contentId", cid.to_string()),
                    ("resourceType", "2".to_string()),
                ])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            let Ok(resp) = resp else { continue };
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body: Value = if location.is_some() {
                Value::Null
            } else {
                resp.json().await.unwrap_or(Value::Null)
            };
            let url = listen_url(location.as_deref(), &body);
            if url.is_empty() {
                continue;
            }
            return Ok(Some(Song {
                source: crate::KEY_MG.to_string(),
                id: cid.to_string(),
                name: String::new(),
                singer: String::new(),
                album: String::new(),
                ext: tone_ext(tone).to_string(),
                duration_s: None,
                cover: String::new(),
                download_url: url,
                bitrate: match tone {
                    "SQ" => 999_000,
                    "HQ" => 320_000,
                    _ => 128_000,
                },
                size: None,
                lyric: String::new(),
                headers: vec![
                    ("User-Agent".to_string(), PREVIEW_UA.to_string()),
                    ("Referer".to_string(), REFERER.to_string()),
                ],
            }));
        }
        let _ = ctx;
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
            // 分页接口的 `pageNo` 从 1 开始，`pageSize` 与本地页大小对齐；
            // 页内偏移在本地切掉，保证任意 offset 都正确。
            let (page, skip) = crate::page_and_skip(want, offset);
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("keyword", kw.to_string()),
                    ("type", "2".to_string()),
                    ("rows", want.to_string()),
                    ("pgc", "1".to_string()),
                    ("pageNo", page.to_string()),
                    ("pageSize", want.to_string()),
                ])
                .headers(self.headers())
                .timeout(self.timeout(ctx))
                .send()
                .await?;
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            let mut rows = search_rows(&data);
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
                return Err(SourceError::api(400, "migu: missing copyrightId"));
            }
            let Some(mut song) = self.direct(ctx, req.id, req.quality).await? else {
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
            // 先搜出 copyrightId，再取词。
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("keyword", kw),
                    ("type", "2".to_string()),
                    ("rows", "3".to_string()),
                    ("pgc", "1".to_string()),
                ])
                .headers(self.headers())
                .timeout(self.timeout(ctx))
                .send()
                .await;
            let Ok(resp) = resp else { return Ok(String::new()) };
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            let Some(row) = search_rows(&data).into_iter().next() else {
                return Ok(String::new());
            };
            let resp = self
                .client
                .get(LYRIC_API)
                .query(&[("copyrightId", row.copyright_id)])
                .headers(self.headers())
                .timeout(Duration::from_secs(8))
                .send()
                .await;
            let Ok(resp) = resp else { return Ok(String::new()) };
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            Ok(str_of(data.get("lyric")))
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
            let resp = self
                .client
                .get(SEARCH_API)
                .query(&[
                    ("keyword", kw),
                    ("type", "2".to_string()),
                    ("rows", "3".to_string()),
                    ("pgc", "1".to_string()),
                ])
                .headers(self.headers())
                .timeout(self.timeout(ctx))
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
        let data = serde_json::json!({"musics": [{
            "id": "60054701923",
            "copyrightId": "60054701923",
            "songName": "晴天",
            "singerName": "周杰伦",
            "albumName": "叶惠美",
            "duration": 269,
            "cover": "http://c/1.jpg",
            "mp3": "http://m/1.mp3"
        }]});
        let rows = search_rows(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "60054701923");
        assert_eq!(rows[0].name, "晴天");
        assert_eq!(rows[0].singer, "周杰伦");
        assert_eq!(rows[0].duration_s, 269);
        assert_eq!(rows[0].cover, "http://c/1.jpg");
        assert_eq!(rows[0].mp3, "http://m/1.mp3");
    }

    #[test]
    fn search_rows_falls_back_id_to_copyright() {
        let data = serde_json::json!({"musics": [{
            "copyrightId": "C1", "songName": "x", "singer": "A", "duration": "269000"
        }]});
        let rows = search_rows(&data);
        assert_eq!(rows[0].id, "C1");
        assert_eq!(rows[0].copyright_id, "C1");
        assert_eq!(rows[0].singer, "A", "singerName 缺失退 singer");
        assert_eq!(rows[0].duration_s, 269, "毫秒归一成秒");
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
            listen_url(None, &serde_json::json!({"url": "http://fs/2.mp3"})),
            "http://fs/2.mp3"
        );
        assert_eq!(listen_url(Some("/relative"), &Value::Null), "");
        assert_eq!(listen_url(None, &Value::Null), "");
    }

    #[test]
    fn song_from_row_sets_direct_flag() {
        let row = MiguRow {
            id: "1".into(),
            copyright_id: "1".into(),
            name: "n".into(),
            singer: "s".into(),
            album: "a".into(),
            duration_s: 200,
            cover: "c".into(),
            mp3: "http://m/1.mp3".into(),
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
