//! 纯工具函数：格式化、localStorage、DOM 取值、URL 拼装。

use wasm_bindgen::JsCast;
use web_sys::{window, HtmlInputElement, HtmlSelectElement};

pub fn win() -> web_sys::Window {
    window().expect("没有 window")
}

pub fn doc() -> web_sys::Document {
    win().document().expect("没有 document")
}

// ------------------------------------------------------------ 错误归类

/// 失败分类：连不上 vs 服务端返回。
///
/// 只看 `navigator.onLine` 不可靠 —— 服务进程挂了它仍然是 true，
/// 所以以错误串为主判据，`onLine === false` 只在完全没有错误串信息时兜底。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    /// 断网 / DNS / 连接被拒 / fetch 本身失败 → 文案「网络不可用，检查连接后重试」
    Offline,
    /// HTTP 4xx/5xx（服务端明确回了话）→ 直接展示服务端 message
    Server,
}

impl FailKind {
    pub fn is_offline(self) -> bool {
        matches!(self, FailKind::Offline)
    }
}

/// 三个列表页共用的唯一错误分类入口（别每页各判一次）。
pub fn classify_error(msg: &str) -> FailKind {
    let m = msg.to_ascii_lowercase();
    let looks_like_network = m.contains("failed to fetch")
        || m.contains("networkerror")
        || m.contains("network error")
        || m.contains("load failed")
        || m.contains("net::err")
        || m.contains("connection refused")
        || m.contains("connection reset")
        || m.contains("dns")
        || m.contains("network is unreachable");
    if looks_like_network {
        return FailKind::Offline;
    }
    // 服务端一定回了状态码（api.rs 的 exec 会把 message 带上），这类归 Server。
    if m.contains("http ") || m.starts_with('{') {
        return FailKind::Server;
    }
    if browser_offline() {
        return FailKind::Offline;
    }
    FailKind::Server
}

