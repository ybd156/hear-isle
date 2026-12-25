//! FNOS 音乐 API 兼容层（`/music/api/v1/*`，72 个端点 = 规格 45 条 + t28 增补 27 条）。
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
//! - `track` 曲目与流与转码 / `hls` 标准音质分片 / `catalog` 专辑歌手风格搜索
//! - `collection` 歌单收藏历史 / `task` 任务中心 / `media` 歌词封面
//! - `folder` 文件夹视图与共享库 / `event` 事件上报
//! - `sys` 系统与会话（`initialization/state`、`sys/config`、`sys/info`、
//!   `settings/server`、`user/{me,logout,check-password}`、`check-update`）

mod auth;
pub(crate) mod cache;
mod catalog;
mod charts;
mod collection;
mod credentials;
// 信封形状（`{code,msg,data}`）在 `/api/v1/visit/*` 这类「Go 也走 compatOK」的
// 路径上需要被 `crate::api` 复用。`api/mod.rs` 曾在本地复刻过一份信封构造，两处
// 各改各的必然漂移；已收敛到 `envelope::ok`（t51），调用方只调用、不再复刻。
// 只放开**可见性**，内部逻辑一个字没动 —— 仍然是唯一一份信封构造。
pub(crate) mod envelope;
mod event;
mod folder;
mod hls;
mod media;
pub(crate) mod sys;
mod task;
mod track;
mod view;

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{any, get, post};
use axum::Router;

use crate::state::AppState;

/// 启动预热：预先拉一次在线榜单目录，供飞牛端「在线榜单」只读歌单注入使用。
/// 后台任务，不阻塞启动；设置里关了在线榜单注入时不拉。
pub(crate) fn warm_charts(st: &Arc<AppState>) {
    if st.settings().fnos_show_online_charts {
        let _ = charts::catalog(st);
    }
}

/// 挂在主路由上的 FNOS 树。`main.rs` 通过 `compat::router()` 间接拿到它。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        // 客户端可能把 baseUrl 拼成 `…/music/api/v1/`，挂载根容忍末尾斜杠。
        .route("/music/api/v1", get(root_ok))
        .route("/music/api/v1/", get(root_ok))
        // ── 系统 / 会话（App 登录后立刻读，缺一条就被判「版本过低」）──────────
        // 顶层 `check-update` 不带 `/music`：客户端请求的是 `/api/v1/check-update`，
        // 以前落到 SPA 兜底返回 HTML（Go `compat.go:69-70` 两个前缀都注册）。
        .route("/api/v1/check-update", get(sys::check_update))
        .route("/music/api/v1/check-update", get(sys::check_update))
        // App 的原生网络层 `trim-network/0.1.x` 在**登录前**先探这条，判断这台
        // NAS 是直连还是走中继；404 会被判成「NAS 能力未知 = 过旧」，于是点删除
        // 一个业务请求都不发、直接弹「音乐应用版本过低」。
        // Go `compat.go:77-79` 在根路径注册 `GET|POST /trimcon` + `GET /trimcon/`，
        // **不带** `/music` 前缀，也不挂鉴权（登录前请求，带不了 token）。
        // axum 同一路径重复 `route()` 会 panic，所以两个方法合成一条。
        .route("/trimcon", get(sys::trimcon).post(sys::trimcon))
        .route("/trimcon/", get(sys::trimcon))
        // 未登录也能读：客户端绑定 NAS 时就先探这三条（Go `compat.go:80-83`）。
        .route(
            "/music/api/v1/initialization/state",
            get(sys::init_state),
        )
        .route("/music/api/v1/sys/config", get(sys::sys_config))
        .route("/music/api/v1/sys/info", get(sys::sys_info))
        .route("/music/api/v1/settings/server", get(sys::settings_server))
        .route("/music/api/v1/user/logout", post(sys::logout))
        .route("/music/api/v1/user/me", get(sys::me))
        .route("/music/api/v1/user/check-password", post(sys::check_password))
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
        // Go 只有 `transcode` / `heartbeat` / `quit` / `hls` 四条
        // （`tingyu/compat.go:160-163`）。早期 Rust 版自造的 `/transcode/create`
        // 与 `/transcode/stream` 没有客户端会走，已删除（t36 对齐）。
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
        .route(
            "/music/api/v1/track/roam-previous",
            get(track::roam_previous),
        )
        .route("/music/api/v1/track/audio-info", get(track::audio_info))
        // `track/delete` 等 10 条**管理端点**不在这条主链上，统一挂在
        // `admin_router()` 里（Go `compat.go:102/147-152/154-155/170-171`
        // 都走 `compatAdmin`）。axum 同路径重复 `route()` 会 panic，
        // 所以每一条只允许出现在那一处。
        // 标准音质：`preset.m3u8` + fMP4 分片，按需起 ffmpeg 切。
        .route(
            "/music/api/v1/track/hls/:guid/:file",
            get(hls::hls),
        )
        // ── 专辑 / 歌手 / 风格 ─────────────────────────────────────────────
        .route("/music/api/v1/album/list", get(catalog::album_list))
        .route("/music/api/v1/album/list-all", get(catalog::album_list_all))
        .route("/music/api/v1/album/detail", get(catalog::album_detail))
        .route(
            "/music/api/v1/album/artist-detail/list",
            get(catalog::album_artist_list),
        )
        .route("/music/api/v1/artist/list", get(catalog::artist_list))
        .route(
            "/music/api/v1/artist/list-all",
            get(catalog::artist_list_all),
        )
        .route("/music/api/v1/artist/detail", get(catalog::artist_detail))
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
        .route(
            "/music/api/v1/playlist/detail",
            get(collection::playlist_detail),
        )
        .route(
            "/music/api/v1/playlist/batch-detail",
            get(collection::playlist_batch),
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
        .route("/music/api/v1/search/playlist", get(catalog::search_playlist))
        .route("/music/api/v1/search/suggest", get(catalog::search_suggest))
        // `search/index/rebuild` 也是管理端点，见 `admin_router()`。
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
        .route(
            "/music/api/v1/shared-library/detail",
            get(folder::shared_library_detail),
        )
        // 共享库的 create/edit/delete/scan/scan-all 都是管理端点，
        // 见 `admin_router()`。
        .route("/music/api/v1/folder-view/list", get(folder::folder_view))
        // 文件夹删除/恢复（动磁盘）同样是管理端点，见 `admin_router()`。
        .route(
            "/music/api/v1/folder-view/playable-tracks",
            post(folder::folder_playable),
        )
        .route(
            "/music/api/v1/folder-view/add-to-playlist",
            post(folder::folder_add_to_playlist),
        )
        // ── 任务中心 ──────────────────────────────────────────────────────
        .route("/music/api/v1/task/list", get(task::task_list))
        // `task/cancel`（Go 原名，`compat.go:153`）与 `task/ack`（Rust 早期
        // 起的名字）是**同一个 handler**：Go 的路由表里只有 `task/cancel`，
        // 但 App 端历史版本发过 `ack`，两个都留着不吃亏 —— 同一 handler、
        // 同一鉴权级别（`compatAuth`，不要求管理员），语义也不会分叉。
        // 只要求登录，**不要**管理员：普通账号取消自己的任务是被允许的。
        .route("/music/api/v1/task/cancel", post(task::task_ack))
        .route("/music/api/v1/task/ack", post(task::task_ack))
        // `task/retry` 是管理端点，见 `admin_router()`。
        // ── app-center：目录浏览器 ────────────────────────────────────────
        .route(
            "/music/api/v1/app-center/authed-dir/list",
            get(sys::authed_dirs),
        )
        .route(
            "/music/api/v1/app-center/authed-dir/sub/list",
            get(sys::authed_sub_dirs),
        )
        .route("/music/api/v1/event/report", post(event::report))
        // 未知路径：也回 FNOS 信封（不能落到本体 `/api/` 的 404 上）。
        .route("/music/api/v1/*rest", any(not_found))
        // 管理端点子树：唯一一处权限门禁（Go `compatAdmin` 的等价物）。
        .merge(admin_router())
        // `?token=` 通道：Go `compatTokenUser` 在**所有** compatAuth 路由上都认
        // query token（`compat.go:241-245`），而需要它的恰是 `track/stream`、
        // hls 分段、封面这些不取 `Query` 的 handler。中间件统一搬进 header，
        // 一处生效，不用逐 handler 传参。
        .layer(axum::middleware::from_fn(auth::token_query_bridge))
}

/// FNOS 的管理端点子树 —— Go `a.compatAdmin(...)` 注册的那 10 条
/// （`compat.go:102/147-152/154-155/170-171`）。
///
/// 单独一棵子树，为的是**清单可核对**：这张表就是 Go 路由表的投影，逐条对着
/// `compat.go` 抄，审查时看路径就知道该不该带 admin，也方便和 Go 的
/// `compat.go:212-217` 那段注释对照（Go 明说这些端点以前只过 `compatAuth`，
/// 等于任何能登录的账号都能删库）。
///
/// 门禁本身不在中间件里，而在 handler 第一行调 `require_admin()` —— 原因写在
/// `require_admin` 的注释里：`Router::<S>::layer(from_fn(...))` 的内层 service
/// 状态是 `()`，`State<Arc<AppState>>` 提取器在那里不成立，所以守卫必须和
/// 「已经拿到 `State` 的 handler」同处一地。
fn admin_router() -> Router<Arc<AppState>> {
    Router::new()
        // Go `compat.go:102`
        .route("/music/api/v1/track/delete", post(track::track_delete))
        // Go `compat.go:147-149`
        .route(
            "/music/api/v1/shared-library/create",
            post(folder::shared_library_create),
        )
        .route(
            "/music/api/v1/shared-library/edit",
            post(folder::shared_library_edit),
        )
        .route(
            "/music/api/v1/shared-library/delete",
            post(folder::shared_library_delete),
        )
        // Go `compat.go:151-152`（两条都指向 `compatScan`）
        .route(
            "/music/api/v1/shared-library/scan",
            post(folder::shared_library_scan),
        )
        .route(
            "/music/api/v1/shared-library/scan-all",
            post(folder::shared_library_scan_all),
        )
        // Go `compat.go:154`
        .route("/music/api/v1/task/retry", post(task::task_retry))
        // Go `compat.go:155`
        .route(
            "/music/api/v1/search/index/rebuild",
            post(task::rebuild_index),
        )
        // Go `compat.go:170-171`
        .route(
            "/music/api/v1/folder-view/delete",
            post(folder::folder_delete),
        )
        .route(
            "/music/api/v1/folder-view/recover",
            post(folder::folder_recover),
        )
}

