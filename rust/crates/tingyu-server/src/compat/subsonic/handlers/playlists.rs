//! 歌单：getPlaylists / getPlaylist / createPlaylist / updatePlaylist / deletePlaylist。
//!
//! 三处相对旧版的**行为收紧/补齐**（回执里列了）：
//! 1. 改/删别人的歌单 → 错误码 50（旧版没有权限判断，任何人能删任何歌单）；
//! 2. `createPlaylist` 带 `playlistId` 时按规范「追加到已有歌单」而不是新建；
//! 3. `getPlaylists` 的 `duration` 是真实总时长（旧版/摘要结构里没有，这里现算）。
//!
//! `updatePlaylist` 的 `comment` 语义保留旧版：**总是覆盖**（不带就清零）。
//! 规范说「可选」，客户端更新歌名时会不带 comment，静默清掉 users 的备注——旧版
//! 就是这样，而且有用户已经这么用了，所以不擅自改成「不传即保留」。

use axum::response::Response;
use tingyu_core::Playlist;

use super::super::model::*;
use super::super::respond::code;
use super::Ctx;
use crate::domain::collections::ViewError;

pub async fn get_playlists(cx: &Ctx<'_>) -> Response {
    let mut user = cx.p.trimmed("username");
    if user.is_empty() {
        user = cx.user().to_string();
    }
    if user != cx.user() && !cx.admin() {
        return cx.fail(code::NOT_AUTHORIZED, "无权查看其他用户的歌单");
    }
    let mut list: Vec<SubPlaylist> = Vec::new();
    for s in cx.st.coll.playlists_for(&user, cx.admin()) {
        let Some(p) = cx.st.db.playlist(&s.id) else {
            continue;
        };
        list.push(with_stats(cx, &p));
    }
    cx.ok_with(|env| {
        env.playlists = Some(SubPlaylists { playlist: list });
    })
}

pub async fn get_playlist(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let d = match cx.st.coll.detail(&id, cx.user(), cx.admin()) {
        Ok(d) => d,
        Err(e) => return view_error(cx, e, "Playlist not found"),
    };
    cx.ok_with(|env| {
        env.playlist = Some(playlist_of(&d.playlist, &d.tracks));
    })
}

pub async fn create_playlist(cx: &Ctx<'_>) -> Response {
    let ids = cx.p.all("songId");
    let pid = cx.p.trimmed("playlistId");

    // 规范：带 playlistId 时是「往已有歌单里加歌」。
    if !pid.is_empty() {
        if let Err(e) = cx.st.coll.detail(&pid, cx.user(), cx.admin()) {
            return view_error(cx, e, "Playlist not found");
        }
        cx.st.coll.add_tracks(&pid, &ids);
        let d = match cx.st.coll.detail(&pid, cx.user(), cx.admin()) {
            Ok(d) => d,
            Err(e) => return view_error(cx, e, "Playlist not found"),
        };
        return cx.ok_with(|env| {
            env.playlist = Some(playlist_of(&d.playlist, &d.tracks));
        });
    }

    let mut name = cx.p.trimmed("name");
    if name.is_empty() {
        name = "新歌单".to_string();
    }
    match cx.st.coll.create(&name, cx.user(), &ids) {
        Ok(p) => {
            let sub = with_stats(cx, &p);
            cx.ok_with(|env| {
                env.playlist = Some(sub);
            })
        }
        Err(e) => cx.fail(code::GENERIC, &e),
    }
}

pub async fn update_playlist(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("playlistId") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(p) = cx.st.db.playlist(&id) else {
        return cx.fail(code::NOT_FOUND, "Playlist not found");
    };
    if !cx.st.coll.can_edit(&p, cx.user(), cx.admin()) {
        return cx.fail(code::NOT_AUTHORIZED, "无权修改该歌单");
    }

    let name = {
        let n = cx.p.trimmed("name");
        if n.is_empty() {
            None
        } else {
            Some(n)
        }
    };
    // comment 总是覆盖（旧版语义）。
    let comment = cx.p.trimmed("comment");
    cx.st.coll.update(&id, name.as_deref(), Some(&comment));

    // 删除基于**更新前**的索引快照，避免边删边错位。
    let snapshot: Vec<String> = p.track_ids.clone();
    for raw in cx.p.all("songIndexToRemove") {
        let Ok(idx) = raw.parse::<usize>() else {
            continue;
        };
        if let Some(tid) = snapshot.get(idx) {
            cx.st.coll.remove_track(&id, tid);
        }
    }
    let add = cx.p.all("songIdToAdd");
    if !add.is_empty() {
        cx.st.coll.add_tracks(&id, &add);
    }
    cx.ok_with(|_| {})
}

pub async fn delete_playlist(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(p) = cx.st.db.playlist(&id) else {
        return cx.fail(code::NOT_FOUND, "Playlist not found");
    };
    if !cx.st.coll.can_edit(&p, cx.user(), cx.admin()) {
        return cx.fail(code::NOT_AUTHORIZED, "无权删除该歌单");
    }
    if !cx.st.coll.delete(&id) {
        return cx.fail(code::NOT_FOUND, "Playlist not found");
    }
    cx.ok_with(|_| {})
}

/// 列表项：协议里的 `songCount` 用**原始条目数**（含已失效 id），`duration` 用
/// 还能解析出来的曲目时长之和。
fn with_stats(cx: &Ctx<'_>, p: &Playlist) -> SubPlaylist {
    let tracks = cx.st.lib.visible_tracks_by_ids(&p.track_ids);
    let mut sub = playlist_of(p, &[]);
    sub.song_count = p.track_ids.len() as i32;
    sub.duration = tracks.iter().map(|t| t.duration).sum();
    sub
}

fn view_error(cx: &Ctx<'_>, e: ViewError, not_found_msg: &str) -> Response {
    match e {
        ViewError::NotFound => cx.fail(code::NOT_FOUND, not_found_msg),
        ViewError::Forbidden => cx.fail(code::NOT_AUTHORIZED, "无权访问该歌单"),
    }
}
