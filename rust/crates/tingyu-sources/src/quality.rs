//! 质量计划、达成度与降级链。
//!
//! 对应 Python 版 `_QUALITY_RANK` / `_NETEASE_BR` / `_LOSSLESS_EXT` /
//! `_quality_plan` / `_quality_from_bitrate` / `_achieved_quality` / `_apply_quality`。
//!
//! 语义要点：
//! - 用户请求的 `quality` 先归一成 [`Quality`]；`auto`/空/`default`/`best` 视为
//!   [`Quality::Auto`]，计划目标是先要 320k。
//! - 达成度（[`achieved_quality`]）看**实际返回的直链**：无损扩展名 → lossless，
//!   否则按码率分档，再退到「体积 ÷ 时长」推算，最后按扩展名猜。
//! - 降级（[`Item::quality_degraded`]）只在用户明确点名质量时才有意义：
//!   `auto` 永不标记降级。

use serde::{Deserialize, Serialize};

use crate::{Item, SourceError};

/// 用户请求 / 实际达成的质量档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// 交给源站决定（默认）。
    #[default]
    Auto,
    Lossless,
    /// 320k 有损。
    #[serde(rename = "320k")]
    K320,
    /// 128k 有损。
    #[serde(rename = "128k")]
    K128,
}

impl Quality {
    pub fn as_str(&self) -> &'static str {
        match self {
            Quality::Auto => "auto",
            Quality::Lossless => "lossless",
            Quality::K320 => "320k",
            Quality::K128 => "128k",
        }
    }

    /// 档位排序，`Auto` 不参与比较（返回 -1）。
    pub fn rank(&self) -> i32 {
        match self {
            Quality::Auto => -1,
            Quality::K128 => 0,
            Quality::K320 => 1,
            Quality::Lossless => 2,
        }
    }

    /// 归一化用户输入。`None` 表示不认识的取值（调用方转 400）。
    pub fn parse(raw: &str) -> Option<Quality> {
        let key: String = raw
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| !matches!(c, ' ' | '_' | '-' | '.'))
            .collect();
        match key.as_str() {
            "" | "auto" | "default" | "best" => Some(Quality::Auto),
            "lossless" | "flac" | "sq" | "hires" | "hr" | "hi" => Some(Quality::Lossless),
            "320k" | "320" | "high" | "hq" | "exhigh" | "higher" => Some(Quality::K320),
            "128k" | "128" | "standard" | "std" | "low" => Some(Quality::K128),
            _ => None,
        }
    }

    /// 网易云 `br` 参数（`_NETEASE_BR`）。
    pub fn netease_br(&self) -> u32 {
        match self {
            Quality::Lossless => 999_000,
            Quality::K320 => 320_000,
            Quality::K128 => 128_000,
            Quality::Auto => 320_000,
        }
    }

    pub fn is_lossless(&self) -> bool {
        matches!(self, Quality::Lossless)
    }
}

/// 无损容器扩展名（小写，不含点）。
pub const LOSSLESS_EXT: &[&str] = &["flac", "wav", "ape", "alac", "aiff", "dsf", "dff"];

/// 常见有损容器扩展名。
pub const LOSSY_EXT: &[&str] = &["mp3", "m4a", "aac", "ogg", "opus", "wma"];

