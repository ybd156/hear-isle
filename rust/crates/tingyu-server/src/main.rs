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
mod instlock;
mod logfile;
mod metrics;
mod state;
mod sha256;
mod util;
mod web;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;

use crate::state::AppState;

/// 初始化日志。
///
/// 返回 `(同一个 SharedLog, subscriber 是否装成功)`：
/// - `SharedLog` 给 panic hook / 致命退出直写（panic 里**不能**再走 tracing，免得撞锁）；
/// - `subscriber` 装成功时 `tracing::error!` 已经把话写进文件，`fatal` 就别再直写一遍
///   （否则同一句退出原因会出现两行）。
fn init_tracing(
    log_file: Option<&std::path::Path>,
    rotate_mb: u64,
    keep: usize,
) -> (Option<crate::logfile::SharedLog>, bool) {
    use tracing_subscriber::fmt::writer::BoxMakeWriter;

    let (writer, handle): (BoxMakeWriter, Option<crate::logfile::SharedLog>) = match log_file {
        // 双写：文件（带轮转）+ stderr。以前这里把文件 handle 直接丢掉、只返回
        // stderr，等于「配了日志文件但一个字都没写进去」——日志页 tail 永远是空。
        Some(p) => match crate::logfile::LogFile::open(p, rotate_mb, keep) {
            Ok(lf) => {
                let shared = crate::logfile::SharedLog::new(lf);
                (BoxMakeWriter::new(shared.clone()), Some(shared))
            }
            Err(e) => {
                eprintln!("日志文件 {} 不可用：{e}（继续只写 stderr）", p.display());
                (BoxMakeWriter::new(std::io::stderr), None)
            }
        },
        None => (BoxMakeWriter::new(std::io::stderr), None),
    };

    let installed = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=warn".into()),
        )
        .with_writer(writer)
        .with_target(false)
        .try_init()
        .is_ok();
    (handle, installed)
}

/// 一行 panic 报告（纯函数，单测直接断言格式）。
///
/// 为什么要自己造：默认 hook 把「panic 消息 + 位置 + backtrace」打到 stderr，
/// 而 GUI/服务化启动时 stderr 常常被丢弃 —— 用户侧看到的就是「进程莫名其妙没了，
/// 日志一个字都没有」。这里把同一份信息同时写进日志文件。
fn panic_report(msg: &str, location: &str, thread: &str, pid: u32, backtrace: &str) -> String {
    format!(
        "{} ERROR [panic] {msg} location={location} thread={thread} pid={pid}\n\
         ⚠ 这是进程内的 panic；release 构建是 `panic=abort`，进程会立刻终止。\n\
         {backtrace}\n",
        crate::util::rfc3339(crate::util::now_unix())
    )
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<非字符串 panic 载荷>".to_string()
    }
}

/// 装 panic hook：写日志文件（同一份轮转）+ stderr。
///
/// 不调用被替换掉的默认 hook —— `panic_report` 已经包含消息/位置/线程/backtrace，
/// 再调一次会把同样的话打两遍。
fn install_panic_hook(log: Option<crate::logfile::SharedLog>) {
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let thread = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_string();
        let text = panic_report(
            &payload_text(info.payload()),
            &location,
            &thread,
            std::process::id(),
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        if let Some(l) = log.as_ref() {
            l.write_raw(text.as_bytes());
        }
        eprint!("{text}");
    }));
}

/// 绑定失败的运维提示（纯函数，单测断言它把「可能已有实例在跑」说清楚）。
fn bind_failure_hint(addr: &str) -> String {
    format!(
        "监听 {addr} 失败；若该地址已被占用，通常是端口被别的听屿实例占着\
         （同一个 -data 的实例会先被数据目录锁挡住，看到的是「数据目录已被另一个实例占用」那条），\
         或 -addr/监听配置与另一个服务（不是听屿）撞车"
    )
}

