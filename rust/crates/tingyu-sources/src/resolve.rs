//! 直链解析：质量降级链 + 同源回源 + 跨源兜底（对应 Python
//! `do_resolve` / `resolve_pair` / `resolve_song` / `_fallback_resolve` /
//! `_search_other_sources` / `_pick_fallback_song` / `_name_match` /
//! `_artist_match` / `_norm_title`）。
//!
//! 预算语义与 Python 一致：整次 `/resolve` 只有一个 deadline，主源、回源搜索、
//! 跨源兜底都从这份预算里扣，避免「找不到的歌」拖到 24s 才回错。

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::quality::{self, Quality};
use crate::{
    alias_of, clean_field, normalize_source, within_budget, Ctx, ErrorKind, Item, Registry,
    ResolveRequest, Result, Song, SourceError, FALLBACK_ORDER, OTHER_SOURCE_ORDER,
};

/// `/resolve` 请求体。
#[derive(Debug, Clone, Default)]
pub struct ResolvePayload {
    pub token: String,
    pub source: String,
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    /// `lossless` / `320k` / `128k` / `auto`。
    pub quality: String,
    pub prefer_source: String,
    pub prefer_format: String,
}

/// `/resolve` 结果。
#[derive(Debug, Clone, Default)]
pub struct ResolveOutcome {
    pub item: Item,
    /// 是否走了跨源兜底。
    pub fallback: bool,
    /// 最终命中的规范类名。
    pub class: String,
}

// ------------------------------------------------------------------ 名称匹配