/// 读 `navigator.onLine`：走 Reflect，避免为一个布尔值给 web-sys 加 feature。
fn browser_offline() -> bool {
    let nav = js_sys::Reflect::get(&js_sys::global(), &"navigator".into()).ok();
    let online = nav
        .and_then(|n| js_sys::Reflect::get(&n, &"onLine".into()).ok())
        .and_then(|v| v.as_bool());
    matches!(online, Some(false))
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

// ------------------------------------------------------------ 用户相关缓存清理

/// 用户相关的 localStorage 键标记（t16）：换账号 / 退出登录时必须清掉，
/// 否则同一浏览器换个人登录会看到上一个人的队列、历史与搜索记录。
///
/// 用「包含」而不是仅精确匹配：在线页搜索历史由 t13 改为按用户加前缀
/// （如 `alice:ty_online_hist` / `u_alice_ty_online_hist` 等），这里一并兜住；
/// 设备级偏好（主题/字号/音量/歌词偏移等）不在此列，保持不动。
pub const USER_SCOPED_LS_MARKERS: &[&str] = &[
    "ty_player_state", // 播放队列 / 当前曲 / 进度 / 模式持久化（persist.rs）
    "ty_search_hist",  // 曲库搜索历史（search_hist.rs）
    "ty_online_hist",  // 在线曲目搜索历史（views/online.rs，含按用户前缀的变体）
    "ty_online_pl_hist", // 在线歌单搜索历史
];

/// sessionStorage 里带用户上下文的一次性键：登录/退出时一并清掉。
pub const USER_SCOPED_SS_KEYS: &[&str] = &[
    "ty_online_q", // 在线搜索关键词
    "ty_now_from", // 「正在播放」来源页
];

/// 判断一个 localStorage 键是否属于「用户相关、换账号必须清理」的一类。
/// 纯函数，宿主单测可直接验证。
pub fn is_user_scoped_ls_key(k: &str) -> bool {
    USER_SCOPED_LS_MARKERS.iter().any(|m| k.contains(m))
        || k.starts_with("ty_user_")
        || k.starts_with("ty_user:")
}

/// 从给定键列表里挑出需要清理的用户相关键（纯函数，便于单测）。
pub fn pick_user_scoped_ls_keys(keys: &[String]) -> Vec<String> {
    keys.iter().filter(|k| is_user_scoped_ls_key(k)).cloned().collect()
}

/// 清理所有用户相关的本地存储（localStorage 用户键 + 用户上下文 sessionStorage）。
///
/// 注意：**不动 `ty_token`**（登录成功时 token 已先写入）与 `ty_login_target`
/// （登录成功路径会先 `take_login_target()` 取走再跳转）。
/// 模块级 `thread_local!` 缓存由调用方随后整页重载归零。
pub fn clear_user_storage() {
    if let Some(s) = store() {
        let n = s.length().unwrap_or(0);
        let mut keys: Vec<String> = Vec::new();
        for i in 0..n {
            if let Ok(Some(k)) = s.key(i) {
                keys.push(k);
            }
        }
        for k in pick_user_scoped_ls_keys(&keys) {
            let _ = s.remove_item(&k);
        }
    }
    for k in USER_SCOPED_SS_KEYS {
        ss_del(k);
    }
}

/// 整页重载到指定 hash 路由（t16）：先改 hash 再 reload，
/// 让所有模块级 `thread_local!` 缓存（歌单详情 / 榜单 / 在线搜索 / 播放器预取等）
/// 随页面上下文彻底归零，避免跨账号残留。
///
/// 用 `history.replaceState` 改 hash（不触发 hashchange 与额外历史记录），
/// 再 `location.reload()`；调用前必须先把 token 写入（或删除）完毕。
pub fn reload_to(hash: &str) {
    let w = win();
    let h = hash.trim_start_matches('#');
    if let Ok(history) = w.history() {
        let _ = history.replace_state_with_url(
            &wasm_bindgen::JsValue::NULL,
            "",
            Some(&format!("#{h}")),
        );
    }
    let _ = w.location().reload();
}

#[cfg(test)]
mod user_storage_tests {
    use super::*;

    #[test]
    fn user_scoped_keys_are_selected() {
        assert!(is_user_scoped_ls_key("ty_player_state_v1"));
        assert!(is_user_scoped_ls_key("ty_search_hist"));
        assert!(is_user_scoped_ls_key("ty_online_hist"));
        assert!(is_user_scoped_ls_key("ty_online_pl_hist"));
        // t13 按用户加前缀后的变体也应命中
        assert!(is_user_scoped_ls_key("alice:ty_online_hist"));
        assert!(is_user_scoped_ls_key("ty_online_hist:alice"));
        assert!(is_user_scoped_ls_key("ty_user_alice"));
        assert!(is_user_scoped_ls_key("ty_user:alice:recent"));
    }

    #[test]
    fn device_and_auth_keys_are_kept() {
        for k in [
            "ty_token",
            "ty_volume",
            "ty_theme",
            "ty_fontsize",
            "ty_accent",
            "ty_density",
            "ty_lyric_offset",
            "ty_mode",
            "ty_rate",
            "ty_sleep",
            "ty_ly_font",
            "ty_page_size2",
            "ty_motion",
            "ty_login_target",
        ] {
            assert!(!is_user_scoped_ls_key(k), "{k} 不应被清理");
        }
    }

    #[test]
    fn pick_filters_mixed_key_list() {
        let keys: Vec<String> = [
            "ty_token",
            "ty_player_state_v1",
            "ty_theme",
            "bob:ty_online_hist",
            "ty_volume",
            "ty_online_pl_hist",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let picked = pick_user_scoped_ls_keys(&keys);
        assert_eq!(
            picked,
            vec![
                "ty_player_state_v1".to_string(),
                "bob:ty_online_hist".to_string(),
                "ty_online_pl_hist".to_string(),
            ]
        );
    }
}

// ------------------------------------------------------------ sessionStorage

fn sstore() -> Option<web_sys::Storage> {
    win().session_storage().ok().flatten()
}

pub fn ss_get(k: &str) -> Option<String> {
    sstore()?.get_item(k).ok().flatten()
}

pub fn ss_set(k: &str, v: &str) {
    if let Some(s) = sstore() {
        let _ = s.set_item(k, v);
    }
}

pub fn ss_del(k: &str) {
    if let Some(s) = sstore() {
        let _ = s.remove_item(k);
    }
}

/// 深链登录回跳的目标（sessionStorage 键）。登录页挂载时写入，登录成功后取走。
pub const LOGIN_TARGET_KEY: &str = "ty_login_target";

/// 进登录页前记住「原本想去哪」：只接受真实路由，跳过空 hash 与 `#/login` 自身（防循环）。
pub fn remember_login_target() {
    let h = current_hash();
    if h.is_empty() || h == "#/" || h == "#" || h == "#/login" {
        return;
    }
    ss_set(LOGIN_TARGET_KEY, &h);
}

/// 取走登录目标（一次性）：没有、或已被登录页自身覆盖成 `#/login` 时返回 None。
pub fn take_login_target() -> Option<String> {
    let v = ss_get(LOGIN_TARGET_KEY);
    ss_del(LOGIN_TARGET_KEY);
    v.filter(|h| !h.is_empty() && h != "#" && h != "#/" && h != "#/login")
}

// ------------------------------------------------------------ 字符串

/// 与 JS `encodeURIComponent` 等价：保留 `A-Za-z0-9 - _ . ! ~ * ' ( )`，
/// 其余字节（含 UTF-8 多字节）按 `%XX`（大写十六进制）编码。
/// 纯 Rust 实现：不依赖 wasm 绑定，单测在宿主上也能跑。
pub fn enc(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// `enc` 的逆运算（hash 里带的中文关键词要能还原）。
pub fn dec(s: &str) -> String {
    js_sys::decode_uri_component(s)
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| s.to_string())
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

/// 秒级时间戳 → `12-15 11:16`（列表里够用、不占宽）。0 / 负数显示 `—`。
pub fn fmt_stamp(ts: i64) -> String {
    if ts <= 0 {
        return "—".to_string();
    }
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!(
        "{:02}-{:02} {:02}:{:02}",
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes()
    )
}

/// 纯数字 epoch 字符串 → 毫秒时间戳（10 位秒 / 13 位毫秒）；其余返回 None。
fn parse_epoch_ms(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match t.len() {
        10 => t.parse::<i64>().ok().map(|v| v.saturating_mul(1000)),
        13 => t.parse::<i64>().ok(),
        _ => None,
    }
}

/// 公历日期换算（Howard Hinnant 的 civil_from_days）：自 1970-01-01 起的天数 → (年, 月, 日)。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

/// epoch 毫秒 + UTC 偏移（分钟，东区为正）→ `YYYY-MM-DD HH:MM`。
fn fmt_epoch_ms(ms: i64, offset_min: i64) -> String {
    let total_min = ms.div_euclid(60_000) + offset_min;
    let days = total_min.div_euclid(1440);
    let mins = total_min.rem_euclid(1440);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        y,
        m,
        d,
        mins / 60,
        mins % 60
    )
}

/// 本地时区相对 UTC 的偏移分钟数（东区为正）。非 wasm 测试环境按 UTC 处理。
fn local_offset_minutes() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        // get_timezone_offset 返回「UTC − 本地」分钟数（东区为负），取反。
        -(js_sys::Date::new_0().get_timezone_offset() as i64)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

/// RFC3339 字符串 / epoch（秒或毫秒）→ 本地时间 `YYYY-MM-DD HH:MM`；解析不了就原样返回。
pub fn fmt_when_iso(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if let Some(ms) = parse_epoch_ms(s) {
        return fmt_epoch_ms(ms, local_offset_minutes());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // 非 wasm 宿主单测环境没有 JS Date，ISO 串原样返回（与解析失败分支一致）。
        return s.to_string();
    }
    #[cfg(target_arch = "wasm32")]
    {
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
}

// ------------------------------------------------------------ 封面 / URL

/// 无封面时的占位图：内联 SVG（灰底 + ♪），避免 `<img src="">` 造成的破图图标。
pub const COVER_PLACEHOLDER: &str = "data:image/svg+xml;charset=utf-8,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'%3E%3Crect width='64' height='64' fill='%23e9e6e1'/%3E%3Ctext x='32' y='43' font-size='30' text-anchor='middle' fill='%23b0aaa2'%3E%E2%99%AA%3C/text%3E%3C/svg%3E";

pub fn cover_url(key: &str) -> String {
    if key.is_empty() {
        COVER_PLACEHOLDER.to_string()
    } else {
        format!("/api/cover/{}", enc(key))
    }
}

/// 在线图床对 Referer 敏感，统一走服务端代理。
///
/// 服务端（`tingyu-server` 的 `domain/library.rs`、`domain/collections.rs`）
/// 有些出口已经把封面拼成了 `/api/proxy/image?url=…` 或 `/api/cover/…`；
/// 这里再包一层就会变成 `/api/proxy/image?url=%2Fapi%2Fproxy%2Fimage%3F…`，
/// 服务端按主机白名单拒掉 → 400（2026-12-16 线上歌单/专辑封面全裂的根因）。
/// 已经是本机代理路径或内联 data URL 的，原样返回。
pub fn img_src(u: &str) -> String {
    if u.is_empty() {
        COVER_PLACEHOLDER.to_string()
    } else if u.starts_with("/api/proxy/image")
        || u.starts_with("/api/cover/")
        || u.starts_with("data:")
        || u.starts_with("blob:")
    {
        u.to_string()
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
        COVER_PLACEHOLDER.to_string()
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
    if !a.cover_key.is_empty() {
        cover_url(&a.cover_key)
    } else if !a.cover.is_empty() {
        img_src(&a.cover)
    } else {
        String::new()
    }
}

pub fn stream_url(id: &str) -> String {
    format!("/api/stream/{}", enc(id))
}

/// 在线虚拟曲目：没有本地文件（`path` 为空），或带 `onlineSource`。
///
/// 这类曲目不在本地磁盘上，`/api/stream/{id}` 必定 404 —— 必须走在线试听代理。
pub fn is_online_track(t: &crate::api::Track) -> bool {
    !t.online_source.trim().is_empty() || t.path.trim().is_empty()
}

/// 播放地址的唯一来源：本地曲目走 `/api/stream/{id}`，在线曲目走
/// `/api/online/preview?source=&id=`（服务端解析直链并代理，支持 Range / HEAD）。
///
/// 以前所有 `set_src` 都直接拼 `/api/stream/{id}`，在线曲目一播就是 404。
/// 播放、恢复、预取、预取回退都必须经过这个函数。
pub fn play_src(t: &crate::api::Track) -> String {
    if !is_online_track(t) {
        return stream_url(&t.id);
    }
    let src = t.online_source.trim();
    let oid = t.online_id.trim();
    // `onlineId` 为空时退回 `id`（服务端约定 id 可自带 `source:` 前缀）。
    let id = if oid.is_empty() { t.id.trim() } else { oid };
    if id.is_empty() {
        return stream_url(&t.id);
    }
    // 音频元素拿不到自定义请求头，同源播放过去只靠 `ty_token` Cookie；
    // Cookie 缺失/过期/被浏览器拦掉时，`/api/online/preview` 直接 401，
    // 用户看到的就是「在线歌曲根本播放不了」。服务端鉴权支持 `?token=`，
    // 这里把当前会话 token 一并带上（为空则保持原 URL，不加空参数）。
    let token = crate::api::token();
    online_preview_url_meta(
        src,
        id,
        t.title.trim(),
        t.artist.trim(),
        t.album.trim(),
        t.duration,
        token.as_deref(),
    )
}

/// 拼在线试听地址（纯函数便于单测）：有非空 token 才追加 `&token=`。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn online_preview_url(src: &str, id: &str, token: Option<&str>) -> String {
    let base = format!("/api/online/preview?source={}&id={}", enc(src), enc(id));
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}&token={}", enc(t)),
        None => base,
    }
}

/// 带歌名 / 歌手 / 专辑 / 时长的试听地址：服务端据此判「试听片段」并在主源
/// 失败时跨源兜底。空字段不追加，URL 保持干净。
#[allow(clippy::too_many_arguments)]
pub(crate) fn online_preview_url_meta(
    src: &str,
    id: &str,
    name: &str,
    singer: &str,
    album: &str,
    duration: i64,
    token: Option<&str>,
) -> String {
    let mut out = format!("/api/online/preview?source={}&id={}", enc(src), enc(id));
    if !name.is_empty() {
        out.push_str(&format!("&name={}", enc(name)));
    }
    if !singer.is_empty() {
        out.push_str(&format!("&singer={}", enc(singer)));
    }
    if !album.is_empty() {
        out.push_str(&format!("&album={}", enc(album)));
    }
    if duration > 0 {
        out.push_str(&format!("&duration={duration}"));
    }
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => out.push_str(&format!("&token={}", enc(t))),
        None => {}
    }
    out
}

