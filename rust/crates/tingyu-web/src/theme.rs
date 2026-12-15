//! 主题与字号：与 `js/theme.js` 行为一致（localStorage + documentElement）。

use crate::util::{ls_get, ls_set};

pub const THEME_KEY: &str = "ty_theme";
pub const FONT_KEY: &str = "ty_fontsize";
pub const ACCENT_KEY: &str = "ty_accent";
pub const DENSITY_KEY: &str = "ty_density";

/// 强调色五档冷色（键名必须与 tokens.css 的 `html[data-accent="…"]` 逐字一致；
/// 旧键 purple/orange 已下线，读到会回落到默认 blue）。
pub const ACCENTS: &[(&str, &str)] = &[
    ("blue", "蓝"),
    ("cyan", "青"),
    ("indigo", "靛"),
    ("teal", "青绿"),
    ("slate", "石墨"),
];

/// 默认强调色键（冷色版不再用 cyan：CSS 默认 `--accent` 就是蓝）。
pub const ACCENT_DEFAULT: &str = "blue";

pub fn accent() -> String {
    ls_get(ACCENT_KEY)
        .filter(|v| ACCENTS.iter().any(|(k, _)| k == v))
        .unwrap_or_else(|| ACCENT_DEFAULT.into())
}

/// 强调色只切 `html[data-accent]`，色值全部由 CSS 提供。
pub fn set_accent(key: &str) {
    let k = if ACCENTS.iter().any(|(c, _)| *c == key) {
        key
    } else {
        ACCENT_DEFAULT
    };
    ls_set(ACCENT_KEY, k);
    if let Some(html) = crate::util::doc().document_element() {
        let _ = html.set_attribute("data-accent", k);
    }
}

pub const DENSITIES: &[(&str, &str)] = &[("compact", "紧凑"), ("normal", "标准"), ("cozy", "宽松")];

pub fn density() -> String {
    ls_get(DENSITY_KEY)
        .filter(|v| DENSITIES.iter().any(|(k, _)| k == v))
        .unwrap_or_else(|| "normal".into())
}

pub fn set_density(v: &str) {
    let k = if DENSITIES.iter().any(|(c, _)| *c == v) {
        v
    } else {
        "normal"
    };
    ls_set(DENSITY_KEY, k);
    if let Some(html) = crate::util::doc().document_element() {
        let _ = html.set_attribute("data-density", k);
    }
}

pub fn current() -> String {
    ls_get(THEME_KEY).unwrap_or_else(|| "auto".into())
}

pub fn prefers_dark() -> bool {
    crate::util::win()
        .match_media("(prefers-color-scheme: dark)")
        .ok()
        .flatten()
        .map(|m| m.matches())
        .unwrap_or(false)
}

pub fn is_dark(theme: &str) -> bool {
    match theme {
        "dark" => true,
        "light" => false,
        _ => prefers_dark(),
    }
}

pub fn apply(theme: &str) {
    let dark = is_dark(theme);
    let html = crate::util::doc().document_element().unwrap_or_else(|| {
        crate::util::doc()
            .document_element()
            .expect("documentElement")
    });
    let _ = html
        .class_list()
        .toggle_with_force("dark", dark);
    let _ = html.set_attribute("data-theme", if dark { "dark" } else { "light" });
    if let Some(m) = crate::util::doc().query_selector("meta[name=theme-color]").ok().flatten() {
        let _ = m.set_attribute("content", if dark { "#14110E" } else { "#F4EFE8" });
    }
}

pub fn set(theme: &str) {
    ls_set(THEME_KEY, theme);
    apply(theme);
}

/// 顶栏「外观」按钮：auto → dark → light → auto
pub fn cycle() -> &'static str {
    let next = match current().as_str() {
        "auto" => "dark",
        "dark" => "light",
        _ => "auto",
    };
    set(next);
    label()
}

/// 当前主题的人话名字（按钮文案与 aria-label 共用，读屏用户也能听到当前值）
pub fn label() -> &'static str {
    match current().as_str() {
        "dark" => "外观：深色",
        "light" => "外观：浅色",
        _ => "外观：跟随系统",
    }
}

pub fn font_size() -> String {
    ls_get(FONT_KEY).unwrap_or_else(|| "normal".into())
}

pub fn set_font_size(v: &str) {
    let v = if matches!(v, "small" | "normal" | "large") { v } else { "normal" };
    ls_set(FONT_KEY, v);
    if let Some(html) = crate::util::doc().document_element() {
        let _ = html.set_attribute("data-fontsize", v);
    }
}

pub fn init() {
    apply(&current());
    set_accent(&accent());
    set_density(&density());
    let fs = font_size();
    if let Some(html) = crate::util::doc().document_element() {
        let _ = html.set_attribute("data-fontsize", &fs);
    }
}
