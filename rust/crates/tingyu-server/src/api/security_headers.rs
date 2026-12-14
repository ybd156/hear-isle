//! 出口安全头兜底：给**每一个**出口补 `X-Content-Type-Options: nosniff`。
//!
//! # 为什么必须是中间件，而不是各 handler 自己补
//!
//! t97 审出来的是一类「按分支补头」的漏法：`compat/fnos/envelope.rs` 只给**纯文本
//! 错误**加了 `nosniff`，**JSON 信封没加**。于是同一次请求，正常路径回
//! `application/json` 且**没有** `nosniff`，出错路径回 `text/plain` 且**有**
//! `nosniff`——安全头取决于走到了哪个分支。这类漏法靠「每个 handler 记得加」是补不
//! 完的（117 条原生 `/api/*` + 飞牛兼容层 ~100 条 + Subsonic + 静态资源 + 两处兜底
//! 404），所以统一在**最外层**做一次：`main.rs::build_router` 里 `.layer(...)`，位置
//! 在 `merge(api::router())` / `merge(compat::router())` 与 `fallback(...)` 之后，
//! 因此所有出口都在层内。
//!
//! # 语义（三条，改之前先读）
//!
//! 1. **已存在的不覆盖**：`compat/fnos/*`、`compat/subsonic/respond.rs`、
//!    `media_api.rs`、`share.rs` 里 t98 显式加过 `nosniff` 的地方保持原值
//!    （哪天有人把它改成别的策略值，也不该被这层压回 `nosniff`）；并且**不会出现
//!    两份**——`insert` 仅在 `contains_key` 为假时调用，单测逐条断言 `get_all` 计数
//!    为 1。
//! 2. **没有例外，音频流也一样加**（t102 真机复核后改的口径）。原设计想把
//!    `audio/*` 放行，理由不外乎「`nosniff` 对音频没安全收益」「`206` 少一个头更稳」；
//!    真机一测就否掉了这个例外：Subsonic `/rest/stream.view` 的 `206 audio/wav`
//!    **本来就带** `nosniff`（`media_api.rs` 的流式出口，t98 显式加过），而原生
//!    `/api/stream/<id>` 的 `206 audio/wav` **不带**——同一种字节流、两个前端、
//!    两种响应头。这种「同一个语义按入口分叉」正是 t97 审出来的那类漏法，
//!    比「音频多一个无害的头」糟得多。而且 Go 的 `securityHeaders`（`tingyu/api.go:316-342`）
//!    是对**所有响应** `Set` 的，音频也带，所以补齐也是对齐 Go。
//!    安全性上无额外代价：只改响应头、不动 body 与状态码，`206` 的
//!    `Content-Range`/`Content-Length` 一个字节都不碰（单测钉住）。
//! 3. **兜底与静态也在内**：JSON 兜底 404（`接口不存在：…`）、SPA 兜底
//!    （`web::not_found`）、`/`、`/tingyu-web.js`、`*.wasm` 都经过这层。

use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

/// 缺省补的值。`nosniff` 的语义是「别按内容嗅探 Content-Type」，对 JSON/XML/HTML
/// 都有意义（能挡掉「`text/plain` 被嗅探成 HTML」这类老攻击面）。
const NOSNIFF: &str = "nosniff";

/// 中间件本体：不写响应体、不改状态码，只在缺头时补一行。
pub async fn nosniff(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    apply(&mut resp);
    resp
}

