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

/// `<img>` 无法附加 Authorization 头，只靠 `ty_token` Cookie 时，一旦 Cookie 缺失
/// 或过期（localStorage 里的 Bearer 仍有效）所有封面都会 401 裂图。本机图片接口
/// 统一补上 `?token=`，与服务端 `AppState::auth` 支持的查询参数鉴权一致。
fn with_img_token(url: String) -> String {
    let local = url.starts_with("/api/cover/")
        || url.starts_with("/api/proxy/image")
        || url.starts_with("/api/online/cover");
    if !local || url.contains("token=") {
        return url;
    }
    // 单元测试跑在本机（非 wasm）时没有 localStorage，这里直接跳过 token 拼接，
    // 既避免 web_sys imported statics 在非 wasm 目标 panic，也让 URL 规则可单测。
    #[cfg(target_arch = "wasm32")]
    let token = crate::api::token();
    #[cfg(not(target_arch = "wasm32"))]
    let token: Option<String> = None;
    match token {
        Some(t) if !t.is_empty() => {
            let sep = if url.contains('?') { '&' } else { '?' };
            format!("{url}{sep}token={}", enc(&t))
        }
        _ => url,
    }
}

pub fn cover_url(key: &str) -> String {
    cover_url_size(key, COVER_LARGE)
}

/// 封面缩略图宽度档位（服务端只识别 160 / 320，其它值回落原图）。
pub const COVER_SMALL: u32 = 160;
pub const COVER_LARGE: u32 = 320;

/// 本地封面地址，带缩略图宽度。列表/队列/迷你播放条用 `COVER_SMALL`，
/// 全屏播放页、详情页、环境背景用 `COVER_LARGE`，避免每个小图都下原图。
pub fn cover_url_size(key: &str, size: u32) -> String {
    if key.is_empty() {
        COVER_PLACEHOLDER.to_string()
    } else {
        with_img_token(format!("/api/cover/{}?size={}", enc(key), size))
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
        || u.starts_with("/api/online/cover")
        || u.starts_with("data:")
        || u.starts_with("blob:")
    {
        with_img_token(u.to_string())
    } else {
        with_img_token(format!("/api/proxy/image?url={}", enc(u)))
    }
}

/// 给已有的本地封面地址补上缩略图宽度（`/api/cover/...` 才加；在线封面和
/// 已经是代理/内联的地址原样交给 `img_src`）。
pub fn img_src_size(u: &str, size: u32) -> String {
    if u.starts_with("/api/cover/") && !u.contains("size=") {
        let sep = if u.contains('?') { '&' } else { '?' };
        img_src(&format!("{u}{sep}size={size}"))
    } else {
        img_src(u)
    }
}

pub fn track_cover(t: &crate::api::Track) -> String {
    track_cover_size(t, COVER_LARGE)
}

pub fn track_cover_size(t: &crate::api::Track, size: u32) -> String {
    if !t.cover_key.is_empty() {
        cover_url_size(&t.cover_key, size)
    } else if !t.online_cover.is_empty() {
        img_src(&t.online_cover)
    } else {
        COVER_PLACEHOLDER.to_string()
    }
}

/// 曲目显示名：标题为空时退回文件路径（不显示空白行）。
/// 全站曲目表 / 紧凑表 / 队列统一走这里，避免各页各写一份回落逻辑。
pub fn track_title(t: &crate::api::Track) -> String {
    if t.title.is_empty() {
        t.path.clone()
    } else {
        t.title.clone()
    }
}

/// 曲目显示歌手：artist 为空时退回 album_artist。
pub fn track_artist(t: &crate::api::Track) -> String {
    if t.artist.is_empty() {
        t.album_artist.clone()
    } else {
        t.artist.clone()
    }
}

/// 封面 `<img>` 是否「已载完但解码失败」（404 / 裂图）。
/// 只认 `complete == true && naturalWidth <= 0`：刚切曲换了 `src` 还在路上时
/// `complete == false`，此时不能判成坏图——否则点歌后封面会先闪成占位图。
pub fn img_broken(el: &web_sys::HtmlImageElement) -> bool {
    let complete = js_sys::Reflect::get(el, &"complete".into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !complete {
        return false;
    }
    js_sys::Reflect::get(el, &"naturalWidth".into())
        .ok()
        .and_then(|v| v.as_f64())
        .map(|w| w <= 0.0)
        .unwrap_or(false)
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
    #[cfg(target_arch = "wasm32")]
    let token = crate::api::token();
    #[cfg(not(target_arch = "wasm32"))]
    let token: Option<String> = None;
    stream_url_with(id, token.as_deref())
}

/// 拼本地音频流地址（纯函数便于单测）：有非空 token 才追加 `?token=`。
///
/// `<audio>` 和 `<img>` 一样无法附加 `Authorization` 头，只能靠 Cookie；但
/// 浏览器拦截第三方 Cookie（如被 fnOS 桌面以 iframe 嵌入）或 Cookie 过期时，
/// 本地歌曲会 401 触发 error，而在线试听地址带了 `?token=` 仍能播。这里同样
/// 把当前会话 token 带在查询串里，服务端 `auth::token_from` 支持 `?token=`。
pub(crate) fn stream_url_with(id: &str, token: Option<&str>) -> String {
    let base = format!("/api/stream/{}", enc(id));
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}?token={}", enc(t)),
        None => base,
    }
}

