//! 有上限、带 TTL 的 LRU。
//!
//! 四类缓存（token / query / cooldown / memo）都必须有界——旧版只增不减，
//! 长跑几天后内存只涨不落。这里把「容量上限 + TTL」做成一个泛型容器，
//! 四类缓存各自实例化，淘汰策略只有一份实现。
//!
//! 实现取向：读 O(1)、写 O(1)，只在**淘汰时**做一次 O(n) 扫描找最久未用项。
//! 容量都是几百到几千，淘汰又是低频事件，用不着维护双向链表，也就不用引入
//! 额外依赖或 unsafe。TTL 判定用调用方传入的 `now`，测试可以注入合成时钟，
//! 不靠 `sleep` 撞运气。

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

struct Slot<V> {
    value: V,
    stored: Instant,
    used: u64,
}

/// 有容量上限与 TTL 的 LRU 表。
pub struct LruTtl<K, V> {
    cap: usize,
    ttl: Duration,
    tick: u64,
    map: HashMap<K, Slot<V>>,
}

impl<K: Eq + Hash + Clone, V: Clone> LruTtl<K, V> {
    pub fn new(cap: usize, ttl: Duration) -> Self {
        LruTtl {
            cap: cap.max(1),
            ttl,
            tick: 0,
            map: HashMap::new(),
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    #[allow(dead_code)] // 供外部做「不改 LRU 顺序的过期探测」
    fn expired(&self, stored: Instant, now: Instant) -> bool {
        // ttl == 0 视为「立即过期」：只用于明确要求不缓存的配置。
        now.saturating_duration_since(stored) >= self.ttl
    }

    /// 读一次并刷新使用时间。过期项就地删掉并返回 `None`。
    pub fn get(&mut self, key: &K) -> Option<V> {
        self.get_at(key, Instant::now())
    }

    pub fn get_at(&mut self, key: &K, now: Instant) -> Option<V> {
        let ttl = self.ttl;
        let slot = self.map.get(key)?;
        let expired = now.saturating_duration_since(slot.stored) >= ttl;
        if expired {
            self.map.remove(key);
            return None;
        }
        self.tick += 1;
        let tick = self.tick;
        let slot = self.map.get_mut(key)?;
        slot.used = tick;
        Some(slot.value.clone())
    }

    /// 只看不刷新（诊断/统计用）。
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|s| &s.value)
    }

    pub fn put(&mut self, key: K, value: V) {
        self.put_at(key, value, Instant::now());
    }

    pub fn put_at(&mut self, key: K, value: V, now: Instant) {
        self.tick += 1;
        let tick = self.tick;
        self.map.insert(
            key,
            Slot {
                value,
                stored: now,
                used: tick,
            },
        );
        if self.map.len() > self.cap {
            self.evict_one();
        }
    }

    /// 淘汰最久未使用的一条（同 tick 时按 key 无关，随便挑一条即可）。
    fn evict_one(&mut self) {
        let victim = self
            .map
            .iter()
            .min_by_key(|(_, slot)| slot.used)
            .map(|(k, _)| k.clone());
        if let Some(k) = victim {
            self.map.remove(&k);
        }
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.map.remove(key).map(|s| s.value)
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// 清掉所有过期项，返回清掉的条数。
    pub fn prune(&mut self) -> usize {
        self.prune_at(Instant::now())
    }

    pub fn prune_at(&mut self, now: Instant) -> usize {
        let ttl = self.ttl;
        let before = self.map.len();
        self.map
            .retain(|_, slot| now.saturating_duration_since(slot.stored) < ttl);
        before - self.map.len()
    }

    /// 键集合（诊断用；顺序不定）。
    pub fn keys(&self) -> Vec<K> {
        self.map.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used_when_full() {
        let mut c: LruTtl<String, i32> = LruTtl::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        c.put_at("a".into(), 1, t0);
        c.put_at("b".into(), 2, t0);
        // 读 a 让它变「最近使用」
        assert_eq!(c.get_at(&"a".to_string(), t0), Some(1));
        c.put_at("c".into(), 3, t0);
        assert_eq!(c.len(), 2);
        assert_eq!(c.peek(&"a".to_string()), Some(&1), "a 刚被读过，不该被淘汰");
        assert_eq!(c.peek(&"b".to_string()), None, "b 最久未用，应被淘汰");
        assert_eq!(c.peek(&"c".to_string()), Some(&3));
    }

    #[test]
    fn ttl_expiry_removes_entry() {
        let mut c: LruTtl<String, i32> = LruTtl::new(8, Duration::from_secs(10));
        let t0 = Instant::now();
        c.put_at("k".into(), 7, t0);
        assert_eq!(c.get_at(&"k".to_string(), t0 + Duration::from_secs(9)), Some(7));
        assert_eq!(
            c.get_at(&"k".to_string(), t0 + Duration::from_secs(10)),
            None,
            "到点即过期（>= ttl）"
        );
        assert_eq!(c.len(), 0, "过期项应被就地删除");
    }

    #[test]
    fn zero_ttl_never_hits() {
        let mut c: LruTtl<String, i32> = LruTtl::new(4, Duration::ZERO);
        let t0 = Instant::now();
        c.put_at("k".into(), 1, t0);
        assert_eq!(c.get_at(&"k".to_string(), t0), None);
    }

    #[test]
    fn overwrite_refreshes_value_and_does_not_grow() {
        let mut c: LruTtl<String, i32> = LruTtl::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        c.put_at("a".into(), 1, t0);
        c.put_at("a".into(), 2, t0);
        assert_eq!(c.len(), 1);
        assert_eq!(c.get_at(&"a".to_string(), t0), Some(2));
    }

    #[test]
    fn prune_drops_only_expired() {
        let mut c: LruTtl<String, i32> = LruTtl::new(8, Duration::from_secs(10));
        let t0 = Instant::now();
        c.put_at("old".into(), 1, t0);
        c.put_at("new".into(), 2, t0 + Duration::from_secs(8));
        assert_eq!(c.prune_at(t0 + Duration::from_secs(11)), 1);
        assert_eq!(c.peek(&"old".to_string()), None);
        assert_eq!(c.peek(&"new".to_string()), Some(&2));
    }

    #[test]
    fn cap_of_zero_is_clamped_to_one() {
        let c: LruTtl<String, i32> = LruTtl::new(0, Duration::from_secs(1));
        assert_eq!(c.cap(), 1);
    }
}
