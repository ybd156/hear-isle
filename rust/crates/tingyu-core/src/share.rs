//! 分享链接的 token 语义：形态、有效期、三态判定。
//!
//! 规则全部来自 Go `tingyu/share.go`：
//!
//! | 项 | Go 出处 | 规则 |
//! |---|---|---|
//! | token 生成 | `share.go:92-98` | 16 字节 `crypto/rand` → 32 位小写 hex |
//! | 默认有效期 | `share.go:37` `shareDefaultTTL` | 168h = 7 天 |
//! | 有效期上限 | `share.go:38` `shareMaxTTL` | 8760h = 365 天 |
//! | 永久分享 | `share.go:296-307` | **只有**显式 `permanent:true` 才 0，0 本身等同默认 |
//! | 过期判定 | `share.go:42-44` | `ExpiresAt > 0 && now.Unix() >= ExpiresAt` |
//! | 取不到/已过期 | `share.go:380-393` | 两者返回**完全相同**的 404 页面 |
//!
//! 这里只放**与存储、与 HTTP 都无关**的部分：调用方把「存储里查到的那条」
//! 传进来，拿到一个状态枚举。页面渲染、日志、状态码都在 server 层。
//!
//! # 为什么三态不能对外区分
//!
//! `Expired` 与 `Missing` 一旦对外表现出差异（不同文案、不同状态码、不同
//! 响应时间），任何人拿一串随机 token 打 `/s/{token}` 就能问出「这条链接
//! 曾经存在过」。所以对外一律同一个 404 页面，区别只允许进日志。

/// 默认有效期：Go `shareDefaultTTL = 168 * time.Hour`（`share.go:37`）→ 7 天。
pub const DEFAULT_TTL_DAYS: i64 = 7;

/// 有效期上限：Go `shareMaxTTL = 8760 * time.Hour`（`share.go:38`）→ 365 天。
pub const MAX_TTL_DAYS: i64 = 365;

/// 一天的秒数。
pub const DAY_SECONDS: i64 = 86_400;

/// 分享链接的三种状态。
///
/// **对外不可区分**：`Expired` 与 `Missing` 在分享页上必须是同一个 404 页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenState {
    /// 存在且未过期。
    Valid,
    /// 存在但已过期。
    Expired,
    /// 存储里没有（含 token 形态非法）。
    Missing,
}

impl TokenState {
    /// 能不能打开分享页。
    pub fn is_valid(self) -> bool {
        matches!(self, TokenState::Valid)
    }

    /// 日志用的名字。**不要**把它发给客户端——见本文件顶部「三态不能对外区分」。
    pub fn as_str(self) -> &'static str {
        match self {
            TokenState::Valid => "valid",
            TokenState::Expired => "expired",
            TokenState::Missing => "missing",
        }
    }
}

/// 有效期秒数。
///
/// - `ttl_days <= 0` → `0`（永久）。Rust 侧 `ShareStore::create` 就是这么落盘的
///   （`domain/sharing.rs`：`expires_at = if ttl_days > 0 { … } else { 0 }`）。
/// - 超过 [`MAX_TTL_DAYS`] 按上限截断，对齐 Go `shareMaxTTL` 的钳位。
///
/// 注意与 Go 的一处**已知差异**（不在本层解决）：Go 里 `ttlDays` 传 0 表示
/// 「用默认 168h」，只有 `permanent:true` 才是永久；Rust 的 `create` 把
/// `ttl_days <= 0` 一律当永久。改这条要么动 `domain/sharing.rs` 的落盘语义，
/// 要么动 `ShareBody` 的解析，两者都不在本文件范围内——这里只如实反映现网语义。
pub fn ttl_seconds(ttl_days: i64) -> i64 {
    if ttl_days <= 0 {
        0
    } else {
        ttl_days.min(MAX_TTL_DAYS) * DAY_SECONDS
    }
}

/// 过期时刻：`created_at + ttl_seconds(ttl_days)`；永久分享返回 `0`。
pub fn expires_at(created_at: i64, ttl_days: i64) -> i64 {
    let ttl = ttl_seconds(ttl_days);
    if ttl == 0 {
        0
    } else {
        created_at.saturating_add(ttl)
    }
}

/// 是否已过期：`expires_at > 0 && now >= expires_at`（Go `share.go:42-44`）。
///
/// `expires_at == 0` 表示永久，永不过期。
pub fn is_expired(expires_at: i64, now: i64) -> bool {
    expires_at > 0 && now >= expires_at
}

