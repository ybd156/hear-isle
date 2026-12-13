use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::cmp::Ordering;

/// 一首歌的完整投影。
///
/// ID 由「相对路径」稳定推导：重扫、重启、搬库（相对路径不变）都不会变，
/// 客户端可以放心缓存。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub path: String,
    pub root: String,
    pub rel_path: String,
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
    pub size: i64,
    pub mtime: i64,
    pub cover_key: String,
    pub has_cover: bool,
    pub lyric_path: String,
    pub added_at: i64,

    /// 同一首歌的重复副本（同艺人 + 标题 + 近似时长），默认不展示。
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,

    /// 在线虚拟曲目：没有本地文件，只记源站与那首歌的 id。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub online_source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub online_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub online_cover: String,

    /// 运行时字段：每次重建索引时现算，不参与持久化语义。
    pub album_id: String,
    pub artist_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub name: String,
    pub artist: String,
    pub year: i32,
    pub genre: String,
    pub cover_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
    pub track_count: i32,
    pub duration: i32,
    pub added_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub album_count: i32,
    pub track_count: i32,
    pub cover_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub owner: String,
    pub track_ids: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub track_id: String,
    pub at: i64,
    pub source: String,
    pub position: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub source: String,
    pub path: String,
    pub bytes: i64,
    pub at: i64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// 可在网页里改的服务端设置。字段名与 Go 版逐字对齐（注意 `autosave_preview`
/// 是历史遗留的下划线命名，不能跟着 camelCase 规则走，否则老库读不出来）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "scanInterval")]
    pub scan_interval: String,
    #[serde(rename = "dedupe")]
    pub dedupe: bool,
    #[serde(rename = "transcodeBitrate")]
    pub transcode_bitrate: String,
    #[serde(rename = "transcodeFormat")]
    pub transcode_format: String,
    #[serde(rename = "preferSource")]
    pub prefer_source: String,
    #[serde(rename = "preferFormat", default = "default_prefer_format")]
    pub prefer_format: String,
    #[serde(rename = "autosave_preview")]
    pub autosave_preview: bool,

    #[serde(rename = "crossOff")]
    pub cross_off: bool,
    #[serde(rename = "crossOrder")]
    pub cross_order: Vec<String>,
    #[serde(rename = "sourceTimeout")]
    pub source_timeout: i32,
    #[serde(rename = "sourceLimit")]
    pub source_limit: i32,
    #[serde(rename = "previewQuality")]
    pub preview_quality: String,
    #[serde(rename = "lyricPrefer")]
    pub lyric_prefer: String,
    #[serde(rename = "lxOnly")]
    pub lx_only: bool,

    #[serde(rename = "deleteMode")]
    pub delete_mode: String,
    #[serde(rename = "trashOff")]
    pub trash_off: bool,
    #[serde(rename = "trashDays")]
    pub trash_days: i32,

    #[serde(rename = "filenameRule")]
    pub filename_rule: String,
    #[serde(rename = "coverEnrichOff")]
    pub cover_enrich_off: bool,
    #[serde(rename = "lyricEnrichOff")]
    pub lyric_enrich_off: bool,
    #[serde(rename = "scrapeFields")]
    pub scrape_fields: Vec<String>,
}

