//! 脚本获取：地址校验、镜像改写、抓正文、直链可用性探测。
//!
//! 抓脚本这一步的坑特别集中，所以单独成文件：
//! * 用户粘的地址经常是 GitHub 的「网页」而不是 raw（拿到 HTML 当 JS 跑，报错莫名其妙）；
//! * 国内访问 raw.githubusercontent.com 不稳，要能自动换 CDN；
//! * 有些源站只给 `musicapi.xxx/music/wy.php` 这种转发口，得能识别。

use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{HeaderValue, ACCEPT, USER_AGENT};
use reqwest::Client;

use crate::online::error::{ErrKind, OnlineError, OnlineResult};

/// 脚本正文上限：正常脚本 100KB 级，4MB 已经是宽松上限。
pub const MAX_SCRIPT_BYTES: usize = 4 * 1024 * 1024;
/// 抓脚本的超时。
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
/// 拼在 UA 后面的客户端标识（有些源站按 UA 限流）。
pub const LX_UA: &str = "tingyu/2.0";

/// 校验并归一化脚本地址。
///
/// 拒绝：空、多行（用户多粘了一段）、超长、非 http(s)、没有 host。
pub fn script_url(raw: &str) -> OnlineResult<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(OnlineError::new(ErrKind::Validation, "脚本地址不能为空"));
    }
    if s.chars().count() > 2048 {
        return Err(OnlineError::new(ErrKind::Validation, "脚本地址过长"));
    }
    if s.contains('\n') || s.contains('\r') {
        return Err(OnlineError::new(
            ErrKind::Validation,
            "脚本地址里不能有换行（是不是多粘了内容？）",
        ));
    }
    let lower = s.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(OnlineError::new(
            ErrKind::Validation,
            "脚本地址必须以 http:// 或 https:// 开头",
        ));
    }
    let rest = &s[s.find("://").map(|i| i + 3).unwrap_or(0)..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.trim().is_empty() {
        return Err(OnlineError::new(ErrKind::Validation, "脚本地址缺少域名"));
    }
    Ok(s.to_string())
}

/// GitHub raw 地址的镜像改写。
///
/// `https://raw.githubusercontent.com/<owner>/<repo>/<branch>/<rest>`
/// → jsDelivr（快、有缓存）与 ghproxy（直通）两份。
/// 其它域名的地址没有通用镜像，返回空。
pub fn script_mirrors(url: &str) -> Vec<String> {
    let lower = url.to_lowercase();
    let prefix = "https://raw.githubusercontent.com/";
    let prefix_http = "http://raw.githubusercontent.com/";
    let rest = if let Some(r) = lower.strip_prefix(prefix) {
        &url[url.len() - r.len()..]
    } else if let Some(r) = lower.strip_prefix(prefix_http) {
        &url[url.len() - r.len()..]
    } else {
        return Vec::new();
    };
    let parts: Vec<&str> = rest.splitn(4, '/').collect();
    if parts.len() < 4 {
        return Vec::new();
    }
    let (owner, repo, branch, path) = (parts[0], parts[1], parts[2], parts[3]);
    if [owner, repo, branch, path].iter().any(|p| p.trim().is_empty()) {
        return Vec::new();
    }
    vec![
        format!("https://cdn.jsdelivr.net/gh/{owner}/{repo}@{branch}/{path}"),
        format!("https://ghproxy.net/https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}"),
    ]
}

/// 源站转发口改写：`musicapi.haitangw.net/music/<src>.php`。
///
/// 部分脚本把「源站直链」写成自家转发域名，实际音频要从这些域名取。
pub fn mirror_url(original: &str) -> Option<String> {
    let lower = original.to_lowercase();
    let is_forward = ["yinyue.haitangw.net", "music.haitangw.cc", "175.27.166.236"]
        .iter()
        .any(|h| lower.contains(h));
    if !is_forward {
        return None;
    }
    // 从路径里猜源：/wy/xxx → wy
    let path = lower
        .split("://")
        .nth(1)
        .and_then(|r| r.find('/').map(|i| &r[i..]))
        .unwrap_or("");
    let src = path
        .trim_start_matches('/')
        .split(['/', '.'])
        .next()
        .filter(|s| super::types::source_key(s).is_some())
        .unwrap_or("wy");
    Some(format!("https://musicapi.haitangw.net/music/{src}.php?type=mp3"))
}

