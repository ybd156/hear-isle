//! 飞牛兼容层的响应信封。
//!
//! FNOS 的契约是 `{code,msg,data}`，**业务失败默认回 HTTP 200** —— 客户端主要看
//! `code`。这一点跟听屿原生 `/api/*` 的 `{code,message,data}` + 真实状态码
//! 完全不同，所以两套信封各写各的，绝不互相复用（复用一次就会把 App 打死）。
//!
//! **唯一的例外是鉴权**：Go `compatErr` 在两条路径上写的是真状态码 ——
//! `compatAuth` → `401 未登录或登录已过期`（`compat.go:203`）、
//! `compatAdmin` → `403 需要管理员权限`（`compat.go:222`）。这两处必须跟着写真
//! 401/403，否则第三方壳子/ffmpeg 拿不到「该重新登录」的信号。
//! 登录口令错误走的是业务码 `120001`（HTTP 200），不是 401 —— 飞牛音乐 App
//! 只认 120001 才会显示「用户名或密码错误」，见 `docs/fnos.md` §1.4。
//!
//! 只有三类接口不走信封：音频流、封面图片、静态素材 —— 它们返回原始字节。

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

/// 成功。
pub const CODE_OK: i64 = 0;
/// 会话失效。Go 原文案是「未登录或登录已过期」（`compat.go:203`），且 HTTP 401。
pub const CODE_UNAUTHORIZED: i64 = 401;
/// 没权限。
pub const CODE_FORBIDDEN: i64 = 403;
/// 资源不存在。
pub const CODE_NOT_FOUND: i64 = 404;
/// 参数不合法（飞牛侧自定义段，客户端只做兜底提示）。
pub const CODE_BAD_PARAM: i64 = 100001;
/// 账号或密码错误 —— **必须是 120001**，客户端按它翻译成中文。
pub const CODE_BAD_CREDENTIAL: i64 = 120001;
/// 服务端错误。
pub const CODE_INTERNAL: i64 = 500;
/// 名称已存在（Go `compat.go:2466` `compatCodeNameTaken`）。
pub const CODE_NAME_TAKEN: i64 = 160001;
/// 达到数量上限（Go `compat.go:2467` `compatCodeTooMany`）。
pub const CODE_TOO_MANY: i64 = 160002;

/// 组装 `{code,msg,data}` 并强制 `application/json`。
pub fn json_response(body: Value) -> Response {
    let text = serde_json::to_string(&body)
        .unwrap_or_else(|_| "{\"code\":500,\"msg\":\"ok\",\"data\":null}".to_string());
    let mut resp = (StatusCode::OK, text).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // 有些客户端会从响应头读版本（Go `compat.go:180-181` 同样发这两条）；
    // 多给一份不花钱，能少一种「读不到就当过旧」的情况。
    if let Ok(v) = HeaderValue::from_str(&super::sys::api_version()) {
        resp.headers_mut().insert("x-server-version", v);
    }
    if let Ok(v) = HeaderValue::from_str(&super::sys::media_version()) {
        resp.headers_mut().insert("x-media-server-version", v);
    }
    resp
}

/// `{"code":0,"msg":"ok","data":<data>}`。
///
/// `msg` 逐字对齐 Go `compat.go:182`：
/// `map[string]any{"code": 0, "msg": "ok", "data": data}` —— 兼容层的前提是
/// 形状逐字相同，空串看着无害，但第三方脚本照 Go 抄时会判「msg 非法」。
pub fn ok(data: Value) -> Response {
    json_response(json!({"code": CODE_OK, "msg": "ok", "data": data}))
}

/// 成功但没有数据体（飞牛的写接口 data 为空）。
pub fn ok_empty() -> Response {
    ok(Value::Null)
}

/// 业务失败：HTTP 200 + 非零 code。
///
/// 与 Go `compat.go:189` 同形：`map[string]any{"code": code, "msg": msg, "data": nil}`。
/// 错误分支的 `msg` 在 Go 里是**调用方传入的**文案，没有固定串，所以这里也照传，
/// 不硬造一个统一文案。
pub fn fail(code: i64, msg: impl AsRef<str>) -> Response {
    json_response(json!({"code": code, "msg": msg.as_ref(), "data": Value::Null}))
}

