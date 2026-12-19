//! 榜单：目录 + 缓存 + 归一化。
//!
//! 榜单是「一次拉一批、短时间内很多人看」的典型场景，所以策略很明确：
//! 目录写死在前端能直接用的常量里（不靠远端发现），结果按 `源:id` 缓存 10 分钟，
//! 拉取本身交给 [`ChartProvider`]（由源层实现），这样缓存与归一化都能脱网单测。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::online::budget::Budget;
use crate::online::cache::LruTtl;
use crate::online::error::OnlineResult;

/// 榜单默认缓存时长。太短会把源站打爆，太长用户觉得「榜单不动」。
pub const CHART_TTL: Duration = Duration::from_secs(600);
/// 一个榜单最多留这么多条。
pub const CHART_LIMIT: usize = 200;
/// 缓存里最多放这么多个榜单。
pub const CHART_CACHE_CAP: usize = 32;

/// 榜单类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChartKind {
    /// 热歌
    Hot,
    /// 新歌
    New,
    /// 飙升
    Rising,
    /// 原创
    Original,
    /// 歌手榜
    Singer,
}

impl ChartKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChartKind::Hot => "hot",
            ChartKind::New => "new",
            ChartKind::Rising => "rising",
            ChartKind::Original => "original",
            ChartKind::Singer => "singer",
        }
    }
}

/// 一个榜单的静态描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chart {
    /// 源 key（`wy`/`tx`/`kg`/`kw`/`mg`）。
    pub source: &'static str,
    /// 源站榜单 id。
    pub id: &'static str,
    pub name: &'static str,
    pub kind: ChartKind,
}

impl Chart {
    /// 缓存键：`源:id`。
    pub fn key(&self) -> String {
        format!("{}:{}", self.source, self.id)
    }

    pub fn kind_str(&self) -> &'static str {
        self.kind.as_str()
    }
}

/// 内置目录。
///
/// 这些 id 是各源公开榜单的稳定标识；某个源改接口时只需要改这里，前端不用动。
pub const CHARTS: [Chart; 15] = [
    Chart { source: "wy", id: "3778678", name: "网易云热歌榜", kind: ChartKind::Hot },
    Chart { source: "wy", id: "3779629", name: "网易云新歌榜", kind: ChartKind::New },
    Chart { source: "wy", id: "19723756", name: "网易云飙升榜", kind: ChartKind::Rising },
    Chart { source: "wy", id: "2884035", name: "网易云原创榜", kind: ChartKind::Original },
    Chart { source: "tx", id: "4", name: "QQ 热歌榜", kind: ChartKind::Hot },
    Chart { source: "tx", id: "26", name: "QQ 热歌榜（旧）", kind: ChartKind::Hot },
    Chart { source: "tx", id: "27", name: "QQ 新歌榜", kind: ChartKind::New },
    Chart { source: "tx", id: "62", name: "QQ 飙升榜", kind: ChartKind::Rising },
    Chart { source: "kg", id: "8888", name: "酷狗 TOP500", kind: ChartKind::Hot },
    Chart { source: "kg", id: "6666", name: "酷狗 飙升榜", kind: ChartKind::Rising },
    Chart { source: "kg", id: "59703", name: "酷狗 新歌榜", kind: ChartKind::New },
    Chart { source: "kw", id: "16", name: "酷我 热歌榜", kind: ChartKind::Hot },
    Chart { source: "kw", id: "17", name: "酷我 新歌榜", kind: ChartKind::New },
    Chart { source: "mg", id: "27186466", name: "咪咕 热歌榜", kind: ChartKind::Hot },
    Chart { source: "mg", id: "27553319", name: "咪咕 新歌榜", kind: ChartKind::New },
];

/// 全部榜单。
pub fn all() -> &'static [Chart] {
    &CHARTS
}

/// 某个源的榜单。
pub fn by_source(source: &str) -> Vec<&'static Chart> {
    CHARTS.iter().filter(|c| c.source == source).collect()
}

/// 按 `源:id` 精确查找。
pub fn find(source: &str, id: &str) -> Option<&'static Chart> {
    CHARTS.iter().find(|c| c.source == source && c.id == id)
}

/// 某类榜单（跨源）。
pub fn by_kind(kind: ChartKind) -> Vec<&'static Chart> {
    CHARTS.iter().filter(|c| c.kind == kind).collect()
}

