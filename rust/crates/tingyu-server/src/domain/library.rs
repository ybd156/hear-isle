//! 曲库读取面：曲目 / 专辑 / 艺术家 / 流派 / 搜索 / 文件夹。
//!
//! 这一层被三个地方调用：`/api/tracks`、`/api/albums` 等原生接口，
//! 飞牛兼容层的 `/track/list` 系列，以及歌单/收藏组装时的补全。
//! 所以过滤与排序规则必须只有一份。

use std::collections::HashMap;
use std::sync::Arc;

use tingyu_core::{Album, Artist, Db, Track};

use super::{paginate, FolderDir, FolderView, Genre, Page, ScoredTrack, SearchResult};

/// 曲目查询条件。字段全 `Option`，`None` 表示不限制。
#[derive(Debug, Clone)]
pub struct TrackQuery {
    pub album_id: Option<String>,
    pub artist_id: Option<String>,
    pub genre: Option<String>,
    pub format: Option<String>,
    pub q: Option<String>,
    /// 是否包含 hidden（默认不包含）。
    pub include_hidden: bool,
    /// 只看重复（同 dedupe_key）。
    pub dup_only: bool,
    /// default | title | recent | album | artist | duration
    pub sort: String,
    /// `usize::MAX` = 不分页。
    pub limit: usize,
    pub offset: usize,
}

impl Default for TrackQuery {
    fn default() -> Self {
        Self {
            album_id: None,
            artist_id: None,
            genre: None,
            format: None,
            q: None,
            include_hidden: false,
            dup_only: false,
            sort: "default".to_string(),
            limit: 500,
            offset: 0,
        }
    }
}

impl TrackQuery {
    pub fn all() -> Self {
        Self {
            limit: usize::MAX,
            ..Default::default()
        }
    }
    pub fn with_sort(mut self, sort: impl Into<String>) -> Self {
        self.sort = sort.into();
        self
    }
    pub fn page(mut self, limit: usize, offset: usize) -> Self {
        self.limit = limit;
        self.offset = offset;
        self
    }
}

#[derive(Clone)]
pub struct Library {
    db: Arc<Db>,
}

impl Library {
    pub fn new(db: Arc<Db>) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    // ── 曲目 ───────────────────────────────────────────────────────────────

    pub fn track(&self, id: &str) -> Option<Track> {
        self.db.track(id)
    }

    /// 主列表：过滤 → 排序 → 分页。
    pub fn tracks(&self, q: &TrackQuery) -> Page<Track> {
        let mut items: Vec<Track> = if q.include_hidden {
            self.db.tracks()
        } else {
            self.db.visible_tracks()
        };
        items.retain(|t| self.matches(t, q));
        if q.dup_only {
            let mut seen: HashMap<String, usize> = HashMap::new();
            items = items
                .into_iter()
                .filter(|t| {
                    let key = dedupe_key(t);
                    let n = seen.entry(key).or_insert(0);
                    *n += 1;
                    *n > 1
                })
                .collect();
        }
        sort_tracks(&mut items, &q.sort);
        let total = items.len();
        Page::new(total, paginate(&items, q.limit, q.offset))
    }

