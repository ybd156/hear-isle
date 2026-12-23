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
mod tests {
    use super::*;
    // `paginate` 只在测试的对照实现里用；主模块的 `use super::{…}` 已不再导入它，
    // 显式补一行（glob 与具名导入同名时以具名为准，不会重复报错）。
    use crate::domain::paginate;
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
                include_online: true,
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

    // ── t134 拼音首字母 ────────────────────────────────────────────────────

    /// 三首中文 + 一首英文的小库（首字母用例的标准夹具）。
    fn build_pinyin_lib(tag: &str) -> Library {
        let dir = tmpdir(&format!("py-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let rows = [
            ("t-zhou", "七里香", "周杰伦", "七里香"),
            ("t-zhang", "逆战", "张杰", "逆战"),
            ("t-lin", "江南", "林俊杰", "江南"),
            ("t-jay", "Jay", "Jay Chou", "Magic"),
        ];
        for (id, title, artist, album) in rows {
            db.upsert_track(Track {
                id: id.to_string(),
                root: "D:/Music".to_string(),
                rel_path: format!("{artist}/{title}.flac"),
                path: format!("D:/Music/{artist}/{title}.flac"),
                title: title.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                duration: 200,
                bitrate: 320_000,
                format: "flac".to_string(),
                size: 1_000,
                mtime: 1_700_000_000,
                added_at: 1_700_000_000,
                ..Default::default()
            });
        }
        db.reindex();
        Library::new(db)
    }

    fn titles_of(lib: &Library, q: &str) -> Vec<String> {
        let page = lib.tracks(&TrackQuery {
            q: Some(q.to_string()),
            limit: usize::MAX,
            ..Default::default()
        });
        page.items.into_iter().map(|t| t.title).collect()
    }

    /// `q=zjl` → 周杰伦，`q=zj` → 张杰 + 周杰伦，`q=jj` → 林俊杰。
    #[test]
    fn pinyin_initials_find_chinese_tracks() {
        let lib = build_pinyin_lib("hit");
        assert_eq!(titles_of(&lib, "zjl"), vec!["七里香"]);
        assert_eq!(titles_of(&lib, "jj"), vec!["江南"]);
        // `zj` 同时前缀命中「张杰」(zj) 与「周杰伦」(zjl)
        let mut zj = titles_of(&lib, "zj");
        zj.sort();
        assert_eq!(zj, vec!["七里香", "逆战"]);
        // 门槛：单字母不进首字母通道 —— `q=j` 只剩原字符串匹配，命中英文 `Jay`
        assert_eq!(titles_of(&lib, "j"), vec!["Jay"]);
        // 首字母索引懒建：一次查询后整库补齐
        assert_eq!(lib.initials_index_len(), 4);
    }

    /// 英文曲名行为不变：`q=jay` 只命中真正的 `Jay`，不会误伤中文曲目。
    #[test]
    fn pinyin_initials_do_not_disturb_english_queries() {
        let lib = build_pinyin_lib("en");
        assert_eq!(titles_of(&lib, "jay"), vec!["Jay"]);
        assert_eq!(titles_of(&lib, "zhoujielun"), Vec::<String>::new());
        // 中文全名照旧命中（原字符串包含）
        assert_eq!(titles_of(&lib, "周杰伦"), vec!["七里香"]);
        // 首字母只走 starts_with/contains：`zjl` 不会再命中张杰
        assert_eq!(titles_of(&lib, "zjl"), vec!["七里香"]);
    }

    /// `/api/search?q=…` 这条聚合搜索也要吃首字母，且排序不压过原字符串精确命中。
    #[test]
    fn pinyin_initials_are_used_by_search() {
        let lib = build_pinyin_lib("search");
        let res = lib.search("zjl", 100);
        let names: Vec<&str> = res.tracks.iter().map(|s| s.track.artist.as_str()).collect();
        assert_eq!(names, vec!["周杰伦"]);
        // 原字符串精确命中优先：`江南` 标题 == 查询时 score=100
        let res2 = lib.search("江南", 100);
        assert_eq!(res2.tracks[0].track.title, "江南");
        assert_eq!(res2.tracks[0].score, 100.0);
    }

    /// 性能对照（手动跑）：与 t101 同一口径 —— in-process 调 `Library::tracks`，
    /// 5000 首库、`limit=50`、默认排序，300 次取 p50/p95（微秒）。
    ///
    /// `cargo test -p tingyu-server --offline t134_perf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn t134_perf_tracks_p50_p95() {
        let n = env_usize("T134_PERF_N", 5000);
        let iters = env_usize("T134_PERF_ITERS", 300);
        let lib = build_lib(n);
        let q = TrackQuery {
            limit: 50,
            ..Default::default()
        };
        for _ in 0..20 {
            std::hint::black_box(lib.tracks(&q));
        }
        let mut us: Vec<u128> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            let page = lib.tracks(&q);
            std::hint::black_box(&page);
            us.push(t0.elapsed().as_micros());
        }
        us.sort_unstable();
        let pick = |p: f64| us[((us.len() as f64 * p) as usize).min(us.len() - 1)] as f64 / 1000.0;
        eprintln!(
            "T134|perf|n={n}|limit=50|iters={iters}|p50={:.3}ms|p95={:.3}ms",
            pick(0.50),
            pick(0.95)
        );
    }

    /// 同一口径量一把「首字母查询」的代价（首查整库建索引 vs 热度后）。
    #[test]
    #[ignore]
    fn t134_perf_initials_query() {
        let n = env_usize("T134_PERF_N", 5000);
        let lib = build_lib(n);
        let q = TrackQuery {
            q: Some("zjl".to_string()),
            limit: 50,
            ..Default::default()
        };
        let t0 = std::time::Instant::now();
        std::hint::black_box(lib.tracks(&q));
        let cold = t0.elapsed().as_micros() as f64 / 1000.0;
        let mut us: Vec<u128> = Vec::with_capacity(100);
        for _ in 0..100 {
            let t1 = std::time::Instant::now();
            std::hint::black_box(lib.tracks(&q));
            us.push(t1.elapsed().as_micros());
        }
        us.sort_unstable();
        let p50 = us[50] as f64 / 1000.0;
        eprintln!(
            "T134|perf-initials|n={n}|cold={cold:.3}ms|warm_p50={p50:.3}ms|indexed={}",
            lib.initials_index_len()
        );
    }

    // ── t140：albums / artists / search 的读路径索引 ─────────────────────────
    //
    // 双闸门（与 t101 同一套办法）：
    // 1. 改前实现逐字复制成 oracle（`reference_albums` / `reference_artists` /
    //    `reference_search`），按 seed 生成 200 组参数逐组 diff=0；
    // 2. 真实 5000 首夹具上把首屏与末屏 JSON **逐字节**比对。
    // 另加四条写路径的失效测试（upsert / reload / prune / set_settings）。
    // （`paginate` 的导入由 t134 在 mod tests 顶部统一给出，这里不再重复。）

    /// 改前 `Library::albums` 的逐字复制（整份 clone → 比较器里 lowercase →
    /// 全库补封面 → 切片）。只做对照，别在生产路径调。
    fn reference_albums(lib: &Library, sort: &str, limit: usize, offset: usize) -> Page<Album> {
        let mut items = lib.db().albums();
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
                if let Some(url) = lib.album_online_cover(&a.id) {
                    a.cover = url;
                }
            }
        }
        let total = items.len();
        Page::new(total, paginate(&items, limit, offset))
    }

    /// 改前 `Library::artists` 的逐字复制。
    fn reference_artists(lib: &Library, sort: &str, limit: usize, offset: usize) -> Page<Artist> {
        let mut items = lib.db().artists();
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

    /// 改前 `Library::search` 的逐字复制（整份 clone + 每首 3 次 `to_lowercase`）。
    ///
    /// 首字母通道照抄（`initials_hit`），所以 `q=zjl` 这类也能逐字节比。
    fn reference_search(lib: &Library, query: &str, track_cap: usize) -> SearchResult {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return SearchResult::default();
        }
        if pinyin::looks_like_initials(&needle) {
            lib.ensure_initials_index();
        }
        let mut tracks: Vec<ScoredTrack> = lib
            .db()
            .visible_tracks()
            .into_iter()
            .filter_map(|t| {
                if match_track(&t, &needle) {
                    return Some(ScoredTrack {
                        score: score_track(&t, &needle),
                        track: t,
                    });
                }
                if pinyin::looks_like_initials(&needle) {
                    if let Some(strong) = lib.initials_hit(&t, &needle) {
                        return Some(ScoredTrack {
                            score: if strong { 70.0 } else { 30.0 },
                            track: t,
                        });
                    }
                }
                None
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
        let albums = lib
            .db()
            .albums()
            .into_iter()
            .filter(|a| {
                a.name.to_lowercase().contains(&needle) || a.artist.to_lowercase().contains(&needle)
            })
            .collect();
        let artists = lib
            .db()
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

    fn json_of<T: Serialize>(v: &T) -> Vec<u8> {
        serde_json::to_vec(v).expect("序列化失败")
    }

    /// 200 组 `(sort, limit, offset)`：limit/offset 覆盖 0 / 1 / MAX / 越界。
    fn page_combos(total: usize, n: usize) -> Vec<(String, usize, usize)> {
        let mut rng = StdRng::seed_from_u64(0x1401_2026);
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            let limit = match k % 6 {
                0 => 50,
                1 => 500,
                2 => usize::MAX,
                3 => 0,
                4 => 1,
                _ => rng.gen_range(0..300),
            };
            let offset = match k % 5 {
                0 => 0,
                1 => rng.gen_range(0..300),
                2 => total.saturating_sub(1),
                3 => total,
                _ => total + 7,
            };
            out.push((SORTS[k % SORTS.len()].to_string(), limit, offset));
        }
        out
    }

    /// 宽夹具：`artists × albums_per × tracks_per`，名字大小写混排、`added_at` 大量并列。
    ///
    /// `build_lib` 的艺术家只有 5 组、专辑只有 25 组（`artists[i % 6]` 决定了上限），
    /// 拿它压 artists 分页等于只测了很小的一片；这里单独造一个宽的，
    /// 让 `limit=1 / 50 / MAX`、`offset=total-1 / total / total+7` 真的跨过边界。
    fn wide_lib(tag: &str, artists: usize, albums_per: usize, tracks_per: usize) -> Library {
        let dir = tmpdir(&format!("t140-wide-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let mut n = 0usize;
        for a in 0..artists {
            // 大小写混排：偶数行小写、奇数行原样，排序必须按小写比较。
            let artist = if a % 2 == 0 {
                format!("Artist {}", a / 2)
            } else {
                format!("artist {}", a / 2)
            };
            for b in 0..albums_per {
                let album = if b % 2 == 0 {
                    format!("Album {a}-{b}")
                } else {
                    format!("album {a}-{b}")
                };
                for t in 0..tracks_per {
                    db.upsert_track(Track {
                        id: format!("w{n}"),
                        root: "D:/Music".to_string(),
                        rel_path: format!("{artist}/{album}/{t}.flac"),
                        path: format!("D:/Music/{artist}/{album}/{t}.flac"),
                        // 标题保持唯一：宽夹具要的是「多专辑/多艺术家」，
                        // 若撞上 store 的去重键会留下 hidden，专辑数就不受控了。
                        title: format!("Track {a}-{b}-{t}"),
                        artist: artist.clone(),
                        album: album.clone(),
                        genre: "Rock".to_string(),
                        duration: 100 + (t as i32) * 3,
                        bitrate: 320_000,
                        format: "flac".to_string(),
                        // 只取 3 个值：并列元素很多，稳定排序的并列分支才被测到。
                        added_at: 1_700_000_000 + ((a + b) % 3) as i64,
                        ..Default::default()
                    });
                    n += 1;
                }
            }
        }
        db.reindex();
        eprintln!("T140|fixture|wide|tracks={n}|artists={artists}|albums={}", artists * albums_per);
        Library::new(db)
    }

    /// 主闸门①：albums / artists 各 200 组 + search 125 组，逐组比 JSON 字节。
    #[test]
    fn albums_artists_search_match_reference_impl() {
        let lib = build_lib(env_usize("T140_N", 900));
        // 宽夹具专压 albums / artists 的分页与并列排序。
        let wide = wide_lib("w", 40, 3, 4);
        let n_albums = lib.db().albums().len();
        let n_artists = lib.db().artists().len();
        assert!(
            n_albums > 20 && n_artists >= 5,
            "夹具太小（albums={n_albums}, artists={n_artists}）"
        );
        let w_albums = wide.db().albums().len();
        let w_artists = wide.db().artists().len();
        // 注意：`Artist 0` 与 `artist 0` 会归到同一个艺术家（`norm_key` 全小写），
        // 所以 40 行只产出 20 组艺术家 —— 大小写归并本身就是被测行为之一。
        assert!(
            w_albums > 100 && w_artists >= 20,
            "宽夹具太小（albums={w_albums}, artists={w_artists}）"
        );

        let mut album_pages = 0;
        for (tag, target, total) in [("real", &lib, n_albums), ("wide", &wide, w_albums)] {
            for (k, (sort, limit, offset)) in page_combos(total, 200).iter().enumerate() {
                let new = target.albums(sort, *limit, *offset);
                let old = reference_albums(target, sort, *limit, *offset);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "albums[{tag}] combo #{k}（sort={sort}, limit={limit}, offset={offset}）不一致"
                );
                if !new.items.is_empty() {
                    album_pages += 1;
                }
            }
        }

        let mut artist_pages = 0;
        for (tag, target, total) in [("real", &lib, n_artists), ("wide", &wide, w_artists)] {
            for (k, (sort, limit, offset)) in page_combos(total, 200).iter().enumerate() {
                let new = target.artists(sort, *limit, *offset);
                let old = reference_artists(target, sort, *limit, *offset);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "artists[{tag}] combo #{k}（sort={sort}, limit={limit}, offset={offset}）不一致"
                );
                if !new.items.is_empty() {
                    artist_pages += 1;
                }
            }
        }

        // 搜索：空串 / 大小写 / 中文 / 标点 / 首字母 / 无命中。
        let needles = [
            "", " ", "night", "NIGHT", "Night", "夜", "夜曲", "nova", "Nova", "remix", "Remix",
            "song (remix)", "SONG (remix)", "a", "Über", "über", "，", "(remix)", "zzz", "zjl",
            "intro", "unknown-artist", "The_River", "_", "city lights",
        ];
        let caps = [0usize, 1, 5, 100, usize::MAX];
        let mut searched = 0;
        for (i, needle) in needles.iter().enumerate() {
            for (j, cap) in caps.iter().enumerate() {
                let new = lib.search(needle, *cap);
                let old = reference_search(&lib, needle, *cap);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "search 不一致（needle={needle:?}, cap={cap}，组合 {i}/{j}）"
                );
                if !new.tracks.is_empty() || !new.albums.is_empty() || !new.artists.is_empty() {
                    searched += 1;
                }
            }
        }
        assert!(searched > 40, "搜索命中组合太少（{searched}），覆盖不足");
        eprintln!(
            "T140|oracle|tracks={}|albums={n_albums}|artists={n_artists}|wide_albums={w_albums}|wide_artists={w_artists}|album_pages={album_pages}/400|artist_pages={artist_pages}/400|search_combos={}|hits={searched}|diff=0",
            lib.db().tracks().len(),
            needles.len() * caps.len()
        );
    }

    /// 主闸门②：真实 5000 首夹具上，首屏与末屏的 JSON 逐字节相同。
    ///
    /// 用 `wide_lib(50, 20, 5)` = 5000 首 / 1000 专辑 / 25 艺术家：
    /// `build_lib` 的专辑名只有 7 种（受夹具数组限制），5000 首也只有 25 个专辑，
    /// 拿它测分页测不到东西。
    #[test]
    fn albums_first_and_last_page_bytes_match_on_5000() {
        let n = env_usize("T140_BIG_N", 5000);
        let artists = env_usize("T140_BIG_ARTISTS", 50);
        let albums_per = env_usize("T140_BIG_ALBUMS", 20);
        let tracks_per = (n / (artists * albums_per)).max(1);
        let lib = wide_lib("big", artists, albums_per, tracks_per);
        let n_tracks = lib.db().tracks().len();
        let total = lib.db().albums().len();
        assert!(total > 100, "夹具专辑数只有 {total}，覆盖不够");
        let cases: [(&str, usize, usize); 6] = [
            ("name", 50, 0),
            ("name", 50, total.saturating_sub(50)),
            ("artist", 50, 0),
            ("artist", 50, total.saturating_sub(50)),
            ("recent", 50, 0),
            ("recent", 50, total.saturating_sub(50)),
        ];
        for (sort, limit, offset) in cases {
            let new = lib.albums(sort, limit, offset);
            let old = reference_albums(&lib, sort, limit, offset);
            assert_eq!(
                json_of(&new),
                json_of(&old),
                "albums 逐字节不一致（sort={sort}, limit={limit}, offset={offset}）"
            );
        }
        let at = lib.db().artists().len();
        for sort in ["name", "albumCount", "trackCount"] {
            for offset in [0usize, at.saturating_sub(50)] {
                assert_eq!(
                    json_of(&lib.artists(sort, 50, offset)),
                    json_of(&reference_artists(&lib, sort, 50, offset)),
                    "artists 逐字节不一致（sort={sort}, offset={offset}）"
                );
            }
        }
        eprintln!("T140|bytes|tracks={n_tracks}|albums={total}|artists={at}|pages=12|diff=0");
    }

    // ── 四条写路径的失效测试 ────────────────────────────────────────────────

    fn tiny(tag: &str, n: usize) -> Library {
        let dir = tmpdir(&format!("t140-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        for i in 0..n {
            db.upsert_track(Track {
                id: format!("t{i}"),
                root: "D:/Music".to_string(),
                rel_path: format!("A/{i}.flac"),
                path: format!("D:/Music/A/{i}.flac"),
                title: format!("歌 {i}"),
                artist: "甲".to_string(),
                album: "同名专辑".to_string(),
                duration: 100,
                bitrate: 320_000,
                format: "flac".to_string(),
                added_at: 1_700_000_000 + i as i64,
                ..Default::default()
            });
        }
        db.reindex();
        Library::new(db)
    }

    /// t167：`/api/folders` 空 `path` 必须列出 root 这一层。
    /// 2026-12-16 线上事故：handler 把空 path 填成 `root`（`/music`），
    /// `normalize_sub` 后变 `music`，拿 `music/` 当 rel_path 前缀一条也匹配不上。
    #[test]
    fn folder_view_empty_sub_lists_root_level() {
        let lib = tiny("folders", 2);
        let v = lib.folder_view("D:/Music", "");
        assert_eq!(v.dirs.len(), 1, "根下应列出子目录 A");
        assert_eq!(v.dirs[0].name, "A");
        assert_eq!(v.dirs[0].track_count, 2);
        assert!(v.tracks.is_empty(), "两层深的曲目不该直接列在根层");

        let sub = lib.folder_view("D:/Music", "A");
        assert_eq!(sub.tracks.len(), 2, "进到 A 应看到 2 首");
        assert!(sub.dirs.is_empty());
    }

    fn album_count_of(lib: &Library, album: &str) -> i32 {
        lib.albums("name", usize::MAX, 0)
            .items
            .into_iter()
            .find(|a| a.name == album)
            .map(|a| a.track_count)
            .unwrap_or(0)
    }

    /// 写路径 1：`upsert_track` + `reindex` 之后，列表/专辑计数/搜索立刻变。
    #[test]
    fn index_refreshes_after_upsert_and_reindex() {
        let lib = tiny("upsert", 3);
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);
        assert!(lib.search("歌 9", 0).tracks.is_empty());

        lib.db().upsert_track(Track {
            id: "t-new".to_string(),
            root: "D:/Music".to_string(),
            rel_path: "B/9.flac".to_string(),
            path: "D:/Music/B/9.flac".to_string(),
            title: "歌 9".to_string(),
            artist: "乙".to_string(),
            album: "新专辑".to_string(),
            duration: 100,
            bitrate: 320_000,
            format: "flac".to_string(),
            added_at: 1_700_000_100,
            ..Default::default()
        });
        lib.db().reindex();

        assert_eq!(album_count_of(&lib, "新专辑"), 1, "新专辑没出现在 albums");
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);
        let hit = lib.search("歌 9", 0);
        assert_eq!(hit.tracks.len(), 1, "新曲目没进搜索");
        assert_eq!(hit.tracks[0].track.id, "t-new");
        // 注意 `/api/search` 的 artists 是**按艺术家名**命中的（不是按曲目），
        // 所以这里用名字查，别用曲名 —— 用曲名断言是测试自己的坑。
        assert_eq!(lib.artists("name", usize::MAX, 0).total, 2, "新艺术家没进 artists");
        assert_eq!(lib.search("乙", 0).artists.len(), 1, "按艺术家名搜不到新艺术家");
        assert_eq!(lib.search("乙", 0).tracks.len(), 1, "按艺术家名搜不到新曲目");
    }

    /// 写路径 2：`remove_track` 之后，列表与专辑计数立刻少一条（不能「删了还在」）。
    #[test]
    fn index_refreshes_after_remove_track() {
        let lib = tiny("remove", 4);
        assert_eq!(album_count_of(&lib, "同名专辑"), 4);
        assert_eq!(lib.search("歌 2", 0).tracks.len(), 1);

        assert!(lib.db().remove_track("t2"));
        assert_eq!(album_count_of(&lib, "同名专辑"), 3, "删歌后专辑计数没变");
        assert!(lib.search("歌 2", 0).tracks.is_empty(), "删歌后还能搜到");
        assert_eq!(lib.artists("name", usize::MAX, 0).items[0].track_count, 3);
        let ids: Vec<String> = lib
            .tracks(&TrackQuery {
                limit: usize::MAX,
                ..Default::default()
            })
            .items
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert!(!ids.contains(&"t2".to_string()));
    }

    /// 写路径 3：`prune`（扫描收尾的 retain 删除）之后索引同步。
    #[test]
    fn index_refreshes_after_prune() {
        let lib = tiny("prune", 5);
        assert_eq!(album_count_of(&lib, "同名专辑"), 5);
        let seen: std::collections::HashSet<String> = (0..2)
            .map(|i| tingyu_core::store::track_key("D:/Music", &format!("A/{i}.flac")))
            .collect();
        assert_eq!(lib.db().prune(&seen), 3);
        assert_eq!(album_count_of(&lib, "同名专辑"), 2, "prune 后专辑计数没变");
        assert!(lib.search("歌 4", 0).tracks.is_empty(), "prune 后还能搜到");
        assert_eq!(lib.search("歌", 0).tracks.len(), 2);
    }

    /// 写路径 4：`set_settings`（dedupe 切换 → hidden 重算）之后可见性与计数立刻变。
    #[test]
    fn index_refreshes_after_set_settings_hidden_change() {
        let dir = tmpdir("t140-settings");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        assert!(db.settings().dedupe, "新库默认 dedupe=true");
        for (id, bitrate, title) in [
            ("hi", 320_000, "重复歌"),
            ("lo", 128_000, "重复歌"),
            ("other", 320_000, "别的歌"),
        ] {
            db.upsert_track(Track {
                id: id.to_string(),
                root: "D:/Music".to_string(),
                rel_path: format!("A/{id}.flac"),
                path: format!("D:/Music/A/{id}.flac"),
                title: title.to_string(),
                artist: "甲".to_string(),
                album: "同名专辑".to_string(),
                duration: 100,
                bitrate,
                format: "flac".to_string(),
                added_at: 1_700_000_000,
                ..Default::default()
            });
        }
        db.reindex();
        let lib = Library::new(db);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            1,
            "dedupe=true 应只留一条"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 2);

        let mut s = lib.db().settings();
        s.dedupe = false;
        lib.db().set_settings(s);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            2,
            "关掉 dedupe 后 hidden 没刷新"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);

        let mut s = lib.db().settings();
        s.dedupe = true;
        lib.db().set_settings(s);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            1,
            "开回 dedupe 后 hidden 没刷新"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 2);
    }
    fn p50_p95<F: FnMut()>(iters: usize, mut f: F) -> (f64, f64) {
        for _ in 0..20 {
            f();
        }
        let mut us: Vec<u128> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            f();
            us.push(t0.elapsed().as_micros());
        }
        us.sort_unstable();
        let pick = |p: f64| us[((us.len() as f64 * p) as usize).min(us.len() - 1)] as f64 / 1000.0;
        (pick(0.50), pick(0.95))
    }

    /// t140 性能对照（手动跑，release）。
    ///
    /// ```powershell
    /// cargo test -p tingyu-server --release --offline --bin tingyu t140_perf -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn t140_perf_albums_artists_search_tracks() {
        let iters = env_usize("T140_PERF_ITERS", 300);
        let lib = wide_lib("perf", 50, 20, 5); // 5000 首 / 1000 专辑 / 25 艺术家
        let n = lib.db().tracks().len();
        assert!(n >= 5000, "性能夹具只有 {n} 首");

        let cases: [(&str, Box<dyn Fn(&Library) -> usize>, Box<dyn Fn(&Library) -> usize>); 4] = [
            (
                "albums.name50",
                Box::new(|l| json_of(&l.albums("name", 50, 0)).len()),
                Box::new(|l| json_of(&reference_albums(l, "name", 50, 0)).len()),
            ),
            (
                "albums.recent50",
                Box::new(|l| json_of(&l.albums("recent", 50, 0)).len()),
                Box::new(|l| json_of(&reference_albums(l, "recent", 50, 0)).len()),
            ),
            (
                "artists.name50",
                Box::new(|l| json_of(&l.artists("name", 50, 0)).len()),
                Box::new(|l| json_of(&reference_artists(l, "name", 50, 0)).len()),
            ),
            (
                "search.track",
                Box::new(|l| json_of(&l.search("track 1", 100)).len()),
                Box::new(|l| json_of(&reference_search(l, "track 1", 100)).len()),
            ),
        ];
        for (name, new_f, old_f) in cases {
            let (np50, np95) = p50_p95(iters, || {
                std::hint::black_box(new_f(&lib));
            });
            let (op50, op95) = p50_p95(iters, || {
                std::hint::black_box(old_f(&lib));
            });
            eprintln!(
                "T140|perf|case={name}|n={n}|iters={iters}|new_p50={np50:.3}|new_p95={np95:.3}|old_p50={op50:.3}|old_p95={op95:.3}|x={:.2}",
                op50 / np50
            );
        }

        // tracks500：把「整份 clone / 筛+排 / 页内 clone / 序列化」拆开量，
        // 决定还值不值得动（任务要求：先量三段占比再动）。
        let q = TrackQuery {
            limit: 500,
            ..Default::default()
        };
        let (clone_all, _) = p50_p95(iters, || {
            std::hint::black_box(lib.db().tracks());
        });
        let (filter_sort, _) = p50_p95(iters, || {
            let mut items = lib.db().visible_tracks();
            items.retain(|t| lib.matches(t, &q));
            sort_tracks(&mut items, &q.sort);
            std::hint::black_box(&items);
        });
        let (new_page, _) = p50_p95(iters, || {
            std::hint::black_box(lib.tracks(&q));
        });
        let page = lib.tracks(&q);
        let (serde, _) = p50_p95(iters, || {
            std::hint::black_box(json_of(&page));
        });
        eprintln!(
            "T140|seg|tracks500|n={n}|clone_all={clone_all:.3}|filter_sort={filter_sort:.3}|new_page_total={new_page:.3}|page_serde={serde:.3}"
        );
    }

    // ── t148 `/api/search` 的歌单命中 ─────────────────────────────────────

    /// 造一个歌单。`Library` 只有读路径，写歌单要走 `Db` 的数据面。
    fn playlist(id: &str, name: &str, updated_at: i64, ids: &[&str]) -> Playlist {
        Playlist {
            id: id.to_string(),
            name: name.to_string(),
            owner: "admin".to_string(),
            track_ids: ids.iter().map(|s| s.to_string()).collect(),
            updated_at,
            ..Default::default()
        }
    }

    fn push_playlist(lib: &Library, p: Playlist) {
        lib.db().write().data.playlists.push(p);
    }

    /// ①按歌单名命中。
    #[test]
    fn search_playlists_hits_by_name() {
        let lib = tiny("pl-hit", 3);
        push_playlist(&lib, playlist("p1", "同花顺进行曲", 100, &["t0", "t1"]));
        push_playlist(&lib, playlist("p2", "夜曲合集", 200, &["t2"]));

        let hits = lib.search_playlists("同花顺", 100);
        assert_eq!(hits.len(), 1, "只该命中歌单名包含「同花顺」的那一个");
        assert_eq!(hits[0].id, "p1");
        assert_eq!(hits[0].name, "同花顺进行曲");
        assert_eq!(hits[0].owner, "admin");
        assert_eq!(hits[0].track_count, 2);
        assert_eq!(hits[0].matched, "name", "命中的列是 name");
    }

    /// ②大小写/首尾空格归一命中（与 `matches()` 同一口径）。
    #[test]
    fn search_playlists_normalizes_case_and_outer_spaces() {
        let lib = tiny("pl-norm", 1);
        push_playlist(&lib, playlist("p1", "Midnight Drive", 100, &["t0"]));
        for q in ["midnight", "MIDNIGHT", "  Midnight  ", "night dri"] {
            assert_eq!(
                lib.search_playlists(q, 100).len(),
                1,
                "query {q:?} 该命中「Midnight Drive」"
            );
        }
        // 与 `matches()` 一致：只 trim 首尾 + to_lowercase，**不折叠中间空白**。
        assert!(
            lib.search_playlists("mid night", 100).is_empty(),
            "中间空格不该被当成归一化目标"
        );
    }

    /// ③无命中回空数组（含「一个歌单都没有」与空关键词）。
    #[test]
    fn search_playlists_no_hit_is_empty() {
        let lib = tiny("pl-none", 1);
        push_playlist(&lib, playlist("p1", "同花顺进行曲", 100, &[]));
        assert!(lib.search_playlists("zzz", 100).is_empty());
        assert!(lib.search_playlists("   ", 100).is_empty(), "空关键词回空");

        let empty = tiny("pl-empty", 0);
        assert!(
            empty.search_playlists("同花顺", 100).is_empty(),
            "没有歌单时回空数组，不是 panic"
        );
    }

    /// ④`trackCount` 把「path 为空但在线」的曲目算进去，悬空 id 不算。
    ///
    /// 对应 2026-12-15 的事故：在线虚拟曲目 `path` 为空，任何「按文件是否存在」
    /// 的过滤都会把它们当成不存在 —— 这里只按 id 是否在库里判。
    #[test]
    fn search_playlist_track_count_counts_online_tracks() {
        let lib = tiny("pl-online", 2);
        lib.db().upsert_track(Track {
            id: "on00000000000001".to_string(),
            title: "游京 (奋斗进行曲)".to_string(),
            artist: "DJ筱轩".to_string(),
            online_source: "netease".to_string(),
            ..Default::default() // root / rel_path / path 全空 = 在线虚拟曲目
        });
        lib.db().reindex();

        push_playlist(
            &lib,
            playlist("p1", "同花顺进行曲", 100, &["t0", "on00000000000001", "gone"]),
        );
        let hits = lib.search_playlists("同花顺", 100);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].track_count, 2,
            "path 为空的在线曲目必须算进 trackCount，悬空 id 不算"
        );
    }

    /// ⑤排序：完全相等 > 前缀 > 包含，同档 `updatedAt` 降序；上限与 tracks 一致。
    #[test]
    fn search_playlists_orders_exact_prefix_contains_then_updated_at() {
        let lib = tiny("pl-order", 0);
        push_playlist(&lib, playlist("p-contains", "我的夜曲收藏", 900, &[]));
        push_playlist(&lib, playlist("p-exact", "夜曲", 100, &[]));
        push_playlist(&lib, playlist("p-prefix-new", "夜曲 remix", 800, &[]));
        push_playlist(&lib, playlist("p-prefix-old", "夜曲 live", 200, &[]));

        let ids: Vec<String> = lib
            .search_playlists("夜曲", 100)
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(
            ids,
            vec!["p-exact", "p-prefix-new", "p-prefix-old", "p-contains"],
            "名称完全相等 > 前缀命中 > 包含命中；同级按 updatedAt 降序"
        );

        let capped: Vec<String> = lib
            .search_playlists("夜曲", 2)
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(capped, vec!["p-exact", "p-prefix-new"], "cap 与 tracks 一样截断");
    }

    /// 封面口径：显式 cover 优先，其次第一首带 coverKey 的曲目，再其次在线封面。
    #[test]
    fn search_playlist_cover_matches_list_page_rules() {
        let lib = tiny("pl-cover", 2);
        let mut explicit = playlist("p-exp", "显式封面", 300, &["t0"]);
        explicit.cover = "https://example.com/a.jpg".to_string();
        push_playlist(&lib, explicit);

        lib.db().upsert_track(Track {
            id: "t-covered".to_string(),
            root: "D:/Music".to_string(),
            rel_path: "A/c.flac".to_string(),
            path: "D:/Music/A/c.flac".to_string(),
            title: "有封面".to_string(),
            cover_key: "ck-1".to_string(),
            ..Default::default()
        });
        lib.db().reindex();
        push_playlist(&lib, playlist("p-key", "封面取曲目", 200, &["t-covered"]));
        push_playlist(&lib, playlist("p-none", "没有封面", 100, &["t0"]));

        let hits = lib.search_playlists("封面", 100);
        let by_id = |id: &str| hits.iter().find(|h| h.id == id).unwrap().cover.clone();
        assert_eq!(
            by_id("p-exp"),
            "/api/proxy/image?url=https%3A%2F%2Fexample.com%2Fa.jpg"
        );
        assert_eq!(by_id("p-key"), "/api/cover/ck-1");
        assert_eq!(by_id("p-none"), "");
    }

    /// 歌手没有自己的封面时，用他名下第一张有封面的专辑兜底（在线专辑封面也算）。
    #[test]
    fn artist_cover_falls_back_to_album_cover() {
        let dir = tmpdir("artist-cover");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        db.upsert_track(Track {
            id: "t-online".to_string(),
            path: "D:/Music/在线/a.flac".to_string(),
            rel_path: "在线/a.flac".to_string(),
            root: "D:/Music".to_string(),
            title: "夜曲".to_string(),
            artist: "周杰伦".to_string(),
            album: "十一月的萧邦".to_string(),
            // 本地文件没有 cover_key，但下载/在线元数据里带了在线封面
            online_cover: "https://p1.music.126.net/abc.jpg".to_string(),
            ..Default::default()
        });
        db.reindex();
        let lib = Library::new(db);

        // 专辑层：先用在线封面兜底
        let album = lib.albums("name", 10, 0).items.remove(0);
        assert!(album.cover.contains("/api/proxy/image?url="));
        // 歌手层：cover_key 为空，靠 artist_cover_fallback 拿专辑封面
        let ar = lib
            .artists("name", 10, 0)
            .items
            .into_iter()
            .find(|a| a.name == "周杰伦")
            .unwrap();
        assert!(ar.cover_key.is_empty(), "该夹具里歌手本身没有独立封面 key");
        let fb = lib.artist_cover_fallback("周杰伦").expect("应回退到专辑封面");
        assert!(fb.starts_with("/api/proxy/image?url="), "回退值应是代理地址：{fb}");
        assert!(lib.artist_cover_fallback("查无此人").is_none());
    }

    // ── 歌单已下载曲目本地化（用户反馈：歌单里已下载的歌曲消失） ─────────────

    /// 回归：歌单 22 首在线曲目，其中 14 首下载落地后 reindex 会把虚拟曲目置
    /// `hidden`。`visible_tracks_by_ids` 必须先映射到本地曲目再判 hidden，
    /// 歌单详情仍应是 22 首且已下载条目带本地 path；歌单详情与收藏同口径。
    #[test]
    fn visible_tracks_by_ids_keeps_playlist_22_after_download() {
        let dir = tmpdir("pl-local-22");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let total = 22usize;
        let downloaded = 14usize;
        let mut playlist_ids: Vec<String> = Vec::new();
        for i in 0..total {
            let vid = format!("on{i:014}");
            db.upsert_track(Track {
                id: vid.clone(),
                title: format!("同花顺进行曲 {i}"),
                artist: "DJ".to_string(),
                online_source: "netease".to_string(),
                online_id: format!("oid{i}"),
                ..Default::default()
            });
            playlist_ids.push(vid);
        }

        // 模拟下载落地：14 首本地文件入库 + 写 online_refs 映射。
        let mut local_paths: Vec<String> = Vec::new();
        for i in 0..downloaded {
            let file = dir.join(format!("downloaded-{i}.flac"));
            std::fs::write(&file, b"FLAC").unwrap();
            let path = file.to_string_lossy().to_string();
            db.upsert_track(Track {
                id: format!("local{i:02}"),
                root: dir.to_string_lossy().to_string(),
                rel_path: format!("downloaded-{i}.flac"),
                path: path.clone(),
                title: format!("同花顺进行曲 {i}"),
                artist: "DJ".to_string(),
                format: "flac".to_string(),
                ..Default::default()
            });
            assert!(db.set_online_ref("netease", &format!("oid{i}"), &path));
            local_paths.push(path);
        }
        db.reindex();

        for i in 0..downloaded {
            assert!(
                db.track(&playlist_ids[i]).unwrap().hidden,
                "第 {i} 首下载落地后虚拟曲目应被 reindex 置 hidden"
            );
        }
        assert!(
            !db.track(&playlist_ids[downloaded]).unwrap().hidden,
            "未下载虚拟曲目不应 hidden"
        );

        let lib = Library::new(db.clone());
        let got = lib.visible_tracks_by_ids(&playlist_ids);
        assert_eq!(
            got.len(),
            22,
            "下载 14 首后歌单仍应 22 首，而不是只剩 8 首（got={:?}）",
            got.iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        for i in 0..downloaded {
            assert_eq!(got[i].id, format!("local{i:02}"), "第 {i} 首应映射到本地曲目");
            assert_eq!(got[i].path, local_paths[i], "映射后的本地 path 应非空且正确");
            assert!(!got[i].path.trim().is_empty(), "已下载条目 path 必须非空");
            assert!(
                got[i].online_source.is_empty() && got[i].online_id.is_empty(),
                "替换成本地曲目后应清空在线身份"
            );
        }
        for i in downloaded..total {
            assert_eq!(got[i].id, playlist_ids[i], "未下载虚拟曲目保持原样");
            assert!(got[i].is_virtual(), "未下载曲目仍是虚拟曲目");
        }

        // 歌单详情（`Collections::detail`）走同一链路：22 首、本地 path 非空。
        let coll = crate::domain::collections::Collections::new(db.clone());
        {
            let mut g = db.write();
            g.data.playlists.push(Playlist {
                id: "pl-tonghuashun".to_string(),
                name: "同花顺进行曲".to_string(),
                owner: "admin".to_string(),
                track_ids: playlist_ids.clone(),
                ..Default::default()
            });
        }
        let detail = coll.detail("pl-tonghuashun", "admin", true).expect("歌单应存在");
        assert_eq!(detail.tracks.len(), 22, "歌单详情也应保留全部 22 首");
        assert_eq!(detail.tracks[0].id, "local00");
        assert_eq!(detail.tracks[0].path, local_paths[0]);
        assert!(detail.tracks[0].online_id.is_empty());

        // 收藏同口径：收藏的虚拟曲目下载后应返回本地曲目，而不是因 hidden 消失。
        assert!(coll.set_favorite("admin", &playlist_ids[1], true));
        let favs = coll.favorites("admin");
        assert_eq!(favs.items.len(), 1, "收藏的已下载曲目不应消失");
        assert_eq!(favs.items[0].id, "local01");
        assert_eq!(favs.items[0].path, local_paths[1]);
        assert!(favs.items[0].online_id.is_empty());
    }

    /// 兜底：没有 `online_refs` 映射时，hidden 虚拟曲目只要库里存在同源同 id
    /// 且带本地文件的曲目，也应映射为本地曲目；真正无本地副本的 hidden 过滤掉。
    #[test]
    fn visible_tracks_by_ids_maps_hidden_virtual_via_same_origin_fallback() {
        let dir = tmpdir("pl-fallback");
        let file = dir.join("fallback.flac");
        std::fs::write(&file, b"FLAC").unwrap();
        let path = file.to_string_lossy().to_string();
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        db.upsert_track(Track {
            id: "on-fb".to_string(),
            title: "晴天".to_string(),
            online_source: "netease".to_string(),
            online_id: "fb-1".to_string(),
            ..Default::default()
        });
        db.upsert_track(Track {
            id: "local-fb".to_string(),
            root: dir.to_string_lossy().to_string(),
            rel_path: "fallback.flac".to_string(),
            path: path.clone(),
            title: "晴天".to_string(),
            format: "flac".to_string(),
            // 老数据：本地曲目自带在线身份，没有 online_refs 映射。
            online_source: "netease".to_string(),
            online_id: "fb-1".to_string(),
            ..Default::default()
        });
        db.reindex();
        {
            let mut g = db.write();
            let v = g.data.tracks.iter_mut().find(|t| t.id == "on-fb").unwrap();
            v.hidden = true;
        }
        let lib = Library::new(db.clone());
        let got = lib.visible_tracks_by_ids(&["on-fb".to_string()]);
        assert_eq!(got.len(), 1, "hidden 虚拟曲目能映射本地时不能被丢掉");
        assert_eq!(got[0].id, "local-fb");
        assert_eq!(got[0].path, path);
        assert!(got[0].online_source.is_empty() && got[0].online_id.is_empty());

        // 无本地副本的 hidden 虚拟曲目 + hidden 本地副本仍须过滤。
        db.upsert_track(Track {
            id: "on-missing".to_string(),
            title: "没下载".to_string(),
            online_source: "netease".to_string(),
            online_id: "missing-1".to_string(),
            hidden: true,
            ..Default::default()
        });
        db.upsert_track(Track {
            id: "local-hidden".to_string(),
            path: dir.join("hidden.flac").to_string_lossy().to_string(),
            title: "重复副本".to_string(),
            hidden: true,
            ..Default::default()
        });
        let got = lib.visible_tracks_by_ids(&[
            "on-missing".to_string(),
            "local-hidden".to_string(),
            "local-fb".to_string(),
        ]);
        assert_eq!(
            got.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["local-fb"],
            "真正缺失/未下载隐藏曲目与 hidden 本地副本仍应被过滤"
        );
    }
}
