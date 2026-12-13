//! 源标注与「回退可见性」。
//!
//! 这里只消费服务端已经返回的字段（`item.source`、`fallback`、`item.note`、
//! 502 的 `message`），**不做任何浏览器代取**：网易云/咪咕没有 CORS 头、
//! 没有 JSONP、Content-Type 是 text/plain，纯前端 fetch/script 都读不到数据，
//! 所以能不能播、走了哪个源，只能以服务端结论为准。

use crate::api;

/// 空串 / `local` / `library` 都算本地库。
pub fn is_local(src: &str) -> bool {
    let s = src.trim();
    s.is_empty() || s.eq_ignore_ascii_case("local") || s.eq_ignore_ascii_case("library")
}

/// 源 key → 中文名。未知 key 原样返回，宁可露出 key 也不隐藏信息。
pub fn label(src: &str) -> String {
    let raw = src.trim();
    if is_local(raw) {
        return "本地库".to_string();
    }
    let key = raw.to_ascii_lowercase();
    let known: [(&str, &str); 12] = [
        ("netease", "网易云"),
        ("kugou", "酷狗"),
        ("migu", "咪咕"),
        ("kuwo", "酷我"),
        ("qq", "QQ 音乐"),
        ("tencent", "QQ 音乐"),
        ("bilibili", "哔哩哔哩"),
        ("bili", "哔哩哔哩"),
        ("download", "已下载"),
        ("lx", "LX 自定义源"),
        ("custom", "LX 自定义源"),
        ("module", "LX 自定义源"),
    ];
    if let Some((_, zh)) = known.iter().find(|(k, _)| *k == key) {
        return (*zh).to_string();
    }
    if key.starts_with("lx:") || key.starts_with("lx_") || key.starts_with("custom:") {
        let name = raw[3..].trim_start_matches([':', '_']);
        return if name.is_empty() {
            "LX 自定义源".to_string()
        } else {
            format!("LX 源 {name}")
        };
    }
    raw.to_string()
}

/// 回退链：首选源 + 设置里配置的跨源顺序（去重、去空）。
pub async fn tried_sources(requested: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![requested.to_string()];
    let order = api::settings()
        .await
        .map(|r| r.settings.cross_order)
        .unwrap_or_default();
    for x in order {
        let x = x.trim().to_string();
        if !x.is_empty() && !out.iter().any(|y| y == &x) {
            out.push(x);
        }
    }
    out
}

pub fn tried_text(list: &[String]) -> String {
    list.iter().map(|s| label(s)).collect::<Vec<_>>().join(" → ")
}

/// 全失败时的解释：说清「不可用」「试过哪些源」「服务端给的原因」。
pub fn unavailable_message(err: &str, tried: &[String]) -> String {
    let mut m = String::from("该曲目在当前网络环境下不可用");
    if !tried.is_empty() {
        m.push_str(&format!("（已尝试：{}）", tried_text(tried)));
    }
    let e = err.trim();
    if !e.is_empty() {
        m.push_str(&format!("：{e}"));
    }
    m
}