/// Go 侧 `applySettingsDefaults` 对缺失的 `preferFormat` 补的是 `"flac"`。
/// serde 的默认值必须与之一致，否则老库（没有该键）读盘会得到 `"any"`，
/// 表现为「升级后音质偏好被重置」。
fn default_prefer_format() -> String {
    "flac".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scan_interval: "0".into(),
            dedupe: true,
            transcode_bitrate: "192k".into(),
            transcode_format: "mp3".into(),
            prefer_source: "netease".into(),
            prefer_format: "flac".into(),
            autosave_preview: false,
            cross_off: false,
            cross_order: Vec::new(),
            source_timeout: 8,
            source_limit: 50,
            preview_quality: "auto".into(),
            lyric_prefer: "auto".into(),
            lx_only: false,
            delete_mode: "ask".into(),
            trash_off: false,
            trash_days: 30,
            filename_rule: "auto".into(),
            cover_enrich_off: false,
            lyric_enrich_off: false,
            scrape_fields: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub name: String,
    pub salt: String,
    pub hash: String,
    pub enc: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub weak_password: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub admin: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Token {
    pub user: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanState {
    pub running: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopping: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cancelled: bool,
    pub started_at: i64,
    pub ended_at: i64,
    pub total: i32,
    pub done: i32,
    pub added: i32,
    pub updated: i32,
    pub removed: i32,
    pub failed: i32,
    pub error: String,
}

/// 一条「在线曲目 → 本地曲目」的绑定任务。
///
/// 用户收藏/加入歌单的在线歌此时还没有本地文件，先记意图，
/// 下载入库后再补 `local_track_id` 并绑定到收藏或歌单。
/// `target` 只有两种形态：`fav` 或 `playlist:<id>`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub id: String,
    pub source: String,
    pub track_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
    pub target: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_track_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Pending {
    pub const STATUS_PENDING: &'static str = "pending";
    pub const STATUS_RUNNING: &'static str = "running";
    pub const STATUS_DONE: &'static str = "done";
    pub const STATUS_FAILED: &'static str = "failed";

    pub fn is_fav(&self) -> bool {
        self.target == "fav"
    }

    pub fn playlist_id(&self) -> String {
        self.target
            .strip_prefix("playlist:")
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

pub fn sha1hex(s: &str) -> String {
    let mut h = Sha1::new();
    h.update(s.as_bytes());
    hex::encode(h.finalize())
}

/// 曲目 / 专辑 / 艺术家的短 ID：sha1 前 16 位。
pub fn short_id(s: &str) -> String {
    sha1hex(s)[..16].to_string()
}

/// 专辑归并键：艺人 + 专辑，空值各自落到 unknown。
pub fn norm_key(artist: &str, album: &str) -> String {
    let a = artist.trim().to_lowercase();
    let b = album.trim().to_lowercase();
    let a = if a.is_empty() { "unknown artist".to_string() } else { a };
    let b = if b.is_empty() { "unknown album".to_string() } else { b };
    format!("{a}\0{b}")
}

/// 专辑内顺序：碟号 → 轨号 → 标题（大小写不敏感）。
pub fn sort_tracks(ts: &mut [&mut Track]) {
    ts.sort_by(|a, b| {
        a.disc_no
            .cmp(&b.disc_no)
            .then(a.track_no.cmp(&b.track_no))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
}

/// 同名的两份文件谁更值得保留：码率优先，其次格式，最后文件大小。
pub fn better_quality(a: &Track, b: &Track) -> bool {
    if a.bitrate != b.bitrate {
        return a.bitrate > b.bitrate;
    }
    if a.format != b.format {
        return matches!(a.format.as_str(), "flac" | "wav");
    }
    a.size > b.size
}

/// 判定「默认或常见弱口令」：长度不足 8 位，或命中常见口令表。
pub fn is_weak_password(pw: &str) -> bool {
    let pw = pw.trim().to_lowercase();
    if pw.chars().count() < 8 {
        return true;
    }
    matches!(
        pw.as_str(),
        "admin"
            | "admin123"
            | "administrator"
            | "password"
            | "password1"
            | "12345678"
            | "123456789"
            | "1234567890"
            | "qwertyui"
            | "tingyu"
            | "feiniu"
            | "music"
    )
}

/// 音频扩展名 → 规范格式名（与 Go 版 `isAudioExt` 一致）。
pub fn audio_format(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp3" => "mp3",
        "flac" => "flac",
        "m4a" | "mp4" | "aac" | "m4b" => "m4a",
        "wav" => "wav",
        "ogg" | "oga" => "ogg",
        "opus" => "opus",
        "ape" => "ape",
        "wma" => "wma",
        "dsf" | "dff" => "dsf",
        "aif" | "aiff" => "aiff",
        _ => return None,
    })
}

impl Track {
    /// 排序比较器，供外部按需复用。
    pub fn order(a: &Track, b: &Track) -> Ordering {
        a.disc_no
            .cmp(&b.disc_no)
            .then(a.track_no.cmp(&b.track_no))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_16_hex() {
        let a = short_id("Music/Album/01.flac");
        assert_eq!(a.len(), 16);
        assert_eq!(a, short_id("Music/Album/01.flac"));
        assert_ne!(a, short_id("Music/Album/02.flac"));
    }

    #[test]
    fn norm_key_falls_back_to_unknown() {
        assert_eq!(norm_key("  ", ""), "unknown artist\0unknown album");
        assert_eq!(norm_key("A", "B"), "a\0b");
    }

    #[test]
    fn weak_password_rules() {
        assert!(is_weak_password("admin"));
        assert!(is_weak_password("1234567"));
        assert!(!is_weak_password("Str0ng-Passphrase"));
    }

    #[test]
    fn settings_roundtrip_keeps_legacy_key() {
        let s = Settings::default();
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"autosave_preview\":false"));
        assert!(j.contains("\"scanInterval\":\"0\""));
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.trash_days, 30);
    }

    #[test]
    fn track_json_uses_go_field_names() {
        let t = Track::default();
        let j = serde_json::to_string(&t).unwrap();
        for k in ["\"relPath\"", "\"trackNo\"", "\"albumArtist\"", "\"coverKey\"", "\"addedAt\""] {
            assert!(j.contains(k), "missing {k} in {j}");
        }
        assert!(!j.contains("\"hidden\""), "omitempty semantics broken: {j}");
    }
}
