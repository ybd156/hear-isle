//! 文件名规则（对应 Go 的 filename_rule.go + `scan.go` 里的 `fillFromFilename`）。
//!
//! 两条历史坑都写在这里，因为它们是同一个 bug 的两半：
//! 1. `02 - 起风了.flac` 会被当成 `artist=02` —— 所以一律先剥序号前缀；
//! 2. `2024 跨年.flac` 不能被剥成 `跨年.flac` —— 所以只在数字后确实跟了
//!    分隔符时才剥，且最多认 3 位数字。
//!
//! core/meta.rs 的 `fill_from_filename` 直接复用这里的 `split_file_name`，
//! 不要另写一份。

/// 设置里的文件名规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilenameRule {
    /// 只在「A - B」里的 A 像艺术家时才拆。
    Auto,
    /// 无条件按「A - B」拆。
    Split,
    /// 整段当标题，不拆。
    Title,
}

impl FilenameRule {
    pub fn as_str(self) -> &'static str {
        match self {
            FilenameRule::Auto => "auto",
            FilenameRule::Split => "split",
            FilenameRule::Title => "title",
        }
    }
}

/// 解析设置值；无法识别时退回 `Auto`（与 Go 的 `default:` 分支一致）。
pub fn parse_rule(rule: &str) -> FilenameRule {
    match rule.trim().to_lowercase().as_str() {
        "title" => FilenameRule::Title,
        "split" => FilenameRule::Split,
        _ => FilenameRule::Auto,
    }
}

pub fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn trim_left_seps(s: &str) -> &str {
    s.trim_start_matches([' ', '.', '-', '_'])
}

/// 去掉 `01 - ` / `01.` / `01_` / `[02] ` / `(3) ` 这类序号前缀。
pub fn strip_track_prefix(base: &str) -> String {
    let s = base.trim();
    if s.is_empty() {
        return String::new();
    }
    let first = s.as_bytes()[0];
    if first == b'[' || first == b'(' {
        let closer = if first == b'(' { b')' } else { b']' };
        if let Some(i) = s.as_bytes().iter().position(|b| *b == closer) {
            // i>1：至少一位数字；i<=4：最多三位数字
            if i > 1 && i <= 4 && all_digits(&s[1..i]) {
                let rest = trim_left_seps(&s[i + 1..]);
                if !rest.is_empty() {
                    return rest.trim().to_string();
                }
            }
        }
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && i < 3 && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < s.len() {
        let rest = &s[i..];
        let trimmed = trim_left_seps(rest);
        if trimmed.len() != rest.len() && !trimmed.is_empty() {
            return trimmed.trim().to_string();
        }
    }
    s.to_string()
}

/// 「A - B」里的 A 能否当作艺术家：纯数字、空、过长、或只是序号样式都不算。
pub fn looks_like_artist(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 40 || all_digits(s) {
        return false;
    }
    let lower = s.to_lowercase();
    for bad in ["track", "unknown", "未知", "va ", "various"] {
        if lower == bad || lower.starts_with(bad) {
            return false;
        }
    }
    true
}

/// 拆分结果：`artist` 为空表示没有可信的艺术家。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileNameSplit {
    pub artist: Option<String>,
    pub title: String,
}

/// 按规则把「去掉扩展名的文件名」拆成 (artist, title)。
///
/// 调用方负责后续兜底（`未知歌曲` / `未知艺术家`）。
pub fn split_file_name(base: &str, rule: &str) -> FileNameSplit {
    let stem = strip_track_prefix(base);
    let stem_trimmed = stem.trim();
    match parse_rule(rule) {
        FilenameRule::Title => FileNameSplit {
            artist: None,
            title: stem_trimmed.to_string(),
        },
        FilenameRule::Split => match split_dash(stem_trimmed) {
            Some((left, right)) => FileNameSplit {
                artist: Some(left.to_string()),
                title: right.to_string(),
            },
            None => FileNameSplit {
                artist: None,
                title: stem_trimmed.to_string(),
            },
        },
        FilenameRule::Auto => match split_dash(stem_trimmed) {
            Some((left, right)) if looks_like_artist(left) => FileNameSplit {
                artist: Some(left.to_string()),
                title: right.to_string(),
            },
            _ => FileNameSplit {
                artist: None,
                title: stem_trimmed.to_string(),
            },
        },
    }
}

/// 找第一个 `" - "`，要求左侧非空、右侧非空（对应 `i > 0 && i+3 < len`）。
fn split_dash(s: &str) -> Option<(&str, &str)> {
    let i = s.find(" - ")?;
    if i == 0 || i + 3 >= s.len() {
        return None;
    }
    Some((s[..i].trim(), s[i + 3..].trim()))
}

