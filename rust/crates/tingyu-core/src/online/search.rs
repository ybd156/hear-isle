//! 搜索聚合：调源层多源搜索，再按名称匹配重排。
//!
//! 分两层，刻意拆开：
//!
//! * [`collect`]：网络层，转给 `tingyu_sources::search::search_multi`（并发、
//!   预算、缓存、token 都在那边，不重复实现）。
//! * [`post_process`]：纯逻辑，重排 + 去重 + 优先源 + 截断。可以脱离网络单测。
//!
//! 「优先源」在重排之后做稳定排序：用户设了 preferSource 就把它顶到最前，
//! 但同源内部仍按匹配分排——不能因为它是网易云就把不相干的排第一。

use tingyu_sources::search::{self, SearchOptions};
use tingyu_sources::{Ctx, Item, Registry, SourceErrorInfo};

use super::error::{ErrKind, OnlineError, OnlineResult};
use super::matching::{self, Candidate, MatchMode, Ranked};

/// 一次搜索的入参。
#[derive(Debug, Clone)]
/// 搜索请求。
///
/// 这里**没有** `lx_only`：LX 自定义源脚本的协议只有
/// `musicUrl` / `lyric` / `pic` 三个 action（见 `tingyu-core` 内嵌宿主脚本的
/// `const ACTIONS`，Go 树的 `tingyu/lxhost/host.mjs:34` 同样只有这三个），
/// 脚本侧根本没有「按关键词搜」的能力 —— 所以「只走脚本搜」这件事不存在。
/// `/api/lx/search` 的语义因此是「只搜有启用脚本的源」（源级原生搜索），
/// 由调用方用 `with_sources()` 收窄源集合即可，不需要一个永远为 false 的开关。
pub struct SearchRequest {
    pub keyword: String,
    /// 源 key（可空 → 用默认源）。
    pub sources: Vec<String>,
    pub limit: usize,
    /// 分页偏移：从各源结果的第 `offset` 条开始取（`(page - 1) * limit`）。
    pub offset: usize,
    /// `auto` / `flac` / `320k` / `128k`。
    pub quality: String,
    /// 名称匹配方式。
    pub mode: MatchMode,
    /// 优先源 key（空 = 不干预）。
    pub prefer_source: String,
}

impl Default for SearchRequest {
    fn default() -> Self {
        SearchRequest {
            keyword: String::new(),
            sources: Vec::new(),
            limit: 10,
            offset: 0,
            quality: "auto".to_string(),
            mode: MatchMode::Smart,
            prefer_source: String::new(),
        }
    }
}

impl SearchRequest {
    pub fn new(keyword: &str) -> Self {
        SearchRequest {
            keyword: keyword.to_string(),
            ..Default::default()
        }
    }

    pub fn with_sources(mut self, sources: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.sources = sources.into_iter().map(|s| s.into()).collect();
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    pub fn with_quality(mut self, quality: &str) -> Self {
        self.quality = quality.to_string();
        self
    }

    pub fn with_mode(mut self, mode: MatchMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_prefer(mut self, source: &str) -> Self {
        self.prefer_source = source.to_string();
        self
    }
}

/// 搜索结果。
#[derive(Debug, Clone, Default)]
pub struct SearchOutcome {
    /// 已重排、去重、截断的条目。
    pub items: Vec<Item>,
    /// 各源错误（原样透传）。
    pub errors: Vec<SourceErrorInfo>,
    pub cached: bool,
    pub elapsed_ms: u64,
    /// 重排前有多少条（诊断「筛掉了多少」）。
    pub raw_count: usize,
    /// 被去重折叠掉的条数。
    pub deduped: usize,
}

impl SearchOutcome {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 每条补一个 `_score`（前端排序/调试用）。返回 JSON 数组。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "items": self.items,
            "errors": self.errors,
            "cached": self.cached,
            "elapsed_ms": self.elapsed_ms,
            "raw": self.raw_count,
            "deduped": self.deduped,
        })
    }
}