/// 致命退出：**先留痕再退**。
///
/// 走 `tracing::error!` 打给 subscriber（正常的文件+stderr），再直写一次日志文件，
/// 最后 `eprintln!` 兜底（subscriber 没初始化成功时只剩这条路）。
fn fatal(
    reason: &str,
    detail: &str,
    log: Option<&crate::logfile::SharedLog>,
    traced: bool,
) -> ! {
    let line = format!(
        "{} ERROR [exit] {reason}：{detail} pid={}\n",
        crate::util::rfc3339(crate::util::now_unix()),
        std::process::id()
    );
    if traced {
        tracing::error!("[exit] {reason}：{detail}");
    } else {
        // subscriber 没装成功（日志文件打不开、或已被别人 init 过）：文件/stderr 只剩这条路。
        if let Some(l) = log {
            l.write_raw(line.as_bytes());
        }
        eprint!("{line}");
    }
    // `process::exit` 不跑 Drop，数据目录的单实例锁必须在这里显式放掉，
    // 否则每次「端口/目录占用」都会留下一份 `.lock`。
    crate::instlock::release_current();
    std::process::exit(2);
}

#[tokio::main]
async fn main() {
    let cfg = crate::config::load();
    let (log, traced) = init_tracing(cfg.log_file.as_deref(), cfg.log_rotate_mb, cfg.log_keep);
    install_panic_hook(log.clone());
    // 配置阶段（tracing 还没初始化）攒下的告警在这里补打：旧 `.env` 里改了名
    // 或已不再生效的变量，必须让运维在启动日志里看得见，不能静默忽略。
    for w in &cfg.boot_warnings {
        tracing::warn!("[config] {w}");
    }
    // 进程身份先落地：事后对照「哪次启动、哪个 pid、什么参数」全靠这一行。
    tracing::info!(
        "[boot] pid={} exe={:?} cwd={:?} addr={} args={:?}",
        std::process::id(),
        std::env::current_exe().ok(),
        std::env::current_dir().ok(),
        cfg.listen_addr(),
        std::env::args().skip(1).collect::<Vec<_>>()
    );
    if let Some(p) = cfg.log_file.as_deref() {
        tracing::info!(
            "[boot] 日志写入 {}（轮转 {} MiB × {} 份）",
            p.display(),
            cfg.log_rotate_mb,
            cfg.log_keep
        );
    } else {
        tracing::info!("[boot] 未配置日志文件（SY_LOG_FILE / -log）：只有 stderr，退出原因不会留在文件里");
    }

    // 单实例锁（t95）：必须在 `AppState::boot` 之前拿到 —— boot 会打开数据库、
    // 建封面索引、启动扫描。端口只保证「不撞 listening」，换 `-addr` 就能绕过；
    // 同一份 data 目录被两个进程同时写会互相覆盖（library.json 后写者赢、
    // 封面索引各算各的、下载队列双跑）。
    // 锁是 OS 级独占锁：进程被外部 Kill 时由内核释放，所以崩溃后可以直接重启。
    if let Err(e) = crate::instlock::acquire(&cfg.data_dir, &cfg.listen_addr()) {
        let (reason, detail) = e.into_message(&cfg.data_dir);
        fatal(reason, &detail, log.as_ref(), traced);
    }
    tracing::info!(
        "[boot] 已取得数据目录独占锁 {}（单实例运行）",
        crate::instlock::LOCK_NAME
    );

    let state = match AppState::boot(cfg.clone()).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            fatal("启动失败（状态初始化）", &e.to_string(), log.as_ref(), traced);
        }
    };

    spawn_maintenance(state.clone());

    // 飞牛端「在线榜单」注入依赖榜单目录缓存：启动后在后台预热一次，
    // App 打开时不用等第一次刷新。
    crate::compat::fnos::warm_charts(&state);

    let app = build_router(state.clone());
    if let Some(sock) = cfg.gateway_socket.clone() {
        // 飞牛统一网关已接管登录校验，首次安装不再展示听屿自己的引导页。
        let _ = state.finish_setup("fnos");
        // 网关模式同时保留 TCP 兼容监听：听屿页面走 Unix Socket 的飞牛 SSO，
        // 飞牛音乐 App 等直连客户端仍可用 http://<NAS>:52100 登录。
        let addr = cfg.listen_addr();
        let tcp_state = state.clone();
        let tcp_task = tokio::spawn(async move {
            match tokio::net::TcpListener::bind(&addr).await {
                Ok(listener) => {
                    tracing::info!(
                        "听屿 {} 兼容 TCP 已启动：http://{}（供飞牛音乐 App 直连，根路径 /music/api/v1）",
                        crate::config::VERSION,
                        addr
                    );
                    let serve = axum::serve(
                        listener,
                        build_tcp_router(tcp_state.clone())
                            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
                    )
                    .with_graceful_shutdown(shutdown_signal(tcp_state));
                    if let Err(e) = serve.await {
                        tracing::error!("兼容 TCP 服务异常退出：{e}");
                    }
                }
                Err(e) => tracing::error!("兼容 TCP 监听 {addr} 失败：{e}"),
            }
        });
        if let Err(e) = serve_gateway_unix(state.clone(), sock).await {
            tracing::error!("飞牛网关 Socket 服务异常退出：{e}");
        }
        tcp_task.abort();
        if state.restart_requested() {
            tracing::info!("收到重启请求，进程退出后由外部守护拉起");
        }
        tracing::info!(
            "[exit] 进程正常收尾退出 pid={} restart={}",
            std::process::id(),
            state.restart_requested()
        );
        state.db.save();
        crate::instlock::release_current();
        return;
    }
    let addr = cfg.listen_addr();
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            fatal(
                &bind_failure_hint(&addr),
                &e.to_string(),
                log.as_ref(),
                traced,
            );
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
    } else {
        tracing::info!("[exit] 服务循环已结束（graceful shutdown）");
    }

    if state.restart_requested() {
        tracing::info!("收到重启请求，进程退出后由外部守护拉起");
    }
    tracing::info!(
        "[exit] 进程正常收尾退出 pid={} restart={}",
        std::process::id(),
        state.restart_requested()
    );
    state.db.save();
    // 正常收尾：先放锁再退出，让下一个进程能立刻起来。
    crate::instlock::release_current();
}

