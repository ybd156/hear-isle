//! 收藏、歌单、播放历史、分享、回收站、备份、下载记录、事件上报。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;

use super::{admin, auth, json_body, St};
use crate::domain::collections::ViewError;
use crate::envelope::{ok, ApiError};

#[derive(Deserialize, Default)]
struct FavBody {
    // 三种写法都要吃得下：`track_id`（Rust 原生）/ `trackGUID`（早期别名）/
    // `trackId`（**Go 原生名**，`tingyu/api.go:1571`）。老前端与第三方脚本按
    // Go 字段名发，收不到就会退化成 400「缺少 trackGUID」。
    #[serde(default, alias = "trackGUID", alias = "trackId")]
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
    Ok(ok(favorite_json(on, &id)))
}

/// 收藏回包。`trackId` 是 Go 的字段名（`tingyu/api.go:1587` 回的就是 `{"trackId":…}`），
/// 老前端按它取值；`trackGUID` 是本项目前端的既有名，两个都给，谁也不破坏。
fn favorite_json(on: bool, id: &str) -> serde_json::Value {
    json!({"ok": true, "isFavorite": on, "trackId": id, "trackGUID": id})
}

// ── 歌单 ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct PlaylistBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    comment: String,
    // `trackIds` 是 Go 建歌单/加曲的原生名（`tingyu/api.go:1636`、`:1715`）。
    #[serde(default, alias = "trackGUIDs", alias = "ids", alias = "trackIds")]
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

/// `GET /api/playlist/:id/health`：歌单缺歌体检。
///
/// 查询参数：
/// * `online=0`：只检查本地文件，不向在线源取链（即时返回）；
/// * `limit=N`：本次最多在线检查多少首（默认 60，范围 1–200）。
pub async fn playlist_health(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let detail = match st.coll.detail(id.trim(), &ctx.user, ctx.admin) {
        Ok(d) => d,
        Err(ViewError::NotFound) => return Err(ApiError::not_found("歌单不存在")),
        Err(ViewError::Forbidden) => return Err(ApiError::forbidden("无权访问该歌单")),
    };
    let online = q
        .get("online")
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
        .unwrap_or(true);
    let limit = q
        .get("limit")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(crate::domain::playlist_health::DEFAULT_ONLINE_LIMIT)
        .clamp(1, crate::domain::playlist_health::MAX_ONLINE_LIMIT);
    let opts = crate::domain::playlist_health::HealthOptions { online, limit };
    let health = crate::domain::playlist_health::check(
        &st,
        &detail.playlist.id,
        &detail.playlist.track_ids,
        &detail.tracks,
        opts,
    )
    .await;
    Ok(ok(health))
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
    #[serde(default, alias = "ids", alias = "trackGUIDs", alias = "trackIds")]
    track_ids: Vec<String>,
    /// 单条写法：Go `handlePlaylistAdd`（`tingyu/api.go:1716`）同时接受 `trackId`，
    /// 另有 `track`（`:1720`）这一别名。只发一条时客户端通常不带数组。
    #[serde(default, alias = "trackId", alias = "track")]
    single_track_id: String,
    // Go `handlePlaylistAdd` 也接受 `index`（插到指定位置）。Rust 侧按 Go 语义
    // 一律追加（与 Go 默认行为一致），字段保留是为了**协议对齐**：客户端照发不报错。
    #[allow(dead_code)]
    #[serde(default)]
    index: Option<i64>,
}

