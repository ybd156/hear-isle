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

    /// 账号维度的桶：**不区分来源 IP**。
    ///
    /// 为什么需要它（t94 / SEC-4）：开了 `SY_TRUST_PROXY` 后 IP 取自
    /// `X-Forwarded-For`，而请求头是客户端自己写的 —— 换一个头就是新桶，
    /// 「同一账号」的失败次数被摊薄，撞库可以无限打。账号桶把「同一个用户名」
    /// 的失败跨 IP 累计，换 IP 也逃不掉。
    ///
    /// 只按用户名分桶的副作用：别人可以故意用你的用户名打满桶，把你锁在门外
    /// （账号级 DoS）。这与「不锁、随便撞」相比仍是更安全的一侧：锁的是**登录**
    /// 这条路径（5 分钟），已登录的会话不受影响。
    fn account_key(user: &str) -> String {
        format!("\u{2}acct\u{1}{}", user.trim().to_ascii_lowercase())
    }

    /// 给某个桶记一次失败；达到阈值则上锁。返回该桶当前是否已锁。
    fn bump(map: &mut HashMap<String, Entry>, key: String, now: i64) {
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
    }

    /// 是否已被锁定。返回 Some 表示要回 429。两个桶都看，取**剩余时间最长**的那个。
    pub fn check(&self, ip: &str, user: &str, now: i64) -> Option<Blocked> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut worst: Option<i64> = None;
        for key in [Self::key(ip, user), Self::account_key(user)] {
            let Some(e) = map.get_mut(&key) else { continue };
            if e.locked_until > now {
                let wait = (e.locked_until - now).max(1);
                worst = Some(worst.map_or(wait, |w| w.max(wait)));
            }
        }
        worst.map(|retry_after| Blocked { retry_after })
    }

    /// 记一次失败；`ip+账号` 与「账号」两个桶同时累加。
    pub fn fail(&self, ip: &str, user: &str, now: i64) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::bump(&mut map, Self::key(ip, user), now);
        Self::bump(&mut map, Self::account_key(user), now);
        // 顺手清理过期条目，避免长期运行时无限增长。
        if map.len() > 4096 {
            map.retain(|_, v| v.locked_until > now || now - v.first_fail <= WINDOW_SECS);
        }
    }

    /// 登录成功：清掉计数（两个桶都要清，否则「换 IP 成功登录」还会被账号桶锁着）。
    pub fn ok(&self, ip: &str, user: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&Self::key(ip, user));
        map.remove(&Self::account_key(user));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// t94 / SEC-4：换 IP 不能摊薄累计 —— 不同 IP 各失败一次，凑够阈值后
    /// **换一个全新 IP** 也得被挡住（这正是开 `SY_TRUST_PROXY` 时被利用的口子）。
    #[test]
    fn failures_accumulate_per_account_across_ips() {
        let g = LoginGuard::new();
        let now = 1_000_000;
        for i in 0..MAX_FAILS {
            let ip = format!("198.51.100.{i}");
            assert!(
                g.check(&ip, "bob", now).is_none(),
                "第 {i} 次失败之前不该已锁"
            );
            g.fail(&ip, "bob", now);
        }
        let blocked = g.check("203.0.113.9", "bob", now);
        let blocked = blocked.expect("换了新 IP，账号维度仍应锁住");
        assert!(blocked.retry_after > 0);
        // 同一 IP 面前，别的账号不受牵连（桶是按账号分的）。
        assert!(g.check("203.0.113.9", "alice", now).is_none());
    }

    /// 登录成功要把两个桶都清掉：否则「换 IP 登进来」还会被账号桶挡着。
    #[test]
    fn success_clears_both_buckets() {
        let g = LoginGuard::new();
        let now = 1_000_000;
        for _ in 0..MAX_FAILS {
            g.fail("1.2.3.4", "bob", now);
        }
        assert!(g.check("1.2.3.4", "bob", now).is_some());
        g.ok("1.2.3.4", "bob");
        assert!(g.check("1.2.3.4", "bob", now).is_none());
        assert!(
            g.check("9.9.9.9", "bob", now).is_none(),
            "账号桶也要被清掉"
        );
    }

    /// 两个桶都锁着时，取**剩余时间最长**的那个（用户看到的是真实可重试时间）。
    #[test]
    fn check_reports_the_longest_remaining_lock() {
        let g = LoginGuard::new();
        let now = 1_000_000;
        for _ in 0..MAX_FAILS {
            g.fail("1.2.3.4", "bob", now);
        }
        let first = g.check("1.2.3.4", "bob", now).expect("应已锁");
        // 过了 100 秒再看：剩余时间必须变短，且仍大于 0。
        let later = g.check("1.2.3.4", "bob", now + 100).expect("仍在锁内");
        assert!(later.retry_after < first.retry_after);
        assert!(later.retry_after > 0);
        // 锁过期后放行。
        assert!(g.check("1.2.3.4", "bob", now + LOCK_SECS + 1).is_none());
    }
}

/// 默认管理员口令的提示文案（Go 版原样）。
pub const DEFAULT_PW_HINT: &str =
    "默认口令只允许内网登录。请在局域网内登录后到「设置 → 账号」改密，或用 -pass / SY_ADMIN_PASS 指定强口令后重启。";
