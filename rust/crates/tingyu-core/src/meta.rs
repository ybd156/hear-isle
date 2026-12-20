//! 音频元数据解析。
//!
//! Go 版手写了 ID3v2/v1、FLAC Vorbis comment、MP4 ilst、WAV RIFF 四个解析器
//! （meta.go 约 900 行）。这里改用 `lofty`：同一套字段、同一套兜底顺序，
//! 但边界情况（损坏帧、非标准编码、超大 tag）由库负责。

// lofty 0.18 把 file/probe/tag 三个模块设为 crate-private，公开 API 全在 crate root
// re-export（见 lofty-0.18.2/src/lib.rs 末尾的 pub use 段）。
use lofty::{Accessor, AudioFile, FileType, ItemKey, Probe, TaggedFileExt};
use std::path::Path;

use crate::model::audio_format;

#[derive(Debug, Clone, Default)]
pub struct ParsedMeta {
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub year: i32,
    pub track_no: i32,
    pub disc_no: i32,
    pub duration: i32,
    pub bitrate: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub bits_per_sample: i32,
    pub format: String,
    pub has_cover: bool,
}

/// 容器类型 → 规范格式名（与 `model::audio_format` 的命名一致）。
pub fn format_of_file_type(ft: FileType) -> Option<&'static str> {
    match ft {
        FileType::Aac => Some("aac"),
        FileType::Aiff => Some("aiff"),
        FileType::Ape => Some("ape"),
        FileType::Flac => Some("flac"),
        FileType::Mpeg => Some("mp3"),
        FileType::Mp4 => Some("m4a"),
        FileType::Mpc => Some("mpc"),
        FileType::Opus => Some("opus"),
        FileType::Vorbis | FileType::Speex => Some("ogg"),
        FileType::Wav => Some("wav"),
        FileType::WavPack => Some("wv"),
        _ => None,
    }
}

/// 按文件头魔数（而不是扩展名）嗅探真实容器格式。
/// 下载回来的文件扩展名经常与内容不符（如 flac 存成 .mp3），只信扩展名会让
/// lofty 直接解析失败，于是时长/码率/采样率全变 0。
pub fn sniff_format(path: &Path) -> Option<&'static str> {
    let probe = Probe::open(path).ok()?.guess_file_type().ok()?;
    probe.file_type().and_then(format_of_file_type)
}

/// 解析一个音频文件。文件读不了 / 格式不认时返回 Err，调用方用文件名兜底。
/// `format` 仅作为嗅探失败时的兜底；`m.format` 尽量填真实容器格式。
pub fn parse_audio(path: &Path, format: &str) -> Result<ParsedMeta, String> {
    let probe = Probe::open(path)
        .map_err(|e| format!("open: {e}"))?
        .guess_file_type()
        .map_err(|e| format!("probe: {e}"))?;
    let actual_format = probe.file_type().and_then(format_of_file_type);
    let tagged = probe.read().map_err(|e| format!("read: {e}"))?;

    let props = tagged.properties();
    let mut m = ParsedMeta {
        duration: props.duration().as_secs() as i32,
        bitrate: props.audio_bitrate().unwrap_or(0) as i32,
        sample_rate: props.sample_rate().unwrap_or(0) as i32,
        channels: props.channels().unwrap_or(0) as i32,
        bits_per_sample: props.bit_depth().unwrap_or(0) as i32,
        format: actual_format.unwrap_or(format).to_string(),
        ..Default::default()
    };

    // 主 tag 优先，没有就取第一个：与「内嵌优先」的字段优先级一致。
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    if let Some(tag) = tag {
        m.title = tag.title().map(|s| s.to_string()).unwrap_or_default();
        m.artist = tag.artist().map(|s| s.to_string()).unwrap_or_default();
        m.album = tag.album().map(|s| s.to_string()).unwrap_or_default();
        m.genre = tag.genre().map(|s| s.to_string()).unwrap_or_default();
        m.year = tag.year().unwrap_or(0) as i32;
        m.track_no = tag.track().unwrap_or(0) as i32;
        m.disc_no = tag.disk().unwrap_or(0) as i32;
        m.album_artist = tag
            .get_string(&ItemKey::AlbumArtist)
            .map(|s| s.to_string())
            .unwrap_or_default();
        m.has_cover = !tag.pictures().is_empty();
    }

    // 时长兜底：个别容器（裸 MP3 流）拿不到 properties.duration，用码率与大小估。
    if m.duration <= 0 {
        if let Ok(meta) = std::fs::metadata(path) {
            if m.bitrate > 0 {
                m.duration = ((meta.len() as f64 * 8.0) / (m.bitrate as f64 * 1000.0)) as i32;
            }
        }
    }

    Ok(m)
}

