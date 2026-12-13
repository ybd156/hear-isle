//! HTTP 层：路由表 + 参数解析。
//!
//! 每个 handler 只做三件事：解析参数、调领域服务、包信封。业务规则不写在这里，
//! 否则飞牛兼容层（`compat`）就没法复用同一套语义。

pub mod auth_api;
pub mod collections_api;
pub mod library_api;
pub mod media_api;
pub mod online_api;

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::Query;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;

use crate::auth::Ctx;
use crate::envelope::{check_body_limit, ApiError};
use crate::state::AppState;

pub type St = Arc<AppState>;
pub type Q = Query<HashMap<String, String>>;

/// 组装 `/api/*` 全部路由（117 条，5 条纯重复别名不实现）。
pub fn router() -> Router<St> {
    let r = Router::new()
        // ── 认证 ───────────────────────────────────────────────────────────
        .route("/api/auth/login", post(auth_api::login))
        .route("/api/auth/logout", post(auth_api::logout))
        .route("/api/auth/me", get(auth_api::me))
        .route("/api/auth/pw", post(auth_api::change_password))
        .route("/api/auth/username", post(auth_api::change_username))
        .route("/api/auth/logout-all", post(auth_api::logout_all))
        .route("/api/users", get(auth_api::list_users).post(auth_api::create_user))
        .route("/api/users/:name", delete(auth_api::delete_user))
        .route("/api/users/:name/pw", post(auth_api::reset_user_password))
        // ── 曲库读 ─────────────────────────────────────────────────────────
        .route("/api/stats", get(library_api::stats))
        .route("/api/albums", get(library_api::albums))
        .route("/api/album/:id", get(library_api::album).delete(library_api::delete_album))
        .route("/api/artists", get(library_api::artists))
        .route(
            "/api/artist/:id",
            get(library_api::artist).delete(library_api::delete_artist),
        )
        .route("/api/artists/rules", get(library_api::artist_rules))
        .route("/api/artists/renormalize", post(library_api::artist_renormalize))
        .route("/api/tracks", get(library_api::tracks))
        .route(
            "/api/track/:id",
            get(library_api::track).delete(library_api::delete_track),
        )
        .route("/api/track/:id/meta", put(media_api::update_track_meta))
        .route("/api/tracks/batch-delete", post(library_api::batch_delete))
        .route("/api/search", get(library_api::search))
        .route("/api/folders", get(library_api::folders))
        .route("/api/fs/dirs", get(library_api::fs_dirs))
        .route("/api/genres", get(library_api::genres))
        .route(
            "/api/library/roots",
            get(library_api::roots)
                .post(library_api::add_root)
                .delete(library_api::remove_root),
        )
        .route("/api/scan", get(library_api::scan_state).post(library_api::start_scan))
        .route("/api/scan/stop", post(library_api::stop_scan))
        .route("/api/settings", get(library_api::get_settings).put(library_api::put_settings))
        .route("/api/logs", get(library_api::logs))
        .route("/api/system/info", get(library_api::system_info))
        .route("/api/restart", post(library_api::restart))
        // ── 媒体 ───────────────────────────────────────────────────────────
        .route("/api/stream/:id", get(media_api::stream))
        .route("/api/cover/:key", get(media_api::cover))
        .route("/api/lyric/:id", get(media_api::lyric))
        .route("/api/proxy/image", get(media_api::proxy_image))
        .route("/api/covers/upload", post(media_api::upload_cover))
        .route("/api/transcode/sessions", post(media_api::transcode_create))
        .route("/api/transcode/:id/heartbeat", post(media_api::transcode_heartbeat))
        .route("/api/transcode/:id", delete(media_api::transcode_quit))
        .route("/api/roam/start", post(media_api::roam_start))
        .route("/api/roam/next", post(media_api::roam_next))
        // ── 收藏 / 歌单 / 历史 ─────────────────────────────────────────────
        .route("/api/favorites", get(collections_api::favorites))
        .route("/api/favorite", post(collections_api::set_favorite))
        .route(
            "/api/playlists",
            get(collections_api::playlists).post(collections_api::create_playlist),
        )
        .route(
            "/api/playlist/:id",
            get(collections_api::playlist)
                .patch(collections_api::update_playlist)
                .delete(collections_api::delete_playlist),
        )
        .route("/api/playlist/:id/tracks", post(collections_api::add_playlist_tracks))
        .route(
            "/api/playlist/:id/tracks/:trackId",
            delete(collections_api::remove_playlist_track),
        )
        .route(
            "/api/history",
            get(collections_api::history)
                .post(collections_api::add_history)
                .delete(collections_api::delete_history),
        )
        // ── 分享 / 回收站 / 备份 / 下载 ────────────────────────────────────
        .route(
            "/api/share",
            get(collections_api::list_shares).post(collections_api::create_share),
        )
        .route("/api/share/:token", get(collections_api::get_share).delete(collections_api::delete_share))
        .route("/s/:token", get(collections_api::share_page))
        .route("/api/trash", get(collections_api::trash_list))
        .route("/api/trash/restore", post(collections_api::trash_restore))
        .route("/api/trash/empty", post(collections_api::trash_empty))
        .route(
            "/api/backups",
            get(collections_api::list_backups).post(collections_api::create_backup),
        )
        .route("/api/backups/:name", delete(collections_api::delete_backup))
        .route("/api/downloads", get(collections_api::list_downloads).delete(collections_api::clear_downloads))
        .route("/api/online/downloads", get(collections_api::list_downloads))
        .route("/api/events", post(collections_api::report_events))
        // ── 在线源 / 刮削（业务归 t3，这里只做参数与转发） ────────────────
        .route("/api/online/status", get(online_api::status))
        .route("/api/online/search", get(online_api::search))
        .route("/api/online/url", get(online_api::url))
        .route("/api/online/cover", get(online_api::cover))
        .route("/api/online/lyric", get(online_api::lyric))
        .route("/api/online/charts", get(online_api::charts))
        .route("/api/online/download", post(online_api::download))
        .route("/api/online/cover-backfill", post(online_api::cover_backfill))
        .route("/api/scrape", post(online_api::scrape))
        .route("/api/lx/status", get(online_api::lx_status))
        .route("/api/lx/search", post(online_api::lx_search))
        .route("/api/lx/play", post(online_api::lx_play))
        .route("/api/covers/enrich", post(online_api::covers_enrich));

    // 上传走单独的子路由，放开体积限制（默认 2MB 太小）。
    let upload = Router::new()
        .route("/api/upload", post(media_api::upload))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024));
    r.merge(upload)
}