#[cfg(unix)]
async fn serve_gateway_unix(
    state: Arc<AppState>,
    path: std::path::PathBuf,
) -> std::io::Result<()> {
    use axum::body::Body;
    use std::os::unix::fs::PermissionsExt;
    use tower::ServiceExt;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    // 仅允许属主/同组访问；飞牛网关与套件进程以同一套件身份运行。
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660));
    let app = build_router(state.clone());
    tracing::info!(
        "听屿 {} 已启动：飞牛统一网关 unix://{} base={}",
        crate::config::VERSION,
        path.display(),
        state.cfg.base_path
    );
    let shutdown = shutdown_signal(state.clone());
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("飞牛网关 Socket accept 失败：{e}");
                        continue;
                    }
                };
                let app = app.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(
                        move |req: hyper::Request<hyper::body::Incoming>| {
                            let app = app.clone();
                            async move {
                                let mut req = req.map(Body::new);
                                if let Ok(v) = axum::http::HeaderValue::from_str(crate::state::gateway_marker()) {
                                    req.headers_mut().insert(crate::state::GATEWAY_MARKER_HEADER, v);
                                }
                                app.oneshot(req).await
                            }
                        },
                    );
                    if let Err(e) = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await
                    {
                        tracing::debug!("飞牛网关连接结束：{e}");
                    }
                });
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[cfg(not(unix))]
async fn serve_gateway_unix(
    _state: Arc<AppState>,
    _path: std::path::PathBuf,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "飞牛网关 Unix Socket 仅支持 Unix 系统",
    ))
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
            .make_span_with(make_span)
            .on_response(log_response)
            .on_failure(tower_http::trace::DefaultOnFailure::new().level(tracing::Level::WARN))
    };
}

/// 请求 span：`uri` 字段**必须**过 `util::redact_uri`。
///
/// 为什么不让 `TraceLayer` 用默认 span：默认把 `req.uri()` 原样写进 `uri=/api/auth/me?token=<64hex>`，
/// 于是「登录后用 `?token=` 调一次接口」就把令牌永久留在了日志文件与 `/api/logs` 里
/// （t94 / SEC-3）。默认 span 的字段名保持兼容（`method` / `uri` / `version`），
/// 只是 `uri` 的值换成了打码后的串，日志格式不用改。
fn make_span<B>(req: &axum::http::Request<B>) -> tracing::Span {
    tracing::info_span!(
        "request",
        method = %req.method(),
        uri = %crate::util::redact_uri(&req.uri().to_string()),
        version = ?req.version(),
    )
}

