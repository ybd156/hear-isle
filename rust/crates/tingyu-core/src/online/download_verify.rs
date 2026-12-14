//! 下载完先验一遍：这份文件到底是不是一首歌。
//!
//! 直链最大的坑是「200 OK 但内容不是音频」——防盗链返回一段 HTML、
//! 接口返回 `{"code":403}`、或者干脆只给你 30 秒试听片段。旧版下完直接入库，
//! 用户点开才发现是一张错误页。
//!
//! 这里只做**不需要解码器**的判定（头部魔数 + 长度），足够抓住 99% 的坏文件，
//! 而且零依赖、毫秒级。真正的时长/码率校验交给 `meta` 模块的标签解析。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::online::error::{ErrKind, OnlineError, OnlineResult};

/// 小于这个字节数一定不是完整歌曲（试听片段、错误页都在这个量级以下）。
pub const MIN_AUDIO_BYTES: u64 = 16 * 1024;
/// 嗅探时读多少字节（够覆盖 ID3 头 + 一帧）。
pub const SNIFF_BYTES: usize = 64;

/// 嗅探结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Flac,
    Mp3,
    M4a,
    Wav,
    Ogg,
    Ape,
    Wma,
    Dsf,
    Aiff,
    Unknown,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Flac => "flac",
            Format::Mp3 => "mp3",
            Format::M4a => "m4a",
            Format::Wav => "wav",
            Format::Ogg => "ogg",
            Format::Ape => "ape",
            Format::Wma => "wma",
            Format::Dsf => "dsf",
            Format::Aiff => "aiff",
            Format::Unknown => "unknown",
        }
    }

    pub fn from_ext(ext: &str) -> Format {
        match ext.trim().trim_start_matches('.').to_lowercase().as_str() {
            "flac" => Format::Flac,
            "mp3" => Format::Mp3,
            "m4a" | "mp4" | "aac" => Format::M4a,
            "wav" => Format::Wav,
            "ogg" | "oga" | "opus" => Format::Ogg,
            "ape" => Format::Ape,
            "wma" => Format::Wma,
            "dsf" | "dff" => Format::Dsf,
            "aiff" | "aif" => Format::Aiff,
            _ => Format::Unknown,
        }
    }
}

/// 校验报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub format: Format,
    pub bytes: u64,
    /// 声明的总长（0 = 未知）。
    pub expected: u64,
    /// 扩展名与实际格式是否一致（不一致不致命，但要告诉调用方）。
    pub ext_matches: bool,
}

/// 从头部字节判断格式。
pub fn sniff_format(head: &[u8]) -> Format {
    if head.len() >= 4 && &head[..4] == b"fLaC" {
        return Format::Flac;
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return Format::Wav;
    }
    if head.len() >= 4 && &head[..4] == b"OggS" {
        return Format::Ogg;
    }
    if head.len() >= 4 && &head[..4] == b"MAC " {
        return Format::Ape;
    }
    if head.len() >= 4 && &head[..4] == b"DSD " {
        return Format::Dsf;
    }
    if head.len() >= 12 && &head[..4] == b"FORM" && (&head[8..12] == b"AIFF" || &head[8..12] == b"AIFC")
    {
        return Format::Aiff;
    }
    // ASF (WMA) 的 GUID：30 26 B2 75 8E 66 CF 11
    if head.len() >= 8 && head[..8] == [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11] {
        return Format::Wma;
    }
    // MP4/M4A：偏移 4 处是 ftyp
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        return Format::M4a;
    }
    // MP3：ID3 头，或帧同步 0xFFEx/0xFFFx
    if head.len() >= 3 && &head[..3] == b"ID3" {
        return Format::Mp3;
    }
    if head.len() >= 2 && head[0] == 0xFF && (head[1] & 0xE0) == 0xE0 {
        return Format::Mp3;
    }
    Format::Unknown
}

/// 内容像不像网页/JSON 错误响应（这类东西经常伪装成 200）。
pub fn looks_like_markup(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(&head[..head.len().min(SNIFF_BYTES)]);
    let t = text.trim_start().to_lowercase();
    t.starts_with("<!doctype")
        || t.starts_with("<html")
        || t.starts_with("<?xml")
        || t.starts_with("<error")
        || t.starts_with("{\"")
        || t.starts_with("{\n")
        || t.starts_with("<!")
}

/// 校验一个下好的文件。
///
/// `expected` 是响应给的总长度（0 表示服务端没给，跳过长度比对）。
pub fn verify_file(path: &Path, expected: u64, ext_hint: &str) -> OnlineResult<VerifyReport> {
    let meta = std::fs::metadata(path).map_err(|e| {
        OnlineError::new(
            ErrKind::Io,
            format!("校验时读不到 {}：{e}", path.display()),
        )
    })?;
    let bytes = meta.len();
    if bytes == 0 {
        return Err(OnlineError::validation("下载到的文件是空的"));
    }
    if bytes < MIN_AUDIO_BYTES {
        return Err(OnlineError::validation(format!(
            "文件只有 {} 字节，多半是错误页或试听片段",
            bytes
        )));
    }
    // 长度比对：服务端给了总长就必须一模一样，短了就是被截断
    if expected > 0 && bytes != expected {
        return Err(OnlineError::validation(format!(
            "文件长度不符：应为 {} 字节，实际 {} 字节（可能被截断）",
            expected, bytes
        )));
    }

    let head = read_head(path, SNIFF_BYTES)?;
    if looks_like_markup(&head) {
        return Err(OnlineError::validation(
            "下载到的是网页或 JSON，不是音频（多半是防盗链拦了）",
        ));
    }
    let format = sniff_format(&head);
    if format == Format::Unknown {
        return Err(OnlineError::validation(
            "认不出音频格式，头部既不是 flac/mp3/m4a 也不是 wav/ogg",
        ));
    }
    let ext_format = Format::from_ext(ext_hint);
    let ext_matches = ext_format == Format::Unknown || ext_format == format;
    Ok(VerifyReport {
        format,
        bytes,
        expected,
        ext_matches,
    })
}

