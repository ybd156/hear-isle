//! 下载文件名、扩展名、去重与侧车元数据。
//!
//! 这些看着是「小工具」，但线上事故都出在这里：文件名带 `:` 在 Windows 上直接
//! 失败；两个任务同名互相覆盖；扩展名猜错导致播放器认不出。所以每条规则都单独
//! 成函数并配单测，而不是散落在下载流程里。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::online::error::{ErrKind, OnlineError, OnlineResult};

/// Windows 保留设备名：这些名字做文件名一定失败（哪怕带扩展名）。
const RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// 文件名主体的最大字节数（留出 ` - 歌手` 和 ` (10)` 的余量）。
pub const MAX_STEM: usize = 120;
/// 同名冲突时最多试到 `(999)`。
pub const MAX_COPIES: usize = 999;

/// 侧车文件后缀：`歌名 - 歌手.flac.tingyu.json`。
pub const SIDECAR_SUFFIX: &str = ".tingyu.json";

/// 音频扩展名白名单（与 `model::audio_format` 对齐）。
const AUDIO_EXTS: [&str; 13] = [
    "mp3", "flac", "m4a", "aac", "wav", "ogg", "oga", "opus", "ape", "wma", "dsf", "dff", "aiff",
];

/// 清洗单个路径分量。
///
/// * 去掉 `\/:*?"<>|` 与控制字符（Windows 非法 + 各种 shell 麻烦）；
/// * 折叠连续空白；
/// * 去掉首尾的点和空格（Windows 会静默吃掉结尾的点/空格）；
/// * 命中保留设备名时加下划线；
/// * 超长按**字符**边界截断，不切坏 UTF-8。
pub fn sanitize_component(raw: &str, max: usize) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_space = false;
    for ch in raw.chars() {
        let ch = if ch.is_control() {
            ' '
        } else if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            ' '
        } else {
            ch
        };
        if ch == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
            out.push(' ');
        } else {
            last_space = false;
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.').trim();
    let mut s = if trimmed.is_empty() {
        "未命名".to_string()
    } else {
        trimmed.to_string()
    };
    if s.chars().count() > max {
        s = s.chars().take(max).collect::<String>();
        s = s.trim_end().trim_end_matches('.').to_string();
        if s.is_empty() {
            s = "未命名".to_string();
        }
    }
    let lower = s.to_lowercase();
    let base = lower.split('.').next().unwrap_or("");
    if RESERVED_NAMES.contains(&base) {
        s = format!("_{s}");
    }
    s
}

/// 文件名主体：`歌手 - 歌名`（缺谁就只用另一个）。
pub fn file_stem(name: &str, singer: &str) -> String {
    let name = sanitize_component(name, MAX_STEM);
    let singer = sanitize_component(singer, 60);
    let name_blank = name == "未命名";
    let singer_blank = singer == "未命名";
    match (name_blank, singer_blank) {
        (true, true) => "未命名".to_string(),
        (false, true) => name,
        (true, false) => singer,
        (false, false) => sanitize_component(&format!("{singer} - {name}"), MAX_STEM),
    }
}

/// 按 `filenameRule` 渲染主体。
///
/// 支持 `auto`（默认，`歌手 - 歌名`）、`name`、`name-singer`、`singer-name`、
/// `album-track-name`。未知规则退回 `auto`，不报错——设置里的值可能是旧版留下的。
pub fn render_stem(rule: &str, name: &str, singer: &str, album: &str, track_no: i32) -> String {
    let rule = rule.trim().to_lowercase();
    match rule.as_str() {
        "name" => sanitize_component(name, MAX_STEM),
        "name-singer" => sanitize_component(&format!("{name} - {singer}"), MAX_STEM),
        "singer-name" => sanitize_component(&format!("{singer} - {name}"), MAX_STEM),
        "album-track-name" => {
            let track = if track_no > 0 {
                format!("{track_no:02} ")
            } else {
                String::new()
            };
            sanitize_component(&format!("{album}/{track}{name}").replace('/', " "), MAX_STEM)
        }
        _ => file_stem(name, singer),
    }
}

