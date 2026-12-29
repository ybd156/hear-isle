//! 文件夹 / 共享库视图与删除。
//!
//! 飞牛把 NAS 的音乐目录当「共享库」浏览：`shared-library/list` 给根，
//! `folder-view/list?parentPath=` 给某一层，`folder-view/delete` 支持按目录或按曲目
//! 删除（`isPermanent=true` 才真删物理文件，否则进回收站）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use super::view::View;
use super::{envelope, require, require_admin};
use crate::state::AppState;

/// 统一成正斜杠、去尾斜杠。
fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

/// `parentPath` → (root, 相对子路径)。
fn split_root(st: &AppState, parent: &str) -> (String, String) {
    let p = norm(parent);
    let pl = p.to_lowercase();
    for r in st.db.roots() {
        let rl = norm(&r).to_lowercase();
        if rl.is_empty() {
            continue;
        }
        if pl == rl {
            return (r, String::new());
        }
        if pl.starts_with(&format!("{rl}/")) {
            let sub = p[rl.len()..].trim_start_matches('/').to_string();
            return (r, sub);
        }
    }
    // 空 parentPath = 从第一个曲库根开始；其它越界路径一律当「没有内容」处理，
    // 否则客户端能把整盘目录当曲库刷出来。
    if pl.is_empty() {
        return (st.ops.first_root_dir().unwrap_or_default(), String::new());
    }
    (String::new(), String::new())
}

/// `GET /shared-library/list` —— 共享库（曲库根目录）列表。
pub async fn shared_library(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let roots = st.ops.roots();
    let list: Vec<Value> = roots
        .iter()
        .map(|r| {
            // 列表项必须带 `guid`：客户端拿它去调 detail / edit / delete，
            // 少了这一项，库里明明有目录也改不了（Go 的列表就是 `compatLibObj` 全字段）。
            let mut v = lib_obj(&r.path);
            if let Some(o) = v.as_object_mut() {
                o.insert("parentPath".to_string(), json!(""));
                o.insert("trackCount".to_string(), json!(r.track_count));
            }
            v
        })
        .collect();
    envelope::ok(json!({"list": list, "total": list.len()}))
}

/// `GET /folder-view/list?parentPath=` —— 该层文件夹 + 曲目。
pub async fn folder_view(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let parent = crate::util::q_first(&q, &["parentPath", "path", "parent"]);
    let (root, sub) = split_root(&st, &parent);
    if root.trim().is_empty() {
        return envelope::ok(json!({
            "parentPath": parent,
            "folders": [],
            "tracks": [],
            "list": [],
            "total": 0,
        }));
    }
    let view = st.lib.folder_view(&root, &sub);
    let v = View::new(&st, &who.user);
    let folders: Vec<Value> = view
        .dirs
        .iter()
        .map(|d| {
            json!({
                "type": "folder",
                "name": d.name,
                "path": d.path,
                "parentPath": parent,
                "trackCount": d.track_count,
            })
        })
        .collect();
    let tracks: Vec<Value> = view.tracks.iter().map(|t| v.track(t)).collect();
    // `list` 是两者的合并视图：客户端按 `type` 区分（规格未固定，双写更稳）。
    let mut list: Vec<Value> = Vec::with_capacity(folders.len() + tracks.len());
    list.extend(folders.iter().cloned());
    list.extend(tracks.iter().cloned());
    envelope::ok(json!({
        "parentPath": parent,
        "root": view.root,
        "path": view.path,
        "folders": folders,
        "tracks": tracks,
        "list": list,
        "total": view.total,
    }))
}

/// `POST /folder-view/delete`：`{folderPaths:[], isPermanent:bool, trackGUIDs:[]}`。
pub async fn folder_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点（Go `compat.go:170`，`compatAdmin`）：错误原样透传，401 才是掉线。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let permanent = v
        .get("isPermanent")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let folder_paths: Vec<String> = v
        .get("folderPaths")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let track_ids: Vec<String> = v
        .get("trackGUIDs")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // 两个键都缺才算参数错；空数组是合法 no-op（客户端可能只带 isPermanent）。
    if v.get("folderPaths").is_none() && v.get("trackGUIDs").is_none() {
        return envelope::bad_param("folderPaths or trackGUIDs required");
    }

    let roots = st.db.roots();
    let mut removed = 0usize;
    let mut failed = 0usize;
    let mut trashed = 0usize;
    let mut to_remove: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 先按曲目删：走到回收站或真删，然后从库里摘掉。
    for id in &track_ids {
        let Some(t) = st.db.track(id) else {
            failed += 1;
            continue;
        };
        if !seen.insert(id.clone()) {
            failed += 1;
            continue;
        }
        let path = t.path.trim().to_string();
        if !path.is_empty() && crate::util::within_any(&roots, &path) {
            let p = std::path::Path::new(&path);
            if permanent {
                let _ = std::fs::remove_file(p);
            } else if st.trash.move_in(p).is_some() {
                trashed += 1;
            }
        }
        to_remove.push(id.clone());
    }
    if !to_remove.is_empty() {
        removed += st.db.remove_tracks_deferred(&to_remove);
    }
    // 再按目录删：目录必须落在曲库根内，否则直接算失败。
    for raw in &folder_paths {
        let p = norm(raw);
        if p.is_empty() || !crate::util::within_any(&roots, &p) {
            failed += 1;
            continue;
        }
        let pb = std::path::Path::new(&p);
        let (ok, went_trash) = if permanent {
            (std::fs::remove_dir_all(pb).is_ok(), false)
        } else {
            let moved = st.trash.move_in(pb).is_some();
            (moved, moved)
        };
        if ok {
            removed += 1;
            if went_trash {
                trashed += 1;
            }
        } else {
            failed += 1;
        }
    }

    st.db.reindex_and_save();
    // 目录里少文件了，重扫一遍把索引对齐。
    st.ops.start_scan(false);
    envelope::ok(json!({
        "ok": failed == 0,
        "removed": removed,
        "trashed": trashed,
        "failed": failed,
        "permanent": permanent,
    }))
}

