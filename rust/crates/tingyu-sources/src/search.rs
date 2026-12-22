//! 多源并行搜索：**总预算 + 取消传播** + 单源冷却 + 查询缓存 + 错误聚合。
//!
//! 与 Python sidecar 的差别（DESIGN.md 有完整清单）：
//!
//! * 旧版每个源各自 `timeout=SEARCH_TIMEOUT`，N 个源最坏要等 N 轮超时叠加；
//!   这里只有一个**总预算** `SEARCH_BUDGET`，`Budget::cancel()` 一按，所有子任务
//!   在下一个 await 点立刻返回 `ErrorKind::Budget`。
//! * 旧版失败后立刻重来，没有退避；这里失败写冷却（`SOURCE_COOLDOWN`），冷却期
//!   内的源直接跳过并记一条 error，不再打源站。
//! * 旧版把「查询缓存」和「token 表」混在一个 dict；这里查询缓存只存**无 token**
//!   的条目，命中后重新签发 token，避免把过期 token 发给客户端。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;

use crate::cache::query_key_page;
use crate::error::ErrorKind;
use crate::metrics;
use crate::quality::Quality;
use crate::{
    alias_of, default_sources, normalize_source, Budget, Ctx, Item, Registry, Result, Song,
    SourceError, SourceErrorInfo,
};
use crate::{SearchResult, SUPPORTED_KEYS};

/// 单个在线源一次搜索的硬超时（秒）。
///
/// 不管 `search_budget` 配成多少（默认 20s），每个源从开始执行到返回最多 8s；
/// 到点按 `Budget` 错误记账（不计入源冷却），其余源照常返回。
pub const SOURCE_SEARCH_TIMEOUT_SECS: f64 = 8.0;

/// 一次搜索的入参。
#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub keyword: String,
    /// 源 key 列表（已归一）。
    pub sources: Vec<String>,
    pub limit: usize,
    /// 分页偏移（从第 offset 条开始取）。
    pub offset: usize,
    pub quality: Quality,
}

