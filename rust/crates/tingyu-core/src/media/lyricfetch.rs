//! 多源歌词抓取：**请求级去重** + 打分选源 + 命中即停。
//!
//! ## 为什么要有请求级去重
//!
//! 旧版是「一个请求一个函数调用」，代价在真实曲库里非常明显：
//! 一张专辑里 12 首歌同名不同版本、或者播放器连点三次「加载歌词」，
//! 就会对同一个 (歌名, 歌手) 发 12～3 次外网请求，而且**每次都重新算分**。
//! 这里把 (歌名, 歌手) 归一成 key，做两件事：
//!
//! 1. **同 key 并发合并**（single-flight）：第一个请求去查，其余请求等同一个
//!    结果，不会各发一份；
//! 2. **同 key 短期记忆**：查不到就记一个 miss（默认 5 分钟），期间不再发请求
//!    —— 旧版 `lyricMissTTL` 是 5 分钟，这个思路保留，但改成「按 key 记账」，
//!    并且**查到了也记**（命中缓存，后续直接返回，不再走网络）。
//!
//! ## 命中即停
//!
//! 源按优先级串行问，某个源里出现**可接受**（分数 ≥ 阈值且词本身可用）的候选
//! 就立刻返回，不再问后面的源。这既省请求，也避免「后面的源分更高但更慢」
//! 把整页拖死。
//!
//! ## 与旧版打分的差异（有意为之）
//!
//! 旧版只比名字相似度，不看**词本身**。结果就是「(翻唱)」版本里那句
//! 「本歌曲由某某翻唱，QQ 音乐」也能拿满分——名字确实对得上。
//! 这里在名字分之上叠一层词质量惩罚（残片 -200 / 引流词 -150，与
//! [`crate::media::lyric::lyric_score`] 同一套阈值），让「词太烂」也能被拒绝。

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures::future::{BoxFuture, Shared};
use futures::FutureExt;

use super::lyric::{
    base_title, lyric_junk, lyric_thin, lyric_usable, norm_title, version_tag,
};
use super::{Clock, Sleeper, SystemClock, ThreadSleeper};

/// 单源请求上限（毫秒）。一个源卡住不该吃掉整份预算。
pub const PER_SOURCE_MS: u64 = 1_200;
/// 整次抓取的预算（毫秒）。旧版 `lyricPageBudget` 是 3500ms。
pub const DEFAULT_BUDGET_MS: u64 = 3_500;
/// 可接受分数下限。旧版 `lyricScoreMin` 是 50。
pub const DEFAULT_MIN_SCORE: i32 = 50;
/// 命中/miss 记忆时长（毫秒）。
pub const DEFAULT_TTL_MS: u64 = 5 * 60 * 1000;

/// 抓词查询。字段都用「展示形态」，归一在打分时做。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LyricQuery {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 本地音频时长（秒），0 = 未知。目前只用于展示/上层筛选。
    pub duration: f64,
}

impl LyricQuery {
    pub fn new(title: impl Into<String>, artist: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration: 0.0,
        }
    }

    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = album.into();
        self
    }

    pub fn with_duration(mut self, secs: f64) -> Self {
        self.duration = secs;
        self
    }
}

/// 一个源返回的候选。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LyricCandidate {
    /// 原始 LRC 文本。
    pub text: String,
    /// 源里这首歌的歌名（用于打分）。
    pub name: String,
    /// 源里这首歌的歌手。
    pub artist: String,
    /// 源侧时长（秒），0 = 未知。
    pub duration: f64,
}

/// 源侧错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub source: &'static str,
    pub message: String,
}

impl SourceError {
    pub fn new(source: &'static str, message: impl Into<String>) -> Self {
        Self {
            source,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.source, self.message)
    }
}

impl std::error::Error for SourceError {}

/// 源返回。
pub type SourceResult = Result<Vec<LyricCandidate>, SourceError>;

/// 歌词源。实现方负责 HTTP/本地库查询，本层只管调度与打分。
///
/// 用 `self: Arc<Self>` 收 `self`：抓取器要把「一次查询」变成可被多个调用方
/// 共享的 future，所以查询 future 必须 `'static`，不能借用 `&self`。
pub trait LyricProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn fetch(self: Arc<Self>, q: LyricQuery) -> BoxFuture<'static, SourceResult>;
}

