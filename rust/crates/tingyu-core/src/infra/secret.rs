//! 口令字段的可逆封装（对应 Go 的 secret.go）。
//!
//! `User.Enc` 的存储格式演进：
//!
//! ```text
//! 老库：base64(明文)                        —— 拿到 library.json 就能直接读出密码
//! 新库："v2:" + base64(nonce||AES-256-GCM)  —— 还需要同目录的 secret.key
//! ```
//!
//! Subsonic 的 `t=md5(password+salt)` 与兼容层的校验都要求服务端能还原明文，
//! 所以这里是「加密存储」而不是不可逆哈希。真正的保护来自两点：库文件 0600、
//! 密钥单独成文件（0600）且不随 library.json 一起传播。
//!
//! 密钥不可用时（目录只读、生成失败）**退回 base64**：宁可存储强度退回老样子，
//! 也不能让用户设不了密码 —— 这是 Go 版明确的产品取舍。

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::infra::aesgcm::{gcm_open, gcm_seal, GCM_NONCE_LEN};
use crate::infra::atomicfile::write_file_atomic;
use crate::infra::b64;

pub const SECRET_PREFIX: &str = "v2:";
pub const KEY_LEN: usize = 32;
pub const KEY_FILE: &str = "secret.key";

/// 持有密钥的封装器。生产代码用全局实例（见文件末尾），测试用独立实例避免互相污染。
#[derive(Debug, Clone, Default)]
pub struct SecretBox {
    key: Option<[u8; KEY_LEN]>,
}

impl SecretBox {
    pub fn new() -> Self {
        Self { key: None }
    }

    pub fn with_key(key: [u8; KEY_LEN]) -> Self {
        Self { key: Some(key) }
    }

    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// 读取（必要时生成）`dir/secret.key`。返回 `(路径, 是否新生成)`。
    ///
    /// 必须在读库之前调用：老库迁移与口令校验都依赖它。
    pub fn load_or_create(&mut self, dir: &str) -> io::Result<(PathBuf, bool)> {
        if dir.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "数据目录为空",
            ));
        }
        let path = PathBuf::from(dir).join(KEY_FILE);
        let mut created = false;
        let key = match fs::read(&path) {
            Ok(b) if b.len() == KEY_LEN => {
                let mut k = [0u8; KEY_LEN];
                k.copy_from_slice(&b);
                k
            }
            _ => {
                let mut k = [0u8; KEY_LEN];
                rand::Rng::fill(&mut rand::thread_rng(), &mut k[..]);
                write_file_atomic(dir, KEY_FILE, &k, 0o600)?;
                created = true;
                k
            }
        };
        self.key = Some(key);
        Ok((path, created))
    }

    /// 把明文口令加密成库文件里的 `Enc` 字段。
    pub fn seal(&self, plain: &str) -> String {
        let key = match self.key {
            Some(k) => k,
            None => return b64::encode(plain.as_bytes()),
        };
        let mut nonce = [0u8; GCM_NONCE_LEN];
        rand::Rng::fill(&mut rand::thread_rng(), &mut nonce[..]);
        match gcm_seal(&key, &nonce, plain.as_bytes()) {
            Some(body) => {
                let mut raw = Vec::with_capacity(GCM_NONCE_LEN + body.len());
                raw.extend_from_slice(&nonce);
                raw.extend_from_slice(&body);
                format!("{SECRET_PREFIX}{}", b64::encode(&raw))
            }
            None => b64::encode(plain.as_bytes()),
        }
    }

    /// 还原 `Enc`；`None` 表示没拿到明文（空串 / 坏数据 / 缺密钥）。
    pub fn open(&self, blob: &str) -> Option<String> {
        if blob.is_empty() {
            return None;
        }
        if let Some(rest) = blob.strip_prefix(SECRET_PREFIX) {
            let key = self.key?;
            let raw = b64::decode(rest)?;
            if raw.len() < GCM_NONCE_LEN {
                return None;
            }
            let (nonce, body) = raw.split_at(GCM_NONCE_LEN);
            let plain = gcm_open(&key, nonce, body)?;
            return String::from_utf8(plain).ok();
        }
        // 老库的 base64(明文)：迁移与校验共用这一条路径
        let raw = b64::decode(blob)?;
        if raw.is_empty() {
            return None;
        }
        String::from_utf8(raw).ok()
    }
}

/// 这条 `Enc` 是否还是老格式（未加密），迁移时用。
pub fn needs_seal(blob: &str) -> bool {
    !blob.is_empty() && !blob.starts_with(SECRET_PREFIX)
}

// ---------------- 进程级实例 ----------------

