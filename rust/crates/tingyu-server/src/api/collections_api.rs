//! 收藏、歌单、播放历史、分享、回收站、备份、下载记录、事件上报。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{admin, auth, json_body, St};
use crate::domain::collections::ViewError;
use crate::envelope::{ok, ApiError};

#[derive(Deserialize, Default)]
struct FavBody {
    #[serde(default, alias = "trackGUID")]
    track_id: String,
    #[serde(default)]
    on: Option<bool>,
    #[serde(default)]
    favorite: Option<bool>,
}

pub async fn favorites(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let (limit, offset) = crate::util::page_params(&q, 500);
    let page = st.coll.favorites(&ctx.user);
    let total = page.total;
    let items = crate::domain::paginate(&page.items, limit, offset);
    Ok(ok(crate::domain::Page::new(total, items)))
}

pub async fn set_favorite(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: FavBody = json_body(&body, 1 << 20, "参数错误")?;
    let id = b.track_id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("缺少 trackGUID"));
    }
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    let on = b.on.or(b.favorite).unwrap_or_else(|| {
        // 没给方向就取反，与前端"点一下切换"的语义一致。
        !st.coll.is_favorite(&ctx.user, &id)
    });
    st.coll.set_favorite(&ctx.user, &id, on);
    Ok(ok(json!({"ok": true, "isFavorite": on, "trackGUID": id})))
}

// ── 歌单 ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct PlaylistBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    comment: String,
    #[serde(default, alias = "trackGUIDs", alias = "ids")]
    track_ids: Vec<String>,
    #[serde(default)]
    cover: Option<String>,
}

pub async fn playlists(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let items = st.coll.playlists_for(&ctx.user, ctx.admin);
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn create_playlist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: PlaylistBody = json_body(&body, 1 << 20, "参数错误")?;
    match st.coll.create(&b.name, &ctx.user, &b.track_ids) {
        Ok(p) => Ok(ok(st.coll.summary(&p))),
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn playlist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    match st.coll.detail(id.trim(), &ctx.user, ctx.admin) {
        Ok(d) => Ok(ok(d)),
        Err(ViewError::NotFound) => Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => Err(ApiError::forbidden("无权访问该歌单")),
    }
}

pub async fn update_playlist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    match st.coll.detail(&id, &ctx.user, ctx.admin) {
        Ok(_) => {}
        Err(ViewError::NotFound) => return Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => return Err(ApiError::forbidden("无权修改该歌单")),
    }
    let b: PlaylistBody = json_body(&body, 1 << 20, "参数错误")?;
    let name = if b.name.trim().is_empty() { None } else { Some(b.name.trim().to_string()) };
    let comment = Some(b.comment.clone());
    let changed = st.coll.update(&id, name.as_deref(), comment.as_deref());
    let cover_changed = match b.cover {
        Some(c) => st.coll.set_cover(&id, c.trim()),
        None => false,
    };
    match st.coll.detail(&id, &ctx.user, ctx.admin) {
        Ok(d) => {
            let _ = (changed, cover_changed);
            Ok(ok(d))
        }
        Err(_) => Err(ApiError::not_found("歌单不存在")),
    }
}

pub async fn delete_playlist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    match st.coll.detail(&id, &ctx.user, ctx.admin) {
        Ok(_) => {}
        Err(ViewError::NotFound) => return Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => return Err(ApiError::forbidden("无权删除该歌单")),
    }
    let removed = st.coll.delete(&id);
    Ok(ok(json!({"ok": removed, "removed": removed})))
}

#[derive(Deserialize, Default)]
struct TracksBody {
    #[serde(default, alias = "ids", alias = "trackGUIDs")]
    track_ids: Vec<String>,
    #[serde(default)]
    index: Option<i64>,
}

pub async fn add_playlist_tracks(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    match st.coll.detail(&id, &ctx.user, ctx.admin) {
        Ok(_) => {}
        Err(ViewError::NotFound) => return Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => return Err(ApiError::forbidden("无权修改该歌单")),
    }
    let b: TracksBody = json_body(&body, 1 << 20, "参数错误")?;
    if b.track_ids.is_empty() {
        return Err(ApiError::bad_request("没有要添加的曲目"));
    }
    match st.coll.add_tracks(&id, &b.track_ids) {
        Some(added) => Ok(ok(json!({"ok": true, "added": added}))),
        None => Err(ApiError::not_found("歌单不存在")),
    }
}