/// 抓脚本正文：先试镜像，再试原地址。
///
/// 返回 `(正文, 实际使用的地址)`。
pub async fn fetch_script(
    http: &Client,
    url: &str,
    max_bytes: usize,
    timeout: Duration,
) -> OnlineResult<(String, String)> {
    let url = script_url(url)?;
    let mut last_err: Option<OnlineError> = None;
    let mut candidates = script_mirrors(&url);
    candidates.push(url.clone());
    for cand in candidates {
        match fetch_script_body(http, &cand, max_bytes, timeout).await {
            Ok(body) => return Ok((body, cand)),
            Err(e) => {
                tracing::debug!(url = %cand, error = %e, "抓取 LX 脚本失败，换下一个地址");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| OnlineError::network("脚本下载失败")))
}

/// 抓一次正文（不做镜像改写）。
pub async fn fetch_script_body(
    http: &Client,
    url: &str,
    max_bytes: usize,
    timeout: Duration,
) -> OnlineResult<String> {
    let req = http
        .get(url)
        .header(USER_AGENT, HeaderValue::from_static(LX_UA))
        .header(ACCEPT, HeaderValue::from_static("*/*"));
    let resp = tokio::time::timeout(timeout, req.send())
        .await
        .map_err(|_| OnlineError::budget(format!("下载脚本超时（{}s）", timeout.as_secs())))?
        .map_err(|e| OnlineError::network(format!("下载脚本失败：{e}")))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(OnlineError::http_status(
            status.as_u16(),
            format!("脚本地址返回 HTTP {}", status.as_u16()),
        ));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(OnlineError::new(
                ErrKind::Validation,
                format!("脚本体积异常（{} 字节），拒绝加载", len),
            ));
        }
    }

    let mut body: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::time::timeout(timeout, stream.next())
            .await
            .map_err(|_| OnlineError::budget("下载脚本超时（读取正文）"))?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| OnlineError::network(format!("读取脚本失败：{e}")))?;
        if body.len() + chunk.len() > max_bytes {
            return Err(OnlineError::new(
                ErrKind::Validation,
                format!("脚本体积超过 {} 字节上限，拒绝加载", max_bytes),
            ));
        }
        body.extend_from_slice(&chunk);
    }

    let text = String::from_utf8_lossy(&body).to_string();
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(OnlineError::new(ErrKind::Validation, "脚本内容为空"));
    }
    if looks_like_html(&text) {
        return Err(OnlineError::new(
            ErrKind::Validation,
            "拿到的是网页而不是脚本，检查地址是否指向 .js 文件",
        ));
    }
    Ok(text)
}

