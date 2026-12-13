//! 纯工具函数：格式化、localStorage、DOM 取值、URL 拼装。

use wasm_bindgen::JsCast;
use web_sys::{window, HtmlInputElement, HtmlSelectElement};

pub fn win() -> web_sys::Window {
    window().expect("没有 window")
}

pub fn doc() -> web_sys::Document {
    win().document().expect("没有 document")
}

// ------------------------------------------------------------ localStorage

fn store() -> Option<web_sys::Storage> {
    win().local_storage().ok().flatten()
}

pub fn ls_get(k: &str) -> Option<String> {
    store()?.get_item(k).ok().flatten()
}

pub fn ls_set(k: &str, v: &str) {
    if let Some(s) = store() {
        let _ = s.set_item(k, v);
    }
}

pub fn ls_del(k: &str) {
    if let Some(s) = store() {
        let _ = s.remove_item(k);
    }
}

// ------------------------------------------------------------ 字符串

pub fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_default()
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// 秒 → `m:ss` / `h:mm:ss`
pub fn fmt_dur(sec: f64) -> String {
    let sec = sec.max(0.0).floor() as i64;
    let m = sec / 60;
    let s = sec % 60;
    if m >= 60 {
        format!("{}:{:02}:{:02}", m / 60, m % 60, s)
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn fmt_size(n: f64) -> String {
    if n <= 0.0 {
        return String::new();
    }
    if n >= 1_073_741_824.0 {
        format!("{:.1}GB", n / 1_073_741_824.0)
    } else if n >= 1_048_576.0 {
        format!("{:.1}MB", n / 1_048_576.0)
    } else if n >= 1024.0 {
        format!("{:.0}KB", n / 1024.0)
    } else {
        format!("{n:.0}B")
    }
}

/// 秒级时间戳 → `YYYY-MM-DD`
pub fn fmt_date(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!(
        "{:04}-{:02}-{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date()
    )
}

/// RFC3339 字符串 → `YYYY-MM-DD HH:MM`；解析不了就原样返回。
pub fn fmt_when_iso(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let ms = js_sys::Date::parse(s);
    if !ms.is_finite() {
        return s.to_string();
    }
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms));
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes()
    )
}

// ------------------------------------------------------------ 封面 / URL

pub fn cover_url(key: &str) -> String {
    if key.is_empty() {
        String::new()
    } else {
        format!("/api/cover/{}", enc(key))
    }
}

/// 在线图床对 Referer 敏感，统一走服务端代理。
pub fn img_src(u: &str) -> String {
    if u.is_empty() {
        String::new()
    } else {
        format!("/api/proxy/image?url={}", enc(u))
    }
}

pub fn track_cover(t: &crate::api::Track) -> String {
    if !t.cover_key.is_empty() {
        cover_url(&t.cover_key)
    } else if !t.online_cover.is_empty() {
        img_src(&t.online_cover)
    } else {
        String::new()
    }
}

pub fn album_cover(a: &crate::api::Album) -> String {
    if !a.cover_key.is_empty() {
        cover_url(&a.cover_key)
    } else if !a.cover.is_empty() {
        img_src(&a.cover)
    } else {
        String::new()
    }
}

pub fn artist_cover(a: &crate::api::Artist) -> String {
    if a.cover_key.is_empty() {
        String::new()
    } else {
        cover_url(&a.cover_key)
    }
}

pub fn stream_url(id: &str) -> String {
    format!("/api/stream/{}", enc(id))
}

pub fn navigate(hash: &str) {
    let loc = win().location();
    let _ = loc.set_hash(hash.trim_start_matches('#'));
}

pub fn current_hash() -> String {
    win().location().hash().unwrap_or_default()
}

// ------------------------------------------------------------ DOM 取值

pub fn el(id: &str) -> Option<web_sys::Element> {
    doc().get_element_by_id(id)
}

pub fn input_value(id: &str) -> String {
    el(id)
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .map(|e| e.value())
        .unwrap_or_default()
}

pub fn set_input_value(id: &str, v: &str) {
    if let Some(e) = el(id).and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
        e.set_value(v);
    }
}

pub fn checked(id: &str) -> bool {
    el(id)
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .map(|e| e.checked())
        .unwrap_or(false)
}

pub fn set_checked(id: &str, v: bool) {
    if let Some(e) = el(id).and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
        e.set_checked(v);
    }
}

pub fn select_value(id: &str) -> String {
    el(id)
        .and_then(|e| e.dyn_into::<HtmlSelectElement>().ok())
        .map(|e| e.value())
        .unwrap_or_default()
}

pub fn set_select_value(id: &str, v: &str) {
    if let Some(e) = el(id).and_then(|e| e.dyn_into::<HtmlSelectElement>().ok()) {
        e.set_value(v);
    }
}

pub fn textarea_value(id: &str) -> String {
    el(id)
        .and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
        .map(|e| e.value())
        .unwrap_or_default()
}

pub fn set_textarea_value(id: &str, v: &str) {
    if let Some(e) = el(id).and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok()) {
        e.set_value(v);
    }
}

pub fn set_text(id: &str, t: &str) {
    if let Some(e) = el(id) {
        e.set_text_content(Some(t));
    }
}

pub fn set_html(id: &str, h: &str) {
    if let Some(e) = el(id) {
        e.set_inner_html(h);
    }
}

pub fn toggle_class(id: &str, class: &str, on: bool) {
    if let Some(e) = el(id) {
        let list = e.class_list();
        let _ = if on {
            list.add_1(class)
        } else {
            list.remove_1(class)
        };
    }
}

pub fn set_hidden(id: &str, hidden: bool) {
    if let Some(e) = el(id) {
        if hidden {
            let _ = e.set_attribute("hidden", "");
        } else {
            let _ = e.remove_attribute("hidden");
        }
    }
}

/// 复制到剪贴板；局域网 HTTP 下 clipboard 常常不可用，退回 prompt。
pub fn copy_text(t: &str) {
    let nav = win().navigator();
    let cb = js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("clipboard"))
        .unwrap_or(wasm_bindgen::JsValue::UNDEFINED);
    if let Ok(obj) = cb.dyn_into::<js_sys::Object>() {
        if let Ok(f) = js_sys::Reflect::get(&obj, &wasm_bindgen::JsValue::from_str("writeText"))
            .map(|f| f.dyn_into::<js_sys::Function>())
        {
            if let Ok(func) = f {
                let _ = func.call1(&obj, &wasm_bindgen::JsValue::from_str(t));
                crate::state::toast("已复制");
                return;
            }
        }
    }
    crate::state::toast(t);
}
