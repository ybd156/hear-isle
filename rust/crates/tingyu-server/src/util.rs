//! 与 Go 版逐字对齐的小工具：时间、随机串、分页参数、MIME、文件名清洗。
//!
//! 这些函数看起来琐碎，但每一个都直接体现在对外契约里（分页的默认值、
//! `Content-Disposition` 里的文件名、`/api/proxy/image?url=` 的转义方式），
//! 所以都按 Go 的语义写，不按「更合理」的写法改。

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Go `randomHex(n)`：取 n 个随机字节，回 2n 个小写 hex 字符。
pub fn random_hex(n: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Go `pageParams`：`limit` 取值 (0,5000]，`offset` 取 >=0；非法值落回默认。
/// 返回 `(limit, offset)`。
pub fn page_params(q: &HashMap<String, String>, def_limit: usize) -> (usize, usize) {
    let mut limit = def_limit;
    let mut offset = 0usize;
    if let Some(v) = q.get("limit").and_then(|s| s.trim().parse::<i64>().ok()) {
        if v > 0 && v <= 5000 {
            limit = v as usize;
        }
    }
    if let Some(v) = q.get("offset").and_then(|s| s.trim().parse::<i64>().ok()) {
        if v >= 0 {
            offset = v as usize;
        }
    }
    (limit, offset)
}

/// Go `pageParams` 的变体：FNOS 用 1 基页码 + `size=-1` 表示全量。
pub fn page_params_1based(q: &HashMap<String, String>, def_size: usize) -> (usize, usize) {
    let page = q
        .get("page")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(1) as usize;
    let size = q
        .get("size")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|v| *v != 0)
        .unwrap_or(def_size as i64);
    let limit = if size < 0 { usize::MAX } else { size as usize };
    let offset = (page - 1).saturating_mul(limit.min(usize::MAX / 2));
    (limit, offset)
}

pub fn q_get<'a>(q: &'a HashMap<String, String>, key: &str) -> &'a str {
    q.get(key).map(|s| s.as_str()).unwrap_or("")
}

pub fn q_trim(q: &HashMap<String, String>, key: &str) -> String {
    q_get(q, key).trim().to_string()
}

pub fn q_int(q: &HashMap<String, String>, key: &str, def: i32) -> i32 {
    q_get(q, key)
        .trim()
        .parse::<i32>()
        .unwrap_or(def)
}

pub fn q_flag(q: &HashMap<String, String>, key: &str) -> bool {
    let v = q_get(q, key).trim();
    v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
}

pub fn first_non_empty<'a>(vals: &[&'a str]) -> &'a str {
    for v in vals {
        if !v.trim().is_empty() {
            return v;
        }
    }
    ""
}

/// Go `url.QueryEscape`：空格变 `+`，其余按 RFC 3986 百分号编码。
pub fn q_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Go `url.PathEscape`（路径段用，空格变 `%20`）。
pub fn p_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Go `sanitizeFilename`：引号与反斜杠直接删，斜杠换连字符，换行删掉。
pub fn sanitize_filename(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '"' && *c != '\\' && *c != '\n' && *c != '\r')
        .map(|c| if c == '/' { '-' } else { c })
        .collect()
}

/// Go `mimeForExt`。
///
/// 除了音频，还认封面/图片后缀 —— `/api/cover`、fnos 静态封面、Subsonic 的
/// `contentType` 都从这张表出，缺 `image/*` 时调用方只能硬编码 `image/jpeg`，
/// 实测就会出现「PNG 字节 + image/jpeg 响应头」把客户端解码搞坏。
pub fn mime_for_ext(ext: &str) -> &'static str {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    match e.as_str() {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "mp4" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// 按魔数认图片格式。
///
/// 为什么不能只信扩展名：在线源返回的封面常没有后缀，或者后缀与实际字节不符
/// （网易云 `cover` 实测是 PNG 字节却按 jpeg 回），而 `Content-Type` 又常常是
/// `application/octet-stream`。这里只手写几条魔数，不引新依赖。
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    // WEBP: "RIFF" + 4 字节长度 + "WEBP"
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    // BMP: "BM"
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    // AVIF: box 版本里第 4..8 字节是 "ftyp"，品牌 avif/avis
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis") {
        return Some("image/avif");
    }
    None
}

