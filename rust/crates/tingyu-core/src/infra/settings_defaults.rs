//! 设置默认值与清洗（对应 Go 的 settings_defaults.go）。
//!
//! 老库里的 `settings` 可能是空对象、也可能带着后来被删掉的字段；这里负责把
//! 「空/非法」补成可用默认值，**不动**用户显式设过的合法值。
//!
//! 两处容易写错的语义，按 Go 逐字对齐：
//! - 数值字段是「越界就整条回落默认值」（`<=0 || >上限 → 默认`），不是夹逼；
//! - 枚举字段先 `trim + lower` 再查白名单，命中才保留（保留下游小写形态），
//!   不命中一律回落默认值。
//!
//! 注意 `Settings` 的 serde 默认（model 层）给的是 `prefer_format = "any"`，
//! 而 Go 的 `applySettingsDefaults` 把空值补成 `"flac"`。这里保持 Go 的语义：
//! 只在字段**为空**时补 `"flac"`，不改写非空值；`default_settings()` 是「新建库」
//! 入口，显式对齐成 `"flac"`。**遗留差异**：老库若整个缺少 `preferFormat` 键，
//! serde 默认会先填成 `"any"`，Go 读到的是 `""` → `"flac"`，这条差异在 model 层
//! 的 serde 默认上，需由 model 负责人决定是否改成 `"flac"`。

use crate::model::Settings;

/// 可用的在线音源（顺序即设置页展示顺序）。
pub const KNOWN_SOURCES: [&str; 7] = [
    "netease", "qq", "kugou", "kuwo", "migu", "qianqian", "gdstudio",
];

/// 跨源搜索的默认尝试顺序：酷我在 Go 侧给免费直链，咪咕其次，
/// 酷狗/千千靠后（酷狗付费试听曲多）。
pub const DEFAULT_CROSS_ORDER: [&str; 6] = ["kuwo", "migu", "kugou", "qianqian", "netease", "qq"];

pub const DEFAULT_SOURCE_TIMEOUT: i32 = 8;
pub const DEFAULT_SOURCE_LIMIT: i32 = 50;
pub const MAX_SOURCE_TIMEOUT: i32 = 60;
pub const MAX_SOURCE_LIMIT: i32 = 200;
pub const DEFAULT_TRASH_DAYS: i32 = 30;
pub const MAX_TRASH_DAYS: i32 = 3650;

pub const PREVIEW_QUALITIES: [&str; 2] = ["320k", "128k"];
pub const LYRIC_SOURCES: [&str; 5] = ["netease", "qq", "kugou", "kuwo", "migu"];
pub const DELETE_MODES: [&str; 2] = ["lib", "file"];
pub const FILENAME_RULES: [&str; 2] = ["split", "title"];

/// Go 的 `if s.X == "" { s.X = def }`。
fn fill_if_empty(slot: &mut String, def: &str) {
    if slot.is_empty() {
        *slot = def.to_string();
    }
}

/// 枚举字段：`trim + lower` 后查白名单，不命中回落默认值。
fn pick(value: &str, allowed: &[&str], def: &str) -> String {
    let v = value.trim().to_lowercase();
    if allowed.contains(&v.as_str()) {
        v
    } else {
        def.to_string()
    }
}

/// 清洗跨源顺序：小写、去空白、只留已知音源、去重；全空则用默认顺序。
pub fn sanitize_cross_order(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        let s = item.trim().to_lowercase();
        if s.is_empty() || !KNOWN_SOURCES.contains(&s.as_str()) {
            continue;
        }
        if !out.iter().any(|x| *x == s) {
            out.push(s);
        }
    }
    if out.is_empty() {
        out = DEFAULT_CROSS_ORDER.iter().map(|s| s.to_string()).collect();
    }
    out
}