// ── handler 共用的小工具 ──────────────────────────────────────────────────

/// 认证 + 拿 query 表。
pub fn auth(
    st: &AppState,
    headers: &HeaderMap,
    method: &Method,
    q: &HashMap<String, String>,
) -> Result<Ctx, ApiError> {
    st.auth(headers, method, q)
}

/// 管理员接口：认证 + 权限。
pub fn admin(
    st: &AppState,
    headers: &HeaderMap,
    method: &Method,
    q: &HashMap<String, String>,
) -> Result<Ctx, ApiError> {
    let ctx = st.auth(headers, method, q)?;
    st.require_admin(&ctx)?;
    Ok(ctx)
}

pub fn read_body(body: &Bytes, max: usize) -> Result<Vec<u8>, ApiError> {
    check_body_limit(body, max)?;
    Ok(body.to_vec())
}

pub fn json_body<T: serde::de::DeserializeOwned>(
    body: &Bytes,
    max: usize,
    bad_msg: &str,
) -> Result<T, ApiError> {
    check_body_limit(body, max)?;
    crate::envelope::parse_body(body.as_ref(), bad_msg)
}

/// 统一把 `Result<_, String>` 映射成 400。
pub fn bad_request_from(e: String) -> ApiError {
    ApiError::bad_request(e)
}

pub fn ok_json<T: serde::Serialize>(v: T) -> Response {
    crate::envelope::ok(v)
}

/// 成功信封的短名字（各 handler 里大量使用）。
pub fn ok<T: serde::Serialize>(v: T) -> Response {
    crate::envelope::ok(v)
}

/// 取路径参数（axum 0.7 的 `Path` 用元组或单值都行）。
pub fn path_param(p: &str) -> String {
    p.trim().to_string()
}