#[cfg(test)]
mod play_src_tests {
    use super::is_online_track;

    fn track(id: &str, path: &str, online_source: &str, online_id: &str) -> crate::api::Track {
        crate::api::Track {
            id: id.to_string(),
            path: path.to_string(),
            online_source: online_source.to_string(),
            online_id: online_id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn local_track_with_path_is_not_online() {
        let t = track("abc", "/music/a.flac", "", "");
        assert!(!is_online_track(&t));
    }

    #[test]
    fn track_with_online_source_is_online() {
        let t = track("kw:1", "", "kw", "1");
        assert!(is_online_track(&t));
    }

    #[test]
    fn track_without_path_is_online() {
        let t = track("x", "", "", "");
        assert!(is_online_track(&t));
    }

    #[test]
    fn preview_url_appends_token_only_when_present() {
        let base = super::online_preview_url("kuwo", "abc/1", None);
        assert_eq!(base, "/api/online/preview?source=kuwo&id=abc%2F1");
        assert_eq!(
            super::online_preview_url("kuwo", "abc/1", Some("   ")),
            base
        );
        let with = super::online_preview_url("kuwo", "abc/1", Some("t k"));
        assert_eq!(with, format!("{base}&token=t%20k"));
    }

    #[test]
    fn preview_url_meta_carries_name_singer_duration() {
        let u = super::online_preview_url_meta(
            "wy",
            "2613724903",
            "探故知",
            "吉泽树",
            "探故知",
            332,
            Some("tk"),
        );
        assert!(u.starts_with("/api/online/preview?source=wy&id=2613724903"));
        assert!(u.contains("&name=%E6%8E%A2%E6%95%85%E7%9F%A5"));
        assert!(u.contains("&singer=%E5%90%89%E6%B3%BD%E6%A0%91"));
        assert!(u.contains("&album=%E6%8E%A2%E6%95%85%E7%9F%A5"));
        assert!(u.contains("&duration=332"));
        assert!(u.ends_with("&token=tk"));
        // 空字段不追加
        let bare = super::online_preview_url_meta("wy", "1", "", "", "", 0, None);
        assert_eq!(bare, "/api/online/preview?source=wy&id=1");
    }
}

#[cfg(test)]
mod when_iso_tests {
    use super::{fmt_epoch_ms, fmt_when_iso, parse_epoch_ms};

    #[test]
    fn epoch_seconds_and_millis_parse_to_ms() {
        assert_eq!(parse_epoch_ms("1700000000"), Some(1_700_000_000_000));
        assert_eq!(parse_epoch_ms("1700000000000"), Some(1_700_000_000_000));
        assert_eq!(parse_epoch_ms(" 1700000000 "), Some(1_700_000_000_000));
    }

    #[test]
    fn invalid_numeric_strings_are_rejected() {
        assert_eq!(parse_epoch_ms(""), None);
        assert_eq!(parse_epoch_ms("12345"), None);
        assert_eq!(parse_epoch_ms("17000000000"), None);
        assert_eq!(parse_epoch_ms("1700000000abc"), None);
        assert_eq!(parse_epoch_ms("-1700000000"), None);
    }

    #[test]
    fn epoch_ms_formats_in_utc_and_east8() {
        // 2023-11-14 22:13:20 UTC
        assert_eq!(fmt_epoch_ms(1_700_000_000_000, 0), "2023-11-14 22:13");
        assert_eq!(fmt_epoch_ms(1_700_000_000_000, 480), "2023-11-15 06:13");
        // 2026-12-18 09:20:00 UTC（用户反馈的 1797580... 一类毫秒时间戳）
        assert_eq!(fmt_epoch_ms(1_797_585_600_000, 0), "2026-12-18 09:20");
        assert_eq!(fmt_epoch_ms(1_797_585_600_000, 480), "2026-12-18 17:20");
    }

    #[test]
    fn empty_and_illegal_strings_fall_back() {
        assert_eq!(fmt_when_iso(""), "");
        assert_eq!(fmt_when_iso("not-a-date"), "not-a-date");
        assert_eq!(fmt_when_iso("12345"), "12345");
    }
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

// ------------------------------------------------------- 诊断（click 派发）

/// 让浏览器把一段文本当文件下载（t131 曲库导出用）。
///
/// 没引入 web-sys 的 `Blob`/`Url` feature：整段交给一次 JS 函数完成 —— 文本先放到
/// `window.__ty_dl_text`，函数内建 Blob、造 `a[download]`、click、再 revoke。
/// Rust 侧零 DOM 类型转换，也就不踩 `tools/verify/probe_purity_check.py` 的 handler 判据。
pub fn download_text_file(name: &str, text: &str) {
    let w = win();
    let wv: &wasm_bindgen::JsValue = w.as_ref();
    let _ = js_sys::Reflect::set(wv, &"__ty_dl_text".into(), &wasm_bindgen::JsValue::from_str(text));
    let _ = js_sys::Reflect::set(wv, &"__ty_dl_name".into(), &wasm_bindgen::JsValue::from_str(name));
    let f = js_sys::Function::new_no_args(
        "const t=window.__ty_dl_text||'';const n=window.__ty_dl_name||'export.json';\
         const b=new Blob([t],{type:'application/json'});const u=URL.createObjectURL(b);\
         const a=document.createElement('a');a.href=u;a.download=n;a.style.display='none';\
         document.body.appendChild(a);a.click();\
         setTimeout(()=>{a.remove();URL.revokeObjectURL(u);},0);",
    );
    let _ = f.call0(&wasm_bindgen::JsValue::NULL);
    // js-sys 0.3.107 的 `Reflect::delete_property` 只认 `&Object`（`get`/`set` 仍认 `&JsValue`）
    let wobj = js_sys::Object::from(wasm_bindgen::JsValue::from(w.clone()));
    let _ = js_sys::Reflect::delete_property(&wobj, &"__ty_dl_text".into());
    let _ = js_sys::Reflect::delete_property(&wobj, &"__ty_dl_name".into());
}

/// 读 `<input type="file">` 选中的第一个文件为文本（t131 曲库导入用）。
///
/// 同样不引 `File`/`FileList` feature：走 `files[0].text()` 这个返回 Promise 的现代
/// API，再用 `JsFuture` 等它。
pub async fn read_input_file_text(input: &HtmlInputElement) -> Result<String, String> {
    let files = js_sys::Reflect::get(input.as_ref(), &"files".into())
        .map_err(|_| "读不到文件列表".to_string())?;
    let file = js_sys::Reflect::get(&files, &0.into()).unwrap_or(wasm_bindgen::JsValue::UNDEFINED);
    if file.is_undefined() || file.is_null() {
        return Err("没有选择文件".to_string());
    }
    let text_fn = js_sys::Reflect::get(&file, &"text".into())
        .map_err(|_| "这个浏览器不支持读取文件".to_string())?;
    let f: js_sys::Function = text_fn
        .dyn_into()
        .map_err(|_| "这个浏览器不支持读取文件".to_string())?;
    let p = f.call0(&file).map_err(|_| "读取文件失败".to_string())?;
    let v = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(p))
        .await
        .map_err(|_| "读取文件失败".to_string())?;
    v.as_string().ok_or_else(|| "文件内容不是文本".to_string())
}

/// `YYYYMMDD`（本地时区），用于导出文件名。
pub fn today_stamp() -> String {
    let d = js_sys::Date::new_0();
    format!(
        "{:04}{:02}{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date()
    )
}

// 注意：**不要在事件处理器（尤其是 Leptos 的 `on:click` 闭包）里加「读 DOM 字符串」的
// 临时探针**。本仓 wasm-bindgen 0.2.130 + debug 构建下，t53/t65 排查期间这类探针
// （`element.tag_name()` / `element.get_attribute(..)` / `closest(..)`，即使是常量消息
// 走 `console.log` 或 `Reflect` 写数组）会让点击路径稳定 trap：
//
//   panicked at wasm-bindgen-0.2.130\src\rt\mod.rs:843:5:
//   assertion failed: old_size > 0        // 来自 __wbindgen_realloc
//   RuntimeError: unreachable ... __rust_abort
//
// 表现为「按钮点了完全没反应」（handler 被打断，不发请求、不改 aria 状态），
// 极易被误判成产品 bug。去掉探针后同一条路径 20/20 次点击全部正常。
// 需要观测点击行为时，用 CDP 的 `Network.*` / `DOM.*` / `Page.captureScreenshot`
// 或给元素加静态 `data-*` 属性，不要在 handler 内部塞探针。
