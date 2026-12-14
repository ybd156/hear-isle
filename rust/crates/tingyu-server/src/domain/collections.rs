//! 歌单 / 收藏 / 播放历史。
//!
//! 三者的共同点是「用户维度的有序集合」，所以放在一起：歌单按 owner 隔离，
//! 收藏与历史按 user 隔离，管理员的可见范围更大。权限判断只在 `can_edit`
//! 一处实现，原生接口和飞牛兼容层都用它。

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tingyu_core::{Db, HistoryEntry, Playlist, Track};

use super::library::Library;
use super::Page;

/// 列表里的歌单项（对外字段固定，飞牛层也用这几个）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    pub track_count: usize,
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

    pub fn library(&self) -> &Library {
        &self.lib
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
            updated_at: p.updated_at,
            cover: self.cover_url(p),
            owner: p.owner.clone(),
        }
    }

    /// 歌单封面：显式 cover → 第一首带 cover_key 的曲目 → 第一首带在线封面。
    pub fn cover_url(&self, p: &Playlist) -> String {
        let explicit = p.cover.trim();
        if !explicit.is_empty() {
            return format!("/api/proxy/image?url={}", crate::util::q_escape(explicit));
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
        for tid in ids {
            if tid.trim().is_empty() {
                continue;
            }
            if !p.track_ids.iter().any(|x| x == tid) {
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

    /// 只查数：这批曲目被多少个歌单引用、其中多少条引用。
    pub fn purge_count(&self, ids: &[String]) -> (usize, usize) {
        let set: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        let mut playlists = 0usize;
        let mut refs = 0usize;
        for p in self.db.playlists() {
            let hit = p.track_ids.iter().filter(|x| set.contains(x.as_str())).count();
            if hit > 0 {
                playlists += 1;
                refs += hit;
            }
        }
        (playlists, refs)
    }

    /// 真删：把这些曲目从所有歌单里摘掉。
    pub fn purge(&self, ids: &[String]) -> (usize, usize) {
        let set: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        let mut playlists = 0usize;
        let mut refs = 0usize;
        {
            let mut g = self.db.write();
            for p in g.data.playlists.iter_mut() {
                let before = p.track_ids.len();
                p.track_ids.retain(|x| !set.contains(x.as_str()));
                let hit = before - p.track_ids.len();
                if hit > 0 {
                    playlists += 1;
                    refs += hit;
                    p.updated_at = crate::util::now_unix();
                }
            }
        }
        if refs > 0 {
            self.db.save();
        }
        (playlists, refs)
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
    pub fn favorites(&self, user: &str) -> Page<Track> {
        let fav = self.db.favorites(user);
        let mut pairs: Vec<(String, i64)> = fav.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1));
        let ids: Vec<String> = pairs.into_iter().map(|(id, _)| id).collect();
        let items: Vec<Track> = self
            .lib
            .tracks_by_ids(&ids)
            .into_iter()
            .filter(|t| !t.hidden)
            .collect();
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
        let mut removed = 0usize;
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
    pub fn register_virtual_track(&self, v: &VirtualTrack) -> Option<String> {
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
        if self.db.track(&id).is_some() {
            return Some(id);
        }
        let dur = v.duration_s.max(0) as i32;
        let now = crate::util::now_unix();
        let t = Track {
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
            format: "mp3".to_string(),
            size: (v.duration_s.max(0) * 16000) as i64,
            added_at: now,
            online_source: source,
            online_id: oid.to_string(),
            online_cover: v.cover.trim().to_string(),
            ..Default::default()
        };
        self.db.upsert_track(t);
        self.db.reindex_and_save();
        Some(id)
    }

    /// 收藏时间戳表（飞牛 `/favorite/list` 要按收藏时间排）。
    pub fn favorite_times(&self, user: &str) -> HashMap<String, i64> {
        self.db.favorites(user)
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
        let mut removed = 0usize;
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