/// 从 URL 推扩展名；不是已知音频后缀就返回空串（交给 Content-Type 定）。
pub fn ext_of(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or("");
    let last = no_query.rsplit('/').next().unwrap_or("");
    let ext = match last.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => return String::new(),
    };
    if AUDIO_EXTS.contains(&ext.as_str()) {
        ext
    } else {
        String::new()
    }
}

/// Content-Type → 扩展名。`application/octet-stream` 这类含糊值返回空串。
pub fn ext_of_ctype(ctype: &str) -> String {
    let base = ctype.split(';').next().unwrap_or("").trim().to_lowercase();
    match base.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" | "audio/x-mpeg" => "mp3",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" | "audio/aacp" => "m4a",
        "audio/wav" | "audio/wave" | "audio/x-wav" => "wav",
        "audio/ogg" | "application/ogg" | "audio/oga" => "ogg",
        "audio/opus" | "audio/x-opus" => "opus",
        "audio/ape" | "audio/x-ape" | "audio/monkeys-audio" => "ape",
        "audio/x-ms-wma" | "audio/wma" => "wma",
        "audio/dsf" | "audio/x-dsf" => "dsf",
        "audio/aiff" | "audio/x-aiff" => "aiff",
        _ => "",
    }
    .to_string()
}

/// 扩展名判定：显式给的 > Content-Type > URL > 兜底 `mp3`。
pub fn resolve_ext(explicit: &str, ctype: &str, url: &str) -> String {
    let explicit = explicit.trim().trim_start_matches('.').to_ascii_lowercase();
    if AUDIO_EXTS.contains(&explicit.as_str()) {
        return explicit;
    }
    let by_ctype = ext_of_ctype(ctype);
    if !by_ctype.is_empty() {
        return by_ctype;
    }
    let by_url = ext_of(url);
    if !by_url.is_empty() {
        return by_url;
    }
    "mp3".to_string()
}

/// 找一个不冲突的最终路径。
///
/// 判据三条：不在 `reserved` 里、磁盘上不存在、`.part` 也不存在（避免续传
/// 到别人的残片上）。
pub fn unique_path(dir: &Path, stem: &str, ext: &str, reserved: &BTreeSet<PathBuf>) -> PathBuf {
    let stem = sanitize_component(stem, MAX_STEM);
    let ext = ext.trim().trim_start_matches('.');
    let join = |s: &str| -> PathBuf {
        if ext.is_empty() {
            dir.join(s)
        } else {
            dir.join(format!("{s}.{ext}"))
        }
    };
    let first = join(&stem);
    if is_free(&first, reserved) {
        return first;
    }
    for n in 1..=MAX_COPIES {
        let cand = join(&format!("{stem} ({n})"));
        if is_free(&cand, reserved) {
            return cand;
        }
    }
    // 极端情况：用时间戳兜底，绝不返回冲突路径
    join(&format!("{stem} ({})", now_millis()))
}

fn is_free(path: &Path, reserved: &BTreeSet<PathBuf>) -> bool {
    if reserved.contains(path) || path.exists() {
        return false;
    }
    let part = PathBuf::from(format!("{}.part", path.to_string_lossy()));
    !part.exists()
}

/// 人类可读的体积。
pub fn size_text(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b < K {
        return format!("{bytes} B");
    }
    if b < K * K {
        return format!("{:.0} KB", b / K);
    }
    if b < K * K * K {
        return format!("{:.1} MB", b / (K * K));
    }
    format!("{:.2} GB", b / (K * K * K))
}

