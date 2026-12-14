//! 多源补全：歌词 / 封面 / 艺人图 / 专辑名（对应 Python `do_enrich` / `do_lyric` /
//! `_lyric_from_source` / `_kugou_lyric` / `_netease_lyric` / `_kugou_cover` /
//! `_netease_cover` / `_kuwo_cover` / `_artist_image` / `_lookup_album`）。
//!
//! 思路：同一个「歌名+歌手」并行问几个源，谁先给出可用结果就用谁。
//! 实测可用性（沿用原版结论）：酷狗歌词/封面、网易歌词/封面、酷我封面；
//! 酷我歌词接口已失效、咪咕歌词为空、QQ 搜索需要 cookie。

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    alias_of, clean_field, normalize_source, resolve, Ctx, Registry, ResolvePayload, Result,
    SourceError, KUGOU_UA, PREVIEW_UA,
};

/// 空结果不缓存的判据：歌词和封面都空 → 直接回给调用方，不写 6 小时。
const EMPTY_TTL_GUARD: bool = true;

/// `/enrich` 请求体。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EnrichPayload {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub lyric: String,
    #[serde(default)]
    pub cover: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnrichResult {
    pub lyric: String,
    #[serde(rename = "lyricSource")]
    pub lyric_source: String,
    pub cover: String,
    #[serde(rename = "coverSource")]
    pub cover_source: String,
    pub album: String,
    #[serde(rename = "artistImg")]
    pub artist_img: String,
    pub cached: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LyricResult {
    pub lyric: String,
    #[serde(rename = "hasLyric")]
    pub has_lyric: bool,
    pub source: String,
    #[serde(rename = "lyricSource")]
    pub lyric_source: String,
}

/// 缓存键：`歌名|歌手`，都转小写（同 Python `_enrich_key`）。
pub fn enrich_key(name: &str, singer: &str) -> String {
    format!(
        "{}|{}",
        name.trim().to_lowercase(),
        singer.trim().to_lowercase()
    )
}

/// 搜索关键词：歌名 + 歌手，空的不算（同 `_kw_for`）。
pub fn kw_for(name: &str, singer: &str) -> String {
    let parts: Vec<&str> = [name.trim(), singer.trim()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    parts.join(" ").trim().to_string()
}

/// `prefer` 解析：`auto`/空 → None；已知别名 → Some(alias)；其它 → 400。
pub fn parse_prefer(raw: &str) -> Result<Option<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(cls) = normalize_source(raw) {
        return Ok(Some(alias_of(cls)));
    }
    if raw.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    Err(SourceError::api(
        400,
        format!("unknown prefer: {raw:?} (netease|qq|kugou|kuwo|migu|auto)"),
    ))
}

/// 「未知专辑」这类占位没有意义，不要回写。
pub fn album_ok(album: &str) -> Option<String> {
    let album = album.trim();
    if album.is_empty() {
        return None;
    }
    if matches!(
        album.to_ascii_lowercase().as_str(),
        "未知专辑" | "null" | "none" | "unknown"
    ) {
        return None;
    }
    Some(album.to_string())
}

// ------------------------------------------------------------------ 单源取数

/// 酷狗歌手头像：拿来做播放页背景（搜索结果里的 `Singers[].Image`）。
pub async fn kugou_artist_image(ctx: &Ctx, name: &str) -> String {
    let kw = name.trim();
    if kw.is_empty() {
        return String::new();
    }
    let url = "https://songsearch.kugou.com/song_search_v2";
    let params = [
        ("keyword", kw),
        ("page", "1"),
        ("pagesize", "1"),
        ("platform", "WebFilter"),
        ("userid", "-1"),
        ("clientver", "2000"),
        ("iscorrection", "1"),
        ("privilege_filter", "0"),
    ];
    let resp = ctx
        .http
        .get(url)
        .query(&params)
        .header(reqwest::header::USER_AGENT, KUGOU_UA)
        .header(reqwest::header::REFERER, "https://www.kugou.com/")
        .timeout(Duration::from_secs(6))
        .send()
        .await;
    let Ok(resp) = resp else { return String::new() };
    let Ok(data) = resp.json::<Value>().await else {
        return String::new();
    };
    let Some(singers) = data
        .get("data")
        .and_then(|d| d.get("lists"))
        .and_then(|l| l.get(0))
        .and_then(|row| row.get("Singers"))
        .and_then(|s| s.as_array())
    else {
        return String::new();
    };
    for singer in singers {
        let img = singer
            .get("Image")
            .or_else(|| singer.get("Avatar"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !img.is_empty() {
            return img.replace("{size}", "480");
        }
    }
    String::new()
}

/// 按歌名+歌手查专辑名（网易搜索第一条的 `album.name`）。
pub async fn lookup_album(ctx: &Ctx, name: &str, singer: &str) -> String {
    let kw = kw_for(name, singer);
    if kw.is_empty() {
        return String::new();
    }
    let resp = ctx
        .http
        .get(crate::netease::SEARCH_API)
        .query(&[("s", kw.as_str()), ("type", "1"), ("limit", "1"), ("offset", "0")])
        .header(reqwest::header::USER_AGENT, PREVIEW_UA)
        .header(reqwest::header::REFERER, crate::netease::REFERER)
        .timeout(Duration::from_secs(8))
        .send()
        .await;
    let Ok(resp) = resp else { return String::new() };
    let Ok(data) = resp.json::<Value>().await else {
        return String::new();
    };
    let album = data
        .get("result")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.get(0))
        .and_then(|song| song.get("album"))
        .and_then(|a| a.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("");
    album_ok(album).unwrap_or_default()
}

// ------------------------------------------------------------------ enrich

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    LyricKugou,
    LyricNetease,
    CoverKugou,
    CoverNetease,
    CoverKuwo,
    Artist,
    Album,
}

fn spawn_job(
    set: &mut tokio::task::JoinSet<(Job, String)>,
    ctx: &Ctx,
    registry: &std::sync::Arc<Registry>,
    job: Job,
    name: &str,
    singer: &str,
) {
    let ctx = ctx.clone();
    let registry = registry.clone();
    let name = name.to_string();
    let singer = singer.to_string();
    set.spawn(async move {
        let value = match job {
            Job::LyricKugou => lyric_of(&ctx, &registry, "KugouMusicClient", &name, &singer).await,
            Job::LyricNetease => {
                lyric_of(&ctx, &registry, "NeteaseMusicClient", &name, &singer).await
            }
            Job::CoverKugou => cover_of(&ctx, &registry, "KugouMusicClient", &name, &singer).await,
            Job::CoverNetease => {
                cover_of(&ctx, &registry, "NeteaseMusicClient", &name, &singer).await
            }
            Job::CoverKuwo => cover_of(&ctx, &registry, "KuwoMusicClient", &name, &singer).await,
            Job::Artist => kugou_artist_image(&ctx, if singer.is_empty() { &name } else { &singer }).await,
            Job::Album => lookup_album(&ctx, &name, &singer).await,
        };
        (job, value)
    });
}

async fn lyric_of(
    ctx: &Ctx,
    registry: &Registry,
    class: &str,
    name: &str,
    singer: &str,
) -> String {
    // 注意：`class` 是 Python 侧类名（`NeteaseMusicClient`），必须走 `get`（内部 normalize），
    // 不能用 `get_key`（按注册短 key 精确匹配，类名查不到 → 直接返回空）。
    let Some(src) = registry.get(class) else {
        return String::new();
    };
    match tokio::time::timeout(Duration::from_secs(8), src.lyric(ctx, name, singer)).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    }
}

async fn cover_of(
    ctx: &Ctx,
    registry: &Registry,
    class: &str,
    name: &str,
    singer: &str,
) -> String {
    let Some(src) = registry.get(class) else {
        return String::new();
    };
    match tokio::time::timeout(Duration::from_secs(8), src.cover(ctx, name, singer)).await {
        Ok(Ok(url)) => url,
        _ => String::new(),
    }
}

/// `/enrich`：并行补齐歌词/封面/艺人图；已有值优先，不重复打源站。
pub async fn do_enrich(
    ctx: &Ctx,
    registry: std::sync::Arc<Registry>,
    payload: &EnrichPayload,
) -> EnrichResult {
    let name = clean_field(&payload.name);
    let singer = clean_field(&payload.singer);
    let album = clean_field(&payload.album);
    let given_lyric = payload.lyric.clone();
    let given_cover = payload.cover.clone();
    let key = enrich_key(&name, &singer);

    if let Some(value) = ctx.caches.get_enrich(&key) {
        if let Ok(mut cached) = serde_json::from_value::<EnrichResult>(value) {
            if given_lyric.trim().is_empty() == false && cached.lyric.is_empty() {
                cached.lyric = given_lyric;
            }
            if given_cover.trim().is_empty() == false && cached.cover.is_empty() {
                cached.cover = given_cover;
            }
            cached.cached = true;
            return cached;
        }
    }

    if name.is_empty() {
        return EnrichResult {
            lyric: given_lyric,
            lyric_source: String::new(),
            cover: given_cover,
            cover_source: String::new(),
            album,
            artist_img: String::new(),
            cached: false,
        };
    }

    let mut out = EnrichResult {
        lyric_source: if given_lyric.trim().is_empty() {
            String::new()
        } else {
            "source".to_string()
        },
        cover_source: if given_cover.trim().is_empty() {
            String::new()
        } else {
            "source".to_string()
        },
        lyric: given_lyric,
        cover: given_cover,
        album,
        artist_img: String::new(),
        cached: false,
    };

    let mut set: tokio::task::JoinSet<(Job, String)> = tokio::task::JoinSet::new();
    if out.lyric.trim().is_empty() {
        spawn_job(&mut set, ctx, &registry, Job::LyricKugou, &name, &singer);
        spawn_job(&mut set, ctx, &registry, Job::LyricNetease, &name, &singer);
    }
    if out.cover.trim().is_empty() {
        spawn_job(&mut set, ctx, &registry, Job::CoverKugou, &name, &singer);
        spawn_job(&mut set, ctx, &registry, Job::CoverNetease, &name, &singer);
        spawn_job(&mut set, ctx, &registry, Job::CoverKuwo, &name, &singer);
    }
    spawn_job(&mut set, ctx, &registry, Job::Artist, &name, &singer);
    if out.album.trim().is_empty() {
        spawn_job(&mut set, ctx, &registry, Job::Album, &name, &singer);
    }

    let deadline = Instant::now() + Duration::from_secs_f64(ctx.cfg.enrich_budget.max(2.0));
    while !set.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, set.join_next()).await {
            Ok(Some(Ok((job, value)))) => apply_job(&mut out, job, value),
            Ok(Some(Err(_))) => continue,
            Ok(None) => break,
            Err(_) => break,
        }
    }
    set.abort_all();

    // 空结果只回不存：源站抖动时别把「没歌词」钉死 6 小时。
    let empty = out.lyric.trim().is_empty() && out.cover.trim().is_empty();
    if !(EMPTY_TTL_GUARD && empty) {
        if let Ok(value) = serde_json::to_value(&out) {
            ctx.caches.put_enrich(&key, value);
        }
    }

    tracing::info!(
        "enrich name={:?} singer={:?} lyric={} cover={} artist={}",
        name,
        singer,
        if out.lyric_source.is_empty() {
            "-"
        } else {
            out.lyric_source.as_str()
        },
        if out.cover_source.is_empty() {
            "-"
        } else {
            out.cover_source.as_str()
        },
        !out.artist_img.is_empty()
    );
    out
}