/// 榜单里的一条。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChartTrack {
    pub source: String,
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    /// 秒；0 = 未知。
    pub duration: i64,
    pub cover: String,
    /// 名次，从 1 开始（源站给什么就是什么，这里只做兜底）。
    pub rank: i32,
}

impl ChartTrack {
    /// 去重键：同源同 id。
    pub fn key(&self) -> String {
        format!("{}\u{1}{}", self.source, self.id)
    }

    /// 展示用「歌手 - 歌名」。
    pub fn label(&self) -> String {
        if self.singer.trim().is_empty() {
            self.name.clone()
        } else {
            format!("{} - {}", self.singer, self.name)
        }
    }
}

/// 归一化：补名次、丢空条目、去重、截断。
pub fn normalize(mut items: Vec<ChartTrack>, limit: usize) -> Vec<ChartTrack> {
    items.retain(|t| !t.id.trim().is_empty() && !t.name.trim().is_empty());
    // 名次缺失的按原顺序补，保证前端拿到连续名次
    let mut next_rank = 1;
    for t in items.iter_mut() {
        if t.rank <= 0 {
            t.rank = next_rank;
        }
        next_rank = next_rank.max(t.rank) + 1;
    }
    // 同 id 保留第一次出现（源站经常重复推同一首）
    let mut seen = std::collections::BTreeSet::new();
    items.retain(|t| seen.insert(t.key()));
    if limit > 0 && items.len() > limit {
        items.truncate(limit);
    }
    items
}

/// 拉取榜单的能力（由源层实现；本模块只负责缓存与归一化）。
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

pub trait ChartProvider: Send + Sync {
    fn fetch<'a>(
        &'a self,
        chart: &'a Chart,
        budget: &'a Budget,
    ) -> BoxFut<'a, OnlineResult<Vec<ChartTrack>>>;
}

/// 带缓存的榜单服务。
pub struct ChartService<P: ChartProvider> {
    provider: P,
    cache: LruTtl<String, Vec<ChartTrack>>,
    limit: usize,
}

impl<P: ChartProvider> ChartService<P> {
    pub fn new(provider: P) -> Self {
        ChartService {
            provider,
            cache: LruTtl::new(CHART_CACHE_CAP, CHART_TTL),
            limit: CHART_LIMIT,
        }
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit.max(1);
        self
    }

    pub fn provider(&self) -> &P {
        &self.provider
    }