fn build_router(state: Arc<AppState>) -> Router {
    let app: Router<Arc<AppState>> = Router::new()
        .merge(api::router())
        .merge(compat::router(state.clone()))
        .route("/", get(web::index))
        .route("/*path", get(web::asset))
        .fallback(web::not_found)
        // 出口安全头兜底（t102）：**所有**响应（原生/飞牛/Subsonic/静态/两处兜底 404）
            // 统一补 `X-Content-Type-Options: nosniff`：已存在的不覆盖，没有例外——
            // `audio/*` 的 206 流也补（Subsonic 流式出口本来就带，不该按入口分叉）。
        // 为什么挂在最外层而不是各 handler：见 `api::security_headers` 模块文档——
        // 逐 handler 加必然漏分支（t97 审出的就是「正常 JSON 无头、错误 text/plain 有头」）。
        .layer(axum::middleware::from_fn(api::security_headers::nosniff))
        // 传输层压缩（t126 起，t165 加 br）：请求带 `Accept-Encoding: gzip/br` 时把**文本类**响应压一遍
        // （wasm / js / css / index.html / 原生 API 的 JSON）。压不压由 `web::CompressTextual`
        // 这个白名单谓词决定——音频流（`/api/stream/*`）、图片代理、在线 `preview` 这些
        // 「边下边发」的二进制端点**必须**排除，否则等于把流式改成攒块再编码。
        // 语义层面无副作用：`ETag` 仍按原始字节算、304 没有 body 直接跳过、解码后字节一致。
        // 206/`Content-Range` 也被谓词挡在外面（Range 响应不许重编码）。
        .layer(
            tower_http::compression::CompressionLayer::new()
                .gzip(true)
                .br(true)
                .compress_when(web::CompressTextual),
        )
        // `on_failure` 默认是 ERROR 级，而且它由「服务/响应体内部报错」触发——
        // 上游超时也会从这里漏出一条 `response failed classification=504`。
        // 显式压到 WARN，才能让 ERROR 只对应 `log_response` 里那类「我们自己坏了」。
        // 配置本体在 `http_trace_layer!`（与单测共用，见其文档里的「谁走 on_failure」）。
        .layer(http_trace_layer!())
        // 运行指标（t127）：**最外层**，所以看到的是别的层都跑完之后的最终状态码
        // （压缩层把 200 变成"200+gzip"、安全头层补头都不影响它）。
        // `record_http` 只做两次原子加，没有锁——它自己不能成为并发上限。
        .layer(axum::middleware::from_fn(crate::metrics::record_http));

    // 反代子路径部署：把整棵树挂到前缀下。
    if state.cfg.base_path.is_empty() {
        return app.with_state(state);
    }
    // cfg.base_path 的规范形式不带斜杠（如 `app/tingyu`），而 axum 的 nest 要求 `/...`。
    let prefix = format!("/{}", state.cfg.base_path.trim_matches('/'));
    let redirect_to = prefix.clone();
    let redirect_root: Router<Arc<AppState>> = Router::new().route(
        "/",
        get(move || {
            let p = redirect_to.clone();
            async move { axum::response::Redirect::temporary(&p) }
        }),
    );
    Router::new()
        .nest(&prefix, app)
        .merge(redirect_root)
        .fallback(web::not_found)
        // 反代子路径部署时，redirect_root 与外层 fallback 在 nest 之外，单独再包一层。
        .layer(axum::middleware::from_fn(api::security_headers::nosniff))
        .with_state(state)
}

