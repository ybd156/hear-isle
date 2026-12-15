//! 标签刮削：字段白名单、多源优先级、字段级合并。
//!
//! ## 旧版的问题
//!
//! 旧版 `scrapeFields` 只做了一件事：把前端传来的字段名过滤成白名单，然后
//! 按固定顺序遍历。**「哪个源优先」「多个源的字段怎么合并」全散落在调用方的
//! if 里**：谁先返回就用谁，某个源缺 `genre` 就整条丢掉，导致「封面从 A 拿、
//! 年份从 B 拿」这种最优组合根本拿不到。
//!
//! 这里把两件事拆开：
//! - **字段计划**（[`plan`]）：白名单 + 固定顺序 + 逐字段「改/不改」，
//!   干跑（`dry_run`）只是不落盘，判断逻辑完全一致；
//! - **字段合并**（[`merge_tags`]）：按源优先级逐字段取第一个非空值，
//!   于是「A 有封面没年份、B 有年份没封面」能合成一条完整结果。
//!
//! 另外，`year` 允许 `"2003"` / `"2003-05-01"` / `"2003/05/01"` 三种写法，
//! 统一收成 4 位数字（旧版直接把字符串塞进 `year`，UI 上就会出现
//! 「2003-05-01 年」）。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::lyricfetch::SourceError;

/// 可刮削字段，顺序即 UI 展示顺序（也是合并顺序）。
pub const FIELD_ORDER: &[&str] = &["cover", "album", "artist", "year", "genre", "lyric"];

/// 过滤字段名：未知字段丢掉，重复去掉，按 [`FIELD_ORDER`] 排序。
pub fn sanitize_fields<S: AsRef<str>>(fields: &[S]) -> Vec<&'static str> {
    let mut want: Vec<&'static str> = Vec::new();
    for f in fields {
        let f = f.as_ref().trim().to_ascii_lowercase();
        if let Some(known) = FIELD_ORDER.iter().find(|k| **k == f) {
            if !want.contains(known) {
                want.push(known);
            }
        }
    }
    want.sort_by_key(|f| FIELD_ORDER.iter().position(|k| k == f).unwrap_or(usize::MAX));
    want
}

/// 刮削请求。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrapeRequest {
    pub fields: Vec<&'static str>,
    /// 干跑：只出计划，不落盘。
    pub dry_run: bool,
    /// 覆盖：`false` 时只填空字段（已有值一律不动），`true` 时连已有的也换掉。
    ///
    /// 和 Go 版 `overwrite` 参数同口径：默认 `false`，只有前端显式勾了
    /// 「覆盖已有信息」才置真。`ScrapeRequest::new` 保持两参（默认不覆盖），
    /// 需要覆盖时用 [`ScrapeRequest::with_overwrite`]。
    pub overwrite: bool,
    /// 写回文件标签（默认 `false` = 只改库，不动音频文件）。
    ///
    /// 这一层只管「计划」，真正落文件在 `media::tags_write`：这里保留开关，
    /// 好让调用方（`/api/scrape`）把「要不要写文件」和「要不要覆盖已有值」分开表达。
    pub write_files: bool,
}

impl ScrapeRequest {
    pub fn new<S: AsRef<str>>(fields: &[S], dry_run: bool) -> Self {
        Self {
            fields: sanitize_fields(fields),
            dry_run,
            overwrite: false,
            write_files: false,
        }
    }

    /// 覆盖已有值（Go 版 `overwrite=true`）。
    pub fn with_overwrite(mut self, overwrite: bool) -> Self {
        self.overwrite = overwrite;
        self
    }

    /// 把刮削结果写回音频文件标签（默认关闭）。
    pub fn with_write_files(mut self, write_files: bool) -> Self {
        self.write_files = write_files;
        self
    }
}

/// 本地曲目现状（只读快照，供计划比对）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackSnapshot {
    pub name: String,
    pub artist: String,
    pub album: String,
    pub year: String,
    pub genre: String,
    /// 已经有封面了。
    pub has_cover: bool,
    /// 已经有歌词了。
    pub has_lyric: bool,
}

/// 一个源给出的候选。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrapeCandidate {
    pub source: &'static str,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub year: String,
    pub genre: String,
    pub cover_url: String,
    pub lyric: String,
    pub duration: f64,
}

/// 刮削查询。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrapeQuery {
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
}

/// 刮削源。
pub trait ScrapeProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn search(
        self: Arc<Self>,
        q: ScrapeQuery,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ScrapeCandidate>, SourceError>> + Send>>;
}