/// 取出文件里的内嵌封面（第一张图）。没有 tag / 没有图返回 None。
pub fn extract_cover(path: &Path) -> Option<Vec<u8>> {
    let probe = Probe::open(path).ok()?.guess_file_type().ok()?;
    let tagged = probe.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pic = tag.pictures().first()?;
    let data = pic.data();
    if data.is_empty() {
        return None;
    }
    Some(data.to_vec())
}

/// 从文件名推格式；不是音频返回 None。
pub fn detect_format(name: &str) -> Option<&'static str> {
    audio_format(name)
}

/// 文件名兜底：`01 - 艺人 - 标题.flac` / `标题.mp3` 这类常见形态。
/// `rule` 与 Go 版 `FilenameRule` 对齐：auto / split / title。
///
/// 拆分逻辑只有一份，在 `infra::filename_rule` 里（剥序号前缀 + 「A - B」判定
/// 都在那边），这里只负责把结果填进 `ParsedMeta`。
pub fn fill_from_filename(meta: &mut ParsedMeta, file_name: &str, rule: &str) {
    if !meta.title.is_empty() {
        return;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let split = crate::infra::filename_rule::split_file_name(&stem, rule);
    if meta.artist.is_empty() {
        if let Some(artist) = split.artist {
            meta.artist = artist;
        }
    }
    meta.title = split.title;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_fallback_splits_artist() {
        let mut m = ParsedMeta::default();
        fill_from_filename(&mut m, "01 - 周杰伦 - 稻香.flac", "auto");
        assert_eq!(m.artist, "周杰伦");
        assert_eq!(m.title, "稻香");
    }

    #[test]
    fn filename_title_only_keeps_full_stem() {
        let mut m = ParsedMeta::default();
        fill_from_filename(&mut m, "周杰伦 - 稻香.mp3", "title");
        assert_eq!(m.title, "周杰伦 - 稻香");
        assert!(m.artist.is_empty());
    }

    #[test]
    fn existing_title_is_not_overwritten() {
        let mut m = ParsedMeta {
            title: "标签标题".into(),
            ..Default::default()
        };
        fill_from_filename(&mut m, "01 - A - B.flac", "auto");
        assert_eq!(m.title, "标签标题");
    }

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-meta-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 回归：下载文件扩展名与真实容器不符（flac 存成 .mp3）时，必须按魔数识别，
    /// 时长/码率/采样率不能变成 0、格式不能记成 mp3。
    #[test]
    fn mislabeled_extension_is_sniffed_by_content() {
        let dir = tmpdir("sniff");
        let p = dir.join("song.mp3");
        std::fs::write(&p, include_bytes!("media/testdata/tone.flac")).unwrap();

        assert_eq!(sniff_format(&p), Some("flac"));
        let m = parse_audio(&p, "mp3").unwrap();
        assert_eq!(m.format, "flac", "格式应按内容识别，而不是扩展名");
        assert!(m.sample_rate > 0, "采样率不能为 0");
        assert!(m.bitrate > 0, "码率不能为 0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 正确扩展名的 m4a 同样能嗅探出真实格式。
    #[test]
    fn m4a_is_sniffed_as_m4a() {
        let dir = tmpdir("m4a");
        let p = dir.join("song.m4a");
        std::fs::write(&p, include_bytes!("media/testdata/tone.m4a")).unwrap();
        assert_eq!(sniff_format(&p), Some("m4a"));
        let m = parse_audio(&p, "m4a").unwrap();
        assert_eq!(m.format, "m4a");
        assert!(m.sample_rate > 0);
        assert!(m.bitrate > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内嵌封面能被取出（扫描/下载回填挂 cover_key 的原料）。
    #[test]
    fn extract_cover_returns_embedded_picture() {
        use lofty::{MimeType, Picture, PictureType, TagExt};

        let dir = tmpdir("cover");
        let p = dir.join("song.flac");
        std::fs::write(&p, include_bytes!("media/testdata/tone.flac")).unwrap();

        let png: Vec<u8> = {
            let mut v = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            v.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            v
        };
        {
            let mut tagged = Probe::open(&p).unwrap().guess_file_type().unwrap().read().unwrap();
            let tag = tagged.primary_tag_mut().expect("flac 应有 VorbisComments");
            tag.push_picture(Picture::new_unchecked(
                PictureType::CoverFront,
                Some(MimeType::Png),
                None,
                png.clone(),
            ));
            tag.save_to_path(&p).unwrap();
        }

        assert!(parse_audio(&p, "flac").unwrap().has_cover);
        let got = extract_cover(&p).expect("应能取出内嵌封面");
        assert_eq!(got, png);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