/// 把空/非法字段补成默认值。幂等。
pub fn apply_defaults(s: &mut Settings) {
    fill_if_empty(&mut s.scan_interval, "0");
    fill_if_empty(&mut s.transcode_bitrate, "192k");
    fill_if_empty(&mut s.transcode_format, "mp3");
    fill_if_empty(&mut s.prefer_source, "netease");
    fill_if_empty(&mut s.prefer_format, "flac");
    if s.cross_order.is_empty() {
        s.cross_order = DEFAULT_CROSS_ORDER.iter().map(|x| x.to_string()).collect();
    }
    if s.source_timeout <= 0 || s.source_timeout > MAX_SOURCE_TIMEOUT {
        s.source_timeout = DEFAULT_SOURCE_TIMEOUT;
    }
    if s.source_limit <= 0 || s.source_limit > MAX_SOURCE_LIMIT {
        s.source_limit = DEFAULT_SOURCE_LIMIT;
    }
    s.preview_quality = pick(&s.preview_quality, &PREVIEW_QUALITIES, "auto");
    s.lyric_prefer = pick(&s.lyric_prefer, &LYRIC_SOURCES, "auto");
    s.delete_mode = pick(&s.delete_mode, &DELETE_MODES, "ask");
    if s.trash_days <= 0 || s.trash_days > MAX_TRASH_DAYS {
        s.trash_days = DEFAULT_TRASH_DAYS;
    }
    s.filename_rule = pick(&s.filename_rule, &FILENAME_RULES, "auto");
}

