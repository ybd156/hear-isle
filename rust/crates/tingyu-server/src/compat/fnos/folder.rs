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
use super::{envelope, require};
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
            let name = crate::util::dir_name_of(&r.path);
            let name = if name.trim().is_empty() {
                r.path.clone()
            } else {
                name
            };
            json!({
                "name": name,
                "path": r.path,
                "parentPath": "",
                "trackCount": r.track_count,
                "accessStatus": if r.available { 0 } else { 3 },
            })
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
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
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

    // 先按曲目删：走到回收站或真删，然后从库里摘掉。
    for id in &track_ids {
        let Some(t) = st.db.track(id) else {
            failed += 1;
            continue;
        };
        let path = t.path.trim().to_string();
        if !path.is_empty() && crate::util::within_any(&roots, &path) {
            let p = std::path::Path::new(&path);
            if permanent {
                let _ = std::fs::remove_file(p);
            } else if st.trash.move_in(p).is_some() {
                trashed += 1;
            }
        }
        if st.db.remove_track(id) {
            removed += 1;
        }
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