impl SearchOptions {
    pub fn new(keyword: &str, sources: &[String], limit: usize) -> Self {
        SearchOptions {
            keyword: keyword.trim().to_string(),
            sources: sources.to_vec(),
            limit,
            offset: 0,
            quality: Quality::default(),
        }
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// 归一源列表：非法项进 `errors`，空列表回落到默认源。
    pub fn normalize_sources(&self) -> (Vec<String>, Vec<SourceErrorInfo>) {
        let mut keys: Vec<String> = Vec::new();
        let mut errors: Vec<SourceErrorInfo> = Vec::new();
        for raw in &self.sources {
            match normalize_source(raw) {
                Some(key) => {
                    let key = key.to_string();
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                None => errors.push(SourceErrorInfo {
                    source: raw.clone(),
                    error: format!("unknown source: {raw}"),
                    kind: Some(ErrorKind::Validation.as_str().to_string()),
                }),
            }
        }
        if keys.is_empty() {
            keys = default_sources();
        }
        (keys, errors)
    }

    pub fn cache_key(&self) -> String {
        let (keys, _) = self.normalize_sources();
        query_key_page(&self.keyword, &keys, self.limit, self.offset)
    }
}

/// 流式搜索事件（`/search/stream` 一条 SSE 一行）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SearchEvent {
    Meta {
        keyword: String,
        sources: Vec<String>,
        limit: usize,
    },
    Source {
        source: String,
        items: Vec<Item>,
        elapsed_ms: u64,
    },
    Error {
        source: String,
        error: String,
        kind: String,
    },
    Done {
        total: usize,
        elapsed_ms: u64,
        cancelled: bool,
    },
}

pub fn clamp_limit(limit: usize, default: usize, max: usize) -> usize {
    if limit == 0 {
        default.clamp(1, max)
    } else {
        limit.min(max)
    }
}

pub fn cooling_message(key: &str, remaining: f64) -> String {
    format!(
        "源 {} 冷却中（{:.0} 秒后重试）",
        alias_of(key),
        remaining.max(0.0).ceil()
    )
}

/// 单条结果去重键。
fn dedupe_key(item: &Item) -> String {
    if item.id.is_empty() {
        format!("{}:{}:{}", item.source, item.name, item.singer)
    } else {
        format!("{}:{}", item.source, item.id)
    }
}

/// 把事件流收敛成最终结果（纯函数，便于单测）。
pub fn aggregate(events: &[SearchEvent]) -> SearchResult {
    let mut items: Vec<Item> = Vec::new();
    let mut errors: Vec<SourceErrorInfo> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut elapsed_ms = 0u64;
    for event in events {
        match event {
            SearchEvent::Source {
                items: batch,
                elapsed_ms: ms,
                ..
            } => {
                elapsed_ms = elapsed_ms.max(*ms);
                for item in batch {
                    let key = dedupe_key(item);
                    if seen.insert(key) {
                        items.push(item.clone());
                    }
                }
            }
            SearchEvent::Error {
                source,
                error,
                kind,
            } => errors.push(SourceErrorInfo {
                source: source.clone(),
                error: error.clone(),
                kind: Some(kind.clone()),
            }),
            SearchEvent::Done { elapsed_ms: ms, .. } => elapsed_ms = elapsed_ms.max(*ms),
            SearchEvent::Meta { .. } => {}
        }
    }
    SearchResult {
        items,
        errors,
        cached: Some(false),
        elapsed_ms: Some(elapsed_ms),
    }
}

/// 给条目补 token，并把对应歌曲写进歌曲缓存。
fn issue_tokens(ctx: &Ctx, items: &mut [Item], songs: &[Song]) {
    for item in items.iter_mut() {
        item.token.clear();
        // item.source 是对外源名（netease），song.source 是内部 key（wy）。
        let want = normalize_source(&item.source)
            .map(|k| k.to_string())
            .unwrap_or_else(|| item.source.clone());
        if let Some(song) = songs
            .iter()
            .find(|s| s.source == want && s.id == item.id)
        {
            ctx.caches.put_song(&song.source, &song.id, song);
            item.token = ctx.caches.issue_token(song);
        }
    }
}

/// 命中查询缓存时重新签发 token。
fn reissue_from_cache(ctx: &Ctx, items: &[Item]) -> Vec<Item> {
    let mut out = items.to_vec();
    for item in out.iter_mut() {
        item.token.clear();
        let want = normalize_source(&item.source)
            .map(|k| k.to_string())
            .unwrap_or_else(|| item.source.clone());
        if let Some(song) = ctx.caches.get_song(&want, &item.id) {
            item.token = ctx.caches.issue_token(&song);
        }
    }
    out
}

/// 单源搜索 + 指标 + 冷却记账。返回 `(songs, items, error)`。
///
/// `source` 在 spawn 之前就解析好（`Arc<dyn Source>` 可跨任务移动），
/// 这样任务里不再需要持有 `&Registry`。
async fn run_one(
    ctx: &Ctx,
    key: &str,
    source: Option<Arc<dyn crate::Source>>,
    budget: &Arc<Budget>,
    keyword: &str,
    limit: usize,
    offset: usize,
    quality: Quality,
) -> (Vec<Song>, Vec<Item>, Option<SourceErrorInfo>) {
    let Some(source) = source else {
        return (
            Vec::new(),
            Vec::new(),
            Some(SourceErrorInfo {
                source: key.to_string(),
                error: format!("source not registered: {key}"),
                kind: Some(ErrorKind::Unsupported.as_str().to_string()),
            }),
        );
    };
    if !source.supported() {
        return (
            Vec::new(),
            Vec::new(),
            Some(SourceErrorInfo {
                source: key.to_string(),
                error: format!("source not implemented: {key}"),
                kind: Some(ErrorKind::Unsupported.as_str().to_string()),
            }),
        );
    }
    let cooling = ctx.caches.cooldown_remaining(key);
    if cooling >= 1.0 {
        return (
            Vec::new(),
            Vec::new(),
            Some(SourceErrorInfo {
                source: key.to_string(),
                error: cooling_message(key, cooling),
                kind: Some("cooldown".to_string()),
            }),
        );
    }

    let timer = metrics::Timer::start();
    // 单源硬超时 8s：与总预算取更紧的那个；某一家卡住不再拖住整次搜索。
    let outcome = crate::budget::within_cap(
        budget,
        Duration::from_secs_f64(SOURCE_SEARCH_TIMEOUT_SECS),
        key,
        source.search_page(ctx, keyword, limit, offset),
    )
    .await;
    timer.observe_search_source(key);

    match outcome {
        Ok(songs) => {
            ctx.caches.mark_ok(key);
            metrics::incr("search_ok");
            let mut items: Vec<Item> = Vec::new();
            for song in &songs {
                ctx.caches.put_song(key, &song.id, song);
                let mut item = Item::from_song(song);
                item.token = ctx.caches.issue_token(song);
                crate::quality::apply_song_quality(&mut item, song, quality);
                items.push(item);
            }
            (songs, items, None)
        }
        Err(err) => {
            metrics::incr("search_err");
            if err.retryable() {
                ctx.caches.mark_failed(key, ctx.cfg.source_cooldown);
            }
            tracing::info!(source = key, error = %err, "源搜索失败");
            // 预算/超时错误原本会把内部源代号当消息（`kw`）加上 kind=budget，
            // 前端只能拼出「酷我：kw（budget）」这种内部串。这里直接给出用户能看懂的原因。
            let info = if err.kind() == ErrorKind::Budget {
                let msg = if budget.cancelled() {
                    "搜索总预算已用完，已跳过该源".to_string()
                } else {
                    format!(
                        "搜索超时（{} 秒），已跳过该源",
                        SOURCE_SEARCH_TIMEOUT_SECS.round() as u32
                    )
                };
                SourceErrorInfo {
                    source: key.to_string(),
                    error: msg,
                    kind: Some("timeout".to_string()),
                }
            } else {
                SourceErrorInfo::new(key, &err)
            };
            (
                Vec::new(),
                Vec::new(),
                Some(info),
            )
        }
    }
}

/// 多源并行搜索（不缓存、不流式）。
pub async fn search_multi(
    ctx: &Ctx,
    registry: &Registry,
    opts: &SearchOptions,
) -> Result<SearchResult> {
    let keyword = opts.keyword.trim().to_string();
    if keyword.is_empty() {
        return Err(SourceError::validation("q is required"));
    }
    if keyword.chars().count() > 60 {
        return Err(SourceError::validation("q is too long"));
    }
    let limit = clamp_limit(opts.limit, ctx.cfg.limit_default, ctx.cfg.limit_max);
    let offset = opts.offset;
    let (keys, mut errors) = opts.normalize_sources();

    let cache_key = query_key_page(&keyword, &keys, limit, offset);
    if let Some(cached_items) = ctx.caches.get_query(&cache_key) {
        metrics::incr("search_cache_hit");
        let items = reissue_from_cache(ctx, &cached_items);
        errors.extend(items_errors(&keys));
        return Ok(SearchResult {
            items,
            errors,
            cached: Some(true),
            elapsed_ms: Some(0),
        });
    }

    let request_started = Instant::now();
    let timer = metrics::Timer::start();
    let budget = Arc::new(Budget::new(Duration::from_secs_f64(
        ctx.cfg.search_budget.max(1.0),
    )));
    let sem = Arc::new(Semaphore::new(ctx.cfg.search_workers.max(1)));

    let mut set: JoinSet<(String, Vec<Song>, Vec<Item>, Option<SourceErrorInfo>, u64)> =
        JoinSet::new();
    // 闭包要 'static，先把 Quality 拷出来，避免把 &opts 带进任务。
    let quality = opts.quality;
    for key in &keys {
        let key = key.clone();
        let source = registry.get_key(&key);
        let ctx2 = ctx.clone();
        let budget2 = budget.clone();
        let sem2 = sem.clone();
        let keyword2 = keyword.clone();
        set.spawn(async move {
            let started = Instant::now();
            let _permit = sem2.acquire_owned().await;
            let (songs, items, err) = run_one(
                &ctx2,
                &key,
                source,
                &budget2,
                &keyword2,
                limit,
                offset,
                quality,
            )
            .await;
            (
                key,
                songs,
                items,
                err,
                started.elapsed().as_millis() as u64,
            )
        });
    }

    let mut events: Vec<SearchEvent> = Vec::new();
    let mut songs_all: Vec<Song> = Vec::new();
    // 总预算硬截止：到点取消整棵预算树并中止仍在跑的任务，不让单源超时叠加。
    let deadline = request_started + Duration::from_secs_f64(ctx.cfg.search_budget.max(1.0));
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            budget.cancel();
            errors.push(SourceErrorInfo {
                source: "budget".to_string(),
                error: format!("搜索总预算耗尽（{}s），已取消未完成的源", ctx.cfg.search_budget),
                kind: Some(ErrorKind::Budget.as_str().to_string()),
            });
            break;
        }
        let joined = match tokio::time::timeout(left, set.join_next()).await {
            Ok(Some(joined)) => joined,
            Ok(None) => break,
            Err(_) => {
                budget.cancel();
                errors.push(SourceErrorInfo {
                    source: "budget".to_string(),
                    error: format!(
                        "搜索总预算耗尽（{}s），已取消未完成的源",
                        ctx.cfg.search_budget
                    ),
                    kind: Some(ErrorKind::Budget.as_str().to_string()),
                });
                break;
            }
        };
        match joined {
            Ok((key, songs, items, err, ms)) => {
                songs_all.extend(songs);
                if !items.is_empty() {
                    events.push(SearchEvent::Source {
                        source: key,
                        items,
                        elapsed_ms: ms,
                    });
                }
                if let Some(info) = err {
                    events.push(SearchEvent::Error {
                        source: info.source,
                        error: info.error,
                        kind: info.kind.unwrap_or_default(),
                    });
                }
            }
            Err(join_err) => {
                metrics::incr("search_join_err");
                errors.push(SourceErrorInfo {
                    source: "unknown".to_string(),
                    error: format!("task failed: {join_err}"),
                    kind: Some(ErrorKind::Network.as_str().to_string()),
                });
            }
        }
    }
    set.abort_all();
    while set.join_next().await.is_some() {}

    let elapsed = timer.observe_search_total();
    events.push(SearchEvent::Done {
        total: 0,
        elapsed_ms: elapsed.as_millis() as u64,
        cancelled: budget.cancelled(),
    });

    let mut result = aggregate(&events);
    result.errors.extend(errors);
    // 缓存里只放无 token 的条目。
    let mut for_cache = result.items.clone();
    for item in for_cache.iter_mut() {
        item.token.clear();
    }
    ctx.caches.put_query(&cache_key, &for_cache);
    result.cached = Some(false);
    result.elapsed_ms = Some(elapsed.as_millis() as u64);
    // 兜底：aggregate 里的 items 已经带 token（run_one 签发），这里只补齐缺失的。
    issue_tokens(ctx, &mut result.items, &songs_all);
    Ok(result)
}