/// 命中的歌词。
#[derive(Debug, Clone, PartialEq)]
pub struct LyricHit {
    pub text: String,
    /// 命中的源名。
    pub source: &'static str,
    /// 综合分。
    pub score: i32,
    /// 源里那首歌的歌名（排查用）。
    pub name: String,
    pub artist: String,
}

/// 抓取统计（原子，可跨线程读）。
#[derive(Debug, Default)]
pub struct FetchStats {
    queries: AtomicUsize,
    coalesced: AtomicUsize,
    cached: AtomicUsize,
    hit: AtomicUsize,
    miss: AtomicUsize,
    budget_exhausted: AtomicUsize,
    source_calls: AtomicUsize,
    source_errors: AtomicUsize,
    source_timeouts: AtomicUsize,
    rejected: AtomicUsize,
}

/// 统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchStatsSnapshot {
    /// 进入 `get` 的次数。
    pub queries: usize,
    /// 被合并到已有 in-flight 查询的次数。
    pub coalesced: usize,
    /// 命中短期记忆（无需发请求）。
    pub cached: usize,
    pub hit: usize,
    pub miss: usize,
    /// 整份预算耗尽导致放弃的次数。
    pub budget_exhausted: usize,
    /// 实际发出的源请求数。
    pub source_calls: usize,
    pub source_errors: usize,
    pub source_timeouts: usize,
    /// 候选因分数不足/词不可用被拒的次数。
    pub rejected: usize,
}

impl FetchStats {
    fn snapshot(&self) -> FetchStatsSnapshot {
        FetchStatsSnapshot {
            queries: self.queries.load(Ordering::Relaxed),
            coalesced: self.coalesced.load(Ordering::Relaxed),
            cached: self.cached.load(Ordering::Relaxed),
            hit: self.hit.load(Ordering::Relaxed),
            miss: self.miss.load(Ordering::Relaxed),
            budget_exhausted: self.budget_exhausted.load(Ordering::Relaxed),
            source_calls: self.source_calls.load(Ordering::Relaxed),
            source_errors: self.source_errors.load(Ordering::Relaxed),
            source_timeouts: self.source_timeouts.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
        }
    }
}

/// 归一后的请求 key：同一首歌的不同写法落到同一个 key 上。
pub fn request_key(title: &str, artist: &str) -> String {
    format!("{}|{}", norm_title(title), norm_title(artist))
}

/// 歌手是否匹配：包含，或按分隔符拆段后包含。
///
/// 分隔符沿用旧版：`/ , & 、 ; ；`（外加 `feat` 这类连接词已在归一里处理）。
pub fn singer_matches(cand: &str, want: &str) -> bool {
    let c = norm_title(cand);
    let w = norm_title(want);
    if c.is_empty() || w.is_empty() {
        return false;
    }
    if c.contains(&w) || w.contains(&c) {
        return true;
    }
    let parts = |s: &str| -> Vec<String> {
        s.split(['/', ',', '&', '、', ';', '；', '，'])
            .map(norm_title)
            .filter(|p| !p.is_empty())
            .collect()
    };
    let cp = parts(cand);
    let wp = parts(want);
    cp.iter().any(|a| wp.iter().any(|b| a == b || a.contains(b) || b.contains(a)))
}

/// 名字分。规则与旧版 `scoreCandidate` 对齐，但版本标签冲突直接判死。
pub fn name_score(cand_name: &str, want_name: &str) -> i32 {
    let cn = norm_title(cand_name);
    let wn = norm_title(want_name);
    if !cn.is_empty() && cn == wn {
        return 100;
    }
    let cb = base_title(cand_name);
    let wb = base_title(want_name);
    if !cb.is_empty() && cb == wb {
        let cv = version_tag(cand_name);
        let wv = version_tag(want_name);
        return match (cv.is_empty(), wv.is_empty()) {
            // 主干相同但两边版本标签都非空且不同 —— 这就是「另一个版本」，直接否
            (false, false) if cv != wv => -1000,
            (false, false) => 80,
            _ => 50,
        };
    }
    if !cn.is_empty() && !wn.is_empty() && (cn.contains(&wn) || wn.contains(&cn)) {
        return 30;
    }
    0
}

