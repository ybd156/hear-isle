//! HTTP 层：路由表 + 参数解析。
//!
//! 每个 handler 只做三件事：解析参数、调领域服务、包信封。业务规则不写在这里，
//! 否则飞牛兼容层（`compat`）就没法复用同一套语义。

pub mod assets;
pub mod auth_api;
pub mod changelog_api;
pub mod collections_api;
pub mod fnos_cache_api;
pub mod library_api;
pub mod library_io;
pub mod media_api;
pub mod online_api;
pub mod security_headers;
pub mod setup_api;
pub mod share;
pub mod stats_api;
pub mod system_api;
pub mod web_meta;

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use axum::routing::{any, delete, get, post, put};
use axum::Router;

use crate::auth::Ctx;
use crate::envelope::{check_body_limit, ApiError};
use crate::state::AppState;

pub type St = Arc<AppState>;

/// 组装 `/api/*` 全部路由（117 条，5 条纯重复别名不实现）。
pub fn router() -> Router<St> {
    let r = Router::new()
        // ── 认证 ───────────────────────────────────────────────────────────
        // 初次运行引导：无需登录，只在全新安装的待引导状态可用。
        .route("/api/setup/state", get(setup_api::state))
        .route("/api/setup/init", post(setup_api::init))
        // 更新记录：公开只读，内嵌 CHANGELOG.md，按日期分组。
        .route("/api/changelog", get(changelog_api::changelog))
        .route("/api/auth/login", post(auth_api::login))
        .route("/api/auth/logout", post(auth_api::logout))
        .route("/api/auth/me", get(auth_api::me))
        .route("/api/auth/pw", post(auth_api::change_password))
        .route("/api/auth/username", post(auth_api::change_username))
        .route("/api/auth/logout-all", post(auth_api::logout_all))
        .route("/api/users", get(auth_api::list_users).post(auth_api::create_user))
        .route("/api/users/:name", delete(auth_api::delete_user))
        .route("/api/users/:name/pw", post(auth_api::reset_user_password))
        .route("/api/users/:name/perms", post(auth_api::set_user_perms))
        // ── 曲库读 ─────────────────────────────────────────────────────────
        .route("/api/stats", get(library_api::stats))
        // t127：播放统计的读接口。`/api/stats` 是库统计（曲目数/扫描态），
        // 这三条是**播放行为**统计，静态段不冲突（axum 里 `/api/stats` 与
        // `/api/stats/recent` 是两条独立路由，不是通配）。
        .route("/api/stats/recent", get(stats_api::recent))
        .route("/api/stats/top", get(stats_api::top))
        .route("/api/albums", get(library_api::albums))
        .route("/api/album/:id", get(library_api::album).delete(library_api::delete_album))
        .route("/api/artists", get(library_api::artists))
        .route(
            "/api/artist/:id",
            get(library_api::artist).delete(library_api::delete_artist),
        )
        .route(
            "/api/artists/rules",
            get(library_api::artist_rules).post(library_api::artist_rules_save),
        )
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
    // 曲库导出/导入（JSON 搬家工具；前端按钮由后续任务接）
    .route("/api/library/export", get(library_io::export))
    .route(
        "/api/library/import",
        // axum 的 `Bytes` 默认只收 2MB，正常的大库 JSON 会被它挡在 handler 外面
        // （2MB 只能装 ~2000 首）。这里放到 32MB+64KB：32MB 以内由 handler 判并
        // 返回带 `{code,message}` 信封的 413，超出这一档才落到 axum 自己的 413。
        post(library_io::import).layer(axum::extract::DefaultBodyLimit::max(
            library_io::MAX_IMPORT_BYTES + 64 * 1024,
        )),
    )
    // 注：Go 版没有 /api/genres（风格列表走 /api/library/facets 里的 genres 字段），
    // 这里不再单独暴露，避免与「对外 API 冻结」的约束漂移。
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
        // 兼容风格别名（第三方客户端按这些路径写的，与上面同名 handler 同义）
        .route("/api/track/list", get(library_api::tracks))
        .route("/api/album/list", get(library_api::albums))
        .route("/api/artist/list", get(library_api::artists))
        // ── 媒体 ───────────────────────────────────────────────────────────
        .route("/api/stream/:id", get(media_api::stream))
        .route("/api/cover/:key", get(media_api::cover))
        .route("/api/cover/get", get(media_api::cover_get))
        .route("/api/lyric/:id", get(media_api::lyric))
        .route("/api/lyric/get", get(media_api::lyric_get))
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
        .route("/api/playlist/:id/health", get(collections_api::playlist_health))
        .route(
            "/api/history",
            get(collections_api::history)
                .post(collections_api::add_history)
                .delete(collections_api::delete_history),
        )
        .route(
            "/api/history/tracks",
            get(collections_api::history_tracks),
        )
        // ── 分享 / 回收站 / 备份 / 下载 ────────────────────────────────────
        .route(
            "/api/share",
            get(collections_api::list_shares).post(collections_api::create_share),
        )
        .route("/api/share/:token", get(collections_api::get_share).delete(collections_api::delete_share))
        .route(
            "/api/share/:token/stream/:trackId",
            get(media_api::share_stream),
        )
        .route(
            "/api/share/:token/cover/:key",
            get(media_api::share_cover),
        )
        // 分享页是服务端渲染的 HTML（对齐 `tingyu/share.go:380-393`）。
        // 早期简化版已由 `api/share.rs` 取代并删除。
        .route("/s/:token", get(share::page))
        .route("/api/trash", get(collections_api::trash_list))
        .route("/api/trash/restore", post(collections_api::trash_restore))
        .route("/api/trash/empty", post(collections_api::trash_empty))
        .route("/api/trash/purge", post(collections_api::trash_purge))
        .route(
            "/api/backups",
            get(collections_api::list_backups).post(collections_api::create_backup),
        )
        .route("/api/backups/:name", delete(collections_api::delete_backup))
        .route(
            "/api/backup",
            get(collections_api::backup_list_admin).post(collections_api::backup_run),
        )
        // 前端存储页的备份区（`api::backup_list()`），字段按 `BackupItem` 契约给。
        .route("/api/backup/list", get(collections_api::backup_list_files))
        .route("/api/backup/restore", post(collections_api::backup_restore))
        .route(
            "/api/downloads",
            get(collections_api::list_downloads).delete(collections_api::purge_downloads),
        )
        .route("/api/downloads/batch-delete", post(collections_api::batch_delete_downloads))
        .route("/api/downloads/pause", post(collections_api::pause_downloads))
        .route("/api/downloads/resume", post(collections_api::resume_downloads))
        .route("/api/downloads/task/:id", delete(collections_api::cancel_download_task))
        .route(
            "/api/downloads/pending/:id",
            delete(collections_api::remove_pending_download),
        )
        .route(
            "/api/downloads/pending/:id/retry",
            post(collections_api::retry_pending_download),
        )
        .route("/api/downloads/:id", delete(collections_api::delete_download))
        .route(
            "/api/online/downloads",
            get(collections_api::list_downloads).delete(collections_api::purge_downloads),
        )
        .route("/api/events", post(collections_api::report_events))
        // ── 在线源 / 刮削（业务归 t3，这里只做参数与转发） ────────────────
        // 后端相关的操作统一走 `Online::call(op, req)`：路由必须先注册，
        // 否则客户端会把 404 当成「服务端版本过低」；后端没装时回 503。
        .route("/api/online/health", get(online_api::online_health))
        .route("/api/online/metrics", get(online_api::online_metrics))
        .route("/api/online/setup", get(online_api::online_setup))
        .route("/api/online/setup/install", post(online_api::online_setup_install))
        .route("/api/online/artists", get(online_api::online_artists))
        .route("/api/online/search/stream", get(online_api::online_search_stream))
        .route("/api/online/alternatives", get(online_api::online_alternatives))
        .route("/api/online/probe", post(online_api::online_probe))
        .route("/api/online/meta", post(online_api::online_meta))
        .route("/api/online/preview", get(online_api::online_preview))
        .route("/api/online/local", get(online_api::online_local))
        .route("/api/online/playlist", get(online_api::online_playlist))
        .route("/api/online/playlist/search", get(online_api::online_playlist_search))
        .route("/api/online/playlist/tracks", get(online_api::online_playlist_tracks))
        .route("/api/online/user/search", get(online_api::online_user_search))
        .route("/api/online/user/playlists", get(online_api::online_user_playlists))
        .route("/api/online/playlist/import", post(online_api::online_playlist_import))
        .route(
            "/api/online/playlist/import/:id",
            get(online_api::online_playlist_import_get),
        )
        .route(
            "/api/online/playlist/favorite",
            post(online_api::online_playlist_favorite),
        )
        .route("/api/online/enrich", get(online_api::online_enrich))
        .route("/api/online/resolve", get(online_api::online_resolve))
        .route("/api/online/warm", get(online_api::online_warm))
        .route("/api/online/chart", get(online_api::online_chart))
        .route("/api/online/download/batch", post(online_api::online_download_batch))
        .route("/api/online/status", get(online_api::status))
        .route("/api/online/search", get(online_api::search))
        .route("/api/online/url", get(online_api::url))
        // 在线流式播放（边转发边落盘 + 完成转正 + 启动扫描）。路径由 handler 自己
        // 声明为完整 `/api/online/stream`，这里只挂一次，别再加前缀。
        .route("/api/online/stream", get(online_api::online_stream))
        .route("/api/online/cover", get(online_api::cover))
        .route("/api/online/lyric", get(online_api::lyric))
        .route("/api/online/comments", get(online_api::online_comments))
        .route("/api/online/charts", get(online_api::charts))
        .route("/api/online/download", post(online_api::download))
        .route(
            "/api/online/cover-backfill",
            get(online_api::cover_backfill).post(online_api::cover_backfill),
        )
        .route("/api/scrape", post(online_api::scrape))
        // ── 洛雪自定义源脚本 ────────────────────────────────────────────────
        .route(
            "/api/lx/scripts",
            get(online_api::lx_scripts).post(online_api::lx_scripts_save),
        )
        .route("/api/lx/scripts/:id", delete(online_api::lx_scripts_delete))
        .route("/api/lx/scripts/export", get(online_api::lx_scripts_export))
        .route("/api/lx/scripts/import", post(online_api::lx_scripts_import))
        .route("/api/lx/scripts/:id/enable", post(online_api::lx_scripts_enable))
        .route("/api/lx/scripts/:id/test", post(online_api::lx_scripts_test))
        .route("/api/lx/scripts/:id/update", post(online_api::lx_scripts_update))
        .route("/api/lx/scripts/update", post(online_api::lx_scripts_update_all))
.route("/api/lx/order", post(online_api::lx_order))
.route("/api/lx/compat-check", post(online_api::lx_compat_check))
.route("/api/lx/status", get(online_api::lx_status))
        .route("/api/lx/routing", get(online_api::lx_routing))
        .route("/api/lx/search", post(online_api::lx_search))
        .route("/api/lx/play", post(online_api::lx_play))
        .route(
            "/api/covers/enrich",
            get(online_api::covers_enrich).post(online_api::covers_enrich),
        );

    // ── 系统 / 维护（本进程自己管，不进 domain） ───────────────────────────
    let sys = Router::new()
        .route("/healthz", get(system_api::healthz))
        .route("/api/net", get(system_api::net))
        .route(
            "/api/net/listen",
            get(system_api::net_listen_get).post(system_api::net_listen_set),
        )
    .route("/api/system/restart", post(system_api::system_restart))
    // 「这枚二进制里的前端到底是哪一份」：只读、需登录，验收脚本用它替代 mtime 判定。
    .route("/api/system/web-meta", get(web_meta::web_meta))
    // t127：运行指标（只读、需登录）。刻意**不**塞进 web-meta：那条是「这枚二进制
    // 里的前端是哪一份」，验收脚本用它做哈希比对，掺进随请求变化的计数就毁了。
    .route("/api/system/metrics", get(system_api::metrics))
        .route("/api/tools", get(system_api::tools))
        .route("/api/tools/install", post(system_api::tools_install))
        .route(
            "/api/autostart",
            get(system_api::autostart_get).post(system_api::autostart_set_handler),
        )
        .route("/api/cache/stats", get(system_api::cache_stats))
        .route("/api/cache/prune", post(system_api::cache_prune))
        .route("/api/cache/tee/clean", post(system_api::cache_clean_tee))
        // 飞牛客户端「听过的歌曲」缓存管理（Web 设置 → 飞牛）。
        .route("/api/fnos/cache/list", get(fnos_cache_api::list))
        .route("/api/fnos/cache/delete", post(fnos_cache_api::delete))
        .route("/api/fnos/cache/clear", post(fnos_cache_api::clear))
        .route("/api/users/:name/admin", post(system_api::set_user_admin))
        // ── 客户端启动必查的静态资源清单（`compat.go:85-86`，两条路径同一 handler）──
        .route(
            "/music/static/assets/config/assets-manifest.json",
            get(assets::manifest),
        )
        .route("/music/static/config/assets-manifest.json", get(assets::manifest))
        // ── 官方顶层 `/api/v1/*`：Go 里只有这四条，且**没有** `/music` 前缀版本
        //    （`compat.go:69-74`；双前缀的只有 check-update，见 `compat/fnos/mod.rs:62-63`）──
        .route("/api/v1/visit/info", get(compat_visit_info))
        .route("/api/v1/visit/domain", get(compat_visit_info))
        .route("/api/v1/fn/con", get(compat_visit_info))
        // ── `/api/` 兜底：JSON 404，绝不能落 SPA（`api.go:296-300`）──
        //
        // Go 的注释写得很清楚：200 + 一整页 HTML 会让 App 判定「服务端不支持这个接口」，
        // 用户看到的是「音乐应用版本过低」。axum 的静态路由优先于通配，所以这行不会
        // 抢掉上面任何已注册路径（含 `compat/fnos` 的 `/api/v1/check-update`）。
        .route("/api/*rest", any(api_not_found));

    // 上传走单独的子路由，放开体积限制（默认 2MB 太小）。
    let upload = Router::new()
        .route("/api/upload", post(media_api::upload))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024));
    r.merge(upload).merge(sys)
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