/// 全新安装时的设置：`Settings::default()` 过一遍 `apply_defaults`。
///
/// 这样「零值结构体」与「老库读出来的空字段」走同一条补齐路径，
/// 不会出现两套默认值（历史 bug：新建库与老库升级后默认音源不一致）。
pub fn default_settings() -> Settings {
    let mut s = Settings::default();
    // 新建库的取值按 Go 走：Go 里空 PreferFormat 会被补成 flac，
    // 而 model 层的 serde 默认是 "any"，这里显式对齐。
    s.prefer_format = "flac".to_string();
    apply_defaults(&mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_matches_go() {
        let s = default_settings();
        assert_eq!(s.scan_interval, "0");
        assert!(s.dedupe);
        assert_eq!(s.transcode_bitrate, "192k");
        assert_eq!(s.transcode_format, "mp3");
        assert_eq!(s.prefer_source, "netease");
        assert_eq!(s.prefer_format, "flac");
        assert!(!s.autosave_preview);
        assert!(!s.cross_off);
        assert_eq!(
            s.cross_order,
            DEFAULT_CROSS_ORDER
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(s.source_timeout, 8);
        assert_eq!(s.source_limit, 50);
        assert_eq!(s.preview_quality, "auto");
        assert_eq!(s.lyric_prefer, "auto");
        assert!(!s.lx_only);
        assert_eq!(s.delete_mode, "ask");
        assert!(!s.trash_off);
        assert_eq!(s.trash_days, 30);
        assert_eq!(s.filename_rule, "auto");
        assert!(!s.cover_enrich_off);
        assert!(!s.lyric_enrich_off);
        assert!(s.scrape_fields.is_empty());
    }

    #[test]
    fn empty_settings_get_filled() {
        let mut s = Settings {
            scan_interval: String::new(),
            transcode_bitrate: String::new(),
            transcode_format: String::new(),
            prefer_source: String::new(),
            prefer_format: String::new(),
            preview_quality: String::new(),
            lyric_prefer: String::new(),
            delete_mode: String::new(),
            filename_rule: String::new(),
            source_timeout: 0,
            source_limit: 0,
            trash_days: 0,
            cross_order: Vec::new(),
            ..Default::default()
        };
        apply_defaults(&mut s);
        assert_eq!(s.scan_interval, "0");
        assert_eq!(s.transcode_bitrate, "192k");
        assert_eq!(s.transcode_format, "mp3");
        assert_eq!(s.prefer_source, "netease");
        assert_eq!(s.prefer_format, "flac");
        assert_eq!(s.preview_quality, "auto");
        assert_eq!(s.lyric_prefer, "auto");
        assert_eq!(s.delete_mode, "ask");
        assert_eq!(s.filename_rule, "auto");
        // 越界整条回落默认值（不是夹到 1）
        assert_eq!(s.source_timeout, DEFAULT_SOURCE_TIMEOUT);
        assert_eq!(s.source_limit, DEFAULT_SOURCE_LIMIT);
        assert_eq!(s.trash_days, DEFAULT_TRASH_DAYS);
        assert_eq!(s.cross_order.len(), DEFAULT_CROSS_ORDER.len());
    }

    #[test]
    fn out_of_range_falls_back_to_default_not_clamped() {
        let mut s = Settings {
            source_timeout: 999,
            source_limit: 201,
            trash_days: 3651,
            ..Default::default()
        };
        apply_defaults(&mut s);
        assert_eq!(s.source_timeout, DEFAULT_SOURCE_TIMEOUT);
        assert_eq!(s.source_limit, DEFAULT_SOURCE_LIMIT);
        assert_eq!(s.trash_days, DEFAULT_TRASH_DAYS);

        // 边界值本身是合法的
        let mut edge = Settings {
            source_timeout: MAX_SOURCE_TIMEOUT,
            source_limit: MAX_SOURCE_LIMIT,
            trash_days: MAX_TRASH_DAYS,
            ..Default::default()
        };
        apply_defaults(&mut edge);
        assert_eq!(edge.source_timeout, MAX_SOURCE_TIMEOUT);
        assert_eq!(edge.source_limit, MAX_SOURCE_LIMIT);
        assert_eq!(edge.trash_days, MAX_TRASH_DAYS);
    }

    #[test]
    fn keeps_explicit_values() {
        let mut s = Settings {
            transcode_bitrate: "320k".into(),
            prefer_format: "mp3".into(),
            source_timeout: 12,
            source_limit: 120,
            trash_days: 7,
            ..Default::default()
        };
        apply_defaults(&mut s);
        assert_eq!(s.transcode_bitrate, "320k");
        assert_eq!(s.prefer_format, "mp3");
        assert_eq!(s.source_timeout, 12);
        assert_eq!(s.source_limit, 120);
        assert_eq!(s.trash_days, 7);
    }

    #[test]
    fn enum_fields_are_normalized_and_whitelisted() {
        let mut s = Settings {
            preview_quality: " 320K ".into(),
            lyric_prefer: "NetEase".into(),
            delete_mode: "FILE".into(),
            filename_rule: "Split".into(),
            ..Default::default()
        };
        apply_defaults(&mut s);
        assert_eq!(s.preview_quality, "320k");
        assert_eq!(s.lyric_prefer, "netease");
        assert_eq!(s.delete_mode, "file");
        assert_eq!(s.filename_rule, "split");

        let mut bad = Settings {
            preview_quality: "flac".into(),
            lyric_prefer: "gdstudio".into(),
            delete_mode: "hard".into(),
            filename_rule: "weird".into(),
            ..Default::default()
        };
        apply_defaults(&mut bad);
        assert_eq!(bad.preview_quality, "auto");
        assert_eq!(bad.lyric_prefer, "auto");
        assert_eq!(bad.delete_mode, "ask");
        assert_eq!(bad.filename_rule, "auto");
    }

    #[test]
    fn apply_defaults_is_idempotent() {
        let mut s = Settings::default();
        apply_defaults(&mut s);
        let once = s.clone();
        apply_defaults(&mut s);
        // Settings 没有 PartialEq，用序列化后的 JSON 做整字段比对
        let a = serde_json::to_value(&once).unwrap();
        let b = serde_json::to_value(&s).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn cross_order_is_sanitized() {
        let got = sanitize_cross_order(&[
            " Kuwo ".into(),
            "netease".into(),
            "kuwo".into(),
            "".into(),
            "bogus".into(),
            "QQ".into(),
        ]);
        assert_eq!(got, vec!["kuwo", "netease", "qq"]);
        // 全是垃圾 → 退回默认顺序
        assert_eq!(
            sanitize_cross_order(&["bogus".into()]),
            DEFAULT_CROSS_ORDER
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
        );
        // gdstudio 在白名单里，允许出现在跨源顺序中
        assert_eq!(sanitize_cross_order(&["gdstudio".into()]), vec!["gdstudio"]);
    }
}