/// 浏览器端自行解码时使用的原始文件流地址（`raw=1`，服务端不做转码）。
pub fn raw_stream_url(id: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    let token = crate::api::token();
    #[cfg(not(target_arch = "wasm32"))]
    let token: Option<String> = None;
    stream_url_raw_with(id, token.as_deref())
}

pub(crate) fn stream_url_raw_with(id: &str, token: Option<&str>) -> String {
    let base = format!("/api/stream/{}?raw=1", enc(id));
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}&token={}", enc(t)),
        None => base,
    }
}

/// 浏览器 `<audio>` 原生能播的格式（与服务端 `web_playable` 保持一致）。
pub fn web_playable_format(fmt: &str) -> bool {
    matches!(
        fmt.trim().trim_start_matches('.').to_ascii_lowercase().as_str(),
        "mp3" | "flac" | "m4a" | "mp4" | "aac" | "ogg" | "opus" | "wav"
    )
}

/// 本地曲目且格式浏览器原生不能播（ape / wma / dsf / aiff 等）：交给浏览器端
/// ffmpeg.wasm 解码，不再占用服务端转码槽位。
pub fn needs_browser_decode(t: &crate::api::Track) -> bool {
    if !is_local_track(t) {
        return false;
    }
    let fmt = t.format.trim().trim_start_matches('.');
    if fmt.is_empty() {
        return false;
    }
    !web_playable_format(fmt)
}

/// 本地曲目统一徽标文案：下载入库、扫描入库的本地文件都用同一个标签。
pub const LOCAL_BADGE: &str = "本地歌曲";

/// 本地曲目：磁盘上有真实文件（`path` 非空）。
///
/// 以 `path` 为唯一判据。下载入库后即使为了歌词/评论回填了 `onlineSource`
/// 做来源追溯，只要文件已落盘就是本地曲目：播放走 `/api/stream/{id}`，
/// 界面显示「本地歌曲」，参数面板显示本地文件参数。
pub fn is_local_track(t: &crate::api::Track) -> bool {
    !t.path.trim().is_empty()
}

/// 在线虚拟曲目：没有本地文件（`path` 为空）。
///
/// 这类曲目不在本地磁盘上，`/api/stream/{id}` 必定 404 —— 必须走在线试听代理。
pub fn is_online_track(t: &crate::api::Track) -> bool {
    !is_local_track(t)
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
    // 与服务端 `/api/online/resolve` 用同一音质档位：服务端取链记忆的 key 含 quality，
    // 两边不一致（resolve=auto、preview 缺省 128k）会二次取链，播放要再等十几秒。
    use leptos::prelude::GetUntracked as _;
    let quality = crate::state::try_store()
        .map(|s| s.settings.get_untracked().preview_quality.trim().to_string())
        .unwrap_or_default();
    online_preview_url_meta(
        src,
        id,
        t.title.trim(),
        t.artist.trim(),
        t.album.trim(),
        t.duration,
        &quality,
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
    quality: &str,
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
    if !quality.is_empty() {
        out.push_str(&format!("&quality={}", enc(quality)));
    }
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => out.push_str(&format!("&token={}", enc(t))),
        None => {}
    }
    out
}

// ------------------------------------------------------------ 替换版本映射
//
// 「搜相似 → 替换」选中的线上版本记在原曲 id 之下：下次播放同一首原曲
// （歌单/队列里仍是原曲 id）时自动换成替换版本出声。存储格式：
// `{ orig_track_id: { source, id, title, artist, album, duration, format, cover } }`。

/// 替换版本映射的 localStorage 键（`ty_user_` 前缀 → 换账号/退出登录自动清理）。
pub const TRACK_SWAP_KEY: &str = "ty_user_track_swap_v1";
/// 映射上限：超出后丢弃最早插入的一条。
pub const TRACK_SWAP_CAP: usize = 300;

#[derive(serde::Serialize, serde::Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct TrackSwap {
    pub source: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: i64,
    pub format: String,
    pub cover: String,
    /// 被替换的原曲展示信息（提示「已从《原曲 - 歌手》替换」用）。
    pub orig_title: String,
    pub orig_artist: String,
}

/// 保序的有序 map：serde_json 默认的 `Map` 是 BTreeMap（按键排序），
/// 这里用自定义 Visitor 按文档顺序收集条目，从而在同一个 JSON 对象里
/// 保住「插入先后」，用于容量淘汰最早的条目。
struct SwapOrdered(Vec<(String, TrackSwap)>);

