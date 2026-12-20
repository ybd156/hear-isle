//! 设备本地偏好：全部落在 localStorage，与 `js/core.js` / `js/theme.js` 的键名一一对应。
//! 这些值只存在这台设备的浏览器里，不参与服务端设置同步。

use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;

use crate::util::{ls_del, ls_get, ls_set};

pub const K_LY_FONT: &str = "ty_ly_font";
pub const K_PAGE_SIZE: &str = "ty_page_size2";
pub const K_RATE: &str = "ty_rate";
pub const K_MODE: &str = "ty_mode";
pub const K_SLEEP: &str = "ty_sleep";
pub const K_SLEEP_UNTIL: &str = "ty_sleep_until";
pub const K_NOTIFY: &str = "ty_notify";
pub const K_SHORT_CLIP: &str = "ty_short_clip";
pub const K_SHORT_CLIP_OFF: &str = "ty_short_clip_off";
pub const K_ONLY_PLAYABLE: &str = "ty_only_playable";
pub const K_HOME_CARDS: &str = "ty_home_cards";

// ───────────────────────── 歌词字号 ─────────────────────────

pub fn ly_font() -> i32 {
    ls_get(K_LY_FONT)
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|v| (14..=28).contains(v))
        .unwrap_or(17)
}

pub fn set_ly_font(px: i32) {
    let v = px.clamp(14, 28);
    ls_set(K_LY_FONT, &v.to_string());
    if let Some(root) = crate::util::doc().document_element() {
        if let Ok(el) = root.dyn_into::<web_sys::HtmlElement>() {
            let _ = el.style().set_property("--ly-font-size", &format!("{v}px"));
        }
    }
}

// ───────────────────────── 列表每页条数 ─────────────────────────

pub fn page_size() -> usize {
    ls_get(K_PAGE_SIZE)
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| [10, 20, 30, 50, 100].contains(v))
        .unwrap_or(30)
}

pub fn set_page_size(n: usize) {
    let v = if [10, 20, 30, 50, 100].contains(&n) { n } else { 30 };
    ls_set(K_PAGE_SIZE, &v.to_string());
}

// ───────────────────────── 播放速度 ─────────────────────────

pub const RATES: &[&str] = &["0.75", "1", "1.25", "1.5", "2"];

pub fn rate() -> String {
    ls_get(K_RATE)
        .filter(|v| RATES.contains(&v.as_str()))
        .unwrap_or_else(|| "1".into())
}

pub fn set_rate(v: &str) {
    let k = if RATES.contains(&v) { v } else { "1" };
    ls_set(K_RATE, k);
    if let Some(a) = crate::player::audio() {
        let _ = a.set_playback_rate(k.parse().unwrap_or(1.0));
    }
}

// ───────────────────────── 播放模式 ─────────────────────────

pub const MODES: &[&str] = &["loop", "one", "shuffle"];

pub fn mode() -> String {
    match ls_get(K_MODE).unwrap_or_default().as_str() {
        // 旧版把单曲循环存成 `single`，这里统一成 `one`。
        "single" | "one" => "one".into(),
        "shuffle" => "shuffle".into(),
        _ => "loop".into(),
    }
}

pub fn set_mode(v: &str) {
    let k = if MODES.contains(&v) { v } else { "loop" };
    ls_set(K_MODE, k);
}

// ───────────────────────── 睡眠定时 ─────────────────────────

pub const SLEEP_CHOICES: &[(&str, &str)] = &[
    ("0", "关闭"),
    ("15", "15 分钟"),
    ("30", "30 分钟"),
    ("45", "45 分钟"),
    ("60", "60 分钟"),
    ("90", "90 分钟"),
    ("track", "播完当前这首"),
];

pub fn sleep_mode() -> String {
    ls_get(K_SLEEP).unwrap_or_else(|| "0".into())
}

/// 设睡眠定时：分钟数会写一个到期时间戳，`track` 只在播完当前曲后停。
pub fn set_sleep(v: &str) {
    let k = if SLEEP_CHOICES.iter().any(|(c, _)| *c == v) {
        v
    } else {
        "0"
    };
    ls_set(K_SLEEP, k);
    if k == "0" || k == "track" {
        ls_del(K_SLEEP_UNTIL);
        return;
    }
    let mins: f64 = k.parse().unwrap_or(0.0);
    let now = js_sys::Date::now();
    ls_set(K_SLEEP_UNTIL, &(now + mins * 60_000.0).round().to_string());
}

