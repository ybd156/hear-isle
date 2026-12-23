//! 歌单 / 收藏 / 播放历史。
//!
//! 三者的共同点是「用户维度的有序集合」，所以放在一起：歌单按 owner 隔离，
//! 收藏与历史按 user 隔离，管理员的可见范围更大。权限判断只在 `can_edit`
//! 一处实现，原生接口和飞牛兼容层都用它。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tingyu_core::{Db, HistoryEntry, Playlist, Track};

use super::library::Library;
use super::Page;

/// 歌单表里存的 `cover` 转成前端可用的地址。
///
/// 三种取值都要认：
/// * 完整 URL（旧的在线封面直链）→ 走同源图片代理；
/// * `/api/...` 已是接口路径 → 原样返回；
/// * 其余视为共享封面库的 key（导入时下载入库的新格式）→ `/api/cover/<key>`。
pub(crate) fn stored_cover_url(raw: &str) -> String {
    let c = raw.trim();
    if c.is_empty() {
        String::new()
    } else if c.starts_with("http://") || c.starts_with("https://") || c.starts_with("//") {
        format!("/api/proxy/image?url={}", crate::util::q_escape(c))
    } else if c.starts_with("/api/") || c.starts_with("/music/") || c.starts_with("data:") {
        c.to_string()
    } else {
        format!("/api/cover/{c}")
    }
}

/// 列表里的歌单项（对外字段固定，飞牛层也用这几个）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    pub track_count: usize,
    #[serde(default)]
    pub created_at: i64,
    pub updated_at: i64,
    pub cover: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
}

/// 歌单详情。
#[derive(Debug, Clone, Serialize)]
pub struct PlaylistDetail {
    pub playlist: Playlist,
    pub tracks: Vec<Track>,
    pub cover: String,
}

/// 虚拟曲目登记（飞牛 App 从在线源直接往歌单里塞曲目时用）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualTrack {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub duration_s: i64,
}

/// 在线虚拟曲目登记的「最高音质」口径：源站有无损时在线层直接取 FLAC（44.1kHz/16bit，
/// 999 kbps），没有无损才降级 320k/128k。虚拟曲目没有本地文件，元数据按这一档登记，
/// 飞牛 App 的歌曲信息页/音质标签才不会把在线歌单里的歌标成 MP3 128kbps。
pub(crate) const VIRTUAL_FORMAT: &str = "flac";
pub(crate) const VIRTUAL_BITRATE: i32 = 999;
/// 999 kbps = 999_000 bit/s ÷ 8 = 124_875 字节/秒。
pub(crate) const VIRTUAL_BYTES_PER_SEC: i64 = 124_875;

/// 把在线虚拟曲目的技术参数写成最高音质口径（FLAC 44.1kHz/16bit 999kbps），
/// `size` 与码率自洽。返回是否发生了改动（供老库启动迁移幂等判断）。
pub(crate) fn fill_virtual_quality_meta(t: &mut Track) -> bool {
    let size = i64::from(t.duration.max(0)) * VIRTUAL_BYTES_PER_SEC;
    let changed = t.format != VIRTUAL_FORMAT
        || t.bitrate != VIRTUAL_BITRATE
        || t.sample_rate != 44100
        || t.channels != 2
        || t.bits_per_sample != 16
        || t.size != size;
    if changed {
        t.format = VIRTUAL_FORMAT.to_string();
        t.bitrate = VIRTUAL_BITRATE;
        t.sample_rate = 44100;
        t.channels = 2;
        t.bits_per_sample = 16;
        t.size = size;
    }
    changed
}

#[derive(Clone)]
pub struct Collections {
    db: Arc<Db>,
    lib: Library,
}