/// 网关模式下额外保留的 TCP 兼容入口：根路径直接挂原生 API 与飞牛兼容 API，
/// 不套 `/app/tingyu` 前缀，因为飞牛音乐 App 的 baseUrl 是 `http://NAS:52100`，
/// 请求 `/music/api/v1/...`。听屿页面仍走 Unix Socket 的网关前缀。
fn build_tcp_router(state: Arc<AppState>) -> Router {
    Router::new()
        .merge(api::router())
        .merge(compat::router(state.clone()))
        .layer(axum::middleware::from_fn(api::security_headers::nosniff))
        .layer(http_trace_layer!())
        .layer(axum::middleware::from_fn(crate::metrics::record_http))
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

    // LX 自定义源脚本自动更新：每小时看一次，只更新「带 url 且距上次检查
    // 超过 24h」的脚本（间隔判断在 core 里，靠持久化的 checked_at）。
    // 开关 `settings.lxAutoUpdate` 默认开；失败只在 debug 记一笔，不刷屏。
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tick.tick().await;
                if !st.settings().lx_auto_update {
                    continue;
                }
                let Some(core) = st.core_online.as_ref() else {
                    continue;
                };
                let report = core.lx.auto_update_due(24 * 3600).await;
                if report.updated > 0 || report.failed > 0 {
                    tracing::info!(
                        updated = report.updated,
                        changed = report.changed,
                        failed = report.failed,
                        "LX 脚本自动更新完成"
                    );
                }
            }
        });
    }

    // 在线虚拟曲目真实音质：启动后马上跑一轮，之后每 5 分钟补一轮（只处理
    // 还没探测过的曲目）。把占位的 FLAC/999kbps 换成实际取链结果的格式、
    // 文件大小与按「大小 × 8 / 时长」折算的码率；失败的留待下一轮。
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(300));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let _ = crate::domain::core_backend::probe_virtual_track_quality(&st).await;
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

// ---------------------------------------------------------------------------
// 日志级别的**构造型**护栏（不走真链路：秒级、无端口、无环境依赖）
//
// 背景（t75 自测的教训）：e2e 那条「运行窗口里没有 ERROR 级日志」拦得住
// 「把上游 502/504 重新打成 ERROR」，但**拦不住 `.on_failure(...)` 被整个删掉** ——
// 504 是正常 `Response`，压根不走 `on_failure`，删了它窗口里也不会多出 ERROR。
//
// 所以这里直接构造「服务链返回 Err」，套 `http_trace_layer!()` 这份**生产配置**，
// 断言级别是 WARN；再用 `default_on_failure_would_log_error` 证明「改回库默认」
// 会让第一条变红（库默认是 ERROR —— 正是 t69 踩的坑）。
// ---------------------------------------------------------------------------
#[cfg(test)]
mod trace_tests {
    use super::*;

