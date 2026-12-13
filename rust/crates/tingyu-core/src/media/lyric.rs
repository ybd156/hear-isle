//! LRC 解析、质量判定与时间轴重排。
//!
//! ## 解析必须能判质量
//!
//! 旧版解析器把「解析不出时间戳的行」直接丢掉，调用方拿到一个字符串，
//! 完全不知道这份词是 3 行残片还是 60 行整词——只能靠事后数时间戳猜。
//! [`ParsedLrc`] 直接给出 **parsed / skipped 两个计数**加跳过原因分类，
//! 上层（抓词打分、刮削结果、UI 提示）可以据此决定要不要换源。
//!
//! 约定：
//! - 空行、纯标签行（`[ti:…]`）不算 skipped：它们本来就不是歌词行；
//! - 一行里有多个时间戳（`[00:01][00:05]词`）算 parsed 多次；
//! - 有时间戳但没有文本、文本解析不出时间戳，都计入 skipped 并分类。

use std::collections::BTreeMap;

/// 一行歌词（已按时间排序）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LrcLine {
    /// 毫秒。
    pub at_ms: i64,
    pub text: String,
}

/// 跳过原因分类：让上层能区分「这份词只有一句副歌」和「这份词时间轴全烂了」。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SkipReasons {
    /// 有文本但没有时间戳。
    pub no_stamp: usize,
    /// 方括号里既不是时间戳也不是标签。
    pub bad_stamp: usize,
    /// 有时间戳但没文本。
    pub empty_text: usize,
}

/// 解析结果。
#[derive(Debug, Clone, Default)]
pub struct ParsedLrc {
    pub lines: Vec<LrcLine>,
    /// `[ti:…]` / `[ar:…]` 这类头部标签（键小写）。
    pub tags: BTreeMap<String, String>,
    /// 成功解析出的「时间戳 + 文本」对数。
    pub parsed: usize,
    /// 被跳过的行数（见 [`SkipReasons`]）。
    pub skipped: usize,
    pub reasons: SkipReasons,
}

impl ParsedLrc {
    /// 有没有可用的时间轴。
    pub fn has_timeline(&self) -> bool {
        !self.lines.is_empty()
    }

    /// 最后一句的时间（秒）。
    pub fn last_sec(&self) -> f64 {
        self.lines
            .last()
            .map(|l| l.at_ms as f64 / 1000.0)
            .unwrap_or(0.0)
    }

    /// 第一句的时间（秒）；没有时间轴时返回 `None`。
    pub fn start_sec(&self) -> Option<f64> {
        self.lines.first().map(|l| l.at_ms as f64 / 1000.0)
    }
}

/// 解析 `mm:ss` / `mm:ss.xx` / `mm:ss:xx` / `hh:mm:ss.xx`（不含方括号）。
///
/// 返回 `(秒, 小数位数)`；`prec` 用来原样保留精度。
fn stamp_seconds(inner: &str) -> Option<(f64, usize)> {
    let s = inner.trim();
    if s.is_empty() || !s.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    // 按 `:` 与 `.` 切段，同时记住每个分隔符是什么：
    // - 最后一段前的分隔符是 `.` → 最后一段是小数（`mm:ss.ff` / `hh:mm:ss.ff`）
    // - 全冒号且最后一段 ≤3 位 → 最后一段是小数（`mm:ss:ff`，老播放器写法）
    let bytes = s.as_bytes();
    let mut segs: Vec<&str> = Vec::new();
    let mut seps: Vec<u8> = Vec::new();
    let mut start = 0;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b':' || *b == b'.' {
            seps.push(*b);
            segs.push(&s[start..i]);
            start = i + 1;
        }
    }
    segs.push(&s[start..]);
    if segs
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|x| x.is_ascii_digit()))
    {
        return None;
    }
    let dot_last = seps.last() == Some(&b'.');
    // (时, 分, 秒, 小数段)
    let (h, m, sec, frac): (&str, &str, &str, Option<&str>) = match segs.len() {
        2 => ("0", segs[0], segs[1], None),
        3 if dot_last => ("0", segs[0], segs[1], Some(segs[2])),
        3 if segs[2].len() <= 3 => ("0", segs[0], segs[1], Some(segs[2])),
        4 if dot_last => (segs[0], segs[1], segs[2], Some(segs[3])),
        _ => return None,
    };
    let h = h.parse::<u64>().ok()?;
    let m = m.parse::<u64>().ok()?;
    let sec = sec.parse::<u64>().ok()?;
    let (prec, frac_val) = match frac {
        None => (0usize, 0.0),
        Some(d) => {
            if d.len() > 9 {
                return None;
            }
            (d.len(), d.parse::<f64>().ok()? / 10f64.powi(d.len() as i32))
        }
    };
    Some((h as f64 * 3600.0 + m as f64 * 60.0 + sec as f64 + frac_val, prec))
}