/// 去掉 `（…）` `(…)` `[…]` `【…】` 这类补充说明。
fn strip_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '（' | '(' | '[' | '【' => depth += 1,
            '）' | ')' | ']' | '】' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    // 没有开括号的孤立右括号不是补充说明，原样保留。
                    out.push(ch);
                }
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// 歌名归一化：去括号补充说明（原唱/伴奏/现场版…）、去空白与标点、转小写。
pub fn norm_title(text: &str) -> String {
    strip_brackets(text)
        .chars()
        .filter(|c| !c.is_whitespace())
        .filter(|c| !matches!(c, '-' | '_' | '·' | '、' | ',' | '，' | '.' | '。' | '!' | '！' | '?' | '？' | '\'' | '"' | '“' | '”' | '‘' | '’'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 判断搜索结果是不是同一首歌：归一化后互相包含，且长度差不超过一半。
///
/// 只用前缀判断会把「不存在的歌曲名」匹配到「不存在的」，兜底等于乱给歌。
pub fn name_match(name: &str, title: &str) -> bool {
    let a = norm_title(name);
    let b = norm_title(title);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (short, long) = if a.chars().count() <= b.chars().count() {
        (a.as_str(), b.as_str())
    } else {
        (b.as_str(), a.as_str())
    };
    if !long.contains(short) {
        return false;
    }
    let (sl, ll) = (short.chars().count() as f64, long.chars().count() as f64);
    if ll == 0.0 {
        return false;
    }
    sl / ll >= 0.5
}

/// 歌手是否对得上（"周杰伦" vs "周杰伦 / 方文山" 算命中）。
pub fn artist_match(want: &str, got: &str) -> bool {
    let a = norm_title(want);
    let b = norm_title(got);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    b.contains(&a) || a.contains(&b)
}

/// 从一堆搜索结果里挑第一首「有直链、歌名对得上、歌手也对得上」的。
///
/// 只校验歌名会让「水手」换到「水手 (Live)」甚至同名翻唱；宁可这一首播不出来，
/// 也不要播错歌。
pub fn pick_fallback_song<'a>(songs: &'a [Song], name: &str, singer: &str) -> Option<&'a Song> {
    songs.iter().find(|song| {
        song.has_url()
            && name_match(name, &song.name)
            && (singer.trim().is_empty() || artist_match(singer, &song.singer))
    })
}

// ------------------------------------------------------------------ 预算工具

fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn min_dur(a: Duration, b: Duration) -> Duration {
    if a < b {
        a
    } else {
        b
    }
}

fn secs(v: f64) -> Duration {
    Duration::from_secs_f64(v.max(0.0))
}

// ------------------------------------------------------------------ 同源回源

/// 拿到可下载的 Song：先查缓存，再按 id 回源搜索（`resolve_song`）。
///
/// 缓存里那条可能是「当时换不到直链」时存下的，不能直接拿去下载，
/// 否则同一首歌在 TTL 内会稳定 502。
pub async fn resolve_song(
    ctx: &Ctx,
    registry: &Registry,
    class: &str,
    sid: &str,
    name: &str,
    singer: &str,
) -> Result<Song> {
    let sid = sid.trim();
    let mut stale: Option<Song> = None;
    if !sid.is_empty() {
        if let Some(cached) = ctx.caches.get_song(class, sid) {
            if cached.has_url() {
                return Ok(cached);
            }
            stale = Some(cached);
        }
    }

    let mut keywords: Vec<String> = Vec::new();
    for candidate in [
        clean_field(name),
        format!("{} {}", clean_field(name), clean_field(singer)).trim().to_string(),
        clean_field(singer),
    ] {
        let candidate = candidate.trim().to_string();
        if !candidate.is_empty() && !keywords.contains(&candidate) {
            keywords.push(candidate);
        }
    }

    let Some(source) = registry.get_key(class) else {
        return Err(SourceError::unsupported(format!(
            "source {class} is not registered"
        )));
    };

    if keywords.is_empty() {
        if !sid.is_empty() {
            return Err(SourceError::api(
                404,
                format!("song {sid} not found on {}", alias_of(class)),
            ));
        }
        return Err(SourceError::api(400, "id/name 至少需要一个"));
    }

    let limit = ctx.cfg.limit_default.max(10);
    for keyword in &keywords {
        let songs = source.search(ctx, keyword, limit).await.map_err(|err| {
            SourceError::api(502, format!("source search failed: {err}"))
        })?;
        for song in &songs {
            ctx.caches.put_song(class, &song.id, song);
        }
        if !sid.is_empty() {
            if let Some(song) = songs.iter().find(|s| s.id == sid) {
                if song.has_url() {
                    return Ok(song.clone());
                }
                stale = Some(song.clone());
                break;
            }
        } else if let Some(song) = songs.iter().find(|s| s.has_url()) {
            return Ok(song.clone());
        }
    }

    if let Some(stale) = stale {
        // 交给 /download 的准入判据报 502，保持原错误语义。
        return Ok(stale);
    }
    if !sid.is_empty() {
        return Err(SourceError::api(
            404,
            format!("song {sid} not found on {}", alias_of(class)),
        ));
    }
    Err(SourceError::api(
        404,
        format!("no downloadable song found on {}", alias_of(class)),
    ))
}

// ------------------------------------------------------------------ 跨源兜底

/// 按名字在其他源里找一首能播的，返回 (song, class)。
///
/// 每个源单独限时（`FALLBACK_PER_SOURCE`，默认 3s），整跳共用 `budget`。
/// 只搜一次 `name`（不走 `resolve_song` 的三关键词，否则网易云那一跳要 30s）。
pub async fn fallback_resolve(
    ctx: &Ctx,
    registry: &Registry,
    name: &str,
    singer: &str,
    exclude: &str,
    budget: Duration,
) -> (Option<Song>, String) {
    let name = name.trim();
    if name.is_empty() {
        return (None, String::new());
    }
    let deadline = Instant::now() + budget;
    let per_source = secs(ctx.cfg.fallback_per_source);
    for class in FALLBACK_ORDER {
        if *class == exclude {
            continue;
        }
        let remaining = left(deadline);
        if remaining < Duration::from_millis(500) {
            break;
        }
        if ctx.caches.cooldown_remaining(class) >= 1.0 {
            continue;
        }
        let Some(source) = registry.get_key(class) else {
            continue;
        };
        if !source.supported() {
            continue;
        }
        let attempt = within_budget(
            min_dur(per_source, remaining),
            &format!("fallback:{class}"),
            source.search(ctx, name, 5),
        )
        .await;
        let songs = match attempt {
            Ok(songs) => songs,
            Err(err) if err.kind() == ErrorKind::Budget => {
                tracing::info!("fallback {class} 超时");
                continue;
            }
            Err(_) => continue,
        };
        for song in &songs {
            ctx.caches.put_song(class, &song.id, song);
        }
        if let Some(song) = pick_fallback_song(&songs, name, singer) {
            ctx.caches.mark_ok(class);
            return (Some(song.clone()), (*class).to_string());
        }
    }
    (None, String::new())
}

/// 按名字换源（`_search_other_sources`）：可指定偏好源与偏好格式。
pub async fn search_other_sources(
    ctx: &Ctx,
    registry: &Registry,
    name: &str,
    singer: &str,
    prefer_source: &str,
    prefer_format: &str,
    budget: Duration,
) -> Option<(Song, String)> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let deadline = Instant::now() + budget;
    let prefer = normalize_source(prefer_source);
    let mut order: Vec<&'static str> = Vec::new();
    if let Some(prefer) = prefer {
        if OTHER_SOURCE_ORDER.contains(&prefer) {
            order.push(prefer);
        }
    }
    for class in OTHER_SOURCE_ORDER {
        if !order.contains(class) {
            order.push(class);
        }
    }
    let want_format = prefer_format.trim().trim_start_matches('.').to_ascii_lowercase();
    let per_source = secs(ctx.cfg.fallback_per_source);

    for class in order {
        let remaining = left(deadline);
        if remaining < Duration::from_millis(500) {
            break;
        }
        if ctx.caches.cooldown_remaining(class) >= 1.0 {
            continue;
        }
        let Some(source) = registry.get_key(class) else {
            continue;
        };
        let attempt = within_budget(
            min_dur(per_source, remaining),
            &format!("other:{}", alias_of(class)),
            source.search(ctx, name, 10),
        )
        .await;
        let Ok(songs) = attempt else { continue };
        for song in &songs {
            ctx.caches.put_song(class, &song.id, song);
        }
        // 先按偏好格式挑，再退回名称+歌手匹配
        if !want_format.is_empty() {
            if let Some(song) = songs.iter().find(|s| {
                s.has_url()
                    && s.ext.trim_start_matches('.').eq_ignore_ascii_case(&want_format)
                    && name_match(name, &s.name)
            }) {
                ctx.caches.mark_ok(class);
                return Some((song.clone(), class.to_string()));
            }
        }
        if let Some(song) = pick_fallback_song(&songs, name, singer) {
            ctx.caches.mark_ok(class);
            return Some((song.clone(), class.to_string()));
        }
    }
    None
}