/// 头处理逻辑单独抽出来，是为了让单测能直接喂**合成响应**：
/// 不必起完整 app，也不必为每条分支造真实请求。
pub fn apply(resp: &mut Response) {
    // 已有值 → 原样保留（t98 显式加的那些不再被碰）。
    if resp.headers().contains_key(header::X_CONTENT_TYPE_OPTIONS) {
        return;
    }
    resp.headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static(NOSNIFF));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    fn resp(ct: Option<&'static str>, status: StatusCode, existing: Option<&'static str>) -> Response {
        let mut b = axum::http::Response::builder().status(status);
        if let Some(ct) = ct {
            b = b.header(header::CONTENT_TYPE, ct);
        }
        if let Some(v) = existing {
            b = b.header(header::X_CONTENT_TYPE_OPTIONS, v);
        }
        b.body(Body::empty()).expect("造响应")
    }

    fn get_all(r: &Response) -> Vec<String> {
        r.headers()
            .get_all(header::X_CONTENT_TYPE_OPTIONS)
            .iter()
            .map(|v| v.to_str().unwrap_or("<非 ASCII>").to_string())
            .collect()
    }

    /// 普通出口（JSON / HTML / XML / 404）都要有，且**只有一份**。
    #[test]
    fn non_audio_exits_get_exactly_one_nosniff() {
        for (ct, status) in [
            (Some("application/json; charset=utf-8"), StatusCode::OK),
            (Some("application/json; charset=utf-8"), StatusCode::NOT_FOUND),
            (Some("text/xml; charset=utf-8"), StatusCode::OK),
            (Some("text/html; charset=utf-8"), StatusCode::NOT_FOUND),
            (Some("image/jpeg"), StatusCode::OK),
            (Some("application/wasm"), StatusCode::OK),
            (None, StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let mut r = resp(ct, status, None);
            apply(&mut r);
            assert_eq!(
                get_all(&r),
                vec!["nosniff".to_string()],
                "ct={ct:?} status={status} 必须恰好一份 nosniff"
            );
        }
    }

    /// 已有值原样保留，不覆盖、不追加第二份（t98 显式加过的那些）。
    #[test]
    fn existing_header_is_preserved_without_duplication() {
        let mut r = resp(Some("text/plain; charset=utf-8"), StatusCode::FORBIDDEN, Some("nosniff"));
        apply(&mut r);
        assert_eq!(get_all(&r), vec!["nosniff".to_string()], "不能变成两份");
    }

    /// 音频流（含 `206`）与普通出口同权：补齐、且只补一份。
    /// 这条是 t102 真机复核后**改过**的判据——原来的「音频放行」导致 Subsonic 带、原生不带。
    #[test]
    fn audio_streams_get_the_same_header() {
        for ct in [
            "audio/mpeg",
            "AUDIO/MPEG",
            "audio/mp4; codecs=mp4a",
            "audio/wav",
            "audio/flac",
        ] {
            let mut r = resp(Some(ct), StatusCode::PARTIAL_CONTENT, None);
            apply(&mut r);
            assert_eq!(
                get_all(&r),
                vec!["nosniff".to_string()],
                "ct={ct} 206 音频也必须恰好一份 nosniff（与 Subsonic 流式出口一致）"
            );
        }
        // `206` 的分段头不受影响：应用层只插一行头。
        let mut r = resp(Some("audio/wav"), StatusCode::PARTIAL_CONTENT, None);
        r.headers_mut()
            .insert(header::CONTENT_RANGE, HeaderValue::from_static("bytes 0-15/8044"));
        apply(&mut r);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 0-15/8044");
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    }

    /// 走一遍真正的中间件（不是只调 `apply`）：证明 `from_fn` 接法在 axum 0.7 下
    /// 语义正确——响应头被改、状态码与 body 不被改。
    #[tokio::test]
    async fn middleware_layer_rewrites_headers_only() {
        async fn plain() -> &'static str {
            "hello"
        }
        async fn audio() -> impl axum::response::IntoResponse {
            ([(header::CONTENT_TYPE, "audio/mpeg")], b"ID3".to_vec())
        }

        let app = Router::new()
            .route("/plain", get(plain))
            .route("/audio", get(audio))
            .layer(axum::middleware::from_fn(nosniff));

        let r = app
            .clone()
            .oneshot(Request::get("/plain").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(get_all(&r), vec!["nosniff".to_string()]);

        let r = app
            .oneshot(Request::get("/audio").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "audio/mpeg", "CT 不被改");
        assert_eq!(get_all(&r), vec!["nosniff".to_string()], "音频出口同样补齐");
        let body = axum::body::to_bytes(r.into_body(), 16).await.unwrap();
        assert_eq!(&body[..], b"ID3", "body 不被改");
    }
}
