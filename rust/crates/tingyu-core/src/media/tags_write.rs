//! 标签写回：把刮削结果写进音频文件本身（id3v2 / Vorbis / MP4 / APE）。
//!
//! 为什么要有这一层：刮削默认只改 `library.json`，文件一旦拷到别处（U 盘、NAS、
//! 手机），标签就退回到文件里那份旧的。这一层负责把「库里认为的元数据」落到文件。
//!
//! # 安全契约
//!
//! * **先备份再写**：写之前 `fs::copy` 到 `<文件名>.bak-<时间戳>`，写完读回校验，
//!   任何一步失败都用备份覆盖回去，并把错误原样返回（`ok=false`）。
//! * **只写扫描器认识的扩展名**（mp3 / flac / m4a / ape / ogg）：别的格式连备份都不做，
//!   免得在一堆奇怪容器上留下垃圾。
//! * **不重试**：文件系统错误（只读、被占用、磁盘满）直接上抛，由调用方记一次失败。
//! * 备份在成功时也保留：一次批量写回之后，用户可能想回滚；由用户自己清。
//!
//! 同步阻塞（`fs::copy` + `lofty` 全量读写），调用方负责放进 `spawn_blocking`。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lofty::{Accessor, ItemKey, Probe, Tag, TagExt, TagType, TaggedFileExt};

use crate::model::audio_format;

/// 备份文件后缀前缀：`晴天.mp3` → `晴天.mp3.bak-1734250000`。
pub const BACKUP_PREFIX: &str = ".bak-";

/// 允许写回的格式（`audio_format` 的归一值）。
///
/// 只列 `lofty` 真能写、且扫描器认的：mp3（id3v2）、flac/ogg（Vorbis comment）、
/// m4a（MP4 ilst）、ape（APEv2）。wav/wma/dsf/aiff 暂不写 —— 它们的标签支持
/// 各家实现差异太大，先不碰。
pub const WRITABLE_FORMATS: &[&str] = &["mp3", "flac", "m4a", "ape", "ogg"];

/// 要写进文件的字段（空字符串 / 0 表示「不动这一项」）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TagValues {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub year: i32,
    pub track_no: i32,
    pub disc_no: i32,
}

impl TagValues {
    /// 是否有任何一项要写。
    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty()
            && self.artist.trim().is_empty()
            && self.album.trim().is_empty()
            && self.album_artist.trim().is_empty()
            && self.genre.trim().is_empty()
            && self.year <= 0
            && self.track_no <= 0
            && self.disc_no <= 0
    }
}

/// 一次写回的结果。`ok=false` 时 `error` 一定有内容，`backup` 一定还在盘上。
#[derive(Debug, Clone, Default)]
pub struct WriteResult {
    pub ok: bool,
    pub error: String,
    pub backup: String,
}

impl WriteResult {
    fn failed(error: impl Into<String>, backup: Option<&Path>) -> Self {
        WriteResult {
            ok: false,
            error: error.into(),
            backup: backup.map(|p| p.display().to_string()).unwrap_or_default(),
        }
    }
}

/// 这个文件能不能写回（扩展名白名单）。
pub fn is_writable(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(audio_format)
        .map(|f| WRITABLE_FORMATS.contains(&f))
        .unwrap_or(false)
}

