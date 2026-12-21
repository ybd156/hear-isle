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

/// 源 key 的规范短码：用于跨入口（搜索/歌单/曲库/队列）识别同一首在线曲目。
/// 只用于生成替换映射的身份键，不改写实际播放时传给服务端的 source。
pub fn canonical_key(src: &str) -> String {
    let key = src.trim().to_ascii_lowercase();
    match key.as_str() {
        "netease" | "wy" => "wy".to_string(),
        "kugou" | "kg" => "kg".to_string(),
        "migu" | "mg" => "mg".to_string(),
        "kuwo" | "kw" => "kw".to_string(),
        "qq" | "tencent" | "tx" => "tx".to_string(),
        "qs" | "soda" | "qishui" => "qs".to_string(),
        "bilibili" | "bili" => "bili".to_string(),
        _ => key,
    }
}

/// 源 key → 中文名。未知 key 原样返回，宁可露出 key 也不隐藏信息。
pub fn label(src: &str) -> String {
    let raw = src.trim();
    if is_local(raw) {
        return "本地库".to_string();
    }
    let key = raw.to_ascii_lowercase();
    // 左边是「服务端 / LX 脚本可能给出的 key」，一律小写比较：
    // 全名（netease…）来自内置源，短码（wy/kg/kw/mg/tx）来自 LX 自定义源，
    // 线上实例就是拿短码当 key 的，只认全名会把 `kw` 直接怼到界面上。
    let known: [(&str, &str); 24] = [
        ("netease", "网易云"),
        ("wy", "网易云"),
        ("kugou", "酷狗"),
        ("kg", "酷狗"),
        ("migu", "咪咕"),
        ("mg", "咪咕"),
        ("qs", "汽水音乐"),
        ("soda", "汽水音乐"),
        ("qishui", "汽水音乐"),
        ("kuwo", "酷我"),
        ("kw", "酷我"),
        ("qq", "QQ 音乐"),
        ("tx", "QQ 音乐"),
        ("tencent", "QQ 音乐"),
        ("bilibili", "哔哩哔哩"),
        ("bili", "哔哩哔哩"),
        ("xmly", "喜马拉雅"),
        ("kuaishou", "快手"),
        ("youtube", "YouTube"),
        ("qmkg", "全民 K 歌"),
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

#[cfg(test)]
mod tests {
    use super::{canonical_key, label};

    #[test]
    fn canonical_key_normalizes_aliases() {
        assert_eq!(canonical_key(" NetEase "), "wy");
        assert_eq!(canonical_key("wy"), "wy");
        assert_eq!(canonical_key("WY"), "wy");
        assert_eq!(canonical_key("kugou"), "kg");
        assert_eq!(canonical_key("Tencent"), "tx");
        assert_eq!(canonical_key("bilibili"), "bili");
        assert_eq!(canonical_key("lx_foo"), "lx_foo");
        assert_eq!(canonical_key(""), "");
    }

    #[test]
    fn known_keys_are_chinese() {
        // 12 个键各一条：内置全名 5 + LX 短码 5 + 两个别名/下载态。
        let cases = [
            ("netease", "网易云"),
            ("kugou", "酷狗"),
            ("kuwo", "酷我"),
            ("migu", "咪咕"),
            ("qq", "QQ 音乐"),
            ("tencent", "QQ 音乐"),
            ("bilibili", "哔哩哔哩"),
            ("bili", "哔哩哔哩"),
            ("download", "已下载"),
            ("wy", "网易云"),
            ("kg", "酷狗"),
            ("kw", "酷我"),
            ("mg", "咪咕"),
            ("tx", "QQ 音乐"),
        ];
        for (key, want) in cases {
            assert_eq!(label(key), want, "key={key}");
        }
    }

    #[test]
    fn short_codes_are_case_insensitive() {
        // 源脚本写 `WY` / `Kw` 也得认出来，不能因为大小写掉到兜底分支。
        assert_eq!(label("WY"), "网易云");
        assert_eq!(label("Kw"), "酷我");
        assert_eq!(label("MG"), "咪咕");
        assert_eq!(label("TX"), "QQ 音乐");
        assert_eq!(label("NetEase"), "网易云");
    }

    #[test]
    fn unknown_key_is_shown_as_is() {
        // 兜底：宁可露出 key，也不假装认识（否则排查时看不出是哪个源）。
        assert_eq!(label("acme-music"), "acme-music");
        assert_eq!(label("WY2"), "WY2");
    }

    #[test]
    fn extra_lx_platforms_have_labels() {
        assert_eq!(label("qishui"), "汽水音乐");
        assert_eq!(label("xmly"), "喜马拉雅");
        assert_eq!(label("kuaishou"), "快手");
        assert_eq!(label("youtube"), "YouTube");
        assert_eq!(label("qmkg"), "全民 K 歌");
    }

    #[test]
    fn empty_and_local_map_to_local_library() {
        assert_eq!(label(""), "本地库");
        assert_eq!(label("   "), "本地库");
        assert_eq!(label("local"), "本地库");
        assert_eq!(label("Library"), "本地库");
    }

    #[test]
    fn lx_custom_source_keeps_its_name() {
        assert_eq!(label("lx:MySource"), "LX 源 MySource");
        assert_eq!(label("custom"), "LX 自定义源");
    }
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
    let mut m = String::from("该歌曲在当前网络环境下不可用");
    if !tried.is_empty() {
        m.push_str(&format!("（已尝试：{}）", tried_text(tried)));
    }
    let e = err.trim();
    if !e.is_empty() {
        m.push_str(&format!("：{e}"));
    }
    m
}