fn read_head(path: &Path, n: usize) -> OnlineResult<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| {
        OnlineError::new(
            ErrKind::Io,
            format!("打开 {} 失败：{e}", path.display()),
        )
    })?;
    let mut buf = vec![0u8; n];
    let mut filled = 0usize;
    loop {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(k) => {
                filled += k;
                if filled == n {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(OnlineError::new(
                    ErrKind::Io,
                    format!("读 {} 失败：{e}", path.display()),
                ))
            }
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-verify-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir.join("x.bin")
    }

    fn write(path: &Path, head: &[u8], total: usize) {
        let mut body = vec![0u8; total];
        let n = head.len().min(total);
        body[..n].copy_from_slice(&head[..n]);
        std::fs::write(path, &body).expect("write");
    }

    #[test]
    fn sniff_known_formats() {
        assert_eq!(sniff_format(b"fLaC\x00\x00\x00\x22"), Format::Flac);
        assert_eq!(sniff_format(b"ID3\x04\x00\x00\x00\x00\x00\x00"), Format::Mp3);
        assert_eq!(sniff_format(&[0xFF, 0xFB, 0x90, 0x00]), Format::Mp3);
        assert_eq!(sniff_format(b"RIFF\x00\x00\x00\x00WAVEfmt "), Format::Wav);
        assert_eq!(sniff_format(b"OggS\x00\x02\x00\x00"), Format::Ogg);
        assert_eq!(sniff_format(b"MAC \x96\x0f\x00\x00"), Format::Ape);
        assert_eq!(sniff_format(b"\x00\x00\x00\x20ftypM4A "), Format::M4a);
        assert_eq!(sniff_format(b"FORM\x00\x00\x00\x00AIFFCOMM"), Format::Aiff);
        assert_eq!(
            sniff_format(&[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11]),
            Format::Wma
        );
        assert_eq!(sniff_format(b"DSD \x28\x00\x00\x00"), Format::Dsf);
        assert_eq!(sniff_format(b"nonsense"), Format::Unknown);
        assert_eq!(sniff_format(b""), Format::Unknown);
    }

    #[test]
    fn markup_detection() {
        assert!(looks_like_markup(b"<!DOCTYPE html><html>"));
        assert!(looks_like_markup(b"  <html><body>403"));
        assert!(looks_like_markup(b"{\"code\":403}"));
        assert!(looks_like_markup(b"<?xml version=\"1.0\"?>"));
        assert!(!looks_like_markup(b"fLaC"));
        assert!(!looks_like_markup(b"ID3"));
    }

    #[test]
    fn good_flac_passes() {
        let p = temp_path("flac");
        write(&p, b"fLaC\x00\x00\x00\x22", 32 * 1024);
        let r = verify_file(&p, 32 * 1024, "flac").expect("pass");
        assert_eq!(r.format, Format::Flac);
        assert!(r.ext_matches);
        assert_eq!(r.bytes, 32 * 1024);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn html_error_page_is_rejected() {
        let p = temp_path("html");
        write(&p, b"<!DOCTYPE html><html><body>403 Forbidden", 64 * 1024);
        let err = verify_file(&p, 0, "flac").unwrap_err();
        assert!(err.message().contains("不是音频"), "{err}");
        assert_eq!(err.kind(), ErrKind::Validation);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn truncated_file_is_rejected() {
        let p = temp_path("short");
        write(&p, b"fLaC\x00\x00\x00\x22", 20 * 1024);
        let err = verify_file(&p, 100 * 1024, "flac").unwrap_err();
        assert!(err.message().contains("长度不符"), "{err}");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn tiny_file_is_rejected() {
        let p = temp_path("tiny");
        write(&p, b"fLaC", 100);
        let err = verify_file(&p, 0, "flac").unwrap_err();
        assert!(err.message().contains("试听片段"), "{err}");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn empty_file_is_rejected() {
        let p = temp_path("empty");
        std::fs::write(&p, b"").expect("write");
        let err = verify_file(&p, 0, "").unwrap_err();
        assert!(err.message().contains("空的"), "{err}");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_format_is_rejected() {
        let p = temp_path("unknown");
        write(&p, b"randombyteshere", 32 * 1024);
        let err = verify_file(&p, 0, "flac").unwrap_err();
        assert!(err.message().contains("认不出音频格式"), "{err}");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn ext_mismatch_is_reported_not_fatal() {
        let p = temp_path("mismatch");
        write(&p, b"fLaC\x00\x00\x00\x22", 32 * 1024);
        let r = verify_file(&p, 0, "mp3").expect("still ok");
        assert_eq!(r.format, Format::Flac);
        assert!(!r.ext_matches);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_ext_hint_counts_as_match() {
        let p = temp_path("noext");
        write(&p, b"ID3\x04\x00\x00", 32 * 1024);
        let r = verify_file(&p, 0, "").expect("ok");
        assert_eq!(r.format, Format::Mp3);
        assert!(r.ext_matches, "没有扩展名提示时不算不匹配");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
