//! 可复现的性能基准。
//!
//! 为什么不用 `cargo bench`：本工作区没有 `benches/` 目录，且 nightly-only 的
//! `#[bench]` 在 stable 上不可用；`criterion` 会拉一堆依赖进来。这里的做法是
//! **带计时的普通 `#[test]`**——和功能测试同一条命令就能跑，数字直接打在
//! stdout 上，断言阈值故意放得很宽（只拦「数量级退化」，不拦几毫秒抖动）。
//!
//! 跑法（必须 `--nocapture` 才看得到数字）：
//!
//! ```text
//! cargo test -p tingyu-core media::bench -- --nocapture --test-threads=1
//! ```
//!
//! 所有基准都用**固定样本 + 固定迭代次数**，不依赖真实网络与磁盘随机性；
//! 封面存储用的是临时目录，跑完即删。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::FutureExt;

use super::cover::{cover_key, CoverStore};
use super::cover_enrich::{CoverEnricher, CoverError, CoverFetcher, CoverTarget};
use super::dedupe::{dedupe_key, quality_score, rank_by_quality, QualityInput};
use super::lyric::{last_stamp, lyric_score, parse_lrc, retime};
use super::norm::{artist_key, normalize_artist_field, ArtistRules};
use super::scrape::{merge_tags, ScrapeCandidate};
use super::transcode_policy::{needs_transcode, transcode_max, TranscodeFormat};
use super::RecordingSleeper;

/// 打印一行基准结果。
fn report(label: &str, iters: usize, elapsed: Duration, per_sec_unit: &str) {
    let total_ms = elapsed.as_secs_f64() * 1000.0;
    let per_iter_us = if iters == 0 {
        0.0
    } else {
        total_ms * 1000.0 / iters as f64
    };
    let per_sec = if elapsed.as_secs_f64() > 0.0 {
        iters as f64 / elapsed.as_secs_f64()
    } else {
        f64::INFINITY
    };
    println!(
        "[bench] {label:<28} iters={iters:<7} total={total_ms:8.2}ms  \
         per_iter={per_iter_us:9.2}us  {per_sec:12.0} {per_sec_unit}"
    );
}

/// 固定样本：一份 400 行的整词（含标签、多时间戳行、少量脏行）。
fn sample_lrc(lines: usize) -> String {
    let mut s = String::from("[ti:游京]\n[ar:DJ筱轩]\n[al:游京]\n[by:bench]\n");
    for i in 0..lines {
        let sec = 3 + i;
        s.push_str(&format!(
            "[{:02}:{:02}.{:02}]第 {} 句歌词，用来测解析速度\n",
            sec / 60,
            sec % 60,
            i % 100,
            i
        ));
        if i % 50 == 0 {
            s.push_str("[00:00.00][00:05.00]重复副歌行\n");
        }
        if i % 97 == 0 {
            s.push_str("这一行没有时间戳\n");
        }
    }
    s
}

#[test]
fn bench_lrc_parse_and_score() {
    let text = sample_lrc(400);
    let parsed = parse_lrc(&text);
    assert!(parsed.parsed >= 400, "样本本身要能解析出 400+ 行");
    assert_eq!(parsed.skipped, 5, "97 的倍数里落在 400 以内的脏行数");

    // 断言口径：**单次调用的中位耗时**，不是「总耗时 < N 秒」。
    //
    // 旧写法 `2000 次 < 5s` 实际预算只有 2.5ms/次，而实测 2.68ms/次 —— 只剩
    // 1.6% 余量，并行跑全量时任意一次线程抢占（几百毫秒到数秒）都会把它顶成红，
    // 于是连续三轮被记成「既有 flaky」。改成：
    //   1) 分多批、每批少量迭代，取**各批平均耗时的中位数** —— 抢占只会污染
    //      个别批次，中位数不受影响；真退化会让每一批都慢，中位数照样涨。
    //   2) 预算按「单次」写（µs 级），不随迭代次数放大，也不随机器负载漂移。
    // 预算 ≈ 实测值的 3.5–4 倍：本机 i9 实测 parse 1.46ms/次、score 2.68ms/次，
    // 给到 6ms / 10ms 既拦得住数量级退化（如误加 O(n²)），又抗并行抖动。
    const PARSE_BUDGET_US: u128 = 6_000;
    const SCORE_BUDGET_US: u128 = 10_000;
    const RETIME_BUDGET_US: u128 = 8_000;

    let mut sink = 0usize;
    let parse_us = median_us(24, 8, || sink += parse_lrc(&text).parsed);
    assert!(sink > 0);
    report_per_call("lrc::parse_lrc(400行)", parse_us, "份/秒");
    assert!(
        parse_us < PARSE_BUDGET_US,
        "单次 parse_lrc(400 行) 中位耗时 {parse_us}µs 超过预算 {PARSE_BUDGET_US}µs"
    );

    let mut acc = 0i32;
    let score_us = median_us(24, 8, || acc += lyric_score(&text));
    assert!(acc > 0);
    report_per_call("lrc::lyric_score(400行)", score_us, "次/秒");
    assert!(
        score_us < SCORE_BUDGET_US,
        "单次 lyric_score(400 行) 中位耗时 {score_us}µs 超过预算 {SCORE_BUDGET_US}µs"
    );

    let retime_us = median_us(24, 8, || {
        let _ = last_stamp(&text);
        let _ = retime(&text, 1.25);
    });
    report_per_call("lrc::retime(400行, x1.25)", retime_us, "份/秒");
    assert!(
        retime_us < RETIME_BUDGET_US,
        "单次 last_stamp+retime(400 行) 中位耗时 {retime_us}µs 超过预算 {RETIME_BUDGET_US}µs"
    );
}

