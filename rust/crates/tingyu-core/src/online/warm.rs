//! 预热：把「马上要播的几首」的直链先取好。
//!
//! 直链解析是整条链路里最慢的一步（要打源站 + 可能过脚本），而用户切歌是
//! 连续的。所以按播放队列往后看几首提前解析，切歌时就能直接开播。
//!
//! 三条纪律（旧版踩过的坑）：
//! * **别贪心**：只往前看 `ahead` 首，否则一个 500 首的歌单会瞬间打出去 500 个请求；
//! * **别重复**：已经预热过、还在 TTL 内的不重复取；
//! * **别阻塞播放**：预热永远是后台任务，失败就静默放弃，不能影响当前这首。

use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::online::cache::LruTtl;

/// 默认往后预热几首。
pub const DEFAULT_AHEAD: usize = 3;
/// 默认同时最多几个预热在飞。
pub const DEFAULT_MAX_INFLIGHT: usize = 2;
/// 预热结果留多久（直链一般 10~20 分钟有效，取一半保守）。
pub const DEFAULT_TTL: Duration = Duration::from_secs(300);
/// 预热缓存最多记多少首。
pub const DEFAULT_CAP: usize = 64;

/// 预热目标：一首在线歌的身份。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmKey {
    pub source: String,
    pub id: String,
}

impl WarmKey {
    pub fn new(source: &str, id: &str) -> Self {
        WarmKey {
            source: source.to_string(),
            id: id.to_string(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}\u{1}{}", self.source, self.id)
    }

    pub fn is_empty(&self) -> bool {
        self.source.trim().is_empty() || self.id.trim().is_empty()
    }
}

/// 预热策略。
#[derive(Debug, Clone)]
pub struct WarmPolicy {
    /// 往后看几首。
    pub ahead: usize,
    /// 是否连「上一首」也预热（用户回退时受益）。
    pub behind: usize,
    /// 同时最多几个在飞（由调用方用它去限流）。
    pub max_inflight: usize,
    /// 预热结果 TTL。
    pub ttl: Duration,
}

impl Default for WarmPolicy {
    fn default() -> Self {
        WarmPolicy {
            ahead: DEFAULT_AHEAD,
            behind: 0,
            max_inflight: DEFAULT_MAX_INFLIGHT,
            ttl: DEFAULT_TTL,
        }
    }
}

impl WarmPolicy {
    pub fn with_ahead(mut self, n: usize) -> Self {
        self.ahead = n;
        self
    }

    pub fn with_behind(mut self, n: usize) -> Self {
        self.behind = n;
        self
    }

    /// 一次最多能规划出多少个目标（调用方据此判断要不要限流）。
    pub fn window(&self) -> usize {
        self.ahead + self.behind
    }

    /// 按最近的真实命中率调整前瞻距离。
    ///
    /// 预热是为了省掉用户切歌时的等待，不是把整张歌单的直链都提前取一遍。
    /// 样本不足时保持配置值；命中率低说明用户很少顺着队列听（或者预热结果
    /// 很快失效），把前瞻减半能少打外部接口；命中率高则多往前看一首。
    /// `ahead == 0` 表示关闭预热，任何情况下都不主动打开。
    pub fn adaptive_ahead(&self, stats: &WarmStats) -> usize {
        if self.ahead == 0 {
            return 0;
        }
        // 至少攒够 4 首成功预热再调整，避免冷启动时一次失败就缩到 1。
        if stats.warmed < 4 {
            return self.ahead;
        }
        let rate = stats.hit_rate();
        if rate < 0.25 {
            (self.ahead / 2).max(1)
        } else if rate > 0.75 {
            (self.ahead + 1).min(6)
        } else {
            self.ahead
        }
    }
}

/// 已预热集合（带 TTL）。
pub struct Warmed {
    inner: LruTtl<String, ()>,
}

impl Default for Warmed {
    fn default() -> Self {
        Warmed::new(DEFAULT_CAP, DEFAULT_TTL)
    }
}

impl Warmed {
    pub fn new(cap: usize, ttl: Duration) -> Self {
        Warmed {
            inner: LruTtl::new(cap.max(1), ttl),
        }
    }

    /// 已经预热过且没过期。
    pub fn contains(&mut self, key: &WarmKey) -> bool {
        // 用 get 而不是 peek：get 会顺带淘汰过期项，peek 不淘汰，
        // 否则 TTL 到了仍然报「已预热」，那一首永远不会再被预热。
        self.inner.get(&key.key()).is_some()
    }

    pub fn mark(&mut self, key: &WarmKey) {
        self.inner.put(key.key(), ());
    }

