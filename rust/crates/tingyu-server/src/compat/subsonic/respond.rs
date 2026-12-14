//! 把信封渲染成 HTTP 响应（XML 为主，`f=json` 时给 JSON）。
//!
//! **状态码永远是 200**：Subsonic 的错误是「协议内错误」，写在
//! `<subsonic-response status="failed"><error code=…>` 里；用 HTTP 4xx/5xx 回
//! 反而会让一批客户端直接放弃解析。旧版 `subFail` 也是 200。
//!
//! Content-Type 只有两种：`text/xml; charset=utf-8`、`application/json; charset=utf-8`。
//! 别的头部一个都不加（旧版没加，客户端的缓存策略按 URL 走，不依赖我们）。

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use super::model::{Envelope, ToXml};
use super::xml::Xml;

/// Go `xml.Header`：注意结尾有换行。
pub const XML_PROLOG: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
pub const CONTENT_TYPE_XML: &str = "text/xml; charset=utf-8";
pub const CONTENT_TYPE_JSON: &str = "application/json; charset=utf-8";

/// Subsonic 错误码（规范 §"Error codes"；括号里是旧版实际用法）。
pub mod code {
    /// 通用错误（旧版：方法未实现）。
    pub const GENERIC: i32 = 0;
    /// 缺少必需参数（旧版：缺少 id）。
    pub const MISSING_PARAM: i32 = 10;
    /// 认证失败（用户名或口令错）。
    pub const AUTH_FAILED: i32 = 40;
    /// 服务端不接受 token 认证（需要明文口令）。本服务不会返回它。
    #[allow(dead_code)]
    pub const TOKEN_UNSUPPORTED: i32 = 41;
    /// 已认证但无权限（发别人歌单、查别人资料）。
    pub const NOT_AUTHORIZED: i32 = 50;
    /// 请求的资源不存在。
    pub const NOT_FOUND: i32 = 70;
}

/// 成功响应。
pub fn ok(env: Envelope, json: bool) -> Response {
    emit(&env, json)
}

/// 失败响应（HTTP 200 + `status="failed"`）。
pub fn fail(code: i32, message: &str, json: bool) -> Response {
    emit(&Envelope::failed(code, message), json)
}

fn emit(env: &Envelope, json: bool) -> Response {
    let (body, ctype) = if json {
        (to_json(env), CONTENT_TYPE_JSON)
    } else {
        (to_xml(env), CONTENT_TYPE_XML)
    };
    let mut resp = (StatusCode::OK, body).into_response();
    // from_static：两个常量都是 ASCII，不需要处理失败分支。
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    resp
}

/// XML 全文（带 prolog）。
pub fn to_xml(env: &Envelope) -> String {
    let mut x = Xml::new();
    x.raw(XML_PROLOG);
    env.to_xml(&mut x);
    x.into_string()
}

/// JSON：`{"subsonic-response":{…}}`。
///
/// 走 serde（模型上都有 `rename_all = "camelCase"` + `skip_serializing_if`），
/// 属性名与 XML 完全同名。旧版是 `json.NewEncoder` 直接编结构体，形状一致。
pub fn to_json(env: &Envelope) -> String {
    let wrapped = serde_json::json!({ "subsonic-response": env });
    match serde_json::to_string(&wrapped) {
        Ok(s) => s,
        // 结构体里没有 map 键、没有非字符串键，序列化不可能失败；真失败了也不能
        // panic——给一个客户端能解析的最小失败体。
        Err(_) => "{\"subsonic-response\":{\"status\":\"failed\",\"version\":\"1.16.1\",\
                  \"error\":{\"code\":0,\"message\":\"response encoding failed\"}}}"
            .to_string(),
    }
}

/// 二进制出口（封面）。404 用纯文本，与 Go `http.NotFound` 观感一致。
pub fn bytes_response(bytes: Vec<u8>, content_type: &'static str) -> Response {
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp
}

/// 原始字节响应加 `X-Content-Type-Options: nosniff`。
///
/// **Rust 扩展：Go 的 Subsonic 实现（`tingyu/subsonic*.go`）不发此头。**
/// 封面与音频都是「磁盘字节直接吐给浏览器 / 第三方壳子」，不声明 nosniff 时
/// 浏览器可能把上传的 SVG/HTML 封面嗅探成文档执行（同 t93 / t98）。
pub fn no_sniff(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    resp
}

/// 声明为 `image/svg+xml` 时叠沙箱 CSP（nosniff 挡不住「声明即 svg」的执行）。
pub fn svg_sandbox(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_has_prolog_and_single_root() {
        let s = to_xml(&Envelope::ok());
        assert!(s.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<subsonic-response "));
        assert_eq!(s.matches("<subsonic-response").count(), 1);
        assert_eq!(s.matches("</subsonic-response>").count(), 1);
    }

    #[test]
    fn json_wraps_envelope() {
        let s = to_json(&Envelope::ok());
        assert!(s.starts_with("{\"subsonic-response\":{"));
        assert!(s.contains("\"status\":\"ok\""));
        assert!(s.contains("\"version\":\"1.16.1\""));
        assert!(s.contains("\"type\":\"tingyu\""));
    }

    #[test]
    fn json_failure_keeps_error_object() {
        let s = to_json(&Envelope::failed(40, "Wrong username or credential"));
        assert!(s.contains("\"status\":\"failed\""));
        assert!(s.contains("\"code\":40"));
        assert!(!s.contains("serverVersion"));
    }
}