/// 合并后的标签（每字段一个值）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedTags {
    pub album: String,
    pub artist: String,
    pub year: String,
    pub genre: String,
    pub cover_url: String,
    pub lyric: String,
    /// 每个字段来自哪个源（排查用）。
    pub origin: Vec<(&'static str, &'static str)>,
}

impl MergedTags {
    fn origin_of(&self, field: &'static str) -> &'static str {
        self.origin
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, s)| *s)
            .unwrap_or("")
    }
}

/// 按优先级（入参顺序）逐字段取第一个非空值。
pub fn merge_tags(cands: &[ScrapeCandidate]) -> MergedTags {
    let mut out = MergedTags::default();
    for c in cands {
        macro_rules! fill {
            ($slot:ident, $val:expr, $name:literal) => {
                if out.$slot.trim().is_empty() && !$val.trim().is_empty() {
                    out.$slot = $val.trim().to_string();
                    out.origin.push(($name, c.source));
                }
            };
        }
        fill!(album, c.album, "album");
        fill!(artist, c.artist, "artist");
        fill!(year, normalize_year(&c.year), "year");
        fill!(genre, c.genre, "genre");
        fill!(cover_url, c.cover_url, "cover");
        fill!(lyric, c.lyric, "lyric");
    }
    out
}

/// 年份归一：`"2003"` / `"2003-05-01"` / `"2003/05"` / `"2003年"` → `"2003"`。
pub fn normalize_year(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let head: String = s.chars().take(4).collect();
    if head.len() == 4 && head.bytes().all(|b| b.is_ascii_digit()) {
        // 排除 `12` 这种明显不是年份的短数字：4 位且落在合理区间
        let y: u32 = head.parse().unwrap_or(0);
        if (1000..=2999).contains(&y) {
            return head;
        }
    }
    String::new()
}

/// 挑一个最合适的候选下标。
///
/// 优先级：名字归一后完全相等 → 主干相等且歌手匹配 → 主干相等。
/// 旧版只做「完全相等」，一个 `(Live)` 后缀就挑不到；但放宽必须有边界：
/// 主干相等但**版本标签冲突**时不接受（那是另一个版本，见
/// [`crate::media::lyricfetch::name_score`]）。
pub fn pick_candidate(cands: &[ScrapeCandidate], want_name: &str, want_artist: &str) -> Option<usize> {
    let wn = super::lyric::norm_title(want_name);
    let mut best: Option<(i32, usize)> = None;
    for (i, c) in cands.iter().enumerate() {
        let sc = super::lyricfetch::name_score(&c.name, want_name);
        if sc <= -1000 {
            continue;
        }
        let sc = if !wn.is_empty() && super::lyric::norm_title(&c.name) == wn {
            200
        } else if sc > 0 {
            sc + if super::lyricfetch::singer_matches(&c.artist, want_artist) {
                20
            } else {
                0
            }
        } else {
            0
        };
        if sc > 0 && best.as_ref().map(|(b, _)| sc > *b).unwrap_or(true) {
            best = Some((sc, i));
        }
    }
    best.map(|(_, i)| i)
}

/// 单个字段的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAction {
    /// 本地为空 → 写入。
    Fill,
    /// 本地有值但与刮削结果不同 → 覆盖。
    Replace,
    /// 本地已有值且相同 → 不动。
    Keep,
    /// 本地已有值、策略上不覆盖（目前只有歌词/封面）。
    KeepExisting,
}

/// 一个字段的变更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldChange {
    pub field: &'static str,
    pub from: String,
    pub to: String,
    pub action: ChangeAction,
    /// 值来自哪个源。
    pub source: &'static str,
}

/// 刮削计划。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrapePlan {
    pub dry_run: bool,
    pub fields: Vec<&'static str>,
    pub changes: Vec<FieldChange>,
    /// 有没有挑到候选（没挑到时 `changes` 一定为空）。
    pub matched: bool,
    pub candidate_source: &'static str,
}

impl ScrapePlan {
    /// 真正会改动的字段数（干跑下同样计数）。
    pub fn write_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c.action, ChangeAction::Fill | ChangeAction::Replace))
            .count()
    }

    /// 什么都没变。
    pub fn is_noop(&self) -> bool {
        self.write_count() == 0
    }

    /// 干跑下也不该被写回的字段（`Keep` / `KeepExisting`）。
    pub fn untouched(&self) -> Vec<&'static str> {
        self.changes
            .iter()
            .filter(|c| matches!(c.action, ChangeAction::Keep | ChangeAction::KeepExisting))
            .map(|c| c.field)
            .collect()
    }
}