    use std::fmt;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Request, Response, StatusCode};
    use tower::{ServiceBuilder, ServiceExt};
    use tracing_subscriber::fmt::MakeWriter;

    /// 把 tracing 输出收进内存，便于断言级别。
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Buf {
        fn text(&self) -> String {
            let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&guard).to_string()
        }
    }

    impl Write for Buf {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Buf {
        type Writer = Buf;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// 服务链自己返回的错误（`on_failure` 的触发条件）。
    #[derive(Debug)]
    struct Boom;

    impl fmt::Display for Boom {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("boom")
        }
    }

    impl std::error::Error for Boom {}

    /// 在**当前线程**装一个临时 subscriber 跑 `f`，返回收集到的日志文本。
    ///
    /// 用 `with_default` 而不是全局 `set_global_default`：后者一个进程只能设一次，
    /// 会和别的测试抢；用 current_thread 运行时就能保证整条 future 都在本 subscription 下 poll。
    fn capture(f: impl FnOnce()) -> String {
        let buf = Buf::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        tracing::subscriber::with_default(sub, f);
        buf.text()
    }

    fn current_thread_rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("建 current_thread 运行时")
    }

    fn req() -> Request<Body> {
        Request::builder()
            .uri("/boom")
            .body(Body::empty())
            .expect("构造请求")
    }

    /// **正例**：生产配置下，服务链返回 `Err` 时 `on_failure` 打 WARN，且不出现 ERROR。
    ///
    /// 回归点：`DefaultOnFailure` 默认是 ERROR，t69 里它让「上游超时」多漏一条
    /// `ERROR response failed classification=504`；删掉/改回默认这行，本断言立刻红。
    #[test]
    fn on_failure_logs_warn_not_error() {
        let out = capture(|| {
            let rt = current_thread_rt();
            let svc = ServiceBuilder::new()
                .layer(http_trace_layer!())
                .service(tower::service_fn(|_r: Request<Body>| async {
                    Err::<Response<Body>, Boom>(Boom)
                }));
            let res = rt.block_on(async move { svc.oneshot(req()).await });
            assert!(
                res.is_err(),
                "这个 service 必须真的失败，否则测的不是 on_failure 分支"
            );
        });
        assert!(
            out.contains("response failed"),
            "on_failure 应当打出 'response failed'，实际日志：\n{out}"
        );
        assert!(
            out.contains("WARN"),
            "on_failure 必须是 WARN（t69 口径），实际日志：\n{out}"
        );
        assert!(
            !out.contains("ERROR"),
            "on_failure 不许出现 ERROR —— 这正是 t69 那个坑（默认 ERROR）。实际日志：\n{out}"
        );
    }

    /// **反例**：证明「删掉 `.on_failure(...)`」确实会被上一条测试抓住。
    ///
    /// 这里故意用 `TraceLayer::new_for_http()`（库默认 `DefaultOnFailure` = ERROR），
    /// 同样的失败请求必须打出 ERROR；若生产那行被删，上一条的 `!contains("ERROR")`
    /// 就会以这份输出失败。
    #[test]
    fn default_on_failure_would_log_error() {
        let out = capture(|| {
            let rt = current_thread_rt();
            let svc = ServiceBuilder::new()
                .layer(tower_http::trace::TraceLayer::new_for_http())
                .service(tower::service_fn(|_r: Request<Body>| async {
                    Err::<Response<Body>, Boom>(Boom)
                }));
            let res = rt.block_on(async move { svc.oneshot(req()).await });
            assert!(res.is_err(), "反例同样必须真的失败");
        });
        assert!(
            out.contains("ERROR"),
            "库默认的 DefaultOnFailure 必须打 ERROR，否则上面的护栏形同虚设。实际日志：\n{out}"
        );
        assert!(
            out.contains("response failed"),
            "默认与自定义只差级别，消息体应同为 'response failed'。实际日志：\n{out}"
        );
    }

    /// `on_response` 的级别映射（t69 定死的口径）也一起锁住：
    /// 4xx→DEBUG、502/504→WARN(upstream fault)、其它 5xx→ERROR。
    ///
    /// 这条**不**经过 `on_failure`，是「e2e 窗口断言覆盖的那一半」的单元版。
    #[test]
    fn log_response_level_mapping_is_locked() {
        let out = capture(|| {
            let span = tracing::Span::none();
            let d = Duration::from_millis(7);
            for code in [
                StatusCode::NOT_FOUND,
                StatusCode::BAD_GATEWAY,
                StatusCode::GATEWAY_TIMEOUT,
                StatusCode::INTERNAL_SERVER_ERROR,
            ] {
                let resp = Response::builder()
                    .status(code)
                    .body(Body::empty())
                    .expect("构造响应");
                log_response(&resp, d, &span);
            }
        });
        assert_eq!(
            out.matches("response client error").count(),
            1,
            "4xx 只该有一条 client error：\n{out}"
        );
        assert_eq!(
            out.matches("response upstream fault").count(),
            2,
            "502 与 504 都必须是 upstream fault（WARN）：\n{out}"
        );
        assert_eq!(
            out.matches("response failed").count(),
            1,
            "只有 500 走进 response failed：\n{out}"
        );
        assert_eq!(out.matches("DEBUG").count(), 1, "4xx 必须是 DEBUG：\n{out}");
        assert_eq!(out.matches("WARN").count(), 2, "502/504 必须是 WARN：\n{out}");
        assert_eq!(out.matches("ERROR").count(), 1, "500 才是 ERROR：\n{out}");
    }
}

/// t88：退出必须留痕。
///
/// 事故现象是「进程不见了、日志一个字都没有」。这里把三类留痕做成可执行护栏：
/// 1. 每个 `process::exit(` 的前文必须已经交代了「[exit] + 原因」（源码级扫描，
///    防止以后有人新加一条静默退出）；
/// 2. panic hook 必须把消息/位置/线程/backtrace 写进日志文件（用真实 hook + 真 panic 验）；
/// 3. 端口占用的提示必须点名「可能已有实例在跑」（用户侧最容易遇到的退出原因）。
#[cfg(test)]
mod exit_tests {
    use super::*;

    /// 静默退出的源码级扫描窗口（字节）。退出前那句 WARN/ERROR 一般就在几十字节内。
    const LOOKBACK: usize = 800;