pub fn json_body<T: serde::de::DeserializeOwned>(
    body: &Bytes,
    max: usize,
    bad_msg: &str,
) -> Result<T, ApiError> {
    check_body_limit(body, max)?;
    crate::envelope::parse_body(body.as_ref(), bad_msg)
}

/// 成功信封的短名字（各 handler 里大量使用）。
pub fn ok<T: serde::Serialize>(v: T) -> Response {
    crate::envelope::ok(v)
}

// ── 官方顶层 `/api/v1/*` 的两条小事 ────────────────────────────────────────

/// `GET /api/v1/visit/info`、`GET /api/v1/visit/domain`、`GET /api/v1/fn/con`。
///
/// 三条路径共用一个 handler，data 恒为 `{"enabled":false,"domain":"","status":0}`
/// ——对齐 `compat.go:1156-1160`（`compatVisitInfo`）。
///
/// # 信封是**飞牛信封**，不是听屿原生信封
///
/// Go 用的是 `compatOK(w, …)`（`compat.go:1159`），产出 `{"code":0,"msg":"ok","data":…}`
/// ——注意字段是 **`msg`**。这三条虽然挂在顶层 `/api/v1`，但调用方是官方 App，
/// 它按飞牛信封解析；写成原生信封的 `message` 就会被判「msg 缺失」。
///
/// # 前缀语义（为什么单独写在这里，不跟着 FNOS 树走）
///
/// Go 的 `/api/v1/*` 只有四条（`compat.go:69-74`）：check-update 与这三条。
/// **check-update 同时挂了 `/music/api/v1/check-update`**（`compat.go:70`），是唯一
/// 的双前缀端点；这三条访问域/中转接口没有 `/music` 版本。所以「双前缀复用」
/// 不能整树 nest，只能按端点挑——把它们塞进 FNOS 路由表等于凭空多出三条
/// Go 里不存在的路径，客户端日志对不上。
pub async fn compat_visit_info() -> Response {
    // 信封走**唯一实现** `compat/fnos/envelope.rs:59` 的 `ok()`（`{code,msg,data}` +
    // `no-store` + 两条版本头，与 Go `compatOK` 同形）。t40 时这层还是私有
    // `mod envelope;`，只能在 api/ 里复刻一份；t45 放开成 `pub(crate)` 后复刻件已删，
    // 于是「visit 三条」与「/music 的 ~100 条」共用同一构造，不会再各改各的。
    crate::compat::fnos::envelope::ok(
        serde_json::json!({"enabled": false, "domain": "", "status": 0}),
    )
}