impl Collections {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            lib: Library::new(db.clone()),
            db,
        }
    }

    // ── 歌单 ───────────────────────────────────────────────────────────────

    /// 当前用户能看到的歌单：管理员看全部，普通用户看 owner 为空或自己的。
    pub fn playlists_for(&self, user: &str, admin: bool) -> Vec<PlaylistSummary> {
        let mut items: Vec<PlaylistSummary> = self
            .db
            .playlists()
            .into_iter()
            .filter(|p| admin || p.owner.is_empty() || p.owner == user)
            .map(|p| self.summary(&p))
            .collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }

    pub fn summary(&self, p: &Playlist) -> PlaylistSummary {
        PlaylistSummary {
            id: p.id.clone(),
            name: p.name.clone(),
            comment: p.comment.clone(),
            track_count: p.track_ids.len(),
            created_at: p.created_at,
            updated_at: p.updated_at,
            cover: self.cover_url(p),
            owner: p.owner.clone(),
        }
    }

    /// 歌单封面：显式 cover → 第一首带 cover_key 的曲目 → 第一首带在线封面。
    pub fn cover_url(&self, p: &Playlist) -> String {
        let explicit = stored_cover_url(&p.cover);
        if !explicit.is_empty() {
            return explicit;
        }
        let tracks = self.lib.tracks_by_ids(&p.track_ids);
        for t in tracks.iter() {
            if !t.cover_key.trim().is_empty() {
                return format!("/api/cover/{}", t.cover_key);
            }
        }
        for t in tracks.iter() {
            let url = t.online_cover.trim();
            if !url.is_empty() {
                return format!("/api/proxy/image?url={}", crate::util::q_escape(url));
            }
        }
        String::new()
    }

    pub fn can_view(&self, p: &Playlist, user: &str, admin: bool) -> bool {
        admin || p.owner.is_empty() || p.owner == user
    }

    pub fn can_edit(&self, p: &Playlist, user: &str, admin: bool) -> bool {
        admin || p.owner.is_empty() || p.owner == user
    }

    pub fn detail(&self, id: &str, user: &str, admin: bool) -> Result<PlaylistDetail, ViewError> {
        let Some(p) = self.db.playlist(id) else {
            return Err(ViewError::NotFound);
        };
        if !self.can_view(&p, user, admin) {
            return Err(ViewError::Forbidden);
        }
        let tracks = self.lib.visible_tracks_by_ids(&p.track_ids);
        let cover = self.cover_url(&p);
        Ok(PlaylistDetail {
            playlist: p,
            tracks,
            cover,
        })
    }

    pub fn create(&self, name: &str, owner: &str, track_ids: &[String]) -> Result<Playlist, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("歌单名不能为空".to_string());
        }
        let now = crate::util::now_unix();
        let p = Playlist {
            id: format!("pl{}", crate::util::random_hex(8)),
            name: name.to_string(),
            comment: String::new(),
            owner: owner.to_string(),
            track_ids: dedupe_ids(track_ids),
            created_at: now,
            updated_at: now,
            cover: String::new(),
        };
        {
            let mut g = self.db.write();
            g.data.playlists.push(p.clone());
        }
        self.db.save();
        Ok(p)
    }

    /// 改名字 / 改备注。`name` 为 None 或空白时不动名字；`comment` 只要给了就覆盖。
    pub fn update(&self, id: &str, name: Option<&str>, comment: Option<&str>) -> bool {
        let mut g = self.db.write();
        let Some(p) = g.data.playlists.iter_mut().find(|p| p.id == id) else {
            return false;
        };
        if let Some(n) = name {
            let n = n.trim();
            if !n.is_empty() {
                p.name = n.to_string();
            }
        }
        if let Some(c) = comment {
            p.comment = c.trim().to_string();
        }
        p.updated_at = crate::util::now_unix();
        drop(g);
        self.db.save();
        true
    }

    pub fn delete(&self, id: &str) -> bool {
        let mut g = self.db.write();
        let before = g.data.playlists.len();
        g.data.playlists.retain(|p| p.id != id);
        let removed = g.data.playlists.len() != before;
        drop(g);
        if removed {
            self.db.save();
        }
        removed
    }

    /// 追加曲目（自动去重）。返回实际新增条数。
    pub fn add_tracks(&self, id: &str, ids: &[String]) -> Option<usize> {
        let mut g = self.db.write();
        let Some(p) = g.data.playlists.iter_mut().find(|p| p.id == id) else {
            return None;
        };
        let mut added = 0usize;
        let mut seen: std::collections::HashSet<String> =
            p.track_ids.iter().cloned().collect();
        for tid in ids {
            if tid.trim().is_empty() {
                continue;
            }
            if seen.insert(tid.clone()) {
                p.track_ids.push(tid.clone());
                added += 1;
            }
        }
        p.updated_at = crate::util::now_unix();
        drop(g);
        self.db.save();
        Some(added)
    }

    pub fn remove_track(&self, id: &str, track_id: &str) -> Option<bool> {
        let mut g = self.db.write();
        let Some(p) = g.data.playlists.iter_mut().find(|p| p.id == id) else {
            return None;
        };
        let before = p.track_ids.len();
        p.track_ids.retain(|x| x != track_id);
        let removed = p.track_ids.len() != before;
        if removed {
            p.updated_at = crate::util::now_unix();
        }
        drop(g);
        if removed {
            self.db.save();
        }
        Some(removed)
    }

    // ── 收藏 ───────────────────────────────────────────────────────────────

    pub fn is_favorite(&self, user: &str, track_id: &str) -> bool {
        self.db.favorites(user).contains_key(track_id)
    }

    /// 显式设置收藏状态（而不是切换）。返回 false 表示曲目不存在。
    pub fn set_favorite(&self, user: &str, track_id: &str, on: bool) -> bool {
        if self.db.track(track_id).is_none() {
            return false;
        }
        let cur = self.is_favorite(user, track_id);
        if cur != on {
            self.db.toggle_favorite(user, track_id);
        }
        true
    }

    /// 收藏列表：按收藏时间倒序，跳过 hidden。
    ///
    /// 走 `visible_tracks_by_ids`：收藏的在线虚拟曲目下载落地后被 reindex 置
    /// `hidden`，这里必须返回对应本地曲目（与歌单详情同口径），不能直接丢歌。
    pub fn favorites(&self, user: &str) -> Page<Track> {
        let fav = self.db.favorites(user);
        let mut pairs: Vec<(String, i64)> = fav.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1));
        let ids: Vec<String> = pairs.into_iter().map(|(id, _)| id).collect();
        let items: Vec<Track> = self.lib.visible_tracks_by_ids(&ids);
        Page::new(items.len(), items)
    }

    // ── 历史 ───────────────────────────────────────────────────────────────

    pub fn history(&self, user: &str, limit: usize) -> Vec<HistoryEntry> {
        self.db.history(user, limit)
    }

    pub fn add_history(&self, user: &str, track_id: &str, position: i32, source: &str) -> bool {
        if self.db.track(track_id).is_none() {
            return false;
        }
        self.db.add_history(HistoryEntry {
            track_id: track_id.to_string(),
            at: crate::util::now_unix(),
            source: source.to_string(),
            position,
            user: user.to_string(),
        });
        true
    }

    /// 批量删历史（只删当前用户自己的记录）。返回删除条数。
    pub fn delete_history(&self, user: &str, ids: &[String]) -> usize {
        let set: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        let removed;
        {
            let mut g = self.db.write();
            let before = g.data.history.len();
            g.data.history.retain(|h| {
                let mine = h.user.is_empty() || h.user == user;
                !(mine && set.contains(h.track_id.as_str()))
            });
            removed = before - g.data.history.len();
        }
        if removed > 0 {
            self.db.save();
        }
        removed
    }

    /// 改名时把收藏与历史一起迁移过去（Go 版 `RenameUser` 的行为）。
    pub fn rename_user(&self, old: &str, new: &str) -> bool {
        let mut g = self.db.write();
        if g.data.users.contains_key(new) {
            return false;
        }
        let Some(mut u) = g.data.users.remove(old) else {
            return false;
        };
        u.name = new.to_string();
        g.data.users.insert(new.to_string(), u);
        if let Some(f) = g.data.favorites_by_user.remove(old) {
            g.data.favorites_by_user.insert(new.to_string(), f);
        }
        for h in g.data.history.iter_mut() {
            if h.user == old {
                h.user = new.to_string();
            }
        }
        for p in g.data.playlists.iter_mut() {
            if p.owner == old {
                p.owner = new.to_string();
            }
        }
        drop(g);
        self.db.save();
        true
    }

    /// 在线虚拟曲目入库（飞牛 App 的 `/playlist/track/add` 带 track 对象时用）。
    ///
    /// 两个调用方（都在服务端，都靠 `api/online_api.rs` 的 `inject_identity`
    /// 拿到登录身份）：飞牛兼容层的 `/playlist/track/add`，以及
    /// `CoreBackend::playlist_import` / `playlist_favorite` —— 在线曲目先登记成
    /// `path=""` 的虚拟 Track，才能被 `add_tracks` / `set_favorite` 收下。
    /// 下载/播放这条线不依赖它：那条线靠 `Db::set_online_ref` + `onlineRefs`
    /// 映射回落本地。
    /// 在线虚拟曲目按源站「最高音质」登记：在线层取链默认走无损（FLAC，44.1kHz/16bit，
    /// 999 kbps），源站没有无损时才降级到 320k/128k。虚拟曲目没有本地文件，技术参数
    /// 按这一口径填，飞牛 App 的歌曲信息页/音质标签才不会把它标成 MP3 128kbps。
    pub fn register_virtual_track(&self, v: &VirtualTrack) -> Option<String> {
        let (id, t) = Self::virtual_track_row(v, crate::util::now_unix())?;
        if self.db.track(&id).is_some() {
            return Some(id);
        }
        self.db.upsert_track(t);
        self.db.reindex_and_save();
        Some(id)
    }

    /// 批量登记在线虚拟曲目（榜单一次 50–100 首）：只建一次索引、只存一次盘。
    /// 返回与入参同序的曲目 id（无效项跳过）。
    pub fn register_virtual_tracks(&self, vs: &[VirtualTrack]) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.register_virtual_tracks_aligned(vs)
            .into_iter()
            .flatten()
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }

    /// 与 [`Self::register_virtual_tracks`] 同一批量写入，但返回值与入参**逐项对齐**：
    /// 无效项为 `None`，重复项返回同一个 id（不会因为去重而丢失位置）。
    /// 歌单导入需要按原顺序回填每首歌的 id，靠位置对齐避免逐首查库。
    pub fn register_virtual_tracks_aligned(
        &self,
        vs: &[VirtualTrack],
    ) -> Vec<Option<String>> {
        let now = crate::util::now_unix();
        let mut ids: Vec<Option<String>> = Vec::with_capacity(vs.len());
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut changed = false;
        for v in vs {
            let Some((id, t)) = Self::virtual_track_row(v, now) else {
                ids.push(None);
                continue;
            };
            if seen.insert(id.clone()) && self.db.track(&id).is_none() {
                self.db.upsert_track(t);
                changed = true;
            }
            ids.push(Some(id));
        }
        if changed {
            self.db.reindex_and_save();
        }
        ids
    }

    /// 虚拟曲目的 id 与记录本身（`source:id` 的 sha1 前 14 位加 `on` 前缀）。
    fn virtual_track_row(v: &VirtualTrack, now: i64) -> Option<(String, Track)> {
        let source = v.source.trim().to_lowercase();
        let oid = v.id.trim();
        if source.is_empty() || oid.is_empty() {
            return None;
        }
        let mut hasher = sha1::Sha1::new();
        use sha1::Digest;
        hasher.update(format!("{source}:{oid}").as_bytes());
        let digest = hex::encode(hasher.finalize());
        let id = format!("on{}", &digest[..14]);
        let dur = v.duration_s.max(0) as i32;
        let mut t = Track {
            id: id.clone(),
            path: String::new(),
            root: String::new(),
            rel_path: String::new(),
            title: if v.name.trim().is_empty() {
                oid.to_string()
            } else {
                v.name.trim().to_string()
            },
            artist: v.singer.trim().to_string(),
            album: v.album.trim().to_string(),
            duration: dur,
            added_at: now,
            online_source: source,
            online_id: oid.to_string(),
            online_cover: v.cover.trim().to_string(),
            ..Default::default()
        };
        fill_virtual_quality_meta(&mut t);
        Some((id, t))
    }

    /// 按 id 批量取曲目（保留入参顺序，跳过不存在的）。
    pub fn tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        self.lib.visible_tracks_by_ids(ids)
    }

    /// 设置歌单封面。返回是否真的改了。
    pub fn set_cover(&self, id: &str, cover: &str) -> bool {
        let mut changed = false;
        {
            let mut g = self.db.write();
            if let Some(p) = g.data.playlists.iter_mut().find(|p| p.id == id) {
                if p.cover != cover {
                    p.cover = cover.to_string();
                    p.updated_at = crate::util::now_unix();
                    changed = true;
                }
            }
        }
        if changed {
            self.db.save();
        }
        changed
    }

    /// 清空某用户的全部播放历史，返回删除条数。
    pub fn clear_history(&self, user: &str) -> usize {
        let removed;
        {
            let mut g = self.db.write();
            let before = g.data.history.len();
            g.data.history
                .retain(|h| !(h.user.is_empty() || h.user == user));
            removed = before - g.data.history.len();
        }
        if removed > 0 {
            self.db.save();
        }
        removed
    }

    /// 曲目彻底删除后清掉所有引用（歌单/收藏/历史），返回清理的引用条数。
    pub fn purge_track_refs(&self, track_id: &str) -> usize {
        let mut refs = 0usize;
        {
            let mut g = self.db.write();
            for p in g.data.playlists.iter_mut() {
                let before = p.track_ids.len();
                p.track_ids.retain(|x| x != track_id);
                if p.track_ids.len() != before {
                    p.updated_at = crate::util::now_unix();
                    refs += before - p.track_ids.len();
                }
            }
            for fav in g.data.favorites_by_user.values_mut() {
                if fav.remove(track_id).is_some() {
                    refs += 1;
                }
            }
            let before = g.data.history.len();
            g.data.history.retain(|h| h.track_id != track_id);
            refs += before - g.data.history.len();
        }
        if refs > 0 {
            self.db.save();
        }
        refs
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewError {
    NotFound,
    Forbidden,
}

fn dedupe_ids(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if id.trim().is_empty() {
            continue;
        }
        if !out.iter().any(|x| x == id) {
            out.push(id.clone());
        }
    }
    out
}
