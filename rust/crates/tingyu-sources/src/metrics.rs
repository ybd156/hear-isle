//! 轻量指标：为三项性能指标（单源搜索 P95 / 多源并行总耗时 / 直链解析 P95）
//! 埋好测量点。
//!
//! 只依赖原子量与固定桶直方图，不引第三方 metrics 栈：
//! * `search.source{key}` —— 单个源的搜索耗时
//! * `search.total` —— 多源并行搜索的整体耗时
//! * `resolve.total` —— 直链解析耗时（含降级与跨源兜底）
//!
//! 桶是 2 的幂（微秒），p50/p95 取「命中桶的上界」，足够做趋势与回归对比。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 2^0 .. 2^63 微秒（约 292 年），够用。
const BUCKETS: usize = 64;

#[derive(Debug, Clone)]
pub struct Histogram {
    buckets: [u64; BUCKETS],
    count: u64,
    sum_us: u64,
    min_us: u64,
    max_us: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram {
            buckets: [0; BUCKETS],
            count: 0,
            sum_us: 0,
            min_us: u64::MAX,
            max_us: 0,
        }
    }
}

/// 一次快照（毫秒，便于直接写进报告）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistSnapshot {
    pub count: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub avg_ms: f64,
    pub max_ms: f64,
}

fn bucket_of(us: u64) -> usize {
    if us == 0 {
        return 0;
    }
    let idx = 64 - us.leading_zeros() as usize; // 1..=64
    idx.min(BUCKETS) - 1
}

fn bucket_upper_us(idx: usize) -> u64 {
    // 桶 idx 覆盖 [2^idx, 2^(idx+1))，上界取 2^(idx+1)-1（分位值向上取整）。
    1u64
        .checked_shl(idx as u32 + 1)
        .map(|v| v - 1)
        .unwrap_or(u64::MAX)
}

impl Histogram {
    pub fn observe(&mut self, dur: Duration) {
        let us = dur.as_micros().max(1).min(u64::MAX as u128) as u64;
        self.buckets[bucket_of(us)] += 1;
        self.count += 1;
        self.sum_us = self.sum_us.saturating_add(us);
        self.min_us = self.min_us.min(us);
        self.max_us = self.max_us.max(us);
    }

    /// 分位（0.0..=1.0）：命中桶的上界，微秒。
    pub fn quantile_us(&self, q: f64) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let q = q.clamp(0.0, 1.0);
        let target = ((self.count as f64) * q).ceil().max(1.0) as u64;
        let mut seen = 0u64;
        for (idx, hits) in self.buckets.iter().enumerate() {
            seen += hits;
            if seen >= target {
                return bucket_upper_us(idx);
            }
        }
        self.max_us
    }

    pub fn snapshot(&self) -> HistSnapshot {
        if self.count == 0 {
            return HistSnapshot::default();
        }
        HistSnapshot {
            count: self.count,
            p50_ms: self.quantile_us(0.50) as f64 / 1000.0,
            p95_ms: self.quantile_us(0.95) as f64 / 1000.0,
            avg_ms: self.sum_us as f64 / self.count as f64 / 1000.0,
            max_ms: self.max_us as f64 / 1000.0,
        }
    }
}

#[derive(Default)]
struct Metrics {
    search_source: Mutex<HashMap<String, Histogram>>,
    search_total: Mutex<Histogram>,
    resolve_total: Mutex<Histogram>,
    counters: Mutex<HashMap<String, u64>>,
}

fn global() -> &'static Metrics {
    static METRICS: OnceLock<Metrics> = OnceLock::new();
    METRICS.get_or_init(Metrics::default)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn observe_search_source(key: &str, dur: Duration) {
    let mut map = lock(&global().search_source);
    map.entry(key.to_string()).or_default().observe(dur);
}

pub fn observe_search_total(dur: Duration) {
    lock(&global().search_total).observe(dur);
}

pub fn observe_resolve(dur: Duration) {
    lock(&global().resolve_total).observe(dur);
}

/// 计数器（缓存命中/未命中、重试次数、取消次数…）。
pub fn incr(name: &str) {
    incr_by(name, 1);
}

pub fn incr_by(name: &str, delta: u64) {
    let mut counters = lock(&global().counters);
    *counters.entry(name.to_string()).or_insert(0) += delta;
}

