//! 内存日志环形缓冲（对应 Go 的 logs.go）。
//!
//! 网页「运行日志」页靠它：进程日志写文件的同时抄一份进内存，前端按
//! `after_seq` 增量拉取。要点：
//! - 容量固定，超出丢最旧的（环形），不会因为跑久了吃光内存；
//! - 每条有单调递增的 `seq`，前端只用它做游标，不用时间戳（时间戳会重复）；
//! - Go `log` 输出的多行内容（panic 栈、带换行的错误）在文件里是**续行**，
//!   没有时间戳前缀 —— 这里要并回上一条，否则栈信息会被拆成一堆「未知时间」条目。

use std::collections::VecDeque;

/// 默认保留条数（与 Go 版一致：2000 条）。
pub const DEFAULT_LOG_CAP: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogItem {
    pub seq: u64,
    pub at: i64,
    pub level: String,
    pub text: String,
    /// 原始行（含时间戳与级别标记），便于「复制原始日志」。
    pub raw: String,
}

impl LogItem {
    /// 渲染成一行（与日志文件里的形态一致）。
    pub fn to_line(&self) -> String {
        self.raw.clone()
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Howard Hinnant 的 days_from_civil：公历年月日 → 1970-01-01 起的天数。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// 解析 `log` 包默认前缀 `2026/12/14 02:00:00 `（也接受 `2026-12-14` 与带毫秒的形态）。
/// 返回 `(时间戳, 剩余正文)`。
pub fn parse_line_timestamp(line: &str) -> Option<(i64, &str)> {
    let b = line.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let sep_date = b[4];
    if !(sep_date == b'/' || sep_date == b'-') {
        return None;
    }
    let y = digits(&line[0..4])?;
    let mo = digits(&line[5..7])?;
    let d = digits(&line[8..10])?;
    if b[10] != b' ' && b[10] != b'T' {
        return None;
    }
    let h = digits(&line[11..13])?;
    let mi = digits(&line[14..16])?;
    let s = digits(&line[17..19])?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let mut rest = &line[19..];
    // 可选的 ".123" 毫秒
    if rest.starts_with('.') {
        let ms: String = rest[1..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if !ms.is_empty() {
            rest = &rest[1 + ms.len()..];
        }
    }
    let at = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    Some((at, rest.trim_start()))
}

/// 从正文里抽 `[tag]` 级别；没有就返回 `"log"`。
pub fn parse_level(text: &str) -> (&str, &str) {
    if let Some(stripped) = text.strip_prefix('[') {
        if let Some(end) = stripped.find(']') {
            let tag = &stripped[..end];
            if !tag.is_empty() && tag.len() <= 24 && !tag.contains(char::is_whitespace) {
                return (tag, stripped[end + 1..].trim_start());
            }
        }
    }
    ("log", text)
}

/// 环形日志缓冲。
#[derive(Debug)]
pub struct LogBuffer {
    cap: usize,
    seq: u64,
    items: VecDeque<LogItem>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_CAP)
    }
}

impl LogBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            seq: 0,
            items: VecDeque::new(),
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn latest_seq(&self) -> u64 {
        self.seq
    }

    /// 追加一条已解析的日志。
    pub fn push_text(&mut self, level: &str, text: &str) -> u64 {
        self.push_item(now_secs(), level, text, text)
    }

    fn push_item(&mut self, at: i64, level: &str, text: &str, raw: &str) -> u64 {
        self.seq += 1;
        let item = LogItem {
            seq: self.seq,
            at,
            level: level.to_string(),
            text: text.to_string(),
            raw: raw.to_string(),
        };
        if self.items.len() == self.cap {
            self.items.pop_front();
        }
        self.items.push_back(item);
        self.seq
    }

    /// 追加一行原始日志（可能带 `log` 前缀，也可能是续行）。
    pub fn push_line(&mut self, line: &str) -> u64 {
        let line = line.trim_end_matches(['\r', '\n']);
        match parse_line_timestamp(line) {
            Some((at, body)) => {
                let (level, text) = parse_level(body);
                self.push_item(at, level, text, line)
            }
            None => {
                // 续行：并回上一条（栈信息不能拆散）
                if let Some(last) = self.items.back_mut() {
                    last.text.push('\n');
                    last.text.push_str(line);
                    last.raw.push('\n');
                    last.raw.push_str(line);
                    last.seq
                } else {
                    self.push_item(now_secs(), "log", line, line)
                }
            }
        }
    }

