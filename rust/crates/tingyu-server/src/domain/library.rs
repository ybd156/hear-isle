//! 曲库读取面：曲目 / 专辑 / 艺术家 / 流派 / 搜索 / 文件夹。
//!
//! 这一层被三个地方调用：`/api/tracks`、`/api/albums` 等原生接口，
//! 飞牛兼容层的 `/track/list` 系列，以及歌单/收藏组装时的补全。
//! 所以过滤与排序规则必须只有一份。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use tingyu_core::{Album, Artist, Db, Track};

use super::{FolderDir, FolderView, Genre, Page, ScoredTrack, SearchResult};
use super::library_index::{self, ReadIndex};
use super::pinyin::{self, TrackInitials};
use serde::Serialize;
use tingyu_core::Playlist;

/// `/api/search` 命中里的歌单项（第 4 个字段 `playlists` 的元素）。
///
/// 字段名与列表页 [`super::collections::PlaylistSummary`] 对齐（`trackCount` /
/// `updatedAt` 那套 camelCase），但**不带 `comment`/`updatedAt`**：搜索面板只
/// 用来跳转，多一个字段就多一份前端要跟的口径。`matched` 是命中的列名，
/// 当前恒为 `name`（将来放开 comment/owner 时给出具体列，前端只做高亮）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistHit {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    pub track_count: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
    pub matched: String,
}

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
    /// 是否包含在线虚拟曲目（`onlineId` 非空；默认包含）。关闭后歌曲库列表
    /// 只列本地文件曲目——榜单登记进来的在线曲目照常能播，只是不进歌曲库。
    pub include_online: bool,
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
            include_online: true,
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
}

#[derive(Clone)]
pub struct Library {
    db: Arc<Db>,
    /// 曲目 id → 三个字段的拼音首字母。**只放内存**，不写 `library.json`
    /// （避免 schema 变更 + 旧库导入兼容）。惰性建：首个首字母查询时整库补一遍，
    /// 之后增量扫描新增的曲目按 id 补齐；删曲目留下的空条目只占内存，不另做回收。
    initials: Arc<RwLock<HashMap<String, TrackInitials>>>,
    /// albums / artists / search 的小写键与排序键缓存（见 [`library_index`]）。
    /// 存 `Arc<ReadIndex>`：取用一次拿一份，重建时不和读者抢锁。
    index: Arc<RwLock<Arc<ReadIndex>>>,
}

