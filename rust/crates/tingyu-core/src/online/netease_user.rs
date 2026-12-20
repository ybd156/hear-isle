//! 网易云用户 / 用户歌单 / 歌单曲目分页。
//!
//! 网易云是唯一支持「搜用户 / 看用户空间歌单」的源；歌单曲目分页则对所有源
//! 可用：网易云走源层的 `playlist_tracks_page`（按 `trackIds` 切片后分批
//! `song/detail` 补详情，不再被 1000 首截断），其余源回退为整单取回后本地切片。

use std::time::Duration;

use tingyu_sources::{
    ErrorKind, Playlist, PlaylistTrack, PlaylistTracksPage, UserPlaylistPage, UserSearchPage,
    KEY_WY,
};

use crate::online::error::{OnlineError, OnlineResult};
use crate::online::Online;

/// 用户搜索 / 用户歌单的硬超时：源层请求卡住时，接口最多等这么久就返回兜底空页。
pub const USER_API_TIMEOUT: Duration = Duration::from_secs(10);
/// 歌单曲目分页的硬超时（一页最多 500 首，需要多批 song/detail 补齐）。
pub const PLAYLIST_PAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// 上游超时/网络/5xx/解析类失败可以降级为空页；参数错、未知源等照常抛出。
fn degradable(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Network
            | ErrorKind::Upstream(_)
            | ErrorKind::Parse
            | ErrorKind::Budget
            | ErrorKind::Io
    )
}

/// 兜底空用户搜索页（正确回显 limit/offset，total=0、has_more=false）。
pub fn empty_user_search_page(limit: usize, offset: usize) -> UserSearchPage {
    UserSearchPage {
        items: Vec::new(),
        total: 0,
        limit,
        offset,
        has_more: false,
    }
}

/// 兜底空用户歌单页。
pub fn empty_user_playlist_page(limit: usize, offset: usize) -> UserPlaylistPage {
    UserPlaylistPage {
        items: Vec::new(),
        more: false,
        limit,
        offset,
    }
}

/// 用户搜索默认/最大单页条数。
pub const USER_SEARCH_DEFAULT_LIMIT: usize = 20;
pub const USER_SEARCH_MAX_LIMIT: usize = 50;
/// 用户歌单默认/最大单页条数。
pub const USER_PLAYLIST_DEFAULT_LIMIT: usize = 30;
pub const USER_PLAYLIST_MAX_LIMIT: usize = 100;
/// 歌单曲目分页默认/最大单页条数。
pub const PLAYLIST_TRACKS_DEFAULT_LIMIT: usize = 100;
pub const PLAYLIST_TRACKS_MAX_LIMIT: usize = 500;

fn clamp_limit(limit: usize, default: usize, max: usize) -> usize {
    if limit == 0 {
        default.clamp(1, max)
    } else {
        limit.clamp(1, max)
    }
}

/// 搜索网易云用户：`keyword` 为空直接报参数错。
pub async fn search_users(
    online: &Online,
    keyword: &str,
    limit: usize,
    offset: usize,
) -> OnlineResult<UserSearchPage> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Err(OnlineError::validation("缺少用户搜索关键词"));
    }
    let limit = clamp_limit(limit, USER_SEARCH_DEFAULT_LIMIT, USER_SEARCH_MAX_LIMIT);
    let src = online
        .registry
        .get(KEY_WY)
        .ok_or_else(|| OnlineError::not_found("未知在线音源：wy"))?;
    let page = match tokio::time::timeout(
        USER_API_TIMEOUT,
        src.search_users(&online.ctx, kw, limit, offset),
    )
    .await
    {
        Ok(Ok(page)) => page,
        Ok(Err(e)) if degradable(e.kind()) => empty_user_search_page(limit, offset),
        Ok(Err(e)) => return Err(OnlineError::from(e)),
        Err(_) => empty_user_search_page(limit, offset),
    };
    Ok(page)
}

/// 用户空间歌单列表（网易云）。
pub async fn user_playlists(
    online: &Online,
    uid: &str,
    limit: usize,
    offset: usize,
) -> OnlineResult<UserPlaylistPage> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err(OnlineError::validation("缺少用户 uid"));
    }
    let limit = clamp_limit(limit, USER_PLAYLIST_DEFAULT_LIMIT, USER_PLAYLIST_MAX_LIMIT);
    let src = online
        .registry
        .get(KEY_WY)
        .ok_or_else(|| OnlineError::not_found("未知在线音源：wy"))?;
    let page = match tokio::time::timeout(
        USER_API_TIMEOUT,
        src.user_playlists(&online.ctx, uid, limit, offset),
    )
    .await
    {
        Ok(Ok(page)) => page,
        Ok(Err(e)) if degradable(e.kind()) => empty_user_playlist_page(limit, offset),
        Ok(Err(e)) => return Err(OnlineError::from(e)),
        Err(_) => empty_user_playlist_page(limit, offset),
    };
    Ok(page)
}