    /// 拿一个榜单（命中缓存直接返回）。
    pub async fn get(&mut self, chart: &Chart, budget: &Budget) -> OnlineResult<Vec<ChartTrack>> {
        let key = chart.key();
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit);
        }
        let items = self.provider.fetch(chart, budget).await?;
        let items = normalize(items, self.limit);
        self.cache.put(key, items.clone());
        Ok(items)
    }

    /// 强制刷新（用户点「换一批」）。
    pub async fn refresh(
        &mut self,
        chart: &Chart,
        budget: &Budget,
    ) -> OnlineResult<Vec<ChartTrack>> {
        self.cache.remove(&chart.key());
        self.get(chart, budget).await
    }

    pub fn invalidate(&mut self, source: &str, id: &str) {
        self.cache.remove(&format!("{source}:{id}"));
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::error::OnlineError;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn catalog_lookup() {
        assert!(all().len() >= 10);
        assert_eq!(find("wy", "3778678").map(|c| c.name), Some("网易云热歌榜"));
        assert!(find("wy", "nope").is_none());
        assert_eq!(by_source("tx").len(), 4);
        assert!(by_source("nope").is_empty());
        assert!(!by_kind(ChartKind::Hot).is_empty());
        assert_eq!(ChartKind::Rising.as_str(), "rising");
        let c = find("kg", "8888").expect("chart");
        assert_eq!(c.key(), "kg:8888");
    }

    #[test]
    fn catalog_keys_are_unique() {
        let mut keys: Vec<String> = all().iter().map(|c| c.key()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), all().len(), "目录里不能有重复的 源:id");
    }

    #[test]
    fn normalize_fills_ranks_and_dedupes() {
        let items = vec![
            ChartTrack { source: "wy".into(), id: "1".into(), name: "a".into(), ..Default::default() },
            ChartTrack { source: "wy".into(), id: "1".into(), name: "a again".into(), ..Default::default() },
            ChartTrack { source: "wy".into(), id: "".into(), name: "no id".into(), ..Default::default() },
            ChartTrack { source: "wy".into(), id: "2".into(), name: "".into(), ..Default::default() },
            ChartTrack { source: "wy".into(), id: "3".into(), name: "c".into(), rank: 9, ..Default::default() },
        ];
        let got = normalize(items, 0);
        assert_eq!(got.len(), 2, "空 id/空名/重复都要去掉：{got:?}");
        assert_eq!(got[0].id, "1");
        assert_eq!(got[0].rank, 1);
        assert_eq!(got[1].id, "3");
        assert_eq!(got[1].rank, 9, "已有名次不动");
    }

    #[test]
    fn normalize_truncates() {
        let items: Vec<ChartTrack> = (0..10)
            .map(|i| ChartTrack {
                source: "wy".into(),
                id: i.to_string(),
                name: format!("n{i}"),
                ..Default::default()
            })
            .collect();
        assert_eq!(normalize(items.clone(), 3).len(), 3);
        assert_eq!(normalize(items, 0).len(), 10, "0 = 不限");
    }

    #[test]
    fn track_helpers() {
        let t = ChartTrack {
            source: "wy".into(),
            id: "1".into(),
            name: "歌".into(),
            singer: "手".into(),
            ..Default::default()
        };
        assert_eq!(t.label(), "手 - 歌");
        assert_eq!(t.key(), "wy\u{1}1");
        let no_singer = ChartTrack { singer: String::new(), ..t };
        assert_eq!(no_singer.label(), "歌");
    }

    struct FakeProvider {
        calls: AtomicU32,
        items: Vec<ChartTrack>,
        fail: bool,
    }

    impl FakeProvider {
        fn new(items: Vec<ChartTrack>) -> FakeProvider {
            FakeProvider { calls: AtomicU32::new(0), items, fail: false }
        }
        fn failing() -> FakeProvider {
            FakeProvider { calls: AtomicU32::new(0), items: vec![], fail: true }
        }
    }

    impl ChartProvider for FakeProvider {
        fn fetch<'a>(
            &'a self,
            _chart: &'a Chart,
            _budget: &'a Budget,
        ) -> BoxFut<'a, OnlineResult<Vec<ChartTrack>>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.fail {
                    return Err(OnlineError::network("榜单接口超时"));
                }
                Ok(self.items.clone())
            })
        }
    }

    fn sample() -> Vec<ChartTrack> {
        vec![
            ChartTrack { source: "wy".into(), id: "1".into(), name: "a".into(), ..Default::default() },
            ChartTrack { source: "wy".into(), id: "2".into(), name: "b".into(), ..Default::default() },
        ]
    }

    #[tokio::test]
    async fn second_call_hits_cache() {
        let mut svc = ChartService::new(FakeProvider::new(sample()));
        let chart = find("wy", "3778678").expect("chart");
        let budget = Budget::new(Duration::from_secs(5));
        let a = svc.get(chart, &budget).await.expect("first");
        let b = svc.get(chart, &budget).await.expect("second");
        assert_eq!(a, b);
        assert_eq!(svc.provider().calls.load(Ordering::SeqCst), 1, "第二次应该命中缓存");
        assert_eq!(svc.cached_count(), 1);
    }

    #[tokio::test]
    async fn refresh_bypasses_cache() {
        let mut svc = ChartService::new(FakeProvider::new(sample()));
        let chart = find("wy", "3778678").expect("chart");
        let budget = Budget::new(Duration::from_secs(5));
        svc.get(chart, &budget).await.expect("first");
        svc.refresh(chart, &budget).await.expect("refresh");
        assert_eq!(svc.provider().calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn provider_error_is_not_cached() {
        let mut svc = ChartService::new(FakeProvider::failing());
        let chart = find("wy", "3778678").expect("chart");
        let budget = Budget::new(Duration::from_secs(5));
        assert!(svc.get(chart, &budget).await.is_err());
        assert_eq!(svc.cached_count(), 0, "失败不该进缓存");
        assert!(svc.get(chart, &budget).await.is_err());
        assert_eq!(svc.provider().calls.load(Ordering::SeqCst), 2, "失败后下次还要真拉");
    }

    #[tokio::test]
    async fn limit_is_applied_on_store() {
        let items: Vec<ChartTrack> = (0..20)
            .map(|i| ChartTrack {
                source: "wy".into(),
                id: i.to_string(),
                name: format!("n{i}"),
                ..Default::default()
            })
            .collect();
        let mut svc = ChartService::new(FakeProvider::new(items)).with_limit(5);
        let chart = find("wy", "3778678").expect("chart");
        let budget = Budget::new(Duration::from_secs(5));
        assert_eq!(svc.get(chart, &budget).await.expect("get").len(), 5);
    }
}