/// 头部像不像 HTML（GitHub 的网页地址就会这样）。
pub fn looks_like_html(text: &str) -> bool {
    let head: String = text.chars().take(512).collect::<String>().to_lowercase();
    head.contains("<!doctype html") || head.contains("<html")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::mock;

    #[test]
    fn script_url_accepts_http_and_rejects_junk() {
        assert!(script_url(" https://a.test/x.js ").is_ok());
        assert_eq!(
            script_url("").unwrap_err().kind(),
            ErrKind::Validation
        );
        assert_eq!(
            script_url("ftp://a.test/x.js").unwrap_err().kind(),
            ErrKind::Validation
        );
        assert_eq!(
            script_url("https://a.test/x.js\nhttps://b.test/y.js")
                .unwrap_err()
                .kind(),
            ErrKind::Validation
        );
        assert_eq!(script_url("https://").unwrap_err().kind(), ErrKind::Validation);
        assert_eq!(
            script_url(&format!("https://a.test/{}", "x".repeat(2100)))
                .unwrap_err()
                .kind(),
            ErrKind::Validation
        );
    }

    #[test]
    fn mirrors_expand_github_raw() {
        let m = script_mirrors("https://raw.githubusercontent.com/user/repo/main/src/lx.js");
        assert_eq!(m.len(), 2);
        assert_eq!(
            m[0],
            "https://cdn.jsdelivr.net/gh/user/repo@main/src/lx.js"
        );
        assert!(m[1].starts_with("https://ghproxy.net/https://raw.githubusercontent.com/"));
        // 非 GitHub 没有镜像
        assert!(script_mirrors("https://a.test/x.js").is_empty());
        // 路径不够深也不硬拼
        assert!(script_mirrors("https://raw.githubusercontent.com/user/repo").is_empty());
    }

    #[test]
    fn forward_host_is_rewritten() {
        let m = mirror_url("https://yinyue.haitangw.net/wy/abc.mp3").unwrap();
        assert_eq!(m, "https://musicapi.haitangw.net/music/wy.php?type=mp3");
        let m = mirror_url("http://music.haitangw.cc/kg/xyz").unwrap();
        assert!(m.contains("/music/kg.php"));
        assert!(mirror_url("https://music.163.com/song.mp3").is_none());
        // 猜不出源就按 wy
        let m = mirror_url("https://yinyue.haitangw.net/unknown/a").unwrap();
        assert!(m.contains("/music/wy.php"));
    }

    #[test]
    fn html_detection() {
        assert!(looks_like_html("<!DOCTYPE html><html><body>hi"));
        assert!(looks_like_html("  \n<html lang=en>"));
        assert!(!looks_like_html("var lx = {};"));
    }

    #[tokio::test]
    async fn fetch_body_ok() {
        let srv = mock::MockServer::start(vec![mock::full_body(
            "application/javascript",
            b"lx.on('request', ()=>{})",
        )])
        .await;
        let http = Client::new();
        let body = fetch_script_body(
            &http,
            &format!("{}/lx.js", srv.base()),
            MAX_SCRIPT_BYTES,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(body.contains("lx.on"));
        let reqs = srv.requests();
        assert!(reqs[0].starts_with("GET /lx.js"), "{}", reqs[0]);
        assert!(reqs[0].to_lowercase().contains("user-agent: tingyu/2.0"));
    }

    #[tokio::test]
    async fn fetch_body_rejects_html_and_404() {
        let srv = mock::MockServer::start(vec![mock::full_body(
            "text/html",
            b"<!DOCTYPE html><html><body>github page",
        )])
        .await;
        let http = Client::new();
        let err = fetch_script_body(
            &http,
            &format!("{}/page", srv.base()),
            MAX_SCRIPT_BYTES,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
        assert!(err.message().contains("网页而不是脚本"), "{err}");

        let srv = mock::MockServer::start(vec![mock::status(404, "Not Found")]).await;
        let err = fetch_script_body(
            &http,
            &format!("{}/missing.js", srv.base()),
            MAX_SCRIPT_BYTES,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Http4xx);
    }

    #[tokio::test]
    async fn fetch_body_enforces_size_cap() {
        let srv = mock::MockServer::start(vec![mock::full_body(
            "application/javascript",
            b"0123456789",
        )])
        .await;
        let http = Client::new();
        let err = fetch_script_body(
            &http,
            &format!("{}/big.js", srv.base()),
            5,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
        assert!(err.message().contains("体积"), "{err}");
    }

    #[tokio::test]
    async fn fetch_script_ok_from_direct_url() {
        // 非 GitHub 地址只有「原地址」一跳：mock 是本机地址，不该生成
        // jsdelivr / ghproxy 镜像（那会打到真实外网，离线环境直接超时）
        let srv = mock::MockServer::start(vec![mock::full_body(
            "application/javascript",
            b"var ok=1",
        )])
        .await;
        let http = Client::new();
        let raw = format!("{}/lx.js", srv.base());
        let (body, used) = fetch_script(&http, &raw, MAX_SCRIPT_BYTES, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(body, "var ok=1");
        assert_eq!(used, raw);
    }
}