fn norm_ext(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// 质量计划：`(用户请求档, 依次尝试的目标档)`。
///
/// 与 Python `_quality_plan` 逐字对齐：
/// - `""` / `auto` / `default` / `best` → `("auto", ["320k"])`
/// - `lossless` / `flac` / `sq` / `hires` / `hr` → `("lossless", [lossless, 320k, 128k])`
/// - `320k` / `320` / `high` / `hq` / `exhigh` → `("320k", [320k, 128k])`
/// - `128k` / `128` / `standard` / `std` / `low` → `("128k", [128k])`
/// - 其它 → `ApiError(400, "invalid quality: ...")`
pub fn quality_plan(raw: &str) -> Result<(Quality, Vec<Quality>), SourceError> {
    let requested = Quality::parse(raw).ok_or_else(|| {
        SourceError::api(400, format!("invalid quality: {}", raw.trim()))
    })?;
    let targets = match requested {
        Quality::Auto => vec![Quality::K320],
        Quality::Lossless => vec![Quality::Lossless, Quality::K320, Quality::K128],
        Quality::K320 => vec![Quality::K320, Quality::K128],
        Quality::K128 => vec![Quality::K128],
    };
    Ok((requested, targets))
}

/// 按码率（kbps）判档（Python `_quality_from_bitrate`：>=900 无损，>=256 320k，否则 128k）。
pub fn quality_from_kbps(kbps: f64) -> Quality {
    if kbps >= 900.0 {
        Quality::Lossless
    } else if kbps >= 256.0 {
        Quality::K320
    } else {
        Quality::K128
    }
}

/// 按码率（bps）判档。
pub fn quality_from_bitrate(bps: u32) -> Quality {
    if bps == 0 {
        return Quality::K128;
    }
    quality_from_kbps(bps as f64 / 1000.0)
}

/// 实际达成度：扩展名 → 码率 → 体积/时长 → 扩展名兜底。
pub fn achieved_quality(ext: &str, bitrate_bps: u32, size: Option<u64>, duration_s: Option<u32>) -> Quality {
    let e = norm_ext(ext);
    if LOSSLESS_EXT.contains(&e.as_str()) {
        return Quality::Lossless;
    }
    if bitrate_bps > 0 {
        return quality_from_bitrate(bitrate_bps);
    }
    if let (Some(size), Some(dur)) = (size, duration_s) {
        if size > 0 && dur > 0 {
            let kbps = (size as f64 * 8.0) / (dur as f64) / 1000.0;
            if kbps > 0.0 {
                return quality_from_kbps(kbps);
            }
        }
    }
    if LOSSY_EXT.contains(&e.as_str()) {
        // 有损容器且完全没有码率信息：按主流 320k 假定。
        Quality::K320
    } else {
        Quality::K128
    }
}

/// 从一首歌推达成度。
pub fn song_achieved_quality(song: &crate::Song) -> Quality {
    achieved_quality(&song.ext, song.bitrate, song.size, song.duration_s)
}

/// 把质量信息写进对外条目（Python `_apply_quality`）。
///
/// `quality` 是**实际拿到**的档位；`qualityDegraded` 只在用户点名档位
/// 且实际档位更低时为 `true`；`auto` 永远是 `false`。
pub fn apply_quality(item: &mut Item, requested: Quality, achieved: Quality) {
    item.quality = Some(achieved.as_str().to_string());
    item.quality_degraded = Some(match requested {
        Quality::Auto => false,
        _ => achieved.rank() < requested.rank(),
    });
}

/// 便捷：给条目按歌推达成度并写入。
pub fn apply_song_quality(item: &mut Item, song: &crate::Song, requested: Quality) {
    let achieved = song_achieved_quality(song);
    apply_quality(item, requested, achieved);
}

/// 目标档位是否「够用」：实际达成 >= 目标。
pub fn meets_target(achieved: Quality, target: Quality) -> bool {
    if target == Quality::Auto {
        return true;
    }
    achieved.rank() >= target.rank()
}

/// 在降级链里挑第一个满足 `achieved` 的目标；都不满足时返回最后一个
/// （最宽松的那个），用于「降级也要给个结果」。
pub fn first_acceptable(targets: &[Quality], achieved: Quality) -> Option<Quality> {
    targets
        .iter()
        .copied()
        .find(|t| meets_target(achieved, *t))
        .or_else(|| targets.last().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Song;

    #[test]
    fn parse_accepts_all_python_spellings() {
        for raw in ["", "auto", "DEFAULT", "best", " auto "] {
            assert_eq!(Quality::parse(raw), Some(Quality::Auto), "{raw}");
        }
        for raw in ["lossless", "FLAC", "sq", "hires", "hr"] {
            assert_eq!(Quality::parse(raw), Some(Quality::Lossless), "{raw}");
        }
        for raw in ["320k", "320", "high", "hq", "exhigh", "320K"] {
            assert_eq!(Quality::parse(raw), Some(Quality::K320), "{raw}");
        }
        for raw in ["128k", "128", "standard", "std", "low"] {
            assert_eq!(Quality::parse(raw), Some(Quality::K128), "{raw}");
        }
        assert_eq!(Quality::parse("320 k"), Some(Quality::K320));
        assert_eq!(Quality::parse("flac-24bit"), None);
        assert_eq!(Quality::parse("garbage"), None);
    }

    #[test]
    fn plan_matches_python_table() {
        let (req, targets) = quality_plan("").unwrap();
        assert_eq!(req, Quality::Auto);
        assert_eq!(targets, vec![Quality::K320]);

        let (req, targets) = quality_plan("lossless").unwrap();
        assert_eq!(req, Quality::Lossless);
        assert_eq!(targets, vec![Quality::Lossless, Quality::K320, Quality::K128]);

        let (req, targets) = quality_plan("320k").unwrap();
        assert_eq!(req, Quality::K320);
        assert_eq!(targets, vec![Quality::K320, Quality::K128]);

        let (req, targets) = quality_plan("128").unwrap();
        assert_eq!(req, Quality::K128);
        assert_eq!(targets, vec![Quality::K128]);

        let err = quality_plan("weird").unwrap_err();
        assert_eq!(err.status(), 400);
        assert!(err.to_string().contains("invalid quality: weird"));
    }

    #[test]
    fn bitrate_thresholds() {
        assert_eq!(quality_from_kbps(0.0), Quality::K128);
        assert_eq!(quality_from_kbps(127.0), Quality::K128);
        assert_eq!(quality_from_kbps(255.0), Quality::K128);
        assert_eq!(quality_from_kbps(256.0), Quality::K320);
        assert_eq!(quality_from_kbps(320.0), Quality::K320);
        assert_eq!(quality_from_kbps(899.0), Quality::K320);
        assert_eq!(quality_from_kbps(900.0), Quality::Lossless);
        assert_eq!(quality_from_bitrate(320_000), Quality::K320);
        assert_eq!(quality_from_bitrate(999_000), Quality::Lossless);
        assert_eq!(quality_from_bitrate(0), Quality::K128);
    }

    #[test]
    fn achieved_prefers_lossless_ext() {
        // 无损扩展名优先于码率
        assert_eq!(achieved_quality(".flac", 320_000, None, None), Quality::Lossless);
        assert_eq!(achieved_quality("FLAC", 0, None, None), Quality::Lossless);
        assert_eq!(achieved_quality("ape", 0, None, None), Quality::Lossless);
    }

    #[test]
    fn achieved_uses_bitrate_then_size() {
        assert_eq!(achieved_quality("mp3", 320_000, None, None), Quality::K320);
        assert_eq!(achieved_quality("mp3", 128_000, None, None), Quality::K128);
        // 无码率：10MB / 269s ≈ 298kbps → 320k
        assert_eq!(
            achieved_quality("mp3", 0, Some(10 * 1024 * 1024), Some(269)),
            Quality::K320
        );
        // 4MB / 269s ≈ 119kbps → 128k
        assert_eq!(
            achieved_quality("mp3", 0, Some(4 * 1024 * 1024), Some(269)),
            Quality::K128
        );
        // 完全没有信息：有损容器猜 320k
        assert_eq!(achieved_quality("mp3", 0, None, None), Quality::K320);
        assert_eq!(achieved_quality("", 0, None, None), Quality::K128);
    }

    #[test]
    fn apply_quality_marks_degraded_only_when_named() {
        let mut item = Item::default();
        apply_quality(&mut item, Quality::Auto, Quality::K128);
        assert_eq!(item.quality.as_deref(), Some("128k"));
        assert_eq!(item.quality_degraded, Some(false), "auto 永不降级");

        let mut item = Item::default();
        apply_quality(&mut item, Quality::Lossless, Quality::K320);
        assert_eq!(item.quality.as_deref(), Some("320k"));
        assert_eq!(item.quality_degraded, Some(true));

        let mut item = Item::default();
        apply_quality(&mut item, Quality::K320, Quality::Lossless);
        assert_eq!(item.quality_degraded, Some(false), "超出预期不算降级");
    }

    #[test]
    fn apply_song_quality_reads_song_fields() {
        let song = Song {
            ext: "flac".into(),
            bitrate: 0,
            size: None,
            duration_s: Some(200),
            ..Default::default()
        };
        let mut item = Item::default();
        apply_song_quality(&mut item, &song, Quality::Lossless);
        assert_eq!(item.quality.as_deref(), Some("lossless"));
        assert_eq!(item.quality_degraded, Some(false));
    }

    #[test]
    fn netease_br_table() {
        assert_eq!(Quality::Lossless.netease_br(), 999_000);
        assert_eq!(Quality::K320.netease_br(), 320_000);
        assert_eq!(Quality::K128.netease_br(), 128_000);
        assert_eq!(Quality::Auto.netease_br(), 320_000);
    }

    #[test]
    fn rank_and_first_acceptable() {
        assert!(Quality::Lossless.rank() > Quality::K320.rank());
        assert!(Quality::K320.rank() > Quality::K128.rank());
        assert_eq!(Quality::Auto.rank(), -1);

        let chain = vec![Quality::Lossless, Quality::K320, Quality::K128];
        assert_eq!(first_acceptable(&chain, Quality::Lossless), Some(Quality::Lossless));
        assert_eq!(first_acceptable(&chain, Quality::K320), Some(Quality::K320));
        // 实际只有 128k：降级链里没有能满足的，退回最宽松目标
        assert_eq!(first_acceptable(&chain, Quality::K128), Some(Quality::K128));
        assert!(meets_target(Quality::K320, Quality::Auto));
        assert!(!meets_target(Quality::K128, Quality::K320));
    }
}
