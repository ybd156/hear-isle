//! 飞牛兼容层的响应信封。
//!
//! FNOS 的契约是 `{code,msg,data}`，**业务失败也回 HTTP 200** —— 客户端只看
//! `code`。这一点跟听屿原生 `/api/*` 的 `{code,message,data}` + 真实状态码
//! 完全不同，所以两套信封各写各的，绝不互相复用（复用一次就会把 App 打死）。
//!
//! 只有三类接口不走信封：音频流、封面图片、静态素材 —— 它们返回原始字节。

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

/// 成功。
pub const CODE_OK: i64 = 0;
/// 会话失效。客户端把 `code==401` 或 `msg` 含 `invalid token` 都判为掉线。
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

/// 组装 `{code,msg,data}` 并强制 `application/json`。
pub fn json_response(body: Value) -> Response {
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "{\"code\":500,\"msg\":\"\",\"data\":null}".to_string());
    let mut resp = (StatusCode::OK, text).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `{"code":0,"msg":"","data":<data>}`。
pub fn ok(data: Value) -> Response {
    json_response(json!({"code": CODE_OK, "msg": "", "data": data}))
}

/// 成功但没有数据体（飞牛的写接口 data 为空）。
pub fn ok_empty() -> Response {
    ok(Value::Null)
}

/// 业务失败：HTTP 200 + 非零 code。
pub fn fail(code: i64, msg: impl AsRef<str>) -> Response {
    json_response(json!({"code": code, "msg": msg.as_ref(), "data": Value::Null}))
}

/// 统一掉线响应（`code=401` + `msg=invalid token`）。
pub fn unauthorized() -> Response {
    fail(CODE_UNAUTHORIZED, "invalid token")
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