pub async fn remove_playlist_track(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path((id, track_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    match st.coll.detail(&id, &ctx.user, ctx.admin) {
        Ok(_) => {}
        Err(ViewError::NotFound) => return Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => return Err(ApiError::forbidden("无权修改该歌单")),
    }
    match st.coll.remove_track(&id, track_id.trim()) {
        Some(removed) => Ok(ok(json!({"ok": removed, "removed": removed}))),
        None => Err(ApiError::not_found("歌单不存在")),
    }
}

// ── 播放历史 ─────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct HistoryBody {
    #[serde(default, alias = "trackGUID")]
    track_id: String,
    #[serde(default)]
    position: Option<f64>,
    #[serde(default)]
    source: Option<String>,
}

pub async fn history(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(50).clamp(1, 200);
    let items = st.coll.history(&ctx.user, limit as usize);
    // Go 的 handleHistory 只给 {items}；多出的 total 会让按字段对齐的客户端判断不一致。
    Ok(ok(json!({"items": items})))
}

pub async fn add_history(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: HistoryBody = json_body(&body, 1 << 20, "参数错误")?;
    let id = b.track_id.trim().to_string();
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    let source = b.source.unwrap_or_default();
    let position = b.position.unwrap_or(0.0) as i32;
    st.coll.add_history(&ctx.user, &id, position, &source);
    Ok(ok(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
struct DeleteHistoryBody {
    #[serde(default, alias = "ids", alias = "trackGUIDs")]
    track_ids: Vec<String>,
}

pub async fn delete_history(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: DeleteHistoryBody = if body.is_empty() {
        DeleteHistoryBody::default()
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    let removed = if b.track_ids.is_empty() {
        st.coll.clear_history(&ctx.user)
    } else {
        st.coll.delete_history(&ctx.user, &b.track_ids)
    };
    Ok(ok(json!({"ok": true, "removed": removed})))
}

// ── 分享 ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct ShareBody {
    #[serde(default, alias = "ids", alias = "trackGUIDs")]
    track_ids: Vec<String>,
    #[serde(default, alias = "playlistId")]
    playlist_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, alias = "ttlDays")]
    ttl_days: Option<i64>,
}

pub async fn list_shares(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let items = st.shares.list();
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn create_share(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: ShareBody = json_body(&body, 1 << 20, "参数错误")?;
    let mut ids = b.track_ids.clone();
    if ids.is_empty() {
        if let Some(pid) = b.playlist_id.as_deref() {
            if let Some(p) = st.db.playlist(pid.trim()) {
                ids = p.track_ids.clone();
            }
        }
    }
    if ids.is_empty() {
        return Err(ApiError::bad_request("没有要分享的曲目"));
    }
    let s = st.shares.create(
        ids,
        b.playlist_id.clone().unwrap_or_default(),
        b.title.clone().unwrap_or_default(),
        b.ttl_days.unwrap_or(0),
    );
    Ok(ok(s))
}

pub async fn get_share(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(token): Path<String>,
) -> Result<Response, ApiError> {
    let Some(s) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享不存在或已过期"));
    };
    let tracks = st.coll.tracks_by_ids(&s.track_ids);
    Ok(ok(json!({"share": s, "tracks": tracks})))
}

pub async fn delete_share(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(token): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let removed = st.shares.delete(token.trim());
    if !removed {
        return Err(ApiError::not_found("分享不存在或已过期"));
    }
    Ok(ok(json!({"ok": true, "removed": true})))
}

pub async fn share_page(
    State(st): State<St>,
    Path(token): Path<String>,
) -> Response {
    let Some(s) = st.shares.get(token.trim()) else {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            "<!doctype html><meta charset=\"utf-8\"><title>分享不存在</title><p>分享不存在或已过期。</p>"
                .to_string(),
        )
            .into_response();
    };
    let tracks = st.coll.tracks_by_ids(&s.track_ids);
    let mut rows = String::new();
    for t in &tracks {
        rows.push_str(&format!(
            "<li><b>{}</b> — {}{}</li>",
            crate::util::html_escape(&t.title),
            crate::util::html_escape(&t.artist),
            if t.album.is_empty() {
                String::new()
            } else {
                format!("（{}）", crate::util::html_escape(&t.album))
            }
        ));
    }
    let title = if s.title.is_empty() {
        "分享歌单".to_string()
    } else {
        crate::util::html_escape(&s.title)
    };
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{title}</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 1rem;color:#222}}\
h1{{font-size:1.3rem}}li{{margin:.4rem 0;line-height:1.5}}small{{color:#666}}</style></head>\
<body><h1>{title}</h1><p><small>共 {n} 首</small></p><ol>{rows}</ol></body></html>",
        title = title,
        n = tracks.len(),
        rows = rows
    );
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

// ── 回收站 ───────────────────────────────────────────────────────────────

pub async fn trash_list(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let items = st.trash.list();
    Ok(ok(json!({"total": items.len(), "items": items})))
}

#[derive(Deserialize, Default)]
struct TrashRestoreBody {
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    all: bool,
}

pub async fn trash_restore(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: TrashRestoreBody = if body.is_empty() {
        TrashRestoreBody::default()
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    let mut targets = b.paths.clone();
    if !b.path.is_empty() {
        targets.push(b.path.clone());
    }
    if targets.is_empty() && !b.all {
        return Err(ApiError::bad_request("没有指定要恢复的文件"));
    }
    let dest = st.ops.first_root_dir().unwrap_or_default();
    let mut restored = 0usize;
    let mut failed = 0usize;
    for p in &targets {
        match st.trash.restore(std::path::Path::new(p.trim()), std::path::Path::new(&dest)) {
            Ok(_) => restored += 1,
            Err(_) => failed += 1,
        }
    }
    Ok(ok(json!({"ok": failed == 0, "restored": restored, "failed": failed})))
}

pub async fn trash_empty(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: TrashRestoreBody = if body.is_empty() {
        TrashRestoreBody::default()
    } else {
        json_body(&body, 1 << 20, "参数错误")?
    };
    let batch = if b.all || b.paths.is_empty() {
        String::new()
    } else {
        b.paths.first().cloned().unwrap_or_default()
    };
    let n = st.trash.empty(&batch);
    Ok(ok(json!({"ok": true, "removed": n})))
}

// ── 备份 ─────────────────────────────────────────────────────────────────

pub async fn list_backups(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let items: Vec<serde_json::Value> = st
        .backup
        .list()
        .into_iter()
        .map(|(name, size, at)| json!({"name": name, "size": size, "at": at}))
        .collect();
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn create_backup(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let st2 = st.clone();
    // 打包可能很久，后台跑，立刻回执。
    let handle = tokio::spawn(async move { st2.backup.create(&st2.cfg.data_dir) });
    match tokio::time::timeout(std::time::Duration::from_secs(120), handle).await {
        Ok(Ok(Ok(path))) => {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Ok(ok(json!({"ok": true, "name": name, "size": size})))
        }
        Ok(Ok(Err(e))) => Err(ApiError::internal(e.to_string())),
        Ok(Err(e)) => Err(ApiError::internal(e.to_string())),
        Err(_) => Err(ApiError::internal("备份超时")),
    }
}

pub async fn delete_backup(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    if st.backup.delete(name.trim()) {
        Ok(ok(json!({"ok": true})))
    } else {
        Err(ApiError::not_found("备份不存在"))
    }
}

// ── 下载记录 ─────────────────────────────────────────────────────────────

pub async fn list_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let (limit, offset) = crate::util::page_params(&q, 200);
    let page = st.downloads.list(limit, offset);
    let c = st.downloads.stats();
    // Go 的 total 是「本页条数」而不是全库记录数，全库数在 counts.records。
    // counts 供下载页顶部那排数字用：pending/running 来自实时队列，done/failed
    // 来自持久记录 —— Go 版同样是「队列实时态 + 记录终态」两套数并排放。
    let records = c.get("total").copied().unwrap_or(0);
    let done = c.get("ok").copied().unwrap_or(0);
    let failed = c.get("failed").copied().unwrap_or(0);
    let qs = st.dl_queue.stats();
    // 字段名对齐飞牛 App 的 download_tasks.dart（title/artist/status/sizeText…），
    // 内部 TaskSnapshot 是 name/singer/state，这里做一次改名。
    let tasks: Vec<serde_json::Value> = st
        .dl_queue
        .tasks()
        .into_iter()
        .map(|t| {
            let size = t.bytes_total as i64;
            json!({
                "id": t.id,
                "title": t.name,
                "artist": t.singer,
                "album": t.album,
                "guid": t.track_id,
                "source": t.source,
                "quality": t.quality,
                "status": t.state_str(),
                "size": size,
                "sizeText": crate::util::human_bytes(size),
                "downloadTotal": size,
                "error": t.error,
                "msg": t.error,
                "path": t.path,
                "savePath": t.path,
                "fileName": crate::util::file_name_of(&t.path),
                "type": "track",
                "pid": 0,
                "failed": 0,
            })
        })
        .collect();
    Ok(ok(json!({
        "total": page.items.len(),
        "items": page.items,
        "counts": {
            "pending": qs.queued,
            "running": qs.running,
            "done": done,
            "failed": failed,
            "records": records,
            "tasks": (qs.queued + qs.running) as i64 + records,
        },
        "tasks": tasks,
    })))
}

pub async fn clear_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let removed = st.downloads.clear();
    Ok(ok(json!({"ok": true, "removed": removed})))
}

// ── 事件上报 ─────────────────────────────────────────────────────────────

pub async fn report_events(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        events: Vec<crate::domain::ops::EventIn>,
    }
    let b: B = if body.is_empty() {
        B { events: Vec::new() }
    } else {
        json_body(&body, 4 << 20, "参数错误")?
    };
    let n = st.ops.record_events(&b.events);
    Ok(ok(json!({"ok": true, "accepted": n})))
}

/// compat 层复用：分页参数。
pub fn page_of(q: &HashMap<String, String>, default: usize) -> (usize, usize) {
    crate::util::page_params(q, default)
}

// ── 下载记录删除 / 回收站清理 / 备份（Go 的规范路径） ─────────────────────

/// 删一批下载落盘的文件，返回（成功, 失败）。
///
/// 只删「曲库目录里的普通文件」：记录里的 path 来自历史数据与远端元数据，
/// 不设边界的话一次误操作就能删到曲库外的文件。目录、符号链接一律跳过。
fn remove_download_files(st: &crate::state::AppState, paths: &[String]) -> (usize, usize) {
    let mut removed = 0usize;
    let mut failed = 0usize;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in paths {
        let p = raw.trim().to_string();
        if p.is_empty() || !seen.insert(p.clone()) {
            continue;
        }
        if !st.ops.within_roots(&p) {
            failed += 1;
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            // 文件本来就不在了：不算失败（记录已删，用户目的达成）。
            continue;
        };
        if md.is_dir() || md.file_type().is_symlink() {
            failed += 1;
            continue;
        }
        if std::fs::remove_file(&p).is_err() {
            failed += 1;
            continue;
        }
        removed += 1;
    }
    if removed > 0 {
        // 删了文件要让曲库跟上，否则界面上还留着一首点不动的曲目。
        st.ops.start_scan(false);
    }
    (removed, failed)
}

pub async fn purge_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let remove_files = crate::util::q_get(&q, "file") == "1";
    let mut paths: Vec<String> = Vec::new();
    if remove_files {
        for d in st.downloads.raw() {
            if !d.path.trim().is_empty() {
                paths.push(d.path);
            }
        }
    }
    let removed = st.downloads.clear();
    let (files_removed, files_failed) = remove_download_files(&st, &paths);
    Ok(ok(json!({
        "ok": true,
        "removed": removed,
        "filesRemoved": files_removed,
        "filesFailed": files_failed,
    })))
}

pub async fn delete_download(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let Some(rec) = st.downloads.delete(id.trim()) else {
        return Err(ApiError::not_found("下载记录不存在"));
    };
    let (removed, failed) =
        if crate::util::q_get(&q, "file") == "1" && !rec.path.trim().is_empty() {
            remove_download_files(&st, &[rec.path])
        } else {
            (0, 0)
        };
    Ok(ok(json!({
        "ok": true,
        "filesRemoved": removed,
        "filesFailed": failed,
    })))
}

/// 取消排队中/下载中的任务。队列在进程内（`AppState::dl_queue`），直接按 id 取消。
/// 已终态或未知 id 仍回 Go 版那句「任务不存在或已结束」。
pub async fn cancel_download_task(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    if st.dl_queue.cancel(&id) {
        Ok(ok(json!({ "ok": true, "id": id })))
    } else {
        Err(ApiError::not_found("任务不存在或已结束"))
    }
}

pub async fn batch_delete_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        ids: Vec<String>,
    }
    let b: B = json_body(&body, 4 << 20, "请求体不是合法 JSON")?;
    if b.ids.is_empty() {
        return Err(ApiError::bad_request("没有选中记录"));
    }
    let with_file = crate::util::q_get(&q, "file") == "1";
    let mut paths: Vec<String> = Vec::new();
    let mut deleted = 0usize;
    for id in b.ids.iter() {
        let Some(rec) = st.downloads.delete(id.trim()) else {
            continue;
        };
        deleted += 1;
        if with_file && !rec.path.trim().is_empty() {
            paths.push(rec.path);
        }
    }
    if deleted == 0 {
        return Err(ApiError::not_found("选中的记录都不存在了"));
    }
    let (removed, failed) = remove_download_files(&st, &paths);
    Ok(ok(json!({
        "ok": true,
        "removed": deleted,
        "filesRemoved": removed,
        "filesFailed": failed,
    })))
}

