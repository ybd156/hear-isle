//! 去重键与质量排序。
//!
//! 两件事分开：
//! - **去重键**回答「这两条是不是同一首歌」。旧版是
//!   `lower(artist) \x00 lower(title) \x00 duration/5`，只做小写与去空白；
//!   于是 `G.E.M.` 与 `GEM`、`A-Lin` 与 `A Lin` 会被当成两首不同的歌，
//!   而库里这两条往往就是同一份文件的两个副本。这里复用归一层的比较键
//!   [`artist_key`]，标点/全半角/大小写一视同仁。
//! - **质量排序**回答「留哪一条」。旧版没有排序：谁先扫到谁显示，于是
//!   128k 的副本可能顶掉 24bit/96k 的那一条。这里给一个确定的分数，
//!   无损 > 高码率 > 高采样 > 高位深 > 每秒字节数，同分按路径字典序
//!   （保证同一批输入每次结果一样）。

use std::collections::BTreeMap;

use super::norm::artist_key;

/// 时长分档粒度（秒）。5 秒内的差异视为同一版。
pub const DURATION_BUCKET_SECS: i32 = 5;

/// 无损容器的格式名（小写，不带点）。
pub const LOSSLESS_FORMATS: &[&str] = &["flac", "alac", "wav", "aiff", "aif", "ape", "wv", "dsf", "dff"];

/// 时长分档：`-1` 表示时长未知。
pub fn duration_bucket(secs: i32) -> i32 {
    if secs <= 0 {
        return -1;
    }
    secs / DURATION_BUCKET_SECS
}

/// 「同一首歌」的判定键。`\u{1f}` 作分隔符：任何真实字段都不会包含它。
pub fn dedupe_key(artist: &str, title: &str, duration: i32) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}",
        artist_key(artist),
        artist_key(title),
        duration_bucket(duration)
    )
}

/// 质量评分用的最小字段集。
#[derive(Debug, Clone, Default)]
pub struct QualityInput {
    pub path: String,
    pub format: String,
    pub bitrate: i32,
    pub sample_rate: i32,
    pub bits_per_sample: i32,
    pub size: i64,
    pub duration: i32,
}

/// 是否无损容器。
pub fn is_lossless(format: &str) -> bool {
    let f = format.trim().trim_start_matches('.').to_lowercase();
    LOSSLESS_FORMATS.contains(&f.as_str())
}

/// 质量分：越大越好。分数只用于**同组内比较**，绝对值没有语义。
pub fn quality_score(q: &QualityInput) -> i64 {
    let mut score: i64 = if is_lossless(&q.format) {
        // 无损地板 400k：稳赢 320k 的有损
        400_000
    } else {
        (q.bitrate.max(0) as i64) * 1000
    };
    score += (q.sample_rate.max(0) as i64) / 100;
    score += (q.bits_per_sample.max(0) as i64) * 1_000;
    // 每秒字节数：同码率下更长的曲子不该赢，所以按秒均摊并封顶。
    if q.duration > 0 && q.size > 0 {
        let bps = q.size / q.duration.max(1) as i64;
        score += (bps / 100).min(5_000);
    }
    score
}

/// 按质量从好到差给出下标顺序；同分按路径字典序（稳定、可复现）。
pub fn rank_by_quality(items: &[QualityInput]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..items.len()).collect();
    idx.sort_by(|a, b| {
        let sa = quality_score(&items[*a]);
        let sb = quality_score(&items[*b]);
        sb.cmp(&sa).then_with(|| items[*a].path.cmp(&items[*b].path))
    });
    idx
}

/// 同组内挑「留哪一条」：返回下标；空输入返回 `None`。
pub fn pick_best(items: &[QualityInput]) -> Option<usize> {
    rank_by_quality(items).into_iter().next()
}

/// 按去重键分组（key 排序，组内保持输入顺序）。
pub fn group_by_key(entries: &[(String, String)]) -> BTreeMap<String, Vec<usize>> {
    let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, (_, key)) in entries.iter().enumerate() {
        if key.is_empty() {
            continue;
        }
        out.entry(key.clone()).or_default().push(i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_ignores_case_space_and_punctuation() {
        let a = dedupe_key("G.E.M.", "光年之外", 235);
        let b = dedupe_key(" gem ", "光年之外 ", 236);
        assert_eq!(a, b);
        assert_eq!(dedupe_key("A-Lin", "给我一个理由忘记", 200), dedupe_key("A Lin", "给我一个理由忘记", 201));
    }

    #[test]
    fn key_separates_different_songs_and_versions() {
        assert_ne!(dedupe_key("周杰伦", "晴天", 269), dedupe_key("周杰伦", "晴天", 300));
        assert_ne!(dedupe_key("周杰伦", "晴天", 269), dedupe_key("周杰伦", "七里香", 269));
        assert_ne!(dedupe_key("周杰伦", "晴天", 269), dedupe_key("费玉清", "晴天", 269));
        // 未知时长单独一档，不会跟任何真实时长混
        assert_eq!(duration_bucket(0), -1);
        assert_eq!(duration_bucket(4), 0);
        assert_eq!(duration_bucket(5), 1);
    }

    fn q(format: &str, bitrate: i32, sr: i32, bits: i32, path: &str) -> QualityInput {
        QualityInput {
            path: path.to_string(),
            format: format.to_string(),
            bitrate,
            sample_rate: sr,
            bits_per_sample: bits,
            size: 10_000_000,
            duration: 240,
        }
    }

    #[test]
    fn lossless_beats_high_bitrate_lossy() {
        let items = vec![
            q("mp3", 320, 44100, 0, "b.mp3"),
            q("flac", 900, 96000, 24, "a.flac"),
            q("mp3", 128, 44100, 0, "c.mp3"),
        ];
        assert_eq!(rank_by_quality(&items), vec![1, 0, 2]);
        assert_eq!(pick_best(&items), Some(1));
    }

    #[test]
    fn higher_depth_and_rate_win_inside_same_format() {
        let items = vec![
            q("flac", 800, 44100, 16, "16.flac"),
            q("flac", 1500, 96000, 24, "24.flac"),
            q("flac", 1500, 48000, 24, "48.flac"),
        ];
        assert_eq!(rank_by_quality(&items), vec![1, 2, 0]);
    }

    #[test]
    fn ranking_is_deterministic_for_ties() {
        let items = vec![
            q("mp3", 320, 44100, 0, "z.mp3"),
            q("mp3", 320, 44100, 0, "a.mp3"),
        ];
        assert_eq!(rank_by_quality(&items), vec![1, 0]);
        assert_eq!(rank_by_quality(&items), vec![1, 0]);
    }

    #[test]
    fn grouping_skips_empty_keys() {
        let entries = vec![
            ("t1".to_string(), dedupe_key("a", "b", 100)),
            ("t2".to_string(), dedupe_key("A", "b", 101)),
            ("t3".to_string(), String::new()),
        ];
        let groups = group_by_key(&entries);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups.values().next().unwrap(), &vec![0, 1]);
    }

    #[test]
    fn is_lossless_normalizes_format_spelling() {
        assert!(is_lossless(".FLAC"));
        assert!(is_lossless("ape"));
        assert!(!is_lossless("mp3"));
        assert!(!is_lossless(""));
    }
}