/// 出计划。
///
/// 覆盖策略（有意与旧版不同）：
/// - `cover` / `lyric`：本地已有就不动 —— 用户手动换的封面/歌词比刮削的准；
/// - `album` / `artist` / `year` / `genre`：本地为空则填，有值但不同则覆盖，
///   因为本地值往往来自文件名解析，质量低于刮削源。
pub fn plan(
    snap: &TrackSnapshot,
    cands: &[ScrapeCandidate],
    req: &ScrapeRequest,
) -> ScrapePlan {
    let mut out = ScrapePlan {
        dry_run: req.dry_run,
        fields: req.fields.clone(),
        ..Default::default()
    };
    let Some(idx) = pick_candidate(cands, &snap.name, &snap.artist) else {
        return out;
    };
    out.matched = true;
    out.candidate_source = cands[idx].source;
    // 合并：以挑中的候选为首，其余候选按原顺序补缺字段
    let mut ordered: Vec<ScrapeCandidate> = Vec::with_capacity(cands.len());
    ordered.push(cands[idx].clone());
    for (i, c) in cands.iter().enumerate() {
        if i != idx {
            ordered.push(c.clone());
        }
    }
    let merged = merge_tags(&ordered);

    for field in &req.fields {
        let (from, to, keep_existing) = match *field {
            "cover" => (
                if snap.has_cover { "1" } else { "" }.to_string(),
                merged.cover_url.clone(),
                !req.overwrite,
            ),
            // 标量标签永远按「有就纠正」处理：旧的元数据常是抓取残留的垃圾，
            // 这一层不替用户决定保守与否 —— 「已有值不覆盖」由上层按 overwrite 降级
            // （见 server 的 scrape_one），这样离线和在线两条路各自可控。
            "album" => (snap.album.clone(), merged.album.clone(), false),
            "artist" => (snap.artist.clone(), merged.artist.clone(), false),
            "year" => (snap.year.clone(), merged.year.clone(), false),
            "genre" => (snap.genre.clone(), merged.genre.clone(), false),
            "lyric" => (
                if snap.has_lyric { "1" } else { "" }.to_string(),
                merged.lyric.clone(),
                !req.overwrite,
            ),
            _ => continue,
        };
        if to.trim().is_empty() {
            continue;
        }
        let action = if from.trim().is_empty() {
            ChangeAction::Fill
        } else if keep_existing {
            ChangeAction::KeepExisting
        } else if from.trim() == to.trim() {
            ChangeAction::Keep
        } else {
            ChangeAction::Replace
        };
        out.changes.push(FieldChange {
            field,
            from,
            to,
            action,
            source: merged.origin_of(field),
        });
    }
    out
}