/// 带总闸的 FNOS 树：关闭兼容层时整棵 FNOS 路由统一回
/// `{code:404,msg:"compat disabled"}` —— 包括不需要登录的 `/trimcon`、
/// `check-update`、`initialization/state`、`sys/config`、`sys/info`、
/// `user/logout` 与 `root_ok`，不再出现「一部分 404、一部分 401」的分叉。
/// 只包 FNOS 树，Subsonic 不受影响。
///
/// 用 `from_fn_with_state` 而不是 `from_fn`：axum 0.7 的 `from_fn` 状态是 `()`，
/// 拿不到 `Arc<AppState>`；这里由调用方（`compat::router(state)`）把 state 传进来。
pub fn router_with_gate(state: Arc<AppState>) -> Router<Arc<AppState>> {
    router().route_layer(axum::middleware::from_fn_with_state(state, compat_gate))
}

/// FNOS 兼容层总闸：每个已匹配的 FNOS 路由先过这里。
async fn compat_gate(
    State(st): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !st.fnos_compat() {
        return envelope::fail(envelope::CODE_NOT_FOUND, "compat disabled");
    }
    next.run(req).await
}

/// 管理端点门禁 —— Go `compatAdmin`（`compat.go:218-227`）的等价物。
///
/// 用法与 `require` 一模一样（`let Ok(who) = require_admin(&st, &headers) else { return ... }`），
/// 只是多一层管理员判定：
///
/// * 没登录 → **真 HTTP 401** + `未登录或登录已过期`（Go `compat.go:203`；先 401
///   后 403 的次序照抄 `compatAdmin` = `compatAuth` + 套层，客户端拿到 401 会去
///   重新登录；拿到 403 会以为权限不够、永远重试同一条）；
/// * 登录了但不是管理员 → **真 HTTP 403** + `{code:403,msg:"需要管理员权限"}`。
///
/// 为什么不是 `middleware::from_fn`：`Router::<S>::layer` 包住的内层 service
/// 状态是 `()`，`State<Arc<AppState>>` 在那里无法提取（axum 0.7 的
/// `FromFn<_, (), Route, _>` 不是 `Service`）。改用 `from_fn_with_state` 得在
/// 建路由时就拿到 state 实例，而 `router()` 是**只描述路由、不带 state** 的
/// （state 由外层 `with_state` 注入）。所以门禁放在 handler 第一行——它本来
/// 就紧挨着 `require()`，删掉一次调用换一次调用，成本为零。
pub fn require_admin(st: &AppState, headers: &HeaderMap) -> Result<auth::Who, Response> {
    match require(st, headers) {
        // 401 语义完全交给 `require`，两条路径不可能分叉。
        Err(resp) => Err(resp),
        Ok(who) if who.admin => Ok(who),
        Ok(who) => {
            tracing::info!(user = %who.user, "FNOS 管理端点拒绝非管理员");
            // Go `compat.go:222`：HTTP 403 + `{code:403,msg:"需要管理员权限"}`。
            Err(envelope::forbidden_admin())
        }
    }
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

/// 取会话；失败直接给出**真 HTTP 401** 响应（handler 里
/// `let Some(who) = ... else return r;`）。鉴权失败是「业务失败恒 200」的唯一例外
/// （与 403 同族），文案与状态码照抄 Go `compat.go:203`。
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

    // ── axum 层：直接打 Router（`oneshot`），覆盖 t28 新挂的 27 条端点 ──────
    //
    // 这里不手调 handler：中间件、Query/Body 提取、路由占位符全走真实链路，
    // 否则「路由没挂上」「占位符写错」「提取器签名不匹配」这三类错测不出来
    // （`router_builds_without_route_conflict` 只能挡重复路由）。
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    fn tmp_cfg(tag: &str) -> crate::config::Config {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-fnos-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir;
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        cfg
    }

    struct H {
        app: axum::Router,
        st: Arc<crate::state::AppState>,
        dir: std::path::PathBuf,
        cookie: String,
    }

    async fn harness(tag: &str) -> H {
        let cfg = tmp_cfg(tag);
        let dir = cfg.data_dir.clone();
        let st = Arc::new(crate::state::AppState::boot(cfg).await.expect("boot 应成功"));
        // 直接塞会话：登录链路在 sys.rs 的测试里已覆盖，这里只关心端点本身。
        let token = crate::util::random_hex(16);
        st.put_token(&token, "admin", 0);
        let cookie = format!("music-token={token}");
        H {
            app: router_with_gate(st.clone()).with_state(st.clone()),
            st,
            dir,
            cookie,
        }
    }

    impl H {
        /// 原始响应：**不**断言 HTTP 200，返回 (状态码, 信封)。
        ///
        /// 管理端点现在会有真 403（Go `compat.go:222`），所以校验权限的测试
        /// 必须能读到非 200 的状态码，不能走 `call()` 的 200 断言。
        async fn call_raw(
            &self,
            method: Method,
            uri: &str,
            auth: Option<&str>,
            body: Option<&str>,
        ) -> (StatusCode, serde_json::Value) {
            let mut b = Request::builder().method(method).uri(uri);
            if let Some(cookie) = auth {
                b = b.header("Cookie", cookie);
            }
            let req = match body {
                Some(t) => b
                    .header("Content-Type", "application/json")
                    .body(Body::from(t.to_string()))
                    .expect("造请求"),
                None => b.body(Body::empty()).expect("造请求"),
            };
            let resp = self.app.clone().oneshot(req).await.expect("router 应可用");
            let status = resp.status();
            let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
            )
        }
        async fn call(
            &self,
            method: Method,
            uri: &str,
            auth: bool,
            body: Option<&str>,
        ) -> serde_json::Value {
            let cookie = if auth { Some(self.cookie.as_str()) } else { None };
            let (status, v) = self.call_raw(method, uri, cookie, body).await;
            // FNOS 的红线：业务失败默认是 HTTP 200，错误码在信封里。
            // 鉴权失败是唯一例外（401/403 真状态码），要断那些请用 `call_raw`。
            assert_eq!(status, StatusCode::OK, "{uri} 必须是 HTTP 200");
            v
        }

        /// 带任意请求头的原始请求（验 Bearer / 混合凭据时用）。
        async fn call_hdrs(
            &self,
            method: Method,
            uri: &str,
            headers: &[(&str, &str)],
            body: Option<&str>,
        ) -> (StatusCode, serde_json::Value) {
            let mut b = Request::builder().method(method).uri(uri);
            for (k, v) in headers {
                b = b.header(*k, *v);
            }
            let req = match body {
                Some(t) => b
                    .header("Content-Type", "application/json")
                    .body(Body::from(t.to_string()))
                    .expect("造请求"),
                None => b.body(Body::empty()).expect("造请求"),
            };
            let resp = self.app.clone().oneshot(req).await.expect("router 应可用");
            let status = resp.status();
            let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
            )
        }
        async fn get(&self, uri: &str) -> serde_json::Value {
            self.call(Method::GET, uri, true, None).await
        }
        async fn post(&self, uri: &str, body: &str) -> serde_json::Value {
            self.call(Method::POST, uri, true, Some(body)).await
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn code(v: &serde_json::Value) -> i64 {
        v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1)
    }
    fn msg(v: &serde_json::Value) -> &str {
        v.get("msg").and_then(|m| m.as_str()).unwrap_or("")
    }
    fn data(v: &serde_json::Value) -> &serde_json::Value {
        v.get("data").unwrap_or(&serde_json::Value::Null)
    }

    #[tokio::test]
    async fn every_new_route_answers_code_401_without_token() {
        let h = harness("auth401").await;
        let gets = [
            "/music/api/v1/track/audio-info?guid=deadbeef",
            "/music/api/v1/track/roam-previous?roamId=",
            "/music/api/v1/track/hls/deadbeef/preset.m3u8",
            "/music/api/v1/album/detail?guid=deadbeef",
            "/music/api/v1/artist/detail?guid=deadbeef",
            "/music/api/v1/album/artist-detail/list?artistGUID=deadbeef",
            "/music/api/v1/playlist/detail?guid=deadbeef",
            "/music/api/v1/playlist/batch-detail?guids=deadbeef",
            "/music/api/v1/search/suggest?q=a",
            "/music/api/v1/search/playlist?q=a",
            "/music/api/v1/task/list",
            "/music/api/v1/shared-library/list",
            "/music/api/v1/shared-library/detail?guid=deadbeef",
            "/music/api/v1/app-center/authed-dir/list",
            "/music/api/v1/app-center/authed-dir/sub/list?parent=a",
        ];
        let posts = [
            "/music/api/v1/track/delete",
            "/music/api/v1/search/index/rebuild",
            "/music/api/v1/task/ack",
            "/music/api/v1/task/retry",
            "/music/api/v1/shared-library/create",
            "/music/api/v1/shared-library/edit",
            "/music/api/v1/shared-library/delete",
            "/music/api/v1/shared-library/scan",
            "/music/api/v1/shared-library/scan-all",
            "/music/api/v1/folder-view/playable-tracks",
            "/music/api/v1/folder-view/add-to-playlist",
            "/music/api/v1/folder-view/recover",
        ];
        assert_eq!(gets.len() + posts.len(), 27, "t28 端点数量应为 27");
        for uri in gets {
            // 未登录现在是**真 HTTP 401**（Go `compat.go:203`），不能再走 `call()`
            // 的 200 断言。
            let (status, v) = h.call_raw(Method::GET, uri, None, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} 必须是真 401: {v}");
            assert_eq!(code(&v), envelope::CODE_UNAUTHORIZED, "{uri} 少了 401");
            assert_eq!(msg(&v), "未登录或登录已过期", "{uri} 文案: {v}");
        }
        for uri in posts {
            let (status, v) = h.call_raw(Method::POST, uri, None, Some("{}")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} 必须是真 401: {v}");
            assert_eq!(code(&v), envelope::CODE_UNAUTHORIZED, "{uri} 少了 401");
            assert_eq!(msg(&v), "未登录或登录已过期", "{uri} 文案: {v}");
        }
    }

    /// 三条凭据通道：Cookie / `Authorization: Bearer` / `?token=`，顺序与回落照
    /// Go `compatTokenUser`（`compat.go:229-247`）。
    #[tokio::test]
    async fn bearer_and_query_token_channels_match_go() {
        let h = harness("tokchannels").await;
        let token = h
            .cookie
            .trim_start_matches("music-token=")
            .to_string();
        let bearer = format!("Bearer {token}");

        // ① `Authorization: Bearer`（Go `compat.go:236-240`）。
        let (status, v) = h
            .call_hdrs(
                Method::GET,
                "/music/api/v1/user/me",
                &[("Authorization", bearer.as_str())],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "Bearer 应打通: {v}");
        assert_eq!(code(&v), 0, "Bearer: {v}");

        // ② `?token=`（Go `compat.go:241-245`）：App 的 `<audio src="…?token=">` 走这条。
        let uri = format!("/music/api/v1/user/me?token={token}");
        let (status, v) = h.call_hdrs(Method::GET, &uri, &[], None).await;
        assert_eq!(status, StatusCode::OK, "?token= 应打通: {v}");
        assert_eq!(code(&v), 0, "?token=: {v}");

        // ③ cookie 里是过期 token、Bearer 是新的：Go 逐个来源试，必须回落成功。
        let mixed = [
            ("Cookie", "music-token=deadbeefdeadbeef"),
            ("Authorization", bearer.as_str()),
        ];
        let (status, v) = h
            .call_hdrs(Method::GET, "/music/api/v1/user/me", &mixed, None)
            .await;
        assert_eq!(status, StatusCode::OK, "cookie 失效时须回落到 Bearer: {v}");
        assert_eq!(code(&v), 0, "回落: {v}");

        // ④ 流媒体端点最需要 query token —— 它拿不到 `Query` 提取器，靠中间件搬 header。
        let stream = format!("/music/api/v1/track/stream?guid=deadbeef&token={token}");
        let (status, v) = h.call_hdrs(Method::GET, &stream, &[], None).await;
        assert_ne!(
            code(&v),
            envelope::CODE_UNAUTHORIZED,
            "stream 不该再 401: {v}"
        );
        assert_eq!(status, StatusCode::OK, "stream 的业务失败仍是 200: {v}");

        // ⑤ 错 token 仍然是真 401 + Go 文案。
        let (status, v) = h
            .call_hdrs(
                Method::GET,
                "/music/api/v1/user/me?token=deadbeef",
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "错 token 必须真 401: {v}");
        assert_eq!(msg(&v), "未登录或登录已过期", "文案: {v}");
    }

    #[tokio::test]
    async fn admin_endpoints_answer_403_to_plain_users_and_pass_for_admins() {
        let h = harness("admin403").await;
        // 造一个普通账号（admin=false）。走 db 直写而不是 `/api/users`：
        // 原生用户 API 有它自己的测试，这里只关心 FNOS 门禁怎么判 `Who::admin`。
        h.st.db.put_user(tingyu_core::User {
            name: "bob".to_string(),
            salt: String::new(),
            hash: String::new(),
            enc: String::new(),
            weak_password: false,
            admin: false,
            created_at: crate::util::now_unix(),
            perms: Vec::new(),
        });
        let bob_token = crate::util::random_hex(16);
        h.st.put_token(&bob_token, "bob", 0);
        let bob = format!("music-token={bob_token}");

        // ① 没登录：**真 HTTP 401** + Go 原文案（`compat.go:203`）。
        let (status, v) = h
            .call_raw(Method::POST, "/music/api/v1/track/delete", None, Some("{}"))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "无 token 必须是 401，不是 403");
        assert_eq!(code(&v), envelope::CODE_UNAUTHORIZED, "无 token: {v}");
        assert_eq!(msg(&v), "未登录或登录已过期", "无 token 文案: {v}");

        // ② 普通用户打管理端点：**真 HTTP 403** + Go 原文文案（`compat.go:222`）。
        //    这十条就是 `admin_router()` 的全量清单，少一条这里就会红。
        let admin_only = [
            "/music/api/v1/track/delete",
            "/music/api/v1/shared-library/create",
            "/music/api/v1/shared-library/edit",
            "/music/api/v1/shared-library/delete",
            "/music/api/v1/shared-library/scan",
            "/music/api/v1/shared-library/scan-all",
            "/music/api/v1/task/retry",
            "/music/api/v1/search/index/rebuild",
            "/music/api/v1/folder-view/delete",
            "/music/api/v1/folder-view/recover",
        ];
        assert_eq!(admin_only.len(), 10, "Go compatAdmin 一共 10 条");
        for uri in admin_only {
            let (status, v) = h
                .call_raw(Method::POST, uri, Some(&bob), Some("{}"))
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} 必须是真 HTTP 403: {v}");
            assert_eq!(code(&v), 403, "{uri} 的 code 必须是 403: {v}");
            assert_eq!(msg(&v), "需要管理员权限", "{uri} 的文案: {v}");
        }

        // ③ 普通用户取消自己的任务：Go `compat.go:153` 用的是 `compatAuth`，
        //    被 403 拦掉就是回归。`task/cancel` 与 `task/ack` 同一 handler，
        //    行为必须一致。
        let (s_cancel, v_cancel) = h
            .call_raw(
                Method::POST,
                "/music/api/v1/task/cancel",
                Some(&bob),
                Some("{}"),
            )
            .await;
        assert_eq!(s_cancel, StatusCode::OK, "task/cancel 不该被管理员门禁拦");
        assert_eq!(code(&v_cancel), 0, "普通账号取消任务应成功: {v_cancel}");
        let (s_ack, v_ack) = h
            .call_raw(
                Method::POST,
                "/music/api/v1/task/ack",
                Some(&bob),
                Some("{}"),
            )
            .await;
        assert_eq!(s_ack, StatusCode::OK);
        assert_eq!(code(&v_ack), code(&v_cancel), "cancel 与 ack 必须同一行为");

        // ④ admin 过门禁：不再是 403（业务码另说，比如 create 空路径是 100001）。
        for uri in [
            "/music/api/v1/shared-library/create",
            "/music/api/v1/search/index/rebuild",
            // Go `compat.go:151` 的扫描：admin 必须放行。
            "/music/api/v1/shared-library/scan",
        ] {
            let (status, v) = h
                .call_raw(Method::POST, uri, Some(&h.cookie), Some("{}"))
                .await;
            assert_eq!(status, StatusCode::OK, "admin 打 {uri} 不该 403: {v}");
            assert_ne!(code(&v), 403, "admin 打 {uri} 的 code 不该是 403: {v}");
        }
    }

    #[tokio::test]
    async fn audio_info_reports_missing_track_and_bad_param() {
        let h = harness("audioinfo").await;
        let v = h.get("/music/api/v1/track/audio-info?guid=deadbeef").await;
        assert_eq!(code(&v), envelope::CODE_NOT_FOUND);
        assert!(msg(&v).contains("曲目不存在"), "文案: {v}");

        // 缺 guid 也是 404「曲目不存在」：Go `compat.go:1122` 用
        // `a.db.Track("")` 查，查不到就同一条文案（不是 400），照抄。
        let v = h.get("/music/api/v1/track/audio-info").await;
        assert_eq!(code(&v), envelope::CODE_NOT_FOUND);
        assert!(msg(&v).contains("曲目不存在"), "文案: {v}");
    }

    #[tokio::test]
    async fn playlist_and_library_lookup_use_404_for_unknown_ids() {
        let h = harness("lookup").await;
        for uri in [
            "/music/api/v1/playlist/detail?guid=deadbeef",
            "/music/api/v1/shared-library/detail?guid=deadbeef",
            "/music/api/v1/album/detail?guid=deadbeef",
            "/music/api/v1/artist/detail?guid=deadbeef",
        ] {
            let v = h.get(uri).await;
            assert_eq!(code(&v), envelope::CODE_NOT_FOUND, "{uri} 应 404: {v}");
        }
    }

    #[tokio::test]
    async fn task_list_returns_fnos_paged_shape() {
        let h = harness("tasks").await;
        let v = h.get("/music/api/v1/task/list").await;
        assert_eq!(code(&v), envelope::CODE_OK);
        assert_eq!(msg(&v), "ok");
        // Go `compat.go:783` 只回 `{"list": [...]}`，没有 total / page / size；
        // 客户端按 list 长度自己算，多给字段反而要防它误判。
        let list = data(&v).get("list").expect("缺 list");
        assert!(list.is_array(), "{v}");
        assert_eq!(data(&v).get("total"), None, "Go 没有 total，别加: {v}");
        // 空库时 list 里至多有一条扫描任务；没有扫描过就该是空数组。
        assert!(list.as_array().map(|l| l.len() <= 1).unwrap_or(false), "{v}");
    }

    #[tokio::test]
    async fn shared_library_create_rejects_empty_path() {
        let h = harness("libcreate").await;
        let v = h
            .post("/music/api/v1/shared-library/create", r#"{"path":"  "}"#)
            .await;
        assert_eq!(code(&v), envelope::CODE_BAD_PARAM, "空路径应 400: {v}");
    }

    #[tokio::test]
    async fn add_to_playlist_requires_playlist_guid() {
        let h = harness("addpl").await;
        let v = h
            .post(
                "/music/api/v1/folder-view/add-to-playlist",
                r#"{"playlistGUID":"","trackGUIDs":[]}"#,
            )
            .await;
        assert_eq!(code(&v), envelope::CODE_BAD_PARAM, "{v}");
    }

    #[tokio::test]
    async fn playlist_detail_includes_tracks() {
        // 真实 fnOS 的 playlist/detail 返回的歌单对象带 `tracks`；飞牛音乐
        // 1.1.3 客户端直接用它渲染歌单曲目（docs/fnos.md:657）。
        let h = harness("pldetail").await;
        let created = h
            .post("/music/api/v1/playlist/create", r#"{"name":"在线歌单"}"#)
            .await;
        assert_eq!(code(&created), envelope::CODE_OK, "{created}");
        let guid = data(&created)["guid"].as_str().expect("guid").to_string();
        let added = h
            .post(
                "/music/api/v1/playlist/add-track",
                &format!(
                    r#"{{"guid":"{guid}","tracks":[{{"source":"netease","id":"12345","name":"在线曲","singer":"歌手","durationS":200}}]}}"#
                ),
            )
            .await;
        assert_eq!(code(&added), envelope::CODE_OK, "{added}");
        let v = h
            .get(&format!("/music/api/v1/playlist/detail?guid={guid}"))
            .await;
        assert_eq!(code(&v), envelope::CODE_OK, "{v}");
        let d = data(&v);
        assert_eq!(d["guid"], guid);
        assert_eq!(d["trackCount"], 1);
        let tracks = d
            .get("tracks")
            .and_then(|t| t.as_array())
            .expect("detail 必须带 tracks");
        assert_eq!(tracks.len(), 1, "{v}");
        assert_eq!(tracks[0]["title"], "在线曲");
        assert_eq!(tracks[0]["accessStatus"], 0);
        assert_eq!(tracks[0]["artists"][0]["name"], "歌手");
        // 官方 App 解析严格（参考 fnos-music-ext #175）：guid 非空、时间戳整数、
        // duration 毫秒、audioSpec 有虚拟文件名、artists 恒非空、album 字段齐全。
        let t = &tracks[0];
        assert_eq!(t["duration"], 200_000, "顶层 duration 应为毫秒: {t}");
        assert_eq!(t["audioSpec"]["duration"], 200_000, "{t}");
        assert!(t["createdAt"].as_u64().unwrap_or(0) > 0, "{t}");
        assert!(t["updatedAt"].as_u64().unwrap_or(0) > 0, "{t}");
        assert!(t["isFavorite"].is_boolean(), "{t}");
        assert!(t["isCue"].is_boolean(), "{t}");
        assert!(t["genres"].is_array(), "{t}");
        assert_eq!(t["hasLyric"], true, "{t}");
        let a = &t["artists"][0];
        assert!(!a["guid"].as_str().unwrap_or("").is_empty(), "{a}");
        assert!(a["createdAt"].as_u64().unwrap_or(0) > 0, "{a}");
        assert!(a["updatedAt"].as_u64().unwrap_or(0) > 0, "{a}");
        let al = &t["album"];
        assert!(!al["guid"].as_str().unwrap_or("").is_empty(), "{al}");
        assert!(al["createdAt"].as_u64().unwrap_or(0) > 0, "{al}");
        assert!(al["updatedAt"].as_u64().unwrap_or(0) > 0, "{al}");
        assert!(al.get("barcode").is_some(), "{al}");
        assert!(al.get("releaseDate").is_some(), "{al}");
        let spec = &t["audioSpec"];
        let path = spec["path"].as_str().unwrap_or("");
        assert!(!path.is_empty() && !path.contains('/') && path.ends_with(".flac"), "{spec}");
        assert_eq!(spec["codec"], "flac", "{spec}");
        // 时间戳是 Unix 秒（App 用 Instant.ofEpochSecond 渲染「添加日期」）；
        // 虚拟曲目的技术参数要有合理默认，信息页才不是一片「—」。
        assert!(
            (1..10_000_000_000).contains(&t["createdAt"].as_i64().unwrap_or(0)),
            "createdAt 应为秒级: {t}"
        );
        assert!(
            (1..10_000_000_000).contains(&al["createdAt"].as_i64().unwrap_or(0)),
            "album.createdAt 应为秒级: {al}"
        );
        // 在线曲目按最高音质登记：无损 FLAC 44.1kHz/16bit 999kbps（在线层取链优先无损）。
        assert_eq!(spec["bitrate"], 999_000, "{spec}");
        assert_eq!(spec["bitrateKbps"], 999, "{spec}");
        assert_eq!(spec["lossless"], true, "{spec}");
        assert_eq!(spec["isLossless"], true, "{spec}");
        assert_eq!(spec["sampleRate"], 44_100, "{spec}");
        assert_eq!(spec["channels"], 2, "{spec}");
        assert_eq!(spec["bitDepth"], 16, "{spec}");
        // 同一首曲目两次渲染 guid 稳定。
        let v2 = h
            .get(&format!("/music/api/v1/playlist/detail?guid={guid}"))
            .await;
        assert_eq!(data(&v2)["tracks"][0]["artists"][0]["guid"], a["guid"]);
        assert_eq!(data(&v2)["tracks"][0]["album"]["guid"], al["guid"]);
    }

    #[tokio::test]
    async fn online_playlist_hidden_when_setting_off() {
        let h = harness("plhide").await;
        let local = h
            .post("/music/api/v1/playlist/create", r#"{"name":"本地歌单"}"#)
            .await;
        let local_guid = data(&local)["guid"].as_str().expect("guid").to_string();
        let created = h
            .post("/music/api/v1/playlist/create", r#"{"name":"在线歌单"}"#)
            .await;
        let guid = data(&created)["guid"].as_str().expect("guid").to_string();
        // 新建且还没有封面的歌单 coverId 为 null
        assert!(data(&created)["coverId"].is_null(), "{created}");
        let added = h
            .post(
                "/music/api/v1/playlist/add-track",
                &format!(
                    r#"{{"guid":"{guid}","tracks":[{{"source":"netease","id":"12345","name":"在线曲","singer":"歌手","durationS":200}}]}}"#
                ),
            )
            .await;
        assert_eq!(code(&added), envelope::CODE_OK, "{added}");

        // 默认：两个歌单都在列表里
        let list = h.get("/music/api/v1/playlist/list?size=-1").await;
        assert_eq!(data(&list)["total"], 2, "{list}");

        // 关闭「在飞牛客户端显示在线歌单」
        let patch = serde_json::json!({"fnosShowOnlinePlaylists": false});
        let saved = h
            .st
            .ops
            .update_settings(patch.as_object().expect("object"))
            .expect("保存设置");
        assert!(!saved.fnos_show_online_playlists);

        let list = h.get("/music/api/v1/playlist/list?size=-1").await;
        let arr = data(&list)["list"].as_array().expect("list").clone();
        assert_eq!(arr.len(), 1, "{list}");
        assert_eq!(arr[0]["guid"], local_guid.as_str(), "{list}");

        let d = h
            .get(&format!("/music/api/v1/playlist/detail?guid={guid}"))
            .await;
        assert_eq!(code(&d), envelope::CODE_NOT_FOUND, "{d}");
        let b = h
            .get(&format!(
                "/music/api/v1/playlist/batch-detail?guids={guid},{local_guid}"
            ))
            .await;
        assert_eq!(
            data(&b)["list"].as_array().map(|a| a.len()),
            Some(1),
            "{b}"
        );

        // 改回开启：在线歌单恢复
        let patch = serde_json::json!({"fnosShowOnlinePlaylists": true});
        h.st.ops
            .update_settings(patch.as_object().expect("object"))
            .expect("保存设置");
        let list = h.get("/music/api/v1/playlist/list?size=-1").await;
        assert_eq!(data(&list)["total"], 2, "{list}");
    }

    /// 假在线后端：只实现 `chart`（按 source+id 返回固定榜单曲目），其余操作不可用。
    struct FakeChartBackend;

    impl crate::domain::online::OnlineBackend for FakeChartBackend {
        fn name(&self) -> &'static str {
            "fake-charts"
        }
        fn call<'a>(
            &'a self,
            op: &'a str,
            req: &'a serde_json::Value,
        ) -> crate::domain::online::BackendFuture<'a> {
            let op = op.to_string();
            let source = req
                .get("source")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let id = req
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            Box::pin(async move {
                if op != "chart" {
                    return Err("未配置".to_string());
                }
                if source != "wy" || id != "3778678" {
                    return Err("榜单不存在".to_string());
                }
                Ok(serde_json::json!({
                    "name": "热歌榜",
                    "cover": "https://p1.music.126.net/chart.jpg",
                    "items": [
                        {"source":"wy","id":"1001","name":"晴天","singer":"周杰伦","album":"叶惠美","duration":269},
                        {"source":"wy","id":"1002","name":"七里香","singer":"周杰伦","duration":299}
                    ]
                }))
            })
        }
    }

    /// 在线榜单注入：开关打开时 `playlist/list` 里出现只读歌单 `fnchart-…`，
    /// `detail` / `batch-detail` / `track/playlist-detail/list` 都把它当普通歌单解析，
    /// 曲目首次打开时登记成虚拟曲目；开关关掉后全部不可见。
    #[tokio::test]
    async fn online_charts_are_injected_as_readonly_playlists() {
        let cfg = tmp_cfg("charts-inject");
        let dir = cfg.data_dir.clone();
        let now = crate::util::now_unix();
        std::fs::write(
            dir.join("fnos-charts-cache.json"),
            serde_json::json!({
                "fetched_at": now,
                "entries": [{
                    "source": "wy",
                    "id": "3778678",
                    "name": "热歌榜",
                    "cover": "https://p1.music.126.net/chart.jpg",
                    "count": 2,
                    "updated_at": now
                }]
            })
            .to_string(),
        )
        .expect("写榜单目录缓存");
        let mut state = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        state.online.install(Arc::new(FakeChartBackend));
        let st = Arc::new(state);
        let token = crate::util::random_hex(16);
        st.put_token(&token, "admin", 0);
        let h = H {
            app: router_with_gate(st.clone()).with_state(st.clone()),
            st,
            dir,
            cookie: format!("music-token={token}"),
        };

        let list = h.get("/music/api/v1/playlist/list?size=-1").await;
        assert_eq!(code(&list), envelope::CODE_OK, "{list}");
        assert_eq!(data(&list)["total"], 1, "{list}");
        let item = &data(&list)["list"][0];
        assert_eq!(item["guid"], "fnchart-wy-3778678", "{list}");
        assert_eq!(item["name"], "热歌榜");
        assert_eq!(item["trackCount"], 2);
        assert_eq!(item["coverId"], "playlist_fnchart-wy-3778678_v2");
        assert!(item["createdAt"].as_i64().unwrap_or(0) > 0, "{item}");

        let d = h
            .get("/music/api/v1/playlist/detail?guid=fnchart-wy-3778678")
            .await;
        assert_eq!(code(&d), envelope::CODE_OK, "{d}");
        let tracks = data(&d)["tracks"].as_array().expect("tracks 数组");
        assert_eq!(tracks.len(), 2, "{d}");
        assert_eq!(tracks[0]["title"], "晴天");
        assert_eq!(tracks[0]["artists"][0]["name"], "周杰伦");
        assert_eq!(tracks[0]["audioSpec"]["format"], "flac");
        let first_guid = tracks[0]["guid"].as_str().expect("guid").to_string();

        let pl = h
            .get("/music/api/v1/track/playlist-detail/list?playlistGUID=fnchart-wy-3778678&page=1&size=-1")
            .await;
        assert_eq!(code(&pl), envelope::CODE_OK, "{pl}");
        assert_eq!(data(&pl)["total"], 2, "{pl}");
        assert_eq!(data(&pl)["list"][0]["guid"], first_guid.as_str(), "{pl}");

        let b = h
            .get("/music/api/v1/playlist/batch-detail?guids=fnchart-wy-3778678")
            .await;
        assert_eq!(code(&b), envelope::CODE_OK, "{b}");
        let bl = data(&b)["list"].as_array().expect("list 数组");
        assert_eq!(bl.len(), 1, "{b}");
        assert_eq!(bl[0]["guid"], "fnchart-wy-3778678");
        assert_eq!(bl[0]["trackCount"], 2);

        // 关掉开关：榜单歌单从列表里消失，detail 回 404，batch 不含它。
        h.st.ops
            .update_settings(
                serde_json::json!({"fnosShowOnlineCharts": false})
                    .as_object()
                    .expect("object"),
            )
            .expect("保存设置");
        let list = h.get("/music/api/v1/playlist/list?size=-1").await;
        assert_eq!(data(&list)["total"], 0, "{list}");
        let d = h
            .get("/music/api/v1/playlist/detail?guid=fnchart-wy-3778678")
            .await;
        assert_eq!(code(&d), envelope::CODE_NOT_FOUND, "{d}");
        let b = h
            .get("/music/api/v1/playlist/batch-detail?guids=fnchart-wy-3778678")
            .await;
        assert_eq!(
            data(&b)["list"].as_array().map(|a| a.len()),
            Some(0),
            "{b}"
        );
    }

    #[tokio::test]
    async fn search_suggest_has_singular_keys() {
        let h = harness("suggest").await;
        let v = h.get("/music/api/v1/search/suggest?q=love").await;
        assert_eq!(code(&v), envelope::CODE_OK);
        for key in ["track", "album", "artist", "playlist"] {
            assert!(
                data(&v).get(key).map(|x| x.is_array()).unwrap_or(false),
                "缺 {key} 数组: {v}"
            );
        }
    }

    #[tokio::test]
    async fn authed_sub_dir_needs_a_library_root() {
        // 没配曲库根时：明确回 404「没有配置曲库目录」，而不是空列表 ——
        // 客户端据此区分「目录为空」和「还没授权音乐应用」。
        let h = harness("authedsub").await;
        // 启动时会把 data/downloads 自动纳入曲库根；这里清掉根，模拟「一个根都没配」。
        for r in h.st.db.roots() {
            h.st.db.remove_root(&r);
        }
        assert!(h.st.ops.roots().is_empty(), "测试环境不该带根");
        let v = h
            .get("/music/api/v1/app-center/authed-dir/sub/list?parent=/vol1/1000/music")
            .await;
        assert_eq!(code(&v), envelope::CODE_NOT_FOUND, "{v}");
    }

    #[tokio::test]
    async fn trimcon_answers_before_login_on_all_three_registrations() {
        // trim-network 在登录前探 `/trimcon`：不带 Cookie 也必须命中 FNOS 信封
        // （既不能 401，也不能落到 SPA 的 `/*path` 兜底变 404/HTML）。
        let h = harness("trimcon").await;
        let cases = [
            (Method::GET, "/trimcon"),
            (Method::GET, "/trimcon/"),
            (Method::POST, "/trimcon"),
        ];
        for (method, uri) in cases {
            let v = h.call(method.clone(), uri, false, None).await;
            assert_eq!(code(&v), envelope::CODE_OK, "{method} {uri} 应成功: {v}");
            let d = data(&v);
            assert_eq!(d.get("mode"), Some(&serde_json::json!("direct")), "{uri}: {v}");
            assert_eq!(
                d.get("connectMode"),
                Some(&serde_json::json!("direct")),
                "{uri}: {v}"
            );
            assert_eq!(d.get("relay"), Some(&serde_json::json!(false)), "{uri}: {v}");
            assert_eq!(
                d.get("connected"),
                Some(&serde_json::json!(true)),
                "{uri}: {v}"
            );
            // 版本块 / 能力块 / nasOAuth 缺一个就回到「未知 = 过旧」分支。
            assert!(
                d.get("capabilities").is_some_and(|x| x.is_object()),
                "{uri}: {v}"
            );
            assert!(
                d.get("nasOAuth").is_some_and(|x| x.is_object()),
                "{uri}: {v}"
            );
            assert!(d.get("serverVersion").is_some(), "{uri}: {v}");
        }
    }

    #[tokio::test]
    async fn transcode_answers_go_contract_without_a_session() {
        // Go 契约（`tingyu/compat.go:2210-2418`）：body 非法 → 400「请求体不是合法 JSON」；
        // 曲目不存在 → 404「曲目不存在」；心跳/quit **没有会话也回 code 0 + {ok:true}。
        let h = harness("transcode").await;

        let bad = h
            .post("/music/api/v1/track/transcode", "{oops")
            .await;
        assert_eq!(code(&bad), envelope::CODE_BAD_PARAM, "{bad}");
        assert_eq!(msg(&bad), "请求体不是合法 JSON");

        let miss = h
            .post("/music/api/v1/track/transcode", r#"{"guid":"nope"}"#)
            .await;
        assert_eq!(code(&miss), envelope::CODE_NOT_FOUND, "{miss}");
        assert_eq!(msg(&miss), "曲目不存在");

        for path in [
            "/music/api/v1/track/transcode/heartbeat",
            "/music/api/v1/track/transcode/quit",
        ] {
            let v = h.post(path, r#"{"guid":"nope","timestamp":1}"#).await;
            assert_eq!(code(&v), envelope::CODE_OK, "{path} 应放行: {v}");
            assert_eq!(
                data(&v).get("ok"),
                Some(&serde_json::json!(true)),
                "{path}: {v}"
            );
            // 早期 Rust 版的 `{renewed}` / `{released}` 形状已被 Go 的 `{ok:true}` 取代。
            assert!(data(&v).get("renewed").is_none(), "{path}: {v}");
            assert!(data(&v).get("released").is_none(), "{path}: {v}");
        }
    }

    #[tokio::test]
    async fn hls_only_serves_a_live_session_like_go() {
        // Go `compat.go:2327-2380`：HLS 只认**已在跑**的会话，没会话就回 404
        // 「转码会话不存在，请重新请求 transcode」。早期 Rust 版是「按需自建」，
        // 结果 quit 之后的请求又会悄悄起一份 ffmpeg —— 与 Go 的 404 正好相反。
        let h = harness("hls-no-session").await;
        let (status, v) = h
            .call_raw(
                Method::GET,
                "/music/api/v1/track/hls/nosuchguid/preset.m3u8",
                Some(&h.cookie),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(code(&v), envelope::CODE_NOT_FOUND, "{v}");
        assert_eq!(msg(&v), "转码会话不存在，请重新请求 transcode");

        // 文件名里带 `..` 一律 400（Go 的「文件名非法」）。
        let (_, bad) = h
            .call_raw(
                Method::GET,
                "/music/api/v1/track/hls/nosuchguid/seg..m4s",
                Some(&h.cookie),
                None,
            )
            .await;
        assert_eq!(code(&bad), envelope::CODE_BAD_PARAM, "{bad}");
        assert_eq!(msg(&bad), "文件名非法");
    }

    #[tokio::test]
    async fn transcode_opts_follow_go_normalization() {
        // Go `compat.go:2232-2259`：只有明确 opus 才用 opus；码率缺省取设置（192k）
        // 并夹进 64..320；有损源不许把码率抬到源码率以上；声道只认 1/2。
        let h = harness("transcode-opts").await;
        let mut t = tingyu_core::Track::default();
        t.bitrate = 128;
        t.format = "mp3".to_string();
        let want320 = serde_json::json!({"output": {"codec": "FLAC", "bitrate": 320, "channel": 6}});
        let o = track::transcode_opts(&h.st, &t, &want320);
        assert_eq!(o.codec, "aac", "非 opus 一律回落 aac");
        assert_eq!(o.bitrate, 128, "128k 有损源不许虚标成 320k");
        assert_eq!(o.channel, 2, "非法声道回落 2");

        t.bitrate = 900;
        t.format = "flac".to_string();
        let opus = serde_json::json!({"output": {"codec": "opus", "bitrate": 500, "channel": 1}});
        let o = track::transcode_opts(&h.st, &t, &opus);
        assert_eq!(o.codec, "opus");
        assert_eq!(o.bitrate, 320, "超出上限夹到 320");
        assert_eq!(o.channel, 1, "单声道保留");

        let none = serde_json::json!({});
        let o = track::transcode_opts(&h.st, &t, &none);
        assert_eq!(o.codec, "aac");
        assert_eq!(o.bitrate, 192, "缺省取设置里的 192k");
        assert_eq!(o.channel, 2);
    }

    /// 飞牛兼容模式（设置页 `fnosCompat` / `-no-compat`）关闭时，整棵 FNOS 树
    /// 统一回 `{code:404,msg:"compat disabled"}`，连匿名可达的 `/trimcon`、
    /// `check-update`、`initialization/state`、`root_ok` 也不例外 —— 不会出现
    /// 「一部分 404、一部分 401」的分叉。
    #[tokio::test]
    async fn fnos_compat_disabled_returns_code_404_everywhere() {
        let mut cfg = tmp_cfg("compat-off");
        cfg.fnos_compat = false;
        let dir = cfg.data_dir.clone();
        let st = Arc::new(crate::state::AppState::boot(cfg).await.expect("boot 应成功"));
        let token = crate::util::random_hex(16);
        st.put_token(&token, "admin", 0);
        let cookie = format!("music-token={token}");
        let app: axum::Router = router_with_gate(st.clone()).with_state(st.clone());
        let paths = [
            "/trimcon",
            "/music/api/v1",
            "/music/api/v1/",
            "/api/v1/check-update",
            "/music/api/v1/check-update",
            "/music/api/v1/initialization/state",
            "/music/api/v1/sys/config",
            "/music/api/v1/sys/info",
            "/music/api/v1/user/logout",
            "/music/api/v1/track/list",
            "/music/api/v1/playlist/all",
        ];
        for p in paths {
            let req = Request::builder()
                .method(Method::GET)
                .uri(p)
                .header("Cookie", &cookie)
                .body(Body::empty())
                .expect("造请求");
            let resp = app.clone().oneshot(req).await.expect("router 应可用");
            let status = resp.status();
            let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
            assert_eq!(status, StatusCode::OK, "{p} 关闭后仍是 HTTP 200 信封");
            assert_eq!(code(&v), 404, "{p} 应回 code 404，实际 {v}");
            assert_eq!(msg(&v), "compat disabled", "{p} msg 不对：{v}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 设置页保存 `fnosCompat=false` → `ops.update_settings` 落库 → `apply_settings`
    /// 即时生效（无需重启）；再打开立即恢复。同时验证主 API `get_settings`
    /// 回读的是同一个键。
    #[tokio::test]
    async fn fnos_compat_toggle_persists_and_takes_effect_immediately() {
        let h = harness("compat-toggle").await;
        assert!(h.st.fnos_compat(), "默认开启");
        assert_eq!(code(&h.get("/music/api/v1/sys/config").await), 0, "开启时 sys/config 正常");

        let mut body = serde_json::Map::new();
        body.insert("fnosCompat".into(), serde_json::json!(false));
        let saved = h.st.ops.update_settings(&body).expect("保存 fnosCompat 应成功");
        assert!(!saved.fnos_compat);
        h.st.apply_settings(&saved);
        assert!(!h.st.fnos_compat(), "apply_settings 后即时生效");
        assert!(!h.st.settings().fnos_compat, "落库后的 settings 回读为 false");

        let v = h.get("/music/api/v1/sys/config").await;
        assert_eq!(code(&v), 404, "关闭后 sys/config 回 code 404：{v}");
        assert_eq!(msg(&v), "compat disabled");
        let v = h.get("/music/api/v1/track/list").await;
        assert_eq!(code(&v), 404);

        let mut body = serde_json::Map::new();
        body.insert("fnosCompat".into(), serde_json::json!(true));
        let saved = h.st.ops.update_settings(&body).expect("重新开启应成功");
        h.st.apply_settings(&saved);
        assert!(h.st.fnos_compat());
        assert_eq!(code(&h.get("/music/api/v1/sys/config").await), 0, "重新开启后立即恢复");
    }

    /// 设置页保存四个 fnOS 兼容版本号 → 落库、apply_settings 即时生效 →
    /// sys/config / check-update 返回新值；非法格式被拒且不会污染已存值。
    #[tokio::test]
    async fn fnos_version_settings_persist_apply_and_reject_invalid() {
        let h = harness("version-settings").await;
        let guard = super::sys::TestOverrideGuard::lock();
        let mut body = serde_json::Map::new();
        body.insert("fnosServerVersion".into(), serde_json::json!("2.1.0"));
        body.insert("fnosMediaVersion".into(), serde_json::json!("2.1.1"));
        body.insert("fnosSystemVersion".into(), serde_json::json!("2.1.2"));
        body.insert("fnosVersionCode".into(), serde_json::json!("123456789"));
        let saved = h
            .st
            .ops
            .update_settings(&body)
            .expect("保存 fnOS 版本设置应成功");
        guard.apply(&saved);
        let stored = h.st.settings();
        assert_eq!(stored.fnos_server_version, "2.1.0");
        assert_eq!(stored.fnos_media_version, "2.1.1");
        assert_eq!(stored.fnos_system_version, "2.1.2");
        assert_eq!(stored.fnos_version_code, "123456789");

        let v = h.get("/music/api/v1/sys/config").await;
        assert_eq!(code(&v), 0, "{v}");
        assert_eq!(v["data"]["serverVersion"], "2.1.0", "{v}");
        assert_eq!(v["data"]["server_version"], "2.1.0", "{v}");
        assert_eq!(v["data"]["mediasrvVersion"], "2.1.1", "{v}");
        assert_eq!(v["data"]["systemVersion"], "2.1.2", "{v}");
        assert_eq!(v["data"]["versionCode"], 123456789, "{v}");
        let cu = h.get("/api/v1/check-update").await;
        assert_eq!(cu["data"]["serverVersion"], "2.1.0", "{cu}");
        assert_eq!(cu["data"]["latest"], "2.1.1", "{cu}");

        // 非法值：非三段号 / 非数字 / 负版本码全部被拒。
        for (k, bad) in [
            ("fnosServerVersion", serde_json::json!("1.9.9.1")),
            ("fnosMediaVersion", serde_json::json!("abc")),
            ("fnosSystemVersion", serde_json::json!("1.9")),
            ("fnosVersionCode", serde_json::json!("12x")),
            ("fnosVersionCode", serde_json::json!("-1")),
        ] {
            let mut b = serde_json::Map::new();
            b.insert(k.to_string(), bad);
            assert!(
                h.st.ops.update_settings(&b).is_err(),
                "{k} 的非法值应被拒绝"
            );
        }
        // 被拒后库里的值保持原样。
        assert_eq!(h.st.settings().fnos_server_version, "2.1.0");

        // 数字形式的 versionCode 也接受；空串 = 清除覆盖、回退默认/环境变量。
        let mut clear = serde_json::Map::new();
        for k in [
            "fnosServerVersion",
            "fnosMediaVersion",
            "fnosSystemVersion",
        ] {
            clear.insert(k.to_string(), serde_json::json!(""));
        }
        clear.insert("fnosVersionCode".into(), serde_json::json!(""));
        let cleared = h
            .st
            .ops
            .update_settings(&clear)
            .expect("清空版本覆盖应成功");
        guard.apply(&cleared);
        assert!(cleared.fnos_server_version.is_empty());
        assert!(cleared.fnos_version_code.is_empty());
        let mut num = serde_json::Map::new();
        num.insert("fnosVersionCode".into(), serde_json::json!(987654321));
        let saved_num = h
            .st
            .ops
            .update_settings(&num)
            .expect("数字 versionCode 应被接受");
        assert_eq!(saved_num.fnos_version_code, "987654321");
        // 复位全局覆盖，避免影响并行用例。
        h.st.apply_settings(&tingyu_core::model::Settings::default());
    }

    /// `-no-compat`（cfg.fnos_compat=false）是硬闸：即便库里 `fnosCompat=true`，
    /// `apply_settings` 也不能把它打开。
    #[tokio::test]
    async fn no_compat_cli_flag_overrides_saved_setting() {
        let mut cfg = tmp_cfg("no-compat-flag");
        cfg.fnos_compat = false;
        let dir = cfg.data_dir.clone();
        let st = Arc::new(crate::state::AppState::boot(cfg).await.expect("boot 应成功"));
        let mut s = st.settings();
        s.fnos_compat = true;
        st.apply_settings(&s);
        assert!(!st.fnos_compat(), "-no-compat 必须压过库里的 true");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 飞牛歌词：在线曲目回退在线源（假源，不依赖外网） ────────────────────

    /// 假在线源：只实现歌词（按 id / 按歌名 + 歌手），调用顺序记进 `calls`。
    struct FakeLyricSource {
        by_id: Option<String>,
        by_name: Option<String>,
        calls: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl tingyu_sources::Source for FakeLyricSource {
        fn key(&self) -> &'static str {
            tingyu_sources::KEY_WY
        }

        fn label(&self) -> &'static str {
            "假网易云"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a tingyu_sources::Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> tingyu_sources::BoxFut<'a, tingyu_sources::Result<Vec<tingyu_sources::Song>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a tingyu_sources::Ctx,
            _req: tingyu_sources::ResolveRequest<'a>,
        ) -> tingyu_sources::BoxFut<'a, tingyu_sources::Result<tingyu_sources::Song>> {
            Box::pin(async { Err(tingyu_sources::SourceError::unsupported("fake resolve")) })
        }

        fn lyric<'a>(
            &'a self,
            _ctx: &'a tingyu_sources::Ctx,
            name: &'a str,
            singer: &'a str,
        ) -> tingyu_sources::BoxFut<'a, tingyu_sources::Result<String>> {
            self.calls
                .lock()
                .expect("calls lock")
                .push(format!("lyric:{name}:{singer}"));
            let out = self.by_name.clone();
            Box::pin(async move {
                match out {
                    Some(text) => Ok(text),
                    None => Err(tingyu_sources::SourceError::not_found("假源没有搜到歌词")),
                }
            })
        }

        fn lyric_by_id<'a>(
            &'a self,
            _ctx: &'a tingyu_sources::Ctx,
            id: &'a str,
        ) -> tingyu_sources::BoxFut<'a, tingyu_sources::Result<String>> {
            self.calls
                .lock()
                .expect("calls lock")
                .push(format!("lyric_by_id:{id}"));
            let out = self.by_id.clone();
            Box::pin(async move {
                match out {
                    Some(text) => Ok(text),
                    None => Err(tingyu_sources::SourceError::http("假源按 id 取词失败")),
                }
            })
        }
    }

    /// 起一个把 `core_online` 换成假源的 harness：只走本机临时目录与内存源，
    /// 不发起任何外网请求。
    async fn harness_with_fake_lyric(
        tag: &str,
        by_id: Option<&str>,
        by_name: Option<&str>,
    ) -> (H, Arc<std::sync::Mutex<Vec<String>>>) {
        let cfg = tmp_cfg(tag);
        let dir = cfg.data_dir.clone();
        let mut state = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let src: Arc<dyn tingyu_sources::Source> = Arc::new(FakeLyricSource {
            by_id: by_id.map(str::to_string),
            by_name: by_name.map(str::to_string),
            calls: calls.clone(),
        });
        let ocfg = tingyu_core::online::OnlineConfig::default().with_data_dir(dir.join("online-test"));
        let mut core = tingyu_core::online::Online::new(ocfg)
            .await
            .expect("在线体系初始化应成功");
        let ctx = core.ctx.clone();
        core.resolver = Arc::new(tingyu_core::online::Resolver::new(
            ctx,
            Arc::new(tingyu_sources::Registry::with_sources(vec![src])),
        ));
        state.core_online = Some(Arc::new(core));
        let st = Arc::new(state);
        let token = crate::util::random_hex(16);
        st.put_token(&token, "admin", 0);
        let cookie = format!("music-token={token}");
        (
            H {
                app: router_with_gate(st.clone()).with_state(st.clone()),
                st,
                dir,
                cookie,
            },
            calls,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn put_lyric_test_track(
        h: &H,
        id: &str,
        source: &str,
        online_id: &str,
        title: &str,
        artist: &str,
        lyric_path: &str,
    ) {
        let track = tingyu_core::model::Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            online_source: source.to_string(),
            online_id: online_id.to_string(),
            lyric_path: lyric_path.to_string(),
            ..Default::default()
        };
        h.st.db.upsert_track(track);
    }

    /// 在线虚拟曲目（本地没有 .lrc）：按源内 id 精确取词，返回飞牛约定的
    /// `{list:[{guid,content,isLRC,offset}], preferred}`。
    #[tokio::test]
    async fn lyric_list_online_track_uses_online_source_by_id() {
        let (h, calls) = harness_with_fake_lyric(
            "lyric-online-id",
            Some("[00:01.00]晴天 - 在线歌词"),
            Some("[00:09.00]不该走到按名兜底"),
        )
        .await;
        put_lyric_test_track(&h, "on1001", "wy", "1001", "晴天", "周杰伦", "");

        let v = h.get("/music/api/v1/lyric/list?trackGUID=on1001").await;
        assert_eq!(code(&v), 0, "{v}");
        assert_eq!(msg(&v), "ok", "{v}");
        let list = data(&v)["list"].as_array().expect("list 应为数组");
        assert_eq!(list.len(), 1, "应返回一条在线歌词：{v}");
        assert_eq!(list[0]["guid"], "on1001");
        assert_eq!(list[0]["content"], "[00:01.00]晴天 - 在线歌词");
        assert_eq!(list[0]["isLRC"], true);
        assert_eq!(list[0]["offset"], 0);
        assert_eq!(data(&v)["preferred"], "on1001");
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["lyric_by_id:1001".to_string()],
            "有源内 id 时应优先按 id 取词，不走按名兜底"
        );
    }

    /// 按 id 取词失败（或空）时，`Resolver::lyric_by_id` 自动回退按歌名 + 歌手搜索。
    #[tokio::test]
    async fn lyric_list_online_track_falls_back_to_name_search() {
        let (h, calls) = harness_with_fake_lyric(
            "lyric-online-name",
            None,
            Some("[00:02.00]按歌名搜到的歌词"),
        )
        .await;
        put_lyric_test_track(&h, "on1002", "wy", "1002", "晴天", "周杰伦", "");

        let v = h.get("/music/api/v1/lyric/list?trackGUID=on1002").await;
        assert_eq!(code(&v), 0, "{v}");
        let list = data(&v)["list"].as_array().expect("list 应为数组");
        assert_eq!(list.len(), 1, "{v}");
        assert_eq!(list[0]["guid"], "on1002");
        assert_eq!(list[0]["content"], "[00:02.00]按歌名搜到的歌词");
        assert_eq!(list[0]["isLRC"], true);
        assert_eq!(data(&v)["preferred"], "on1002");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "lyric_by_id:1002".to_string(),
                "lyric:晴天:周杰伦".to_string(),
            ],
            "按 id 失败后应回退按歌名 + 歌手搜"
        );
    }

    /// 本地已有歌词时优先用本地，不再请求在线源。
    #[tokio::test]
    async fn lyric_list_local_lyric_takes_priority_over_online() {
        let (h, calls) = harness_with_fake_lyric(
            "lyric-local-priority",
            Some("[00:01.00]在线歌词"),
            Some("[00:02.00]在线兜底"),
        )
        .await;
        let local_path = h.dir.join("local.lrc");
        std::fs::write(&local_path, "[00:01.00]本地歌词").expect("写本地歌词");
        let local_path_text = local_path.to_string_lossy().into_owned();
        put_lyric_test_track(
            &h,
            "on1003",
            "wy",
            "1003",
            "晴天",
            "周杰伦",
            &local_path_text,
        );

        let v = h.get("/music/api/v1/lyric/list?trackGUID=on1003").await;
        assert_eq!(code(&v), 0, "{v}");
        let list = data(&v)["list"].as_array().expect("list 应为数组");
        assert_eq!(list.len(), 1, "{v}");
        assert_eq!(list[0]["content"], "[00:01.00]本地歌词");
        assert!(calls.lock().unwrap().is_empty(), "本地已有歌词时不应再请求在线源");
    }

    /// 在线取词全失败 → 仍是 200 + 空列表；本地曲目没有歌词时也不误走在线搜索。
    #[tokio::test]
    async fn lyric_list_online_failure_is_empty_and_local_never_hits_online() {
        let (h, calls) = harness_with_fake_lyric("lyric-online-fail", None, None).await;
        put_lyric_test_track(&h, "on1004", "wy", "1004", "晴天", "周杰伦", "");

        let v = h.get("/music/api/v1/lyric/list?trackGUID=on1004").await;
        assert_eq!(code(&v), 0, "{v}");
        assert_eq!(
            data(&v)["list"].as_array().map(|a| a.len()),
            Some(0),
            "在线取词失败应退化成空列表：{v}"
        );
        assert_eq!(data(&v)["preferred"], "", "{v}");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "lyric_by_id:1004".to_string(),
                "lyric:晴天:周杰伦".to_string(),
            ],
            "两条在线路径都应尝试过"
        );

        put_lyric_test_track(&h, "local1005", "", "", "本地歌", "本地歌手", "");
        let v2 = h.get("/music/api/v1/lyric/list?trackGUID=local1005").await;
        assert_eq!(code(&v2), 0, "{v2}");
        assert_eq!(
            data(&v2)["list"].as_array().map(|a| a.len()),
            Some(0),
            "{v2}"
        );
        assert_eq!(calls.lock().unwrap().len(), 2, "本地曲目不应触发在线取词");
    }

    /// 起一个带假榜单后端（`wy/3778678` 热歌榜：晴天 1001、七里香 1002）的 harness。
    async fn harness_with_fake_chart(tag: &str) -> H {
        let cfg = tmp_cfg(tag);
        let dir = cfg.data_dir.clone();
        let now = crate::util::now_unix();
        std::fs::write(
            dir.join("fnos-charts-cache.json"),
            serde_json::json!({
                "fetched_at": now,
                "entries": [{
                    "source": "wy",
                    "id": "3778678",
                    "name": "热歌榜",
                    "cover": "https://p1.music.126.net/chart.jpg",
                    "count": 2,
                    "updated_at": now
                }]
            })
            .to_string(),
        )
        .expect("写榜单目录缓存");
        let mut state = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        state.online.install(Arc::new(FakeChartBackend));
        let st = Arc::new(state);
        let token = crate::util::random_hex(16);
        st.put_token(&token, "admin", 0);
        H {
            app: router_with_gate(st.clone()).with_state(st.clone()),
            st,
            dir,
            cookie: format!("music-token={token}"),
        }
    }

    /// 取音频流原始响应（不断言 JSON 信封）。
    async fn stream_raw(h: &H, uri: &str) -> (StatusCode, Vec<u8>) {
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header("Cookie", h.cookie.as_str())
            .body(Body::empty())
            .expect("造请求");
        let resp = h.app.clone().oneshot(req).await.expect("router 应可用");
        let status = resp.status();
        let bytes = resp.into_body().collect().await.expect("读 body").to_bytes();
        (status, bytes.to_vec())
    }

    /// 榜单里的虚拟曲目下载落盘后：歌单详情、曲目列表、audio-info（正在播放）、
    /// metadata 与音频流都解析到本地曲目及其真实参数，而不是继续指向在线曲目/直链。
    #[tokio::test]
    async fn chart_downloaded_track_resolves_to_local_everywhere() {
        let h = harness_with_fake_chart("chart-local").await;
        // 1) 先打开榜单：曲目登记成虚拟曲目（无本地文件，audioSpec 是虚拟 flac）。
        let before = h
            .get("/music/api/v1/playlist/detail?guid=fnchart-wy-3778678")
            .await;
        assert_eq!(code(&before), envelope::CODE_OK, "{before}");
        let virtual_guid = data(&before)["tracks"][0]["guid"]
            .as_str()
            .expect("虚拟曲目 guid")
            .to_string();
        assert_eq!(
            data(&before)["tracks"][0]["audioSpec"]["format"], "flac",
            "下载前应是在线虚拟曲目：{before}"
        );

        // 2) 下载完成：音频落地 + 入库本地曲目 + 写 online_refs 映射。
        let bytes = b"ID3-LOCAL-AUDIO-1001-0123456789abcdef".to_vec();
        let path = h.dir.join("local-1001.mp3");
        std::fs::write(&path, &bytes).expect("写本地音频");
        let path_text = path.to_string_lossy().to_string();
        h.st.db.upsert_track(tingyu_core::model::Track {
            id: "local1001".to_string(),
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            path: path_text.clone(),
            rel_path: "local-1001.mp3".to_string(),
            format: "mp3".to_string(),
            duration: 270,
            bitrate: 320,
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 16,
            size: bytes.len() as i64,
            ..Default::default()
        });
        assert!(h.st.db.set_online_ref("wy", "1001", &path_text));

        // 3) 歌单详情：第一首已换成本地曲目，第二首（没下载）仍是虚拟曲目。
        let after = h
            .get("/music/api/v1/playlist/detail?guid=fnchart-wy-3778678")
            .await;
        assert_eq!(code(&after), envelope::CODE_OK, "{after}");
        let tracks = data(&after)["tracks"].as_array().expect("tracks");
        assert_eq!(tracks.len(), 2, "{after}");
        let t0 = &tracks[0];
        assert_eq!(t0["guid"], "local1001", "已下载曲目应解析为本地曲目：{t0}");
        let spec = &t0["audioSpec"];
        assert_eq!(spec["format"], "mp3", "{spec}");
        assert_eq!(spec["path"], "local-1001.mp3", "{spec}");
        assert_eq!(spec["bitrateKbps"], 320, "{spec}");
        assert_eq!(spec["sampleRate"], 48_000, "{spec}");
        assert_eq!(spec["channels"], 2, "{spec}");
        assert_eq!(spec["lossless"], false, "{spec}");
        assert_eq!(t0["duration"], 270_000, "时长应为本地参数：{t0}");
        assert_eq!(
            tracks[1]["audioSpec"]["format"], "flac",
            "未下载的仍是在线曲目：{after}"
        );

        // 4) 曲目列表接口（客户端歌单页）同样本地优先。
        let pl = h
            .get(
                "/music/api/v1/track/playlist-detail/list?playlistGUID=fnchart-wy-3778678&page=1&size=-1",
            )
            .await;
        assert_eq!(code(&pl), envelope::CODE_OK, "{pl}");
        assert_eq!(data(&pl)["list"][0]["guid"], "local1001", "{pl}");
        assert_eq!(data(&pl)["list"][0]["audioSpec"]["format"], "mp3", "{pl}");

        // 5) 正在播放信息：用虚拟 guid 问 audio-info，返回的也是本地曲目与真实参数，
        //    streamUrl 指向本地曲目 guid（而不是在线直链）。
        let ai = h
            .get(&format!("/music/api/v1/track/audio-info?guid={virtual_guid}"))
            .await;
        assert_eq!(code(&ai), envelope::CODE_OK, "{ai}");
        let d = data(&ai);
        assert_eq!(d["guid"], "local1001", "{ai}");
        assert_eq!(d["track"]["guid"], "local1001", "{ai}");
        assert_eq!(d["audioSpec"]["format"], "mp3", "{ai}");
        assert_eq!(d["audioSpec"]["path"], "local-1001.mp3", "{ai}");
        assert_eq!(d["audioSpec"]["bitrateKbps"], 320, "{ai}");
        assert_eq!(d["lossless"], false, "{ai}");
        let stream_url = d["streamUrl"].as_str().unwrap_or("");
        assert!(stream_url.contains("guid=local1001"), "{stream_url}");
        // 本地 guid 直接问也一致。
        let ai2 = h.get("/music/api/v1/track/audio-info?guid=local1001").await;
        assert_eq!(data(&ai2)["guid"], "local1001", "{ai2}");
        assert_eq!(data(&ai2)["audioSpec"]["path"], "local-1001.mp3", "{ai2}");

        // 6) 元数据接口：返回本地曲目与参数。
        let md = h
            .get(&format!("/music/api/v1/track/metadata?guid={virtual_guid}"))
            .await;
        assert_eq!(code(&md), envelope::CODE_OK, "{md}");
        assert_eq!(data(&md)["track"]["guid"], "local1001", "{md}");
        assert_eq!(data(&md)["audioSpec"]["format"], "mp3", "{md}");
        assert_eq!(data(&md)["audioSpec"]["path"], "local-1001.mp3", "{md}");

        // 7) 音频流：直接用虚拟 guid 取流也走本地文件（200 + 原始字节），不 302 到在线。
        let (status, body) = stream_raw(
            &h,
            &format!("/music/api/v1/track/stream?guid={virtual_guid}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "应直接流出本地文件");
        assert_eq!(body, bytes, "流出的应是本地文件字节");
        let (status2, body2) = stream_raw(&h, "/music/api/v1/track/stream?guid=local1001").await;
        assert_eq!(status2, StatusCode::OK);
        assert_eq!(body2, bytes);
    }

    /// 普通在线歌单里的虚拟曲目，下载落盘后（老数据/扫库把在线身份写在本地曲目上，
    /// 没有 `online_refs` 映射）也按本地曲目优先解析，播放与正在播放都不再指向在线曲目。
    #[tokio::test]
    async fn online_playlist_track_resolves_local_after_download() {
        let h = harness("pl-local").await;
        let created = h
            .post("/music/api/v1/playlist/create", r#"{"name":"在线歌单"}"#)
            .await;
        assert_eq!(code(&created), envelope::CODE_OK, "{created}");
        let guid = data(&created)["guid"].as_str().expect("guid").to_string();
        let added = h
            .post(
                "/music/api/v1/playlist/add-track",
                &format!(
                    r#"{{"guid":"{guid}","tracks":[{{"source":"netease","id":"12345","name":"在线曲","singer":"歌手","durationS":200}}]}}"#
                ),
            )
            .await;
        assert_eq!(code(&added), envelope::CODE_OK, "{added}");

        let before = h
            .get(&format!("/music/api/v1/playlist/detail?guid={guid}"))
            .await;
        assert_eq!(code(&before), envelope::CODE_OK, "{before}");
        let virtual_guid = data(&before)["tracks"][0]["guid"]
            .as_str()
            .expect("虚拟曲目 guid")
            .to_string();
        assert!(virtual_guid.starts_with("on"), "{before}");
        assert_eq!(
            data(&before)["tracks"][0]["audioSpec"]["format"], "flac",
            "下载前应是虚拟在线曲目：{before}"
        );

        // 下载完成：音频落盘 + 本地曲目自带在线身份（无 online_refs 映射）。
        let bytes = b"ID3-LOCAL-AUDIO-12345-fedcba9876543210".to_vec();
        let path = h.dir.join("local-12345.mp3");
        std::fs::write(&path, &bytes).expect("写本地音频");
        h.st.db.upsert_track(tingyu_core::model::Track {
            id: "local12345".to_string(),
            title: "在线曲".to_string(),
            artist: "歌手".to_string(),
            path: path.to_string_lossy().to_string(),
            rel_path: "local-12345.mp3".to_string(),
            format: "mp3".to_string(),
            duration: 200,
            bitrate: 320,
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
            size: bytes.len() as i64,
            online_source: "netease".to_string(),
            online_id: "12345".to_string(),
            ..Default::default()
        });

        // 歌单详情：本地曲目替换虚拟曲目，参数用本地真实值。
        let after = h
            .get(&format!("/music/api/v1/playlist/detail?guid={guid}"))
            .await;
        assert_eq!(code(&after), envelope::CODE_OK, "{after}");
        let t = &data(&after)["tracks"][0];
        assert_eq!(t["guid"], "local12345", "{after}");
        assert_eq!(t["audioSpec"]["format"], "mp3", "{t}");
        assert_eq!(t["audioSpec"]["path"], "local-12345.mp3", "{t}");
        assert_eq!(t["audioSpec"]["bitrateKbps"], 320, "{t}");

        // 曲目列表接口同样本地优先。
        let pl = h
            .get(&format!(
                "/music/api/v1/track/playlist-detail/list?playlistGUID={guid}&page=1&size=-1"
            ))
            .await;
        assert_eq!(code(&pl), envelope::CODE_OK, "{pl}");
        assert_eq!(data(&pl)["list"][0]["guid"], "local12345", "{pl}");
        assert_eq!(data(&pl)["list"][0]["audioSpec"]["format"], "mp3", "{pl}");

        // 正在播放信息（用虚拟 guid 问）：guid、参数、streamUrl 都指向本地曲目。
        let ai = h
            .get(&format!("/music/api/v1/track/audio-info?guid={virtual_guid}"))
            .await;
        assert_eq!(code(&ai), envelope::CODE_OK, "{ai}");
        assert_eq!(data(&ai)["guid"], "local12345", "{ai}");
        assert_eq!(data(&ai)["track"]["guid"], "local12345", "{ai}");
        assert_eq!(data(&ai)["audioSpec"]["format"], "mp3", "{ai}");
        assert_eq!(data(&ai)["audioSpec"]["path"], "local-12345.mp3", "{ai}");
        assert_eq!(data(&ai)["lossless"], false, "{ai}");
        assert!(
            data(&ai)["streamUrl"]
                .as_str()
                .unwrap_or("")
                .contains("guid=local12345"),
            "{ai}"
        );

        // 元数据接口。
        let md = h
            .get(&format!("/music/api/v1/track/metadata?guid={virtual_guid}"))
            .await;
        assert_eq!(code(&md), envelope::CODE_OK, "{md}");
        assert_eq!(data(&md)["track"]["guid"], "local12345", "{md}");
        assert_eq!(data(&md)["audioSpec"]["format"], "mp3", "{md}");

        // 音频流：用虚拟 guid 取流直接是本地文件字节（不 302 在线）。
        let (status, body) = stream_raw(
            &h,
            &format!("/music/api/v1/track/stream?guid={virtual_guid}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "应直接流出本地文件");
        assert_eq!(body, bytes);
    }
}