/// 调源层拿原始结果（网络 + 预算 + 缓存都在源层）。
pub async fn collect(
    ctx: &Ctx,
    registry: &Registry,
    req: &SearchRequest,
) -> OnlineResult<SearchOutcome> {
    let keyword = req.keyword.trim();
    if keyword.is_empty() {
        return Err(OnlineError::new(ErrKind::Validation, "q is required"));
    }
    let quality = tingyu_sources::quality::Quality::parse(&req.quality).ok_or_else(|| {
        OnlineError::new(ErrKind::Validation, format!("未知音质 {}", req.quality))
    })?;
    let mut opts = SearchOptions::new(keyword, &req.sources, req.limit).with_offset(req.offset);
    opts.quality = quality;

    // 兜底硬超时：源层内部有总预算 + 单源 8s 硬超时；这里再包一层，保证 HTTP
    // 接口不会因为任何遗漏一直挂着（超时返回空结果 + budget 错误条目）。
    let started = std::time::Instant::now();
    let budget = std::time::Duration::from_secs_f64(ctx.cfg.search_budget.max(1.0))
        + std::time::Duration::from_secs(2);
    let result = match tokio::time::timeout(budget, search::search_multi(ctx, registry, &opts)).await
    {
        Ok(result) => result?,
        Err(_) => {
            return Ok(SearchOutcome {
                items: Vec::new(),
                errors: vec![SourceErrorInfo {
                    source: "budget".to_string(),
                    error: format!("搜索超时（>{}s），请稍后重试", budget.as_secs()),
                    kind: Some("budget".to_string()),
                }],
                cached: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
                raw_count: 0,
                deduped: 0,
            });
        }
    };
    let raw_count = result.items.len();
    let (items, deduped) = post_process(result.items, req);
    Ok(SearchOutcome {
        items,
        errors: result.errors,
        cached: result.cached.unwrap_or(false),
        elapsed_ms: result.elapsed_ms.unwrap_or(0),
        raw_count,
        deduped,
    })
}

/// 重排 + 去重 + 优先源 + 截断（纯逻辑）。
pub fn post_process(items: Vec<Item>, req: &SearchRequest) -> (Vec<Item>, usize) {
    let candidates: Vec<Candidate> = items
        .into_iter()
        .map(|item| {
            let hint = playable_hint(&item);
            Candidate::new(item).with_playable(hint)
        })
        .collect();
    let ranked: Vec<Ranked> = matching::rank_with_fallback(candidates, &req.keyword, req.mode);
    let mut ordered: Vec<Item> = ranked.into_iter().map(|r| r.into_item()).collect();
    let before = ordered.len();
    dedupe(&mut ordered);
    let deduped = before - ordered.len();
    prefer_first(&mut ordered, &req.prefer_source);
    if req.limit > 0 && ordered.len() > req.limit {
        ordered.truncate(req.limit);
    }
    (ordered, deduped)
}

/// 源侧给的可播性线索：有 URL 就算可播（真正探活交给 preview）。
fn playable_hint(item: &Item) -> Option<bool> {
    if !item.url.trim().is_empty() {
        Some(true)
    } else {
        None
    }
}

/// 同名同歌手只留一条（保留排在前面的那条，也就是分更高的）。
///
/// 判据用「归一化标题 + 归一化歌手」：各源对「feat.」和空格的处理不一致，
/// 不归一化会漏掉一半重复。
pub fn dedupe(items: &mut Vec<Item>) {
    let mut seen: Vec<String> = Vec::with_capacity(items.len());
    let mut keep: Vec<bool> = Vec::with_capacity(items.len());
    for item in items.iter() {
        let key = format!(
            "{}\u{0}{}",
            // 用 norm_match 而不是 title_core：后者会把「(Live版)」剥掉，
            // 于是原唱与 Live 版被当成同一首，用户就只剩一条可选。
            matching::norm_match(&item.name),
            matching::norm_match(&item.singer)
        );
        if seen.contains(&key) {
            keep.push(false);
        } else {
            seen.push(key);
            keep.push(true);
        }
    }
    let mut idx = 0;
    items.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
}

