//! 播放 / 下载的格式策略与转码并发上限。
//!
//! 原则没变：
//! - **下载永远给源文件原样**（用户在客户端里要的是最大信息量，转码是有损加工）；
//! - **播放只在浏览器解不了这个容器时才转码**，能直放的一律原样流式发送。
//!
//! 与旧版的差异：白名单从 `map[string]bool` 换成 `&[&str]` 常量表 + 二分友好的
//! 小数组线性查找（十几个元素，哈希反而慢）；「判断依据」的顺序写成了显式规则
//! 而不是散在 `if ext == ""` 里。

use std::path::Path;

/// 浏览器 `<audio>` 能直接解码的容器（带点，小写）。
pub const WEB_PLAYABLE_EXTS: &[&str] = &[
    ".mp3", ".m4a", ".mp4", ".aac", ".flac", ".wav", ".ogg", ".oga", ".opus", ".weba", ".webm",
    ".m4b",
];

/// 播放转码目标容器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeFormat {
    Mp3,
    Aac,
}

impl TranscodeFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            TranscodeFormat::Mp3 => "mp3",
            TranscodeFormat::Aac => "aac",
        }
    }
}

/// 转码并发上限的缺省值。
pub const DEFAULT_TRANSCODE_MAX: usize = 3;
/// 环境变量名（沿用旧名，运维脚本不用改）。
pub const TRANSCODE_MAX_ENV: &str = "SY_TRANSCODE_MAX";

/// 解析 `SY_TRANSCODE_MAX`：非法值（0/负数/非数字）一律回落缺省。
///
/// 这条必须守住：并发被解析成 0 会让**所有**转码请求排队到超时。
pub fn transcode_max(raw: Option<&str>) -> usize {
    let Some(raw) = raw else {
        return DEFAULT_TRANSCODE_MAX;
    };
    match raw.trim().parse::<i64>() {
        Ok(n) if n > 0 => n as usize,
        _ => DEFAULT_TRANSCODE_MAX,
    }
}

/// 从环境变量读并发上限（读不到就用缺省）。
pub fn transcode_max_from_env() -> usize {
    let raw = std::env::var(TRANSCODE_MAX_ENV).ok();
    transcode_max(raw.as_deref())
}

/// 取扩展名：优先真实文件名，其次 `format` 字段；都没有返回空串。
fn effective_ext(path: &str, format: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    if !ext.is_empty() {
        return format!(".{}", ext);
    }
    let f = format.trim().trim_start_matches('.').to_lowercase();
    if f.is_empty() {
        String::new()
    } else {
        format!(".{}", f)
    }
}

/// 这个文件能不能直接交给浏览器播放。
///
/// 两者都判断不出来时返回 `false`：宁可转码，也不要发一个浏览器静默失败的流。
pub fn web_playable(path: &str, format: &str) -> bool {
    let ext = effective_ext(path, format);
    if ext.is_empty() {
        return false;
    }
    WEB_PLAYABLE_EXTS.contains(&ext.as_str())
}

/// 播放需不需要转码。
pub fn needs_transcode(path: &str, format: &str) -> bool {
    !web_playable(path, format)
}

/// 播放转码目标格式：设置里是 `aac` 就用 aac，其它一律 mp3。
pub fn playback_transcode_format(setting: &str) -> TranscodeFormat {
    if setting.trim().eq_ignore_ascii_case("aac") {
        TranscodeFormat::Aac
    } else {
        TranscodeFormat::Mp3
    }
}

/// 下载策略：永远是源文件原样。
pub fn download_keeps_source() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_matches_browser_supported_containers() {
        assert!(web_playable("/m/a.mp3", ""));
        assert!(web_playable("/m/a.FLAC", ""));
        assert!(web_playable("/m/a.m4a", "mp3"));
        assert!(web_playable("", "opus"));
        assert!(web_playable("", ".WebM"));
    }

    #[test]
    fn unknown_or_missing_container_needs_transcode() {
        assert!(!web_playable("/m/a.ape", ""));
        assert!(!web_playable("/m/a.dsf", ""));
        assert!(!web_playable("/m/a.wma", ""));
        // 后缀和 format 都拿不到 → 按不可播处理
        assert!(!web_playable("", ""));
        assert!(needs_transcode("/m/a.ape", "ape"));
    }

    #[test]
    fn transcode_format_falls_back_to_mp3() {
        assert_eq!(playback_transcode_format("aac"), TranscodeFormat::Aac);
        assert_eq!(playback_transcode_format(" AAC "), TranscodeFormat::Aac);
        assert_eq!(playback_transcode_format("mp3"), TranscodeFormat::Mp3);
        assert_eq!(playback_transcode_format("flac"), TranscodeFormat::Mp3);
        assert_eq!(playback_transcode_format(""), TranscodeFormat::Mp3);
        assert_eq!(TranscodeFormat::Aac.as_str(), "aac");
    }

    #[test]
    fn transcode_max_rejects_invalid_values() {
        let cases = [
            (None, 3),
            (Some(""), 3),
            (Some("1"), 1),
            (Some("5"), 5),
            (Some(" 4 "), 4),
            (Some("0"), 3),
            (Some("-2"), 3),
            (Some("abc"), 3),
        ];
        for (raw, want) in cases {
            assert_eq!(transcode_max(raw), want, "input={raw:?}");
        }
    }

    #[test]
    fn download_never_transcodes() {
        assert!(download_keeps_source());
    }
}
