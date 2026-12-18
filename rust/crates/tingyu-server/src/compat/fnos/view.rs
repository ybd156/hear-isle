//! 领域模型 → 飞牛 JSON。
//!
//! 字段名就是契约（`docs/fnos-api-spec.md` §3）。这里只做「形状转换」，不查库、
//! 不算业务：需要的冗余值（`isFavorite`、`accessStatus`、`trackCount`）要么由
//! domain 层已经算好，要么在这里做一次 O(1) 读取。

use serde_json::{json, Value};
use tingyu_core::{Album, Artist, Track};

use crate::domain::Genre;
use crate::state::AppState;

/// 音频失效（客户端按灰条显示）。0 = 正常，3 = 文件失效/已删除。
pub const ACCESS_OK: i64 = 0;
pub const ACCESS_MISSING: i64 = 3;

/// 曲目文件是否还在。在线虚拟曲目没有本地文件，但不算失效。
pub fn access_status(t: &Track) -> i64 {
    if !t.online_id.trim().is_empty() {
        return ACCESS_OK;
    }
    let p = t.path.trim();
    if p.is_empty() || !std::path::Path::new(p).is_file() {
        return ACCESS_MISSING;
    }
    ACCESS_OK
}

/// 带类型前缀的 coverId：`track_<guid>` / `album_<guid>` / …
pub fn cover_id(kind: &str, guid: &str, has: bool) -> Value {
    if has && !guid.trim().is_empty() {
        json!(format!("{kind}_{guid}"))
    } else {
        Value::Null
    }
}

/// 容器是否无损（Go `compat.go:1108 isLosslessFormat`）：只看格式后缀。
pub fn is_lossless_format(format: &str) -> bool {
    let f = format.trim().trim_start_matches('.').to_ascii_lowercase();
    matches!(
        f.as_str(),
        "flac" | "ape" | "wav" | "alac" | "dsf" | "dff" | "aiff"
    )
}

/// 技术参数块 —— Go `compatAudioSpec`（`compat.go:848-873`）的逐字段实现。
///
/// **全层唯一一份**。Go 的注释（`compat.go:845-847`）就是这条规矩的出处：
/// 以前 `track/list`、`track/metadata`、`track/audio-info` 三处各写一份，
/// bitrate 一边 bps 一边 kbps，客户端「歌曲信息」页里码率/位深/大小时有时无。
///
/// 所以这里的 `duration` 是**毫秒**、`bitrate` 是 **bps**（客户端会再除 1000
/// 显示 kbps），`bitsPerSample` 与 `bitDepth` 都是解码深度（有损格式补 16）。
/// 内嵌的 `track.audioSpec` 和 `audio-info` 顶层那份必须逐字相同 —— 两处都调
/// 这个函数，谁也别再各拼一次。
pub fn audio_spec(t: &Track) -> Value {
    let lossless = is_lossless_format(&t.format);
    // 有损格式的位深标签里通常不写（mp3 根本没有），但客户端信息页会留一格空白；
    // 按 16bit 展示与所有播放器一致，无损值缺失时不猜（Go `compat.go:852-855`）。
    let depth = if t.bits_per_sample > 0 {
        t.bits_per_sample
    } else if lossless {
        0
    } else {
        16
    };
    // 路径统一成 `/` 分隔：客户端是跨平台的，反斜杠在它的正则里会被当转义符。
    let file_path = t.path.replace('\\', "/");
    let folder = std::path::Path::new(&file_path)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    json!({
        "format": t.format,
        "suffix": t.format.trim().trim_start_matches('.').to_ascii_lowercase(),
        "path": t.rel_path,
        "size": t.size,
        "bitrate": t.bitrate.saturating_mul(1000),
        "bitrateKbps": t.bitrate,
        "sampleRate": t.sample_rate,
        "channels": t.channels,
        "bitsPerSample": depth,
        "bitDepth": depth,
        "duration": t.duration.saturating_mul(1000),
        "lossless": lossless,
        "isLossless": lossless,
        "filePath": file_path,
        "folderPath": folder,
    })
}

/// 剥掉 `track_` / `playlist_` 等前缀，拿回裸 guid。
pub fn strip_cover_prefix(raw: &str) -> &str {
    let s = raw.trim();
    for p in ["track_", "album_", "artist_", "playlist_", "genre_", "cover_"] {
        if let Some(rest) = s.strip_prefix(p) {
            return rest;
        }
    }
    s
}

/// 带用户上下文的视图转换器：`isFavorite` 跟着当前用户走。
pub struct View<'a> {
    pub st: &'a AppState,
    pub user: &'a str,
}

impl<'a> View<'a> {
    pub fn new(st: &'a AppState, user: &'a str) -> Self {
        Self { st, user }
    }

    fn favorite(&self, track_id: &str) -> bool {
        self.st.db.favorites(self.user).contains_key(track_id)
    }