impl TracksBody {
    /// 合并数组写法与单条写法；数组在前，保持客户端给的顺序。
    fn merged_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .track_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let single = self.single_track_id.trim();
        if !single.is_empty() {
            ids.push(single.to_string());
        }
        ids
    }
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
    let ids = b.merged_ids();
    if ids.is_empty() {
        return Err(ApiError::bad_request("没有要添加的曲目"));
    }
    match st.coll.add_tracks(&id, &ids) {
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
    // Go `handleHistory`（`tingyu/api.go:1811`）发的字段名是 `trackId`。
    #[serde(default, alias = "trackGUID", alias = "trackId")]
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

/// `GET /api/history/tracks?limit=N` —— 最近播放的完整曲目列表。
///
/// 与 `/api/history` 的区别：直接带出完整 `Track`（顺序、重复一致，已删除的
/// 曲目跳过），让「最近播放」页一次请求拿全，不再逐条打 `/api/track/{id}`。
pub async fn history_tracks(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let limit = crate::util::q_int_opt(&q, "limit").unwrap_or(50).clamp(1, 200);
    let items = st.db.history_tracks(&ctx.user, limit as usize);
    let total = items.len();
    Ok(ok(json!({"items": items, "total": total})))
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
    /// Go `handleShareCreate`（`tingyu/share.go:245-251`）发的是
    /// `{kind, id, ttlHours, permanent}`：kind ∈ track/album/playlist，id 是对象 id。
    /// 这里只做「收得到 + 落到上面那几个字段」，语义见 `create_share` 里的注释。
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default, alias = "ttlHours")]
    ttl_hours: Option<i64>,
    #[serde(default)]
    permanent: bool,
    /// 访问方式：public（默认）/ account（仅分享者账号）/ key（链接密钥）。
    #[serde(default, alias = "accessMode", alias = "auth")]
    access: Option<String>,
    #[serde(default, alias = "accessKey")]
    access_key: Option<String>,
}

pub async fn list_shares(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let items = st.shares.list_for(&ctx.user, ctx.admin);
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn create_share(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: ShareBody = json_body(&body, 1 << 20, "参数错误")?;
    let mut ids = b.track_ids.clone();
    let mut playlist_id = b.playlist_id.clone().unwrap_or_default();
    // Go 的 {kind,id} 写法：track → 一首；playlist → 整个歌单；album → 整张专辑展开。
    if let Some(obj_id) = b.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        match b.kind.as_deref().unwrap_or("track").trim().to_ascii_lowercase().as_str() {
            "track" => {
                if ids.is_empty() {
                    ids.push(obj_id.to_string());
                }
            }
            "playlist" => {
                if playlist_id.is_empty() {
                    playlist_id = obj_id.to_string();
                }
            }
            "album" => {
                if ids.is_empty() {
                    ids = st
                        .lib
                        .album_tracks(obj_id)
                        .into_iter()
                        .map(|t| t.id)
                        .collect();
                }
            }
            other => {
                return Err(ApiError::bad_request(format!(
                    "kind 只能是 track / album / playlist（收到 {other}）"
                )))
            }
        }
    }
    if !playlist_id.is_empty() {
        let pid = playlist_id.trim().to_string();
        if let Some(p) = st.db.playlist(&pid) {
            // 歌单归属：不能借分享把别人的私有歌单（及其曲目）暴露出去。
            if !st.coll.can_view(&p, &ctx.user, ctx.admin) {
                return Err(ApiError::forbidden("无权分享该歌单"));
            }
            if ids.is_empty() {
                ids = p.track_ids.clone();
            }
        }
    }
    if ids.is_empty() {
        return Err(ApiError::bad_request("没有要分享的曲目"));
    }
    // 名称留空时自动生成：歌单名 → 单曲名 → 「首曲 等 N 首」。
    let mut title = b.title.clone().unwrap_or_default().trim().to_string();
    if title.is_empty() {
        if !playlist_id.is_empty() {
            if let Some(p) = st.db.playlist(playlist_id.trim()) {
                title = p.name.clone();
            }
        }
        if title.is_empty() {
            if let Some(t) = st.coll.tracks_by_ids(&ids).first() {
                title = if ids.len() == 1 {
                    t.title.clone()
                } else {
                    format!("{} 等 {} 首", t.title, ids.len())
                };
            }
        }
    }
    // Go 的 ttlHours 是小时，Store 里只有天：向上取整到至少 1 天；permanent 或都不给 = 不过期。
    let ttl_days = match (b.permanent, b.ttl_hours, b.ttl_days) {
        (true, _, _) => 0,
        (false, Some(h), _) if h > 0 => (h + 23) / 24,
        (false, _, Some(d)) => d,
        _ => 0,
    };
    let access = b
        .access
        .as_deref()
        .unwrap_or("public")
        .trim()
        .to_ascii_lowercase();
    if !matches!(access.as_str(), "public" | "account" | "key") {
        return Err(ApiError::bad_request(
            "access 只能是 public / account / key",
        ));
    }
    let access_key = b.access_key.as_deref().unwrap_or("").trim().to_string();
    if access == "key"
        && !access_key.is_empty()
        && !(4..=64).contains(&access_key.len())
    {
        return Err(ApiError::bad_request("访问密钥长度需为 4-64 位"));
    }
    let s = st.shares.create(
        ctx.user.clone(),
        ids,
        playlist_id,
        title,
        ttl_days,
        access,
        access_key,
    );
    Ok(ok(s))
}

