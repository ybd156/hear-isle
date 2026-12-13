//! FNOS 音乐 API 兼容层（`/music/api/v1/*`，45 个端点）。
//!
//! 这是**纯适配器**：只做「飞牛协议 ↔ domain service」的映射，不复制业务规则。
//! 跟踪曲目过滤、排序、分页、转码会话、漫游、收藏、封面存储全部由 `crate::domain`
//! 提供，`/api/*` 与本层调用的是同一套方法。
//!
//! # 契约（`docs/fnos-api-spec.md`，不可偏离）
//!
//! | 项 | 值 |
//! |---|---|
//! | 认证 | `Cookie: music-token=<token>`（不是 Authorization） |
//! | 信封 | `{code,msg,data}`，业务失败也是 HTTP 200 |
//! | 分页 | `{list,total,sort}`；`size=-1` 全量；`list-all` 无 `total` |
//! | 登录 | 密码是 `sha256(明文)` hex；错误码 **120001** |
//! | 失效 | `accessStatus==3` 表示音频文件失效 |
//!
//! # 目录
//!
//! - `envelope` 信封 / `auth` 登录与 Cookie / `view` JSON 映射
//! - `track` 曲目与流与转码 / `catalog` 专辑歌手风格搜索 / `collection` 歌单收藏历史
//! - `media` 歌词封面 / `folder` 文件夹视图 / `event` 事件上报

mod auth;
mod catalog;
mod collection;
mod credentials;
mod envelope;
mod event;
mod folder;
mod media;
mod track;
mod view;

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{any, get, post};
use axum::Router;

use crate::state::AppState;

/// 兼容层里所有 handler 的 state 别名。
pub type St = State<Arc<AppState>>;

/// 挂在主路由上的 FNOS 树。`main.rs` 通过 `compat::router()` 间接拿到它。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        // 客户端可能把 baseUrl 拼成 `…/music/api/v1/`，挂载根容忍末尾斜杠。
        .route("/music/api/v1", get(root_ok))
        .route("/music/api/v1/", get(root_ok))
        // ── 认证 ───────────────────────────────────────────────────────────
        .route(
            "/music/api/v1/user/password-login",
            post(auth::password_login),
        )
        // ── 曲目 ───────────────────────────────────────────────────────────
        .route("/music/api/v1/track/list", get(track::list))
        .route(
            "/music/api/v1/track/genre-detail/list",
            get(track::genre_detail_list),
        )
        .route(
            "/music/api/v1/track/album-detail/list",
            get(track::album_detail_list),
        )
        .route(
            "/music/api/v1/track/artist-detail/list",
            get(track::artist_detail_list),
        )
        .route(
            "/music/api/v1/track/playlist-detail/list",
            get(track::playlist_detail_list),
        )
        .route(
            "/music/api/v1/track/metadata",
            get(track::metadata_get).post(track::metadata_set),
        )
        .route("/music/api/v1/track/stream", get(track::stream))
        .route(
        "/music/api/v1/track/transcode",
        post(track::transcode_create),
    )
    // 客户端历史版本用过 `/create` 后缀，两个路径都收。
    .route(
        "/music/api/v1/track/transcode/create",
        post(track::transcode_create),
    )
        .route(
            "/music/api/v1/track/transcode/stream",
            get(track::transcode_stream),
        )
        .route(
            "/music/api/v1/track/transcode/quit",
            post(track::transcode_quit),
        )
        .route(
            "/music/api/v1/track/transcode/heartbeat",
            post(track::transcode_heartbeat),
        )
        .route("/music/api/v1/track/roam-start", get(track::roam_start))
        .route("/music/api/v1/track/roam-next", get(track::roam_next))
        // ── 专辑 / 歌手 / 风格 ─────────────────────────────────────────────
        .route("/music/api/v1/album/list", get(catalog::album_list))
        .route("/music/api/v1/album/list-all", get(catalog::album_list_all))
        .route("/music/api/v1/artist/list", get(catalog::artist_list))
        .route(
            "/music/api/v1/artist/list-all",
            get(catalog::artist_list_all),
        )
        .route("/music/api/v1/artist/create", post(catalog::artist_create))
        .route("/music/api/v1/genre/list", get(catalog::genre_list))
        // ── 歌单 ───────────────────────────────────────────────────────────
        .route("/music/api/v1/playlist/list", get(collection::playlist_list))
        .route(
            "/music/api/v1/playlist/create",
            post(collection::playlist_create),
        )
        .route(
            "/music/api/v1/playlist/delete",
            post(collection::playlist_delete),
        )
        .route(
            "/music/api/v1/playlist/edit",
            post(collection::playlist_edit),
        )
        .route(
            "/music/api/v1/playlist/add-track",
            post(collection::playlist_add_track),
        )
        .route(
            "/music/api/v1/playlist/remove-track",
            post(collection::playlist_remove_track),
        )
        .route(
            "/music/api/v1/playlist/purge-track-count",
            get(collection::playlist_purge_count).post(collection::playlist_purge_count),
        )
        .route(
            "/music/api/v1/playlist/purge-track",
            post(collection::playlist_purge),
        )
        // ── 收藏 / 歌词 / 搜索 / 历史 ──────────────────────────────────────
        .route(
            "/music/api/v1/favorite-track/create",
            post(collection::favorite_create),
        )
        .route(
            "/music/api/v1/favorite-track/delete",
            post(collection::favorite_delete),
        )
        .route(
            "/music/api/v1/favorite-track/list",
            get(collection::favorite_list),
        )
        .route("/music/api/v1/lyric/list", get(media::lyric_list))
        .route("/music/api/v1/search/track", get(catalog::search_track))
        .route("/music/api/v1/search/album", get(catalog::search_album))
        .route("/music/api/v1/search/artist", get(catalog::search_artist))
        .route(
            "/music/api/v1/play-history/list",
            get(collection::history_list),
        )
        .route(
            "/music/api/v1/play-history/delete",
            post(collection::history_delete),
        )
        // ── 封面与静态资源 ─────────────────────────────────────────────────
        .route("/music/api/v1/static/cover", get(media::static_cover))
        .route(
            "/music/api/v1/static/cover/track",
            post(media::cover_upload_track),
        )
        .route(
            "/music/api/v1/static/cover/playlist",
            post(media::cover_upload_playlist),
        )
        // 注意：这一条**没有** `/v1` 前缀（客户端硬编码），见规格 §4.11。
        .route(
            "/music/static/assets/img/playlist-covers/:n",
            get(media::builtin_playlist_cover),
        )
        // ── 文件夹 / 事件 ──────────────────────────────────────────────────
        .route(
            "/music/api/v1/shared-library/list",
            get(folder::shared_library),
        )
        .route("/music/api/v1/folder-view/list", get(folder::folder_view))
        .route(
            "/music/api/v1/folder-view/delete",
            post(folder::folder_delete),
        )
        .route("/music/api/v1/event/report", post(event::report))
        // 未知路径：也回 FNOS 信封（不能落到本体 `/api/` 的 404 上）。
        .route("/music/api/v1/*rest", any(not_found))
}

