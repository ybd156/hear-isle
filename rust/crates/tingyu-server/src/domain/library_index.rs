//! 读路径索引：`/api/albums`、`/api/artists`、`/api/search` 的预计算键。
//!
//! # 为什么要它
//!
//! 改前这三条路径每请求都做「整份 clone + 逐条 `to_lowercase()` + 全表比较」：
//!
//! - `/api/albums`：`Db::albums()` 整份 clone → 比较器里再 `to_lowercase()` →
//!   **每个**专辑跑一次 `tracks_of_album` 补封面（不管它在不在当前页）；
//! - `/api/artists`：同上（少了封面那一段）；
//! - `/api/search`：`visible_tracks()` 整份 clone → 每首 3 次 `to_lowercase`，
//!   命中的再算一遍 `score_track`。
//!
//! 5000 首库上实测 5.79 / 1.6 / 9.16 ms（perf 报告 §4.3），比 Go 慢 5.8~6.9 倍，
//! 差距的来源就是这三个「每请求重算」。
//!
//! # 做了什么
//!
//! 1. 小写键只在**重建索引**时算一次（[`TrackKeys`] / [`NameKeys`]），请求里只剩
//!    `contains` 与 `str::cmp`，零分配；
//! 2. albums / artists 只 clone **当前页**（旧实现是整份 clone 再切片）；
//! 3. 封面兜底只对当前页的专辑做（旧实现对全库做，结果一样但白干）。
//!
//! # 失效
//!
//! 依靠 [`tingyu_core::Db::generation`]：`upsert_track` / `reindex` /
//! `remove_track` / `prune` / `set_settings` 每条写路径都会 +1（见
//! `store::Inner::generation`），读请求发现代数不符就重建一次
//! （5000 首实测约 1.2 ms，只在写之后付一次）。
//!
//! 万一「重建索引」与「取数据」之间又插进一次写，闭包里的代数比对会退化成
//! **现场计算**（即旧实现），所以竞态下只会慢，不会读到错位数据。

use tingyu_core::{Album, Artist, Track};

/// 一首曲目的三个小写键。命中判定与打分都只读它。
#[derive(Debug, Clone, Default)]
pub struct TrackKeys {
    pub title: String,
    pub artist: String,
    pub album: String,
}

/// 聚合实体（专辑 / 艺术家）的小写名键。
///
/// `artist` 只对专辑有意义（搜索要按「专辑名或艺术家」命中）；
/// 艺术家留空串，判断时不要读。
#[derive(Debug, Clone, Default)]
pub struct NameKeys {
    pub name: String,
    pub artist: String,
}

/// 一次建成的只读索引，与 `Db` 的曲目表 / 聚合表**同序**。
#[derive(Debug, Default)]
pub struct ReadIndex {
    /// 建索引时的写代数；与 `Db::generation()` 不同就必须重建。
    pub generation: u64,
    /// 与 `data.tracks` 同序。
    pub tracks: Vec<TrackKeys>,
    /// 与 `Inner::albums` 同序。
    pub albums: Vec<NameKeys>,
    /// 与 `Inner::artists` 同序。
    pub artists: Vec<NameKeys>,
}

impl ReadIndex {
    /// 按现成的借用切片建索引（调用方已经在读锁内）。
    pub fn from_parts(
        generation: u64,
        tracks: &[Track],
        albums: &[Album],
        artists: &[Artist],
    ) -> Self {
        Self {
            generation,
            tracks: tracks
                .iter()
                .map(|t| TrackKeys {
                    title: t.title.to_lowercase(),
                    artist: t.artist.to_lowercase(),
                    album: t.album.to_lowercase(),
                })
                .collect(),
            albums: albums
                .iter()
                .map(|a| NameKeys {
                    name: a.name.to_lowercase(),
                    artist: a.artist.to_lowercase(),
                })
                .collect(),
            artists: artists
                .iter()
                .map(|a| NameKeys {
                    name: a.name.to_lowercase(),
                    artist: String::new(),
                })
                .collect(),
        }
    }

    /// 与当前读锁里的数据是否同代同长。
    ///
    /// 长度也要比：`generation` 只增不减，理论上同代必然同长，但缓存是
    /// `Arc` 共享的，多一道长度检查可以在万一漏了一条 bump 时退化成
    /// 「重建」而不是「按下标越界」。这是便宜的保险，不是多余。
    pub fn fits(&self, generation: u64, n_tracks: usize, n_albums: usize, n_artists: usize) -> bool {
        self.generation == generation
            && self.tracks.len() == n_tracks
            && self.albums.len() == n_albums
            && self.artists.len() == n_artists
    }
}

/// 专辑排序：把 `order`（`0..albums.len()`）按下标排，比较键只读预计算的小写名。
///
/// 比较器与改前 `Library::albums` 里的 `sort_by` **逐条对齐**（含并列时的次序）：
/// 旧实现把整份 `Vec<Album>` clone 出来再用**稳定排序**，这里排的是升序下标，
/// `sort_by` 同样是稳定排序，所以并列元素的相对次序与旧实现一致。
pub fn sort_album_order(index: &ReadIndex, albums: &[Album], order: &mut [usize], sort: &str) {
    match sort {
        "artist" => order.sort_by(|&a, &b| {
            index.albums[a]
                .artist
                .cmp(&index.albums[b].artist)
                .then_with(|| index.albums[a].name.cmp(&index.albums[b].name))
        }),
        "recent" => order.sort_by(|&a, &b| {
            albums[b]
                .added_at
                .cmp(&albums[a].added_at)
                .then_with(|| index.albums[a].name.cmp(&index.albums[b].name))
        }),
        _ => order.sort_by(|&a, &b| index.albums[a].name.cmp(&index.albums[b].name)),
    }
}

/// 艺术家排序，同上（比较器照抄改前 `Library::artists`）。
pub fn sort_artist_order(index: &ReadIndex, artists: &[Artist], order: &mut [usize], sort: &str) {
    match sort {
        "album" | "albumCount" => order.sort_by(|&a, &b| {
            artists[b]
                .album_count
                .cmp(&artists[a].album_count)
                .then_with(|| index.artists[a].name.cmp(&index.artists[b].name))
        }),
        "track" | "trackCount" => order.sort_by(|&a, &b| {
            artists[b]
                .track_count
                .cmp(&artists[a].track_count)
                .then_with(|| index.artists[a].name.cmp(&index.artists[b].name))
        }),
        _ => order.sort_by(|&a, &b| index.artists[a].name.cmp(&index.artists[b].name)),
    }
}

/// `match_track` 的索引版：title / artist / album 的小写包含。
pub fn matches_keys(k: &TrackKeys, needle_lower: &str) -> bool {
    k.title.contains(needle_lower)
        || k.artist.contains(needle_lower)
        || k.album.contains(needle_lower)
}

/// `score_track` 的索引版：标题前缀 > 标题包含 > 艺术家 > 专辑。
///
/// 分档常量与旧实现逐条相同（100 / 80 / 60 / 40 / 20）。
pub fn score_keys(k: &TrackKeys, needle_lower: &str) -> f64 {
    if k.title == *needle_lower {
        100.0
    } else if k.title.starts_with(needle_lower) {
        80.0
    } else if k.title.contains(needle_lower) {
        60.0
    } else if k.artist.contains(needle_lower) {
        40.0
    } else {
        20.0
    }
}
