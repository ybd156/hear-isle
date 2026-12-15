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
    ///
    /// **只有当前页的条目会被 clone**：可见性筛选、dup 去重、排序全程在
    /// `Db::with_tracks` 的读锁内只碰 `&Track` 与下标。改前是「整份
    /// `Vec<Track>` clone → retain → sort → paginate」，5000 首库上每请求要复制
    /// 5000 × 十几个 String（perf 报告 §7.2：13.55 ms/请求、200 QPS 时 CPU 236.7%，
    /// 并发上限的真正来源）。
    ///
    /// 语义与改前逐字节相同（`total`、分页边界、排序键与并列次序），由
    /// `tracks_page_matches_reference_impl`（200 组组合 vs 改前实现的逐字复制）
    /// 与录制 fixture 两条闸门盯着；签名不变，别的调用点（playback / 兼容层）不受影响。
    pub fn tracks(&self, q: &TrackQuery) -> Page<Track> {
        // 闭包里不能再去碰 `self.db`（会二次加读锁），所以整条链路都在闭包内完成。
        self.db.with_tracks(|all| {
            // 1) 筛出下标。`matches` 自身已含 include_hidden 的可见性规则，
            //    所以不必先走 `visible_tracks()` 那次整份 copy。
            let mut idx: Vec<usize> = Vec::with_capacity(all.len());
            for (i, t) in all.iter().enumerate() {
                if self.matches(t, q) {
                    idx.push(i);
                }
            }
            // 2) dup 过滤：与改前 `.filter()` 一样按顺序保留「第二次及以后」的出现。
            if q.dup_only {
                let mut seen: HashMap<String, usize> = HashMap::new();
                idx.retain(|&i| {
                    let n = seen.entry(dedupe_key(&all[i])).or_insert(0);
                    *n += 1;
                    *n > 1
                });
            }
            let total = idx.len();
            // 3) 排序只动下标：比较键每个元素只算一次（改前是每次比较都 to_lowercase）。
            sort_indices(&mut idx, all, &q.sort);
            // 4) 只有当前页 clone 出来。
            let (start, end) = page_bounds(total, q.limit, q.offset);
            let items = idx[start..end].iter().map(|&i| all[i].clone()).collect();
            Page::new(total, items)
        })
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

/// 只对下标排序：比较键每个元素只算一次（`to_lowercase` 一次），不再每次比较都算。
///
/// `sort_by_cached_key` 是**稳定**排序，所以键相等的元素保持传入顺序 —— 传入的
/// `idx` 是升序下标（即原库顺序），因此并列次序与 [`sort_tracks`] 完全一致；
/// 排序键表达式也逐条照抄 `sort_tracks`。
fn sort_indices(idx: &mut [usize], all: &[Track], sort: &str) {
    match sort {
        "title" => idx.sort_by_cached_key(|&i| {
            (all[i].title.to_lowercase(), all[i].artist.to_lowercase())
        }),
        "recent" => idx.sort_by_cached_key(|&i| std::cmp::Reverse(all[i].added_at)),
        "artist" => idx.sort_by_cached_key(|&i| {
            let t = &all[i];
            (
                t.artist.to_lowercase(),
                t.album.to_lowercase(),
                t.disc_no,
                t.track_no,
            )
        }),
        "duration" => idx.sort_by_cached_key(|&i| all[i].duration),
        // "default" / "album"：专辑 → 碟号 → 音轨号 → 标题
        _ => idx.sort_by_cached_key(|&i| {
            let t = &all[i];
            (
                t.album.to_lowercase(),
                t.disc_no,
                t.track_no,
                t.title.to_lowercase(),
            )
        }),
    }
}

/// 分页边界，与 [`paginate`] 逐步等价（`usize::MAX` 表示不分页）。
fn page_bounds(len: usize, limit: usize, offset: usize) -> (usize, usize) {
    if offset >= len {
        return (0, 0);
    }
    if limit == usize::MAX {
        return (offset, len);
    }
    (offset, offset.saturating_add(limit).min(len))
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

// ---------------------------------------------------------------------------
// t101：`Library::tracks` 去全量 clone 的等价性证据
//
// 三件东西：
// 1. [`reference_tracks`] —— 改前实现的一字不差复制（整份 clone → retain →
//    dup 过滤 → `sort_tracks` → `paginate`），当对照 oracle；
// 2. 随机 200 组 `(limit, offset, sort, include_hidden, dup_only, 过滤器)`
//    下新旧 id 序列逐条相等；
// 3. 一次性 fixture 导出/比对（`T101_DUMP` / `T101_FIXTURE` 环境变量）：
//    改前跑一次 `T101_DUMP=…` 落盘，改后再跑一次 `T101_FIXTURE=…` 比，
//    这样「改前」的答案是被真的录下来过的，不是只有自我循环论证。
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;

    /// 改前 `Library::tracks` 的逐字复制。只用于对照，别在生产路径上调。
    fn reference_tracks(lib: &Library, q: &TrackQuery) -> Page<Track> {
        let mut items: Vec<Track> = if q.include_hidden {
            lib.db().tracks()
        } else {
            lib.db().visible_tracks()
        };
        items.retain(|t| lib.matches(t, q));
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

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-t101-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn env_usize(key: &str, def: usize) -> usize {
        std::env::var(key)
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(def)
    }

    /// 一首曲目的「身份字段」：重复组按它对齐（造 hidden 用）。
    #[derive(Clone)]
    struct Spec {
        title: String,
        artist: String,
        album: String,
        dur: i32,
    }

    /// 造一个形状像真库的库：大小写混排、空字段、未知专辑、重复曲目、
    /// 大量并列的 `added_at` / `disc_no` / `track_no`（专门压稳定排序的并列分支）。
    fn build_lib(n: usize) -> Library {
        let dir = tmpdir("lib");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        // 新库 `Db::open` 会把 dedupe 补成 true，重扫后 hidden 才是非空的。
        assert!(db.settings().dedupe, "夹具依赖 dedupe=true 才有 hidden 曲目");

        let titles = [
            "Nightfall", "nightfall", "夜曲", "Intro", "", "Song (Remix)",
            "SONG (remix)", "一点点", "Über", "über",
        ];
        let albums = [
            "Aurora", "Bloom", "city lights", "CITY LIGHTS", "", "未知专辑", "混音集",
        ];
        let artists = ["Nova", "nova", "林夕", "无名", "", "The_River"];
        let genres = ["Rock", "rock", "", "电子", "Soundtrack"];
        let formats = ["flac", "mp3", "MP3", "wav", ""];

        let mut specs: Vec<Spec> = Vec::with_capacity(n);
        for i in 0..n {
            // 每 10 首里有一首是 i-10 的完整重复（store 的 dedupe_key 只看
            // artist+title+duration/5，所以必然有一首被判 hidden）。
            let spec = if i % 10 == 0 && i >= 10 {
                specs[i - 10].clone()
            } else {
                Spec {
                    title: format!("{}{}", titles[i % titles.len()], if i % 33 == 0 { String::new() } else { format!(" {}", i / 5) }),
                    artist: artists[i % artists.len()].to_string(),
                    album: albums[(i / 3) % albums.len()].to_string(),
                    dur: 120 + ((i % 40) * 5) as i32,
                }
            };
            specs.push(spec);
        }

        for (i, s) in specs.iter().enumerate() {
            let rel = format!("{}/{}-{i}.flac", s.album, s.title);
            let t = Track {
                id: format!("t{i:05}"),
                root: "D:/Music".to_string(),
                rel_path: rel.clone(),
                path: format!("D:/Music/{rel}"),
                title: s.title.clone(),
                artist: s.artist.clone(),
                album_artist: if i % 4 == 0 { s.artist.clone() } else { String::new() },
                album: s.album.clone(),
                genre: genres[i % genres.len()].to_string(),
                year: (1990 + (i % 30)) as i32,
                track_no: (i % 11) as i32,
                disc_no: (i % 3) as i32,
                duration: s.dur,
                // 重复组里后来的那首码率更低 → 被判 hidden。
                bitrate: if i % 10 == 0 { 128_000 } else { 320_000 + i as i32 },
                format: formats[i % formats.len()].to_string(),
                size: 1_000 + i as i64,
                mtime: 1_700_000_000 + i as i64,
                // 大量并列：排序必须退化成「保持原顺序」，这就是稳定排序的验收点。
                added_at: 1_700_000_000 + (i % 7) as i64,
                ..Default::default()
            };
            db.upsert_track(t);
        }
        db.reindex();
        Library::new(db)
    }

    const SORTS: [&str; 7] = [
        "default",
        "title",
        "recent",
        "album",
        "artist",
        "duration",
        // 未识别的 sort 必须落到 `_` 分支（= default），不能变成「不排序」。
        "sort-that-does-not-exist",
    ];

    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
    struct Combo {
        sort: String,
        limit: usize,
        offset: usize,
        include_hidden: bool,
        dup_only: bool,
        album: Option<String>,
        artist: Option<String>,
        genre: Option<String>,
        format: Option<String>,
        q: Option<String>,
    }

    impl Combo {
        fn query(&self) -> TrackQuery {
            TrackQuery {
                album_id: self.album.clone(),
                artist_id: self.artist.clone(),
                genre: self.genre.clone(),
                format: self.format.clone(),
                q: self.q.clone(),
                include_hidden: self.include_hidden,
                dup_only: self.dup_only,
                sort: self.sort.clone(),
                limit: self.limit,
                offset: self.offset,
            }
        }
    }

    /// 确定性组合生成：同 seed 下改前改后拿到的是同一批问题。
    fn combos(lib: &Library, n_combos: usize) -> Vec<Combo> {
        let mut rng = StdRng::seed_from_u64(0x1010_2026);
        let total = lib.db().tracks().len();
        let album_ids: Vec<String> = lib.db().albums().iter().map(|a| a.id.clone()).collect();
        let artist_ids: Vec<String> = lib.db().artists().iter().map(|a| a.id.clone()).collect();

        let mut out = Vec::with_capacity(n_combos);
        for k in 0..n_combos {
            let limit = match k % 6 {
                0 => 50,
                1 => 500,
                2 => usize::MAX,
                3 => 0, // limit=0：total 仍是全量，页内为空
                4 => 1,
                _ => rng.gen_range(0..800),
            };
            let offset = match k % 5 {
                0 => 0,
                1 => rng.gen_range(0..800),
                2 => total.saturating_sub(1),
                3 => total,      // 刚好越界
                _ => total + 7,  // 明显越界
            };
            // 过滤器只在部分组合上开，保证「无过滤」这条最热的路径也被覆盖。
            let pick = |on: bool, src: &[String], rng: &mut StdRng| -> Option<String> {
                if on && !src.is_empty() {
                    Some(src[rng.gen_range(0..src.len())].clone())
                } else {
                    None
                }
            };
            out.push(Combo {
                sort: SORTS[k % SORTS.len()].to_string(),
                limit,
                offset,
                include_hidden: k % 2 == 0,
                dup_only: k % 7 == 0,
                album: pick(k % 4 == 0, &album_ids, &mut rng),
                artist: pick(k % 9 == 0, &artist_ids, &mut rng),
                genre: if k % 5 == 0 {
                    Some(["Rock", "rock", "电子", "nope"][k % 4].to_string())
                } else {
                    None
                },
                format: if k % 6 == 0 {
                    Some(["flac", ".mp3", "WAV", "nope"][k % 4].to_string())
                } else {
                    None
                },
                q: if k % 8 == 0 {
                    Some(["night", "夜", "nova", "remix", "zzz"][k % 5].to_string())
                } else {
                    None
                },
            });
        }
        out
    }

    fn ids(page: &Page<Track>) -> Vec<String> {
        page.items.iter().map(|t| t.id.clone()).collect()
    }

    fn first_diff(new: &Page<Track>, old: &Page<Track>) -> String {
        if new.total != old.total {
            return format!("total {} vs {}", new.total, old.total);
        }
        let (a, b) = (ids(new), ids(old));
        for i in 0..a.len().max(b.len()) {
            if a.get(i) != b.get(i) {
                return format!("第 {i} 条 {} vs {}", a.get(i).map(String::as_str).unwrap_or("<无>"), b.get(i).map(String::as_str).unwrap_or("<无>"));
            }
        }
        "<无差异>".to_string()
    }

    /// 主闸门：200 组随机组合，新旧实现的 `total` 与 id 序列逐条相等。
    #[test]
    fn tracks_page_matches_reference_impl() {
        let lib = build_lib(env_usize("T101_N", 1200));
        let all = lib.db().tracks();
        let hidden = all.iter().filter(|t| t.hidden).count();
        assert!(hidden > 0, "夹具没有 hidden 曲目，include_hidden 分支等于没测");
        let visible = all.len() - hidden;
        assert!(visible > 20, "夹具太小（visible={visible}）");

        let combos = combos(&lib, 200);
        let mut non_empty_pages = 0usize;
        let mut filtered_hits = 0usize;
        let mut dup_hits = 0usize;
        for (k, c) in combos.iter().enumerate() {
            let new = lib.tracks(&c.query());
            let old = reference_tracks(&lib, &c.query());
            assert_eq!(new.total, old.total, "combo #{k} total 不一致（{c:?}）");
            assert_eq!(
                ids(&new),
                ids(&old),
                "combo #{k} id 序列不一致（{c:?}）：{}",
                first_diff(&new, &old)
            );
            if !new.items.is_empty() {
                non_empty_pages += 1;
            }
            if new.total > 0 {
                filtered_hits += 1;
            }
            if c.dup_only && new.total > 0 {
                dup_hits += 1;
            }
        }
        // 组合是各维度独立取模生成的，存在「五个筛选全开」与「offset 超出结果集」
        // 的过约束组合，所以空页比例天然偏高；真正要求的是筛选/排序真的跑出了结果。
        assert!(
            filtered_hits > 150,
            "命中太少（total>0 的组合 {filtered_hits}/200），覆盖不足"
        );
        assert!(non_empty_pages > 40, "空页太多（{non_empty_pages}/200），覆盖不足");
        assert!(dup_hits > 0, "dup_only 全空，dup 分支等于没测");
        eprintln!(
            "T101|tracks={}|hidden={hidden}|combos=200|total_gt0={filtered_hits}|non_empty_pages={non_empty_pages}|dup_pages={dup_hits}|diff=0",
            all.len()
        );
    }

    #[derive(Serialize, Deserialize)]
    struct DumpRow {
        combo: Combo,
        total: usize,
        ids: Vec<String>,
    }

    fn dump_rows(lib: &Library, combos: &[Combo]) -> Vec<DumpRow> {
        combos
            .iter()
            .map(|c| {
                let p = lib.tracks(&c.query());
                DumpRow {
                    combo: c.clone(),
                    total: p.total,
                    ids: ids(&p),
                }
            })
            .collect()
    }

    /// 改前/改后各跑一次，把「当时的答案」落盘（不写仓库，路径由环境变量给）。
    ///
    /// ```powershell
    /// $env:T101_N='5000'; $env:T101_DUMP='D:\AItool\rust\t101-before.json'
    /// cargo test -p tingyu-server --offline t101_dump_page_fixture -- --nocapture
    /// ```
    #[test]
    fn t101_dump_page_fixture() {
        let Ok(out) = std::env::var("T101_DUMP") else {
            eprintln!("skip: T101_DUMP 未设置（这是录制用的，不参与默认回归）");
            return;
        };
        let n = env_usize("T101_N", 1500);
        let lib = build_lib(n);
        let combos = combos(&lib, 200);
        let rows = dump_rows(&lib, &combos);
        std::fs::write(&out, serde_json::to_vec(&rows).unwrap()).unwrap();
        eprintln!("T101|dump|tracks={n}|rows={}→{out}", rows.len());
    }

    /// 与录好的「改前」fixture 逐组比对。
    #[test]
    fn t101_matches_recorded_fixture() {
        let Ok(path) = std::env::var("T101_FIXTURE") else {
            eprintln!("skip: T101_FIXTURE 未设置（录制对比按需跑）");
            return;
        };
        let bytes = std::fs::read(&path).expect("fixture 读不到");
        let rows: Vec<DumpRow> = serde_json::from_slice(&bytes).expect("fixture 不是合法 JSON");
        let n = env_usize("T101_N", 1500);
        let lib = build_lib(n);
        let mut bad = Vec::new();
        for (k, r) in rows.iter().enumerate() {
            let got = lib.tracks(&r.combo.query());
            if got.total != r.total || ids(&got) != r.ids {
                bad.push(format!(
                    "#{k} {:?}：total {} vs {}，{}",
                    r.combo,
                    got.total,
                    r.total,
                    first_diff(
                        &got,
                        &Page::new(r.total, r.ids.iter().map(|id| Track { id: id.clone(), ..Default::default() }).collect())
                    )
                ));
            }
        }
        assert!(bad.is_empty(), "与改前 fixture 不一致 {} 组：\n{}", bad.len(), bad.join("\n"));
        eprintln!("T101|fixture|tracks={n}|rows={}|diff=0", rows.len());
    }
}