// ------------------------------------------------------------------ resolve_pair

/// token 优先，其次 source+id；都拿不到就跨源按名字兜底。
pub async fn resolve_pair(
    ctx: &Ctx,
    registry: &Registry,
    payload: &ResolvePayload,
    deadline: Instant,
) -> Result<(Song, String)> {
    let token = payload.token.trim();
    if !token.is_empty() {
        if let Some(song) = ctx.caches.get_token(token) {
            let class = normalize_source(&payload.source)
                .map(|c| c.to_string())
                .unwrap_or_default();
            return Ok((song, class));
        }
    }
    let Some(class) = normalize_source(&payload.source) else {
        return Err(SourceError::api(400, "token or source is required"));
    };
    let sid = payload.id.trim();
    if sid.is_empty() {
        return Err(SourceError::api(400, "id is required when token is absent"));
    }

    let name = clean_field(&payload.name);
    let singer = clean_field(&payload.singer);
    let mut song: Option<Song> = None;

    // 1) 该源自己的 id 直连换链（酷我 rid / 酷狗 hash / 咪咕 copyrightId 都能直接用）
    if let Some(source) = registry.get_key(class) {
        let remaining = min_dur(left(deadline), secs(ctx.cfg.resolve_primary_budget));
        if remaining >= Duration::from_millis(300) {
            let req = ResolveRequest {
                id: sid,
                name: &name,
                singer: &singer,
                album: &payload.album,
                quality: quality::Quality::Auto,
            };
            let direct = within_budget(remaining, &format!("resolve:{}", alias_of(class)), source.resolve(ctx, req)).await;
            match direct {
                Ok(s) if s.has_url() => {
                    ctx.caches.put_song(class, &s.id, &s);
                    song = Some(s);
                }
                _ => {}
            }
        }
    }

    // 2) 按 id 回源搜索（缓存里可能已有直链）
    if song.is_none() {
        let remaining = min_dur(left(deadline), secs(ctx.cfg.resolve_primary_budget));
        if remaining >= Duration::from_millis(300) {
            if let Ok(s) = within_budget(
                remaining,
                &format!("resolve_song:{}", alias_of(class)),
                resolve_song(ctx, registry, class, sid, &name, &singer),
            )
            .await
            {
                if s.has_url() {
                    song = Some(s);
                }
            }
        }
    }

    // 3) 本源没有直链 → 按名字去别的源找
    if song.as_ref().map(|s| !s.has_url()).unwrap_or(true) {
        let remaining = left(deadline);
        if remaining > Duration::from_millis(800) {
            let (alt, alt_cls) =
                fallback_resolve(ctx, registry, &name, &singer, class, remaining).await;
            if let Some(alt) = alt {
                return Ok((alt, alt_cls));
            }
        }
    }

    match song {
        Some(song) => Ok((song, class.to_string())),
        None => Err(SourceError::api(
            404,
            format!("song {sid} not found on {}", alias_of(class)),
        )),
    }
}