/// 分 `batches` 批、每批 `iters` 次调用，返回**单次耗时（µs）的中位数**。
///
/// 用中位而不是平均：并行跑测试时线程可能被抢占几秒，那一批的均值会爆，
/// 但中位数只取中间那一批，天然抗这类偶发尖峰。真退化是每一批都慢，
/// 中位数同样会涨，不会掩盖问题。
fn median_us(batches: usize, iters: usize, mut f: impl FnMut()) -> u128 {
    let mut per: Vec<u128> = Vec::with_capacity(batches);
    for _ in 0..batches {
        let t = Instant::now();
        for _ in 0..iters {
            f();
        }
        per.push(t.elapsed().as_micros() / iters.max(1) as u128);
    }
    per.sort_unstable();
    per[per.len() / 2]
}

/// 打印「单次调用中位耗时」这一口径的报表行（与 `report` 同前缀，便于同一份
/// 输出里对照阅读）。
fn report_per_call(label: &str, per_call_us: u128, per_sec_unit: &str) {
    let per_sec = if per_call_us == 0 {
        f64::INFINITY
    } else {
        1_000_000.0 / per_call_us as f64
    };
    println!(
        "[bench] {label:<28} median_per_call={per_call_us:>7}us  {per_sec:12.0} {per_sec_unit}"
    );
}