pub async fn get_share(
    State(st): State<St>,
    headers: HeaderMap,
    _method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(token): Path<String>,
) -> Result<Response, ApiError> {
    let Some(s) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享不存在或已过期"));
    };
    if st.shares.expired(&s, crate::util::now_unix()) {
        return Err(ApiError::not_found("分享不存在或已过期"));
    }
    if !crate::api::share::access_allowed(&st, &s, &headers, &q) {
        return Err(match s.access_mode() {
            "account" => ApiError::unauthorized("该分享已绑定分享者账号，请先登录"),
            _ => ApiError::forbidden("需要访问密钥"),
        });
    }
    let tracks = st.coll.tracks_by_ids(&s.track_ids);
    // t94 / SEC-4：这条端点**不需要登录**（就是分享的本意），所以绝不能把完整 `Track`
    // 直接吐出去 —— 里面带 `path` / `root` / `rel_path` / `lyric_path` 四个绝对路径，
    // 等于把服务端目录结构、用户名、曲库布局白送。
    let tracks: Vec<serde_json::Value> = tracks.iter().map(share_track).collect();
    Ok(ok(json!({"share": s, "tracks": tracks})))
}

/// 分享页对外只给「展示 + 播放定位」需要的字段：**任何路径都不许出去**。
///
/// `id` 保留是功能必需（`/api/share/{token}/stream/{trackId}` 要用它取流）。
fn share_track(t: &tingyu_core::Track) -> serde_json::Value {
    json!({
        "id": t.id,
        "title": t.title,
        "artist": t.artist,
        "album": t.album,
        "duration": t.duration,
        "year": t.year,
        "albumId": t.album_id,
        "artistId": t.artist_id,
        "coverKey": t.cover_key,
    })
}