// ------------------------------------------------------------------ do_resolve

/// `/resolve` 主流程。
pub async fn do_resolve(
    ctx: &Ctx,
    registry: Arc<Registry>,
    payload: &ResolvePayload,
) -> Result<ResolveOutcome> {
    let (requested, _tiers) = quality::quality_plan(&payload.quality)?;
    let deadline = Instant::now() + secs(ctx.cfg.resolve_budget);
    let name = clean_field(&payload.name);
    let singer = clean_field(&payload.singer);
    let src = normalize_source(&payload.source);
    let sid = payload.id.trim();

    // 网易云优先直连：省一次搜索，且不依赖搜索能否匹配到同一个 id
    // 注意：`normalize_source` 返回的是内部短 key（`wy`），不是 Python 类名。
    // 这里原先写成 `Some("NeteaseMusicClient")`，导致整段直连逻辑从未执行过。
    if src == Some(crate::KEY_WY) && !sid.is_empty() {
        if let Some(source) = registry.get_key(crate::KEY_WY) {
            let remaining = min_dur(left(deadline), secs(3.0));
            if remaining >= Duration::from_millis(300) {
                let req = ResolveRequest {
                    id: sid,
                    name: &name,
                    singer: &singer,
                    album: &payload.album,
                    quality: requested,
                };
                if let Ok(song) = within_budget(
                    remaining,
                    &format!("netease_direct:resolve:{}", requested.as_str()),
                    source.resolve(ctx, req),
                )
                .await
                {
                    if song.has_url() {
                        ctx.caches.put_song(crate::KEY_WY, &song.id, &song);
                        let mut item = Item::from_song(&song);
                        let achieved = quality::song_achieved_quality(&song);
                        quality::apply_quality(&mut item, requested, achieved);
                        return Ok(ResolveOutcome {
                            item,
                            fallback: false,
                            class: crate::KEY_WY.to_string(),
                        });
                    }
                }
            }
            // 网易云要 VIP / 已下架 → 去别的源找同一首
            let remaining = left(deadline).max(Duration::from_secs(1));
            if let Some((other, other_cls)) = search_other_sources(
                ctx,
                &registry,
                &name,
                &singer,
                &payload.prefer_source,
                &payload.prefer_format,
                remaining,
            )
            .await
            {
                let mut item = Item::from_song(&other);
                let achieved = quality::song_achieved_quality(&other);
                quality::apply_quality(&mut item, requested, achieved);
                return Ok(ResolveOutcome {
                    item,
                    fallback: true,
                    class: other_cls,
                });
            }
        }
    }

    let pair = resolve_pair(ctx, &registry, payload, deadline).await;
    match pair {
        Ok((song, cls)) => {
            let mut item = Item::from_song(&song);
            let achieved = quality::song_achieved_quality(&song);
            quality::apply_quality(&mut item, requested, achieved);
            let class = if cls.is_empty() {
                src.map(|c| c.to_string()).unwrap_or_default()
            } else {
                cls
            };
            Ok(ResolveOutcome {
                item,
                fallback: false,
                class,
            })
        }
        Err(err) => {
            // resolve_pair 内部已经兜过一次；只有还剩预算时才再兜一次
            let remaining = left(deadline);
            if remaining > Duration::from_secs(1) {
                let (song, cls) = fallback_resolve(
                    ctx,
                    &registry,
                    &name,
                    &singer,
                    src.unwrap_or(""),
                    remaining,
                )
                .await;
                if let Some(song) = song {
                    let mut item = Item::from_song(&song);
                    let achieved = quality::song_achieved_quality(&song);
                    quality::apply_quality(&mut item, requested, achieved);
                    return Ok(ResolveOutcome {
                        item,
                        fallback: true,
                        class: cls,
                    });
                }
            }
            Err(err)
        }
    }
}