/// 封面响应用的 `Content-Type`：先按魔数认字节，再按扩展名推断，最后兜底
/// `image/jpeg`（与原行为兼容）。
///
/// 上游的 `Content-Type` 在这一层拿不到 —— `OnlineBackend::cover` 只回 `Vec<u8>`
/// （HTTP 头在 core 里就被丢掉了），所以用魔数替代它作为最可信的信号：网易/QQ
/// 这些源经常回 `application/octet-stream` 或干脆不给，靠头反而更不可靠。
pub fn mime_for_cover(bytes: &[u8]) -> &'static str {
    if let Some(m) = sniff_image_mime(bytes) {
        return m;
    }
    let by_ext = mime_for_ext(tingyu_core::media::cover::sniff_ext(bytes));
    if by_ext.starts_with("image/") {
        by_ext
    } else {
        "image/jpeg"
    }
}

pub fn ext_of(path: &str) -> String {
    match path.rsplit_once('.') {
        Some((_, e)) if !e.contains('/') && !e.contains('\\') => format!(".{e}"),
        _ => String::new(),
    }
}

pub fn file_name_of(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

pub fn dir_name_of(path: &str) -> String {
    match path.trim_end_matches(['/', '\\']).rsplit_once(['/', '\\']) {
        Some((d, _)) => d.to_string(),
        None => String::new(),
    }
}

/// RFC3339（秒精度，UTC），Go `time.RFC3339` 在零值以外的场景用这个。
pub fn rfc3339(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// 人读字节数，Go `HumanBytes` 的等价物。
pub fn human_bytes(n: i64) -> String {
    let neg = n < 0;
    let mut v = n.unsigned_abs() as f64;
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut i = 0;
    while v >= 1024.0 && i + 1 < units.len() {
        v /= 1024.0;
        i += 1;
    }
    let s = if i == 0 {
        format!("{}{}", v as i64, units[i])
    } else if v >= 100.0 {
        format!("{:.0}{}", v, units[i])
    } else if v >= 10.0 {
        format!("{:.1}{}", v, units[i])
    } else {
        format!("{:.2}{}", v, units[i])
    };
    if neg {
        format!("-{s}")
    } else {
        s
    }
}

/// Unix 秒 → (年,月,日,时,分,秒)，UTC。不引 chrono，只做这一件事。
pub fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = ((rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32);
    // Howard Hinnant 的 civil_from_days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, h, mi, s)
}

/// `YYYYMMDD-HHMMSS`（本地时区无关，用 UTC），备份文件名用。
pub fn stamp_compact(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// `YYYY-MM-DD`（上传目录名用）。
pub fn date_dir(secs: i64) -> String {
    let (y, mo, d, _, _, _) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// HTML 转义（分享页）。
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// 归一化子路径：统一分隔符、去掉首尾分隔符、丢掉 `.` 与 `..` 段。
/// 返回 `None` 表示路径非法（含 `..` 越界尝试）。
pub fn normalize_sub(sub: &str) -> Option<String> {
    let raw = sub.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        if seg.contains('\0') {
            return None;
        }
        parts.push(seg);
    }
    Some(parts.join("/"))
}

/// `root` + 归一化后的 `sub`，用平台分隔符拼。
pub fn join_under(root: &str, sub: &str) -> std::path::PathBuf {
    let mut p = std::path::PathBuf::from(root);
    for seg in sub.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        p.push(seg);
    }
    p
}

/// 词法归一化（不碰磁盘）：统一分隔符、折叠 `.`/`..`、去尾分隔符。
pub fn clean_path(p: &str) -> String {
    let raw = p.replace('\\', "/");
    let abs = raw.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() {
                    parts.pop();
                }
            }
            s => parts.push(s),
        }
    }
    let body = parts.join("/");
    if abs {
        format!("/{body}")
    } else {
        body
    }
}

/// `p` 是否等于 `root` 或位于其下（词法比较，大小写不敏感以兼容 Windows）。
pub fn within(p: &str, root: &str) -> bool {
    let p = clean_path(p).to_lowercase();
    let root = clean_path(root).to_lowercase();
    if root.is_empty() {
        return false;
    }
    p == root || p.starts_with(&format!("{}/", root.trim_end_matches('/')))
}

/// 是否在任一 root 内。
pub fn within_any(roots: &[String], p: &str) -> bool {
    roots.iter().any(|r| within(p, r))
}