    fn assert_exits_are_logged(name: &str, source: &str) {
        // 本测试自己的源码里也有 "process::exit(" 字面量，扫到它之前先截断。
        let src = match source.split("mod exit_tests").next() {
            Some(s) => s,
            None => source,
        };
        // 只认真正的调用形式 `std::process::exit(`：注释里写 `process::exit(` 不算，
        // 否则本测试自己的文档会把扫描带偏。
        let needle = "std::process::exit(";
        let mut at = 0usize;
        let mut found = 0usize;
        while let Some(pos) = src[at..].find(needle) {
            let abs = at + pos;
            found += 1;
            // 中文在源码里有，按字节切片会踩 char boundary —— 按字符取窗口。
            let window: String = src[..abs]
                .chars()
                .rev()
                .take(LOOKBACK)
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            assert!(
                window.contains("[exit]"),
                "{name} 在偏移 {abs} 处有 process::exit 但前文没有 `[exit]` 留痕句：\n{window}"
            );
            at = abs + needle.len();
        }
        assert!(found > 0, "{name} 里应至少有一处 process::exit（扫描基准）");
    }

    /// 三个在 scope 内的退出点：main（启动/监听失败）、library_api（/api/restart）、
    /// system_api（重启后交接退出）。见 tingyu-sources/src/bin/bench.rs 的第四处
    /// （基准程序，非服务进程，不属于「服务静默退出」）。
    #[test]
    fn every_process_exit_is_preceded_by_a_log_line() {
        assert_exits_are_logged("main.rs", include_str!("main.rs"));
        assert_exits_are_logged("api/library_api.rs", include_str!("api/library_api.rs"));
        assert_exits_are_logged("api/system_api.rs", include_str!("api/system_api.rs"));
    }

    #[test]
    fn panic_report_carries_message_location_thread_and_backtrace() {
        let text = panic_report(
            "boom",
            "src/main.rs:42:7",
            "main",
            4242,
            "   0: backtrace_frame",
        );
        assert!(text.contains("[panic]"), "要有可 grep 的标记：{text}");
        assert!(text.contains("boom"));
        assert!(text.contains("location=src/main.rs:42:7"));
        assert!(text.contains("thread=main"));
        assert!(text.contains("pid=4242"));
        assert!(text.contains("backtrace_frame"), "必须带 backtrace：{text}");
        assert!(text.contains("panic=abort"), "要提醒 release 会直接 abort：{text}");
    }

    /// 真实 hook + 真 panic：断言它确实写进了日志文件（而不是只去 stderr）。
    #[test]
    fn panic_hook_writes_into_the_log_file() {
        let dir = std::env::temp_dir().join(format!("tingyu-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("t.log");
        let shared = crate::logfile::SharedLog::new(
            crate::logfile::LogFile::open(&path, 0, 3).expect("打开日志"),
        );

        let prev = std::panic::take_hook();
        install_panic_hook(Some(shared));
        let caught = std::panic::catch_unwind(|| panic!("t88 故意 panic：验证 hook 落盘"));
        std::panic::set_hook(prev);

        assert!(caught.is_err(), "catch_unwind 应当捕到 panic");
        let text = std::fs::read_to_string(&path).expect("读日志");
        assert!(text.contains("[panic]"), "hook 没写进文件：{text}");
        assert!(text.contains("t88 故意 panic"));
        assert!(text.contains("location="));
        assert!(
            text.contains("panic_hook_writes_into_the_log_file"),
            "要能定位到是哪个测试/代码位置：{text}"
        );
        assert!(
            text.contains("backtrace") || text.contains("   0: ") || text.contains("at "),
            "必须带 backtrace：{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_failure_hint_names_the_likely_cause() {
        let h = bind_failure_hint("0.0.0.0:52100");
        assert!(h.contains("0.0.0.0:52100"), "要带上具体地址：{h}");
        assert!(h.contains("实例"), "必须点名「可能已有实例在跑」：{h}");
        assert!(h.contains("端口"), "要说明端口被占这一常见成因：{h}");
        // t95 之后单实例互斥由数据目录锁负责，端口不再是唯一手段 —— 文案不能再那样说。
        assert!(
            !h.contains("没有单实例锁"),
            "已实现数据目录锁，不能再声称「没有单实例锁」：{h}"
        );
        assert!(
            h.contains("数据目录锁"),
            "要指路到数据目录占用那条错误：{h}"
        );
    }
}