pub async fn delete_share(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(token): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(s) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享不存在或已过期"));
    };
    if !s.can_manage(&ctx.user, ctx.admin) {
        return Err(ApiError::forbidden("无权删除该分享"));
    }
    let removed = st.shares.delete(token.trim());
    if !removed {
        return Err(ApiError::not_found("分享不存在或已过期"));
    }
    Ok(ok(json!({"ok": true, "removed": true})))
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
    /// Go `handleTrashRestore`（`tingyu/admin_handlers.go:148`）只发 `{id}`，
    /// 值是回收站条目的标识（这里是绝对路径或文件名，见 `TrashItem`）。
    #[serde(default, alias = "ID")]
    id: String,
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
    // Go 客户端只发 `{"id": ...}`（`tingyu/admin_handlers.go:148`）：id 就是回收站里
    // 那条记录的标识（绝对路径，兼容只给文件名）。命中不了就明确报错，不静默全恢复。
    let wanted_id = b.id.trim();
    if targets.is_empty() && !wanted_id.is_empty() {
        let hit = st
            .trash
            .list()
            .into_iter()
            .find(|it| it.path == wanted_id || it.name == wanted_id);
        match hit {
            Some(it) => targets.push(it.path),
            None => return Err(ApiError::not_found("回收站里没有这条记录")),
        }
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

/// `GET /api/backup/list`（admin）—— 前端存储页的备份区（web 侧 `api::backup_list()`）。
///
/// 与上面 `/api/backups` 的区别**只在字段形状**：这里按前端 `BackupItem` 契约给
/// `{name, size, sizeTxt, createdAt}`；`createdAt` 是**秒级 i64**（与 `/api/trash`
/// 的 `deletedAt` 同口径，不改字符串）。目录跟「立即备份」（`Backup::create`）写的
/// 是同一个 `<data>/backups`，所以刚打的包立刻就能看见（`.zip`；旧 Go 版留的
/// `.tgz` 也列）。
pub async fn backup_list_files(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let items: Vec<serde_json::Value> = st
        .backup
        .list_all()
        .into_iter()
        .map(|(name, size, at)| {
            json!({
                "name": name,
                "size": size,
                "sizeTxt": crate::util::human_bytes(size),
                "createdAt": at,
            })
        })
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
    let snapshot = st2
        .db
        .export_json_bytes()
        .map_err(|e| ApiError::internal(format!("导出曲库失败: {e}")))?;
    // 打包可能很久，后台跑，立刻回执。快照从 SQLite 当前内存态导出，不读旧 JSON 文件。
    let handle = tokio::spawn(async move { st2.backup.create(&st2.cfg.data_dir, &snapshot) });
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
    let ctx = auth(&st, &headers, &method, &q)?;
    let (limit, offset) = crate::util::page_params(&q, 200);
    let page = st.downloads.list_for(&ctx.user, ctx.admin, limit, offset);
    let c = st.downloads.stats_for(&ctx.user, ctx.admin);
    // Go 的 total 是「本页条数」而不是全库记录数，全库数在 counts.records。
    // counts 供下载页顶部那排数字用：pending/running 来自实时队列，done/failed
    // 来自持久记录 —— Go 版同样是「队列实时态 + 记录终态」两套数并排放。
    let records = c.get("total").copied().unwrap_or(0);
    let done = c.get("ok").copied().unwrap_or(0);
    let failed = c.get("failed").copied().unwrap_or(0);
    // 队列任务同样按用户过滤：管理员看全部，普通用户只看自己发起的任务。
    let tasks_src: Vec<_> = st
        .dl_queue
        .tasks()
        .into_iter()
        .filter(|t| ctx.admin || (!ctx.user.is_empty() && t.user == ctx.user))
        .collect();
    let (qs_queued, qs_paused, qs_running) = if ctx.admin {
        let s = st.dl_queue.stats();
        (s.queued, s.paused, s.running)
    } else {
        (
            tasks_src.iter().filter(|t| t.state_str() == "queued").count() as i32,
            tasks_src.iter().filter(|t| t.state_str() == "paused").count() as i32,
            tasks_src.iter().filter(|t| t.state_str() == "running").count() as i32,
        )
    };
    // 字段名对齐飞牛 App 的 download_tasks.dart（title/artist/status/sizeText…），
    // 内部 TaskSnapshot 是 name/singer/state，这里做一次改名。
    let tasks: Vec<serde_json::Value> = tasks_src
        .into_iter()
        .map(|t| {
            let size = t.bytes_total as i64;
            json!({
                "id": t.id,
                "user": t.user,
                "title": t.name,
                "artist": t.singer,
                "album": t.album,
                "guid": t.track_id,
                "source": t.source,
                "quality": t.quality,
                "status": t.state_str(),
                // 前端要区分「等并发位」和「等人按恢复」：status 是飞牛 App 的
                // 老字段（历史值），state 是这两个新状态的准信。
                "state": t.state_str(),
                "size": size,
                "sizeText": crate::util::human_bytes(size),
                "downloadTotal": size,
                // 下载页进度条直接读这个整数（0-100）。之前只有 sizeText，
                // 前端得自己拿不到已传输量就没法画百分比；percent 把「已完成恒 100、
                // 总量未知给 0」两条边界收在 `TaskSnapshot::percent` 里。
                "percent": t.percent(),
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
    // 「等待下载」列表（批量下载后台解析中/等待/失败），同样按用户过滤。
    let pending_items = st.pending_dl.list_for(&ctx.user, ctx.admin);
    let pending_waiting = pending_items
        .iter()
        .filter(|x| x.state == crate::domain::download_pending::STATE_WAITING)
        .count() as i64;
    let pending_resolving = pending_items
        .iter()
        .filter(|x| x.state == crate::domain::download_pending::STATE_RESOLVING)
        .count() as i64;
    let pending_failed = pending_items
        .iter()
        .filter(|x| x.state == crate::domain::download_pending::STATE_FAILED)
        .count() as i64;
    Ok(ok(json!({
        "total": page.items.len(),
        "items": page.items,
        "counts": {
            "pending": qs_queued,
            "paused": qs_paused,
            "running": qs_running,
            "done": done,
            "failed": failed,
            "records": records,
            "tasks": (qs_queued + qs_paused + qs_running) as i64 + records,
        },
        "paused": st.dl_queue.is_paused(),
        "tasks": tasks,
        "pending": pending_items,
        "pendingCounts": {
            "waiting": pending_waiting,
            "resolving": pending_resolving,
            "failed": pending_failed,
        },
    })))
}

// ── 事件上报 ─────────────────────────────────────────────────────────────

pub async fn report_events(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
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
    let n = st.ops.record_events_for(&ctx.user, &b.events);
    Ok(ok(json!({"ok": true, "accepted": n})))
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
        // 允许删曲库里的文件，以及下载队列自己的落盘目录（默认 <data>/downloads，
        // 它不在曲库 root 里 —— 之前这里把下载文件全判成「越界」导致删不掉）。
        let dl_dir = st.dl_queue.config().dir.clone();
        let under_downloads = std::path::Path::new(&p).starts_with(&dl_dir);
        if !st.ops.within_roots(&p) && !under_downloads {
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
        // 删除音频要连它的附属文件一起清掉：同名 `.lrc`、同名封面图，以及
        // 标签写回留下的 `<文件>.bak-*` 备份。之前只删音频本体，目录里留下一堆
        // 孤儿文件，看起来像「删不干净」。
        crate::domain::download_sidecars::remove_track_sidecars(&p);
        removed += 1;
    }
    if removed > 0 {
        // 删了文件要让曲库跟上，否则界面上还留着一首点不动的曲目。
        st.ops.start_scan(false);
    }
    (removed, failed)
}

/// 删下载记录时是否连带删磁盘文件：显式 `?file=1/0` 优先，缺省跟随全局删除方式。
fn want_download_files(st: &crate::state::AppState, q: &HashMap<String, String>) -> bool {
    match crate::util::q_get(q, "file") {
        "1" => true,
        "0" => false,
        _ => matches!(st.ops.delete_mode("").as_str(), "file" | "purge"),
    }
}

pub async fn purge_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let remove_files = want_download_files(&st, &q);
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
    let ctx = auth(&st, &headers, &method, &q)?;
    let Some(rec) = st.downloads.get(id.trim()) else {
        return Err(ApiError::not_found("下载记录不存在"));
    };
    if !ctx.admin && rec.user != ctx.user {
        return Err(ApiError::forbidden("无权删除他人的下载记录"));
    }
    let Some(rec) = st.downloads.delete(id.trim()) else {
        return Err(ApiError::not_found("下载记录不存在"));
    };
    let (removed, failed) =
        if want_download_files(&st, &q) && !rec.path.trim().is_empty() {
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
    let ctx = auth(&st, &headers, &method, &q)?;
    if let Some(t) = st.dl_queue.task(&id) {
        if !ctx.admin && t.user != ctx.user {
            return Err(ApiError::forbidden("无权取消他人的下载任务"));
        }
    }
    if st.dl_queue.cancel(&id) {
        Ok(ok(json!({ "ok": true, "id": id })))
    } else {
        Err(ApiError::not_found("任务不存在或已结束"))
    }
}

/// 从「等待下载」列表移除一条（等待中/解析中/失败的都能移除；解析中的条目
/// 移除后 worker 解析完也不会再入下载队列）。
pub async fn remove_pending_download(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    match st.pending_dl.remove_for(id.trim(), &ctx.user, ctx.admin) {
        crate::domain::download_pending::OwnerCheck::Ok => {
            Ok(ok(json!({ "ok": true, "id": id })))
        }
        crate::domain::download_pending::OwnerCheck::NotFound => {
            Err(ApiError::not_found("等待下载条目不存在"))
        }
        crate::domain::download_pending::OwnerCheck::Forbidden => {
            Err(ApiError::forbidden("无权操作他人的等待下载条目"))
        }
    }
}

/// 重试「等待下载」列表里失败的条目：重置为 waiting，等后台 worker 再取走。
pub async fn retry_pending_download(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    match st.pending_dl.retry_for(id.trim(), &ctx.user, ctx.admin) {
        crate::domain::download_pending::OwnerCheck::Ok => {
            Ok(ok(json!({ "ok": true, "id": id })))
        }
        crate::domain::download_pending::OwnerCheck::NotFound => {
            Err(ApiError::not_found("等待下载条目不存在"))
        }
        crate::domain::download_pending::OwnerCheck::Forbidden => {
            Err(ApiError::forbidden("无权操作他人的等待下载条目"))
        }
    }
}

/// 全局暂停下载。修用户隔离后队列是共享的：暂停/恢复会影响所有用户的任务，
/// 因此只允许管理员操作；普通用户取消自己的任务走 `DELETE /api/downloads/task/:id`。
///
/// 语义是「真的停」：在跑的 HTTP 流会被打断，已收字节留在 `.part`，恢复后
/// 靠 `Range` 续传；排队的任务直接转 `paused`，不占连接也不占并发额度。
pub async fn pause_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let changed = st.dl_queue.pause();
    let s = st.dl_queue.stats();
    Ok(ok(json!({
        "ok": true,
        "paused": true,
        "changed": changed,
        "running": s.running,
        "pending": s.queued,
        "pausedCount": s.paused,
    })))
}

/// 全局恢复：`paused` 的任务重新排队，从各自的 `.part` 续传点接着下。
pub async fn resume_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let changed = st.dl_queue.resume();
    let s = st.dl_queue.stats();
    Ok(ok(json!({
        "ok": true,
        "paused": false,
        "changed": changed,
        "running": s.running,
        "pending": s.queued,
        "pausedCount": s.paused,
    })))
}

pub async fn batch_delete_downloads(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        ids: Vec<String>,
    }
    let b: B = json_body(&body, 4 << 20, "请求体不是合法 JSON")?;
    if b.ids.is_empty() {
        return Err(ApiError::bad_request("没有选中记录"));
    }
    let with_file = want_download_files(&st, &q);
    let mut paths: Vec<String> = Vec::new();
    let mut deleted = 0usize;
    for id in b.ids.iter() {
        // 只删自己的记录（管理员可删全部）；别人的 id 与不存在的 id 一样跳过。
        let Some(existing) = st.downloads.get(id.trim()) else {
            continue;
        };
        if !ctx.admin && existing.user != ctx.user {
            continue;
        }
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
    let snapshot = st
        .db
        .export_json_bytes()
        .map_err(|e| ApiError::internal(format!("导出曲库失败: {e}")))?;
    let path = st.backup.create(st.data_dir(), &snapshot).map_err(ApiError::internal)?;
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
    // 先事务性替换 SQLite（唯一真源）；成功后再写旧格式 library.json 供兼容/回滚。
    // 旧版备份若缺少活动字段，Db 会保留当前历史/统计，不会用空值覆盖。
    let data: tingyu_core::store::Persisted = serde_json::from_slice(&restored.library_json)
        .map_err(|e| ApiError::bad_request(format!("备份快照无法解析: {e}")))?;
    st.db
        .replace_all_from_backup(data, &restored.library_json)
        .map_err(|e| ApiError::internal(format!("写入 SQLite 失败: {e}")))?;
    let legacy_path = st.data_dir().join("library.json");
    let tmp = st.data_dir().join("library.json.restore-tmp");
    if let Err(e) = std::fs::write(&tmp, &restored.library_json)
        .and_then(|_| std::fs::rename(&tmp, &legacy_path))
    {
        // SQLite 已恢复成功，旧格式副本只用于兼容；写失败不把恢复判为失败。
        tracing::warn!("[backup] 写旧格式 library.json 失败: {e}");
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(ok(json!({"restored": restored.files, "reloaded": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fav(raw: &str) -> FavBody {
        serde_json::from_str(raw).expect("收藏 body 应当能反序列化")
    }

    /// 客户端历史上有三种写法，服务端必须**全部**吃得下：
    /// - `track_id`：Rust 原生名（本项目前端在用）
    /// - `trackGUID`：早期别名（FNOS 侧习惯，已有 alias）
    /// - `trackId`：**Go 原生名**（`tingyu/api.go:1571` `TrackID string `json:"trackId"``）——
    ///   老前端与第三方脚本都按这个写，收不到就是 400「缺少 trackGUID」。
    #[test]
    fn fav_body_accepts_all_three_track_id_spellings() {
        assert_eq!(fav(r#"{"track_id":"a"}"#).track_id, "a", "Rust 原生名");
        assert_eq!(fav(r#"{"trackGUID":"b"}"#).track_id, "b", "FNOS 别名");
        assert_eq!(
            fav(r#"{"trackId":"c"}"#).track_id,
            "c",
            "Go 原生名（api.go:1571）"
        );
    }

    fn pl(raw: &str) -> PlaylistBody {
        serde_json::from_str(raw).expect("歌单 body 应当能反序列化")
    }

    /// `trackIds` 是 Go 建歌单/加曲的原生名（`tingyu/api.go:1636`、`:1715`）。
    #[test]
    fn playlist_body_accepts_go_track_ids_spelling() {
        assert_eq!(pl(r#"{"track_ids":["a"]}"#).track_ids, vec!["a".to_string()]);
        assert_eq!(pl(r#"{"trackGUIDs":["b"]}"#).track_ids, vec!["b".to_string()]);
        assert_eq!(pl(r#"{"ids":["c"]}"#).track_ids, vec!["c".to_string()]);
        assert_eq!(
            pl(r#"{"trackIds":["d"]}"#).track_ids,
            vec!["d".to_string()],
            "Go 原生名（api.go:1636）"
        );
    }

    /// 回包必须同时带 `trackId`（Go，`api.go:1587`）与 `trackGUID`（本项目前端）。
    #[test]
    fn favorite_response_keeps_go_field_name() {
        let v = favorite_json(true, "f01a");
        assert_eq!(v["trackId"], "f01a", "Go 客户端按 trackId 取值");
        assert_eq!(v["trackGUID"], "f01a", "本项目前端按 trackGUID 取值");
        assert_eq!(v["isFavorite"], true);
        assert_eq!(v["ok"], true);
    }

    fn tracks(raw: &str) -> TracksBody {
        serde_json::from_str(raw).expect("加曲 body 应当能反序列化")
    }

    /// Go `handlePlaylistAdd`（`tingyu/api.go:1715-1720`）发的是 `trackIds` 数组，
    /// 单条时用 `trackId`/`track`；三种都要能落到同一份 ids 上，顺序按客户端给的。
    #[test]
    fn tracks_body_accepts_go_array_and_single_forms() {
        assert_eq!(
            tracks(r#"{"trackIds":["a","b"]}"#).merged_ids(),
            vec!["a".to_string(), "b".to_string()],
            "Go 数组写法（api.go:1715）"
        );
        assert_eq!(
            tracks(r#"{"trackId":"c"}"#).merged_ids(),
            vec!["c".to_string()],
            "Go 单条写法（api.go:1716）"
        );
        assert_eq!(
            tracks(r#"{"track":"d"}"#).merged_ids(),
            vec!["d".to_string()],
            "Go 别名 track（api.go:1720）"
        );
        assert_eq!(
            tracks(r#"{"track_ids":["e"],"trackId":"f"}"#).merged_ids(),
            vec!["e".to_string(), "f".to_string()],
            "两种写法混用时不丢任何一条"
        );
        assert!(tracks(r#"{"trackIds":["  "]}"#).merged_ids().is_empty(), "空白 id 丢掉");
    }

    /// Go `handleHistory`（`tingyu/api.go:1811`）字段名是 `trackId`。
    #[test]
    fn history_body_accepts_go_track_id_spelling() {
        let go: HistoryBody = serde_json::from_str(r#"{"trackId":"h1","position":12.5}"#)
            .expect("历史 body 应当能反序列化");
        assert_eq!(go.track_id, "h1", "Go 原生名（api.go:1811）");
        assert_eq!(go.position, Some(12.5));
        let rust: HistoryBody =
            serde_json::from_str(r#"{"track_id":"h2"}"#).expect("Rust 原生名仍可用");
        assert_eq!(rust.track_id, "h2");
    }

    /// Go `handleTrashRestore`（`tingyu/admin_handlers.go:148`）只发 `{"id": ...}`。
    #[test]
    fn trash_restore_accepts_go_id_form() {
        let go: TrashRestoreBody =
            serde_json::from_str(r#"{"id":"C:/music/a.mp3"}"#).expect("回收站 body 应当能反序列化");
        assert_eq!(go.id, "C:/music/a.mp3", "Go 原生名（admin_handlers.go:148）");
        assert!(go.paths.is_empty() && go.path.is_empty() && !go.all);
        let old: TrashRestoreBody =
            serde_json::from_str(r#"{"paths":["a"],"all":true}"#).expect("旧写法仍可用");
        assert_eq!(old.paths, vec!["a".to_string()]);
        assert!(old.all);
        assert_eq!(old.id, "");
    }

    /// Go `handleShareCreate`（`tingyu/share.go:246-251`）发 `{kind,id,ttlHours,permanent}`。
    #[test]
    fn share_body_accepts_go_kind_id_form() {
        let go: ShareBody = serde_json::from_str(
            r#"{"kind":"track","id":"t1","ttlHours":48,"permanent":false}"#,
        )
        .expect("分享 body 应当能反序列化");
        assert_eq!(go.kind.as_deref(), Some("track"));
        assert_eq!(go.id.as_deref(), Some("t1"));
        assert_eq!(go.ttl_hours, Some(48), "驼峰 ttlHours 必须收得到");
        assert!(!go.permanent);
        assert!(go.track_ids.is_empty(), "kind/id 写法不带数组");
        let old: ShareBody =
            serde_json::from_str(r#"{"track_ids":["a"],"ttlDays":7}"#).expect("旧写法仍可用");
        assert_eq!(old.track_ids, vec!["a".to_string()]);
        assert_eq!(old.ttl_days, Some(7));
        assert_eq!(old.kind, None);
    }

    /// t94 / SEC-4：`GET /api/share/{token}` 免登录，回包必须不含任何绝对路径。
    ///
    /// 这条以前直接吐完整 `Track`，把 `path`/`root`/`rel_path`/`lyric_path` 全给了匿名访客。
    #[test]
    fn share_track_never_exposes_paths() {
        let t = tingyu_core::Track {
            id: "tr1".into(),
            path: "D:/music/private/01.flac".into(),
            root: "D:/music".into(),
            rel_path: "private/01.flac".into(),
            lyric_path: "D:/music/private/01.lrc".into(),
            title: "歌".into(),
            artist: "人".into(),
            album: "辑".into(),
            duration: 210,
            ..Default::default()
        };
        let v = share_track(&t);
        let text = v.to_string();
        for leaked in ["D:/music", "private/01", ".flac", ".lrc", "lyric"] {
            assert!(!text.contains(leaked), "分享回包泄露了 {leaked}：{text}");
        }
        assert_eq!(v["id"], "tr1", "id 是取流定位必需，必须保留");
        assert_eq!(v["title"], "歌");
        assert!(v.get("path").is_none() && v.get("root").is_none());
    }
}
