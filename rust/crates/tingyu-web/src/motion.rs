//! 动效 token 与总开关。
//!
//! 数值待需求方确认，这里先给占位默认值（已集中，改这里即可全局生效）。
//! 任何组件都不得硬编码毫秒数或贝塞尔曲线。

use std::sync::atomic::{AtomicBool, Ordering};

use wasm_bindgen::JsCast;

use crate::util::{ls_get, ls_set};

pub const KEY: &str = "ty_motion";

// ---- 时长（ms）：入场 / 退场 / 状态切换
pub const ENTER_MS: u32 = 180;
pub const EXIT_MS: u32 = 140;
pub const STATE_MS: u32 = 120;

// ---- 过渡层级：页面切换 / 列表项 / 弹层 / 微交互
pub const PAGE_MS: u32 = 160;
pub const LIST_MS: u32 = 90;
pub const OVERLAY_MS: u32 = 200;
pub const MICRO_MS: u32 = 80;

// ---- 缓动
pub const EASE_STD: &str = "cubic-bezier(.2,.7,.3,1)";
pub const EASE_ENTER: &str = "cubic-bezier(.16,1,.3,1)";
pub const EASE_EXIT: &str = "cubic-bezier(.4,0,1,1)";
pub const EASE_MICRO: &str = "ease-out";

// ---- 降级阈值（低性能设备判定，数值待确认）
pub const LOW_CORE_COUNT: f64 = 4.0;
pub const LOW_MEMORY_GB: f64 = 4.0;

static ON: AtomicBool = AtomicBool::new(true);

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Relaxed);
    ls_set(KEY, if on { "normal" } else { "reduced" });
    if let Some(html) = crate::util::doc().document_element() {
        // 与旧版 CSS 对齐：只有「减弱」时才挂 data-motion="reduced"。
        if on {
            let _ = html.remove_attribute("data-motion");
        } else {
            let _ = html.set_attribute("data-motion", "reduced");
        }
    }
}

pub fn toggle() -> bool {
    let next = !enabled();
    set_enabled(next);
    next
}

/// 低性能设备判定（用于降级：关动画 / 关模糊 / 减少列表渲染量）
pub fn low_end_device() -> bool {
    let nav = crate::util::win().navigator();
    let cores = js_sys::Reflect::get(&nav, &"hardwareConcurrency".into())
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(8.0);
    let mem = js_sys::Reflect::get(&nav, &"deviceMemory".into())
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(8.0);
    cores <= LOW_CORE_COUNT || mem <= LOW_MEMORY_GB
}

/// 把 token 写进 :root，让 CSS 与 Rust 共用同一份数值。
pub fn apply_tokens() {
    let html = match crate::util::doc().document_element() {
        Some(h) => h,
        None => return,
    };
    let style = html
        .dyn_into::<web_sys::HtmlElement>()
        .map(|h| h.style())
        .ok();
    let Some(style) = style else { return };
    let set = |k: &str, v: String| {
        let _ = style.set_property(k, &v);
    };
    set("--mo-enter", format!("{ENTER_MS}ms"));
    set("--mo-exit", format!("{EXIT_MS}ms"));
    set("--mo-state", format!("{STATE_MS}ms"));
    set("--mo-page", format!("{PAGE_MS}ms"));
    set("--mo-list", format!("{LIST_MS}ms"));
    set("--mo-overlay", format!("{OVERLAY_MS}ms"));
    set("--mo-micro", format!("{MICRO_MS}ms"));
    set("--mo-ease", EASE_STD.to_string());
    set("--mo-ease-in", EASE_ENTER.to_string());
    set("--mo-ease-out", EASE_EXIT.to_string());
    set("--mo-ease-micro", EASE_MICRO.to_string());
}

pub fn init() {
    let on = ls_get(KEY).map(|v| v != "reduced").unwrap_or(true);
    let on = if low_end_device() { false } else { on };
    set_enabled(on);
    apply_tokens();
}