/// 缓存命中时补一条「未实现的源」错误，避免静默丢源。
fn items_errors(keys: &[String]) -> Vec<SourceErrorInfo> {
    let mut out = Vec::new();
    for key in keys {
        if !SUPPORTED_KEYS.contains(&key.as_str()) {
            out.push(SourceErrorInfo {
                source: key.clone(),
                error: format!("source not implemented: {key}"),
                kind: Some(ErrorKind::Unsupported.as_str().to_string()),
            });
        }
    }
    out
}

/// 流式搜索：事件边完成边发，最后一定发 `Done`。
pub async fn spawn_search_stream(
    ctx: Ctx,
    registry: Arc<Registry>,
    opts: SearchOptions,
    tx: mpsc::Sender<SearchEvent>,
) {
    let keyword = opts.keyword.trim().to_string();
    if keyword.is_empty() {
        let _ = tx
            .send(SearchEvent::Error {
                source: "request".to_string(),
                error: "q is required".to_string(),
                kind: ErrorKind::Validation.as_str().to_string(),
            })
            .await;
        return;
    }
    let limit = clamp_limit(opts.limit, ctx.cfg.limit_default, ctx.cfg.limit_max);
    let offset = opts.offset;
    let (keys, mut errors) = opts.normalize_sources();
    let _ = tx
        .send(SearchEvent::Meta {
            keyword: keyword.clone(),
            sources: keys.clone(),
            limit,
        })
        .await;
    for info in errors.drain(..) {
        let _ = tx
            .send(SearchEvent::Error {
                source: info.source,
                error: info.error,
                kind: info.kind.unwrap_or_default(),
            })
            .await;
    }

    let started = Instant::now();
    let budget = Arc::new(Budget::new(Duration::from_secs_f64(
        ctx.cfg.search_budget.max(1.0),
    )));
    let sem = Arc::new(Semaphore::new(ctx.cfg.search_workers.max(1)));
    let mut set: JoinSet<(String, Vec<Song>, Vec<Item>, Option<SourceErrorInfo>, u64)> =
        JoinSet::new();
    for key in keys {
        let source = registry.get_key(&key);
        let ctx2 = ctx.clone();
        let budget2 = budget.clone();
        let sem2 = sem.clone();
        let keyword2 = keyword.clone();
        set.spawn(async move {
            let t0 = Instant::now();
            let _permit = sem2.acquire_owned().await;
            let (songs, items, err) = run_one(
                &ctx2,
                &key,
                source,
                &budget2,
                &keyword2,
                limit,
                offset,
                opts.quality,
            )
            .await;
            (key, songs, items, err, t0.elapsed().as_millis() as u64)
        });
    }

    let deadline = Instant::now() + Duration::from_secs_f64(ctx.cfg.search_budget.max(1.0));
    let mut total = 0usize;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            budget.cancel();
            break;
        }
        match tokio::time::timeout(left, set.join_next()).await {
            Ok(Some(Ok((key, _songs, items, err, ms)))) => {
                if !items.is_empty() {
                    total += items.len();
                    let _ = tx
                        .send(SearchEvent::Source {
                            source: key,
                            items,
                            elapsed_ms: ms,
                        })
                        .await;
                }
                if let Some(info) = err {
                    let _ = tx
                        .send(SearchEvent::Error {
                            source: info.source,
                            error: info.error,
                            kind: info.kind.unwrap_or_default(),
                        })
                        .await;
                }
            }
            Ok(Some(Err(join_err))) => {
                let _ = tx
                    .send(SearchEvent::Error {
                        source: "unknown".to_string(),
                        error: format!("task failed: {join_err}"),
                        kind: ErrorKind::Network.as_str().to_string(),
                    })
                    .await;
            }
            Ok(None) => break,
            Err(_) => {
                budget.cancel();
                break;
            }
        }
    }
    set.abort_all();
    while set.join_next().await.is_some() {}
    let _ = tx
        .send(SearchEvent::Done {
            total,
            elapsed_ms: started.elapsed().as_millis() as u64,
            cancelled: budget.cancelled(),
        })
        .await;
}