    pub fn forget(&mut self, key: &WarmKey) {
        self.inner.remove(&key.key());
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

/// 规划这一轮要预热哪些。
///
/// * `queue` 是播放队列（顺序播放顺序），`current` 是正在播的下标；
/// * 跳过 `current` 自己、跳过空 key、跳过已预热的；
/// * 顺序是「下一首 → 再下一首 …」，调用方按顺序并发即可；
/// * 到队尾会**绕回**队首（列表循环是最常见的行为）。
pub fn plan(
    queue: &[WarmKey],
    current: usize,
    policy: &WarmPolicy,
    warmed: &mut Warmed,
) -> Vec<WarmKey> {
    if queue.is_empty() || policy.window() == 0 {
        return Vec::new();
    }
    let n = queue.len();
    let mut out: Vec<WarmKey> = Vec::with_capacity(policy.window());
    let mut seen: BTreeSet<String> = BTreeSet::new();

    let mut push = |idx: usize, out: &mut Vec<WarmKey>, seen: &mut BTreeSet<String>| {
        if idx == current {
            // 绕回队首时会转回自己，不必预热正在播的这首
            return;
        }
        let key = &queue[idx];
        if key.is_empty() {
            return;
        }
        let k = key.key();
        if !seen.insert(k) {
            return;
        }
        if warmed.contains(key) {
            return;
        }
        out.push(key.clone());
    };

    // 先往后
    for step in 1..=policy.ahead {
        if out.len() >= policy.window() {
            break;
        }
        push((current + step) % n, &mut out, &mut seen);
    }
    // 再往前（回退场景）
    for step in 1..=policy.behind {
        if out.len() >= policy.window() {
            break;
        }
        let idx = (current + n - step % n) % n;
        push(idx, &mut out, &mut seen);
    }
    out
}

/// 预热结果记录（观测用）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WarmStats {
    /// 规划过的目标数。
    pub planned: u64,
    /// 成功取到直链的。
    pub warmed: u64,
    /// 失败放弃的。
    pub failed: u64,
    /// 真正被播放用上的（说明预热值了）。
    pub hit: u64,
}

impl WarmStats {
    pub fn record_plan(&mut self, n: usize) {
        self.planned += n as u64;
    }

    pub fn record_warmed(&mut self) {
        self.warmed += 1;
    }

    pub fn record_failed(&mut self) {
        self.failed += 1;
    }

    /// 播放时命中预热。
    pub fn record_hit(&mut self) {
        self.hit += 1;
    }

