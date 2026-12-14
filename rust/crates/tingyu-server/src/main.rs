//! 听屿 Rust 服务入口。
//!
//! 职责边界：这里只负责"把进程拉起来"——解析参数、初始化状态、装配路由、
//! 起后台维护任务、处理信号。所有 HTTP 语义在 `api/`，业务语义在 `domain/`。

mod api;
mod auth;
mod compat;
mod config;
mod domain;
mod envelope;
mod guard;
mod logfile;
mod state;
mod sha256;
mod util;
mod web;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use tower_http::trace::TraceLayer;

use crate::config::Config;
use crate::state::AppState;

fn init_tracing(log_file: Option<&std::path::Path>, rotate_mb: u64, keep: usize) {
    use tracing_subscriber::fmt::writer::BoxMakeWriter;

    let writer: BoxMakeWriter = match log_file {
        // 双写：文件（带轮转）+ stderr。以前这里把文件 handle 直接丢掉、只返回
        // stderr，等于「配了日志文件但一个字都没写进去」——日志页 tail 永远是空。
        Some(p) => match crate::logfile::LogFile::open(p, rotate_mb, keep) {
            Ok(lf) => BoxMakeWriter::new(crate::logfile::SharedLog::new(lf)),
            Err(e) => {
                eprintln!("日志文件 {} 不可用：{e}（继续只写 stderr）", p.display());
                BoxMakeWriter::new(std::io::stderr)
            }
        },
        None => BoxMakeWriter::new(std::io::stderr),
    };

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=warn".into()),
        )
        .with_writer(writer)
        .with_target(false)
        .try_init();
}

#[tokio::main]
async fn main() {
    let cfg = crate::config::load();
    init_tracing(cfg.log_file.as_deref(), cfg.log_rotate_mb, cfg.log_keep);
    // 配置阶段（tracing 还没初始化）攒下的告警在这里补打：旧 `.env` 里改了名
    // 或已不再生效的变量，必须让运维在启动日志里看得见，不能静默忽略。
    for w in &cfg.boot_warnings {
        tracing::warn!("[config] {w}");
    }
    if let Some(p) = cfg.log_file.as_deref() {
        tracing::info!(
            "[boot] 日志写入 {}（轮转 {} MiB × {} 份）",
            p.display(),
            cfg.log_rotate_mb,
            cfg.log_keep
        );
    }

        let state = match AppState::boot(cfg.clone()).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("启动失败：{e}");
            std::process::exit(2);
        }
    };

    spawn_maintenance(state.clone());

    let app = build_router(state.clone());
    let addr = cfg.listen_addr();
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("监听 {addr} 失败：{e}");
            std::process::exit(2);
        }
    };
    tracing::info!(
        "听屿 {} 已启动：http://{}{}",
        crate::config::VERSION,
        addr,
        if cfg.base_path.is_empty() { "" } else { &cfg.base_path }
    );

    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(state.clone()));

    if let Err(e) = serve.await {
        tracing::error!("服务异常退出：{e}");
    }

    if state.restart_requested() {
        tracing::info!("收到重启请求，进程退出后由外部守护拉起");
    }
    state.db.save();
}

fn build_router(state: Arc<AppState>) -> Router {
    let app: Router<Arc<AppState>> = Router::new()
        .merge(api::router())
        .merge(compat::router())
        .route("/", get(web::index))
        .route("/*path", get(web::asset))
        .fallback(web::not_found)
        // `on_failure` 默认是 ERROR 级，而且它由「服务/响应体内部报错」触发——
        // 上游超时也会从这里漏出一条 `response failed classification=504`。
        // 显式压到 WARN，才能让 ERROR 只对应 `log_response` 里那类「我们自己坏了」。
        // 配置本体在 `http_trace_layer!`（与单测共用，见其文档里的「谁走 on_failure」）。
        .layer(http_trace_layer!());

    // 反代子路径部署：把整棵树挂到前缀下。
    if state.cfg.base_path.is_empty() {
        return app.with_state(state);
    }
    let prefix = state.cfg.base_path.clone();
    let redirect_root: Router<Arc<AppState>> = Router::new().route(
        "/",
        get(move || {
            let p = prefix.clone();
            async move { axum::response::Redirect::temporary(&p) }
        }),
    );
    Router::new()
        .nest(&state.cfg.base_path, app)
        .merge(redirect_root)
        .fallback(web::not_found)
        .with_state(state)
}