/// 供 `/preview` 用：直链为空/过期时重新换一条。
pub async fn refresh_song(
    ctx: &Ctx,
    registry: &Registry,
    song: &Song,
    budget: Duration,
) -> Option<Song> {
    let class = normalize_source(&song.source).map(|c| c.to_string());
    let deadline = Instant::now() + budget;
    if let Some(class) = class.as_deref() {
        if let Some(source) = registry.get_key(class) {
            let remaining = min_dur(left(deadline), secs(ctx.cfg.resolve_primary_budget));
            if remaining >= Duration::from_millis(300) {
                let req = ResolveRequest {
                    id: &song.id,
                    name: &song.name,
                    singer: &song.singer,
                    album: &song.album,
                    quality: Quality::Auto,
                };
                if let Ok(fresh) =
                    within_budget(remaining, "refresh:direct", source.resolve(ctx, req)).await
                {
                    if fresh.has_url() {
                        return Some(fresh);
                    }
                }
            }
        }
        let remaining = min_dur(left(deadline), secs(ctx.cfg.resolve_primary_budget));
        if remaining >= Duration::from_millis(300) {
            if let Ok(fresh) = within_budget(
                remaining,
                "refresh:resolve_song",
                resolve_song(ctx, registry, class, &song.id, &song.name, &song.singer),
            )
            .await
            {
                if fresh.has_url() {
                    return Some(fresh);
                }
            }
        }
    }
    let remaining = left(deadline).max(Duration::from_secs(1));
    let (alt, _cls) = fallback_resolve(
        ctx,
        registry,
        &song.name,
        &song.singer,
        class.as_deref().unwrap_or(""),
        remaining,
    )
    .await;
    alt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_title_strips_brackets_and_punct() {
        assert_eq!(norm_title("晴天"), "晴天");
        assert_eq!(norm_title("晴天 (Live)"), "晴天");
        assert_eq!(norm_title("水手【伴奏】"), "水手");
        assert_eq!(norm_title("Hello, World!"), "helloworld");
        assert_eq!(norm_title("A - B_ C"), "abc");
        assert_eq!(norm_title(""), "");
        // 全角括号
        assert_eq!(norm_title("夜曲（原唱）"), "夜曲");
    }

    #[test]
    fn name_match_requires_containment_and_length_ratio() {
        assert!(name_match("晴天", "晴天"));
        assert!(name_match("晴天", "晴天 (Live)"), "括号补充说明不影响");
        // "周杰伦晴天"(5) vs "晴天"(2) = 0.4 < 0.5，原版判为不同曲目。
        assert!(!name_match("晴天", "周杰伦 - 晴天"));
        assert!(!name_match("晴天", "雨天"));
        assert!(!name_match("", "晴天"));
        assert!(!name_match("晴天", ""));
        // 长度差超过一半：短串只占长串一小部分
        assert!(!name_match("a", "abcdefghij"));
        // 正好 50%
        assert!(name_match("abcd", "abcdefgh"));
    }

    #[test]
    fn artist_match_is_containment() {
        assert!(artist_match("周杰伦", "周杰伦"));
        assert!(artist_match("周杰伦", "周杰伦 / 方文山"));
        assert!(artist_match("周杰伦 / 方文山", "周杰伦"));
        assert!(!artist_match("周杰伦", "林俊杰"));
        assert!(!artist_match("", "周杰伦"));
    }

    fn song(id: &str, name: &str, singer: &str, url: &str) -> Song {
        Song {
            source: crate::KEY_KW.into(),
            id: id.into(),
            name: name.into(),
            singer: singer.into(),
            download_url: url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn pick_fallback_requires_url_name_and_artist() {
        let songs = vec![
            song("1", "晴天", "周杰伦", ""),
            song("2", "晴天", "别人", "http://x/2.mp3"),
            song("3", "晴天 (Live)", "周杰伦", "http://x/3.mp3"),
            song("4", "晴天", "周杰伦", "http://x/4.mp3"),
        ];
        let picked = pick_fallback_song(&songs, "晴天", "周杰伦").unwrap();
        assert_eq!(picked.id, "3", "第一个同时满足 url+歌名+歌手的是 3");

        // 不传歌手 → 只校验歌名
        let picked = pick_fallback_song(&songs, "晴天", "").unwrap();
        assert_eq!(picked.id, "2");

        // 全都对不上
        assert!(pick_fallback_song(&songs, "雨天", "周杰伦").is_none());
        assert!(pick_fallback_song(&[], "晴天", "周杰伦").is_none());
    }

    #[test]
    fn pick_fallback_rejects_wrong_artist() {
        let songs = vec![song("1", "水手", "郑智化", "http://x/1.mp3")];
        assert!(pick_fallback_song(&songs, "水手", "郑智化").is_some());
        assert!(
            pick_fallback_song(&songs, "水手", "腾格尔").is_none(),
            "同名不同歌手不能兜底"
        );
    }

    #[test]
    fn strip_brackets_nested_and_unbalanced() {
        assert_eq!(strip_brackets("a(b[c]d)e"), "ae");
        assert_eq!(strip_brackets("未闭合(abc"), "未闭合");
        assert_eq!(strip_brackets("多余)括号"), "多余)括号");
    }
}