    /// 命中率（按成功预热的条数算）。
    pub fn hit_rate(&self) -> f64 {
        if self.warmed == 0 {
            return 0.0;
        }
        self.hit as f64 / self.warmed as f64
    }
}

/// 预热失败要不要重试：只有「暂时性」失败值得，且同一首不做第二次。
pub fn should_retry(err: &crate::online::error::OnlineError) -> bool {
    matches!(
        err.kind(),
        crate::online::error::ErrKind::Network
            | crate::online::error::ErrKind::Http5xx
            | crate::online::error::ErrKind::Budget
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::error::OnlineError;

    fn q(ids: &[&str]) -> Vec<WarmKey> {
        ids.iter().map(|id| WarmKey::new("wy", id)).collect()
    }

    #[test]
    fn key_helpers() {
        let k = WarmKey::new("wy", "42");
        assert_eq!(k.key(), "wy\u{1}42");
        assert!(!k.is_empty());
        assert!(WarmKey::new("", "42").is_empty());
        assert!(WarmKey::new("wy", " ").is_empty());
    }

    #[test]
    fn plans_next_n_in_order() {
        let queue = q(&["1", "2", "3", "4", "5"]);
        let policy = WarmPolicy::default().with_ahead(3);
        let mut warmed = Warmed::default();
        let got = plan(&queue, 0, &policy, &mut warmed);
        assert_eq!(
            got,
            vec![
                WarmKey::new("wy", "2"),
                WarmKey::new("wy", "3"),
                WarmKey::new("wy", "4")
            ]
        );
    }

    #[test]
    fn wraps_around_at_end() {
        let queue = q(&["1", "2", "3"]);
        let policy = WarmPolicy::default().with_ahead(3);
        let mut warmed = Warmed::default();
        let got = plan(&queue, 2, &policy, &mut warmed);
        // 从 3 往后：1、2，再绕回 3 自己 → 跳过
        assert_eq!(
            got,
            vec![WarmKey::new("wy", "1"), WarmKey::new("wy", "2")]
        );
    }

    #[test]
    fn skips_already_warmed() {
        let queue = q(&["1", "2", "3", "4"]);
        let policy = WarmPolicy::default().with_ahead(3);
        let mut warmed = Warmed::default();
        warmed.mark(&WarmKey::new("wy", "3"));
        let got = plan(&queue, 0, &policy, &mut warmed);
        assert_eq!(
            got,
            vec![
                WarmKey::new("wy", "2"),
                WarmKey::new("wy", "4")
            ],
            "预过的 3 要跳过"
        );
    }

    #[test]
    fn behind_covers_previous_track() {
        let queue = q(&["1", "2", "3", "4"]);
        let policy = WarmPolicy {
            ahead: 1,
            behind: 1,
            ..WarmPolicy::default()
        };
        let mut warmed = Warmed::default();
        let got = plan(&queue, 2, &policy, &mut warmed);
        assert_eq!(
            got,
            vec![WarmKey::new("wy", "4"), WarmKey::new("wy", "2")],
            "先往后，再往前"
        );
    }

    #[test]
    fn empty_queue_and_zero_window_are_noop() {
        let mut warmed = Warmed::default();
        assert!(plan(&[], 0, &WarmPolicy::default(), &mut warmed).is_empty());
        let queue = q(&["1"]);
        let policy = WarmPolicy {
            ahead: 0,
            behind: 0,
            ..WarmPolicy::default()
        };
        assert!(plan(&queue, 0, &policy, &mut warmed).is_empty());
    }

    #[test]
    fn skips_empty_keys() {
        let queue = vec![
            WarmKey::new("wy", "1"),
            WarmKey::new("", "2"),
            WarmKey::new("wy", ""),
            WarmKey::new("wy", "4"),
        ];
        let policy = WarmPolicy::default().with_ahead(3);
        let mut warmed = Warmed::default();
        let got = plan(&queue, 0, &policy, &mut warmed);
        assert_eq!(got, vec![WarmKey::new("wy", "4")]);
    }

    #[test]
    fn current_index_out_of_range_does_not_panic() {
        let queue = q(&["1", "2"]);
        let mut warmed = Warmed::default();
        // 越界下标按取模兜底
        let got = plan(&queue, 99, &WarmPolicy::default().with_ahead(1), &mut warmed);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn window_limits_output() {
        let queue: Vec<WarmKey> = (0..20).map(|i| WarmKey::new("wy", &i.to_string())).collect();
        let policy = WarmPolicy {
            ahead: 10,
            behind: 5,
            ..WarmPolicy::default()
        };
        let mut warmed = Warmed::default();
        let got = plan(&queue, 0, &policy, &mut warmed);
        assert_eq!(got.len(), policy.window());
    }

    #[test]
    fn warmed_ttl_expires() {
        let mut w = Warmed::new(8, Duration::from_millis(1));
        let k = WarmKey::new("wy", "1");
        w.mark(&k);
        assert!(w.contains(&k));
        std::thread::sleep(Duration::from_millis(5));
        assert!(!w.contains(&k), "过期后应视为没预热");
        assert_eq!(w.len(), 0, "读时顺手淘汰");
    }

    #[test]
    fn warmed_capacity_evicts_oldest() {
        let mut w = Warmed::new(2, Duration::from_secs(60));
        for id in ["1", "2", "3"] {
            w.mark(&WarmKey::new("wy", id));
        }
        assert_eq!(w.len(), 2);
        assert!(!w.contains(&WarmKey::new("wy", "1")), "最旧的被淘汰");
        assert!(w.contains(&WarmKey::new("wy", "3")));
    }

    #[test]
    fn forget_and_clear() {
        let mut w = Warmed::default();
        let k = WarmKey::new("wy", "1");
        w.mark(&k);
        w.forget(&k);
        assert!(!w.contains(&k));
        w.mark(&k);
        assert!(!w.is_empty());
        w.clear();
        assert!(w.is_empty());
    }

    #[test]
    fn stats_math() {
        let mut s = WarmStats::default();
        s.record_plan(3);
        s.record_warmed();
        s.record_warmed();
        s.record_failed();
        s.record_hit();
        assert_eq!(s.planned, 3);
        assert_eq!(s.warmed, 2);
        assert_eq!(s.failed, 1);
        assert_eq!(s.hit_rate(), 0.5);
        assert_eq!(WarmStats::default().hit_rate(), 0.0);
    }

    #[test]
    fn adaptive_ahead_shrinks_on_low_hit_rate_and_grows_on_high() {
        let policy = WarmPolicy::default().with_ahead(4);
        // 样本不足：保持配置。
        let mut cold = WarmStats::default();
        cold.record_warmed();
        assert_eq!(policy.adaptive_ahead(&cold), 4);

        // 4 次预热只命中 0 次 → 前瞻减半。
        let mut low = WarmStats::default();
        for _ in 0..4 {
            low.record_warmed();
        }
        assert_eq!(policy.adaptive_ahead(&low), 2);

        // 4 次预热命中 4 次 → 多往前看一首，但不超过上限 6。
        let mut high = WarmStats::default();
        for _ in 0..4 {
            high.record_warmed();
            high.record_hit();
        }
        assert_eq!(policy.adaptive_ahead(&high), 5);
        assert_eq!(WarmPolicy::default().with_ahead(6).adaptive_ahead(&high), 6);

        // 关闭预热时不能被自适应重新打开。
        assert_eq!(WarmPolicy::default().with_ahead(0).adaptive_ahead(&high), 0);
    }

    #[test]
    fn retry_classification() {
        assert!(should_retry(&OnlineError::network("x")));
        assert!(should_retry(&OnlineError::http_status(502, "x")));
        assert!(!should_retry(&OnlineError::http_status(404, "x")));
        assert!(!should_retry(&OnlineError::not_found("x")));
    }
}