impl Library {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            initials: Arc::new(RwLock::new(HashMap::new())),
            index: Arc::new(RwLock::new(Arc::new(ReadIndex::default()))),
        }
    }

    /// 测试里要直接摸底层库（构造 fixture / 对照实现）。
    #[cfg(test)]
    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    // ── 读路径索引 ─────────────────────────────────────────────────────────

    /// 取当前索引；代数不符就重建一次（5000 首约 1.2 ms，只在写之后付一次）。
    ///
    /// 并发重建是幂等的（后写者覆盖先写者，两份都自洽），所以不加「只有一个人建」
    /// 的锁；写者只会让代数再 +1，下一个请求重建即可。
    fn index(&self) -> Arc<ReadIndex> {
        let cached = self
            .index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if cached.generation == self.db.generation() {
            return cached;
        }
        let built = Arc::new(self.db.with_index_inputs(ReadIndex::from_parts));
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = built.clone();
        built
    }

    /// 在**一次读锁**内把索引与它对得上的数据一起交给闭包。
    ///
    /// 闭包拿到的四样来自同一把锁，所以「索引第 i 项 ↔ 曲目第 i 项」恒成立；
    /// 若缓存代数与锁里的代数不符（重建与取数之间又插了一次写），就地按当前
    /// 数据现场算一份 —— 等价于旧实现，只会慢，不会错位。
    fn with_index<R>(
        &self,
        f: impl FnOnce(&ReadIndex, &[Track], &[Album], &[Artist]) -> R,
    ) -> R {
        let cached = self.index();
        self.db
            .with_index_inputs(|generation, tracks, albums, artists| {
                if cached.fits(generation, tracks.len(), albums.len(), artists.len()) {
                    return f(&cached, tracks, albums, artists);
                }
                let fresh = ReadIndex::from_parts(generation, tracks, albums, artists);
                f(&fresh, tracks, albums, artists)
            })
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
        // 首字母查询先把索补齐（整库一次，之后只补新增）。普通查询一律不进来，
        // 所以主路径（无 q / 中文 / 英文关键词）多付的只有这次分支判断。
        // 这个判定**每请求只算一次**，不能放进 `matches` 的每曲目循环里。
        let initials_mode = self.initials_mode(q);
        if initials_mode {
            self.ensure_initials_index();
        }
        // 闭包里不能再去碰 `self.db`（会二次加读锁），所以整条链路都在闭包内完成。
        self.db.with_tracks(|all| {
            // 1) 筛出下标。`matches` 自身已含 include_hidden 的可见性规则，
            //    所以不必先走 `visible_tracks()` 那次整份 copy。
            let mut idx: Vec<usize> = Vec::with_capacity(all.len());
            for (i, t) in all.iter().enumerate() {
                if self.matches_inner(t, q, initials_mode) {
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
        // 走 Db 的 by_id 索引，只 clone 命中的那几首；旧实现每次整库 clone +
        // 重建 HashMap，小歌单/历史列表也要付整库代价。
        self.db.tracks_by_ids(ids)
    }

    /// 批量取，带 hidden 过滤（歌单详情默认不显示已隐藏曲目）。
    ///
    /// 在线虚拟曲目若已有本地落地文件，返回本地曲目：先查下载时记下的
    /// `online_refs` 映射，再兜底匹配库里同源同 id 且带本地文件的曲目
    /// （与 `Playback::local_for_online_pair` 同口径）。
    ///
    /// 注意：下载落地后 `store::reindex` 会把虚拟曲目置为 `hidden`（避免首页
    /// 同时出现虚拟条目与本地文件两份）。歌单/收藏仍要保留这首歌，所以必须
    /// **先做本地映射、再判 hidden**：能映射到本地曲目就返回本地曲目；真正
    /// 没有本地副本的 hidden 曲目才过滤掉。
    pub fn visible_tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        // 兜底索引按需构建，一次调用最多整库扫一遍。
        let mut fallback: Option<HashMap<(String, String), Track>> = None;
        self.tracks_by_ids(ids)
            .into_iter()
            .filter_map(|mut t| {
                if t.is_virtual() {
                    if let Some(local) = self
                        .db
                        .local_track_for_online(&t.online_source, &t.online_id)
                    {
                        let mut local = local;
                        // 与兜底分支同口径：替换成实体后清掉在线身份。
                        local.online_source.clear();
                        local.online_id.clear();
                        return Some(local);
                    }
                    let map = fallback.get_or_insert_with(|| {
                        let mut m: HashMap<(String, String), Track> = HashMap::new();
                        for o in self.db.visible_tracks() {
                            let src = o.online_source.trim();
                            let oid = o.online_id.trim();
                            let path = o.path.trim();
                            if src.is_empty()
                                || oid.is_empty()
                                || path.is_empty()
                                || !std::path::Path::new(path).is_file()
                            {
                                continue;
                            }
                            m.entry((src.to_ascii_lowercase(), oid.to_string()))
                                .or_insert(o);
                        }
                        m
                    });
                    if let Some(local) = map.get(&(
                        t.online_source.trim().to_ascii_lowercase(),
                        t.online_id.trim().to_string(),
                    )) {
                        let mut local = local.clone();
                        // 兼容层以 `online_id` 判「虚拟曲目」；替换成实体后清掉在线身份。
                        local.online_source.clear();
                        local.online_id.clear();
                        return Some(local);
                    }
                }
                // 隐藏过滤放在本地映射之后：已下载虚拟曲目被 reindex 置 hidden
                // 仍应映射成上面的本地曲目；走到这里的 hidden 曲目（即便未下载
                // 的虚拟曲目、重复副本）才是真正要过滤掉的。
                if t.hidden {
                    return None;
                }
                // 老库还没回填时也补上来源字段：前端据此找歌词/评论。
                if t.online_source.is_empty()
                    && t.origin_source.is_empty()
                    && !t.path.is_empty()
                {
                    if let Some(origin) = self
                        .db
                        .online_origin_for_path(&t.path)
                    {
                        t.origin_source = origin.0;
                        t.origin_id = origin.1;
                    }
                }
                Some(t)
            })
            .collect()
    }

    /// 单曲目匹配。**只给测试用**：生产路径一律走 `tracks()`（批量预计算模式位、
    /// 索引筛）或 `matches_inner`，没有任何 handler 逐条调用它。
    #[cfg(test)]
    pub fn matches(&self, t: &Track, q: &TrackQuery) -> bool {
        let mode = self.initials_mode(q);
        self.matches_inner(t, q, mode)
    }

    /// `q` 是否需要走首字母通道（全小写 ASCII 字母且 ≥2）—— 每请求算一次。
    fn initials_mode(&self, q: &TrackQuery) -> bool {
        match &q.q {
            Some(needle) => {
                let needle = needle.trim().to_lowercase();
                pinyin::looks_like_initials(&needle)
            }
            None => false,
        }
    }

    fn matches_inner(&self, t: &Track, q: &TrackQuery, initials_mode: bool) -> bool {
        if !q.include_hidden && t.hidden {
            return false;
        }
        if !q.include_online && !t.online_id.trim().is_empty() {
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
            if !needle.is_empty() {
                let ok = match_track(t, &needle)
                    || (initials_mode && self.initials_hit(t, &needle).is_some());
                if !ok {
                    return false;
                }
            }
        }
        true
    }

    /// 查缓存命中；未命中就先算一遍写回缓存（惰性增量，扫描进来的新曲目自动补）。
    fn initials_hit(&self, t: &Track, needle: &str) -> Option<bool> {
        {
            let guard = self.initials.read().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = guard.get(&t.id) {
                return i.hit(needle);
            }
        }
        let computed = TrackInitials::of(t);
        let hit = computed.hit(needle);
        self.initials
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(t.id.clone(), computed);
        hit
    }

    /// 给整库补首字母索引（已缓存的 id 跳过）。首个首字母查询会调一次，
    /// 5000 首量级一次 3~5 ms，之后每条查询只剩 5000 次 map 查表。
    pub fn ensure_initials_index(&self) {
        if self.initials.read().unwrap_or_else(|e| e.into_inner()).is_empty() {
            // 冷启动：整库一遍。`with_tracks` 只给 `&Track`，不 clone 曲目。
            self.db.with_tracks(|all| {
                let mut guard = self.initials.write().unwrap_or_else(|e| e.into_inner());
                guard.reserve(all.len());
                for t in all.iter() {
                    if !guard.contains_key(&t.id) {
                        guard.insert(t.id.clone(), TrackInitials::of(t));
                    }
                }
            });
            return;
        }
        // 增量：只补新出现的 id（扫描新增的曲目）。
        self.db.with_tracks(|all| {
            let mut guard = self.initials.write().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= all.len() {
                return;
            }
            for t in all.iter() {
                if !guard.contains_key(&t.id) {
                    guard.insert(t.id.clone(), TrackInitials::of(t));
                }
            }
        });
    }

    /// 已建索引的曲目数（单测与性能报告用）。
    #[allow(dead_code)]
    pub fn initials_index_len(&self) -> usize {
        self.initials.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    // ── 专辑 ───────────────────────────────────────────────────────────────

    pub fn album(&self, id: &str) -> Option<Album> {
        let mut a = self.db.albums().into_iter().find(|a| a.id == id)?;
        // 与 albums() 同一口径：没本地封面的专辑用在线封面的代理地址兜底。
        if a.cover_key.trim().is_empty() && a.cover.trim().is_empty() {
            if let Some(u) = self.album_online_cover(&a.id) {
                a.cover = u;
            }
        }
        Some(a)
    }

    /// sort: name（默认）| artist | recent
    ///
    /// 改前：整份 `Db::albums()` clone → 比较器里 `to_lowercase()` → 对**每个**
    /// 专辑跑 `tracks_of_album` 补封面 → 再切片。5000 首库 5.79 ms/请求。
    /// 现在：排序只动下标（比较键是预计算的小写名），只 clone 当前页，
    /// 封面兜底也只对当前页做（页内 JSON 与旧实现逐字节相同，见
    /// `albums_artists_search_match_reference_impl`）。
    pub fn albums(&self, sort: &str, limit: usize, offset: usize) -> Page<Album> {
        let mut page = self.with_index(|ix, _tracks, albums, _artists| {
            let mut order: Vec<usize> = (0..albums.len()).collect();
            library_index::sort_album_order(ix, albums, &mut order, sort);
            let total = albums.len();
            let (start, end) = page_bounds(total, limit, offset);
            let items = order[start..end]
                .iter()
                .map(|&i| albums[i].clone())
                .collect();
            Page::new(total, items)
        });
        for a in page.items.iter_mut() {
            if a.cover.is_empty() {
                if let Some(url) = self.album_online_cover(&a.id) {
                    a.cover = url;
                }
            }
        }
        page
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
        let mut a = self.db.artists().into_iter().find(|x| x.id == id)?;
        if a.cover_key.trim().is_empty() && a.cover.trim().is_empty() {
            if let Some(u) = self.artist_cover_fallback(&a.name) {
                a.cover = u;
            }
        }
        Some(a)
    }

    pub fn artists(&self, sort: &str, limit: usize, offset: usize) -> Page<Artist> {
        let mut page = self.with_index(|ix, _tracks, _albums, artists| {
            let mut order: Vec<usize> = (0..artists.len()).collect();
            library_index::sort_artist_order(ix, artists, &mut order, sort);
            let total = artists.len();
            let (start, end) = page_bounds(total, limit, offset);
            let items = order[start..end]
                .iter()
                .map(|&i| artists[i].clone())
                .collect();
            Page::new(total, items)
        });
        // 歌手头像兜底：曲库里通常只有专辑封面（或在线封面的代理地址），
        // 取该歌手第一张有封面的专辑当头像；都没封面时保持空（前端显示占位图标）。
        for a in page.items.iter_mut() {
            if a.cover_key.trim().is_empty() && a.cover.trim().is_empty() {
                if let Some(u) = self.artist_cover_fallback(&a.name) {
                    a.cover = u;
                }
            }
        }
        page
    }

    /// 歌手头像兜底：该歌手名下第一张带封面（本地封面库或在线封面）的专辑。
    pub fn artist_cover_fallback(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        for a in self.db.albums() {
            if !a.artist.eq_ignore_ascii_case(name) {
                continue;
            }
            if !a.cover_key.trim().is_empty() {
                return Some(format!("/api/cover/{}", a.cover_key));
            }
            if let Some(u) = self.album_online_cover(&a.id) {
                return Some(u);
            }
        }
        None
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

    // ── 搜索 ───────────────────────────────────────────────────────────────

    /// 原生 `/api/search` 语义：tracks 截断 100，albums/artists 全量匹配。
    ///
    /// 改前：`visible_tracks()` 整份 clone（5000 首 ≈ 5000×十几个 String），
    /// 每首 3 次 `to_lowercase()`，命中的再算一遍 `score_track`；专辑/艺术家
    /// 同样整份 clone 后逐条 `to_lowercase`。5000 首库 9.16 ms/请求。
    /// 现在：命中与打分都读预计算小写键，只有**最终留下**的曲目被 clone。
    pub fn search(&self, query: &str, track_cap: usize) -> SearchResult {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return SearchResult::default();
        }
        // 首字母查询到这里也要能命中（`/api/search?q=zjl`）。
        if pinyin::looks_like_initials(&needle) {
            self.ensure_initials_index();
        }
        let initials = pinyin::looks_like_initials(&needle);
        self.with_index(|ix, tracks, albums, artists| {
            // 1) 命中判定只读预计算键；先收「(分数, 下标)」，最后的条目才 clone。
            let mut hits: Vec<(f64, usize)> = Vec::new();
            for (i, t) in tracks.iter().enumerate() {
                if t.hidden {
                    continue; // 与 `visible_tracks()` 同一套可见性规则
                }
                let k = &ix.tracks[i];
                if library_index::matches_keys(k, &needle) {
                    hits.push((library_index::score_keys(k, &needle), i));
                } else if initials {
                    // 首字母命中给 70/30（模拟「标题前缀 > 标题包含」的档位，
                    // 排在原字符串精确命中之后，但不至于垫底）。
                    if let Some(strong) = self.initials_hit(t, &needle) {
                        hits.push((if strong { 70.0 } else { 30.0 }, i));
                    }
                }
            }
            // 与旧实现同一比较器：分数降序 → 标题小写升序，`sort_by` 稳定，
            // 所以并列元素保持原库顺序。
            hits.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| ix.tracks[a.1].title.cmp(&ix.tracks[b.1].title))
            });
            if track_cap > 0 {
                hits.truncate(track_cap);
            }
            let hits_out: Vec<ScoredTrack> = hits
                .into_iter()
                .map(|(score, i)| ScoredTrack {
                    score,
                    track: tracks[i].clone(),
                })
                .collect();
            // 2) 聚合实体：先按下标筛，命中的才 clone。
            let album_hits: Vec<Album> = (0..albums.len())
                .filter(|&i| {
                    let k = &ix.albums[i];
                    k.name.contains(&needle) || k.artist.contains(&needle)
                })
                .map(|i| albums[i].clone())
                .collect();
            let artist_hits: Vec<Artist> = (0..artists.len())
                .filter(|&i| ix.artists[i].name.contains(&needle))
                .map(|i| artists[i].clone())
                .collect();
            SearchResult {
                tracks: hits_out,
                albums: album_hits,
                artists: artist_hits,
            }
        })
    }

    /// 歌单名命中（`/api/search` 的第 4 个字段）。
    ///
    /// 匹配口径与 `matches()` **完全一致**：只 `trim()` 首尾 + `to_lowercase()`
    /// 后做子串包含；不折叠中间空白、不做分词/模糊 —— 别在这里新造一套归一化，
    /// 否则「搜歌能出、搜歌单不出」这种口径分叉迟早出现。
    ///
    /// 排序（与歌单列表页 `Collections::playlists_for` 的口径对齐）：名称**完全
    /// 相等** → **前缀命中** → **包含命中**；同一档内按 `updatedAt` 降序（列表页
    /// 就是 `updated_at` 降序）。`sort_by` 是稳定的，所以同档且 `updatedAt` 相同
    /// 时保持 `Db` 里的原始顺序，不会每次请求之间抖。
    ///
    /// `trackCount` 数的是「`track_ids` 里**库里真实存在**的 id」：悬空 id 不算，
    /// 但**在线虚拟曲目（`path` 为空、`onlineSource` 非空）必须算** —— 2026-12-15
    /// 的 prune 事故正是按「文件在不在」判可见性，把 22 条在线曲目连同歌单一起清空。
    pub fn search_playlists(&self, query: &str, cap: usize) -> Vec<PlaylistHit> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let playlists = self.db.playlists();
        if playlists.is_empty() {
            return Vec::new();
        }
        // 一次读锁拿曲目表，只建 `&str → &Track` 的引用表（不 clone 任何 Track）。
        let guard = self.db.read();
        let by_id: HashMap<&str, &Track> =
            guard.data.tracks.iter().map(|t| (t.id.as_str(), t)).collect();

        // (档位, updatedAt, 下标)：档位 0 = 名称完全相等，1 = 前缀，2 = 包含。
        let mut ranked: Vec<(u8, i64, usize)> = Vec::new();
        for (i, p) in playlists.iter().enumerate() {
            let name = p.name.trim().to_lowercase();
            let rank = if name == needle {
                0
            } else if name.starts_with(&needle) {
                1
            } else if name.contains(&needle) {
                2
            } else {
                continue;
            };
            ranked.push((rank, p.updated_at, i));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        if cap > 0 {
            ranked.truncate(cap);
        }
        ranked
            .into_iter()
            .map(|(_, _, i)| {
                let p = &playlists[i];
                PlaylistHit {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    owner: p.owner.clone(),
                    track_count: p
                        .track_ids
                        .iter()
                        .filter(|id| by_id.contains_key(id.as_str()))
                        .count(),
                    cover: playlist_cover(p, &by_id),
                    matched: "name".to_string(),
                }
            })
            .collect()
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

}

/// 曲目是否命中关键词（title/artist/album 的小写包含）。
pub fn match_track(t: &Track, needle_lower: &str) -> bool {
    t.title.to_lowercase().contains(needle_lower)
        || t.artist.to_lowercase().contains(needle_lower)
        || t.album.to_lowercase().contains(needle_lower)
}

/// 粗略相关度：标题前缀 > 标题包含 > 艺术家 > 专辑。
///
/// 生产路径已经改走 `library_index::score_keys`（同一套分档常量）；
/// 这里保留原实现，作为等价性测试的 oracle，别删。
#[allow(dead_code)]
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

/// 分页边界，与 `super::paginate` 逐步等价（`usize::MAX` 表示不分页）。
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
/// 歌单封面：显式 `cover` → 第一首带 `coverKey` 的曲目 → 第一首带在线封面。
///
/// 与 `Collections::cover_url` 同一口径、同一顺序（那边给 `/api/playlists` 用）。
/// 之所以在这里再来一份：搜索这一路要的是「不 clone 任何 Track」的引用表版本，
/// 而 `Collections::cover_url` 走的是 `tracks_by_ids`（整库 clone 一次）。
/// 改口径时两处一起改 —— 单测 `search_playlist_cover_matches_list_page_rules`
/// 钉的是这里的顺序。
fn playlist_cover(p: &Playlist, by_id: &HashMap<&str, &Track>) -> String {
    let explicit = super::collections::stored_cover_url(&p.cover);
    if !explicit.is_empty() {
        return explicit;
    }
    for id in p.track_ids.iter() {
        if let Some(t) = by_id.get(id.as_str()) {
            if !t.cover_key.trim().is_empty() {
                return format!("/api/cover/{}", t.cover_key);
            }
        }
    }
    for id in p.track_ids.iter() {
        if let Some(t) = by_id.get(id.as_str()) {
            let url = t.online_cover.trim();
            if !url.is_empty() {
                return format!("/api/proxy/image?url={}", crate::util::q_escape(url));
            }
        }
    }
    String::new()
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