/// 侧车元数据：记住这个文件是从哪来的，方便「重新下载 / 换源」。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Sidecar {
    pub source: String,
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub quality: String,
    pub url: String,
    pub bytes: i64,
    pub at: i64,
    /// 生成这个文件的脚本（LX 源才有）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
}

impl Sidecar {
    pub fn is_empty(&self) -> bool {
        self.source.is_empty() && self.track_id.is_empty() && self.url.is_empty()
    }
}

/// 侧车路径：`<音频文件>.tingyu.json`。
pub fn sidecar_path(audio: &Path) -> PathBuf {
    PathBuf::from(format!("{}{}", audio.to_string_lossy(), SIDECAR_SUFFIX))
}

/// 写侧车。失败只记日志：元数据丢了不影响听歌。
pub fn write_sidecar(audio: &Path, meta: &Sidecar) -> OnlineResult<()> {
    if meta.is_empty() {
        return Ok(());
    }
    let path = sidecar_path(audio);
    let body = serde_json::to_vec_pretty(meta)
        .map_err(|e| OnlineError::internal(format!("序列化侧车失败：{e}")))?;
    let dir = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());
    let name = path
        .file_name()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "sidecar.json".to_string());
    crate::infra::atomicfile::write_file_atomic(&dir, &name, &body, 0o644)
        .map_err(|e| OnlineError::internal(format!("写侧车 {} 失败：{e}", path.display())))
}

