//! 登录限速。
//!
//! Go 版用「同一 IP + 用户名在窗口内失败 N 次就锁 T 秒」的策略，锁定期内
//! 直接 429 并带 `Retry-After`。这里保持同样的语义，只是数据结构换成
//! Rust 的 HashMap。

use std::collections::HashMap;
use std::sync::Mutex;

/// 默认策略：5 分钟内失败 10 次 → 锁 5 分钟。
const WINDOW_SECS: i64 = 300;
const MAX_FAILS: usize = 10;
const LOCK_SECS: i64 = 300;

#[derive(Debug, Default)]
struct Entry {
    fails: usize,
    first_fail: i64,
    locked_until: i64,
}

#[derive(Debug, Default)]
pub struct LoginGuard {
    inner: Mutex<HashMap<String, Entry>>,
}

pub struct Blocked {
    pub retry_after: i64,
}

impl LoginGuard {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(ip: &str, user: &str) -> String {
        format!("{}\u{1}{}", ip.trim(), user.trim().to_ascii_lowercase())
    }

    /// 是否已被锁定。返回 Some 表示要回 429。
    pub fn check(&self, ip: &str, user: &str, now: i64) -> Option<Blocked> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::key(ip, user);
        let e = map.get_mut(&key)?;
        if e.locked_until > now {
            return Some(Blocked {
                retry_after: (e.locked_until - now).max(1),
            });
        }
        None
    }

    /// 记一次失败；达到阈值则上锁。
    pub fn fail(&self, ip: &str, user: &str, now: i64) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::key(ip, user);
        let e = map.entry(key).or_default();
        if e.first_fail == 0 || now - e.first_fail > WINDOW_SECS {
            e.first_fail = now;
            e.fails = 0;
        }
        e.fails += 1;
        if e.fails >= MAX_FAILS {
            e.locked_until = now + LOCK_SECS;
            e.fails = 0;
            e.first_fail = now;
        }
        // 顺手清理过期条目，避免长期运行时无限增长。
        if map.len() > 4096 {
            map.retain(|_, v| v.locked_until > now || now - v.first_fail <= WINDOW_SECS);
        }
    }

    /// 登录成功：清掉计数。
    pub fn ok(&self, ip: &str, user: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&Self::key(ip, user));
    }
}

/// 默认管理员口令的提示文案（Go 版原样）。
pub const DEFAULT_PW_HINT: &str =
    "默认口令只允许内网登录。请在局域网内登录后到「设置 → 账号」改密，或用 -pass / SY_ADMIN_PASS 指定强口令后重启。";
