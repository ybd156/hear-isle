//! 统一响应信封。
//!
//! 听屿原生接口的信封是 `{code,message,data}`，`code` 用 HTTP 状态码，
//! 成功固定 `{"code":0,"message":"ok","data":…}`；失败**没有 data 字段**。
//! 飞牛兼容层用的是 `{code,msg,data}`，那套在 `compat` 里单独实现，两套不混。

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Value};

/// 处理器返回的错误。`IntoResponse` 时统一成 `{code,message}` 信封。
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
    pub fn too_many(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        err_response(self.status, &self.message)
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
    let mut resp = (status, text).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `writeJSON(w, status, data)`
pub fn ok_status<T: Serialize>(status: StatusCode, data: T) -> Response {
    let data = serde_json::to_value(data).unwrap_or(Value::Null);
    json_response(status, json!({"code": 0, "message": "ok", "data": data}))
}

/// `writeJSON(w, 200, data)`
pub fn ok<T: Serialize>(data: T) -> Response {
    ok_status(StatusCode::OK, data)
}

/// 已经是 `Value` 的数据（省一次序列化）。
pub fn ok_value(data: Value) -> Response {
    json_response(StatusCode::OK, json!({"code": 0, "message": "ok", "data": data}))
}

/// `{"ok":true}`
pub fn ok_true() -> Response {
    ok(json!({"ok": true}))
}

/// `writeErr(w, status, msg)` —— 注意：**没有 data 字段**。
pub fn err_response(status: StatusCode, message: &str) -> Response {
    json_response(
        status,
        json!({"code": status.as_u16(), "message": message}),
    )
}

/// Go `http.Error`：纯文本 + 换行（音频流、封面这类非 JSON 接口用）。
pub fn text_error(status: StatusCode, message: &str) -> Response {
    let body = if message.ends_with('\n') {
        message.to_string()
    } else {
        format!("{message}\n")
    };
    let mut resp = (status, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

/// 空 404（封面查不到时 Go 版回的就是空体）。
pub fn empty(status: StatusCode) -> Response {
    let mut resp = status.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// 解析请求体为 JSON；失败统一成 400。
pub fn parse_body<T: serde::de::DeserializeOwned>(
    body: &[u8],
    bad_json_msg: &str,
) -> Result<T, ApiError> {
    if body.is_empty() {
        return Err(ApiError::bad_request(bad_json_msg));
    }
    serde_json::from_slice::<T>(body).map_err(|_| ApiError::bad_request(bad_json_msg))
}

/// 请求体上限检查（Go 版用 MaxBytesReader）。
pub fn check_body_limit(body: &[u8], max: usize) -> Result<(), ApiError> {
    if body.len() > max {
        return Err(ApiError::bad_request("请求体过大"));
    }
    Ok(())
}
