//! 口令摘要（对应 Go 的 password.go）。
//!
//! 存储格式：`pbkdf2$<迭代次数>$<salt-hex>$<derived-key-hex>`。
//!
//! 为什么不是单轮 sha1：旧实现是 `sha1(salt+":"+pw)`，GPU 上每秒几十亿次，
//! 库里文件 0600 也挡不住离线爆破（用户拿到 library.json 就等于拿到明文）。
//! 迭代次数写在存储串里，以后调高不影响旧口令校验；旧格式仍然能登录，
//! 成功登录时由调用方透明升级成新格式，不需要用户改密。
//!
//! 迭代次数取 210000：OWASP 对 PBKDF2-HMAC-SHA256 的下限是 600000，
//! 这里是「树莓派级 NAS 上 ~90ms/次」与抗爆破之间的折中。

use crate::infra::sha256::pbkdf2_hmac_sha256;

pub const PBKDF2_ITERATIONS: u32 = 210_000;
pub const PBKDF2_KEY_LEN: usize = 32;
pub const PBKDF2_PREFIX: &str = "pbkdf2$";
/// 校验时接受的迭代次数上界：防止被恶意构造的超大迭代次数拖死 CPU。
pub const PBKDF2_MAX_ITERATIONS: u32 = 5_000_000;

/// 生成新格式摘要（自带 16 字节随机盐）。
pub fn hash(pw: &str) -> String {
    let mut salt = [0u8; 16];
    rand::Rng::fill(&mut rand::thread_rng(), &mut salt[..]);
    hash_with_salt(pw, &salt)
}

/// 用给定盐生成新格式摘要（迁移脚本与测试用）。
pub fn hash_with_salt(pw: &str, salt: &[u8]) -> String {
    hash_with_params(pw, salt, PBKDF2_ITERATIONS)
}

pub fn hash_with_params(pw: &str, salt: &[u8], iter: u32) -> String {
    let dk = pbkdf2_hmac_sha256(pw.as_bytes(), salt, iter, PBKDF2_KEY_LEN);
    format!(
        "{}{}${}${}",
        PBKDF2_PREFIX,
        iter,
        hex::encode(salt),
        hex::encode(dk)
    )
}

/// 旧格式：单轮 `sha1(salt + ":" + pw)` 的十六进制。
pub fn legacy_hash(salt: &str, pw: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(format!("{salt}:{pw}").as_bytes());
    hex::encode(h.finalize())
}

/// 校验口令。`salt` 只在旧格式（单轮 sha1）里用得上。
pub fn verify(salt: &str, stored: &str, pw: &str) -> bool {
    if stored.is_empty() {
        return false;
    }
    if let Some(rest) = stored.strip_prefix(PBKDF2_PREFIX) {
        let parts: Vec<&str> = rest.split('$').collect();
        if parts.len() != 3 {
            return false;
        }
        let iter: u32 = match parts[0].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        if iter < 1 || iter > PBKDF2_MAX_ITERATIONS {
            return false;
        }
        let salt = match hex::decode(parts[1]) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let want = match hex::decode(parts[2]) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if want.is_empty() {
            return false;
        }
        let got = pbkdf2_hmac_sha256(pw.as_bytes(), &salt, iter, want.len());
        return ct_eq(&got, &want);
    }
    // 旧格式：单轮 sha1(salt+":"+pw)
    ct_eq(stored.as_bytes(), legacy_hash(salt, pw).as_bytes())
}

/// 这条摘要是不是旧格式（登录成功后据此透明升级）。
pub fn needs_upgrade(stored: &str) -> bool {
    !stored.is_empty() && !stored.starts_with(PBKDF2_PREFIX)
}

/// 常量时间比较，等价于 Go 的 `subtle.ConstantTimeCompare`。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 弱口令表：与 Go 版逐条对齐。
const WEAK_PASSWORDS: [&str; 12] = [
    "admin",
    "admin123",
    "administrator",
    "password",
    "password1",
    "12345678",
    "123456789",
    "1234567890",
    "qwertyui",
    "tingyu",
    "feiniu",
    "music",
];

/// 弱口令判定：短于 8 个字符，或命中内置表（大小写不敏感）。
///
/// 注意：Go 版用字节长度，这里用字符数；中文口令在 Rust 侧更宽松一档，
/// 与 model.rs 里的同名实现保持一致。
pub fn is_weak_password(pw: &str) -> bool {
    let s = pw.trim().to_lowercase();
    if s.chars().count() < 8 {
        return true;
    }
    WEAK_PASSWORDS.contains(&s.as_str())
}

/// 一次性写好口令相关的三个字段：新格式摘要、清空旧 salt、可逆副本。
/// 返回 `(hash, enc, weak)`，由调用方填进 `User`。
pub fn set_password_fields(pw: &str) -> (String, String, bool) {
    (
        hash(pw),
        crate::infra::secret::seal_secret(pw),
        is_weak_password(pw),
    )
}

/// 异步包装：把 PBKDF2 校验挪到 tokio 阻塞线程池。
///
/// `verify()` 是纯 CPU 的 210_000 轮 PBKDF2-SHA256：release 实测约 90ms，
/// debug 构建约 4s（无优化 + 纯 Rust 实现）。直接在 async handler 里调用会
/// 占死一个 worker —— 并发登录时同进程的其它请求被饿死（t63 实测
/// `/api/tracks` 偶发 4443ms）。所有请求路径因此一律走这个入口。
///
/// 阻塞池任务抛 panic 时退回调用线程重算，宁可慢也不放行/误拒。
pub async fn verify_async(salt: &str, stored: &str, pw: &str) -> bool {
    let (s, h, p) = (salt.to_owned(), stored.to_owned(), pw.to_owned());
    match tokio::task::spawn_blocking(move || verify(&s, &h, &p)).await {
        Ok(ok) => ok,
        Err(err) => {
            tracing::warn!(%err, "口令校验的阻塞任务失败，退回调用线程重算");
            verify(salt, stored, pw)
        }
    }
}