/// 把计划应用到快照上（干跑直接返回原快照的克隆）。
///
/// 落盘由上层做：这一层只保证「计划 = 结果」这一条不变量，测试才好写。
pub fn apply_plan(snap: &TrackSnapshot, p: &ScrapePlan) -> TrackSnapshot {
    let mut out = snap.clone();
    if p.dry_run {
        return out;
    }
    for c in &p.changes {
        match c.action {
            ChangeAction::Fill | ChangeAction::Replace => match c.field {
                "album" => out.album = c.to.clone(),
                "artist" => out.artist = c.to.clone(),
                "year" => out.year = c.to.clone(),
                "genre" => out.genre = c.to.clone(),
                "cover" => out.has_cover = true,
                "lyric" => out.has_lyric = true,
                _ => {}
            },
            ChangeAction::Keep | ChangeAction::KeepExisting => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(source: &'static str, name: &str) -> ScrapeCandidate {
        ScrapeCandidate {
            source,
            name: name.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn fields_are_whitelisted_deduped_and_ordered() {
        let got = sanitize_fields(&["lyric", "artist", "bogus", "LYRIC", "cover"]);
        assert_eq!(got, vec!["cover", "artist", "lyric"]);
        assert!(sanitize_fields(&["nope"]).is_empty());
        // 顺序永远跟 FIELD_ORDER 走，不受入参顺序影响
        assert_eq!(sanitize_fields(&["genre", "cover"]), vec!["cover", "genre"]);
    }

    #[test]
    fn merge_takes_first_non_empty_per_field() {
        let mut a = c("kugou", "游京");
        a.album = "旧专辑".into();
        a.year = "2003-05-01".into();
        let mut b = c("netease", "游京");
        b.album = "新专辑".into();
        b.genre = "古风".into();
        b.cover_url = "http://img/x.jpg".into();
        let m = merge_tags(&[a, b]);
        assert_eq!(m.album, "旧专辑", "高优先级源的字段优先");
        assert_eq!(m.genre, "古风", "高优先级源缺的字段由低优先级补");
        assert_eq!(m.year, "2003");
        assert_eq!(m.cover_url, "http://img/x.jpg");
        assert_eq!(m.origin_of("album"), "kugou");
        assert_eq!(m.origin_of("genre"), "netease");
    }

    #[test]
    fn normalize_year_accepts_common_shapes() {
        assert_eq!(normalize_year("2003"), "2003");
        assert_eq!(normalize_year("2003-05-01"), "2003");
        assert_eq!(normalize_year("2003/05"), "2003");
        assert_eq!(normalize_year(" 2003年 "), "2003");
        assert_eq!(normalize_year("12"), "");
        assert_eq!(normalize_year(""), "");
        assert_eq!(normalize_year("abcd"), "");
    }

    #[test]
    fn pick_prefers_exact_name_then_base_title() {
        let cands = vec![c("kugou", "游京 (奋斗进行曲)"), c("netease", "游京")];
        assert_eq!(pick_candidate(&cands, "游京", "DJ筱轩"), Some(1));
        // 只有带后缀的候选时，主干匹配仍能挑到
        let only = vec![c("kugou", "游京 (Live)")];
        assert_eq!(pick_candidate(&only, "游京", ""), Some(0));
        // 完全无关
        let none = vec![c("kugou", "晴天")];
        assert_eq!(pick_candidate(&none, "游京", ""), None);
    }

    #[test]
    fn plan_fills_empty_and_replaces_low_quality() {
        let snap = TrackSnapshot {
            name: "游京".into(),
            artist: "".into(),
            album: "未知专辑".into(),
            ..Default::default()
        };
        let mut cand = c("kugou", "游京");
        cand.artist = "DJ筱轩".into();
        cand.album = "游京".into();
        cand.year = "2003".into();
        cand.lyric = "[00:01.00]词".into();
        let req = ScrapeRequest::new(&["artist", "album", "year", "lyric", "cover"], false);
        let p = plan(&snap, &[cand], &req);
        assert!(p.matched);
        assert_eq!(p.candidate_source, "kugou");
        let get = |f: &str| p.changes.iter().find(|c| c.field == f).cloned();
        assert_eq!(get("artist").unwrap().action, ChangeAction::Fill);
        assert_eq!(get("album").unwrap().action, ChangeAction::Replace);
        assert_eq!(get("year").unwrap().action, ChangeAction::Fill);
        assert_eq!(get("lyric").unwrap().action, ChangeAction::Fill);
        // 候选没有 cover_url → 不产生 cover 变更
        assert!(get("cover").is_none());
        // artist / album / year / lyric 四处要写
        assert_eq!(p.write_count(), 4);
        assert!(!p.is_noop());
    }

    #[test]
    fn plan_keeps_existing_cover_and_lyric() {
        let snap = TrackSnapshot {
            name: "游京".into(),
            has_cover: true,
            has_lyric: true,
            ..Default::default()
        };
        let mut cand = c("kugou", "游京");
        cand.cover_url = "http://img/new.jpg".into();
        cand.lyric = "[00:01.00]新词".into();
        let req = ScrapeRequest::new(&["cover", "lyric"], false);
        let p = plan(&snap, &[cand], &req);
        assert_eq!(p.write_count(), 0);
        assert_eq!(p.untouched(), vec!["cover", "lyric"]);
        assert!(p.is_noop());
    }

    #[test]
    fn dry_run_plans_but_does_not_apply() {
        let snap = TrackSnapshot {
            name: "游京".into(),
            ..Default::default()
        };
        let mut cand = c("kugou", "游京");
        cand.artist = "DJ筱轩".into();
        let req = ScrapeRequest::new(&["artist"], true);
        let p = plan(&snap, &[cand], &req);
        assert_eq!(p.write_count(), 1, "干跑也要给出计划");
        let after = apply_plan(&snap, &p);
        assert_eq!(after.artist, "", "干跑不落盘");
        // 非干跑才真的改
        let req2 = ScrapeRequest::new(&["artist"], false);
        let p2 = plan(&snap, &[ScrapeCandidate {
            artist: "DJ筱轩".into(),
            ..c("kugou", "游京")
        }], &req2);
        assert_eq!(apply_plan(&snap, &p2).artist, "DJ筱轩");
    }

    #[test]
    fn no_candidate_means_empty_plan() {
        let snap = TrackSnapshot {
            name: "游京".into(),
            ..Default::default()
        };
        let p = plan(&snap, &[], &ScrapeRequest::new(&["artist"], false));
        assert!(!p.matched);
        assert!(p.changes.is_empty());
        assert!(p.is_noop());
    }
}
