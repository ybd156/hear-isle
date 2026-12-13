//! 测试用的本地 HTTP mock server。
//!
//! 只在 `#[cfg(test)]` 下编译。存在的理由：网络测试不该打公网（不稳定、要凭据、
//! 会拖慢 CI），但「探测直链」「下载队列」这两块的核心风险恰恰在真实 HTTP 语义
//! （Range、Content-Range、302、5xx 重试）。所以起一个真 TCP 服务，回放预置的
//! 原始响应字节，让 reqwest 走完整链路。
//!
//! 用法：
//! ```ignore
//! let srv = MockServer::start(vec![ok_audio(2048)]).await;
//! // 拿 srv.base() 拼 URL
//! // srv.requests() 看客户端到底发了什么头
//! ```

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 回放若干条原始响应（每个连接一条）。
pub struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockServer {
    /// 启动并返回地址；响应按顺序消费，用完后 listener 关闭。
    pub async fn start(responses: Vec<Vec<u8>>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        tokio::spawn(async move {
            for body in responses {
                let (mut sock, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let mut buf = vec![0u8; 8192];
                let mut seen = Vec::new();
                // 读到请求头结束即可（GET 没有 body）
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            seen.extend_from_slice(&buf[..n]);
                            if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if let Ok(mut log) = log.lock() {
                    log.push(String::from_utf8_lossy(&seen).to_string());
                }
                let _ = sock.write_all(&body).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        MockServer { addr, requests }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:PORT`
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// 客户端发来的原始请求（含头）。
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|v| v.clone()).unwrap_or_default()
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().map(|v| v.len()).unwrap_or(0)
    }
}

/// 起一个只回一次的服务，返回地址（任务自行结束）。
pub async fn serve_once(response: &str) -> SocketAddr {
    MockServer::start(vec![response.as_bytes().to_vec()])
        .await
        .addr()
}

/// 构造一个「整首音频」的 206 响应（Range 探测用）。
pub fn ranged_audio(ctype: &str, total: u64) -> Vec<u8> {
    format!(
        "HTTP/1.1 206 Partial Content\r\n\
         Content-Type: {ctype}\r\n\
         Content-Range: bytes 0-0/{total}\r\n\
         Content-Length: 1\r\n\
         Connection: close\r\n\r\nX"
    )
    .into_bytes()
}

/// 构造一个带完整 body 的 200 响应（下载用）。
pub fn full_body(ctype: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {ctype}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

/// 构造一个 302 跳转。
pub fn redirect(location: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 302 Found\r\n\
         Location: {location}\r\n\
         Content-Length: 0\r\n\
         Connection: close\r\n\r\n"
    )
    .into_bytes()
}

/// 构造一个错误状态响应。
pub fn status(code: u16, reason: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {code} {reason}\r\n\
         Content-Length: 0\r\n\
         Connection: close\r\n\r\n"
    )
    .into_bytes()
}

/// 构造一个 JSON 响应。
pub fn json(value: &str) -> Vec<u8> {
    full_body("application/json", value.as_bytes())
}