pub async fn trash_purge(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize, Default)]
    struct B {
        #[serde(default)]
        days: i64,
    }
    let mut b: B = if body.is_empty() {
        B::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    if b.days <= 0 {
        b.days = 30;
    }
    let before: i64 = st.trash.list().iter().map(|i| i.size).sum();
    let removed = st.trash.purge_expired(b.days);
    let after: i64 = st.trash.list().iter().map(|i| i.size).sum();
    let freed = (before - after).max(0);
    Ok(ok(json!({
        "removed": removed,
        "freed": freed,
        "freedTxt": crate::util::human_bytes(freed),
    })))
}

pub async fn backup_list_admin(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let items: Vec<serde_json::Value> = st
        .backup
        .list()
        .into_iter()
        .map(|(name, size, mtime)| {
            json!({
                "name": name,
                "size": size,
                "sizeTxt": crate::util::human_bytes(size),
                "modTime": crate::util::rfc3339(mtime),
            })
        })
        .collect();
    Ok(ok(json!({
        "dir": st.data_dir().join("backups").to_string_lossy(),
        "items": items,
    })))
}

pub async fn backup_run(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let path = st.backup.create(st.data_dir()).map_err(ApiError::internal)?;
    let size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
    let name = crate::util::file_name_of(&path.to_string_lossy());
    Ok(ok(json!({
        "name": name,
        "size": size,
        "sizeTxt": crate::util::human_bytes(size),
    })))
}

