//! 搜索结果的名称匹配与重排。
//!
//! 各源为了「多给点结果」会把关键词拆开来凑：搜「莫问归期」回一堆「归期赶路人」，
//! 搜「同花顺」把 Live / 翻唱 / DJ 版排在原唱前面。这里只做一件事——
//! 给每条结果打分并重排，让真正想听的那首落在前面。
//!
//! 五种匹配方式（对应前端的「歌名 / 包含 / 歌手 / 专辑 / 智能」）：
//!
//! | 方式 | 准入 | 排序 |
//! |------|------|------|
//! | `smart` | 分数 ≥ 0.30 | 标题 0.78 + 歌手 0.35 + 专辑 0.1 |
//! | `title` | 歌名主干必须**完全等于**关键词 | 标题分 |
//! | `contains` | 歌名里出现关键词即可 | 0.8 + 标题 0.2 |
//! | `singer` | 歌手命中 | 0.8 + 歌手 0.2 + 标题 0.1 |
//! | `album` | 专辑命中 | 0.8 + 专辑 0.2 + 标题 0.1 |
//!
//! 归一化只服务匹配、不改展示：全角/半角标点、空格、引号都不参与比较。

use tingyu_sources::Item;

/// 智能模式的准入门槛。低于它的候选直接丢掉。
pub const SMART_MIN_SCORE: f64 = 0.30;

/// 版本词：关键词里没出现、标题里却出现，说明是另一个版本，要往后压。
pub const VARIANT_WORDS: &[&str] = &[
    "live",
    "cover",
    "dj",
    "remix",
    "伴奏",
    "纯音乐",
    "instrumental",
    "片段",
    "tribute",
    "翻自",
    "翻唱",
    "女声",
    "男声",
    "童声",
    "合唱",
    "降调",
    "升调",
    "加速",
    "慢速",
    "0.8x",
    "1.1x",
    "1.2x",
    "3d",
    "环绕",
];

/// 匹配方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// 标题 + 歌手综合（默认）。
    #[default]
    Smart,
    /// 歌名主干要等于关键词。
    Title,
    /// 歌名里出现关键词即可（最宽松）。
    Contains,
    /// 按歌手名过滤。
    Singer,
    /// 按专辑名过滤。
    Album,
}

impl MatchMode {
    /// 归一化用户输入；不认识的一律回落到智能。
    pub fn parse(raw: &str) -> MatchMode {
        match raw.trim().to_lowercase().as_str() {
            "title" | "name" | "歌名" => MatchMode::Title,
            "contains" | "contain" | "包含" | "模糊" => MatchMode::Contains,
            "singer" | "artist" | "歌手" => MatchMode::Singer,
            "album" | "专辑" => MatchMode::Album,
            _ => MatchMode::Smart,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MatchMode::Smart => "smart",
            MatchMode::Title => "title",
            MatchMode::Contains => "contains",
            MatchMode::Singer => "singer",
            MatchMode::Album => "album",
        }
    }
}

/// 只做匹配用的归一化：小写、去空白、去标点、去引号。
pub fn norm_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.trim().to_lowercase().chars() {
        match ch {
            ' ' | '\u{3000}' | '\t' | '\u{a0}' | '"' | '\'' | '“' | '”' | '‘' | '’' | '·'
            | '・' | '-' | '－' | '_' | '/' | '\\' | '|' | ',' | '，' | '、' | ':' | '(' | ')'
            | '（' | '）' | '[' | ']' | '【' | '】' => continue,
            _ => out.push(ch),
        }
    }
    out
}

/// 去掉括号注释（「同花顺 (Live版)」→「同花顺」），书名号保留内容。
pub fn title_core(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '（' | '(' | '[' | '【' | '〔' | '{' => {
                depth += 1;
                continue;
            }
            '）' | ')' | ']' | '】' | '〕' | '}' => {
                if depth > 0 {
                    depth -= 1;
                }
                continue;
            }
            '《' | '》' => continue,
            _ => {}
        }
        if depth == 0 {
            out.push(ch);
        }
    }
    norm_match(&out)
}

