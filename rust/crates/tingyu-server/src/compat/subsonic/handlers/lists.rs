//! 列表类端点：getAlbumList(2) / getRandomSongs / getNowPlaying / getStarred(2)。
//!
//! 几个刻意的选择：
//!
//! - `getAlbumList` 的分页默认 `size=50`（旧版如此，规范是 10）。规范默认值会让
//!   客户端首屏只剩 10 张，属于可见回归，因此保留旧值并记录在回执里。
//! - `getAlbumList`（v1）也写 `<albumList2>`：旧版两条路由共用同一个 encoder，
//!   客户端已经在读 `albumList2`。
//! - 星标只有「曲目级」数据（`Store::favorites`），专辑/艺术家星标由曲目**派生**：
//!   含星标曲目的专辑、这些专辑的艺术家。旧版连派生都只给了专辑，这里补上艺术家。
//! - `random` 用自带的 LCG 洗牌而不是引 rand：只要「每次请求顺序不同」，
//!   不引入依赖、不依赖系统熵。

use axum::response::Response;
use tingyu_core::{Album, Track};

use super::super::model::*;
use super::Ctx;

/// 旧版默认分页大小（规范是 10，故意保留 50）。
const DEFAULT_ALBUM_SIZE: i32 = 50;

pub async fn get_album_list2(cx: &Ctx<'_>) -> Response {
    album_list(cx)
}

pub async fn get_album_list(cx: &Ctx<'_>) -> Response {
    album_list(cx)
}

fn album_list(cx: &Ctx<'_>) -> Response {
    let kind = {
        let t = cx.p.trimmed("type");
        if t.is_empty() {
            "alphabeticalByName".to_string()
        } else {
            t
        }
    };
    let size = cx.p.int("size", DEFAULT_ALBUM_SIZE).clamp(1, 500) as usize;
    let offset = cx.p.int("offset", 0).max(0) as usize;

    let albums: Vec<Album> = match kind.as_str() {
        "newest" => all_albums(cx, "recent"),
        "alphabeticalByArtist" => all_albums(cx, "artist"),
        "alphabeticalByName" => all_albums(cx, "name"),
        "random" => {
            let mut list = all_albums(cx, "name");
            shuffle(&mut list, crate::util::now_unix() as u64);
            list
        }
        "recent" => recent_albums(cx),
        "frequent" => frequent_albums(cx),
        "starred" => starred_albums(cx),
        "byYear" => {
            let from = cx.p.int("fromYear", 0);
            let to = cx.p.int("toYear", 0);
            all_albums(cx, "name")
                .into_iter()
                .filter(|a| in_year_range(a.year, from, to))
                .collect()
        }
        "byGenre" => {
            let genre = cx.p.trimmed("genre");
            all_albums(cx, "name")
                .into_iter()
                .filter(|a| genre.is_empty() || a.genre.eq_ignore_ascii_case(&genre))
                .collect()
        }
        // highest（按播放次数评分）：本库没有评分数据，退化成按名字排序。
        _ => all_albums(cx, "name"),
    };

    let page: Vec<SubAlbum> = albums
        .iter()
        .skip(offset)
        .take(size)
        .map(|a| album_of(a, &[]))
        .collect();
    cx.ok_with(|env| {
        env.album_list2 = Some(SubAlbumList { album: page });
    })
}

fn all_albums(cx: &Ctx<'_>, sort: &str) -> Vec<Album> {
    cx.st.lib.albums(sort, usize::MAX, 0).items
}

fn in_year_range(year: i32, from: i32, to: i32) -> bool {
    if from > 0 && year < from {
        return false;
    }
    if to > 0 && year > to {
        return false;
    }
    true
}

/// 「最近播放」专辑：按播放历史里**第一次出现**的顺序。
fn recent_albums(cx: &Ctx<'_>) -> Vec<Album> {
    let mut ids: Vec<String> = Vec::new();
    for h in cx.st.coll.history(cx.user(), 500) {
        let Some(t) = cx.st.lib.track(&h.track_id) else {
            continue;
        };
        if t.album_id.is_empty() || ids.iter().any(|x| x == &t.album_id) {
            continue;
        }
        ids.push(t.album_id);
    }
    ids.iter().filter_map(|id| cx.st.lib.album(id)).collect()
}