impl<'de> serde::Deserialize<'de> for SwapOrdered {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct MapVisitor;
        impl<'de> serde::de::Visitor<'de> for MapVisitor {
            type Value = SwapOrdered;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object mapping track id to TrackSwap")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut out: Vec<(String, TrackSwap)> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    let raw = map.next_value::<serde_json::Value>()?;
                    // 单条坏条目跳过，不影响其余映射
                    let Ok(entry) = serde_json::from_value::<TrackSwap>(raw) else {
                        continue;
                    };
                    if let Some(pos) = out.iter().position(|(k, _)| k == &key) {
                        out.remove(pos);
                    }
                    out.push((key, entry));
                }
                Ok(SwapOrdered(out))
            }
        }
        deserializer.deserialize_map(MapVisitor)
    }
}

impl serde::Serialize for SwapOrdered {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// 解析映射串 → 按插入先后（最早在前）排列的条目；空串/坏 JSON/非对象均容错为空。
pub fn swap_decode(raw: &str) -> Vec<(String, TrackSwap)> {
    let s = raw.trim();
    if s.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<SwapOrdered>(s)
        .map(|o| o.0)
        .unwrap_or_default()
}

/// 编码条目（最早在前）为 JSON map 字符串，保持插入顺序。
pub fn swap_encode(entries: &[(String, TrackSwap)]) -> String {
    serde_json::to_string(&SwapOrdered(entries.to_vec())).unwrap_or_else(|_| "{}".to_string())
}

/// 纯字符串查表：缺键/坏 JSON 返回 None。
pub fn swap_map_get(raw: &str, orig_id: &str) -> Option<TrackSwap> {
    if orig_id.trim().is_empty() {
        return None;
    }
    swap_decode(raw)
        .into_iter()
        .find(|(k, _)| k == orig_id)
        .map(|(_, v)| v)
}

/// 纯字符串写入：同一个 orig_id 再次写入视为最新插入（移到末尾）；
/// 超过 `cap` 条时丢弃最早插入的条目。
pub fn swap_map_put(raw: &str, orig_id: &str, repl: &TrackSwap, cap: usize) -> String {
    let mut entries = swap_decode(raw);
    if orig_id.trim().is_empty() {
        return swap_encode(&entries);
    }
    entries.retain(|(k, _)| k != orig_id);
    entries.push((orig_id.to_string(), repl.clone()));
    if cap > 0 {
        while entries.len() > cap {
            entries.remove(0);
        }
    }
    swap_encode(&entries)
}

/// 纯字符串删除：删掉指定原曲 id 的映射。
pub fn swap_map_remove(raw: &str, orig_id: &str) -> String {
    let mut entries = swap_decode(raw);
    entries.retain(|(k, _)| k != orig_id);
    swap_encode(&entries)
}

/// 替换映射的身份键：在线曲目按「规范源短码:在线 id」归一，本地/缺字段回落到 t.id。
/// 这样从「搜相似」播放的 `online:wy:123` 与从歌单/曲库进入的 fnOS guid
/// 只要指向同一在线曲目，就命中同一条映射。
pub fn swap_key(t: &crate::api::Track) -> String {
    let src = crate::source::canonical_key(&t.online_source);
    let oid = t.online_id.trim();
    if !src.is_empty() && !oid.is_empty() {
        format!("{src}:{oid}")
    } else {
        t.id.trim().to_string()
    }
}

/// 查找候选键（按优先级、去重）：新身份键 → 旧 `online:source:id` 键 → t.id。
/// 后两者兼容 t3 及更早写入的数据（当时按原曲 id 存档）。
pub fn swap_lookup_keys(t: &crate::api::Track) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push = |k: String| {
        let k = k.trim().to_string();
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };
    let raw_src = t.online_source.trim().to_ascii_lowercase();
    let src = crate::source::canonical_key(&t.online_source);
    let oid = t.online_id.trim();
    if !src.is_empty() && !oid.is_empty() {
        push(format!("{src}:{oid}"));
        push(format!("online:{src}:{oid}"));
        if !raw_src.is_empty() && raw_src != src {
            push(format!("online:{raw_src}:{oid}"));
        }
    }
    push(t.id.clone());
    keys
}

/// 纯字符串查表（曲目版）：先按在线身份键查，再兼容旧键。
pub fn swap_lookup_track_in(raw: &str, t: &crate::api::Track) -> Option<TrackSwap> {
    for key in swap_lookup_keys(t) {
        if let Some(s) = swap_map_get(raw, &key) {
            return Some(s);
        }
    }
    None
}

/// 查当前曲目命中的替换版本（用于展示「已从《原曲》替换」与恢复原曲）。
pub fn swap_lookup_track(t: &crate::api::Track) -> Option<TrackSwap> {
    let raw = ls_get(TRACK_SWAP_KEY)?;
    swap_lookup_track_in(&raw, t)
}