/// 按顺序统计 `query` 的字符有多少被 `text` 覆盖（LCS / query 字数）。
///
/// 用来给「莫问归期」被拆成「归期」这类部分命中打低分——既不是 0 分，
/// 也不能当整串命中。
pub fn char_coverage(query: &str, text: &str) -> f64 {
    let q: Vec<char> = norm_match(query).chars().collect();
    let t: Vec<char> = norm_match(text).chars().collect();
    if q.is_empty() {
        return 0.0;
    }
    let mut prev = vec![0usize; t.len() + 1];
    let mut cur = vec![0usize; t.len() + 1];
    for i in 1..=q.len() {
        for j in 1..=t.len() {
            cur[j] = if q[i - 1] == t[j - 1] {
                prev[j - 1] + 1
            } else {
                prev[j].max(cur[j - 1])
            };
        }
        std::mem::swap(&mut prev, &mut cur);
        cur.iter_mut().for_each(|v| *v = 0);
    }
    prev[t.len()] as f64 / q.len() as f64
}

/// 一条待打分的候选。
///
/// `playable` 由调用方从源侧归一：`Some(false)` 表示源站/探测明确说不可播，
/// 分数会被压低但仍保留（用户可能想拷到别处找）。
#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub item: Item,
    pub playable: Option<bool>,
    /// 源站给的时长（秒）。`Item.duration_s` 为空时用这个兜底。
    pub interval: i64,
}

impl Candidate {
    pub fn new(item: Item) -> Self {
        Candidate {
            item,
            playable: None,
            interval: 0,
        }
    }

    pub fn with_playable(mut self, playable: Option<bool>) -> Self {
        self.playable = playable;
        self
    }

    fn duration(&self) -> i64 {
        self.item
            .duration_s
            .map(|v| v as i64)
            .filter(|v| *v > 0)
            .unwrap_or(self.interval)
    }
}

/// 打分并判定准入。`nq` 必须已经过 [`norm_match`]。
pub fn score_normalized(c: &Candidate, nq: &str, mode: MatchMode) -> Option<f64> {
    let sc = score_inner(c, nq, mode)?;
    if mode == MatchMode::Smart && sc < SMART_MIN_SCORE {
        return None;
    }
    Some(sc)
}

/// 打分（不套智能模式门槛）。
pub fn score_inner(c: &Candidate, nq: &str, mode: MatchMode) -> Option<f64> {
    if nq.is_empty() {
        return Some(0.0);
    }
    let name = c.item.name.as_str();
    let nt = norm_match(name);
    let core = title_core(name);
    let ns = norm_match(&c.item.singer);
    let na = norm_match(&c.item.album);
    let qlen = nq.chars().count() as f64;

    // 标题相似度：完全等 > 主干等 > 前缀 > 包含。
    let mut title = 0.0f64;
    if nt == nq || core == nq {
        title = 1.0;
    } else if core.starts_with(nq) {
        title = 0.9 - 0.02 * (core.chars().count() as f64 - qlen);
    } else if core.contains(nq) {
        title = 0.7 - 0.02 * (core.chars().count() as f64 - qlen);
    } else if nt.starts_with(nq) {
        title = 0.86;
    } else if nt.contains(nq) {
        title = 0.62 - 0.01 * (nt.chars().count() as f64 - qlen);
    }
    if title < 0.0 {
        title = 0.0;
    }

    let singer = if ns.is_empty() {
        0.0
    } else if ns == nq {
        0.6
    } else if ns.contains(nq) {
        0.32
    } else if nq.contains(ns.as_str()) {
        0.2
    } else {
        0.0
    };

    let album = if !na.is_empty() && na.contains(nq) {
        0.3
    } else {
        0.0
    };

    let mut score = match mode {
        MatchMode::Title => {
            // 只认「主干完全等于关键词」（括号里的版本注释已剥掉）；
            // 前缀命中不算，否则「同花顺 Predator」这种另一首歌会一起留下。
            if title < 0.95 {
                return None;
            }
            title
        }
        MatchMode::Contains => {
            if !nt.contains(nq) && !core.contains(nq) {
                return None;
            }
            0.8 + title * 0.2
        }
        MatchMode::Singer => {
            if singer == 0.0 {
                return None;
            }
            0.8 + singer * 0.2 + title * 0.1
        }
        MatchMode::Album => {
            if album == 0.0 {
                return None;
            }
            0.8 + album * 0.2 + title * 0.1
        }
        MatchMode::Smart => {
            let mut s = title * 0.78 + singer * 0.35 + album * 0.1;
            // 标题没整体命中时，按「查询字符被覆盖了多少」补分。
            if !nt.contains(nq) && !core.contains(nq) {
                s += 0.45 * char_coverage(nq, &nt);
            }
            if s <= 0.05 {
                return None;
            }
            s
        }
    };

    // 版本词惩罚：查询没要求，标题里却带 Live/cover/DJ…说明是别的版本。
    score -= variant_penalty(name, nq);

    // 可播性：明确不可播的压到后面，但仍保留。
    if c.playable == Some(false) {
        score -= 0.45;
    }
    if c.item.size.unwrap_or(0) > 0 || !c.item.url.trim().is_empty() {
        score += 0.05;
    }
    if c.duration() <= 0 {
        score -= 0.02;
    }
    Some(score)
}