/// 把 `values` 写进 `path`，失败自动用备份回滚。
pub fn write_tags(path: &Path, values: &TagValues) -> WriteResult {
    if values.is_empty() {
        return WriteResult::failed("没有要写入的字段", None);
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let Some(format) = audio_format(&name) else {
        return WriteResult::failed(format!("不认识的扩展名：{name}"), None);
    };
    if !WRITABLE_FORMATS.contains(&format) {
        return WriteResult::failed(format!("该格式暂不支持写回标签：{format}"), None);
    }

    // 1) 备份：写之前先留退路。失败连备份都没有，就不动原文件。
    let backup = backup_path(path);
    if let Err(e) = std::fs::copy(path, &backup) {
        return WriteResult::failed(format!("无法备份原文件：{e}"), None);
    }

    // 2) 写 + 3) 读回校验；任何一步失败都回滚。
    match write_and_verify(path, values) {
        Ok(()) => WriteResult {
            ok: true,
            error: String::new(),
            backup: backup.display().to_string(),
        },
        Err(e) => {
            // 写失败时文件可能**一点没动**（只读、被占用、open 就失败）——
            // 这种就别去覆盖了：对着只读文件 copy 只会再报一次「拒绝访问」，
            // 用户看到「回滚也失败」会以为文件被写坏了。先比字节再说。
            let untouched = same_bytes(path, &backup);
            let mut error = e;
            if untouched {
                error.push_str("（原文件未被修改，备份保留在原地）");
            } else {
                match std::fs::copy(&backup, path) {
                    Ok(_) => error.push_str("（已用备份回滚原文件）"),
                    Err(re) => error
                        .push_str(&format!("；回滚失败（{re}），请手动用备份覆盖：{}", backup.display())),
                }
            }
            WriteResult::failed(error, Some(backup.as_path()))
        }
    }
}

/// 两个文件内容是否一致（回滚前判断「到底改没改」）。
fn same_bytes(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut candidate = PathBuf::from(format!("{}{}{}", path.display(), BACKUP_PREFIX, stamp));
    // 同一秒内对同一文件写两次时别互相覆盖备份（保留最早那份更有用）。
    let mut n = 1;
    while candidate.exists() {
        candidate = PathBuf::from(format!(
            "{}{}{}-{}",
            path.display(),
            BACKUP_PREFIX,
            stamp,
            n
        ));
        n += 1;
    }
    candidate
}

fn write_and_verify(path: &Path, values: &TagValues) -> Result<(), String> {
    let mut tagged = Probe::open(path)
        .map_err(|e| format!("打开失败：{e}"))?
        .guess_file_type()
        .map_err(|e| format!("探测格式失败：{e}"))?
        .read()
        .map_err(|e| format!("解析失败：{e}"))?;

    // 没有任何 tag 的干净文件：按容器的主 tag 类型建一个，否则只能报「不支持」。
    if tagged.primary_tag().is_none() {
        let tag_type = tagged.primary_tag_type();
        if !tagged.supports_tag_type(tag_type) {
            return Err(format!("容器不支持写入 {:?} 标签", tag_type));
        }
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| "容器没有可写的标签".to_string())?;
    apply(tag, values);

    // `save_to_path` 以读写方式打开：只读文件在这里报 PermissionDenied（正是我们要的失败）。
    tag.save_to_path(path)
        .map_err(|e| format!("写入失败：{e}"))?;

    verify(path, values)
}

fn apply(tag: &mut Tag, v: &TagValues) {
    // 空串/0 = 「不动这一项」：刮削没拿到的字段不该把文件里已有的抹掉。
    let s = |x: &str| x.trim().to_string();
    if !v.title.trim().is_empty() {
        tag.set_title(s(&v.title));
    }
    if !v.artist.trim().is_empty() {
        tag.set_artist(s(&v.artist));
    }
    if !v.album.trim().is_empty() {
        tag.set_album(s(&v.album));
    }
    if !v.genre.trim().is_empty() {
        tag.set_genre(s(&v.genre));
    }
    if !v.album_artist.trim().is_empty() {
        // 各容器都有对应的原生帧（TPE2 / ALBUMARTIST / aART / Album Artist）。
        tag.insert_text(ItemKey::AlbumArtist, s(&v.album_artist));
    }
    if v.year > 0 {
        tag.set_year(v.year as u32);
    }
    if v.track_no > 0 {
        tag.set_track(v.track_no as u32);
    }
    if v.disc_no > 0 {
        tag.set_disk(v.disc_no as u32);
    }
}

/// 读回校验：只比「这次真要写的项」，文件里原有的其它字段不管。
fn verify(path: &Path, values: &TagValues) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let format = audio_format(&name).unwrap_or_default();
    let parsed = crate::meta::parse_audio(path, format).map_err(|e| format!("读回失败：{e}"))?;

    let mut bad: Vec<String> = Vec::new();
    let mut check = |field: &str, want: &str, got: &str| {
        if !want.trim().is_empty() && want.trim() != got.trim() {
            bad.push(format!("{field} 写成 {got:?}，期望 {want:?}"));
        }
    };
    check("title", &values.title, &parsed.title);
    check("artist", &values.artist, &parsed.artist);
    check("album", &values.album, &parsed.album);
    check("genre", &values.genre, &parsed.genre);
    check("album_artist", &values.album_artist, &parsed.album_artist);
    if values.year > 0 && parsed.year != values.year {
        bad.push(format!("year 写成 {}，期望 {}", parsed.year, values.year));
    }
    if values.track_no > 0 && parsed.track_no != values.track_no {
        bad.push(format!(
            "track_no 写成 {}，期望 {}",
            parsed.track_no, values.track_no
        ));
    }
    if values.disc_no > 0 && parsed.disc_no != values.disc_no {
        bad.push(format!(
            "disc_no 写成 {}，期望 {}",
            parsed.disc_no, values.disc_no
        ));
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("读回校验不一致：{}", bad.join("；")))
    }
}