fn apply_job(out: &mut EnrichResult, job: Job, value: String) {
    if value.trim().is_empty() {
        return;
    }
    match job {
        Job::LyricKugou if out.lyric.trim().is_empty() => {
            out.lyric = value;
            out.lyric_source = "kugou".to_string();
        }
        Job::LyricNetease if out.lyric.trim().is_empty() => {
            out.lyric = value;
            out.lyric_source = "netease".to_string();
        }
        Job::CoverKugou if out.cover.trim().is_empty() => {
            out.cover = value;
            out.cover_source = "kugou".to_string();
        }
        Job::CoverNetease if out.cover.trim().is_empty() => {
            out.cover = value;
            out.cover_source = "netease".to_string();
        }
        Job::CoverKuwo if out.cover.trim().is_empty() => {
            out.cover = value;
            out.cover_source = "kuwo".to_string();
        }
        Job::Artist if out.artist_img.trim().is_empty() => out.artist_img = value,
        Job::Album if out.album.trim().is_empty() => {
            if let Some(album) = album_ok(&value) {
                out.album = album;
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ lyric

/// 复用跨源能力，从指定源取词。
pub async fn lyric_from_source(
    ctx: &Ctx,
    registry: &Registry,
    prefer_alias: &str,
    name: &str,
    singer: &str,
    budget: Duration,
) -> String {
    let Some(cls) = normalize_source(prefer_alias) else {
        return String::new();
    };
    let alias = alias_of(cls);
    if alias == "netease" || alias == "kugou" {
        let Some(src) = registry.get_key(cls) else {
            return String::new();
        };
        return match tokio::time::timeout(budget, src.lyric(ctx, name, singer)).await {
            Ok(Ok(text)) => text,
            _ => String::new(),
        };
    }
    let kw = kw_for(name, singer);
    if kw.is_empty() {
        return String::new();
    }
    let Some(src) = registry.get_key(cls) else {
        return String::new();
    };
    let songs = match tokio::time::timeout(budget, src.search(ctx, &kw, 5)).await {
        Ok(Ok(songs)) => songs,
        _ => return String::new(),
    };
    for song in songs {
        if !resolve::name_match(name, &song.name) {
            continue;
        }
        if !singer.trim().is_empty() && !resolve::artist_match(singer, &song.singer) {
            continue;
        }
        if !song.lyric.trim().is_empty() {
            return song.lyric;
        }
    }
    String::new()
}

/// `/lyric`：prefer 指定源优先 → 条目本源 → 自动多源补全。
pub async fn do_lyric(
    ctx: &Ctx,
    registry: std::sync::Arc<Registry>,
    payload: &ResolvePayload,
) -> Result<LyricResult> {
    let mut name = clean_field(&payload.name);
    let mut singer = clean_field(&payload.singer);
    let prefer = parse_prefer(&payload.prefer_source)?;

    // 1) prefer 明确给出：先按 name+singer 去该源查词
    if let Some(prefer) = prefer.as_deref() {
        if prefer != "auto" {
            let text = lyric_from_source(
                ctx,
                &registry,
                prefer,
                &name,
                &singer,
                Duration::from_secs(6),
            )
            .await;
            if !text.trim().is_empty() {
                return Ok(LyricResult {
                    lyric: text,
                    has_lyric: true,
                    source: prefer.to_string(),
                    lyric_source: prefer.to_string(),
                });
            }
        }
    }

    // 2) 回落到 source 本条目的歌词
    let deadline = Instant::now() + Duration::from_secs(6);
    if let Ok((song, _class)) = resolve::resolve_pair(ctx, &registry, payload, deadline).await {
        if name.is_empty() {
            name = clean_field(&song.name);
        }
        if singer.is_empty() {
            singer = clean_field(&song.singer);
        }
        if !song.lyric.trim().is_empty() {
            let song_src = song.source.clone();
            return Ok(LyricResult {
                lyric: song.lyric,
                has_lyric: true,
                source: "source".to_string(),
                lyric_source: if song_src.is_empty() {
                    String::new()
                } else {
                    alias_of(&song_src)
                },
            });
        }
    }

    // 3) 自动兜底（酷狗 + 网易）
    let enriched = do_enrich(
        ctx,
        registry,
        &EnrichPayload {
            name: name.clone(),
            singer: singer.clone(),
            ..Default::default()
        },
    )
    .await;
    let has = !enriched.lyric.trim().is_empty();
    Ok(LyricResult {
        lyric: enriched.lyric,
        has_lyric: has,
        source: enriched.lyric_source.clone(),
        lyric_source: enriched.lyric_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrich_key_lowercases_and_trims() {
        assert_eq!(enrich_key(" 晴天 ", " 周杰伦 "), "晴天|周杰伦");
        assert_eq!(enrich_key("Hello", "Adele"), "hello|adele");
        assert_eq!(enrich_key("", ""), "|");
    }

    #[test]
    fn kw_for_joins_non_empty_parts() {
        assert_eq!(kw_for("晴天", "周杰伦"), "晴天 周杰伦");
        assert_eq!(kw_for("晴天", ""), "晴天");
        assert_eq!(kw_for("", "周杰伦"), "周杰伦");
        assert_eq!(kw_for("", ""), "");
        assert_eq!(kw_for("  晴天  ", "  周杰伦  "), "晴天 周杰伦");
    }

    #[test]
    fn parse_prefer_accepts_aliases_and_auto() {
        assert_eq!(parse_prefer("").unwrap(), None);
        assert_eq!(parse_prefer("auto").unwrap(), None);
        assert_eq!(parse_prefer("AUTO").unwrap(), None);
        assert_eq!(parse_prefer("netease").unwrap().as_deref(), Some("netease"));
        assert_eq!(parse_prefer("kugou").unwrap().as_deref(), Some("kugou"));
        let err = parse_prefer("spotify").unwrap_err();
        assert_eq!(err.status(), 400);
        assert!(err.to_string().contains("unknown prefer"));
    }

    #[test]
    fn album_ok_filters_placeholders() {
        assert_eq!(album_ok("十一月的萧邦").as_deref(), Some("十一月的萧邦"));
        assert_eq!(album_ok("  十一月的萧邦  ").as_deref(), Some("十一月的萧邦"));
        assert_eq!(album_ok(""), None);
        assert_eq!(album_ok("未知专辑"), None);
        assert_eq!(album_ok("null"), None);
        assert_eq!(album_ok("None"), None);
        assert_eq!(album_ok("unknown"), None);
    }

    fn empty_out() -> EnrichResult {
        EnrichResult::default()
    }

    #[test]
    fn apply_job_first_wins() {
        let mut out = empty_out();
        apply_job(&mut out, Job::LyricKugou, "".into());
        assert!(out.lyric.is_empty(), "空值不算命中");

        apply_job(&mut out, Job::LyricKugou, "[00:01]词".into());
        assert_eq!(out.lyric_source, "kugou");
        apply_job(&mut out, Job::LyricNetease, "[00:02]另一份".into());
        assert_eq!(out.lyric, "[00:01]词", "已有歌词不再被覆盖");
        assert_eq!(out.lyric_source, "kugou");

        apply_job(&mut out, Job::CoverNetease, "http://c/1.jpg".into());
        assert_eq!(out.cover_source, "netease");
        apply_job(&mut out, Job::CoverKuwo, "http://c/2.jpg".into());
        assert_eq!(out.cover, "http://c/1.jpg");

        apply_job(&mut out, Job::Artist, "http://a/1.jpg".into());
        assert_eq!(out.artist_img, "http://a/1.jpg");
        apply_job(&mut out, Job::Artist, "http://a/2.jpg".into());
        assert_eq!(out.artist_img, "http://a/1.jpg");

        apply_job(&mut out, Job::Album, "未知专辑".into());
        assert!(out.album.is_empty(), "占位专辑不写回");
        apply_job(&mut out, Job::Album, "十一月的萧邦".into());
        assert_eq!(out.album, "十一月的萧邦");
    }
}