/// 按在线身份（source + id）查替换版本：下载在线歌单/单曲时，用户换过源的歌
/// 应该下替换后的那一版，而不是原曲。键的生成规则与 [`swap_lookup_keys`] 一致。
pub fn swap_lookup_online(source: &str, id: &str) -> Option<TrackSwap> {
    let raw = ls_get(TRACK_SWAP_KEY)?;
    swap_lookup_online_in(&raw, source, id)
}

/// 纯字符串版本（便于单测）：按在线身份查替换版本。
pub fn swap_lookup_online_in(raw: &str, source: &str, id: &str) -> Option<TrackSwap> {
    let oid = id.trim();
    let src = crate::source::canonical_key(source);
    if src.is_empty() || oid.is_empty() {
        return None;
    }
    let mut keys = vec![format!("{src}:{oid}"), format!("online:{src}:{oid}")];
    let raw_src = source.trim().to_ascii_lowercase();
    if !raw_src.is_empty() && raw_src != src {
        keys.push(format!("online:{raw_src}:{oid}"));
    }
    // 兼容旧版按原曲 id 本身存档的映射。
    keys.push(oid.to_string());
    keys.iter().find_map(|k| swap_map_get(raw, k))
}

fn swap_entry_for_repl(
    repl: &crate::api::Track,
    orig_title: &str,
    orig_artist: &str,
) -> Option<TrackSwap> {
    let src = repl.online_source.trim();
    let oid = repl.online_id.trim();
    if !is_online_track(repl) || src.is_empty() || oid.is_empty() {
        return None;
    }
    Some(TrackSwap {
        source: src.to_string(),
        id: oid.to_string(),
        title: repl.title.clone(),
        artist: repl.artist.clone(),
        album: repl.album.clone(),
        duration: repl.duration,
        format: repl.format.clone(),
        cover: repl.online_cover.clone(),
        orig_title: orig_title.to_string(),
        orig_artist: orig_artist.to_string(),
    })
}