    /// 追加一段可能含多行的文本。
    pub fn push_block(&mut self, block: &str) -> u64 {
        let mut seq = self.seq;
        for line in block.split_inclusive('\n') {
            seq = self.push_line(line);
        }
        seq
    }

    /// 取 `after_seq` 之后的日志（最多 `limit` 条）。
    pub fn tail(&self, after_seq: u64, limit: usize) -> Vec<LogItem> {
        let limit = limit.max(1);
        let mut out: Vec<LogItem> = self
            .items
            .iter()
            .filter(|it| it.seq > after_seq)
            .cloned()
            .collect();
        if out.len() > limit {
            out.drain(..out.len() - limit);
        }
        out
    }

    pub fn all(&self) -> Vec<LogItem> {
        self.items.iter().cloned().collect()
    }

    /// 渲染成文本（`/api/logs` 的纯文本形态）。
    pub fn dump(&self) -> String {
        let mut s = String::new();
        for it in &self.items {
            s.push_str(&it.raw);
            s.push('\n');
        }
        s
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_go_log_prefix() {
        let (at, body) = parse_line_timestamp("2026/12/14 02:00:00 [scan] 开始扫描").unwrap();
        assert_eq!(body, "[scan] 开始扫描");
        assert_eq!(at, days_from_civil(2026, 12, 14) * 86_400 + 2 * 3600);
        assert!(parse_line_timestamp("no timestamp here").is_none());
        assert!(parse_line_timestamp("2026/13/14 02:00:00 x").is_none());
        // 毫秒形态
        let (_, body) = parse_line_timestamp("2026-12-14 02:00:00.123 tail").unwrap();
        assert_eq!(body, "tail");
    }

    #[test]
    fn level_extraction() {
        assert_eq!(parse_level("[scan] 开始"), ("scan", "开始"));
        assert_eq!(parse_level("普通日志"), ("log", "普通日志"));
        // 方括号里带空格不当级别
        assert_eq!(parse_level("[a b] x"), ("log", "[a b] x"));
        assert_eq!(parse_level("[] x"), ("log", "[] x"));
    }

    #[test]
    fn ring_keeps_latest_and_sequences_monotonic() {
        let mut b = LogBuffer::new(3);
        for i in 0..5 {
            b.push_text("log", &format!("line {i}"));
        }
        assert_eq!(b.len(), 3);
        let all = b.all();
        assert_eq!(all[0].text, "line 2");
        assert_eq!(all[2].text, "line 4");
        assert_eq!(all[2].seq, 5);
        assert_eq!(b.latest_seq(), 5);
    }

    #[test]
    fn tail_filters_by_seq_and_limit() {
        let mut b = LogBuffer::new(10);
        for i in 0..5 {
            b.push_text("log", &format!("l{i}"));
        }
        let t = b.tail(0, 10);
        assert_eq!(t.len(), 5);
        let t = b.tail(3, 10);
        assert_eq!(t.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![4, 5]);
        let t = b.tail(0, 2);
        assert_eq!(t.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![4, 5]);
        assert!(b.tail(5, 10).is_empty());
    }

    #[test]
    fn continuation_lines_join_previous_entry() {
        let mut b = LogBuffer::new(10);
        b.push_line("2026/12/14 02:00:00 [panic] boom\n");
        b.push_line("goroutine 1 [running]:\n");
        b.push_line("\tmain.main()\n");
        assert_eq!(b.len(), 1, "续行不能变成独立条目");
        let item = &b.all()[0];
        assert_eq!(item.level, "panic");
        assert!(item.text.starts_with("boom"));
        assert!(item.text.contains("goroutine 1"));
        assert!(item.raw.contains("main.main()"));
    }

    #[test]
    fn block_push_splits_lines() {
        let mut b = LogBuffer::new(10);
        b.push_block("2026/12/14 02:00:00 one\n2026/12/14 02:00:01 two\n");
        assert_eq!(b.len(), 2);
        assert_eq!(b.all()[1].text, "two");
    }

    #[test]
    fn dump_and_clear() {
        let mut b = LogBuffer::new(4);
        b.push_text("log", "hello");
        assert!(b.dump().contains("hello"));
        b.clear();
        assert!(b.is_empty());
        assert_eq!(b.latest_seq(), 1, "seq 不因清空而回退");
    }
}
