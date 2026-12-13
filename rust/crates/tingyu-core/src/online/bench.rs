//! 在线模块的可复现基准。
//!
//! 只测**纯逻辑**（打分、排序、去重），不触网——网络路径由 `#[ignore]` 的
//! 集成用例覆盖。这样基准在任何机器上都能跑，数字只反映我们自己的代码。
//!
//! 跑法：
//! ```text
//! cargo test -p tingyu-core online::bench -- --ignored --nocapture
//! ```
//!
//! 输出是每行一个 JSON，字段固定：`case / iters / items / p50_us / p95_us / ops_per_sec`。
//! 想比较两个版本，把两次输出贴一起看即可。

use std::time::Instant;

use super::matching::{rank_with_fallback, Candidate, MatchMode};
use super::search::dedupe;
use tingyu_sources::Item;

/// 固定查询集：覆盖中文长名、英文、短名、带版本词、纯歌手、空查询。
const QUERIES: [&str; 6] = [
    "莫问归期",
    "同花顺",
    "The Phantom of the Opera",
    "起风了",
    "蒋雪儿",
    "",
];

/// 固定结果集：6 个源 × 50 条，名字里掺入版本词、括号注释、近似标题。
fn corpus() -> Vec<Item> {
    let sources = ["wy", "kw", "kg", "tx", "mg", "local"];
    let bases = [
        ("莫问归期", "蒋雪儿"),
        ("同花顺", "某某"),
        ("The Phantom of the Opera", "Sarah Brightman"),
        ("起风了", "买辣椒也用券"),
        ("归期赶路人", "路人甲"),
        ("完全不同", "别人"),
    ];
    let suffixes = ["", " (Live版)", "（伴奏）", " (Remix)", " live", " 女声版"];
    let mut out = Vec::with_capacity(sources.len() * 50);
    for (si, source) in sources.iter().enumerate() {
        for i in 0..50usize {
            let (name, singer) = bases[(si + i) % bases.len()];
            let suffix = suffixes[i % suffixes.len()];
            out.push(Item {
                source: (*source).to_string(),
                id: format!("{source}-{i}"),
                name: format!("{name}{suffix}"),
                singer: singer.to_string(),
                album: format!("专辑{}", i % 7),
                duration: String::new(),
                duration_s: Some(180 + (i as u32 % 60)),
                ext: "mp3".to_string(),
                size: Some(3_000_000 + i as u64 * 1000),
                url: format!("http://127.0.0.1/{source}/{i}.mp3"),
                ..Default::default()
            });
        }
    }
    out
}

fn pct(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn report(case: &str, items: usize, iters: usize, mut samples: Vec<u128>) {
    samples.sort_unstable();
    let p50 = pct(&samples, 0.50);
    let p95 = pct(&samples, 0.95);
    let total_us: u128 = samples.iter().sum();
    let ops = if total_us == 0 {
        0.0
    } else {
        (iters as f64) * 1_000_000.0 / total_us as f64
    };
    println!(
        "{{\"case\":\"{case}\",\"iters\":{iters},\"items\":{items},\"p50_us\":{p50},\"p95_us\":{p95},\"ops_per_sec\":{ops:.0}}}"
    );
}

/// 打分 + 排序：6 个查询 × 300 条结果，各跑 200 轮。
#[test]
#[ignore = "基准，用 --ignored --nocapture 手动跑"]
fn bench_rank_pipeline() {
    let items = corpus();
    assert_eq!(items.len(), 300);
    for q in QUERIES {
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let candidates: Vec<Candidate> = items.iter().cloned().map(Candidate::new).collect();
            let start = Instant::now();
            let ranked = rank_with_fallback(candidates, q, MatchMode::Smart);
            samples.push(start.elapsed().as_micros());
            assert!(!ranked.is_empty(), "查询 {q:?} 不该返回空");
        }
        report("rank_with_fallback", items.len(), 200, samples);
    }
}

/// 去重：300 条里大量跨源同名，各跑 200 轮。
#[test]
#[ignore = "基准，用 --ignored --nocapture 手动跑"]
fn bench_dedupe() {
    let items = corpus();
    let mut samples = Vec::with_capacity(200);
    for _ in 0..200 {
        let mut batch = items.clone();
        let start = Instant::now();
        dedupe(&mut batch);
        samples.push(start.elapsed().as_micros());
    }
    report("dedupe", items.len(), 200, samples);
}
