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

/// 虚拟实体的稳定 16-hex guid（与飞牛曲目的 guid 同形）。
///
/// 在线虚拟曲目的歌手/专辑没有本地索引 id；官方客户端模型会按 guid 分组、
/// 反序列化。缺 id 或空串会让整张列表被丢弃（参考项目实测结论），所以用
/// 种子 sha256 截 16 位给出稳定非空值。
pub fn fake_guid(seed: &str) -> String {
    sha256_prefix(seed.as_bytes(), 16)
}

fn sha256_prefix(data: &[u8], n: usize) -> String {
    let mut h = crate::sha256::Sha256::new();
    h.update(data);
    let bytes = h.finish();
    hex::encode(&bytes[..(n + 1) / 2]).chars().take(n).collect()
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
    let suffix = t.format.trim().trim_start_matches('.').to_ascii_lowercase();
    let is_virtual = !t.online_id.trim().is_empty();
    // 在线虚拟曲目实际取流最高是无损 FLAC（44.1 kHz / 16 bit / 999 kbps，源站没有
    // 无损时才降级），元数据按同一口径登记；老数据缺这些参数时也按该口径兜底，
    // 客户端信息页才不是一片「—」，音质标签也不会显示成 MP3 128kbps。
    let bitrate_kbps = if t.bitrate > 0 {
        t.bitrate
    } else if is_virtual {
        999
    } else {
        0
    };
    let sample_rate = if t.sample_rate > 0 {
        t.sample_rate
    } else if is_virtual {
        44100
    } else {
        0
    };
    let channels = if t.channels > 0 {
        t.channels
    } else if is_virtual {
        2
    } else {
        0
    };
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
    // 在线虚拟曲目没有本地文件：给一个官方形态的虚拟文件名（无斜杠、保留格式
    // 后缀），否则它父路径会被当成真实目录；path 非空也是客户端列表/播放所需。
    let path = if t.online_id.trim().is_empty() {
        t.rel_path.clone()
    } else {
        let ext = if suffix.is_empty() { "flac" } else { suffix.as_str() };
        format!("{}.{}", sha256_prefix(t.id.as_bytes(), 32), ext)
    };
    let codec = if suffix.is_empty() {
        "flac".to_string()
    } else {
        suffix.clone()
    };
    json!({
        "format": t.format,
        "suffix": suffix,
        "codec": codec,
        "container": codec,
        "path": path,
        "size": t.size,
        "bitrate": bitrate_kbps.saturating_mul(1000),
        "bitrateKbps": bitrate_kbps,
        "sampleRate": sample_rate,
        "channels": channels,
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
        let is_virtual = !t.online_id.trim().is_empty();
        // 飞牛协议的时间戳是 **秒**（Unix 秒）：FnMusic 客户端用
        // `Instant.ofEpochSecond(createdAt)` 渲染「添加日期」，发毫秒会显示成
        // 五万多年后的日期。只有 `audioSpec.duration` / `track.duration` 是毫秒。
        let ts = t.added_at;
        let updated_ms = if t.mtime > 0 { t.mtime } else { ts };
        let has_track_cover = (t.has_cover && !t.cover_key.is_empty())
            || (is_virtual && !t.online_cover.trim().is_empty());
        // 在线曲目歌单封面：track_<id> 由 static/cover 走 online_cover 代取。
        let album_cover = if !t.album_id.trim().is_empty() {
            self.album_cover_value(&t.album_id, &t.cover_key)
        } else if has_track_cover {
            json!(format!("track_{}", t.id))
        } else {
            Value::Null
        };
        // 官方 App 的曲目模型解析严格：artists 非空、每项带整数时间戳和
        // 非空 guid，album 带完整可空字段 —— 缺字段会被整列表丢弃。
        let artist_name = if t.artist.trim().is_empty() {
            "未知艺术家".to_string()
        } else {
            t.artist.trim().to_string()
        };
        let has_artist_id = !t.artist_id.trim().is_empty();
        let artist_id = if has_artist_id {
            t.artist_id.clone()
        } else {
            fake_guid(&format!("artist:{}:{}", t.id, artist_name))
        };
        let (track_count, album_count) = if has_artist_id {
            let tracks = self.st.lib.artist_tracks(&t.artist_id);
            let mut ids: Vec<&str> = tracks.iter().map(|x| x.album_id.as_str()).collect();
            ids.sort_unstable();
            ids.dedup();
            (tracks.len() as i32, ids.len() as i32)
        } else {
            (0i32, 0i32)
        };
        let artist_cover = if has_artist_id {
            cover_id(
                "artist",
                &artist_id,
                self.artist_has_cover(&artist_id, &t.artist),
            )
        } else {
            Value::Null
        };
        let artists = vec![json!({
            "guid": artist_id,
            "name": artist_name,
            "coverId": artist_cover,
            "trackCount": track_count,
            "albumCount": album_count,
            "createdAt": ts,
            "updatedAt": ts,
        })];
        let album_name = if t.album.trim().is_empty() {
            "未知专辑".to_string()
        } else {
            t.album.trim().to_string()
        };
        let has_album_id = !t.album_id.trim().is_empty();
        let album_id = if has_album_id {
            t.album_id.clone()
        } else {
            fake_guid(&format!("album:{}:{}", t.id, album_name))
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
            "coverId": cover_id("track", &t.id, has_track_cover),
            "year": if t.year > 0 { json!(t.year) } else { Value::Null },
            "discNo": if t.disc_no > 0 { json!(t.disc_no) } else { Value::Null },
            "trackNo": if t.track_no > 0 { json!(t.track_no) } else { Value::Null },
            "duration": t.duration.saturating_mul(1000),
            "isCue": false,
            "createdAt": ts,
            "updatedAt": updated_ms,
            "album": {
                "guid": album_id,
                "name": album_name,
                "coverId": album_cover,
                "releaseDate": if t.year > 0 { json!(t.year) } else { Value::Null },
                "barcode": Value::Null,
                "trackCount": if has_album_id { self.st.lib.album_tracks(&t.album_id).len() } else { 0 },
                "createdAt": ts,
                "updatedAt": ts,
            },
            "artists": artists,
            "isFavorite": self.favorite(&t.id),
            "hasLyric": !t.lyric_path.trim().is_empty() || is_virtual,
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
            "createdAt": a.added_at,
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

    /// Lyric：`{guid,content,trans,isLRC,offset}`。
    pub fn lyric(&self, guid: &str, content: &str, trans: &str) -> Value {
        json!({
            "guid": guid,
            "content": content,
            "trans": trans,
            "isLRC": content.contains('[') && content.contains(']'),
            "offset": 0,
        })
    }
}
