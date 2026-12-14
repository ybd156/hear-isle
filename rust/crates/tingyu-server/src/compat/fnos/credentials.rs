//! 飞牛客户端的口令校验。
//!
//! 飞牛 App 传的是 `sha256(明文)` 的 64 位小写 hex，而听屿本体的口令用的是
//! `pbkdf2$…`（老库是 `sha1(salt:pw)`）——两种摘要不可互推。所以这里维护一份
//! **只是速查用的** 摘要旁挂文件 `<data>/fnos-cred.json`：
//!
//! - 任何一次「明文已知」的时机（初始化管理员、本体登录、改密）都顺手记一条
//!   `sha256(明文)`；
//! - 飞牛登录时拿提交的 hex 去比对；
//! - 旁挂文件缺失不影响本体登录，只是该账号还没在飞牛侧登录过。
//!
//! 明文本身从不落盘，落盘的只有摘要。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tingyu_core::infra::password;
use tingyu_core::infra::sha256::sha256;

/// 旁挂文件名（放在数据目录里，跟 `library.json` 平级）。
pub const FILE: &str = "fnos-cred.json";

/// 串行化读改写，避免两个登录请求同时写坏文件。
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredFile {
    #[serde(default)]
    users: BTreeMap<String, String>,
}

fn load(data_dir: &Path) -> CredFile {
    let p = data_dir.join(FILE);
    match std::fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => CredFile::default(),
    }
}

fn store(data_dir: &Path, f: &CredFile) {
    let p = data_dir.join(FILE);
    let Ok(text) = serde_json::to_string_pretty(f) else {
        return;
    };
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// `sha256(明文)` 的小写 hex。
pub fn digest_hex(plain: &str) -> String {
    hex::encode(sha256(plain.as_bytes()))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 记下某账号的 `sha256(明文)`。空口令直接忽略。
pub fn remember(data_dir: &Path, name: &str, plain: &str) {
    let name = name.trim();
    if name.is_empty() || plain.is_empty() {
        return;
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = load(data_dir);
    let d = digest_hex(plain);
    if f.users.get(name).map(|v| v == &d).unwrap_or(false) {
        return;
    }
    f.users.insert(name.to_string(), d);
    store(data_dir, &f);
}

/// 读某账号已登记的摘要。
pub fn stored(data_dir: &Path, name: &str) -> Option<String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load(data_dir).users.get(name.trim()).cloned()
}

/// 用户被删/改密时清掉旁挂摘要。
pub fn forget(data_dir: &Path, name: &str) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = load(data_dir);
    if f.users.remove(name.trim()).is_some() {
        store(data_dir, &f);
    }
}

/// 校验飞牛登录提交的 `password` 字段。
///
/// - 64 位 hex：按 sha256 摘要比对；
/// - 其它：当成明文走本体口令校验，成功后把摘要记下来（下次飞牛登录就能直接用）。
pub fn verify(data_dir: &Path, user: &tingyu_core::User, submitted: &str) -> bool {
    let sub = submitted.trim();
    if sub.is_empty() {
        return false;
    }
    if is_hex64(sub) {
        let Some(saved) = stored(data_dir, &user.name) else {
            return false;
        };
        let got = sub.to_ascii_lowercase();
        return password::ct_eq(saved.as_bytes(), got.as_bytes());
    }
    if password::verify(&user.salt, &user.hash, sub) {
        remember(data_dir, &user.name, sub);
        return true;
    }
    false
}

/// `verify()` 的异步版：明文分支会跑一次完整 PBKDF2（release ~90ms、
/// debug ~4s），必须在阻塞线程池里跑，否则并发登录会饿死同进程的其它请求。
/// 64 位 hex 的摘要比对是常数时间比较，仍在当前线程，不额外切线程。
pub async fn verify_async(data_dir: PathBuf, user: tingyu_core::User, submitted: String) -> bool {
    let sub = submitted.trim().to_string();
    if sub.is_empty() {
        return false;
    }
    if is_hex64(&sub) {
        let Some(saved) = stored(&data_dir, &user.name) else {
            return false;
        };
        let got = sub.to_ascii_lowercase();
        return password::ct_eq(saved.as_bytes(), got.as_bytes());
    }
    let dir = data_dir.clone();
    let name = user.name.clone();
    let ok = password::verify_async(&user.salt, &user.hash, &sub).await;
    if ok {
        remember(&dir, &name, &sub);
    }
    ok
}