/// 纯字符串保存（曲目版）：按 `swap_key(orig)` 写入，记录原曲 title/artist，
/// 并清理同一首曲目的旧键（旧 id 键 / 旧 `online:source:id` 键）。
/// 未通过校验（orig 身份为空 / repl 非线上曲目或缺 online_source/id）返回 None。
pub fn swap_save_track_in(
    raw: &str,
    orig: &crate::api::Track,
    repl: &crate::api::Track,
    cap: usize,
) -> Option<String> {
    let key = swap_key(orig);
    if key.is_empty() {
        return None;
    }
    // 同一原曲再替换一次：沿用旧映射里记下的原曲名/歌手，避免把已替换的展示名当原曲。
    let old = swap_map_get(raw, &key);
    let prev_title = old
        .as_ref()
        .map(|s| s.orig_title.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let prev_artist = old
        .as_ref()
        .map(|s| s.orig_artist.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let orig_title = prev_title.unwrap_or_else(|| orig.title.clone());
    let orig_artist = prev_artist.unwrap_or_else(|| orig.artist.clone());
    let entry = swap_entry_for_repl(repl, &orig_title, &orig_artist)?;
    let mut next = swap_map_put(raw, &key, &entry, cap);
    for k in swap_lookup_keys(orig) {
        if k != key {
            next = swap_map_remove(&next, &k);
        }
    }
    Some(next)
}

/// 记住「原曲身份 → 替换版本」。orig 应传队列里的**原始曲目**（不要先 swap_apply）。
pub fn swap_save_track(orig: &crate::api::Track, repl: &crate::api::Track) -> bool {
    let raw = ls_get(TRACK_SWAP_KEY).unwrap_or_default();
    let Some(next) = swap_save_track_in(&raw, orig, repl, TRACK_SWAP_CAP) else {
        return false;
    };
    ls_set(TRACK_SWAP_KEY, &next);
    match ls_get(TRACK_SWAP_KEY) {
        Some(saved) => saved == next,
        None => false,
    }
}

/// 纯字符串删除（曲目版）：同时清掉该曲目的新身份键与所有旧兼容键。
pub fn swap_forget_track_in(raw: &str, t: &crate::api::Track) -> String {
    let keys = swap_lookup_keys(t);
    let mut entries = swap_decode(raw);
    entries.retain(|(k, _)| !keys.iter().any(|x| x == k));
    swap_encode(&entries)
}

/// 「恢复原曲」：忘掉当前曲目的替换映射（新键 + 旧兼容键都删）。
/// 传队列里的原始曲目（`Store::current_raw()`）。
pub fn swap_forget_track(t: &crate::api::Track) {
    let Some(raw) = ls_get(TRACK_SWAP_KEY) else {
        return;
    };
    let next = swap_forget_track_in(&raw, t);
    if swap_decode(&next).is_empty() {
        ls_del(TRACK_SWAP_KEY);
    } else {
        ls_set(TRACK_SWAP_KEY, &next);
    }
}

/// 记住「原曲 id → 替换版本」。仅当 repl 是线上曲目且 online_source/online_id 非空时保存。
pub fn swap_save(orig_id: &str, repl: &crate::api::Track) -> bool {
    let orig = orig_id.trim();
    if orig.is_empty() {
        return false;
    }
    let src = repl.online_source.trim();
    let oid = repl.online_id.trim();
    if !is_online_track(repl) || src.is_empty() || oid.is_empty() {
        return false;
    }
    let entry = TrackSwap {
        source: src.to_string(),
        id: oid.to_string(),
        title: repl.title.clone(),
        artist: repl.artist.clone(),
        album: repl.album.clone(),
        duration: repl.duration,
        format: repl.format.clone(),
        cover: repl.online_cover.clone(),
        orig_title: String::new(),
        orig_artist: String::new(),
    };
    let raw = ls_get(TRACK_SWAP_KEY).unwrap_or_default();
    let next = swap_map_put(&raw, orig, &entry, TRACK_SWAP_CAP);
    ls_set(TRACK_SWAP_KEY, &next);
    match ls_get(TRACK_SWAP_KEY) {
        Some(saved) => saved == next,
        None => false,
    }
}

/// 查询原曲 id 对应的替换版本（缺键/坏 JSON 返回 None）。
pub fn swap_lookup(orig_id: &str) -> Option<TrackSwap> {
    let key = orig_id.trim();
    if key.is_empty() {
        return None;
    }
    let raw = ls_get(TRACK_SWAP_KEY)?;
    swap_map_get(&raw, key)
}

/// 把替换版本字段写进曲目（纯函数部分，便于 native 单测）：
/// 覆盖在线播放字段与展示元数据，**`t.id` 保持原值**（队列身份/歌词 key 稳定）。
fn swap_apply_fields(t: &mut crate::api::Track, s: &TrackSwap) {
    t.online_source = s.source.clone();
    t.online_id = s.id.clone();
    t.title = s.title.clone();
    t.artist = s.artist.clone();
    t.album = s.album.clone();
    t.duration = s.duration;
    t.format = s.format.clone();
    t.online_cover = s.cover.clone();
}

/// 对一棵线上曲目应用已记住的替换版本；本地曲目或未命中时不动。幂等。
pub fn swap_apply(t: &mut crate::api::Track) {
    if !is_online_track(t) {
        return;
    }
    if let Some(s) = swap_lookup_track(t) {
        swap_apply_fields(t, &s);
    }
}

/// 忘掉原曲 id 的替换映射。
pub fn swap_forget(orig_id: &str) {
    let key = orig_id.trim();
    if key.is_empty() {
        return;
    }
    let Some(raw) = ls_get(TRACK_SWAP_KEY) else { return };
    let next = swap_map_remove(&raw, key);
    if swap_decode(&next).is_empty() {
        ls_del(TRACK_SWAP_KEY);
    } else {
        ls_set(TRACK_SWAP_KEY, &next);
    }
}

#[cfg(test)]
mod swap_tests {
    use super::*;
    use crate::api::Track;

    fn entry(id: &str, title: &str) -> TrackSwap {
        TrackSwap {
            source: "kw".to_string(),
            id: id.to_string(),
            title: title.to_string(),
            artist: "换版歌手".to_string(),
            album: "换版专辑".to_string(),
            duration: 240,
            format: "mp3".to_string(),
            cover: "https://example.test/c.jpg".to_string(),
            orig_title: "原曲".to_string(),
            orig_artist: "原唱".to_string(),
        }
    }

    fn online_track(id: &str, source: &str, online_id: &str, title: &str) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "原唱".to_string(),
            online_source: source.to_string(),
            online_id: online_id.to_string(),
            ..Default::default()
        }
    }

    fn repl_track(source: &str, online_id: &str, title: &str) -> Track {
        Track {
            id: format!("online:{source}:{online_id}"),
            title: title.to_string(),
            artist: "换版歌手".to_string(),
            album: "换版专辑".to_string(),
            duration: 240,
            format: "mp3".to_string(),
            online_source: source.to_string(),
            online_id: online_id.to_string(),
            online_cover: "https://example.test/c.jpg".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn swap_key_normalizes_online_identity() {
        let a = online_track("on-guid", "netease", "123", "原曲");
        let b = online_track("online:wy:123", "wy", "123", "原曲");
        let c = online_track("x", "WY", "123", "原曲");
        assert_eq!(swap_key(&a), "wy:123");
        assert_eq!(swap_key(&b), "wy:123");
        assert_eq!(swap_key(&c), "wy:123");
        // 本地曲目没有在线身份 → 回落 t.id
        let local = Track {
            id: "local-1".to_string(),
            path: "/music/a.flac".to_string(),
            ..Default::default()
        };
        assert_eq!(swap_key(&local), "local-1");
    }

    #[test]
    fn online_lookup_matches_saved_swap_for_download() {
        let orig = online_track("online:wy:123", "wy", "123", "原曲");
        let repl = repl_track("kw", "200", "换版");
        let raw = swap_save_track_in("", &orig, &repl, TRACK_SWAP_CAP).expect("应保存成功");
        let hit = swap_lookup_online_in(&raw, "netease", "123").expect("下载入口应命中");
        assert_eq!(hit.source, "kw");
        assert_eq!(hit.id, "200");
        assert!(swap_lookup_online_in(&raw, "wy", "999").is_none());
    }

    #[test]
    fn playlist_guid_track_hits_mapping_saved_from_search_track() {
        // 搜相似入口：id=online:wy:123，online_source=netease
        let orig_search = online_track("online:netease:123", "netease", "123", "原曲");
        let repl = repl_track("kw", "200", "换版");
        let raw = swap_save_track_in(
            "",
            &orig_search,
            &repl,
            TRACK_SWAP_CAP,
        )
        .expect("应保存成功");
        // 歌单/曲库入口：id 是 fnOS guid，但 online_source/id 指向同一首
        let from_playlist = online_track("on-guid-abc", "wy", "123", "原曲");
        let hit = swap_lookup_track_in(&raw, &from_playlist).expect("歌单入口应命中");
        assert_eq!(hit.source, "kw");
        assert_eq!(hit.id, "200");
        assert_eq!(hit.orig_title, "原曲");
        assert_eq!(hit.orig_artist, "原唱");
        // 旧 `online:source:id` 键已清理，只留新身份键
        let keys: Vec<String> = swap_decode(&raw).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["wy:123"]);
        // 应用替换后 id 保持歌单 guid 不变
        let mut applied = from_playlist.clone();
        swap_apply_fields(&mut applied, &hit);
        assert_eq!(applied.id, "on-guid-abc");
        assert_eq!(applied.online_source, "kw");
        assert_eq!(applied.online_id, "200");
        assert_eq!(applied.title, "换版");
    }

    #[test]
    fn legacy_keys_still_work() {
        // 旧数据：按 t3 的曲目 id 存
        let legacy_id = "online:wy:123";
        let raw_legacy_id = swap_map_put(
            "",
            legacy_id,
            &entry("200", "换版"),
            TRACK_SWAP_CAP,
        );
        let search_track = online_track("online:wy:123", "wy", "123", "原曲");
        assert!(swap_lookup_track_in(&raw_legacy_id, &search_track).is_some());
        // 歌单 guid 条目
        let raw_guid = swap_map_put("", "on-guid-1", &entry("200", "换版"), TRACK_SWAP_CAP);
        let playlist_track = online_track("on-guid-1", "wy", "123", "原曲");
        assert!(swap_lookup_track_in(&raw_guid, &playlist_track).is_some());
        // 旧数据按 `online:wy:123` 存，歌单 guid 进口也能靠在线身份兼容命中
        let raw_online_key = swap_map_put(
            "",
            "online:wy:123",
            &entry("200", "换版"),
            TRACK_SWAP_CAP,
        );
        assert!(swap_lookup_track_in(&raw_online_key, &playlist_track).is_some());
    }

    #[test]
    fn save_track_preserves_orig_fields_and_replaces_cleanly() {
        let mut orig = online_track("on-guid-2", "netease", "123", "晴天");
        orig.artist = "周杰伦".to_string();
        let repl1 = repl_track("kw", "200", "晴天 翻唱");
        let raw = swap_save_track_in("", &orig, &repl1, TRACK_SWAP_CAP).unwrap();
        let hit = swap_lookup_track_in(&raw, &orig).unwrap();
        assert_eq!(hit.orig_title, "晴天");
        assert_eq!(hit.orig_artist, "周杰伦");
        // 再替换一次（即使调用方误传了已替换的曲目字段，旧 orig 字段仍保留）
        let repl2 = repl_track("tx", "300", "晴天 另一版");
        let raw2 = swap_save_track_in(&raw, &orig, &repl2, TRACK_SWAP_CAP).unwrap();
        let hit2 = swap_lookup_track_in(&raw2, &orig).unwrap();
        assert_eq!(hit2.source, "tx");
        assert_eq!(hit2.id, "300");
        assert_eq!(hit2.orig_title, "晴天");
        assert_eq!(hit2.orig_artist, "周杰伦");
        assert_eq!(swap_decode(&raw2).len(), 1);
    }

    #[test]
    fn save_rejects_invalid_replacement_and_empty_orig() {
        let orig = online_track("on-guid-3", "wy", "123", "原曲");
        let local_repl = Track {
            id: "local".to_string(),
            path: "/a.flac".to_string(),
            title: "本地".to_string(),
            ..Default::default()
        };
        assert!(swap_save_track_in("", &orig, &local_repl, TRACK_SWAP_CAP).is_none());
        let mut empty_orig = orig.clone();
        empty_orig.online_source = String::new();
        empty_orig.online_id = String::new();
        empty_orig.id = String::new();
        let repl = repl_track("kw", "200", "换版");
        assert!(swap_save_track_in("", &empty_orig, &repl, TRACK_SWAP_CAP).is_none());
    }

    #[test]
    fn forget_track_removes_new_and_legacy_keys() {
        let orig = online_track("on-guid-4", "wy", "123", "原曲");
        let repl = repl_track("kw", "200", "换版");
        let raw = swap_save_track_in("", &orig, &repl, TRACK_SWAP_CAP).unwrap();
        let raw = swap_map_put(&raw, "on-guid-4", &entry("200", "换版"), TRACK_SWAP_CAP);
        let raw = swap_map_put(&raw, "online:wy:123", &entry("200", "换版"), TRACK_SWAP_CAP);
        let raw = swap_map_put(&raw, "other", &entry("999", "别的"), TRACK_SWAP_CAP);
        let after = swap_forget_track_in(&raw, &orig);
        assert!(swap_lookup_track_in(&after, &orig).is_none());
        assert!(swap_map_get(&after, "other").is_some());
        let keys: Vec<String> = swap_decode(&after).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["other"]);
    }

    #[test]
    fn encode_decode_roundtrip_keeps_order() {
        let entries = vec![
            ("orig-b".to_string(), entry("rb", "B")),
            ("orig-a".to_string(), entry("ra", "A")),
        ];
        let raw = swap_encode(&entries);
        let back = swap_decode(&raw);
        assert_eq!(back, entries);
        assert_eq!(swap_map_get(&raw, "orig-b"), Some(entry("rb", "B")));
        assert_eq!(swap_map_get(&raw, "orig-a"), Some(entry("ra", "A")));
    }

    #[test]
    fn missing_key_returns_none() {
        let raw = swap_map_put("", "orig-a", &entry("ra", "A"), TRACK_SWAP_CAP);
        assert_eq!(swap_map_get(&raw, "nope"), None);
        assert_eq!(swap_map_get("{}", "orig-a"), None);
        assert_eq!(swap_map_get("", "orig-a"), None);
    }

    #[test]
    fn bad_json_is_tolerated() {
        assert!(swap_decode("not-json").is_empty());
        assert!(swap_decode("[1,2,3]").is_empty());
        assert!(swap_decode(" ").is_empty());
        assert_eq!(swap_map_get("{", "orig-a"), None);
        // 坏数据之后再写入能恢复
        let repaired = swap_map_put("{broken", "orig-a", &entry("ra", "A"), TRACK_SWAP_CAP);
        assert_eq!(swap_map_get(&repaired, "orig-a"), Some(entry("ra", "A")));
        // 单条坏条目被跳过，其余保留
        let mixed = r#"{"bad":123,"orig-a":{"source":"kw","id":"ra","title":"A","artist":"","album":"","duration":10,"format":"mp3","cover":""}}"#;
        let got = swap_decode(mixed);
        assert_eq!(got.len(), 1);
        assert_eq!(swap_map_get(mixed, "orig-a").unwrap().id, "ra");
        // 缺字段的条目按默认值补齐，不拖垮整张表
        let partial = r#"{"orig-p":{"source":"wy","id":"rp"}}"#;
        let p = swap_map_get(partial, "orig-p").unwrap();
        assert_eq!(p.source, "wy");
        assert_eq!(p.id, "rp");
        assert_eq!(p.title, "");
    }

    #[test]
    fn cap_evicts_oldest_insert() {
        let mut raw = String::new();
        for (i, key) in ["k1", "k2", "k3"].iter().enumerate() {
            raw = swap_map_put(&raw, key, &entry(&format!("r{i}"), key), 3);
        }
        // 再次写入 k1：视为最新插入，k2 变成最早
        raw = swap_map_put(&raw, "k1", &entry("r9", "k1"), 3);
        raw = swap_map_put(&raw, "k4", &entry("r4", "k4"), 3);
        assert!(swap_map_get(&raw, "k2").is_none(), "最早插入的 k2 应被淘汰");
        assert!(swap_map_get(&raw, "k1").is_some(), "刷新过的 k1 应保留");
        assert!(swap_map_get(&raw, "k3").is_some());
        assert!(swap_map_get(&raw, "k4").is_some());
        let keys: Vec<String> = swap_decode(&raw).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["k3", "k1", "k4"]);
    }

    #[test]
    fn remove_drops_entry() {
        let mut raw = swap_map_put("", "orig-a", &entry("ra", "A"), TRACK_SWAP_CAP);
        raw = swap_map_put(&raw, "orig-b", &entry("rb", "B"), TRACK_SWAP_CAP);
        let after = swap_map_remove(&raw, "orig-a");
        assert!(swap_map_get(&after, "orig-a").is_none());
        assert!(swap_map_get(&after, "orig-b").is_some());
    }

    #[test]
    fn apply_fields_keeps_original_id_and_is_idempotent() {
        let mut t = Track {
            id: "orig-1".to_string(),
            title: "原曲".to_string(),
            artist: "原唱".to_string(),
            album: "原专辑".to_string(),
            duration: 200,
            format: "flac".to_string(),
            online_source: "wy".to_string(),
            online_id: "100".to_string(),
            online_cover: "https://example.test/old.jpg".to_string(),
            ..Default::default()
        };
        let s = entry("200", "换版");
        swap_apply_fields(&mut t, &s);
        assert_eq!(t.id, "orig-1", "队列身份/歌词 key 必须保持原曲 id");
        assert_eq!(t.online_source, "kw");
        assert_eq!(t.online_id, "200");
        assert_eq!(t.title, "换版");
        assert_eq!(t.artist, "换版歌手");
        assert_eq!(t.album, "换版专辑");
        assert_eq!(t.duration, 240);
        assert_eq!(t.format, "mp3");
        assert_eq!(t.online_cover, "https://example.test/c.jpg");
        let once = t.clone();
        swap_apply_fields(&mut t, &s);
        assert_eq!(t, once, "幂等");
    }
}