/// 容器主 tag 类型名（诊断用：`/api/scrape` 的 `writeBack` 里带上，方便排查）。
pub fn tag_type_name(path: &Path) -> String {
    Probe::open(path)
        .ok()
        .and_then(|p| p.read().ok())
        .map(|t| match t.primary_tag_type() {
            TagType::Id3v2 => "id3v2",
            TagType::VorbisComments => "vorbis",
            TagType::Mp4Ilst => "mp4ilst",
            TagType::Ape => "ape",
            _ => "unknown",
        })
        .unwrap_or("unknown")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-tags-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 最小可用 mp3：4 个 MPEG-1 Layer III 帧头（`FF FB 90 64` = 128kbps/44.1kHz），
    /// 每帧按该头算出的 417 字节补零。`lofty`/扫描器都认（t31 真机探针同款）。
    fn write_mp3(dir: &Path) -> PathBuf {
        let path = dir.join("a.mp3");
        let mut bytes = Vec::new();
        for _ in 0..4 {
            bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
            bytes.extend(std::iter::repeat(0u8).take(413));
        }
        std::fs::write(&path, &bytes).expect("写 mp3");
        path
    }

    /// 真 flac / m4a 夹具（ffmpeg 生成：0.05s 440Hz 单声道，见 `testdata/`）。
    ///
    /// 为什么不用手搓：lofty 的 flac writer 会按下标取音频帧（`flac/write.rs:90`），
    /// 纯 STREAMINFO 的空容器会 panic；真文件才代表生产输入。
    fn fixture(dir: &Path, name: &str) -> PathBuf {
        let bytes: &[u8] = match name {
            "flac" => include_bytes!("testdata/tone.flac"),
            "m4a" => include_bytes!("testdata/tone.m4a"),
            other => panic!("没有这个夹具：{other}"),
        };
        let path = dir.join(format!("b.{name}"));
        std::fs::write(&path, bytes).expect("落地夹具");
        path
    }

    #[test]
    fn mp3_write_then_read_back() {
        let dir = temp_dir("mp3");
        let path = write_mp3(&dir);
        let values = TagValues {
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: "叶惠美".into(),
            album_artist: "周杰伦".into(),
            genre: "Pop".into(),
            year: 2003,
            track_no: 3,
            disc_no: 1,
        };
        let out = write_tags(&path, &values);
        assert!(out.ok, "写回应成功：{}", out.error);
        assert!(Path::new(&out.backup).is_file(), "备份要留在盘上");

        let got = crate::meta::parse_audio(&path, "mp3").expect("读回");
        assert_eq!(got.title, "晴天");
        assert_eq!(got.artist, "周杰伦");
        assert_eq!(got.album, "叶惠美");
        assert_eq!(got.album_artist, "周杰伦");
        assert_eq!(got.year, 2003);
        assert_eq!(got.track_no, 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn flac_write_then_read_back() {
        let dir = temp_dir("flac");
        let path = fixture(&dir, "flac");
        let values = TagValues {
            title: "稻香".into(),
            artist: "周杰伦".into(),
            album: "魔杰座".into(),
            genre: "Pop".into(),
            year: 2008,
            track_no: 1,
            ..Default::default()
        };
        let out = write_tags(&path, &values);
        assert!(out.ok, "写回应成功：{}", out.error);
        let got = crate::meta::parse_audio(&path, "flac").expect("读回");
        assert_eq!(got.title, "稻香");
        assert_eq!(got.artist, "周杰伦");
        assert_eq!(got.year, 2008);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn m4a_write_then_read_back() {
        let dir = temp_dir("m4a");
        let path = fixture(&dir, "m4a");
        let values = TagValues {
            title: "T132".into(),
            artist: "bridge".into(),
            album_artist: "bridge".into(),
            year: 2025,
            ..Default::default()
        };
        let out = write_tags(&path, &values);
        assert!(out.ok, "写回应成功：{}", out.error);
        let got = crate::meta::parse_audio(&path, "m4a").expect("读回");
        assert_eq!(got.title, "T132");
        assert_eq!(got.album_artist, "bridge");
        assert_eq!(got.year, 2025);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn readonly_file_fails_and_rolls_back() {
        #[cfg(unix)]
        if std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("Uid:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u32>().ok())
            })
            == Some(0)
        {
            eprintln!("SKIP readonly_file_fails_and_rolls_back：root 会绕过只读权限");
            return;
        }
        let dir = temp_dir("ro");
        let path = write_mp3(&dir);
        let before = std::fs::read(&path).expect("读原文件");
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).expect("设只读");

        let values = TagValues {
            title: "写不进去".into(),
            ..Default::default()
        };
        let out = write_tags(&path, &values);
        assert!(!out.ok, "只读文件必须失败");
        assert!(!out.error.is_empty(), "失败要有原因");
        assert!(
            Path::new(&out.backup).is_file(),
            "失败后备份必须还在：{}",
            out.backup
        );
        let after = std::fs::read(&path).expect("读原文件");
        assert_eq!(after, before, "回滚后原文件字节必须与写之前一致");
        // 只读文件根本写不进去：文案要说「没动过」，不能吓唬成「回滚也失败」。
        assert!(
            out.error.contains("未被修改"),
            "只读文件应说明原文件未被修改：{}",
            out.error
        );
        assert!(
            !out.error.contains("回滚失败"),
            "没改动过就不该报回滚失败：{}",
            out.error
        );

        // 收尾：把只读去掉，否则临时目录删不掉。
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(&path, perms);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unsupported_and_empty_inputs_are_rejected_without_backup() {
        let dir = temp_dir("skip");
        let txt = dir.join("note.txt");
        std::fs::write(&txt, b"x").expect("写");
        assert!(!is_writable(&txt));
        let out = write_tags(&txt, &TagValues { title: "x".into(), ..Default::default() });
        assert!(!out.ok);
        assert!(out.backup.is_empty(), "不支持的格式连备份都不该建");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "目录里不该多出 .bak 文件"
        );

        let mp3 = write_mp3(&dir);
        let out = write_tags(&mp3, &TagValues::default());
        assert!(!out.ok, "空 values 直接拒绝");
        let _ = std::fs::remove_dir_all(dir);
    }
}
