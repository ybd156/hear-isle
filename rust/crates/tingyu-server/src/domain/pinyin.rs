//! 拼音首字母匹配（`zjl` → 周杰伦）。
//!
//! 只做**首字母**：`zjl` / `zj` / `ljj`。全拼（`zhoujielun`）需要一份
//! 拼音词典（`pinyin` crate 约 400KB 表 + 多音字策略），不在本单范围。
//!
//! 表是 GB2312 全部汉字（**6763 字**，一级 3755 + 二级 3008）→ 首字母，
//! 每行「汉字 + 首字母」，编译期 `include_str!` 进二进制（约 40KB，无运行时依赖）。
//! 生成方式见任务报告里的 `gen_pinyin2.py`：用 `pypinyin`（`Style.FIRST_LETTER`，
//! 多音字取默认读音）遍历 GB2312 码位一次性导出，之后这份 txt 就是唯一真源，
//! 构建与运行都不需要 Python。
//!
//! GB2312 之外的生僻字（`喆` 这类）不在表内，走「非汉字原样保留首字符」分支 ——
//! 它们本来也没法按首字母猜，用全名搜索即可。
//!
//! 匹配规则：只对**全小写 ASCII 字母且长度 ≥ 2** 的 `q` 生效，避免
//! 把 `q=jay` 这类英文关键词拖进首字母通道（英文曲名仍走原来的
//! 包含匹配，行为逐字不变）。

use std::collections::HashMap;
use std::sync::OnceLock;

use tingyu_core::Track;

/// `include_str!` 的表：每行「汉字 + 首字母」，共 6763 行。
const TABLE: &str = include_str!("pinyin_initials.txt");

fn table() -> &'static HashMap<char, char> {
    static MAP: OnceLock<HashMap<char, char>> = OnceLock::new();
    MAP.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|line| {
                let mut it = line.chars();
                let c = it.next()?;
                let l = it.next()?;
                Some((c, l))
            })
            .collect()
    })
}

/// 单个字符的首字母：汉字查表，其余**原样保留首字符**（统一小写）。
pub fn first_letter(c: char) -> char {
    if let Some(l) = table().get(&c) {
        return *l;
    }
    // 非汉字（英文/数字/日文假名…）：保留首字符本身，只统一大小写。
    c.to_lowercase().next().unwrap_or(c)
}

/// 字符串 → 首字母串。
///
/// - 汉字节（表里有的字）：每个字贡献一个字母 —— `"周杰伦"` → `"zjl"`；
/// - 非汉字按「词」处理：每个词只取首字符 —— `"Jay Chou"` → `"jc"`，
///   `"The Beatles"` → `"tb"`；空白与标点既分词也不进结果。
///
/// 这样英文名不会把整串字母塞进索引（否则 `q=jay` 会在首字母空间里
/// 命中 `"jaychou"`，把「英文完全交给原字符串匹配」的既有行为改掉）。
pub fn initials_of(s: &str) -> String {
    let mut out = String::with_capacity(s.chars().count());
    let mut in_word = false;
    for c in s.chars() {
        // 空白 / 标点：既跳过又切断英文词
        if c.is_whitespace() || !c.is_alphanumeric() {
            in_word = false;
            continue;
        }
        if table().contains_key(&c) {
            // 汉字节：一字一字母（相邻汉字之间不需要分词）
            out.push(first_letter(c));
            in_word = false;
        } else if !in_word {
            // 非汉字词的首字符（英文/数字/表外生僻字），统一小写
            out.push(first_letter(c));
            in_word = true;
        }
        // 词内后续字符：跳过
    }
    out
}

/// `q` 是否像首字母串：非空、全是小写 ASCII 字母、长度 ≥ 2。
pub fn looks_like_initials(q: &str) -> bool {
    let mut n = 0usize;
    for c in q.chars() {
        if !c.is_ascii_lowercase() {
            return false;
        }
        n += 1;
    }
    n >= 2
}

/// 一条曲目的三个首字母串（标题 / 艺术家 / 专辑）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackInitials {
    pub title: String,
    pub artist: String,
    pub album: String,
}

impl TrackInitials {
    pub fn of(t: &Track) -> Self {
        Self {
            title: initials_of(&t.title),
            artist: initials_of(&t.artist),
            album: initials_of(&t.album),
        }
    }

    /// 首字母命中：三个字段任一 `starts_with` 就算强命中；
    /// 否则退回 `contains`（`q=jl` 能搜到 `zjl`）。
    /// 返回 `Some(true)` 表示强命中（前缀）、`Some(false)` 表示弱命中（包含）、
    /// `None` 表示不命中 —— 调用方据此决定排序分。
    pub fn hit(&self, needle: &str) -> Option<bool> {
        for f in [&self.title, &self.artist, &self.album] {
            if f.starts_with(needle) {
                return Some(true);
            }
        }
        for f in [&self.title, &self.artist, &self.album] {
            if f.contains(needle) {
                return Some(false);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, album: &str) -> Track {
        Track {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            ..Default::default()
        }
    }

    /// 3755 字表装好没有 + 首字母生成对不对。
    #[test]
    fn initials_of_chinese_names_are_pinyin_initials() {
        assert_eq!(table().len(), 6763, "GB2312 汉字应为 6763 字（一级+二级）");
        assert_eq!(initials_of("周杰伦"), "zjl");
        assert_eq!(initials_of("张杰"), "zj");
        assert_eq!(initials_of("林俊杰"), "ljj");
        // 表里几个容易错位的字
        assert_eq!(initials_of("陈奕迅"), "cyx");
        assert_eq!(initials_of("邓丽君"), "dlj");
        assert_eq!(initials_of("北国之春"), "bgzc");
    }

    /// 大小写与空格：`ZJL` / `周 杰 伦` 都归一到同一串。
    #[test]
    fn initials_are_case_and_space_insensitive() {
        assert_eq!(initials_of("周 杰 伦"), "zjl");
        let t = track("周杰伦", "Jay Chou", "范特西");
        let i = TrackInitials::of(&t);
        assert_eq!(i.title, "zjl");
        assert_eq!(i.artist, "jc");
        assert_eq!(i.hit("zjl"), Some(true), "标题前缀命中");
        assert_eq!(i.hit("zj"), Some(true));
        assert_eq!(i.hit("jl"), Some(false), "只包含、不前缀 → 弱命中");
        assert_eq!(i.hit("xyz"), None);
        // `q` 判定：单个字母不算首字母查询（避免 `q=j` 全库命中）
        assert!(!looks_like_initials("j"));
        assert!(looks_like_initials("zj"));
        assert!(!looks_like_initials("ZJ"));
        assert!(!looks_like_initials("周"));
    }

    /// 英文曲名不误伤：英文只按原字符串匹配，不进首字母通道。
    #[test]
    fn english_titles_keep_original_matching() {
        let t = track("Jay", "Jay Chou", "Magic");
        let i = TrackInitials::of(&t);
        // `jay` 在首字母空间里是 `j` / `jc` / `m`，不会被 `jay` 命中
        assert_eq!(i.hit("jay"), None);
        // 但英文原字符串包含匹配照旧（由 library::match_track 负责）
        assert!(crate::domain::library::match_track(&t, "jay"));
        assert!(!crate::domain::library::match_track(
            &track("周杰伦", "周杰伦", "范特西"),
            "jay"
        ));
    }
}