/// 记查询缓存（供外部在自定义流程后调用）。
pub fn remember_query(ctx: &Ctx, opts: &SearchOptions, items: &[Item]) {
    let mut clean = items.to_vec();
    for item in clean.iter_mut() {
        item.token.clear();
    }
    ctx.caches.put_query(&opts.cache_key(), &clean);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BoxFut, Config, ResolveRequest, Source};

    struct FakeSource {
        key: &'static str,
        songs: Vec<Song>,
        delay_ms: u64,
        fail: bool,
    }

    impl Source for FakeSource {
        fn key(&self) -> &'static str {
            self.key
        }

        fn label(&self) -> &'static str {
            "fake"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, Result<Vec<Song>>> {
            let delay = self.delay_ms;
            let songs = self.songs.clone();
            let fail = self.fail;
            Box::pin(async move {
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                if fail {
                    return Err(SourceError::http("boom"));
                }
                Ok(songs)
            })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: ResolveRequest<'a>,
        ) -> BoxFut<'a, Result<Song>> {
            Box::pin(async move { Err(SourceError::not_found("x")) })
        }
    }

    fn song(key: &str, id: &str, name: &str) -> Song {
        Song {
            source: key.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            singer: "歌手".to_string(),
            download_url: "http://x/1.mp3".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn clamp_limit_behaviour() {
        assert_eq!(clamp_limit(0, 10, 100), 10);
        assert_eq!(clamp_limit(5, 10, 100), 5);
        assert_eq!(clamp_limit(500, 10, 100), 100);
    }

    #[test]
    fn cooling_message_mentions_source_and_seconds() {
        let msg = cooling_message("kw", 12.2);
        // 消息里用对外源名（kuwo），与原版 alias_of 一致。
        assert!(msg.contains("kuwo"));
        assert!(msg.contains("13"));
    }

    #[test]
    fn aggregate_dedupes_and_collects_errors() {
        let mut a = Item::from_song(&song("wy", "1", "晴天"));
        a.token = "t1".into();
        let b = Item::from_song(&song("wy", "1", "晴天"));
        let c = Item::from_song(&song("kw", "9", "稻香"));
        let events = vec![
            SearchEvent::Meta {
                keyword: "晴天".into(),
                sources: vec!["wy".into()],
                limit: 10,
            },
            SearchEvent::Source {
                source: "wy".into(),
                items: vec![a, b],
                elapsed_ms: 30,
            },
            SearchEvent::Source {
                source: "kw".into(),
                items: vec![c],
                elapsed_ms: 55,
            },
            SearchEvent::Error {
                source: "kg".into(),
                error: "冷却中".into(),
                kind: "cooldown".into(),
            },
            SearchEvent::Done {
                total: 3,
                elapsed_ms: 60,
                cancelled: false,
            },
        ];
        let result = aggregate(&events);
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(result.errors[0].kind.as_deref(), Some("cooldown"));
        assert_eq!(result.elapsed_ms, Some(60));
    }

    #[test]
    fn aggregate_dedupes_by_name_when_id_missing() {
        let mut a = Item::from_song(&song("wy", "", "晴天"));
        a.id.clear();
        let mut b = Item::from_song(&song("wy", "", "晴天"));
        b.id.clear();
        let result = aggregate(&[SearchEvent::Source {
            source: "wy".into(),
            items: vec![a, b],
            elapsed_ms: 1,
        }]);
        assert_eq!(result.items.len(), 1);
    }

    #[test]
    fn options_normalize_unknown_and_fallback() {
        let opts = SearchOptions::new("晴天", &["netease".into(), "zzz".into()], 5);
        let (keys, errors) = opts.normalize_sources();
        assert_eq!(keys, vec!["wy".to_string()]);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].source, "zzz");

        let empty = SearchOptions::new("晴天", &[], 5);
        let (keys, errors) = empty.normalize_sources();
        assert!(!keys.is_empty(), "空列表应回落默认源");
        assert!(errors.is_empty());
    }

    #[tokio::test]
    async fn search_multi_collects_and_caches() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let registry = Registry::with_sources(vec![
            Arc::new(FakeSource {
                key: "wy",
                songs: vec![song("wy", "1", "晴天")],
                delay_ms: 5,
                fail: false,
            }) as Arc<dyn Source>,
            Arc::new(FakeSource {
                key: "kw",
                songs: vec![song("kw", "2", "稻香")],
                delay_ms: 1,
                fail: false,
            }),
        ]);
        let opts = SearchOptions::new("测试", &["wy".into(), "kw".into()], 5);
        let first = search_multi(&ctx, &registry, &opts).await.unwrap();
        assert_eq!(first.items.len(), 2);
        assert_eq!(first.cached, Some(false));
        for item in &first.items {
            assert!(!item.token.is_empty(), "每条都要带 token");
            assert!(ctx.caches.get_token(&item.token).is_some());
        }
        // 第二次命中查询缓存，且 token 重新签发（不是缓存里的旧值）。
        let second = search_multi(&ctx, &registry, &opts).await.unwrap();
        assert_eq!(second.cached, Some(true));
        assert_eq!(second.items.len(), 2);
        for item in &second.items {
            assert!(!item.token.is_empty());
        }
    }

    #[tokio::test]
    async fn failing_source_reports_error_and_sets_cooldown() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let registry = Registry::with_sources(vec![Arc::new(FakeSource {
            key: "wy",
            songs: vec![],
            delay_ms: 0,
            fail: true,
        }) as Arc<dyn Source>]);
        let opts = SearchOptions::new("测试", &["wy".into()], 5);
        let result = search_multi(&ctx, &registry, &opts).await.unwrap();
        assert!(result.items.is_empty());
        assert_eq!(result.errors.len(), 1);
        assert!(result.errors[0].error.contains("boom"));
        assert!(ctx.caches.cooldown_remaining("wy") > 1.0, "可重试错误应写冷却");

        // 冷却期内直接跳过，不再打源站。
        let again = search_multi(&ctx, &registry, &opts).await.unwrap();
        assert_eq!(again.errors[0].kind.as_deref(), Some("cooldown"));
    }

    #[tokio::test]
    async fn total_budget_cancels_slow_sources() {
        let mut cfg = Config::default();
        cfg.search_budget = 1.0;
        let ctx = Ctx::new(cfg).unwrap();
        let registry = Registry::with_sources(vec![Arc::new(FakeSource {
            key: "wy",
            songs: vec![song("wy", "1", "慢")],
            delay_ms: 30_000,
            fail: false,
        }) as Arc<dyn Source>]);
        let opts = SearchOptions::new("慢歌", &["wy".into()], 5);
        let started = Instant::now();
        let result = search_multi(&ctx, &registry, &opts).await.unwrap();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "总预算应打断慢源: {took:?}");
        assert!(result.items.is_empty());
        assert!(!result.errors.is_empty());
    }

    #[tokio::test]
    async fn stream_emits_meta_source_done() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let registry = Arc::new(Registry::with_sources(vec![Arc::new(FakeSource {
            key: "wy",
            songs: vec![song("wy", "1", "晴天")],
            delay_ms: 1,
            fail: false,
        }) as Arc<dyn Source>]));
        let (tx, mut rx) = mpsc::channel(32);
        spawn_search_stream(
            ctx,
            registry,
            SearchOptions::new("晴天", &["wy".into()], 5),
            tx,
        )
        .await;
        let mut seen = Vec::new();
        while let Ok(event) = rx.try_recv() {
            seen.push(event);
        }
        assert!(matches!(seen.first(), Some(SearchEvent::Meta { .. })));
        assert!(seen
            .iter()
            .any(|e| matches!(e, SearchEvent::Source { .. })));
        assert!(matches!(seen.last(), Some(SearchEvent::Done { .. })));
    }

    #[tokio::test]
    async fn empty_keyword_is_rejected() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let registry = Registry::with_sources(vec![]);
        let err = search_multi(&ctx, &registry, &SearchOptions::new("  ", &[], 5))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.status(), 400);
    }

    #[tokio::test]
    async fn unsupported_source_is_reported_without_calling() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let registry = Registry::with_sources(vec![]);
        let opts = SearchOptions::new("晴天", &["gequbao".into()], 5);
        let result = search_multi(&ctx, &registry, &opts).await.unwrap();
        assert!(result.items.is_empty());
        assert!(result
            .errors
            .iter()
            .any(|e| e.error.contains("not implemented")));
    }

    #[tokio::test]
    async fn default_search_page_slices_legacy_search_results() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let songs: Vec<Song> = (0..10)
            .map(|i| song("wy", &i.to_string(), &format!("歌{i}")))
            .collect();
        let fake = FakeSource {
            key: "wy",
            songs,
            delay_ms: 0,
            fail: false,
        };
        let ids = |rows: Vec<Song>| -> Vec<String> { rows.into_iter().map(|s| s.id).collect() };

        let first = fake.search_page(&ctx, "x", 3, 0).await.unwrap();
        assert_eq!(ids(first), vec!["0", "1", "2"]);
        let mid = fake.search_page(&ctx, "x", 3, 2).await.unwrap();
        assert_eq!(ids(mid), vec!["2", "3", "4"]);
        let tail = fake.search_page(&ctx, "x", 5, 9).await.unwrap();
        assert_eq!(ids(tail), vec!["9"]);
        let past_end = fake.search_page(&ctx, "x", 3, 10).await.unwrap();
        assert!(past_end.is_empty());
        let zero = fake.search_page(&ctx, "x", 0, 0).await.unwrap();
        assert!(zero.is_empty());
    }

    #[tokio::test]
    async fn search_multi_forwards_offset_and_keeps_pages_in_separate_cache_entries() {
        let ctx = Ctx::new(Config::default()).unwrap();
        let songs: Vec<Song> = (0..6)
            .map(|i| song("wy", &i.to_string(), &format!("歌{i}")))
            .collect();
        let registry = Registry::with_sources(vec![Arc::new(FakeSource {
            key: "wy",
            songs,
            delay_ms: 0,
            fail: false,
        }) as Arc<dyn Source>]);

        let page1 = SearchOptions::new("测试", &["wy".into()], 2);
        let page2 = SearchOptions::new("测试", &["wy".into()], 2).with_offset(2);
        assert_ne!(page1.cache_key(), page2.cache_key());

        let r1 = search_multi(&ctx, &registry, &page1).await.unwrap();
        assert_eq!(r1.cached, Some(false));
        let r1_ids: Vec<&str> = r1.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(r1_ids, vec!["0", "1"]);

        // 第二页必须真的换 offset 取到不同的歌，而且不能命中第一页的缓存。
        let r2 = search_multi(&ctx, &registry, &page2).await.unwrap();
        assert_eq!(r2.cached, Some(false));
        let r2_ids: Vec<&str> = r2.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(r2_ids, vec!["2", "3"]);

        let r2_again = search_multi(&ctx, &registry, &page2).await.unwrap();
        assert_eq!(r2_again.cached, Some(true));
    }
}