#[cfg(test)]
mod play_src_tests {
    use super::{is_local_track, is_online_track};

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
    fn local_track_with_backfilled_online_source_is_local() {
        // 下载入库后回填在线来源做追溯：文件在磁盘上，仍按本地曲目处理。
        let t = track("abc", "/music/a.flac", "kw", "1");
        assert!(is_local_track(&t));
        assert!(!is_online_track(&t));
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
    fn stream_url_appends_token_only_when_present() {
        let base = super::stream_url_with("abc/1", None);
        assert_eq!(base, "/api/stream/abc%2F1");
        assert_eq!(super::stream_url_with("abc/1", Some("   ")), base);
        let with = super::stream_url_with("abc/1", Some("t k"));
        assert_eq!(with, "/api/stream/abc%2F1?token=t%20k");
    }

    #[test]
    fn raw_stream_url_adds_raw_flag_and_token() {
        assert_eq!(super::stream_url_raw_with("abc/1", None), "/api/stream/abc%2F1?raw=1");
        assert_eq!(
            super::stream_url_raw_with("abc/1", Some("t k")),
            "/api/stream/abc%2F1?raw=1&token=t%20k"
        );
    }

    #[test]
    fn browser_decode_only_for_non_web_local_formats() {
        assert!(super::web_playable_format("MP3"));
        assert!(super::web_playable_format(".flac"));
        assert!(!super::web_playable_format("ape"));
        let mut t = crate::api::Track::default();
        t.format = "mp3".into();
        t.path = "/music/a.mp3".into();
        assert!(!super::needs_browser_decode(&t));
        t.format = "wma".into();
        assert!(super::needs_browser_decode(&t));
        t.path.clear();
        assert!(!super::needs_browser_decode(&t), "在线曲目走在线试听，不本地解码");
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
            "auto",
            Some("tk"),
        );
        assert!(u.starts_with("/api/online/preview?source=wy&id=2613724903"));
        assert!(u.contains("&name=%E6%8E%A2%E6%95%85%E7%9F%A5"));
        assert!(u.contains("&singer=%E5%90%89%E6%B3%BD%E6%A0%91"));
        assert!(u.contains("&album=%E6%8E%A2%E6%95%85%E7%9F%A5"));
        assert!(u.contains("&duration=332"));
        assert!(u.contains("&quality=auto"));
        assert!(u.ends_with("&token=tk"));
        // 空字段不追加
        let bare = super::online_preview_url_meta("wy", "1", "", "", "", 0, "", None);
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

#[cfg(test)]
mod cover_size_tests {
    use super::*;

    #[test]
    fn cover_url_size_adds_size_and_defaults_to_large() {
        assert_eq!(
            cover_url_size("v3abc", COVER_SMALL),
            "/api/cover/v3abc?size=160"
        );
        assert_eq!(cover_url("v3abc"), "/api/cover/v3abc?size=320");
        assert_eq!(cover_url_size("", COVER_SMALL), COVER_PLACEHOLDER);
    }

    #[test]
    fn img_src_size_only_sizes_local_covers() {
        assert_eq!(
            img_src_size("/api/cover/v3abc", COVER_SMALL),
            "/api/cover/v3abc?size=160"
        );
        assert_eq!(
            img_src_size("/api/cover/v3abc?size=320", COVER_SMALL),
            "/api/cover/v3abc?size=320"
        );
        assert_eq!(img_src_size("", COVER_SMALL), COVER_PLACEHOLDER);
        let remote = img_src_size("https://p1.music.126.net/a.jpg", COVER_SMALL);
        assert!(remote.starts_with("/api/proxy/image?url="), "{remote}");
        assert!(!remote.contains("size="), "{remote}");
    }
}