static GLOBAL_KEY: Mutex<Option<[u8; KEY_LEN]>> = Mutex::new(None);

fn global_set(key: Option<[u8; KEY_LEN]>) {
    let mut guard = GLOBAL_KEY.lock().unwrap_or_else(|e| e.into_inner());
    *guard = key;
}

fn global_get() -> Option<[u8; KEY_LEN]> {
    *GLOBAL_KEY.lock().unwrap_or_else(|e| e.into_inner())
}

/// 对应 Go 的 `loadSecretKey`：读不到或长度不对就重新生成并落盘。
pub fn load_secret_key(dir: &str) -> io::Result<()> {
    let mut sb = SecretBox::new();
    sb.load_or_create(dir)?;
    global_set(sb.key);
    Ok(())
}

/// 直接注入密钥（测试与迁移工具用）。
pub fn set_secret_key(key: [u8; KEY_LEN]) {
    global_set(Some(key));
}

pub fn clear_secret_key() {
    global_set(None);
}

/// 加密口令字段；无密钥时退回 base64。
pub fn seal_secret(plain: &str) -> String {
    let sb = SecretBox {
        key: global_get(),
    };
    sb.seal(plain)
}

/// 还原口令字段。
pub fn open_secret(blob: &str) -> Option<String> {
    let sb = SecretBox {
        key: global_get(),
    };
    sb.open(blob)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-infra-secret-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().to_string()
    }

    #[test]
    fn seal_and_open_roundtrip() {
        let sb = SecretBox::with_key([7u8; KEY_LEN]);
        let blob = sb.seal("p@ssw0rd-音乐");
        assert!(blob.starts_with(SECRET_PREFIX));
        assert_eq!(sb.open(&blob).as_deref(), Some("p@ssw0rd-音乐"));
        // 每次 nonce 不同
        assert_ne!(blob, sb.seal("p@ssw0rd-音乐"));
    }

    #[test]
    fn without_key_falls_back_to_base64() {
        let sb = SecretBox::new();
        let blob = sb.seal("plainpass");
        assert!(!blob.starts_with(SECRET_PREFIX));
        assert_eq!(blob, b64::encode(b"plainpass"));
        // 老格式能被同一路径读回
        assert_eq!(sb.open(&blob).as_deref(), Some("plainpass"));
        assert!(needs_seal(&blob));
    }

    #[test]
    fn v2_blob_needs_key() {
        let sealed = SecretBox::with_key([3u8; KEY_LEN]).seal("x");
        let other = SecretBox::with_key([4u8; KEY_LEN]);
        assert!(other.open(&sealed).is_none(), "换密钥必须解不开");
        assert!(SecretBox::new().open(&sealed).is_none());
        assert!(!needs_seal(&sealed));
    }

    #[test]
    fn empty_and_garbage_are_refused() {
        let sb = SecretBox::with_key([1u8; KEY_LEN]);
        assert!(sb.open("").is_none());
        assert!(sb.open("v2:!!!!").is_none());
        assert!(sb.open("v2:").is_none());
        assert!(sb.open("not-base64!!").is_none());
    }

    #[test]
    fn key_file_is_created_and_reloaded() {
        let dir = tmpdir("keyfile");
        let mut sb = SecretBox::new();
        let (path, created) = sb.load_or_create(&dir).unwrap();
        assert!(created);
        assert_eq!(fs::read(&path).unwrap().len(), KEY_LEN);
        let blob = sb.seal("hello");
        let mut sb2 = SecretBox::new();
        let (_, created2) = sb2.load_or_create(&dir).unwrap();
        assert!(!created2, "第二次必须复用已有密钥");
        assert_eq!(sb2.open(&blob).as_deref(), Some("hello"));
    }

    #[test]
    fn corrupt_key_file_is_replaced() {
        let dir = tmpdir("corrupt");
        fs::write(PathBuf::from(&dir).join(KEY_FILE), b"short").unwrap();
        let mut sb = SecretBox::new();
        let (_, created) = sb.load_or_create(&dir).unwrap();
        assert!(created);
        assert_eq!(
            fs::read(PathBuf::from(&dir).join(KEY_FILE)).unwrap().len(),
            KEY_LEN
        );
    }

    #[test]
    fn global_instance_roundtrip() {
        clear_secret_key();
        let blob = seal_secret("global-pass");
        assert_eq!(open_secret(&blob).as_deref(), Some("global-pass"));
        set_secret_key([9u8; KEY_LEN]);
        let sealed = seal_secret("global-pass");
        assert!(sealed.starts_with(SECRET_PREFIX));
        assert_eq!(open_secret(&sealed).as_deref(), Some("global-pass"));
        clear_secret_key();
    }
}