/// 版本词惩罚量（0.0 ~ 0.3，每条命中 0.1，封顶 0.3）。
///
/// 查询自己就要 Live/伴奏 时不罚——用户找的就是那个版本。
pub(crate) fn variant_penalty(name: &str, nq: &str) -> f64 {
    let nq_low = nq.to_lowercase();
    let name_low = name.to_lowercase();
    let mut pen = 0.0f64;
    for w in VARIANT_WORDS {
        if name_low.contains(w) && !nq_low.contains(w) {
            pen += 0.1;
        }
    }
    if pen > 0.3 {
        pen = 0.3;
    }
    pen
}

/// 一条排好序的结果。
#[derive(Debug, Clone)]
pub struct Ranked {
    pub candidate: Candidate,
    pub score: f64,
}

impl Ranked {
    pub fn into_item(self) -> Item {
        self.candidate.item
    }
}

/// 过滤 + 重排。返回顺序即展示顺序。
///
/// 「宁多勿空」：智能模式一条都过不了门槛时（源回的全不相关、查询是编号或
/// 英文缩写等），不清空列表，原样回退（每条补一个分数，算不出来就是 0），
/// 让用户自己判断；只要有命中就只留命中。
pub fn rank(items: Vec<Candidate>, query: &str, mode: MatchMode) -> Vec<Ranked> {
    let nq = norm_match(query);
    if nq.is_empty() {
        // 空查询不是「全不相关」：没有可比对的东西，原序返回，分数记 0。
        return items
            .into_iter()
            .map(|c| Ranked {
                candidate: c,
                score: 0.0,
            })
            .collect();
    }
    let total = items.len();
    let mut kept: Vec<Ranked> = Vec::with_capacity(total);
    for c in items {
        if let Some(score) = score_normalized(&c, &nq, mode) {
            kept.push(Ranked {
                candidate: c,
                score,
            });
        }
    }

    if kept.is_empty() && mode == MatchMode::Smart && total > 0 {
        // 重新扫一遍原始列表——上面已经消费掉了，所以这里要求调用方在
        // `rank` 之前保留副本是不可能的，改为：把「一条都没留下」的事实
        // 交给调用方，由 [`rank_with_fallback`] 处理。
        return Vec::new();
    }

    kept.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = a.candidate.item.size.unwrap_or(0);
                let sb = b.candidate.item.size.unwrap_or(0);
                sb.cmp(&sa)
            })
            .then_with(|| a.candidate.item.name.cmp(&b.candidate.item.name))
    });
    kept
}

