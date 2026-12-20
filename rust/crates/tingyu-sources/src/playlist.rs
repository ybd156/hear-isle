//! 歌单（对应 Python `do_playlist` / `do_playlist_search` / `_pl_int` / `_pl_text`）。
//!
//! 支持三源：网易云（默认）、酷我、酷狗。链接或纯 id 都能解析 —— 前端贴的是
//! `https://music.163.com/playlist?id=123456789` 这种整串，也可能只给数字。

use serde_json::Value;

use crate::{alias_of, normalize_source, Ctx, Playlist, PlaylistSearch, Registry, Result,
            SourceError};

/// 歌单 id 至少 5 位数字（同 Python `\d{5,}`）。
pub const MIN_PLAYLIST_ID_LEN: usize = 5;
/// 关键词长度上限（同 Python 的 60）。
pub const MAX_KEYWORD_CHARS: usize = 60;

/// 从链接或纯 id 里抠出第一段连续数字（≥5 位）。
pub fn extract_playlist_id(raw: &str) -> Option<String> {
    let mut run = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else {
            if run.len() >= MIN_PLAYLIST_ID_LEN {
                return Some(run);
            }
            run.clear();
        }
    }
    if run.len() >= MIN_PLAYLIST_ID_LEN {
        return Some(run);
    }
    None
}

/// 计数字段可能是 `"177"` 这种字符串，转不动就当 0。
pub fn pl_int(value: &Value) -> u64 {
    match value {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0),
        Value::String(s) => {
            let s = s.trim();
            if let Ok(v) = s.parse::<u64>() {
                v
            } else if let Ok(f) = s.parse::<f64>() {
                if f.is_finite() && f > 0.0 {
                    f as u64
                } else {
                    0
                }
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// 作者/名字字段有时是 dict、有时是空串，统一取成字符串。
pub fn pl_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            for key in ["nickname", "userName", "username", "name", "title"] {
                if let Some(Value::String(s)) = map.get(key) {
                    if !s.is_empty() {
                        return s.clone();
                    }
                }
            }
            String::new()
        }
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn require_source<'a>(
    registry: &'a Registry,
    class: &str,
) -> Result<std::sync::Arc<dyn crate::Source>> {
    registry.get_key(class).ok_or_else(|| {
        SourceError::unsupported(format!("source not available: {}", alias_of(class)))
    })
}

/// `/playlist`：解析歌单链接/ID，支持 netease / kuwo / kugou。
pub async fn do_playlist(
    ctx: &Ctx,
    registry: &Registry,
    raw: &str,
    source: &str,
) -> Result<Playlist> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(SourceError::api(400, "url or id is required"));
    }
    let pid = extract_playlist_id(raw)
        .ok_or_else(|| SourceError::api(400, "cannot find playlist id in url"))?;
    let class = normalize_source(source).unwrap_or(crate::KEY_WY);
    let class = match class {
        "KuwoMusicClient" => "KuwoMusicClient",
        "KugouMusicClient" => "KugouMusicClient",
        // Python 的其余分支都会落到网易云
        _ => "NeteaseMusicClient",
    };
    let src = require_source(registry, class)?;
    src.playlist(ctx, &pid).await
}

/// `/playlist/search`：按关键词搜歌单，支持 netease / kuwo / kugou。
pub async fn do_playlist_search(
    ctx: &Ctx,
    registry: &Registry,
    keyword: &str,
    limit: usize,
    source: &str,
) -> Result<PlaylistSearch> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Err(SourceError::api(400, "q is required"));
    }
    if kw.chars().count() > MAX_KEYWORD_CHARS {
        return Err(SourceError::api(400, "q is too long"));
    }
    let limit = limit.clamp(1, 50);
    let class = normalize_source(source).unwrap_or(crate::KEY_WY);
    if !matches!(
        class,
        "NeteaseMusicClient" | "KuwoMusicClient" | "KugouMusicClient"
    ) {
        return Err(SourceError::api(
            400,
            format!("playlist search not supported for {source}"),
        ));
    }
    let src = require_source(registry, class)?;
    let mut out = src.playlist_search(ctx, kw, limit).await?;
    if out.keyword.is_empty() {
        out.keyword = kw.to_string();
    }
    if out.count == 0 {
        out.count = out.items.len();
    }
    Ok(out)
}

/// 把歌单里的曲目数量收敛到 `playlist_max_tracks`（防御性截断）。
pub fn cap_tracks(mut playlist: Playlist, max: usize) -> Playlist {
    if max > 0 && playlist.tracks.len() > max {
        playlist.tracks.truncate(max);
    }
    playlist.count = playlist.tracks.len();
    playlist
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_id_from_netease_url() {
        assert_eq!(
            extract_playlist_id("https://music.163.com/playlist?id=24381616").as_deref(),
            Some("24381616")
        );
        assert_eq!(
            extract_playlist_id("https://y.qq.com/n/ryqq/playlist/8123456").as_deref(),
            Some("8123456")
        );
        assert_eq!(extract_playlist_id("24381616").as_deref(), Some("24381616"));
        // 太短不算
        assert_eq!(extract_playlist_id("id=1234"), None);
        assert_eq!(extract_playlist_id(""), None);
        assert_eq!(extract_playlist_id("no digits here"), None);
        // 取第一段足够长的
        assert_eq!(
            extract_playlist_id("id=12 then 987654").as_deref(),
            Some("987654")
        );
    }

    #[test]
    fn pl_int_handles_strings_and_floats() {
        assert_eq!(pl_int(&serde_json::json!(177)), 177);
        assert_eq!(pl_int(&serde_json::json!("177")), 177);
        assert_eq!(pl_int(&serde_json::json!("177.0")), 177);
        assert_eq!(pl_int(&serde_json::json!("abc")), 0);
        assert_eq!(pl_int(&serde_json::json!(null)), 0);
        assert_eq!(pl_int(&serde_json::json!(-5)), 0);
    }

    #[test]
    fn pl_text_unwraps_dicts() {
        assert_eq!(pl_text(&serde_json::json!("小明")), "小明");
        assert_eq!(
            pl_text(&serde_json::json!({"nickname": "阿杰", "userId": 1})),
            "阿杰"
        );
        assert_eq!(
            pl_text(&serde_json::json!({"userName": "jay"})),
            "jay"
        );
        assert_eq!(pl_text(&serde_json::json!({"foo": 1})), "");
        assert_eq!(pl_text(&serde_json::json!(null)), "");
        assert_eq!(pl_text(&serde_json::json!(42)), "42");
    }

    #[test]
    fn cap_tracks_truncates_and_recounts() {
        let playlist = Playlist {
            name: "p".into(),
            cover: "c".into(),
            count: 5,
            tracks: (0..5)
                .map(|i| crate::PlaylistTrack {
                    id: i.to_string(),
                    ..Default::default()
                })
                .collect(),
            total: None,
            ..Default::default()
        };
        let capped = cap_tracks(playlist, 3);
        assert_eq!(capped.tracks.len(), 3);
        assert_eq!(capped.count, 3);
        // max=0 视为不限制
        let playlist = Playlist {
            count: 2,
            tracks: (0..2)
                .map(|i| crate::PlaylistTrack {
                    id: i.to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(cap_tracks(playlist, 0).tracks.len(), 2);
    }
}