/// `/api/` 下未注册路径的兜底：**JSON 404**，绝不能落 SPA。
///
/// 对齐 `api.go:296-300`：
/// ```text
/// mux.Handle("/api/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
///     writeErr(w, http.StatusNotFound, "接口不存在："+r.Method+" "+r.URL.Path)
/// }))
/// ```
/// 动机见 `api.go:291-292`：官方面向 `/music/` 的 404 也是一样的理由——客户端拿到
/// 200 + 一整页 HTML，会当成「服务端不支持」，用户侧表现为「音乐应用版本过低」。
///
/// 响应体走 `envelope::err_response`，形状是 `{"code":404,"message":"接口不存在：GET /api/xx"}`
/// （Go 的 `writeErr` 同形，见 `api.go:2122-2126`）。路径用 `Uri::path()`，即
/// 「已剥掉 base_path 之后的路径」，与 Go 的 `r.URL.Path` 语义一致。
pub async fn api_not_found(method: Method, uri: axum::http::Uri) -> Response {
    crate::envelope::err_response(
        axum::http::StatusCode::NOT_FOUND,
        &format!("接口不存在：{} {}", method, uri.path()),
    )
}

#[cfg(test)]
mod router_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct H {
        app: axum::Router,
        dir: std::path::PathBuf,
        st: Arc<AppState>,
    }

    async fn harness(tag: &str) -> H {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-router-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let st = Arc::new(AppState::boot(cfg).await.expect("boot 应成功"));
        H {
            app: crate::build_router(st.clone()),
            dir,
            st,
        }
    }

    impl H {
        async fn req(&self, method: Method, uri: &str) -> (StatusCode, header::HeaderMap, String) {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .expect("造请求");
            let resp = self.app.clone().oneshot(req).await.expect("取响应");
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .expect("读 body")
                .to_bytes()
                .to_vec();
            (status, headers, String::from_utf8_lossy(&bytes).to_string())
        }

        async fn get(&self, uri: &str) -> (StatusCode, header::HeaderMap, String) {
            self.req(Method::GET, uri).await
        }

        /// 带 JSON body 的 POST（登录用）。
        async fn post_json(
            &self,
            uri: &str,
            body: &str,
        ) -> (StatusCode, header::HeaderMap, String) {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("造请求");
            let resp = self.app.clone().oneshot(req).await.expect("取响应");
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .expect("读 body")
                .to_bytes()
                .to_vec();
            (status, headers, String::from_utf8_lossy(&bytes).to_string())
        }

    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 双前缀一致性：`/api/v1/check-update` 与 `/music/api/v1/check-update`
    /// 打同一个 handler，响应体必须逐字节相同（版本头也相同）。
    ///
    /// 注意这两个路径分别由 `compat/fnos/mod.rs:62`、`:63` 注册，本文件不重复注册
    /// ——这里测的正是「没有第二份实现」这件事。
    #[tokio::test]
    async fn check_update_is_byte_identical_under_both_prefixes() {
        let h = harness("dual").await;
        let (s1, h1, b1) = h.get("/api/v1/check-update").await;
        let (s2, h2, b2) = h.get("/music/api/v1/check-update").await;

        assert_eq!(s1, StatusCode::OK, "顶层 check-update 必须 200");
        assert_eq!(s2, StatusCode::OK, "带 /music 的 check-update 必须 200");
        assert_eq!(b1, b2, "两套前缀的响应体必须逐字节一致");
        for name in ["x-server-version", "content-type"] {
            assert_eq!(
                h1.get(name),
                h2.get(name),
                "{name} 头在两套前缀下必须一致"
            );
        }
        let v: serde_json::Value = serde_json::from_str(&b1).expect("必须是 JSON");
        assert!(v.get("data").is_some(), "check-update 要有 data 段");
    }

    /// 客户端拼 `…/music/api/v1/`（末尾斜杠）时也得能用——挂载根容忍尾斜杠
    /// （Go 侧 `HandleFunc` 也容忍）。
    #[tokio::test]
    async fn prefix_root_tolerates_trailing_slash() {
        let h = harness("slash").await;
        for uri in ["/music/api/v1", "/music/api/v1/"] {
            let (status, _, body) = h.get(uri).await;
            assert_eq!(status, StatusCode::OK, "{uri} 应该 200，实际 body={body}");
        }
    }

    /// `/api/` 下未注册路径 → **JSON 404**，不能落 SPA（否则 App 判「版本过低」）。
    #[tokio::test]
    async fn unknown_api_path_is_json_404_not_the_spa() {
        let h = harness("404").await;
        let (status, headers, body) = h.get("/api/nope/whatever").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8"),
            "必须给 JSON，不能给 HTML"
        );
        assert!(
            body.contains("接口不存在：GET /api/nope/whatever"),
            "文案要对齐 Go 的 writeErr，实际：{body}"
        );
        let v: serde_json::Value = serde_json::from_str(&body).expect("必须是 JSON");
        assert_eq!(v["code"], 404, "Go writeErr 把 HTTP 状态塞进 code 字段");
        assert!(v.get("message").is_some(), "键是 message，不是 error");
        assert!(!body.contains("<!doctype html"), "绝不能落 SPA");

        // POST 也要走同一个兜底（`any(...)`），且文案带方法名。
        let (status, _, body) = h.req(Method::POST, "/api/definitely/not/here").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(
            body.contains("接口不存在：POST /api/definitely/not/here"),
            "实际：{body}"
        );
    }

    /// `/api/*` 兜底不能抢已注册路由：`/api/stats` 没带 token 应是 401（认证失败），
    /// 不是 404。
    #[tokio::test]
    async fn registered_api_routes_win_over_the_catch_all() {
        let h = harness("prec").await;
        let (status, _, body) = h.get("/api/stats").await;
        assert_ne!(status, StatusCode::NOT_FOUND, "已注册路由被兜底抢了：{body}");
        assert_eq!(status, StatusCode::UNAUTHORIZED, "未带 token 应当 401");

        // `/s/{token}` 也在 `/api` 之外，同样不能被兜底抢走。
        let (status, _, body) = h.get("/s/not-a-real-token").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("<!doctype html"), "分享页应是 HTML，实际：{body}");
    }

    /// `/api/v1/visit/info` 等三条**只**在 `/api/v1` 下存在（Go 里没有 `/music` 版本），
    /// visit 三条 **走飞牛信封（`msg`）而非原生信封（`message`）**，且与
    /// `/api/v1/check-update`（`compat/fnos/envelope::ok` 的另一处调用）逐字段、
    /// 逐版本头对齐 —— t51 把本地复刻换成 `envelope::ok` 之后，这条测试的作用
    /// 从「证明两份复刻没漂」变成「证明共用同一实现且行为未变」。
    ///
    /// 另外钉住前缀语义：这三条只在顶层，`/music/api/v1/visit/info` 在 Go 里不存在。
    #[tokio::test]
    async fn visit_info_uses_the_fnos_envelope() {
        let h = harness("visit").await;
        // 拿 check-update 当「飞牛信封」的基准（它是 `compat/fnos/envelope::ok` 产出的）。
        let (_, cu_headers, _) = h.get("/api/v1/check-update").await;
        for uri in ["/api/v1/visit/info", "/api/v1/visit/domain", "/api/v1/fn/con"] {
            let (status, headers, body) = h.get(uri).await;
            assert_eq!(status, StatusCode::OK, "{uri} 必须 200，实际 {body}");
            let v: serde_json::Value = serde_json::from_str(&body).expect("JSON");
            assert_eq!(v["code"], 0, "{uri} 的信封 code 应为 0");
            assert_eq!(v["data"]["enabled"], false);
            assert_eq!(v["data"]["domain"], "");
            assert_eq!(v["data"]["status"], 0);

            // 信封字段名必须是飞牛口径的 `msg`（`compat.go:1159` 用 compatOK）。
            assert_eq!(v["msg"], "ok", "{uri} 缺 msg 字段：{body}");
            assert!(v.get("message").is_none(), "{uri} 用了听屿原生信封：{body}");
            // 版本头与 check-update 完全一致（同一套 env 口径）。
            for name in ["x-server-version", "x-media-server-version"] {
                assert_eq!(
                    headers.get(name),
                    cu_headers.get(name),
                    "{uri} 的 {name} 与 check-update 不一致"
                );
            }
        }
        // 带 /music 的版本在 Go 里不存在 → 落到 FNOS 的 404（注意 FNOS 信封是
        // **HTTP 200 + code=404**，见 `compat/fnos/envelope.rs` 的 `fail`）。
        let (status, _, body) = h.get("/music/api/v1/visit/info").await;
        assert_eq!(status, StatusCode::OK, "FNOS 信封走 HTTP 200，实际：{body}");
        let v: serde_json::Value = serde_json::from_str(&body).expect("FNOS 信封必须是 JSON");
        assert_eq!(v["code"], 404, "不能凭空多出这条端点：{body}");
        assert!(
            v.get("data").map_or(true, |d| d.is_null()),
            "错误信封不该带 data：{body}"
        );
    }

    /// 双前缀差异的**证据性断言**：Go 只有 check-update 双挂（`compat.go:69-70`），
    /// 其余 `/music/api/v1/*` 端点没有顶层副本。抽样两条确认顶层是 404 兜底。
    #[tokio::test]
    async fn fnos_endpoints_have_no_top_level_twin() {
        let h = harness("twin").await;
        let (status, headers, body) = h.get("/api/v1/track/list").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "顶层不该有 track/list：{body}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8"),
        );
        // 同一端点打带 /music 的路径时，答案是「要登录」（FNOS 信封：HTTP 200 +
        // code=401，见 `compat/fnos/envelope.rs:78-80`）而不是顶层的 404——
        // 说明这套端点只有一份实现，只挂在 /music 前缀下。
        let (status, _, body) = h.get("/music/api/v1/track/list").await;
        assert_ne!(status, StatusCode::NOT_FOUND, "带 /music 的路径不该 404：{body}");
        let v: serde_json::Value = serde_json::from_str(&body).expect("FNOS 信封必须是 JSON");
        assert_ne!(v["code"], 0, "未带 token 不该成功：{body}");
    }

    /// 清单两条路径（`compat.go:85-86`）在本路由表里，且不是 404。
    #[tokio::test]
    async fn both_manifest_paths_are_routed() {
        let h = harness("man").await;
        for uri in [
            "/music/static/assets/config/assets-manifest.json",
            "/music/static/config/assets-manifest.json",
        ] {
            let (status, _, body) = h.get(uri).await;
            assert_eq!(status, StatusCode::OK, "{uri} → {body}");
            assert!(body.contains("\"version\""), "{uri} 的 body：{body}");
        }
        let _ = &h.st;
    }

    /// 断言「恰好一份 `X-Content-Type-Options: nosniff`」——不是「至少一份」：
    /// t98 显式加过的出口若被中间件再追加一次，就是两份，浏览器行为未定义。
    fn one_nosniff(headers: &header::HeaderMap, label: &str) {
        let all: Vec<String> = headers
            .get_all(header::X_CONTENT_TYPE_OPTIONS)
            .iter()
            .map(|v| v.to_str().unwrap_or("<非 ASCII>").to_string())
            .collect();
        assert_eq!(
            all,
            vec!["nosniff".to_string()],
            "{label} 必须恰好一份 nosniff，实际 {all:?}"
        );
    }

    /// **出口一致性（t102）**：把八类出口逐条打一遍，每类都断言「恰好一份
    /// `X-Content-Type-Options: nosniff`」。
    ///
    /// 为什么按分支抽样而不是只测 happy path：t97 审出的漏法正是「正常路径
    /// `application/json` 无头、错误路径 `text/plain` 有头」——同一条路由在不同
    /// 分支上给了不同的安全头。所以这张表覆盖：原生成功 / 原生业务错误 / 原生兜底
    /// 404 / 飞牛成功信封 / 飞牛 401 / Subsonic XML / Subsonic 二进制口 / 静态资源。
    ///
    /// `audio/*`（`/api/stream/<id>` 的 `206`）不在这张表里——路由测试的库里没有曲目；
    /// 音频由 `api::security_headers::tests::audio_streams_get_the_same_header` 用合成
    /// `206` 响应钉住。⚠ 原判据是「音频放行」，t102 真机复核推翻：Subsonic 的
    /// `206 audio/wav` 本来就带 `nosniff`、原生同一路径不带 → 改为**所有出口同权**。
    #[tokio::test]
    async fn nosniff_covers_every_exit_class_exactly_once() {
        let h = harness("nosniff").await;

        // ① 原生 `/api/*` 成功 JSON（`/healthz` 不需要鉴权）。
        let (status, headers, body) = h.get("/healthz").await;
        assert_eq!(status, StatusCode::OK, "healthz：{body}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8")
        );
        one_nosniff(&headers, "原生成功 JSON /healthz");

        // ② 原生业务错误信封（错误密码登录 → 401，键是 `message`）。
        let (status, headers, body) = h
            .post_json(
                "/api/auth/login",
                r#"{"username":"admin","password":"wrong-password-xyz"}"#,
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "错误密码应 401：{body}");
        assert!(body.contains("\"message\""), "原生错误信封键是 message：{body}");
        one_nosniff(&headers, "原生业务错误 /api/auth/login（错密码）");

        // ③ `/api/*` 兜底 404（`接口不存在`）。
        let (status, headers, body) = h.get("/api/nope/whatever").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("接口不存在："), "实际：{body}");
        one_nosniff(&headers, "原生兜底 404 /api/nope/whatever");

        // ④ 飞牛成功信封（HTTP 200 + code=0）。
        let (status, headers, body) = h.get("/api/v1/check-update").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        one_nosniff(&headers, "飞牛成功 /api/v1/check-update");

        // ⑤ 飞牛 401（未带 token → 真 HTTP 401 + `{code:401,msg:"未登录或登录已过期"}`；
        //    注意与 FNOS 的「业务 404 走 HTTP 200」不同：鉴权失败保留真状态码）。
        let (status, headers, body) = h.get("/music/api/v1/track/list").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "未带 token 应是 HTTP 401：{body}");
        let v: serde_json::Value = serde_json::from_str(&body).expect("飞牛信封是 JSON");
        assert_eq!(v["code"], 401, "未带 token 应是 401 信封：{body}");
        one_nosniff(&headers, "飞牛 401 /music/api/v1/track/list");

        // ⑥ Subsonic XML。
        let (status, headers, body) = h
            .get("/rest/ping.view?u=admin&p=admin12345&v=1.16.1&c=ty&f=xml")
            .await;
        assert_eq!(status, StatusCode::OK, "subsonic ping：{body}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("text/xml; charset=utf-8"),
            "subsonic XML 的 content-type 变了"
        );
        one_nosniff(&headers, "Subsonic XML /rest/ping.view");

        // ⑦ Subsonic 二进制口：`getCoverArt` 在空库里必然走错误分支，
        //    但它是「二进制口」的代表——错误分支同样要带头（这正是 t97 的漏法场景）。
        let (status, headers, body) = h
            .get("/rest/getCoverArt.view?id=nope&u=admin&p=admin12345&v=1.16.1&c=ty")
            .await;
        assert!(
            status.is_success() || status == StatusCode::NOT_FOUND,
            "getCoverArt 不该 5xx：{status} {body}"
        );
        one_nosniff(&headers, "Subsonic 二进制口 /rest/getCoverArt.view（错误分支）");

        // ⑧ 静态资源：SPA 壳、wasm 胶水、wasm 本体（名字可能是 trunk 哈希后的）。
        // 无 dist 的纯后端测试构建不内嵌页面，跳过该段；发布构建与带 dist 的单测仍会执行。
        if !crate::web::embedded_available() {
            eprintln!("SKIP 静态资源 nosniff 断言：本次构建未内嵌 dist");
            return;
        }
        let names = crate::web::embedded_names();
        let js = names
            .iter()
            .find(|n| n.ends_with(".js"))
            .copied()
            .unwrap_or("tingyu-web.js");
        let wasm = names
            .iter()
            .find(|n| n.ends_with("_bg.wasm"))
            .copied()
            .unwrap_or("tingyu-web_bg.wasm");
        for uri in ["/".to_string(), format!("/{js}"), format!("/{wasm}")] {
            let (status, headers, body) = h.get(&uri).await;
            assert!(
                status == StatusCode::OK,
                "{uri} 应来自内嵌 dist（status={status}）：{}",
                &body.chars().take(120).collect::<String>()
            );
            one_nosniff(&headers, &format!("静态资源 {uri}"));
        }
    }
}

/// 路由表本身的守卫：axum 在 `.route()` 插入时就校验路径冲突——同一层
/// 「静态段 vs `:param`」写重了会当场 panic（不是在首个请求时才炸）。
/// 新增 `/api/lx/scripts/update` 与既有的 `/api/lx/scripts/:id/...` 就是这种
/// 同层兄弟，所以把「表能建出来」当成不变量守一下。
#[cfg(test)]
mod route_table_tests {
    use super::*;

    #[test]
    fn route_table_builds_without_path_conflicts() {
        let _ = router();
    }
}