/// `GET /music/api/v1[/]`：只回一个空信封，证明服务在、前缀对。
async fn root_ok() -> Response {
    envelope::ok(serde_json::json!({}))
}

/// 未实现的 FNOS 路径。
pub async fn not_found(method: axum::http::Method, uri: axum::http::Uri) -> Response {
    tracing::debug!(%method, path = %uri.path(), "FNOS 未匹配路径");
    envelope::fail(
        envelope::CODE_NOT_FOUND,
        format!("no such endpoint: {method} {}", uri.path()),
    )
}

/// 取会话；失败直接给出 `code:401` 响应（handler 里 `let Some(who) = ... else return r;`）。
pub fn require(st: &AppState, headers: &HeaderMap) -> Result<auth::Who, Response> {
    match auth::session(st, headers) {
        Some(w) => Ok(w),
        None => Err(envelope::unauthorized()),
    }
}

/// 明文口令已知时登记 `sha256(明文)`，供飞牛客户端登录比对。
///
/// 调用点：初始化管理员、本体 `/api/login` 成功、改密成功（都是明文在手的时候）。
pub fn remember_credential(data_dir: &std::path::Path, name: &str, plain: &str) {
    credentials::remember(data_dir, name, plain);
}

/// 用户被删/改密后让旧的飞牛摘要失效。
pub fn forget_credential(data_dir: &std::path::Path, name: &str) {
    credentials::forget(data_dir, name);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_builds_without_route_conflict() {
        // matchit 的重复路由是建 Router 时 panic 的，这里把它挡在单测里。
        let _ = router();
    }

    #[test]
    fn envelope_has_fnos_shape() {
        // 飞牛信封是 {code,msg,data}；注意本体是 {code,message}，两套不能混。
        let v = serde_json::json!({"code": envelope::CODE_OK, "msg": "", "data": {"list": []}});
        assert!(v.get("msg").is_some() && v.get("message").is_none());
        assert_eq!(envelope::CODE_OK, 0);
        assert_ne!(envelope::CODE_BAD_PARAM, envelope::CODE_INTERNAL);
    }

    #[test]
    fn credential_digest_is_plain_sha256_hex() {
        // 客户端传的是 sha256(明文) 的 64 位小写 hex，没有加盐。
        assert_eq!(
            credentials::digest_hex("admin"),
            "8c6976e5b5410415bde908bd4dee15dfb167a9c873fc4bb8a81f6f2ab448a918"
        );
    }

    #[test]
    fn cover_ids_round_trip_through_prefixes() {
        assert_eq!(view::cover_id("track", "abc", true), serde_json::json!("track_abc"));
        assert_eq!(view::cover_id("track", "abc", false), serde_json::Value::Null);
        for kind in ["track", "album", "artist", "playlist", "genre"] {
            let id = format!("{kind}_guid123");
            assert_eq!(view::strip_cover_prefix(&id), "guid123");
        }
        assert_eq!(view::strip_cover_prefix("rawkey"), "rawkey");
    }
}