/// 日志与分享链接里的凭据打码：`token=` / `stoken=` / `password=` / `pw=` 等。
pub fn redact_query(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = raw
        .split('&')
        .map(|kv| {
            let key = kv.split('=').next().unwrap_or(kv);
            match key.to_ascii_lowercase().as_str() {
                "token" | "stoken" | "password" | "pw" | "authx" | "p" => format!("{key}=***"),
                _ => kv.to_string(),
            }
        })
        .collect();
    format!("?{}", parts.join("&"))
}

/// 可选整数参数：没给或解析失败返回 None。
pub fn q_int_opt(q: &HashMap<String, String>, key: &str) -> Option<i32> {
    q_trim(q, key).parse::<i32>().ok()
}
/// 取查询参数，空值时用默认值。
pub fn q_str(q: &HashMap<String, String>, key: &str, def: &str) -> String {
    let v = q_trim(q, key);
    if v.is_empty() {
        def.to_string()
    } else {
        v
    }
}
/// 按顺序取第一个非空查询参数。
pub fn q_first(q: &HashMap<String, String>, keys: &[&str]) -> String {
    for k in keys {
        let v = q_trim(q, k);
        if !v.is_empty() {
            return v;
        }
    }
    String::new()
}
/// 按顺序取第一个非空查询参数，全空时用默认值。
pub fn q_first_or(q: &HashMap<String, String>, keys: &[&str], def: &str) -> String {
    let v = q_first(q, keys);
    if v.is_empty() {
        def.to_string()
    } else {
        v
    }
}
/// 非空查询参数（空串按未提供处理）。
pub fn q_opt(q: &HashMap<String, String>, key: &str) -> Option<String> {
    let v = q_trim(q, key);
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 封面 MIME 表：扩展名大小写、带点、空串都要按同一套映射走。
    #[test]
    fn mime_for_ext_covers_images() {
        assert_eq!(mime_for_ext("png"), "image/png");
        assert_eq!(mime_for_ext("PNG"), "image/png");
        assert_eq!(mime_for_ext(".PNG"), "image/png");
        assert_eq!(mime_for_ext("jpg"), "image/jpeg");
        assert_eq!(mime_for_ext("JPG"), "image/jpeg");
        assert_eq!(mime_for_ext("jpeg"), "image/jpeg");
        assert_eq!(mime_for_ext("webp"), "image/webp");
        assert_eq!(mime_for_ext("gif"), "image/gif");
        assert_eq!(mime_for_ext("bmp"), "image/bmp");
        assert_eq!(mime_for_ext("avif"), "image/avif");
        assert_eq!(mime_for_ext("svg"), "image/svg+xml");
        // 音频不许被这轮改动带偏。
        assert_eq!(mime_for_ext("flac"), "audio/flac");
        assert_eq!(mime_for_ext("mp3"), "audio/mpeg");
        assert_eq!(mime_for_ext("unknown-ext"), "application/octet-stream");
    }

    /// 字节嗅探：PNG/JPEG 是最常见的两种封面，直接看魔数，不看后缀。
    #[test]
    fn sniff_image_mime_detects_magic() {
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        assert_eq!(sniff_image_mime(&png), Some("image/png"));
        let jpg = [0xFFu8, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F'];
        assert_eq!(sniff_image_mime(&jpg), Some("image/jpeg"));
        let gif = *b"GIF89a....";
        assert_eq!(sniff_image_mime(&gif), Some("image/gif"));
        let webp = *b"RIFF\x24\x00\x00\x00WEBPVP8 ";
        assert_eq!(sniff_image_mime(&webp), Some("image/webp"));
        let bmp = *b"BM\x36\x00\x00\x00";
        assert_eq!(sniff_image_mime(&bmp), Some("image/bmp"));
        assert_eq!(sniff_image_mime(b""), None);
        assert_eq!(sniff_image_mime(b"<html>404</html>"), None);
    }

    /// 端到端解析：魔数优先于扩展名；无法识别时才回到既有兜底。
    #[test]
    fn mime_for_cover_prefers_magic_over_jpeg_fallback() {
        // 网易封面实测：PNG 字节，之前被判成 image/jpeg。
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        assert_eq!(mime_for_cover(&png), "image/png");
        let jpg = [0xFFu8, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F'];
        assert_eq!(mime_for_cover(&jpg), "image/jpeg");
        // 认不出来的字节：保持原兜底，不引入新行为。
        assert_eq!(mime_for_cover(b"not-an-image"), "image/jpeg");
    }
}
