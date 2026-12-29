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
#[path = "fnos_tests.rs"]
mod tests;