/// token 形态检查：非空、不超过 64 字节、只含 ASCII 字母数字。
///
/// 只用来在访问存储之前挡掉明显是垃圾的输入（空串、`../`、带斜杠的探测串）。
/// 历史上 Go 版发出的 token 是 32 位 hex、Rust 版是 24 位 hex，所以这里
/// **不校验长度**，只给上界。
pub fn looks_like_token(token: &str) -> bool {
    let t = token.trim();
    !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 三态判定。
///
/// `found` 是存储里按 token 查到的 `(token, expires_at)`；`None` 表示没查到。
/// 第二个返回值里的 token 会与入参再比一次：不同就按 `Missing` 处理，防止
/// 调用方传错行（例如大小写归一化之后取到了别的记录）。
pub fn validate(token: &str, found: Option<(&str, i64)>, now: i64) -> TokenState {
    let token = token.trim();
    if !looks_like_token(token) {
        return TokenState::Missing;
    }
    match found {
        Some((stored, expires_at)) if stored == token => {
            if is_expired(expires_at, now) {
                TokenState::Expired
            } else {
                TokenState::Valid
            }
        }
        _ => TokenState::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_matches_go_constants() {
        assert_eq!(DEFAULT_TTL_DAYS * DAY_SECONDS, 168 * 3600, "168h = 7 天");
        assert_eq!(MAX_TTL_DAYS * DAY_SECONDS, 8760 * 3600, "8760h = 365 天");
        assert_eq!(ttl_seconds(0), 0, "0 = 永久（Rust 现网语义）");
        assert_eq!(ttl_seconds(-5), 0, "负数同样当永久，不 panic");
        assert_eq!(ttl_seconds(7), 7 * DAY_SECONDS);
        assert_eq!(
            ttl_seconds(9_999),
            MAX_TTL_DAYS * DAY_SECONDS,
            "超过上限按 365 天钳位（Go shareMaxTTL）"
        );
    }

    #[test]
    fn expires_at_is_zero_for_permanent_share() {
        assert_eq!(expires_at(1_700_000_000, 0), 0);
        assert_eq!(expires_at(1_700_000_000, 7), 1_700_000_000 + 7 * 86_400);
    }

    #[test]
    fn expiry_is_inclusive_at_the_boundary() {
        // Go: `now >= ExpiresAt` 就算过期（不是 `>`）。
        assert!(!is_expired(0, 9_999_999_999), "0 = 永久");
        assert!(!is_expired(100, 99));
        assert!(is_expired(100, 100), "到点即过期");
        assert!(is_expired(100, 101));
    }

    #[test]
    fn token_shape_rejects_garbage_but_accepts_both_hex_lengths() {
        assert!(looks_like_token(&"a".repeat(24)), "Rust 侧 24 位 hex");
        assert!(looks_like_token(&"a".repeat(32)), "Go 侧 32 位 hex");
        assert!(looks_like_token("  abc123  "), "两端空白要容忍");
        assert!(!looks_like_token(""));
        assert!(!looks_like_token("   "));
        assert!(!looks_like_token("../../etc/passwd"));
        assert!(!looks_like_token("abc/def"));
        assert!(!looks_like_token(&"a".repeat(65)), "超过 64 位直接拒");
    }

    /// 三态各来一遍：存在 / 过期 / 不存在。这三个是任务验收项。
    #[test]
    fn validate_covers_three_states() {
        let now = 1_700_000_000;
        let live = ("a".repeat(24), now + 60);
        let dead = ("b".repeat(24), now - 1);

        assert_eq!(
            validate(&live.0, Some((live.0.as_str(), live.1)), now),
            TokenState::Valid
        );
        assert!(validate(&live.0, Some((live.0.as_str(), live.1)), now).is_valid());

        assert_eq!(
            validate(&dead.0, Some((dead.0.as_str(), dead.1)), now),
            TokenState::Expired
        );
        assert!(!validate(&dead.0, Some((dead.0.as_str(), dead.1)), now).is_valid());

        assert_eq!(validate(&live.0, None, now), TokenState::Missing);
        assert!(!validate(&live.0, None, now).is_valid());
    }

    #[test]
    fn validate_rejects_a_record_belonging_to_another_token() {
        let now = 1_700_000_000;
        let asked = "a".repeat(24);
        let other = "c".repeat(24);
        assert_eq!(
            validate(&asked, Some((other.as_str(), now + 60)), now),
            TokenState::Missing,
            "查到别的行时不能判成 Valid"
        );
    }

    #[test]
    fn permanent_share_is_valid_forever() {
        let token = "d".repeat(24);
        assert_eq!(
            validate(&token, Some((token.as_str(), 0)), i64::MAX),
            TokenState::Valid
        );
    }

    #[test]
    fn state_names_are_stable_for_logs() {
        assert_eq!(TokenState::Valid.as_str(), "valid");
        assert_eq!(TokenState::Expired.as_str(), "expired");
        assert_eq!(TokenState::Missing.as_str(), "missing");
    }
}