/// 统一掉线响应：**真 HTTP 401** + Go 原文案。
///
/// 这是「业务失败恒 HTTP 200」的唯一例外之一（与 403 同族）：Go
/// `compat.go:203` 是 `compatErr(w, http.StatusUnauthorized, 401, "未登录或登录已过期")`，
/// 客户端/ffmpeg/第三方壳子靠这个状态码判断「该重新登录」，回 200 会让它们一直
/// 重试同一条请求。
pub fn unauthorized() -> Response {
    fail_status(
        StatusCode::UNAUTHORIZED,
        CODE_UNAUTHORIZED,
        "未登录或登录已过期",
    )
}

/// 带**真实 HTTP 状态码**的业务失败。
///
/// 兼容层只有「鉴权」这一族需要它，逐条对应 Go `compatErr` 的真状态码：
///
/// * `compat.go:203` `compatAuth` → `401 未登录或登录已过期`；
/// * `compat.go:222` `compatAdmin` → `403 需要管理员权限`。
///   （登录口令错不走这里：回 HTTP 200 + `CODE_BAD_CREDENTIAL=120001`。）
///
/// 其余业务失败（`曲目不存在`、`缺少目录路径`、`歌单数量已达上限` …）在 Go 里
/// 全是 `compatErr(w, 200, code, msg)` —— HTTP 200 + 业务码，**不要**拿这个函数
/// 去改它们（`缺少目录路径` 就是 `200 + 100001`）。
pub fn fail_status(status: StatusCode, code: i64, msg: impl AsRef<str>) -> Response {
    let mut resp = json_response(json!({
        "code": code,
        "msg": msg.as_ref(),
        "data": Value::Null,
    }));
    *resp.status_mut() = status;
    resp
}

/// 非管理员打管理端点：Go `compat.go:222` 的 403 + 文案，逐字照抄。
pub fn forbidden_admin() -> Response {
    fail_status(StatusCode::FORBIDDEN, CODE_FORBIDDEN, "需要管理员权限")
}

/// 参数错误。
pub fn bad_param(msg: impl AsRef<str>) -> Response {
    fail(CODE_BAD_PARAM, msg)
}

/// 分页包装：`{list,total,sort}`。`sort` 为空时也给 `""`，客户端只当提示。
pub fn paged(list: Vec<Value>, total: usize, sort: &str) -> Response {
    ok(json!({"list": list, "total": total, "sort": sort}))
}

/// 无分页变体：`{list}`（`/album/list-all`、`/artist/list-all` 专用）。
pub fn list_only(list: Vec<Value>) -> Response {
    ok(json!({"list": list}))
}

/// 原始字节响应（封面、音频流）。`immutable` 用于内容寻址的封面。
pub fn bytes_response(
    status: StatusCode,
    content_type: &str,
    body: Vec<u8>,
    immutable: bool,
) -> Response {
    let len = body.len();
    let mut resp = (status, body).into_response();
    if let Ok(v) = HeaderValue::from_str(content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len as u64));
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable {
            "public, max-age=604800, immutable"
        } else {
            "no-store"
        }),
    );
    resp
}

/// 给原始字节响应加 `X-Content-Type-Options: nosniff`。
///
/// **Rust 扩展：Go 兼容层不发这个头**（`tingyu/compat.go` 的 `compatCover`、
/// `compatStream`、`compatHLS` 都只设 Content-Type）。理由与 t93 在原生
/// `/api/cover` 的处置一致：兼容层把用户上传的封面原字节吐给浏览器，不声明
/// nosniff 时浏览器可能按内容嗅探成 HTML/SVG 并执行。入档见
/// `docs/authz-parity.md` §D6 与 `docs/fnos-compat-acceptance.md` §7.2。
pub fn no_sniff(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    resp
}

/// 声明为 `image/svg+xml` 的响应再叠一道沙箱 CSP。
///
/// nosniff 只能让浏览器不信「嗅探结果」，**挡不住服务器声明就是 svg 的文档
/// 执行脚本**——SVG 是 XML，直接打开时 `<script>` 会跑。同 t93 `/api/cover`：
/// 禁一切外部资源与脚本，只留内联样式画图。
pub fn svg_sandbox(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    resp
}