// ── 共享库的增删改查 ──────────────────────────────────────────────────────

/// Go `libGUID`（`compat.go:2470`）：`sha1("lib:"+path)` 取前 32 位 hex。
///
/// 这是个**不透明 id**，客户端只拿它回传；换算法会让已登录客户端手里的 guid 失效，
/// 所以进制、前缀、截断长度都跟 Go 逐字对齐。
fn lib_guid(path: &str) -> String {
    use sha1::Digest;
    let mut h = sha1::Sha1::new();
    h.update(format!("lib:{path}").as_bytes());
    hex::encode(h.finalize())[..32].to_string()
}

/// Go `compatLibObj`（`compat.go:748`）。
fn lib_obj(path: &str) -> Value {
    let name = crate::util::dir_name_of(path);
    let name = if name.trim().is_empty() {
        path.to_string()
    } else {
        name
    };
    let alive = std::path::Path::new(path).is_dir();
    json!({
        "guid": lib_guid(path),
        "name": name,
        "path": path,
        "metadataPreference": "local_only",
        "autoDownloadLyric": false,
        "contentLastChangedAt": 0,
        "accessStatus": if alive { 0 } else { 1 },
    })
}

fn lib_by_guid(st: &AppState, guid: &str) -> Option<String> {
    st.db.roots().into_iter().find(|p| lib_guid(p) == guid)
}

/// `GET /shared-library/detail?guid=`。
pub async fn shared_library_detail(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["guid", "libraryGUID", "id"]);
    let Some(path) = lib_by_guid(&st, guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "音乐文件夹不存在");
    };
    envelope::ok(lib_obj(&path))
}

/// `POST /shared-library/create`：`{path, metadataPreference?, autoDownloadLyric?}`。
///
/// 上限 200 个根是飞牛官方口径（Go `compat.go:2754`），重复添加回 160001。
pub async fn shared_library_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点（Go `compat.go:147`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let raw = v.get("path").and_then(|x| x.as_str()).unwrap_or("").trim();
    if raw.is_empty() {
        return envelope::bad_param("缺少目录路径");
    }
    if st.db.roots().len() >= 200 {
        return envelope::fail(envelope::CODE_TOO_MANY, "音乐文件夹已达上限");
    }
    // add_root 内部做「像不像曲库目录 / 存在 / 可读」三重校验，失败直接回文案。
    match st.ops.add_root(raw) {
        Ok(r) => {
            if !r.added {
                return envelope::fail(envelope::CODE_NAME_TAKEN, "该目录已添加");
            }
            envelope::ok(lib_obj(&r.path))
        }
        Err(e) => envelope::bad_param(e),
    }
}

/// `POST /shared-library/edit`：`{guid, path}`。
///
/// 先校验新路径、再加新根、最后摘旧根 —— 顺序反了会在校验失败时把旧根丢掉
/// （Go `compat.go:2791` 的注释就写着这个回归）。
pub async fn shared_library_edit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点（Go `compat.go:148`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(old) = lib_by_guid(&st, guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "音乐文件夹不存在");
    };
    let want = v.get("path").and_then(|x| x.as_str()).unwrap_or("").trim();
    if want.is_empty() || norm(want) == norm(&old) {
        return envelope::ok(lib_obj(&old));
    }
    match st.ops.add_root(want) {
        Ok(r) => {
            if norm(&r.path) != norm(&old) {
                st.ops.remove_root(&old);
            } else if !r.added {
                return envelope::fail(envelope::CODE_NAME_TAKEN, "该目录已添加");
            }
            envelope::ok(lib_obj(&r.path))
        }
        Err(e) => envelope::bad_param(e),
    }
}

/// `POST /shared-library/delete`：`{guid}` —— 只摘根，不碰磁盘。
pub async fn shared_library_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点（Go `compat.go:149`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let guid = v.get("guid").and_then(|x| x.as_str()).unwrap_or("").trim();
    let Some(path) = lib_by_guid(&st, guid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "音乐文件夹不存在");
    };
    st.ops.remove_root(&path);
    envelope::ok(json!({"ok": true}))
}