/// `set_password_fields()` 的异步包装：建用户 / 改密 / 重置 / 透明升级
/// 都要算一次完整 PBKDF2，同样不能占着 worker。语义与同步版逐项一致。
pub async fn set_password_fields_async(pw: &str) -> (String, String, bool) {
    let p = pw.to_owned();
    match tokio::task::spawn_blocking(move || set_password_fields(&p)).await {
        Ok(v) => v,
        Err(err) => {
            tracing::warn!(%err, "口令摘要的阻塞任务失败，退回调用线程重算");
            set_password_fields(pw)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_has_expected_shape() {
        let h = hash("correct horse battery staple");
        let parts: Vec<&str> = h.split('$').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "pbkdf2");
        assert_eq!(parts[1], PBKDF2_ITERATIONS.to_string());
        assert_eq!(parts[2].len(), 32); // 16 字节盐的 hex
        assert_eq!(parts[3].len(), 64); // 32 字节 dk 的 hex
    }

    #[test]
    fn verify_roundtrip() {
        let h = hash_with_salt("s3cret-pass", b"0123456789abcdef");
        assert!(verify("", &h, "s3cret-pass"));
        assert!(!verify("", &h, "s3cret-pas"));
        assert!(!verify("", &h, ""));
        assert!(!verify("", "", "s3cret-pass"));
    }

    #[test]
    fn salt_changes_digest() {
        let a = hash_with_salt("same", b"aaaaaaaaaaaaaaaa");
        let b = hash_with_salt("same", b"bbbbbbbbbbbbbbbb");
        assert_ne!(a, b);
        assert!(verify("", &a, "same"));
        assert!(verify("", &b, "same"));
    }

    #[test]
    fn malformed_digests_are_refused() {
        assert!(!verify("", "pbkdf2$210000$zz$zz", "x"));
        assert!(!verify("", "pbkdf2$abc$00$00", "x"));
        assert!(!verify("", "pbkdf2$0$00$00", "x"));
        assert!(!verify("", "pbkdf2$9999999$00$00", "x"));
        assert!(!verify("", "pbkdf2$210000$00", "x")); // 段数不足
        assert!(!verify("", "pbkdf2$210000$00$", "x")); // 空 dk
    }

    #[test]
    fn legacy_sha1_still_logs_in() {
        let stored = legacy_hash("saltysalt", "oldpass");
        assert!(verify("saltysalt", &stored, "oldpass"));
        assert!(!verify("saltysalt", &stored, "oldpass2"));
        assert!(!verify("othersalt", &stored, "oldpass"));
        assert!(needs_upgrade(&stored));
        assert!(!needs_upgrade(&hash("x")));
        assert!(!needs_upgrade(""));
    }

    #[test]
    fn small_iteration_digest_verifies() {
        // 迭代次数写在串里：调低后旧口令仍可校验（这里用 1000 让测试快）
        let h = hash_with_params("pw", b"salt", 1000);
        assert!(h.starts_with("pbkdf2$1000$"));
        assert!(verify("", &h, "pw"));
        assert!(!verify("", &h, "pw "));
    }

    #[test]
    fn weak_password_table_matches_go() {
        for pw in WEAK_PASSWORDS {
            assert!(is_weak_password(pw), "{pw} 应判为弱口令");
        }
        assert!(is_weak_password("ADMIN"));
        assert!(is_weak_password("short")); // < 8
        assert!(is_weak_password("  admin  ")); // 先 trim
        assert!(!is_weak_password("Tingyu-Music-2026"));
        assert!(!is_weak_password("a-longer-passphrase"));
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }

    // 异步包装必须与同步版逐项等价：它只是换个线程跑，不是另一套算法。
    #[tokio::test]
    async fn verify_async_matches_sync_semantics() {
        let h = hash_with_params("s3cret-pass", b"0123456789abcdef", 1000);
        assert!(verify_async("", &h, "s3cret-pass").await);
        assert!(!verify_async("", &h, "s3cret-pas").await);
        assert!(!verify_async("", "", "s3cret-pass").await);
        // 旧 sha1 摘要走 legacy 分支，同步/异步结论一致。
        let legacy = legacy_hash("0123456789abcdef", "s3cret-pass");
        assert_eq!(
            verify_async("0123456789abcdef", &legacy, "s3cret-pass").await,
            verify("0123456789abcdef", &legacy, "s3cret-pass")
        );
    }

    #[tokio::test]
    async fn set_password_fields_async_matches_sync() {
        // 盐是随机的，所以两次摘要的字符串必然不同 —— 只比对「能被验回 + 同形」。
        let (hash_a, enc_a, weak_a) = set_password_fields("admin");
        let (hash_b, enc_b, weak_b) = set_password_fields_async("admin").await;
        assert_eq!(enc_a, enc_b);
        assert_eq!(weak_a, weak_b);
        assert!(weak_b, "admin 属于内置弱口令表");
        assert!(verify("", &hash_a, "admin"));
        assert!(verify("", &hash_b, "admin"));
        let parts: Vec<&str> = hash_b.split('$').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "pbkdf2");
        assert_eq!(parts[1], PBKDF2_ITERATIONS.to_string());
    }
}