/// 响应日志口径：**ERROR 只留给「我们自己坏了」**。
///
/// 502/504 是「上游坏了 / 上游不理我们」——不是本服务的缺陷，一律 WARN。
/// 这样 e2e 的「日志里不得有 ERROR」才是真护栏：它一红就说明真 bug（panic 兜底、
/// 不变量被破坏、响应构造失败），而不是某个源站抽风一次就把 ERROR 刷满。
///
/// 4xx 是客户端自己传错（或需要登录），降到 DEBUG：它们数量最多、信息量最低。
fn log_response<B>(
    response: &axum::http::Response<B>,
    latency: std::time::Duration,
    _span: &tracing::Span,
) {
    let status = response.status();
    let ms = latency.as_millis();
    if status == axum::http::StatusCode::BAD_GATEWAY
        || status == axum::http::StatusCode::GATEWAY_TIMEOUT
    {
        tracing::warn!(classification = %status, latency = ms, "response upstream fault");
    } else if status.is_server_error() {
        tracing::error!(classification = %status, latency = ms, "response failed");
    } else if status.is_client_error() {
        tracing::debug!(classification = %status, latency = ms, "response client error");
    }
}

/// 生产与单测**共用**的 `TraceLayer` 配置。
///
/// 为什么是宏而不是函数：`on_response(log_response)` 传的是泛型 fn item，它的类型
/// 写不进函数签名（`TraceLayer<M, MakeSpan, OnRequest, OnResponse, OnBodyChunk, OnEos, OnFailure>`
/// 里的 `OnResponse` 会绑定到一个无法命名的闭包式类型），而宏能保证生产链与单测链
/// **逐字同一份**配置 —— 有人删掉/改回默认的 `on_failure`，`trace_tests` 立刻红。
///
/// ## 哪些故障走 `on_failure`，哪些不走（t69 的坑，务必分清）
///
/// - **`on_response`**：只要 handler 正常返回了一个 `Response` 就走这里。包括
///   4xx（DEBUG）、502/504（WARN）、其它 5xx（ERROR）。**上游超时/上游 502 都属这一类**，
///   它们是「我们成功地把上游的错误转成了响应」，不是本进程内部错误。
/// - **`on_failure`**：只有**服务链自己返回 `Err`**（handler 的 `Result` 里那个 `E`
///   逃出到 `Service::Error`，或响应体在发送中途报错）时才走。`tower-http` 的
///   `DefaultOnFailure` **默认是 ERROR 级**，正是 t69 里「504 又漏出一条 ERROR」的第二来源；
///   这里显式压到 WARN，ERROR 只留给 `log_response` 判定的「我们自己坏了」。
///
/// 也就是说：e2e 「运行窗口里没有 ERROR 级日志」那条断言覆盖的是 `on_response` 的映射，
/// **拦不住** `on_failure` 被删 —— 那件事只能靠 `trace_tests` 的构造型单测兜。
macro_rules! http_trace_layer {
    () => {
        tower_http::trace::TraceLayer::new_for_http()
            .on_response(log_response)
            .on_failure(tower_http::trace::DefaultOnFailure::new().level(tracing::Level::WARN))
    };
}

async fn shutdown_signal(state: Arc<AppState>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("收到中断信号，准备退出"),
        _ = terminate => tracing::info!("收到终止信号，准备退出"),
        _ = wait_restart(state) => tracing::info!("收到重启请求"),
    }
}

async fn wait_restart(state: Arc<AppState>) {
    loop {
        if state.restart_requested() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// 后台维护：转码会话清理、回收站过期清理、定时扫描。
fn spawn_maintenance(state: Arc<AppState>) {
    // 转码会话：15 秒扫一次，超过 60 秒没心跳就回收。
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tick.tick().await;
                let n = st.play.session_sweep(120);
                if n > 0 {
                    tracing::debug!("回收过期转码会话 {n} 个");
                }
            }
        });
    }

    // 回收站：启动时清一次，之后每小时一次。
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tick.tick().await;
                let days = st.settings().trash_days;
                if days <= 0 {
                    continue;
                }
                let n = st.trash.purge_expired(days as i64);
                if n > 0 {
                    tracing::info!("回收站清理 {n} 项（超过 {days} 天）");
                }
            }
        });
    }

    // 定时扫描：按 settings.scan_interval（分钟）触发，0 表示关闭。
    {
        let st = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            loop {
                let minutes = parse_interval_minutes(&st.settings().scan_interval);
                if minutes > 0 && !st.scanner.state().running && !st.db.roots().is_empty() {
                    if st.scanner.start(false) {
                        tracing::info!("定时扫描已启动（间隔 {minutes} 分钟）");
                    }
                }
                let sleep_secs = if minutes > 0 {
                    (minutes as u64).saturating_mul(60)
                } else {
                    300
                };
                tokio::time::sleep(Duration::from_secs(sleep_secs.max(60))).await;
            }
        });
    }
}

/// `30m` / `2h` / `0` → 分钟数。
fn parse_interval_minutes(raw: &str) -> i64 {
    let s = raw.trim();
    if s.is_empty() || s == "0" {
        return 0;
    }
    let (num, mult) = if let Some(v) = s.strip_suffix('h') {
        (v, 60)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 1)
    } else {
        (s, 1)
    };
    num.trim().parse::<i64>().unwrap_or(0).max(0) * mult
}