/// 优先源稳定置顶（同源内部顺序不变）。
pub fn prefer_first(items: &mut Vec<Item>, prefer: &str) {
    let prefer = prefer.trim().to_lowercase();
    if prefer.is_empty() {
        return;
    }
    let mut head: Vec<Item> = Vec::new();
    let mut tail: Vec<Item> = Vec::new();
    for item in items.drain(..) {
        if item.source.trim().to_lowercase() == prefer {
            head.push(item);
        } else {
            tail.push(item);
        }
    }
    items.extend(head);
    items.extend(tail);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tingyu_sources::{BoxFut, Song, Source};

    fn item(source: &str, name: &str, singer: &str, size: u64) -> Item {
        Item {
            source: source.to_string(),
            id: format!("{source}-{name}"),
            name: name.to_string(),
            singer: singer.to_string(),
            album: String::new(),
            size: Some(size),
            url: "http://example.test/a.mp3".to_string(),
            duration_s: Some(200),
            ..Default::default()
        }
    }

    #[test]
    fn post_process_ranks_and_truncates() {
        let req = SearchRequest::new("同花顺").with_limit(1);
        let (out, _) = post_process(
            vec![
                item("wy", "归期赶路人", "某人", 10),
                item("wy", "同花顺", "某某", 10),
            ],
            &req,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "同花顺", "匹配分高的应该留下");
    }

    #[test]
    fn dedupe_collapses_same_title_and_singer_across_sources() {
        let mut items = vec![
            item("wy", "同花顺", "某某", 100),
            item("kw", "同花顺", "某某", 100),
            item("kg", "同花顺", "别人", 100),
        ];
        dedupe(&mut items);
        assert_eq!(items.len(), 2, "同名同歌手只留一条");
        assert_eq!(items[0].source, "wy", "保留排在前面的那条");
        assert_eq!(items[1].singer, "别人");
    }

    #[test]
    fn dedupe_keeps_different_versions() {
        // 「(Live版)」是另一段录音，合并掉用户就没得选了
        let mut items = vec![
            item("wy", "同花顺", "某某", 100),
            item("kw", "同花顺 (Live版)", "某某", 100),
        ];
        dedupe(&mut items);
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn prefer_first_is_stable_and_case_insensitive() {
        let mut items = vec![
            item("kw", "A", "x", 1),
            item("wy", "B", "x", 1),
            item("kg", "C", "x", 1),
            item("wy", "D", "x", 1),
        ];
        prefer_first(&mut items, "WY");
        let order: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(order, vec!["B", "D", "A", "C"]);
        // 空优先源不动顺序
        let mut items = vec![item("kw", "A", "x", 1), item("wy", "B", "x", 1)];
        prefer_first(&mut items, "  ");
        assert_eq!(items[0].name, "A");
    }

    #[test]
    fn limit_zero_means_no_truncation() {
        let req = SearchRequest::new("同花顺").with_limit(0);
        let (out, _) = post_process(
            vec![
                item("wy", "同花顺", "某某", 1),
                item("wy", "同花顺2", "某某", 1),
            ],
            &req,
        );
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn bad_quality_is_rejected() {
        assert!(tingyu_sources::quality::Quality::parse("不存在的档位").is_none());
        assert!(tingyu_sources::quality::Quality::parse("320k").is_some());
    }

    // ---- 端到端：假源 + 真 registry，不碰公网 ----
    struct FakeSource;

    impl Source for FakeSource {
        fn key(&self) -> &'static str {
            "wy"
        }
        fn label(&self) -> &'static str {
            "假源"
        }
        fn supported(&self) -> bool {
            true
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            keyword: &'a str,
            limit: usize,
        ) -> BoxFut<'a, tingyu_sources::Result<Vec<Song>>> {
            Box::pin(async move {
                let mut out = Vec::new();
                if keyword.contains("同花顺") {
                    out.push(Song {
                        source: "wy".into(),
                        id: "1".into(),
                        name: "同花顺".into(),
                        singer: "某某".into(),
                        album: "专辑".into(),
                        ext: "mp3".into(),
                        duration_s: Some(200),
                        download_url: "http://127.0.0.1:1/a.mp3".into(),
                        ..Default::default()
                    });
                    out.push(Song {
                        source: "wy".into(),
                        id: "2".into(),
                        name: "同花顺 (Live版)".into(),
                        singer: "某某".into(),
                        album: "专辑".into(),
                        ext: "mp3".into(),
                        duration_s: Some(180),
                        download_url: "http://127.0.0.1:1/b.mp3".into(),
                        ..Default::default()
                    });
                }
                out.truncate(limit);
                Ok(out)
            })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            req: tingyu_sources::ResolveRequest<'a>,
        ) -> BoxFut<'a, tingyu_sources::Result<Song>> {
            Box::pin(async move {
                Ok(Song {
                    source: "wy".into(),
                    id: req.id.to_string(),
                    name: req.name.to_string(),
                    singer: req.singer.to_string(),
                    ext: "mp3".into(),
                    duration_s: Some(200),
                    download_url: "http://127.0.0.1:1/a.mp3".into(),
                    ..Default::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn search_end_to_end_with_fake_source() {
        let ctx = Ctx::new(tingyu_sources::Config::default()).expect("ctx");
        let registry = Registry::with_sources(vec![Arc::new(FakeSource) as Arc<dyn Source>]);
        let req = SearchRequest::new("同花顺").with_sources(["wy"]);
        let out = collect(&ctx, &registry, &req).await.unwrap();
        assert_eq!(out.items.len(), 2, "Live 版应排在后面但保留");
        assert_eq!(out.items[0].name, "同花顺");
        assert_eq!(out.raw_count, 2);
        assert!(out.errors.is_empty());
    }

    #[tokio::test]
    async fn empty_keyword_is_rejected() {
        let ctx = Ctx::new(tingyu_sources::Config::default()).expect("ctx");
        let registry = Registry::with_sources(vec![]);
        let err = collect(&ctx, &registry, &SearchRequest::new("   "))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
    }

    #[test]
    fn request_offset_defaults_to_zero_and_builder_sets_it() {
        let req = SearchRequest::new("晴天");
        assert_eq!(req.offset, 0);
        let req = req.with_offset(60);
        assert_eq!(req.offset, 60);
    }

    struct OffsetSource;

    impl Source for OffsetSource {
        fn key(&self) -> &'static str {
            "wy"
        }
        fn label(&self) -> &'static str {
            "分页假源"
        }
        fn supported(&self) -> bool {
            true
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, tingyu_sources::Result<Vec<Song>>> {
            Box::pin(async move {
                Err(tingyu_sources::SourceError::api(
                    500,
                    "分页源应走 search_page，而不是旧 search",
                ))
            })
        }
        fn search_page<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            limit: usize,
            offset: usize,
        ) -> BoxFut<'a, tingyu_sources::Result<Vec<Song>>> {
            Box::pin(async move {
                Ok((offset..offset + limit)
                    .map(|i| Song {
                        source: "wy".into(),
                        id: format!("p{i}"),
                        name: format!("分页歌{i}"),
                        singer: "某某".into(),
                        album: "专辑".into(),
                        ext: "mp3".into(),
                        duration_s: Some(200),
                        download_url: "http://127.0.0.1:1/a.mp3".into(),
                        ..Default::default()
                    })
                    .collect())
            })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: tingyu_sources::ResolveRequest<'a>,
        ) -> BoxFut<'a, tingyu_sources::Result<Song>> {
            Box::pin(async move {
                Err(tingyu_sources::SourceError::not_found("x".to_string()))
            })
        }
    }

    #[tokio::test]
    async fn collect_forwards_offset_to_source_search_page() {
        let ctx = Ctx::new(tingyu_sources::Config::default()).expect("ctx");
        let registry = Registry::with_sources(vec![Arc::new(OffsetSource) as Arc<dyn Source>]);
        let req = SearchRequest::new("分页歌")
            .with_sources(["wy"])
            .with_limit(10)
            .with_offset(20);
        let out = collect(&ctx, &registry, &req).await.unwrap();
        assert!(out.errors.is_empty(), "errors: {:?}", out.errors);
        assert_eq!(out.items.len(), 10);
        assert_eq!(out.items[0].id, "p20");
        assert_eq!(out.items[9].id, "p29");
        assert_eq!(out.items[0].name, "分页歌20");
    }
}