/// 解析整份 LRC。
pub fn parse_lrc(text: &str) -> ParsedLrc {
    let mut out = ParsedLrc::default();
    let mut pending: Vec<LrcLine> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut stamps: Vec<i64> = Vec::new();
        let mut rest = line;
        let mut saw_bad_bracket = false;

        // 行首连续的方括号组：可能是时间戳，也可能是标签
        loop {
            let trimmed = rest.trim_start();
            if !trimmed.starts_with('[') {
                rest = trimmed;
                break;
            }
            let Some(close) = trimmed.find(']') else {
                rest = trimmed;
                break;
            };
            let inner = &trimmed[1..close];
            let after = &trimmed[close + 1..];
            if let Some((sec, _)) = stamp_seconds(inner) {
                stamps.push((sec * 1000.0).round() as i64);
                rest = after;
                continue;
            }
            // 标签：`key:value`，key 是短字母串
            if let Some((k, v)) = inner.split_once(':') {
                let key_ok = !k.is_empty()
                    && k.len() <= 8
                    && k.bytes().all(|b| b.is_ascii_alphabetic());
                if key_ok {
                    out.tags
                        .entry(k.to_lowercase())
                        .or_insert_with(|| v.trim().to_string());
                    rest = after;
                    continue;
                }
            }
            saw_bad_bracket = true;
            rest = trimmed;
            break;
        }

        if saw_bad_bracket {
            out.skipped += 1;
            out.reasons.bad_stamp += 1;
            continue;
        }
        if stamps.is_empty() {
            // 有文本没时间戳：计入跳过（上层据此知道这份词不能跟唱）
            if !rest.trim().is_empty() {
                out.skipped += 1;
                out.reasons.no_stamp += 1;
            }
            continue;
        }
        let body = rest.trim();
        if body.is_empty() {
            out.skipped += stamps.len();
            out.reasons.empty_text += stamps.len();
            continue;
        }
        out.parsed += stamps.len();
        for at in stamps {
            pending.push(LrcLine {
                at_ms: at,
                text: body.to_string(),
            });
        }
    }

    pending.sort_by(|a, b| a.at_ms.cmp(&b.at_ms));
    out.lines = pending;
    out
}

/// 时间戳数量（多时间戳行按个数计）。
pub fn stamp_count(text: &str) -> usize {
    parse_lrc(text).parsed
}

/// 最后一句的时间（秒），没有时间轴返回 0。
pub fn last_stamp(text: &str) -> f64 {
    parse_lrc(text).last_sec()
}

/// 第一句的时间（秒）；没有时间轴返回 `None`。
pub fn start_sec(text: &str) -> Option<f64> {
    parse_lrc(text).start_sec()
}

/// 读头部标签（键大小写不敏感）。
pub fn lrc_tag(text: &str, tag: &str) -> String {
    parse_lrc(text)
        .tags
        .get(&tag.to_lowercase())
        .cloned()
        .unwrap_or_default()
}

/// 这份词是不是「能给人看」的：太短或纯占位文案都不算。
pub fn lyric_usable(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() < 12 {
        return false;
    }
    if t.contains("纯音乐") && !t.contains('[') {
        return false;
    }
    true
}

/// 认「翻唱 / 引流」词：这类词前面往往插一句广告，时间轴按翻唱版本排，
/// 套到原唱上就是整段错位。
pub const JUNK_MARKERS: &[&str] = &["翻唱", "本歌曲", "一键翻唱", "由vemus", "未音"];

pub fn lyric_junk(text: &str) -> bool {
    let head: String = text.chars().take(1200).collect();
    let lower = head.to_lowercase();
    JUNK_MARKERS.iter().any(|m| lower.contains(m))
}

/// 像「只有副歌 / 从中间开始」：时间戳太少，或者不少但首句出现得太晚。
pub fn lyric_thin(text: &str) -> bool {
    let parsed = parse_lrc(text);
    let stamps = parsed.parsed;
    if stamps < 12 {
        return true;
    }
    stamps < 35 && parsed.start_sec().map(|s| s > 15.0).unwrap_or(false)
}