    /// Track（含 `audioSpec`、`album`、`artists`、`genres`）。
    pub fn track(&self, t: &Track) -> Value {
        let album_cover = if t.album_id.is_empty() {
            Value::Null
        } else {
            self.album_cover_value(&t.album_id, &t.cover_key)
        };
        let artists: Vec<Value> = if t.artist.trim().is_empty() {
            Vec::new()
        } else {
            // 歌手/专辑的计数在派生索引里可能是 0，客户端会直接展示，现算一次。
            let (track_count, album_count) = if t.artist_id.trim().is_empty() {
                (0i32, 0i32)
            } else {
                let tracks = self.st.lib.artist_tracks(&t.artist_id);
                let mut ids: Vec<&str> = tracks.iter().map(|x| x.album_id.as_str()).collect();
                ids.sort_unstable();
                ids.dedup();
                (tracks.len() as i32, ids.len() as i32)
            };
            vec![json!({
                "guid": t.artist_id,
                "name": t.artist,
                "coverId": cover_id("artist", &t.artist_id, self.artist_has_cover(&t.artist_id, &t.artist)),
                "trackCount": track_count,
                "albumCount": album_count,
            })]
        };
        let genres: Vec<Value> = if t.genre.trim().is_empty() {
            Vec::new()
        } else {
            vec![json!({
                "guid": t.genre,
                "name": t.genre,
                "coverId": Value::Null,
                "trackCount": 0,
                "createdAt": 0,
                "updatedAt": 0,
            })]
        };
        json!({
            "guid": t.id,
            "title": t.title,
            "coverId": cover_id("track", &t.id, t.has_cover && !t.cover_key.is_empty()),
            "year": t.year,
            "discNo": t.disc_no,
            "trackNo": t.track_no,
            "duration": t.duration,
            "isCue": false,
            "createdAt": t.added_at.saturating_mul(1000),
            "updatedAt": t.mtime.saturating_mul(1000),
            "album": {
                "guid": t.album_id,
                "name": if t.album.trim().is_empty() { "未知专辑" } else { t.album.trim() },
                "coverId": album_cover,
                "releaseDate": t.year,
                "trackCount": if t.album_id.trim().is_empty() { 0 } else { self.st.lib.album_tracks(&t.album_id).len() },
                "createdAt": t.added_at.saturating_mul(1000),
            },
            "artists": artists,
            "isFavorite": self.favorite(&t.id),
            "hasLyric": !t.lyric_path.trim().is_empty(),
            "audioSpec": audio_spec(t),
            "isrc": Value::Null,
            "genres": genres,
            "accessStatus": access_status(t),
        })
    }

    /// 搜索结果里的曲目：Track + `score`。
    pub fn scored_track(&self, t: &Track, score: f64) -> Value {
        let mut v = self.track(t);
        if let Some(obj) = v.as_object_mut() {
            obj.insert("score".to_string(), json!(score));
        }
        v
    }

    fn album_cover_value(&self, album_id: &str, track_cover: &str) -> Value {
        if !track_cover.is_empty() {
            return json!(format!("album_{album_id}"));
        }
        match self.st.lib.album(album_id) {
            Some(a) if !a.cover_key.is_empty() || !a.cover.is_empty() => {
                json!(format!("album_{album_id}"))
            }
            _ => Value::Null,
        }
    }

    /// 歌手有没有可用头像：本地封面 key、派生封面，或任一张带封面的专辑。
    fn artist_has_cover(&self, artist_id: &str, name: &str) -> bool {
        if let Some(a) = self.st.lib.artist(artist_id) {
            if !a.cover_key.trim().is_empty() || !a.cover.trim().is_empty() {
                return true;
            }
        }
        self.st.lib.artist_cover_fallback(name).is_some()
    }

    pub fn album(&self, a: &Album) -> Value {
        // 派生索引里的计数可能是 0（重建索引时只做分组），取不到就现算。
        let track_count = if a.track_count > 0 {
            a.track_count
        } else {
            self.st.lib.album_tracks(&a.id).len() as i32
        };
        json!({
            "guid": a.id,
            "name": a.name,
            "coverId": cover_id("album", &a.id, !a.cover_key.is_empty() || !a.cover.is_empty()),
            "releaseDate": a.year,
            "trackCount": track_count,
            "createdAt": a.added_at.saturating_mul(1000),
        })
    }

    pub fn artist(&self, a: &Artist) -> Value {
        let tracks = self.st.lib.artist_tracks(&a.id);
        let track_count = if a.track_count > 0 {
            a.track_count
        } else {
            tracks.len() as i32
        };
        let album_count = if a.album_count > 0 {
            a.album_count
        } else {
            let mut ids: Vec<&str> = tracks.iter().map(|t| t.album_id.as_str()).collect();
            ids.sort_unstable();
            ids.dedup();
            ids.len() as i32
        };
        json!({
            "guid": a.id,
            "name": a.name,
            "coverId": cover_id(
                "artist",
                &a.id,
                !a.cover_key.trim().is_empty()
                    || !a.cover.trim().is_empty()
                    || self.st.lib.artist_cover_fallback(&a.name).is_some(),
            ),
            "trackCount": track_count,
            "albumCount": album_count,
        })
    }

    pub fn genre(&self, g: &Genre) -> Value {
        json!({
            "guid": g.id,
            "name": g.name,
            "coverId": Value::Null,
            "trackCount": g.track_count,
            "createdAt": 0,
            "updatedAt": 0,
        })
    }

    /// Lyric：`{guid,content,isLRC,offset}`。
    pub fn lyric(&self, guid: &str, content: &str) -> Value {
        json!({
            "guid": guid,
            "content": content,
            "isLRC": content.contains('[') && content.contains(']'),
            "offset": 0,
        })
    }
}
