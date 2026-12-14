//! Subsonic 认证：客户端三种写法 + OpenSubsonic apiKey。
//!
//! | 写法 | 参数 | 说明 |
//! |---|---|---|
//! | 明文口令 | `u=name&p=pass` | 规范允许，但明文过网 |
//! | 十六进制口令 | `u=name&p=enc:<hex>` | `p` 是口令字节的 hex |
//! | 加盐摘要 | `u=name&t=<md5>&s=<salt>` | `t = md5(明文口令 + s)` |
//! | API Key | `apiKey=<token>` | OpenSubsonic 扩展；本服务把它当长期 token |
//!
//! 另外保留旧版的三条兜底通道：`?token=`、`Authorization: Bearer`、
//! `Cookie: music-token`（飞牛/网页端登录后拿到的就是这套 token）。
//!
//! 加盐摘要必须用**明文口令**算，而库里只存 PBKDF2 摘要；明文由 `u.enc`
//! 提供——那是 infra::secret 封装的「可还原种子」，与旧版 `openSecret` 同义。
//! `enc` 为空（例如口令是从外部导入的、没有种子）时，token 认证直接判失败，
//! 不做任何降级猜测。

use axum::http::HeaderMap;
use tingyu_core::infra::{password, secret};
use tingyu_core::User;

use super::md5;
use super::params::Params;
use crate::state::AppState;

/// 认证通过后的身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth {
    pub user: String,
    pub admin: bool,
}

/// 入口。返回 `None` 表示「没通过」，由调用方回错误码 40。
/// 明文 / `enc:` 分支要跑一次 PBKDF2，所以整个入口是异步的。
pub async fn authenticate(st: &AppState, headers: &HeaderMap, p: &Params) -> Option<Auth> {
    // 1) OpenSubsonic apiKey：按长期 token 处理（无用户名）。
    if let Some(a) = via_api_key(st, p) {
        return Some(a);
    }
    // 2) 用户名 + 口令 / 加盐摘要。
    let name = p.first_of(&["u", "username"]);
    if !name.is_empty() {
        if let Some(u) = st.db.user(&name) {
            if password_ok(&u, p).await || token_ok(&u, p) {
                return Some(Auth {
                    user: u.name.clone(),
                    admin: u.admin,
                });
            }
        }
    }
    // 3) token 兜底（旧版行为：即使带了 u，也允许 Cookie/Bearer/?token 过关）。
    via_token(st, headers, p)
}

/// `?apiKey=`（OpenSubsonic）。本服务把 API Key 定义为「一条不过期的登录 token」，
/// 由 `POST /api/auth/login` 之外的管理入口签发后写进 tokens 表。
fn via_api_key(st: &AppState, p: &Params) -> Option<Auth> {
    let key = p.trimmed("apiKey");
    if key.is_empty() {
        return None;
    }
    st.token_user(&key).map(|u| Auth {
        user: u.name,
        admin: u.admin,
    })
}

fn via_token(st: &AppState, headers: &HeaderMap, p: &Params) -> Option<Auth> {
    for cand in token_candidates(headers, p) {
        if cand.is_empty() {
            continue;
        }
        if let Some(u) = st.token_user(&cand) {
            return Some(Auth {
                user: u.name,
                admin: u.admin,
            });
        }
    }
    None
}

/// 依次尝试三种载体：query `token` → `Authorization: Bearer` → `Cookie: music-token`。
fn token_candidates(headers: &HeaderMap, p: &Params) -> Vec<String> {
    let mut out = Vec::new();
    let q = p.trimmed("token");
    if !q.is_empty() {
        out.push(q);
    }
    if let Some(h) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(rest) = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")) {
            out.push(rest.trim().to_string());
        }
    }
    if let Some(c) = headers.get("cookie").and_then(|v| v.to_str().ok()) {
        for part in c.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("music-token=") {
                out.push(v.trim().trim_matches('"').to_string());
            }
        }
    }
    out
}

/// 明文 / `enc:<hex>` 口令校验。PBKDF2 跑在阻塞线程池（见 `password::verify_async`）。
async fn password_ok(u: &User, p: &Params) -> bool {
    let raw = p.first_of(&["p", "password"]);
    if raw.is_empty() {
        return false;
    }
    let plain = decode_password(&raw);
    password::verify_async(&u.salt, &u.hash, &plain).await
}

/// `p=enc:<hex>` → 口令明文。其余形态原样返回。
pub fn decode_password(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(hex_part) = raw.strip_prefix("enc:") {
        if let Ok(bytes) = hex::decode(hex_part.trim()) {
            return String::from_utf8_lossy(&bytes).to_string();
        }
    }
    raw.to_string()
}

/// `t=md5(明文口令 + s)` 校验。
fn token_ok(u: &User, p: &Params) -> bool {
    let t = p.trimmed("t");
    if t.is_empty() || u.enc.trim().is_empty() {
        return false;
    }
    let Some(seed) = secret::open_secret(&u.enc) else {
        return false;
    };
    let salt = p.trimmed("s");
    verify_salted_token(&seed, &salt, &t)
}

/// 纯函数版本，便于单测：`want == md5(seed + salt)`。
pub fn verify_salted_token(seed: &str, salt: &str, want: &str) -> bool {
    let want = want.trim().to_ascii_lowercase();
    if want.len() != 32 {
        return false;
    }
    let got = md5::hex_digest(format!("{seed}{salt}").as_bytes());
    password::ct_eq(got.as_bytes(), want.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salted_token_matches_client_algorithm() {
        let seed = "s3cret";
        let salt = "abc123";
        let want = md5::hex_digest(b"s3cretabc123");
        assert!(verify_salted_token(seed, salt, &want));
        assert!(verify_salted_token(seed, salt, &want.to_uppercase()));
        assert!(!verify_salted_token(seed, "other", &want));
        assert!(!verify_salted_token("wrong", salt, &want));
    }

    #[test]
    fn salted_token_rejects_short_or_non_hex() {
        assert!(!verify_salted_token("a", "b", "deadbeef"));
        assert!(!verify_salted_token("a", "b", "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"));
    }

    #[test]
    fn enc_prefix_is_hex_decoded() {
        assert_eq!(decode_password("enc:70617373"), "pass");
        assert_eq!(decode_password("enc:zz"), "enc:zz");
        assert_eq!(decode_password("plain"), "plain");
        assert_eq!(decode_password("  plain  "), "plain");
    }

    #[test]
    fn enc_password_with_utf8_bytes() {
        // 中文口令的 UTF-8 字节 hex
        assert_eq!(decode_password("enc:e5af86e7a081"), "密码");
    }

    #[test]
    fn token_candidates_order() {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer tok2".parse().unwrap());
        h.insert("cookie", "a=1; music-token=tok3; b=2".parse().unwrap());
        let p = Params::parse("token=tok1");
        assert_eq!(token_candidates(&h, &p), vec!["tok1", "tok2", "tok3"]);
    }
}