/// `POST /shared-library/scan` —— 扫这一个根（这里统一按全量扫描收口）。
pub async fn shared_library_scan(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    // 管理端点（Go `compat.go:151`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    st.ops.start_scan(true);
    envelope::ok(json!({"ok": true}))
}

/// `POST /shared-library/scan-all`。
pub async fn shared_library_scan_all(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    // 管理端点（Go `compat.go:152`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    st.ops.start_scan(true);
    envelope::ok(json!({"ok": true}))
}

// ── 批量选曲（folder-view 里「加入歌单 / 删除 / 恢复」）────────────────────

fn str_list(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 收集「显式 guid + 目录范围」里的曲目 id，去重并保序。
fn collect_ids(st: &AppState, v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in str_list(v, "trackGUIDs") {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    let roots = st.db.roots();
    for raw in str_list(v, "folderPaths") {
        let (root, sub) = split_root(st, &raw);
        if root.is_empty() {
            continue;
        }
        for t in st.db.tracks() {
            if t.root != root {
                continue;
            }
            let hit = sub.is_empty()
                || t.rel_path == sub
                || t.rel_path.starts_with(&format!("{sub}/"));
            if hit && !out.contains(&t.id) {
                out.push(t.id.clone());
            }
        }
    }
    let _ = roots;
    out
}

/// `POST /folder-view/playable-tracks` —— 选中范围的曲目清单（上限 1000 首）。
pub async fn folder_playable(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let mut ids = collect_ids(&st, &v);
    ids.truncate(1000);
    let view = View::new(&st, &who.user);
    let tracks: Vec<Value> = ids
        .iter()
        .filter_map(|id| st.db.track(id))
        .map(|t| view.track(&t))
        .collect();
    let total = tracks.len();
    envelope::ok(json!({"tracks": tracks, "total": total}))
}

/// `POST /folder-view/add-to-playlist`：`{playlistGUID, folderPaths[], trackGUIDs[]}`。
pub async fn folder_add_to_playlist(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("请求体不是合法 JSON"),
    };
    let pid = crate::util::first_non_empty(&[
        v.get("playlistGUID").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("playlistId").and_then(|x| x.as_str()).unwrap_or(""),
    ])
    .to_string();
    if pid.trim().is_empty() {
        return envelope::bad_param("playlistGUID 不能为空");
    }
    let Some(p) = st.db.playlist(pid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    if !st.coll.can_edit(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    let ids: Vec<String> = collect_ids(&st, &v)
        .into_iter()
        .filter(|id| st.db.track(id).is_some())
        .collect();
    let total = ids.len();
    let added = st.coll.add_tracks(&p.id, &ids).unwrap_or(0);
    envelope::ok(json!({"added": added, "total": total}))
}

/// `POST /folder-view/recover`：`{folderPaths[]}` —— 把忽略名单里的一段撤回来。
///
/// 空 `folderPaths` = 所有根全撤（Go `compat.go:2073`）。撤到东西才重扫。
pub async fn folder_recover(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 管理端点（Go `compat.go:171`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut paths = str_list(&v, "folderPaths");
    if paths.is_empty() {
        paths = st.db.roots();
    }
    let mut restored = 0usize;
    for raw in &paths {
        let (root, sub) = split_root(&st, raw);
        if root.is_empty() {
            continue;
        }
        // 语义统一收到 core：`Db::unignore_prefix`（t29 从本文件的
        // 私有 `unignore` 上移，对齐 Go `store.go:445-470` 的 `DB.UnignorePrefix`）。
        // 上移的理由不是洁癖：`/api/library` 侧的「移出后再收录」也要用同一套
        // 前缀判定，两份实现迟早会在 `sub` 两端的斜杠处理上分叉。
        restored += st.db.unignore_prefix(&root, &sub);
    }
    if restored > 0 {
        st.ops.start_scan(false);
    }
    envelope::ok(json!({"restored": restored, "scanning": restored > 0}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lib_guid_is_stable_32_hex() {
        // 这个 id 会存进客户端本地：换算法 = 老客户端手里的 guid 全部失效。
        let a = lib_guid("/vol1/1000/音乐");
        let b = lib_guid("/vol1/1000/音乐");
        assert_eq!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|x| x.is_ascii_hexdigit()));
        assert_ne!(a, lib_guid("/vol1/1000/音乐2"));
    }

    #[test]
    fn lib_obj_reports_access_status_by_directory() {
        let dir = std::env::temp_dir().join(format!("tingyu-lib-{}", crate::util::random_hex(4)));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let alive = lib_obj(&dir.to_string_lossy());
        assert_eq!(alive.get("accessStatus"), Some(&json!(0)));
        assert_eq!(alive.get("metadataPreference"), Some(&json!("local_only")));
        std::fs::remove_dir_all(&dir).ok();
        // 目录没了 → accessStatus=1（Go compatLibObj 的「不可访问」），不是 3。
        let gone = lib_obj(&dir.to_string_lossy());
        assert_eq!(gone.get("accessStatus"), Some(&json!(1)));
    }
}