/// 到期时间戳（毫秒），没有则 0。
pub fn sleep_until() -> f64 {
    ls_get(K_SLEEP_UNTIL)
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// 到点了吗：`track` 模式由调用方在曲末判定。
pub fn sleep_expired() -> bool {
    let at = sleep_until();
    at > 0.0 && js_sys::Date::now() >= at
}

pub fn sleep_remain_text() -> String {
    if sleep_mode() == "track" {
        return "播完当前这首后暂停".into();
    }
    let at = sleep_until();
    if at <= 0.0 {
        return "未启用".into();
    }
    let left = (at - js_sys::Date::now()).max(0.0);
    let mins = (left / 60_000.0).ceil() as i64;
    format!("{mins} 分钟后暂停")
}

// ───────────────────────── 试听片段 ─────────────────────────

pub const CLIP_LIMITS: &[i64] = &[30, 45, 60, 90];

pub fn short_clip_limit() -> i64 {
    ls_get(K_SHORT_CLIP)
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| CLIP_LIMITS.contains(v))
        .unwrap_or(60)
}

pub fn set_short_clip_limit(v: i64) {
    let k = if CLIP_LIMITS.contains(&v) { v } else { 60 };
    ls_set(K_SHORT_CLIP, &k.to_string());
}

/// 默认开启「跳过试听片段」的提示（关闭时为 true）。
pub fn short_clip_off() -> bool {
    ls_get(K_SHORT_CLIP_OFF).as_deref() == Some("1")
}

pub fn set_short_clip_off(off: bool) {
    ls_set(K_SHORT_CLIP_OFF, if off { "1" } else { "0" });
}

// ───────────────────────── 通知 / 可播放过滤 ─────────────────────────

pub fn notify_on() -> bool {
    ls_get(K_NOTIFY).as_deref() != Some("0")
}

pub fn set_notify_on(on: bool) {
    ls_set(K_NOTIFY, if on { "1" } else { "0" });
}

pub fn only_playable() -> bool {
    ls_get(K_ONLY_PLAYABLE).as_deref() == Some("1")
}

pub fn set_only_playable(on: bool) {
    ls_set(K_ONLY_PLAYABLE, if on { "1" } else { "0" });
}

// ───────────────────────── 首页卡片 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct HomeCard {
    pub id: &'static str,
    pub shown: bool,
}

pub const HOME_CARD_IDS: &[(&str, &str)] = &[
    ("roam", "漫游"),
    ("fav", "收藏"),
    ("recent", "最近播放"),
    ("added", "最近添加"),
];

pub fn home_card_label(id: &str) -> &'static str {
    HOME_CARD_IDS
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, v)| *v)
        .unwrap_or("未知")
}

pub fn home_cards_default() -> Vec<HomeCard> {
    HOME_CARD_IDS
        .iter()
        .map(|(id, _)| HomeCard { id, shown: true })
        .collect()
}

/// 读配置并做一次收敛：认不出的 id 丢掉、缺的补到末尾。
pub fn home_cards() -> Vec<HomeCard> {
    #[derive(Deserialize)]
    struct Raw {
        id: String,
        #[serde(default = "yes")]
        shown: bool,
    }
    fn yes() -> bool {
        true
    }

    let mut out: Vec<HomeCard> = Vec::new();
    if let Some(txt) = ls_get(K_HOME_CARDS) {
        if let Ok(list) = serde_json::from_str::<Vec<Raw>>(&txt) {
            for it in list {
                if let Some((id, _)) = HOME_CARD_IDS.iter().find(|(k, _)| *k == it.id) {
                    if !out.iter().any(|c| c.id == *id) {
                        out.push(HomeCard {
                            id,
                            shown: it.shown,
                        });
                    }
                }
            }
        }
    }
    for (id, _) in HOME_CARD_IDS {
        if !out.iter().any(|c| c.id == *id) {
            out.push(HomeCard {
                id,
                shown: true,
            });
        }
    }
    out
}

pub fn save_home_cards(list: &[HomeCard]) {
    let clean: Vec<serde_json::Value> = list
        .iter()
        .filter(|c| HOME_CARD_IDS.iter().any(|(k, _)| *k == c.id))
        .map(|c| serde_json::json!({ "id": c.id, "shown": c.shown }))
        .collect();
    if let Ok(txt) = serde_json::to_string(&clean) {
        ls_set(K_HOME_CARDS, &txt);
    }
}

/// 首页按配置顺序、只取显示中的卡片 id。
pub fn home_cards_shown() -> Vec<&'static str> {
    home_cards()
        .into_iter()
        .filter(|c| c.shown)
        .map(|c| c.id)
        .collect()
}
