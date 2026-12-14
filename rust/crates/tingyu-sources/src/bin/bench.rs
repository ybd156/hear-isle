//! 离线确定性基准：不联网，只跑真实的聚合/去重/排序路径。
//!
//! 目的不是"测网速"（那件事在端到端验收里由 captain 用真实请求测），
//! 而是把「一次 /search 里我们自己的 CPU 成本」单独拎出来，并且保证
//! 同样的输入永远给同样的输出——这样跨机器、跨次运行的数字可以对比。
//!
//! ```text
//! SOURCES=wy,kw,kg LIMIT=30 TRIALS=200 cargo run --release --bin bench -p tingyu-sources
//! ```
//!
//! 输出：SOURCES / LIMIT / TRIALS，聚合耗时与"模拟上游耗时"的
//! p50/p95/p99，跨源去重比例，以及各源失败率。

use std::time::{Duration, Instant};

use tingyu_sources::search::{aggregate, SearchEvent};
use tingyu_sources::Item;

/// 确定性伪随机（LCG）：同一个种子在同一平台给同一串数，不依赖系统时间。
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Lcg(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        debug_assert!(lo <= hi);
        lo + self.next_u64() % (hi - lo + 1)
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn env_keys(default: &[&str]) -> Vec<String> {
    match std::env::var("SOURCES") {
        Ok(raw) if !raw.trim().is_empty() => raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => default.iter().map(|s| s.to_string()).collect(),
    }
}

fn percentile(sorted: &[u64], q: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn pcts(samples: &[u64]) -> (u64, u64, u64, u64) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let p50 = percentile(&sorted, 0.50);
    let p95 = percentile(&sorted, 0.95);
    let p99 = percentile(&sorted, 0.99);
    let max = sorted.last().copied().unwrap_or(0);
    (p50, p95, p99, max)
}

fn main() {
    let keys = env_keys(&["wy", "kw", "kg"]);
    let limit = env_usize("LIMIT", 30);
    let trials = env_usize("TRIALS", 200);

    println!("SOURCES={}", keys.join(","));
    println!("LIMIT={limit}");
    println!("TRIALS={trials}");

    let mut agg_samples: Vec<u64> = Vec::with_capacity(trials);
    let mut upstream_samples: Vec<u64> = Vec::with_capacity(trials);
    let mut before_total = 0usize;
    let mut after_total = 0usize;
    let mut error_total = 0usize;
    let mut source_total = 0usize;

    for trial in 0..trials {
        let mut rng = Lcg::new(0x5EED_1234 ^ trial as u64);
        let mut events: Vec<SearchEvent> = Vec::new();
        events.push(SearchEvent::Meta {
            keyword: "bench".to_string(),
            sources: keys.clone(),
            limit,
        });

        let mut slowest = 0u64;
        for (si, key) in keys.iter().enumerate() {
            source_total += 1;
            // 每个源 ~15% 概率整源失败（网络抖动），用来覆盖错误聚合路径。
            if rng.range(0, 99) < 15 {
                error_total += 1;
                events.push(SearchEvent::Error {
                    source: key.clone(),
                    error: "bench: simulated upstream timeout".to_string(),
                    kind: "network".to_string(),
                });
                continue;
            }

            // 上游耗时：120..1200ms，酷我偏快、酷狗偏慢（贴近真实体感）。
            let (lo, hi) = match key.as_str() {
                "kw" => (120, 700),
                "kg" => (260, 1200),
                _ => (180, 900),
            };
            let elapsed_ms = rng.range(lo, hi);
            slowest = slowest.max(elapsed_ms);

            let mut items = Vec::with_capacity(limit);
            for i in 0..limit {
                // 40% 的条目在跨源之间故意撞名（不同 id），用来量去重比例。
                let dup = i % 5 < 2;
                let name = if dup {
                    format!("bench song {}", i)
                } else {
                    format!("bench song {si}-{i}")
                };
                items.push(Item {
                    source: key.clone(),
                    id: format!("{key}-{i}"),
                    name,
                    singer: "bench artist".to_string(),
                    album: "bench album".to_string(),
                    duration: "03:20".to_string(),
                    duration_s: Some(200),
                    ext: "mp3".to_string(),
                    size: Some(8_000_000),
                    ..Default::default()
                });
            }
            before_total += items.len();
            events.push(SearchEvent::Source {
                source: key.clone(),
                items,
                elapsed_ms,
            });
        }

        let started = Instant::now();
        let result = aggregate(&events);
        let cost_us = started.elapsed().as_micros() as u64;
        after_total += result.items.len();

        agg_samples.push(cost_us);
        upstream_samples.push(slowest);
    }

    let (a50, a95, a99, amax) = pcts(&agg_samples);
    let (u50, u95, u99, umax) = pcts(&upstream_samples);
    let dedupe_ratio = if before_total == 0 {
        0.0
    } else {
        1.0 - (after_total as f64 / before_total as f64)
    };
    let error_rate = if source_total == 0 {
        0.0
    } else {
        error_total as f64 / source_total as f64
    };

    println!(
        "aggregate_us p50={a50} p95={a95} p99={a99} max={amax}  (n={trials} trials)"
    );
    println!(
        "upstream_ms  p50={u50} p95={u95} p99={u99} max={umax}  (慢源耗时，模拟值)"
    );
    println!(
        "dedupe_ratio={dedupe_ratio:.3} (before={before_total} after={after_total})"
    );
    println!("source_error_rate={error_rate:.3} ({error_total}/{source_total})");
    println!(
        "aggregate_share_of_total={:.4}",
        if u95 == 0 {
            0.0
        } else {
            (a95 as f64 / 1000.0) / u95 as f64
        }
    );

    // 固定一行汇总，方便 CI 里 grep。
    println!(
        "SUMMARY sources={} limit={} trials={} agg_p95_us={} agg_p99_us={} dedupe={:.3} err={:.3}",
        keys.len(),
        limit,
        trials,
        a95,
        a99,
        dedupe_ratio,
        error_rate
    );

    // 基准不该有慢到离谱的回归：聚合路径 5ms 以上基本说明去重退化了。
    if a99 > 5_000 {
        eprintln!("bench: aggregate p99 {}us 超过 5ms 阈值", a99);
        std::process::exit(1);
    }
    let _ = Duration::from_millis(0);
}