/// 把整张歌单按 `limit/offset` 切片（非网易云源的通用回退）。
pub fn slice_playlist(
    source: &str,
    id: &str,
    pl: Playlist,
    limit: usize,
    offset: usize,
) -> PlaylistTracksPage {
    let limit = clamp_limit(limit, PLAYLIST_TRACKS_DEFAULT_LIMIT, PLAYLIST_TRACKS_MAX_LIMIT);
    let total = pl.total.unwrap_or(pl.tracks.len() as u64).max(pl.tracks.len() as u64);
    let start = offset.min(pl.tracks.len());
    let end = start.saturating_add(limit).min(pl.tracks.len());
    let items: Vec<PlaylistTrack> = pl.tracks[start..end].to_vec();
    let has_more = (end as u64) < total;
    PlaylistTracksPage {
        source: source.to_string(),
        id: id.to_string(),
        name: pl.name,
        cover: pl.cover,
        items,
        total,
        limit,
        offset,
        has_more,
        creator_nickname: pl.creator_nickname,
        creator_avatar: pl.creator_avatar,
        creator_id: pl.creator_id,
    }
}

/// 歌单曲目分页：`source` 为空默认网易云。
pub async fn playlist_tracks_page(
    online: &Online,
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
) -> OnlineResult<PlaylistTracksPage> {
    let id = id.trim();
    if id.is_empty() {
        return Err(OnlineError::validation("缺少歌单 id"));
    }
    let source = source.trim();
    let source = if source.is_empty() { KEY_WY } else { source };
    let limit = clamp_limit(limit, PLAYLIST_TRACKS_DEFAULT_LIMIT, PLAYLIST_TRACKS_MAX_LIMIT);
    let src = online
        .registry
        .get(source)
        .ok_or_else(|| OnlineError::not_found(format!("未知在线音源：{source}")))?;
    let fut = async {
        match src
            .playlist_tracks_page(&online.ctx, id, limit, offset)
            .await
        {
            Ok(mut page) => {
                page.source = source.to_string();
                Ok(page)
            }
            Err(e) if e.kind() == tingyu_sources::ErrorKind::Unsupported => {
                let pl = src.playlist(&online.ctx, id).await.map_err(OnlineError::from)?;
                Ok(slice_playlist(source, id, pl, limit, offset))
            }
            Err(e) => Err(OnlineError::from(e)),
        }
    };
    match tokio::time::timeout(PLAYLIST_PAGE_TIMEOUT, fut).await {
        Ok(result) => result,
        Err(_) => Err(OnlineError::budget(format!(
            "歌单曲目加载超时（{}s），请稍后重试",
            PLAYLIST_PAGE_TIMEOUT.as_secs()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> PlaylistTrack {
        PlaylistTrack {
            source: "kw".to_string(),
            id: id.to_string(),
            name: format!("t{id}"),
            ..Default::default()
        }
    }

    #[test]
    fn clamp_limit_falls_back_on_zero() {
        assert_eq!(clamp_limit(0, 20, 50), 20);
        assert_eq!(clamp_limit(999, 20, 50), 50);
        assert_eq!(clamp_limit(7, 20, 50), 7);
    }

    #[test]
    fn slice_playlist_pages_with_total() {
        let tracks: Vec<PlaylistTrack> = (1..=25).map(|i| track(&i.to_string())).collect();
        let pl = Playlist {
            name: "pl".into(),
            cover: "c".into(),
            count: tracks.len(),
            tracks,
            total: Some(25),
            creator_nickname: "创建者".into(),
            creator_avatar: "https://a.jpg".into(),
            creator_id: "42".into(),
        };
        let p1 = slice_playlist("kw", "9", pl.clone(), 10, 0);
        assert_eq!(p1.items.len(), 10);
        assert_eq!(p1.items[0].id, "1");
        assert_eq!(p1.total, 25);
        assert!(p1.has_more);
        assert_eq!(p1.creator_nickname, "创建者");
        assert_eq!(p1.creator_avatar, "https://a.jpg");
        assert_eq!(p1.creator_id, "42");
        let p3 = slice_playlist("kw", "9", pl, 10, 20);
        assert_eq!(p3.items.len(), 5);
        assert_eq!(p3.items[4].id, "25");
        assert!(!p3.has_more);
        assert_eq!(p3.source, "kw");
    }

    #[test]
    fn slice_playlist_out_of_range_is_empty() {
        let pl = Playlist {
            tracks: vec![track("1")],
            total: Some(1),
            ..Default::default()
        };
        let p = slice_playlist("kw", "9", pl, 10, 99);
        assert!(p.items.is_empty());
        assert!(!p.has_more);
    }

    #[test]
    fn empty_pages_echo_limit_and_offset() {
        let s = empty_user_search_page(20, 40);
        assert!(s.items.is_empty());
        assert_eq!(s.total, 0);
        assert!(!s.has_more);
        assert_eq!((s.limit, s.offset), (20, 40));
        let p = empty_user_playlist_page(30, 60);
        assert!(p.items.is_empty());
        assert!(!p.more);
        assert_eq!((p.limit, p.offset), (30, 60));
    }

    #[test]
    fn degradable_covers_upstream_timeouts_but_not_validation() {
        assert!(degradable(ErrorKind::Network));
        assert!(degradable(ErrorKind::Upstream(503)));
        assert!(degradable(ErrorKind::Upstream(429)));
        assert!(degradable(ErrorKind::Parse));
        assert!(degradable(ErrorKind::Budget));
        assert!(degradable(ErrorKind::Io));
        assert!(!degradable(ErrorKind::Validation));
        assert!(!degradable(ErrorKind::Unsupported));
        assert!(!degradable(ErrorKind::NotFound));
    }

    #[test]
    fn timeout_constants_are_short_and_ordered() {
        assert_eq!(USER_API_TIMEOUT, Duration::from_secs(10));
        assert_eq!(PLAYLIST_PAGE_TIMEOUT, Duration::from_secs(15));
    }
}