    /// 按 id 列表取曲目（保序、丢缺失）。歌单/历史/收藏都用它。
    pub fn tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        let map: HashMap<String, Track> = self
            .db
            .tracks()
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();
        ids.iter()
            .filter_map(|id| map.get(id).cloned())
            .collect::<Vec<_>>()
    }

    /// 批量取，带 hidden 过滤（歌单详情默认不显示已隐藏曲目）。
    pub fn visible_tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        self.tracks_by_ids(ids)
            .into_iter()
            .filter(|t| !t.hidden)
            .collect()
    }

    pub fn matches(&self, t: &Track, q: &TrackQuery) -> bool {
        if !q.include_hidden && t.hidden {
            return false;
        }
        if let Some(album) = &q.album_id {
            if !album.is_empty() && &t.album_id != album {
                return false;
            }
        }
        if let Some(artist) = &q.artist_id {
            if !artist.is_empty() && &t.artist_id != artist {
                return false;
            }
        }
        if let Some(genre) = &q.genre {
            if !genre.is_empty() && !t.genre.eq_ignore_ascii_case(genre) {
                return false;
            }
        }
        if let Some(format) = &q.format {
            let want = format.trim().trim_start_matches('.').to_ascii_lowercase();
            if !want.is_empty() && t.format.to_ascii_lowercase() != want {
                return false;
            }
        }
        if let Some(needle) = &q.q {
            let needle = needle.trim().to_lowercase();
            if !needle.is_empty() && !match_track(t, &needle) {
                return false;
            }
        }
        true
    }

    // ── 专辑 ───────────────────────────────────────────────────────────────

    pub fn album(&self, id: &str) -> Option<Album> {
        self.db.albums().into_iter().find(|a| a.id == id)
    }

    /// sort: name（默认）| artist | recent
    pub fn albums(&self, sort: &str, limit: usize, offset: usize) -> Page<Album> {
        let mut items = self.db.albums();
        match sort {
            "artist" => items.sort_by(|a, b| {
                a.artist
                    .to_lowercase()
                    .cmp(&b.artist.to_lowercase())
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            "recent" => items.sort_by(|a, b| {
                b.added_at
                    .cmp(&a.added_at)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            _ => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        for a in items.iter_mut() {
            if a.cover.is_empty() {
                if let Some(url) = self.album_online_cover(&a.id) {
                    a.cover = url;
                }
            }
        }
        let total = items.len();
        Page::new(total, paginate(&items, limit, offset))
    }

    pub fn album_tracks(&self, album_id: &str) -> Vec<Track> {
        let mut items: Vec<Track> = self
            .db
            .tracks_of_album(album_id)
            .into_iter()
            .filter(|t| !t.hidden)
            .collect();
        sort_tracks(&mut items, "album");
        items
    }

    /// 专辑封面兜底：取该专辑第一首带 online_cover 的曲目，包成代理地址。
    pub fn album_online_cover(&self, album_id: &str) -> Option<String> {
        let tracks = self.db.tracks_of_album(album_id);
        for t in tracks {
            let url = t.online_cover.trim();
            if !url.is_empty() {
                return Some(format!(
                    "/api/proxy/image?url={}",
                    crate::util::q_escape(url)
                ));
            }
        }
        None
    }

    // ── 艺术家 ─────────────────────────────────────────────────────────────

    pub fn artist(&self, id: &str) -> Option<Artist> {
        self.db.artists().into_iter().find(|a| a.id == id)
    }

    pub fn artists(&self, sort: &str, limit: usize, offset: usize) -> Page<Artist> {
        let mut items = self.db.artists();
        match sort {
            "album" | "albumCount" => items.sort_by(|a, b| {
                b.album_count
                    .cmp(&a.album_count)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            "track" | "trackCount" => items.sort_by(|a, b| {
                b.track_count
                    .cmp(&a.track_count)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            _ => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        let total = items.len();
        Page::new(total, paginate(&items, limit, offset))
    }

    pub fn artist_tracks(&self, artist_id: &str) -> Vec<Track> {
        let mut items: Vec<Track> = self
            .db
            .tracks_of_artist(artist_id)
            .into_iter()
            .filter(|t| !t.hidden)
            .collect();
        sort_tracks(&mut items, "album");
        items
    }

    pub fn artist_albums(&self, artist_id: &str) -> Vec<Album> {
        let mut items: Vec<Album> = self
            .db
            .albums()
            .into_iter()
            .filter(|a| a.artist.eq_ignore_ascii_case(&self.artist_name(artist_id)))
            .collect();
        items.sort_by(|a, b| {
            b.year
                .cmp(&a.year)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        items
    }

    fn artist_name(&self, artist_id: &str) -> String {
        self.artist(artist_id)
            .map(|a| a.name)
            .unwrap_or_else(|| artist_id.to_string())
    }

    // ── 流派 ───────────────────────────────────────────────────────────────

    pub fn genres(&self) -> Vec<Genre> {
        let mut map: HashMap<String, (usize, std::collections::HashSet<String>)> = HashMap::new();
        for t in self.db.visible_tracks() {
            let name = t.genre.trim();
            if name.is_empty() {
                continue;
            }
            let e = map.entry(name.to_string()).or_default();
            e.0 += 1;
            if !t.album_id.is_empty() {
                e.1.insert(t.album_id.clone());
            }
        }
        let mut out: Vec<Genre> = map
            .into_iter()
            .map(|(name, (count, albums))| Genre {
                id: name.clone(),
                name,
                track_count: count,
                album_count: albums.len(),
            })
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    pub fn genre_tracks(&self, genre: &str, limit: usize, offset: usize) -> Page<Track> {
        let q = TrackQuery {
            genre: Some(genre.to_string()),
            limit,
            offset,
            ..Default::default()
        };
        self.tracks(&q)
    }

    // ── 搜索 ───────────────────────────────────────────────────────────────

    /// 原生 `/api/search` 语义：tracks 截断 100，albums/artists 全量匹配。
    pub fn search(&self, query: &str, track_cap: usize) -> SearchResult {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return SearchResult::default();
        }
        let mut tracks: Vec<ScoredTrack> = self
            .db
            .visible_tracks()
            .into_iter()
            .filter(|t| match_track(t, &needle))
            .map(|t| ScoredTrack {
                score: score_track(&t, &needle),
                track: t,
            })
            .collect();
        tracks.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.track.title.to_lowercase().cmp(&b.track.title.to_lowercase()))
        });
        if track_cap > 0 {
            tracks.truncate(track_cap);
        }
        let albums = self
            .db
            .albums()
            .into_iter()
            .filter(|a| {
                a.name.to_lowercase().contains(&needle) || a.artist.to_lowercase().contains(&needle)
            })
            .collect();
        let artists = self
            .db
            .artists()
            .into_iter()
            .filter(|a| a.name.to_lowercase().contains(&needle))
            .collect();
        SearchResult {
            tracks,
            albums,
            artists,
        }
    }

    // ── 文件夹视图 ─────────────────────────────────────────────────────────

    /// 原生 `/api/folders`：统计子目录曲目数 + 本层曲目，并补上磁盘上的空目录。
    pub fn folder_view(&self, root: &str, sub: &str) -> FolderView {
        let sub = crate::util::normalize_sub(sub).unwrap_or_default();
        let prefix = if sub.is_empty() {
            String::new()
        } else {
            format!("{sub}/")
        };
        let tracks = self.db.visible_tracks();
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut own: Vec<Track> = Vec::new();
        for t in tracks.iter() {
            if !t.root.eq_ignore_ascii_case(root) {
                continue;
            }
            let rel = t.rel_path.replace('\\', "/");
            if !prefix.is_empty() && !rel.starts_with(&prefix) {
                continue;
            }
            let rest = &rel[prefix.len().min(rel.len())..];
            match rest.split_once('/') {
                Some((dir, _)) => {
                    *counts.entry(dir.to_string()).or_insert(0) += 1;
                }
                None => own.push(t.clone()),
            }
        }
        // 磁盘上存在但库里没有曲目的子目录也要出现，方便用户看到「空文件夹」。
        let abs = crate::util::join_under(root, &sub);
        if let Ok(rd) = std::fs::read_dir(&abs) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || name == "@eaDir" || name == "#recycle" || name == "lost+found"
                {
                    continue;
                }
                if e.path().is_dir() {
                    counts.entry(name).or_insert(0);
                }
            }
        }
        let mut dirs: Vec<FolderDir> = counts
            .into_iter()
            .map(|(name, track_count)| FolderDir {
                path: if sub.is_empty() {
                    name.clone()
                } else {
                    format!("{sub}/{name}")
                },
                name,
                track_count,
            })
            .collect();
        dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        sort_tracks(&mut own, "album");
        let total = own.len() + dirs.len();
        FolderView {
            root: root.to_string(),
            path: sub,
            dirs,
            tracks: own,
            total,
        }
    }

    /// 删除曲目时的同组文件（同路径、同大小之外的其它格式）——给批量删除用。
    pub fn group_members(&self, track_id: &str) -> Vec<Track> {
        let Some(t) = self.db.track(track_id) else {
            return Vec::new();
        };
        self.db
            .tracks()
            .into_iter()
            .filter(|o| o.id != t.id && o.path == t.path)
            .collect()
    }
}

/// 曲目是否命中关键词（title/artist/album 的小写包含）。
pub fn match_track(t: &Track, needle_lower: &str) -> bool {
    t.title.to_lowercase().contains(needle_lower)
        || t.artist.to_lowercase().contains(needle_lower)
        || t.album.to_lowercase().contains(needle_lower)
}

/// 粗略相关度：标题前缀 > 标题包含 > 艺术家 > 专辑。
pub fn score_track(t: &Track, needle_lower: &str) -> f64 {
    let title = t.title.to_lowercase();
    if title == *needle_lower {
        100.0
    } else if title.starts_with(needle_lower) {
        80.0
    } else if title.contains(needle_lower) {
        60.0
    } else if t.artist.to_lowercase().contains(needle_lower) {
        40.0
    } else {
        20.0
    }
}

/// 排序规则（Go `sortTracks` 的等价物）。
pub fn sort_tracks(items: &mut [Track], sort: &str) {
    match sort {
        "title" => items.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
        }),
        "recent" => items.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
        "artist" => items.sort_by(|a, b| {
            a.artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.album.to_lowercase().cmp(&b.album.to_lowercase()))
                .then_with(|| a.disc_no.cmp(&b.disc_no))
                .then_with(|| a.track_no.cmp(&b.track_no))
        }),
        "duration" => items.sort_by(|a, b| a.duration.cmp(&b.duration)),
        // "default" / "album"：专辑 → 碟号 → 音轨号 → 标题
        _ => items.sort_by(|a, b| {
            a.album
                .to_lowercase()
                .cmp(&b.album.to_lowercase())
                .then_with(|| a.disc_no.cmp(&b.disc_no))
                .then_with(|| a.track_no.cmp(&b.track_no))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        }),
    }
}

/// 去重键：标题 + 艺术家 + 专辑的归一化组合。
///
/// 只用于「找重复」这类展示用途，和扫描期的入库去重不是一回事，
/// 所以故意做得简单、稳定、可预期。
pub fn dedupe_key(t: &Track) -> String {
    fn norm(s: &str) -> String {
        s.to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    }
    format!(
        "{}\u{1}{}\u{1}{}",
        norm(&t.title),
        norm(&t.artist),
        norm(&t.album)
    )
}