/// 一次性读出全部指标（供 `/healthz` 与基准脚本使用）。
pub fn snapshot() -> serde_json::Value {
    let mut sources = serde_json::Map::new();
    for (key, hist) in lock(&global().search_source).iter() {
        let snap = hist.snapshot();
        sources.insert(
            key.clone(),
            serde_json::json!({
                "count": snap.count,
                "p50_ms": snap.p50_ms,
                "p95_ms": snap.p95_ms,
                "avg_ms": snap.avg_ms,
                "max_ms": snap.max_ms,
            }),
        );
    }
    let total = lock(&global().search_total).snapshot();
    let resolve = lock(&global().resolve_total).snapshot();
    let counters = lock(&global().counters).clone();
    serde_json::json!({
        "search_source": sources,
        "search_total": {
            "count": total.count, "p50_ms": total.p50_ms, "p95_ms": total.p95_ms,
            "avg_ms": total.avg_ms, "max_ms": total.max_ms,
        },
        "resolve_total": {
            "count": resolve.count, "p50_ms": resolve.p50_ms, "p95_ms": resolve.p95_ms,
            "avg_ms": resolve.avg_ms, "max_ms": resolve.max_ms,
        },
        "counters": counters,
    })
}

pub fn reset() {
    lock(&global().search_source).clear();
    *lock(&global().search_total) = Histogram::default();
    *lock(&global().resolve_total) = Histogram::default();
    lock(&global().counters).clear();
}

/// 计时器：`let t = Timer::start(); ... t.elapsed()`。
#[derive(Debug)]
pub struct Timer {
    start: Instant,
}

impl Timer {
    pub fn start() -> Self {
        Timer {
            start: Instant::now(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    /// 记录到指定指标后返回耗时。
    pub fn observe_search_source(&self, key: &str) -> Duration {
        let dur = self.elapsed();
        observe_search_source(key, dur);
        dur
    }

    pub fn observe_resolve(&self) -> Duration {
        let dur = self.elapsed();
        observe_resolve(dur);
        dur
    }

    /// 多源搜索总耗时（一次 `/search` 从入口到聚合完成）。
    pub fn observe_search_total(&self) -> Duration {
        let dur = self.elapsed();
        observe_search_total(dur);
        dur
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist_with(samples: &[u64]) -> Histogram {
        let mut hist = Histogram::default();
        for us in samples {
            hist.observe(Duration::from_micros(*us));
        }
        hist
    }

    #[test]
    fn bucket_boundaries() {
        assert_eq!(bucket_of(1), 0);
        assert_eq!(bucket_of(2), 1);
        assert_eq!(bucket_of(3), 1);
        assert_eq!(bucket_of(1024), 10);
        assert_eq!(bucket_of(u64::MAX), BUCKETS - 1);
    }

    #[test]
    fn percentiles_are_upper_bounds() {
        let samples: Vec<u64> = (1..=100).collect();
        let hist = hist_with(&samples);
        assert_eq!(hist.count, 100);
        let p50 = hist.quantile_us(0.50);
        let p95 = hist.quantile_us(0.95);
        assert!(p50 >= 50 && p50 <= 64, "p50={p50}");
        assert!(p95 >= 95 && p95 <= 128, "p95={p95}");
        assert!(p95 >= p50);
        assert_eq!(hist.snapshot().count, 100);
    }

    #[test]
    fn empty_histogram_is_zero() {
        let hist = Histogram::default();
        assert_eq!(hist.quantile_us(0.95), 0);
        let snap = hist.snapshot();
        assert_eq!(snap.count, 0);
        assert_eq!(snap.p95_ms, 0.0);
    }

    #[test]
    fn snapshot_reports_avg_and_max() {
        let hist = hist_with(&[1000, 3000, 2000]);
        let snap = hist.snapshot();
        assert_eq!(snap.count, 3);
        assert!((snap.avg_ms - 2.0).abs() < 0.01, "avg={}", snap.avg_ms);
        assert!(snap.max_ms >= 2.9);
    }

    #[test]
    fn global_snapshot_has_three_metrics() {
        reset();
        observe_search_source("wy", Duration::from_millis(12));
        observe_search_total(Duration::from_millis(30));
        observe_resolve(Duration::from_millis(45));
        incr("cache.hit");
        incr("cache.hit");
        let snap = snapshot();
        assert!(snap["search_source"]["wy"]["count"].as_u64().unwrap() >= 1);
        assert!(snap["search_total"]["count"].as_u64().unwrap() >= 1);
        assert!(snap["resolve_total"]["count"].as_u64().unwrap() >= 1);
        assert_eq!(snap["counters"]["cache.hit"].as_u64().unwrap(), 2);
        reset();
        let cleared = snapshot();
        assert_eq!(cleared["counters"]["cache.hit"], serde_json::Value::Null);
    }
}