pub async fn backup_restore(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize, Default)]
    struct B {
        #[serde(default)]
        name: String,
        #[serde(default)]
        path: String,
    }
    let b: B = json_body(&body, 1 << 20, "请求体不是合法 JSON")?;
    let base = st.data_dir().join("backups");
    let target_name = if !b.path.trim().is_empty() {
        // 只允许恢复备份目录内的文件：path 原本可以指向磁盘上任意 zip，
        // 恢复后 library.json 的内容与曲库路径全由攻击者决定，等于任意文件写。
        let p = std::path::PathBuf::from(b.path.trim());
        let abs = if p.is_absolute() { p } else { base.join(p) };
        let abs = abs
            .canonicalize()
            .map_err(|_| ApiError::bad_request("备份路径无效"))?;
        let base_abs = base.canonicalize().unwrap_or_else(|_| base.clone());
        if !abs.starts_with(&base_abs) {
            return Err(ApiError::bad_request("只能恢复备份目录内的文件"));
        }
        crate::util::file_name_of(&abs.to_string_lossy())
    } else if !b.name.trim().is_empty() {
        crate::util::file_name_of(b.name.trim())
    } else {
        return Err(ApiError::bad_request("需要 name 或 path"));
    };
    let restored = st
        .backup
        .restore(&target_name, st.data_dir())
        .map_err(ApiError::bad_request)?;
    // 恢复的是磁盘状态，内存里的库必须重读，否则会拿旧索引继续服务。
    match reload_library(&st) {
        Ok(()) => Ok(ok(json!({"restored": restored, "reloaded": true}))),
        Err(e) => Ok(ok(json!({"restored": restored, "reloadError": e}))),
    }
}

/// 把 `library.json` 重新读进内存索引（备份恢复后用）。
fn reload_library(st: &crate::state::AppState) -> Result<(), String> {
    let path = st.data_dir().join("library.json");
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let data: tingyu_core::store::Persisted =
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    {
        let mut g = st.db.write();
        g.data = data;
    }
    st.db.reindex();
    Ok(())
}