/// 读侧车；不存在返回 `None`，损坏返回 `Err`（调用方决定要不要忽略）。
pub fn read_sidecar(audio: &Path) -> OnlineResult<Option<Sidecar>> {
    let path = sidecar_path(audio);
    let raw = match std::fs::read(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(OnlineError::internal(format!(
                "读侧车 {} 失败：{e}",
                path.display()
            )))
        }
    };
    let meta: Sidecar = serde_json::from_slice(&raw).map_err(|e| {
        OnlineError::new(
            ErrKind::Parse,
            format!("侧车 {} 解析失败：{e}", path.display()),
        )
    })?;
    Ok(Some(meta))
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reserved(paths: &[&str]) -> BTreeSet<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn sanitize_strips_illegal_and_collapses_space() {
        assert_eq!(sanitize_component("a/b\\c:d*e?f\"g<h>i|j", 200), "a b c d e f g h i j");
        assert_eq!(sanitize_component("  多  空格  ", 200), "多 空格");
        assert_eq!(sanitize_component("尾巴...", 200), "尾巴");
        assert_eq!(sanitize_component("", 200), "未命名");
        assert_eq!(sanitize_component("...", 200), "未命名");
    }

    #[test]
    fn sanitize_handles_reserved_device_names() {
        assert_eq!(sanitize_component("CON", 200), "_CON");
        assert_eq!(sanitize_component("com1", 200), "_com1");
        assert_eq!(sanitize_component("concept", 200), "concept", "不是保留名");
    }

    #[test]
    fn sanitize_truncates_on_char_boundary() {
        let long = "中".repeat(300);
        let got = sanitize_component(&long, 10);
        assert_eq!(got.chars().count(), 10);
        assert_eq!(got, "中".repeat(10));
    }

    #[test]
    fn stem_combines_singer_and_name() {
        assert_eq!(file_stem("同花顺", "某某"), "某某 - 同花顺");
        assert_eq!(file_stem("同花顺", ""), "同花顺");
        assert_eq!(file_stem("", "某某"), "某某");
        assert_eq!(file_stem("", ""), "未命名");
    }

    #[test]
    fn render_stem_rules() {
        assert_eq!(render_stem("auto", "歌", "手", "专辑", 3), "手 - 歌");
        assert_eq!(render_stem("name", "歌", "手", "", 0), "歌");
        assert_eq!(render_stem("name-singer", "歌", "手", "", 0), "歌 - 手");
        assert_eq!(render_stem("singer-name", "歌", "手", "", 0), "手 - 歌");
        assert_eq!(
            render_stem("album-track-name", "歌", "手", "专辑", 3),
            "专辑 03 歌"
        );
        assert_eq!(render_stem("未知规则", "歌", "手", "", 0), "手 - 歌");
    }

    #[test]
    fn ext_from_url_only_accepts_audio() {
        assert_eq!(ext_of("https://a.test/x.FLAC"), "flac");
        assert_eq!(ext_of("https://a.test/x.mp3?token=1"), "mp3");
        assert_eq!(ext_of("https://a.test/x.html"), "");
        assert_eq!(ext_of("https://a.test/noext"), "");
        assert_eq!(ext_of("https://a.test/x.flac#frag"), "flac");
    }

    #[test]
    fn ext_from_ctype() {
        assert_eq!(ext_of_ctype("audio/flac"), "flac");
        assert_eq!(ext_of_ctype("audio/mpeg; charset=binary"), "mp3");
        assert_eq!(ext_of_ctype("audio/mp4"), "m4a");
        assert_eq!(ext_of_ctype("application/octet-stream"), "");
        assert_eq!(ext_of_ctype(""), "");
    }

    #[test]
    fn resolve_ext_precedence() {
        assert_eq!(resolve_ext("flac", "audio/mpeg", "https://a/x.mp3"), "flac");
        assert_eq!(resolve_ext("", "audio/mpeg", "https://a/x.flac"), "mp3");
        assert_eq!(resolve_ext("", "", "https://a/x.flac"), "flac");
        assert_eq!(resolve_ext("", "", "https://a/x"), "mp3", "全无信息时兜底 mp3");
        assert_eq!(resolve_ext("exe", "", "https://a/x"), "mp3", "非法扩展名不采信");
    }

    #[test]
    fn unique_path_avoids_reserved_and_disk() {
        let dir = std::env::temp_dir();
        let taken = reserved(&[dir.join("a - b.flac").to_string_lossy().as_ref()]);
        let got = unique_path(&dir, "a - b", "flac", &taken);
        assert_eq!(got, dir.join("a - b (1).flac"));
        let got2 = unique_path(&dir, "c - d", "flac", &BTreeSet::new());
        assert_eq!(got2, dir.join("c - d.flac"));
    }

    #[test]
    fn unique_path_skips_existing_part_file() {
        let dir = std::env::temp_dir().join(format!("tingyu-meta-{}", now_millis()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("x.flac.part"), b"partial").expect("write");
        let got = unique_path(&dir, "x", "flac", &BTreeSet::new());
        assert_eq!(got, dir.join("x (1).flac"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_text_units() {
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(2048), "2 KB");
        assert_eq!(size_text(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn sidecar_roundtrip() {
        let dir = std::env::temp_dir().join(format!("tingyu-side-{}", now_millis()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let audio = dir.join("a.flac");
        std::fs::write(&audio, b"x").expect("write");
        let meta = Sidecar {
            album: String::new(),
            source: "wy".into(),
            track_id: "42".into(),
            name: "同花顺".into(),
            singer: "某某".into(),
            quality: "flac".into(),
            url: "https://a.test/x.flac".into(),
            bytes: 1234,
            at: 100,
            script: "甲".into(),
        };
        write_sidecar(&audio, &meta).expect("write sidecar");
        let back = read_sidecar(&audio).expect("read").expect("some");
        assert_eq!(back, meta);
        assert_eq!(sidecar_path(&audio), dir.join("a.flac.tingyu.json"));
        // 空元数据不写文件
        let audio2 = dir.join("b.flac");
        std::fs::write(&audio2, b"x").expect("write");
        write_sidecar(&audio2, &Sidecar::default()).expect("skip");
        assert!(!sidecar_path(&audio2).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_sidecar_is_none() {
        let dir = std::env::temp_dir();
        let audio = dir.join("no-such-file-xyz.flac");
        assert!(read_sidecar(&audio).expect("ok").is_none());
    }
}