/// 词质量惩罚：残片 -200、引流词 -150（与 `lyric_score` 同一套阈值）。
pub fn quality_penalty(text: &str) -> i32 {
    let mut p = 0;
    if lyric_thin(text) {
        p -= 200;
    }
    if lyric_junk(text) {
        p -= 150;
    }
    p
}

/// 综合分 = 名字分 + 歌手分 + 词质量惩罚。
///
/// 候选没写歌手时不给歌手分也不扣分（旧版会扣，等于歧视「无歌手信息」的源）。
pub fn candidate_score(c: &LyricCandidate, q: &LyricQuery) -> i32 {
    let mut sc = name_score(&c.name, &q.title);
    if sc <= -1000 {
        return sc;
    }
    if !c.artist.trim().is_empty() && !q.artist.trim().is_empty() {
        sc += if singer_matches(&c.artist, &q.artist) { 30 } else { -25 };
    }
    sc + quality_penalty(&c.text)
}

/// 源返回的候选里挑最好的可接受项。
fn best_in_source(cands: Vec<LyricCandidate>, q: &LyricQuery, min_score: i32) -> (Option<LyricCandidate>, i32, usize) {
    let mut best: Option<(i32, LyricCandidate)> = None;
    let mut rejected = 0usize;
    for c in cands {
        if !lyric_usable(&c.text) {
            rejected += 1;
            continue;
        }
        let sc = candidate_score(&c, q);
        if sc < min_score {
            rejected += 1;
            continue;
        }
        if best.as_ref().map(|(b, _)| sc > *b).unwrap_or(true) {
            best = Some((sc, c));
        }
    }
    match best {
        Some((sc, c)) => (Some(c), sc, rejected),
        None => (None, 0, rejected),
    }
}

/// in-flight 共享 future 的结果类型。
type SharedResult = Result<Option<Arc<LyricHit>>, Arc<str>>;
type Inflight = Shared<BoxFuture<'static, SharedResult>>;

#[derive(Default)]
struct Registry {
    inflight: HashMap<String, Inflight>,
    /// key → 结果 + 到期时间（毫秒）。`None` 结果也会被记住（miss 记忆）。
    memo: HashMap<String, (Option<Arc<LyricHit>>, u64)>,
}

/// 抓取器。
pub struct LyricFetcher {
    providers: Vec<Arc<dyn LyricProvider>>,
    clock: Arc<dyn Clock>,
    sleeper: Arc<dyn Sleeper>,
    budget_ms: u64,
    per_source_ms: u64,
    min_score: i32,
    ttl_ms: u64,
    registry: Mutex<Registry>,
    stats: FetchStats,
}