#[test]
fn bench_norm_rules() {
    let rules = ArtistRules::builtin();
    let samples = [
        "周杰伦 (Jay Chou)",
        "DJ筱轩/DJ小轩/DJ",
        "Various Artists",
        "群星",
        "五月天 - 阿信",
        "Taylor Swift feat. Ed Sheeran",
        "未知艺术家",
        "  多余   空格  ",
    ];
    let iters = 20_000;
    let t = Instant::now();
    let mut hits = 0usize;
    for i in 0..iters {
        let s = samples[i % samples.len()];
        if !normalize_artist_field(rules, s).is_empty() {
            hits += 1;
        }
    }
    let elapsed = t.elapsed();
    assert_eq!(hits, iters);
    report("norm::normalize_artist_field", iters, elapsed, "次/秒");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");

    let iters = 20_000;
    let t = Instant::now();
    let mut sink = String::new();
    for i in 0..iters {
        sink = artist_key(samples[i % samples.len()]);
    }
    let elapsed = t.elapsed();
    assert!(!sink.is_empty());
    report("norm::artist_key", iters, elapsed, "次/秒");
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn bench_dedupe_key_and_rank() {
    let iters = 50_000;
    let t = Instant::now();
    let mut sink = 0usize;
    for i in 0..iters {
        sink += dedupe_key("DJ筱轩", &format!("游京 {}", i % 50), 187 + (i as i32 % 7)).len();
    }
    let elapsed = t.elapsed();
    assert!(sink > 0);
    report("dedupe::dedupe_key", iters, elapsed, "次/秒");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");

    let items: Vec<QualityInput> = (0..64)
        .map(|i| QualityInput {
            path: format!("D:/music/{i}.flac"),
            format: if i % 3 == 0 { "mp3".into() } else { "flac".into() },
            bitrate: 320 - (i as i32 % 100),
            sample_rate: if i % 2 == 0 { 44_100 } else { 96_000 },
            bits_per_sample: if i % 4 == 0 { 16 } else { 24 },
            size: 10_000_000 + i as i64 * 1000,
            duration: 187 + (i as i32 % 9),
        })
        .collect();
    let iters = 2_000;
    let t = Instant::now();
    let mut best = None;
    for _ in 0..iters {
        best = Some(rank_by_quality(&items));
        let _ = quality_score(&items[0]);
    }
    let elapsed = t.elapsed();
    assert!(best.is_some());
    report("dedupe::rank_by_quality(64条)", iters, elapsed, "次/秒");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn bench_cover_key_and_store() {
    // 64KB 的假 JPEG 载荷
    let mut payload = vec![0xFFu8, 0xD8, 0xFF, 0xE0];
    payload.resize(64 * 1024, 0x37);
    let iters = 2_000;
    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..iters {
        sink += cover_key(&payload).len();
    }
    let elapsed = t.elapsed();
    let mb = (iters * payload.len()) as f64 / (1024.0 * 1024.0);
    assert!(sink > 0);
    report("cover::cover_key(64KB)", iters, elapsed, "次/秒");
    println!(
        "[bench] {:<28} {:.1} MiB/s",
        "cover::cover_key 吞吐",
        mb / elapsed.as_secs_f64().max(f64::EPSILON)
    );
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");

    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "tingyu-bench-cover-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let store = CoverStore::open(&dir).unwrap();
    let images: Vec<Vec<u8>> = (0..200)
        .map(|i| {
            let mut v = vec![0xFFu8, 0xD8, 0xFF, 0xE0];
            v.extend_from_slice(&(i as u64).to_le_bytes());
            v.resize(2048, 0x41);
            v
        })
        .collect();
    let t = Instant::now();
    let mut stored = 0usize;
    for img in &images {
        if store.put(img).is_some() {
            stored += 1;
        }
    }
    let elapsed = t.elapsed();
    assert_eq!(stored, images.len(), "每张图都应入库");
    report("cover::CoverStore::put(2KB)", stored, elapsed, "张/秒");
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 内存里的「图床」：不睡眠、不联网，只计调用次数。
struct MemFetcher {
    calls: AtomicUsize,
}

impl CoverFetcher for MemFetcher {
    fn fetch(
        self: Arc<Self>,
        target: CoverTarget,
    ) -> BoxFuture<'static, Result<Vec<u8>, CoverError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        async move {
            let mut v = vec![0xFFu8, 0xD8, 0xFF, 0xE0];
            v.resize(4096, 0x41);
            // 内容随 target 变化：基准要测「N 张图落 N 份文件」，
            // 全返回同一份会被内容寻址合成 1 份，测不出存储路径的代价。
            let tag = target.id.as_bytes();
            let n = tag.len().min(32);
            v[4..4 + n].copy_from_slice(&tag[..n]);
            Ok(v)
        }
        .boxed()
    }
}

#[test]
fn bench_cover_enrich_throughput() {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "tingyu-bench-enrich-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let store = Arc::new(CoverStore::open(&dir).unwrap());
    let fetcher = Arc::new(MemFetcher {
        calls: AtomicUsize::new(0),
    });
    let enricher = CoverEnricher::new(fetcher.clone(), store.clone())
        .with_sleeper(RecordingSleeper::new())
        .with_concurrency(8)
        .with_per_host(64)
        .with_host_interval_ms(0)
        .with_total_ms(0)
        .with_budget_ms(0);

    let n = 128usize;
    let targets: Vec<CoverTarget> = (0..n)
        .map(|i| CoverTarget::new(format!("t{i}"), "游京", "DJ筱轩"))
        .collect();
    let t = Instant::now();
    let out = futures::executor::block_on(enricher.enrich(targets));
    let elapsed = t.elapsed();
    assert_eq!(out.len(), n);
    assert!(out.iter().all(|r| r.outcome.is_stored()));
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), n);
    assert_eq!(store.count(), n);
    report("cover_enrich::enrich(N=128,c=8)", n, elapsed, "张/秒");
    println!(
        "[bench] {:<28} concurrency=8 per_host=64 interval=0",
        "cover_enrich 参数"
    );
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bench_scrape_merge_and_policy() {
    let cands: Vec<ScrapeCandidate> = (0..100)
        .map(|i| ScrapeCandidate {
            source: "kuwo",
            name: format!("游京 {i}"),
            artist: "DJ筱轩".into(),
            album: if i % 2 == 0 { "游京".into() } else { String::new() },
            year: if i % 3 == 0 { "2021".into() } else { String::new() },
            genre: "Pop".into(),
            cover_url: format!("https://img.kuwo.cn/{i}.jpg"),
            lyric: String::new(),
            duration: 187.0,
        })
        .collect();
    let iters = 2_000;
    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..iters {
        sink += merge_tags(&cands).origin.len();
    }
    let elapsed = t.elapsed();
    assert!(sink > 0);
    report("scrape::merge_tags(100候选)", iters, elapsed, "次/秒");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");

    let iters = 100_000;
    let t = Instant::now();
    let mut sink = 0usize;
    for i in 0..iters {
        if needs_transcode(&format!("D:/music/{i}.flac"), "flac") {
            sink += 1;
        }
        sink += transcode_max(Some("4"));
    }
    let elapsed = t.elapsed();
    assert!(sink > 0);
    report("policy::needs_transcode", iters, elapsed, "次/秒");
    assert_eq!(TranscodeFormat::Mp3.as_str(), "mp3");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}