/// 目录名能否当作专辑名。下载目录/曲库根这类「容器目录」不是专辑名，
/// 否则一整批歌的专辑都会叫「在线」。
pub fn album_from_dir_name(name: &str) -> String {
    let n = name.trim();
    match n.to_lowercase().as_str() {
        "" | "." | "/" | "\\" | "在线" | "下载" | "download" | "downloads" | "music" | "songs"
        | "单曲" | "未分类" | "other" | "其他" | "未知" | "unknown" => String::new(),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_track_prefix_variants() {
        assert_eq!(strip_track_prefix("01 - 起风了"), "起风了");
        assert_eq!(strip_track_prefix("01.起风了"), "起风了");
        assert_eq!(strip_track_prefix("01_起风了"), "起风了");
        assert_eq!(strip_track_prefix("[02] 起风了"), "起风了");
        assert_eq!(strip_track_prefix("(3) 起风了"), "起风了");
        assert_eq!(strip_track_prefix("  07 - 晴天  "), "晴天");
        assert_eq!(strip_track_prefix("1 - A - B"), "A - B");
    }

    #[test]
    fn keeps_non_prefix_numbers() {
        // 4 位数字不是序号
        assert_eq!(strip_track_prefix("2024 跨年"), "2024 跨年");
        // 数字后没有分隔符
        assert_eq!(strip_track_prefix("7days"), "7days");
        // 纯数字文件名原样保留（后续会判成弱艺术家，不拆）
        assert_eq!(strip_track_prefix("123"), "123");
        // 括号里不是数字
        assert_eq!(strip_track_prefix("[live] x"), "[live] x");
        // 括号里超过 3 位
        assert_eq!(strip_track_prefix("[1234] x"), "[1234] x");
        assert_eq!(strip_track_prefix(""), "");
    }

    #[test]
    fn artist_plausibility() {
        assert!(looks_like_artist("周杰伦"));
        assert!(looks_like_artist("Jay Chou"));
        assert!(!looks_like_artist("02"));
        assert!(!looks_like_artist(""));
        assert!(!looks_like_artist("   "));
        assert!(!looks_like_artist("Track 01"));
        assert!(!looks_like_artist("unknown artist"));
        assert!(!looks_like_artist("未知艺术家"));
        assert!(!looks_like_artist("VA 群星"));
        assert!(!looks_like_artist("Various Artists"));
        let long = "艺".repeat(41);
        assert!(!looks_like_artist(&long));
        assert!(looks_like_artist(&"艺".repeat(40)));
    }

    #[test]
    fn rule_parsing() {
        assert_eq!(parse_rule("title"), FilenameRule::Title);
        assert_eq!(parse_rule(" SPLIT "), FilenameRule::Split);
        assert_eq!(parse_rule("auto"), FilenameRule::Auto);
        assert_eq!(parse_rule(""), FilenameRule::Auto);
        assert_eq!(parse_rule("whatever"), FilenameRule::Auto);
        assert_eq!(FilenameRule::Title.as_str(), "title");
    }

    #[test]
    fn auto_splits_artist_like_prefix() {
        let s = split_file_name("01 - 周杰伦 - 稻香", "auto");
        assert_eq!(s.artist.as_deref(), Some("周杰伦"));
        assert_eq!(s.title, "稻香");
    }

    #[test]
    fn auto_keeps_numeric_prefix_as_title() {
        let s = split_file_name("02 - 起风了", "auto");
        assert_eq!(s.artist, None);
        assert_eq!(s.title, "起风了");
    }

    #[test]
    fn split_rule_is_unconditional() {
        // split 规则不看左侧像不像艺术家：只要「 - 」两侧都非空就拆
        let s = split_file_name("Track 01 - 起风了", "split");
        assert_eq!(s.artist.as_deref(), Some("Track 01"));
        assert_eq!(s.title, "起风了");
        // 同一文件名在 auto 下因为「Track 01」不像艺术家而整体当标题
        let a = split_file_name("Track 01 - 起风了", "auto");
        assert_eq!(a.artist, None);
        assert_eq!(a.title, "Track 01 - 起风了");
        // 纯数字序号前缀先被剥掉（Go 同样先 stripTrackPrefix），不会被当成艺术家
        let n = split_file_name("02 - 起风了", "split");
        assert_eq!(n.artist, None);
        assert_eq!(n.title, "起风了");
    }

    #[test]
    fn title_rule_keeps_everything() {
        let s = split_file_name("周杰伦 - 稻香", "title");
        assert_eq!(s.artist, None);
        assert_eq!(s.title, "周杰伦 - 稻香");
    }

    #[test]
    fn no_dash_falls_back_to_title() {
        let s = split_file_name("晴天", "auto");
        assert_eq!(s.artist, None);
        assert_eq!(s.title, "晴天");
        // 分隔符在末尾 / 开头都不算
        assert_eq!(split_file_name("A - ", "split").artist, None);
        assert_eq!(split_file_name(" - B", "split").artist, None);
    }

    #[test]
    fn album_container_dirs_are_ignored() {
        assert_eq!(album_from_dir_name("在线"), "");
        assert_eq!(album_from_dir_name("Downloads"), "");
        assert_eq!(album_from_dir_name("music"), "");
        assert_eq!(album_from_dir_name("."), "");
        assert_eq!(album_from_dir_name("范特西"), "范特西");
        assert_eq!(album_from_dir_name(" 叶惠美 "), "叶惠美");
    }
}