impl LyricFetcher {
    pub fn new(providers: Vec<Arc<dyn LyricProvider>>) -> Self {
        Self {
            providers,
            clock: Arc::new(SystemClock),
            sleeper: Arc::new(ThreadSleeper),
            budget_ms: DEFAULT_BUDGET_MS,
            per_source_ms: PER_SOURCE_MS,
            min_score: DEFAULT_MIN_SCORE,
            ttl_ms: DEFAULT_TTL_MS,
            registry: Mutex::new(Registry::default()),
            stats: FetchStats::default(),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }

    pub fn with_budget_ms(mut self, ms: u64) -> Self {
        self.budget_ms = ms.max(1);
        self
    }

    pub fn with_per_source_ms(mut self, ms: u64) -> Self {
        self.per_source_ms = ms.max(1);
        self
    }

    pub fn with_min_score(mut self, score: i32) -> Self {
        self.min_score = score;
        self
    }

    pub fn with_ttl_ms(mut self, ms: u64) -> Self {
        self.ttl_ms = ms;
        self
    }

    pub fn stats(&self) -> FetchStatsSnapshot {
        self.stats.snapshot()
    }

    /// 清空记忆（切库/换源时调用）。
    pub fn clear_memo(&self) {
        let mut reg = self.registry.lock().unwrap();
        reg.memo.clear();
    }

    /// 查词。命中返回 `Some`，无源可给返回 `None`（并记 miss）。
    ///
    /// 收 `&Arc<Self>`：一次查询要变成能被多个调用方共享的 future，
    /// 所以它必须 `'static`，不能借用 `&self`。
    pub async fn get(self: &Arc<Self>, q: LyricQuery) -> Option<Arc<LyricHit>> {
        self.stats.queries.fetch_add(1, Ordering::Relaxed);
        let key = request_key(&q.title, &q.artist);
        let now = self.clock.now_ms();

        // 1) 短期记忆（命中/miss 都记）
        let cached: Option<Option<Arc<LyricHit>>> = {
            let mut reg = self.registry.lock().unwrap();
            match reg.memo.get(&key) {
                Some((hit, expires)) if *expires > now => Some(hit.clone()),
                Some(_) => {
                    reg.memo.remove(&key);
                    None
                }
                None => None,
            }
        };
        if let Some(hit) = cached {
            self.stats.cached.fetch_add(1, Ordering::Relaxed);
            self.count_result(hit.is_some());
            return hit;
        }

        // 2) 并发合并：同 key 已有查询在飞，就等它的结果
        let shared: Inflight = {
            let mut reg = self.registry.lock().unwrap();
            if let Some(s) = reg.inflight.get(&key) {
                self.stats.coalesced.fetch_add(1, Ordering::Relaxed);
                s.clone()
            } else {
                // 3) 领跑：把「查一次」包装成可共享 future 并登记
                let me = self.clone();
                let k = key.clone();
                let qq = q.clone();
                let fut = async move { me.query_and_memo(k, qq).await }.boxed();
                let shared: Inflight = fut.shared();
                reg.inflight.insert(key.clone(), shared.clone());
                shared
            }
        };

        let out = match shared.await {
            Ok(v) => v,
            Err(_) => None,
        };
        // 收尾：先摘 in-flight 登记，再记结果（幂等，joiners 重复调用无副作用）
        self.registry.lock().unwrap().inflight.remove(&key);
        self.count_result(out.is_some());
        out
    }

    fn count_result(&self, hit: bool) {
        if hit {
            self.stats.hit.fetch_add(1, Ordering::Relaxed);
        } else {
            self.stats.miss.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 真正发请求：按优先级串行问源，命中即停；整份预算兜底。
    async fn query_and_memo(&self, key: String, q: LyricQuery) -> SharedResult {
        let inner = self.query_sources(&q);
        let out = match with_budget(inner, self.sleeper.clone(), self.budget_ms).await {
            Some(v) => v,
            None => {
                self.stats.budget_exhausted.fetch_add(1, Ordering::Relaxed);
                None
            }
        };
        let out = out.map(Arc::new);
        // 无论命中还是 miss 都记下来：命中省网络，miss 省「反复查同一首没有词的歌」
        let expires = self.clock.now_ms().saturating_add(self.ttl_ms);
        let mut reg = self.registry.lock().unwrap();
        reg.memo.insert(key, (out.clone(), expires));
        Ok(out)
    }

    async fn query_sources(&self, q: &LyricQuery) -> Option<LyricHit> {
        for p in &self.providers {
            let name = p.name();
            let fut = p.clone().fetch(q.clone());
            // 单源上限通常应小于总预算；外层 select 兜住整份预算
            let per = self.per_source_ms;
            let out = with_budget(fut, self.sleeper.clone(), per).await;
            self.stats.source_calls.fetch_add(1, Ordering::Relaxed);
            let cands = match out {
                None => {
                    self.stats.source_timeouts.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Some(Err(_)) => {
                    self.stats.source_errors.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Some(Ok(c)) => c,
            };
            let (best, score, rejected) = best_in_source(cands, q, self.min_score);
            if rejected > 0 {
                self.stats.rejected.fetch_add(rejected, Ordering::Relaxed);
            }
            if let Some(c) = best {
                return Some(LyricHit {
                    text: c.text,
                    source: name,
                    score,
                    name: c.name,
                    artist: c.artist,
                });
            }
        }
        None
    }
}

/// 给 future 套一个上限：超时返回 `None`。
pub async fn with_budget<F, T>(fut: F, sleeper: Arc<dyn Sleeper>, ms: u64) -> Option<T>
where
    F: Future<Output = T>,
{
    // 语义与 `super::with_budget` 保持一致：`ms == 0` 表示不设预算。
    super::with_budget(fut, sleeper, ms).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{RecordingSleeper, VirtualClock};
    use futures::executor::block_on;
    use futures::future::poll_fn;
    use std::pin::Pin;
    use std::sync::atomic::AtomicUsize;
    use std::task::Poll;

    /// 假源：第 `polls` 次被 poll 时返回（制造真实并发窗口）。
    struct FakeProvider {
        name: &'static str,
        polls_before_ready: usize,
        calls: AtomicUsize,
        polls: AtomicUsize,
        cands: Vec<LyricCandidate>,
        err: bool,
        never: bool,
    }

    impl FakeProvider {
        fn new(name: &'static str, cands: Vec<LyricCandidate>) -> Arc<Self> {
            Arc::new(Self {
                name,
                polls_before_ready: 1,
                calls: AtomicUsize::new(0),
                polls: AtomicUsize::new(0),
                cands,
                err: false,
                never: false,
            })
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl LyricProvider for FakeProvider {
        fn name(&self) -> &'static str {
            self.name
        }
        fn fetch(self: Arc<Self>, _q: LyricQuery) -> BoxFuture<'static, SourceResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let me = self.clone();
            async move {
                if me.never {
                    // 永远不返回：用来测预算
                    futures::future::pending::<()>().await;
                }
                {
                    let inner = me.clone();
                    poll_fn(move |cx| {
                        let n = inner.polls.fetch_add(1, Ordering::SeqCst) + 1;
                        if n >= inner.polls_before_ready {
                            Poll::Ready(())
                        } else {
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                    })
                    .await;
                }
                if me.err {
                    return Err(SourceError::new(me.name, "boom"));
                }
                Ok(me.cands.clone())
            }
            .boxed()
        }
    }

    fn full_lyric() -> String {
        (0..40)
            .map(|i| format!("[00:{:02}.00]第{i}句歌词\n", 2 + i))
            .collect()
    }

    fn cand(name: &str, artist: &str, text: String) -> LyricCandidate {
        LyricCandidate {
            text,
            name: name.to_string(),
            artist: artist.to_string(),
            duration: 0.0,
        }
    }

    fn fetcher(providers: Vec<Arc<dyn LyricProvider>>) -> Arc<LyricFetcher> {
        Arc::new(
            LyricFetcher::new(providers)
                .with_clock(Arc::new(VirtualClock::new(1_000)))
                .with_sleeper(RecordingSleeper::new()),
        )
    }

    #[test]
    fn request_key_ignores_case_and_punctuation() {
        assert_eq!(request_key("游京 (繁华版)", "DJ-筱轩"), request_key("游京(繁华版)", "dj筱轩"));
        assert_ne!(request_key("游京", "a"), request_key("晴天", "a"));
    }

    #[test]
    fn name_score_rules() {
        assert_eq!(name_score("游京", "游京"), 100);
        // 主干相同 + 版本标签相同
        assert_eq!(name_score("游京 (繁华版)", "游京 (繁华版)"), 100);
        // 主干相同 + 一边没有版本
        assert_eq!(name_score("游京 (繁华版)", "游京"), 50);
        // 主干相同 + 两边版本都非空且不同 → 判死
        assert_eq!(name_score("游京 (繁华版)", "游京 (奋斗进行曲)"), -1000);
        // 包含关系
        assert_eq!(name_score("游京 live 版", "游京"), 30);
        // 完全无关
        assert_eq!(name_score("晴天", "游京"), 0);
    }

    #[test]
    fn candidate_score_rejects_junk_and_thin_lyrics() {
        let q = LyricQuery::new("游京", "DJ筱轩");
        let good = cand("游京", "DJ筱轩", full_lyric());
        assert!(candidate_score(&good, &q) >= 100);

        // 名字完全对上，但词是翻唱引流词 → 分数掉到阈值以下
        let junk = cand("游京", "DJ筱轩", format!("本歌曲由某某翻唱，QQ音乐\n{}", full_lyric()));
        assert!(candidate_score(&junk, &q) < DEFAULT_MIN_SCORE);

        // 名字对上，但只有 2 行 → 残片，同样不过
        let thin = cand("游京", "DJ筱轩", "[00:01.00]一句\n[00:05.00]两句".to_string());
        assert!(candidate_score(&thin, &q) < DEFAULT_MIN_SCORE);
    }

    #[test]
    fn singer_matches_handles_multi_artist_and_separators() {
        assert!(singer_matches("周杰伦", "周杰伦"));
        assert!(singer_matches("周杰伦/费玉清", "费玉清"));
        assert!(singer_matches("DJ筱轩 & 某歌手", "DJ筱轩"));
        assert!(!singer_matches("张学友", "周杰伦"));
        assert!(!singer_matches("", "周杰伦"));
    }

    #[test]
    fn concurrent_calls_coalesce_into_one_request() {
        let mut p = FakeProvider::new("kugou", vec![cand("游京", "DJ筱轩", full_lyric())]);
        // 让第一次查询至少挂起一轮，给后续调用留下「同 key 在飞」的窗口
        Arc::get_mut(&mut p).unwrap().polls_before_ready = 2;
        let f = fetcher(vec![p.clone()]);
        let q = LyricQuery::new("游京", "DJ筱轩");

        let results = block_on(futures::future::join_all((0..64).map(|_| {
            let f2 = f.clone();
            let q2 = q.clone();
            async move { f2.get(q2).await }
        })));
        assert_eq!(p.calls(), 1, "同一 (歌名,歌手) 只应发一次请求");
        assert_eq!(results.len(), 64);
        assert!(results.iter().all(|r| r.is_some()));
        let st = f.stats();
        assert_eq!(st.source_calls, 1);
        // 其余 63 次要么合并到同一个 in-flight，要么吃了刚写好的记忆
        assert_eq!(st.coalesced + st.cached, 63);
    }

    #[test]
    fn hit_stops_at_first_acceptable_source() {
        let a = FakeProvider::new("kugou", vec![cand("游京", "DJ筱轩", full_lyric())]);
        let b = FakeProvider::new("netease", vec![cand("游京", "DJ筱轩", full_lyric())]);
        let f = fetcher(vec![a.clone(), b.clone()]);
        let hit = block_on(f.clone().get(LyricQuery::new("游京", "DJ筱轩"))).unwrap();
        assert_eq!(hit.source, "kugou");
        assert_eq!(a.calls(), 1);
        assert_eq!(b.calls(), 0, "命中即停：后面的源不该被问");
    }

    #[test]
    fn low_score_falls_through_to_next_source() {
        // 第一个源只有残片 → 不达标，继续问第二个源
        let a = FakeProvider::new("kugou", vec![cand("游京", "DJ筱轩", "[00:01.00]一句".to_string())]);
        let b = FakeProvider::new("netease", vec![cand("游京", "DJ筱轩", full_lyric())]);
        let f = fetcher(vec![a.clone(), b.clone()]);
        let hit = block_on(f.clone().get(LyricQuery::new("游京", "DJ筱轩"))).unwrap();
        assert_eq!(hit.source, "netease");
        assert_eq!(a.calls(), 1);
        assert_eq!(b.calls(), 1);
    }

    #[test]
    fn error_and_timeout_sources_are_skipped() {
        let bad = Arc::new(FakeProvider {
            name: "broken",
            polls_before_ready: 1,
            calls: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cands: Vec::new(),
            err: true,
            never: false,
        });
        let slow = Arc::new(FakeProvider {
            name: "slow",
            polls_before_ready: 1,
            calls: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cands: Vec::new(),
            err: false,
            never: true,
        });
        let ok = FakeProvider::new("ok", vec![cand("游京", "DJ筱轩", full_lyric())]);
        let f = fetcher(vec![bad, slow, ok.clone()]);
        let hit = block_on(f.clone().get(LyricQuery::new("游京", "DJ筱轩"))).unwrap();
        assert_eq!(hit.source, "ok");
        let st = f.stats();
        assert_eq!(st.source_errors, 1);
        assert_eq!(st.source_timeouts, 1);
    }

    #[test]
    fn miss_is_memoized_for_ttl_then_retried() {
        let empty = FakeProvider::new("kugou", Vec::new());
        let clock = Arc::new(VirtualClock::new(0));
        let f = Arc::new(
            LyricFetcher::new(vec![empty.clone()])
                .with_clock(clock.clone())
                .with_sleeper(RecordingSleeper::new())
                .with_ttl_ms(5_000),
        );
        let q = LyricQuery::new("没有这首歌", "没人");

        assert!(block_on(f.clone().get(q.clone())).is_none());
        assert_eq!(empty.calls(), 1);
        // TTL 内：不再发请求
        assert!(block_on(f.clone().get(q.clone())).is_none());
        assert_eq!(empty.calls(), 1);
        assert_eq!(f.stats().cached, 1);
        // 过了 TTL：允许再试一次
        clock.advance(5_001);
        assert!(block_on(f.clone().get(q.clone())).is_none());
        assert_eq!(empty.calls(), 2);
    }

    #[test]
    fn hit_is_memoized_so_repeat_calls_skip_network() {
        let p = FakeProvider::new("kugou", vec![cand("游京", "DJ筱轩", full_lyric())]);
        let f = fetcher(vec![p.clone()]);
        let q = LyricQuery::new("游京", "DJ筱轩");
        let first = block_on(f.clone().get(q.clone())).unwrap();
        let second = block_on(f.clone().get(q)).unwrap();
        assert_eq!(first.text, second.text);
        assert_eq!(p.calls(), 1);
        assert_eq!(f.stats().cached, 1);
    }

    #[test]
    fn global_budget_cuts_the_whole_query() {
        /// 只有「等整份预算」那一次立即到期，其它等待一直挂起：
        /// 用来区分「单源超时」和「整份预算耗尽」两条路径。
        struct TierSleeper {
            budget: u64,
        }
        impl Sleeper for TierSleeper {
            fn sleep(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                let budget_expired = ms == self.budget;
                Box::pin(async move {
                    if !budget_expired {
                        futures::future::pending::<()>().await;
                    }
                })
            }
        }
        let slow = Arc::new(FakeProvider {
            name: "slow",
            polls_before_ready: 1,
            calls: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cands: Vec::new(),
            err: false,
            never: true,
        });
        let f = Arc::new(
            LyricFetcher::new(vec![slow])
                .with_clock(Arc::new(VirtualClock::new(0)))
                .with_sleeper(Arc::new(TierSleeper { budget: 50 }))
                .with_budget_ms(50)
                .with_per_source_ms(5_000),
        );
        assert!(block_on(f.clone().get(LyricQuery::new("游京", "DJ筱轩"))).is_none());
        assert_eq!(f.stats().budget_exhausted, 1);
        assert_eq!(f.stats().source_timeouts, 0);
    }

    #[test]
    fn per_source_timeout_fires_before_global_budget() {
        /// 单源等待立即到期，整份预算也立即到期 —— 左臂先被 poll，所以走单源超时。
        struct InstantSleeper;
        impl Sleeper for InstantSleeper {
            fn sleep(&self, _ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async {})
            }
        }
        let slow = Arc::new(FakeProvider {
            name: "slow",
            polls_before_ready: 1,
            calls: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cands: Vec::new(),
            err: false,
            never: true,
        });
        let f = Arc::new(
            LyricFetcher::new(vec![slow])
                .with_clock(Arc::new(VirtualClock::new(0)))
                .with_sleeper(Arc::new(InstantSleeper))
                .with_budget_ms(5_000)
                .with_per_source_ms(50),
        );
        assert!(block_on(f.clone().get(LyricQuery::new("游京", "DJ筱轩"))).is_none());
        assert_eq!(f.stats().source_timeouts, 1);
    }
}