/// 候选词打分：时间戳行数为主，太短/半中间开始/翻唱引流减分。
pub fn lyric_score(text: &str) -> i32 {
    let mut sc = parse_lrc(text).parsed as i32 * 4;
    if lyric_thin(text) {
        sc -= 200;
    }
    if lyric_junk(text) {
        sc -= 150;
    }
    sc
}

/// 是不是「整首」（而不是残片）。
pub fn lyric_rich(text: &str) -> bool {
    lyric_usable(text) && !lyric_thin(text) && parse_lrc(text).parsed >= 12
}

/// 内部标记前缀：记录「这份词对应那一版音频多长」。
pub const SOURCE_MARK: &str = "[ty-src:";

/// 在词尾追加时长标记。已有标记则替换。
pub fn mark_source(text: &str, src_dur: f64) -> String {
    let base = strip_source_mark(text);
    let trimmed = base.trim_end();
    if src_dur <= 0.0 {
        return format!("{trimmed}\n");
    }
    format!("{trimmed}\n{}{:.3}]\n", SOURCE_MARK, src_dur)
}

/// 读回标记里的时长（0 = 没有标记）。
pub fn marked_dur(text: &str) -> f64 {
    let Some(i) = text.rfind(SOURCE_MARK) else {
        return 0.0;
    };
    let rest = &text[i + SOURCE_MARK.len()..];
    let Some(end) = rest.find(']') else {
        return 0.0;
    };
    rest[..end].trim().parse::<f64>().unwrap_or(0.0)
}