/// 「最常播放」专辑：按播放历史计数降序。
fn frequent_albums(cx: &Ctx<'_>) -> Vec<Album> {
    let mut counts: Vec<(String, i32)> = Vec::new();
    for h in cx.st.coll.history(cx.user(), 500) {
        let Some(t) = cx.st.lib.track(&h.track_id) else {
            continue;
        };
        if t.album_id.is_empty() {
            continue;
        }
        match counts.iter_mut().find(|(id, _)| id == &t.album_id) {
            Some(slot) => slot.1 += 1,
            None => counts.push((t.album_id, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.iter().filter_map(|(id, _)| cx.st.lib.album(id)).collect()
}

/// 星标（派生）：含星标曲目的专辑，保持星标时间倒序。
fn starred_albums(cx: &Ctx<'_>) -> Vec<Album> {
    let mut ids: Vec<String> = Vec::new();
    for t in cx.st.coll.favorites(cx.user()).items {
        if t.album_id.is_empty() || ids.iter().any(|x| x == &t.album_id) {
            continue;
        }
        ids.push(t.album_id);
    }
    ids.iter().filter_map(|id| cx.st.lib.album(id)).collect()
}

pub async fn get_random_songs(cx: &Ctx<'_>) -> Response {
    let size = cx.p.int("size", 10).clamp(1, 500) as usize;
    let genre = cx.p.trimmed("genre");
    let from = cx.p.int("fromYear", 0);
    let to = cx.p.int("toYear", 0);
    let mut pool: Vec<Track> = cx
        .st
        .db
        .visible_tracks()
        .into_iter()
        .filter(|t| genre.is_empty() || t.genre.eq_ignore_ascii_case(&genre))
        .filter(|t| in_year_range(t.year, from, to))
        .collect();
    let seed = (crate::util::now_unix() as u64) ^ (pool.len() as u64);
    shuffle(&mut pool, seed);
    pool.truncate(size);
    cx.ok_with(|env| {
        env.random_songs = Some(SubSongList {
            song: pool.iter().map(song_of).collect(),
        });
    })
}

/// 正在播放：取播放历史里最近 5 分钟内的记录，同一曲目只留最新一条。
///
/// 没有 playerId 概念（本服务不区分播放器），恒 0；`playerName` 留空。
pub async fn get_now_playing(cx: &Ctx<'_>) -> Response {
    let now = crate::util::now_unix();
    let mut entries: Vec<SubNowPlayingEntry> = Vec::new();
    for h in cx.st.coll.history("", 500) {
        if h.at <= 0 || now - h.at > 300 {
            continue;
        }
        if entries.iter().any(|e| e.song.id == h.track_id) {
            continue;
        }
        let Some(t) = cx.st.lib.track(&h.track_id) else {
            continue;
        };
        entries.push(SubNowPlayingEntry {
            song: song_of(&t),
            username: h.user.clone(),
            minutes_ago: ((now - h.at) / 60).max(0) as i32,
            player_id: 0,
            player_name: String::new(),
        });
    }
    cx.ok_with(|env| {
        env.now_playing = Some(SubNowPlaying { entry: entries });
    })
}

pub async fn get_starred2(cx: &Ctx<'_>) -> Response {
    starred(cx)
}

/// v1 的 `getStarred` 同样写 `starred2`（旧版共用编码器）。
pub async fn get_starred(cx: &Ctx<'_>) -> Response {
    starred(cx)
}

fn starred(cx: &Ctx<'_>) -> Response {
    let songs = cx.st.coll.favorites(cx.user()).items;
    let mut album_ids: Vec<String> = Vec::new();
    let mut artist_ids: Vec<String> = Vec::new();
    for t in &songs {
        if !t.album_id.is_empty() && !album_ids.iter().any(|x| x == &t.album_id) {
            album_ids.push(t.album_id.clone());
        }
        if !t.artist_id.is_empty() && !artist_ids.iter().any(|x| x == &t.artist_id) {
            artist_ids.push(t.artist_id.clone());
        }
    }
    let albums: Vec<SubAlbum> = album_ids
        .iter()
        .filter_map(|id| cx.st.lib.album(id))
        .map(|a| album_of(&a, &[]))
        .collect();
    let artists: Vec<SubArtist> = artist_ids
        .iter()
        .filter_map(|id| cx.st.lib.artist(id))
        .map(|a| artist_of(&a))
        .collect();
    cx.ok_with(|env| {
        env.starred2 = Some(SubStarred2 {
            artist: artists,
            album: albums,
            song: songs.iter().map(song_of).collect(),
        });
    })
}

/// 确定性洗牌：给定 seed，LCG 跑 Fisher-Yates。
fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed | 1;
    for i in (1..items.len()).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = ((state >> 33) as usize) % (i + 1);
        items.swap(i, j);
    }
}