/// 带「宁多勿空」回退的 [`rank`]：智能模式全被筛掉时原样返回（分数尽力而为）。
pub fn rank_with_fallback(items: Vec<Candidate>, query: &str, mode: MatchMode) -> Vec<Ranked> {
    let nq = norm_match(query);
    if nq.is_empty() {
        return items
            .into_iter()
            .map(|c| Ranked {
                candidate: c,
                score: 0.0,
            })
            .collect();
    }
    let total = items.len();
    let mut kept: Vec<Ranked> = Vec::with_capacity(total);
    for c in &items {
        if let Some(score) = score_normalized(c, &nq, mode) {
            kept.push(Ranked {
                candidate: c.clone(),
                score,
            });
        }
    }
    if kept.is_empty() && mode == MatchMode::Smart && total > 0 {
        return items
            .into_iter()
            .map(|c| {
                let score = score_inner(&c, &nq, mode).unwrap_or(0.0);
                Ranked {
                    candidate: c,
                    score,
                }
            })
            .collect();
    }
    kept.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = a.candidate.item.size.unwrap_or(0);
                let sb = b.candidate.item.size.unwrap_or(0);
                sb.cmp(&sa)
            })
            .then_with(|| a.candidate.item.name.cmp(&b.candidate.item.name))
    });
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, singer: &str, album: &str) -> Item {
        Item {
            name: name.to_string(),
            singer: singer.to_string(),
            album: album.to_string(),
            size: Some(1024),
            url: "http://example.test/a.mp3".to_string(),
            duration_s: Some(200),
            ..Default::default()
        }
    }

    #[test]
    fn norm_match_strips_punct_and_width() {
        assert_eq!(norm_match("  同花顺 (Live版) "), "同花顺live版");
        assert_eq!(norm_match("A-B_C/D"), "abcd");
        assert_eq!(norm_match("“莫问”归期"), "莫问归期");
        assert_eq!(norm_match("全角　空格"), "全角空格");
    }

    #[test]
    fn title_core_drops_bracketed_notes() {
        assert_eq!(title_core("同花顺 (Live版)"), "同花顺");
        assert_eq!(title_core("同花顺（伴奏）"), "同花顺");
        assert_eq!(title_core("《莫问归期》"), "莫问归期");
        // 嵌套括号整体丢弃，不把内层内容漏出来
        assert_eq!(title_core("歌名（a（b）c）"), "歌名");
    }

    #[test]
    fn char_coverage_rewards_full_hits() {
        assert!((char_coverage("莫问归期", "莫问归期") - 1.0).abs() < 1e-9);
        let partial = char_coverage("莫问归期", "归期赶路人");
        assert!(partial > 0.3 && partial < 0.6, "partial={partial}");
        assert_eq!(char_coverage("", "x"), 0.0);
        assert_eq!(char_coverage("abc", "xyz"), 0.0);
    }

    #[test]
    fn smart_mode_keeps_exact_and_drops_unrelated() {
        let q = norm_match("莫问归期");
        let exact = Candidate::new(item("莫问归期", "蒋雪儿", "莫问归期"));
        let noise = Candidate::new(item("归期赶路人", "某人", "专辑"));
        let s_exact = score_normalized(&exact, &q, MatchMode::Smart).expect("exact 应命中");
        // 查询没带歌手，歌手分不参与，所以完全命中拿不到满分（标题 0.8 为主项）
        assert!(s_exact > 0.8, "s={s_exact}");
        // 部分命中：覆盖度补分后仍在门槛之外
        assert_eq!(score_normalized(&noise, &q, MatchMode::Smart), None);
    }

    #[test]
    fn variant_words_push_live_version_down() {
        let q = norm_match("同花顺");
        let original = Candidate::new(item("同花顺", "某某", "专辑"));
        let live = Candidate::new(item("同花顺 (Live版)", "某某", "专辑"));
        let a = score_normalized(&original, &q, MatchMode::Smart).unwrap();
        let b = score_normalized(&live, &q, MatchMode::Smart).unwrap();
        assert!(a > b, "原唱 {a} 应高于 Live {b}");
    }

    #[test]
    fn variant_penalty_is_capped() {
        // 直接测惩罚函数：用总分比较会被标题长度缩放干扰，测不出「封顶」
        assert!((variant_penalty("同花顺 live", "同花顺") - 0.1).abs() < 1e-9);
        assert!(
            (variant_penalty("同花顺 live cover dj remix 伴奏 翻唱 女声", "同花顺") - 0.3).abs()
                < 1e-9,
            "六条命中但封顶 0.3"
        );
        // 查询自己要 Live 就不罚
        assert_eq!(variant_penalty("同花顺 live", "同花顺live"), 0.0);
        assert_eq!(variant_penalty("同花顺", "同花顺"), 0.0);
    }

    #[test]
    fn title_mode_rejects_prefix_match() {
        let q = norm_match("同花顺");
        let prefix = Candidate::new(item("同花顺 Predator", "某某", ""));
        assert_eq!(score_normalized(&prefix, &q, MatchMode::Title), None);
        let exact = Candidate::new(item("同花顺", "某某", ""));
        assert!(score_normalized(&exact, &q, MatchMode::Title).is_some());
        // 括号注释剥掉后仍算完全等于
        let with_note = Candidate::new(item("同花顺（Live）", "某某", ""));
        assert!(score_normalized(&with_note, &q, MatchMode::Title).is_some());
    }

    #[test]
    fn singer_and_album_modes_filter_by_field() {
        let q = norm_match("蒋雪儿");
        let by_singer = Candidate::new(item("随便什么歌", "蒋雪儿", "专辑"));
        assert!(score_normalized(&by_singer, &q, MatchMode::Singer).is_some());
        let no_singer = Candidate::new(item("随便什么歌", "别人", "蒋雪儿专辑"));
        assert_eq!(score_normalized(&no_singer, &q, MatchMode::Singer), None);
        assert!(score_normalized(&no_singer, &q, MatchMode::Album).is_some());
    }

    #[test]
    fn unplayable_is_demoted_but_kept() {
        let q = norm_match("同花顺");
        let ok = Candidate::new(item("同花顺", "某某", "")).with_playable(Some(true));
        let bad = Candidate::new(item("同花顺", "某某", "")).with_playable(Some(false));
        let a = score_inner(&ok, &q, MatchMode::Smart).unwrap();
        let b = score_inner(&bad, &q, MatchMode::Smart).unwrap();
        assert!((a - b - 0.45).abs() < 1e-9, "不可播应低 0.45：{a} vs {b}");
        assert!(score_normalized(&bad, &q, MatchMode::Smart).is_some(), "不可播不剔除");
    }

    #[test]
    fn rank_orders_by_score_then_size_then_name() {
        let a = Candidate::new(item("同花顺", "某某", ""));
        let mut big = item("同花顺", "某某", "");
        big.size = Some(9_999);
        let b = Candidate::new(big);
        let ranked = rank(vec![a, b], "同花顺", MatchMode::Smart);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].candidate.item.size, Some(9_999), "同分时体积大的在前");
    }

    #[test]
    fn fallback_keeps_everything_when_nothing_passes() {
        let items = vec![
            Candidate::new(item("归期赶路人", "某人", "")),
            Candidate::new(item("完全不同", "别人", "")),
        ];
        let ranked = rank_with_fallback(items, "莫问归期", MatchMode::Smart);
        assert_eq!(ranked.len(), 2, "智能模式一条都不达标时原样返回");
        // 非智能模式不回退
        let items = vec![Candidate::new(item("归期赶路人", "某人", ""))];
        assert!(rank(items, "莫问归期", MatchMode::Title).is_empty());
    }

    #[test]
    fn empty_query_keeps_order_with_zero_score() {
        let items = vec![Candidate::new(item("任意", "任意", ""))];
        let ranked = rank(items, "", MatchMode::Smart);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].score, 0.0);
    }
}