/// 去掉标记行（发给客户端前必须调用）。
pub fn strip_source_mark(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim_start().starts_with(SOURCE_MARK) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !text.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

/// 按比例重写所有时间戳，保留原有小数位数。
///
/// 三道闸：比例非正、与 1 相差 <8%（人对 5% 以内的偏差基本无感，改了反而
/// 引入舍入误差）、比例离谱（<0.8 或 >1.3，多半是匹配到了别的版本）。
pub fn retime(text: &str, ratio: f64) -> String {
    if text.is_empty() || !ratio.is_finite() || ratio <= 0.0 {
        return text.to_string();
    }
    if (ratio - 1.0).abs() < 0.08 || ratio < 0.8 || ratio > 1.3 {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'[' {
            // 非 '[' 一律按完整字符拷贝（多字节字符的续字节不可能是 '['）
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let Some(rel_end) = text[i..].find(']') else {
            out.push_str(&text[i..]);
            break;
        };
        let end = i + rel_end;
        let inner = &text[i + 1..end];
        match stamp_seconds(inner) {
            Some((sec, prec)) => {
                out.push('[');
                out.push_str(&format_stamp(sec * ratio, prec));
                out.push(']');
            }
            None => out.push_str(&text[i..=end]),
        }
        i = end + 1;
    }
    out
}

/// 按 `prec` 位小数写回时间戳（`prec=0` 写 `mm:ss`）。
pub fn format_stamp(sec: f64, prec: usize) -> String {
    let total = if sec.is_finite() && sec > 0.0 { sec } else { 0.0 };
    match prec {
        0 => {
            let whole = total.round() as u64;
            format!("{:02}:{:02}", whole / 60, whole % 60)
        }
        p => {
            let minutes = (total / 60.0).floor();
            let rest = total - minutes * 60.0;
            let width = 3 + p; // "SS."
            let body = format!("{:0width$.p$}", rest, width = width, p = p);
            // 四舍五入可能把 59.999 进位成 60.000
            if body.starts_with("60") {
                format!("{:02}:{:0width$.p$}", minutes as u64 + 1, 0.0, width = width, p = p)
            } else {
                format!("{:02}:{}", minutes as u64, body)
            }
        }
    }
}

/// 知道两边时长时按比例缩放；任一侧缺失就原样返回。
pub fn retime_for(text: &str, want_dur: f64, src_dur: f64) -> String {
    if want_dur <= 0.0 || src_dur <= 0.0 {
        return text.to_string();
    }
    retime(text, want_dur / src_dur)
}

/// 剥掉内部标记，并在知道本地音频时长时重排时间轴。
///
/// 源时长优先用标记；没有标记就用「词里最后一句的时间」当这一版的结尾估算
/// ——抓词源（酷狗/网易云）经常不报时长。
pub fn apply_time(text: &str, want_dur: f64) -> String {
    let marked = marked_dur(text);
    let body = strip_source_mark(text);
    if want_dur <= 0.0 {
        return body;
    }
    let src = if marked > 0.0 { marked } else { last_stamp(&body) };
    if src <= 0.0 {
        return body;
    }
    retime_for(&body, want_dur, src)
}

/// 只比主干歌名：忽略「(繁华版)/(奋斗进行曲)/(DJ版)」这类版本后缀。
///
/// 依赖 LRC 自带的 `[ti:]`；没有标签时不作判断（返回 `false`）。
pub fn same_base_title(text: &str, want_name: &str) -> bool {
    let ti = lrc_tag(text, "ti");
    if ti.trim().is_empty() {
        return false;
    }
    let a = base_title(&ti);
    let b = base_title(want_name);
    !a.is_empty() && a == b
}

/// 归一化歌名：小写、只留字母数字（全角括号已在解析前统一）。
pub fn norm_title(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 取第一个括号前的部分作为主干名。
pub fn base_title(s: &str) -> String {
    let cut = s
        .find(['(', '（', '[', '【', '《'])
        .map(|i| &s[..i])
        .unwrap_or(s);
    norm_title(cut)
}

/// 取第一个括号里的版本描述（`(奋斗进行曲)` → `奋斗进行曲`）。
pub fn version_tag(s: &str) -> String {
    let Some(open) = s.find(['(', '（', '[', '【', '《']) else {
        return String::new();
    };
    let rest = &s[open + s[open..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)..];
    let end = rest
        .find([')', '）', ']', '】', '》'])
        .unwrap_or(rest.len());
    norm_title(&rest[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timeline_and_counts_skips() {
        let src = "[ti:游京]\n[ar:DJ筱轩]\n[00:02.55]我走在长街中\n\
                   没有时间戳的一句\n[01:00.00]听戏子唱京城\n[00:59.00]\n[bogus]\n";
        let p = parse_lrc(src);
        assert_eq!(p.parsed, 2);
        // 三处问题各记一次：无时间戳、空文本、坏括号
        assert_eq!(p.skipped, 3);
        assert_eq!(p.reasons.no_stamp, 1);
        assert_eq!(p.reasons.empty_text, 1);
        assert_eq!(p.reasons.bad_stamp, 1);
        assert_eq!(p.tags.get("ti").unwrap(), "游京");
        assert_eq!(p.tags.get("ar").unwrap(), "DJ筱轩");
        assert!(p.has_timeline());
        // 按时间排序
        assert_eq!(p.lines[0].at_ms, 2550);
        assert_eq!(p.lines[1].at_ms, 60_000);
    }

    #[test]
    fn multi_stamp_line_expands_to_multiple_entries() {
        let p = parse_lrc("[00:01.00][00:05.00]重复副歌");
        assert_eq!(p.parsed, 2);
        assert_eq!(p.lines.len(), 2);
        assert_eq!(p.lines[1].at_ms, 5000);
    }

    #[test]
    fn blank_and_tag_only_lines_are_not_counted_as_skipped() {
        let p = parse_lrc("[ti:x]\n\n   \n[al:y]\n");
        assert_eq!(p.parsed, 0);
        assert_eq!(p.skipped, 0);
        assert!(!p.has_timeline());
    }

    #[test]
    fn retime_scales_stamps_and_keeps_precision() {
        let src = "[ti:游京]\n[ar:DJ筱轩]\n[00:02.55]我走在长街中\n[01:00.00]听戏子唱京城\n[03:00.000]收尾";
        let got = retime(src, 231.0 / 187.0);
        let lines: Vec<&str> = got.lines().collect();
        assert!(lines.contains(&"[00:03.15]我走在长街中"), "{got}");
        assert!(lines.contains(&"[01:14.12]听戏子唱京城"), "{got}");
        // 三位小数的行保持三位
        assert!(lines.contains(&"[03:42.353]收尾"), "{got}");
        // 标签不能被动
        assert!(lines.contains(&"[ti:游京]"));
        assert!(lines.contains(&"[ar:DJ筱轩]"));
    }

    #[test]
    fn retime_noop_cases() {
        let src = "[00:10.00]一句词";
        assert_eq!(retime(src, 1.0), src);
        assert_eq!(retime(src, 1.01), src);
        assert_eq!(retime(src, 2.0), src);
        assert_eq!(retime(src, 0.5), src);
        assert_eq!(retime(src, f64::NAN), src);
        assert_eq!(retime("", 1.2), "");
    }

    #[test]
    fn retime_for_needs_both_durations() {
        let src = "[00:10.00]一句词";
        assert_eq!(retime_for(src, 0.0, 187.0), src);
        assert_eq!(retime_for(src, 231.0, 0.0), src);
        assert_ne!(retime_for(src, 231.0, 187.0), src);
    }

    #[test]
    fn source_mark_round_trip() {
        let raw = "[ti:游京]\n[00:10.00]一句词\n[01:00.00]二句词";
        let saved = mark_source(raw, 187.0);
        assert!(saved.contains("[ty-src:187"));
        assert_eq!(marked_dur(&saved), 187.0);
        // 不知道本地时长：只剥标记，时间轴原样
        let stripped = apply_time(&saved, 0.0);
        assert!(!stripped.contains("ty-src"));
        assert_eq!(stripped.trim_end(), raw.trim_end());
        // 知道本地 231s：按 231/187 推后
        let scaled = apply_time(&saved, 231.0);
        assert!(scaled.contains("[01:14.12]二句词"), "{scaled}");
        // 幂等
        assert_eq!(apply_time(&saved, 231.0), scaled);
    }

    #[test]
    fn apply_time_estimates_source_duration_from_last_stamp() {
        let src = "[ti:游京 (繁华版)]\n[ar:DJ筱轩]\n[00:02.79]我走在长街中\n[01:33.00]锦袍跨马\n[03:06.88]不舍笑声离它";
        let got = apply_time(src, 231.0);
        assert!(got.contains("[ti:游京 (繁华版)]"));
        assert!(got.contains("[00:03.45]"), "{got}");
        let last = last_stamp(&got);
        assert!(last > 225.0 && last < 237.0, "last={last}");
        // 时长未知 → 不动
        assert_eq!(apply_time(src, 0.0).trim_end(), src.trim_end());
        // 比例离谱（多半匹配到别的版本）→ 不动
        assert_eq!(apply_time(src, 600.0).trim_end(), src.trim_end());
    }

    #[test]
    fn quality_predicates_match_go_thresholds() {
        // 短文本不可用
        assert!(!lyric_usable("暂无歌词"));
        assert!(lyric_usable("[00:01.00]这是一句足够长的歌词内容"));
        // 纯音乐占位（没有时间轴）
        assert!(!lyric_usable("纯音乐，请欣赏，请您欣赏这首优美的曲子"));
        // 残片：时间戳 < 12
        assert!(lyric_thin("[00:01.00]一句\n[00:05.00]两句"));
        // 从第 20 秒才开始、只有 20 行 → 也判残片
        let late: String = (0..20)
            .map(|i| format!("[00:{:02}.00]第{i}句\n", 20 + i))
            .collect();
        assert!(lyric_thin(&late));
        // 40 行、从第 2 秒开始 → 整词
        let full: String = (0..40)
            .map(|i| format!("[00:{:02}.00]第{i}句\n", 2 + i))
            .collect();
        assert!(!lyric_thin(&full));
        assert!(lyric_rich(&full));
        assert!(lyric_junk("本歌曲由某某翻唱，[00:01.00]词"));
        assert!(!lyric_junk("[00:01.00]正常的词"));
        assert!(lyric_score(&full) > lyric_score(&late));
        assert!(lyric_score("翻唱") < 0);
    }

    #[test]
    fn same_base_title_ignores_version_suffix() {
        let text = "[ti:游京 (繁华版)]\n[ar:DJ筱轩]\n[00:01.00]x";
        assert!(same_base_title(text, "游京 (奋斗进行曲)"));
        assert!(!same_base_title(text, "晴天"));
        assert!(!same_base_title("[00:01.00]没有标签", "游京"));
    }

    #[test]
    fn stamp_formats_are_accepted() {
        let p = parse_lrc("[01:02]a\n[01:02.5]b\n[01:02:50]c\n[01:02.500]d\n[00:00:01.25]e");
        assert_eq!(p.parsed, 5);
        let times: Vec<i64> = p.lines.iter().map(|l| l.at_ms).collect();
        // [01:02:50] 被当成 62.50 秒（冒号当小数点）
        assert!(times.contains(&62_000));
        assert!(times.contains(&62_500));
        assert!(times.contains(&1_250));
    }
}
