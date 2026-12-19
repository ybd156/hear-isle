//! 四类缓存：token / query / cooldown / memo，全部 **LRU + TTL + 容量上限**。
//!
//! 旧版是三个裸 `dict` + 一把锁，只加不减：跑一天下来 token 表能堆到几十万条，
//! 进程内存一路涨，而且过期的 key 要等下一次读才清。这里每个缓存都带：
//!
//! * **容量上限**：超了按 LRU 淘汰（`order` 队列惰性删除，O(1) 摊还）；
//! * **TTL**：读时判过期；写时按容量批量 prune，不会无限增长；
//! * **命中统计**：`hits/misses/evictions/expirations` 进 `/healthz` 与指标。
//!
//! 命名空间划分：`song:` / `probe:` / `enrich:` 共用一个 `memo` 缓存，
//! 各自带不同 TTL（歌曲 30min、探测 10min、补全 6h）。

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{new_token, Config, Item, Song};

/// 一次探测的结论（缓存值）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeEntry {
    pub playable: bool,
    pub size: Option<u64>,
    pub bitrate: u32,
    pub content_type: String,
    pub reason: String,
}

/// 单个缓存的统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CacheStat {
    pub len: usize,
    pub cap: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub expirations: u64,
}

impl CacheStat {
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

#[derive(Debug, Clone)]
struct Slot<V> {
    value: V,
    expires: Option<Instant>,
    seq: u64,
}

/// LRU + TTL 的有界映射。值按 `Clone` 取回（缓存里都是小结构，克隆比借用
/// 与 `order` 队列的借用冲突便宜）。
#[derive(Debug)]
pub struct LruTtl<V> {
    map: HashMap<String, Slot<V>>,
    order: VecDeque<(String, u64)>,
    cap: usize,
    default_ttl: Option<Duration>,
    seq: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    expirations: u64,
}

impl<V: Clone> LruTtl<V> {
    pub fn new(cap: usize, default_ttl: Option<Duration>) -> Self {
        LruTtl {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
            default_ttl,
            seq: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            expirations: 0,
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn touch(&mut self, key: &str) -> Option<u64> {
        self.seq += 1;
        let seq = self.seq;
        if let Some(slot) = self.map.get_mut(key) {
            slot.seq = seq;
        }
        self.order.push_back((key.to_string(), seq));
        if self.order.len() > self.cap.saturating_mul(4).max(64) {
            self.compact_order();
        }
        Some(seq)
    }

    fn compact_order(&mut self) {
        let mut live: Vec<(String, u64)> = self
            .map
            .iter()
            .map(|(key, slot)| (key.clone(), slot.seq))
            .collect();
        live.sort_by_key(|(_, seq)| *seq);
        self.order = live.into();
    }

    pub fn get(&mut self, key: &str) -> Option<V> {
        let expired = match self.map.get(key) {
            None => {
                self.misses += 1;
                return None;
            }
            Some(slot) => slot
                .expires
                .map(|at| Instant::now() >= at)
                .unwrap_or(false),
        };
        if expired {
            self.map.remove(key);
            self.expirations += 1;
            self.misses += 1;
            return None;
        }
        let value = self.map.get(key).map(|slot| slot.value.clone());
        self.touch(key);
        self.hits += 1;
        value
    }

    /// 只读探测（不更新 LRU，不计命中）。
    pub fn peek(&self, key: &str) -> Option<&V> {
        match self.map.get(key) {
            Some(slot)
                if !slot
                    .expires
                    .map(|at| Instant::now() >= at)
                    .unwrap_or(false) =>
            {
                Some(&slot.value)
            }
            _ => None,
        }
    }

    pub fn put(&mut self, key: impl Into<String>, value: V) {
        let ttl = self.default_ttl;
        self.put_ttl(key, value, ttl);
    }

    pub fn put_ttl(&mut self, key: impl Into<String>, value: V, ttl: Option<Duration>) {
        let key = key.into();
        self.seq += 1;
        let seq = self.seq;
        let expires = ttl.map(|ttl| Instant::now() + ttl);
        self.map.insert(
            key.clone(),
            Slot {
                value,
                expires,
                seq,
            },
        );
        self.order.push_back((key, seq));
        self.evict_to_cap();
    }

    fn evict_to_cap(&mut self) {
        while self.map.len() > self.cap {
            let Some((key, seq)) = self.order.pop_front() else {
                break;
            };
            let stale = match self.map.get(&key) {
                Some(slot) => slot.seq != seq,
                None => true,
            };
            if stale {
                continue;
            }
            self.map.remove(&key);
            self.evictions += 1;
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<V> {
        self.map.remove(key).map(|slot| slot.value)
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    /// 清掉所有过期项，返回清掉的条数。
    pub fn prune(&mut self) -> usize {
        let now = Instant::now();
        let expired: Vec<String> = self
            .map
            .iter()
            .filter(|(_, slot)| slot.expires.map(|at| now >= at).unwrap_or(false))
            .map(|(key, _)| key.clone())
            .collect();
        let count = expired.len();
        for key in expired {
            self.map.remove(&key);
        }
        self.expirations += count as u64;
        count
    }

    pub fn stat(&self) -> CacheStat {
        CacheStat {
            len: self.map.len(),
            cap: self.cap,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            expirations: self.expirations,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|err| err.into_inner())
}

/// 四类缓存的门面。
pub struct Caches {
    token: Mutex<LruTtl<Song>>,
    query: Mutex<LruTtl<Vec<Item>>>,
    memo: Mutex<LruTtl<Value>>,
    cooldown: Mutex<LruTtl<Instant>>,
    token_ttl: Duration,
    query_ttl: Duration,
    song_ttl: Duration,
    probe_ttl: Duration,
    enrich_ttl: Duration,
    cooldown_secs: f64,
    www_cooldown_secs: f64,
}

/// 酷我 www 接口的冷却键（与源冷却同表，独立键名）。
const WW_COOLDOWN_KEY: &str = "kuwo:www";

impl Caches {
    pub fn new(cfg: &Config) -> Self {
        Caches {
            token: Mutex::new(LruTtl::new(
                cfg.token_cap,
                Some(Duration::from_secs_f64(cfg.token_ttl.max(1.0))),
            )),
            query: Mutex::new(LruTtl::new(
                cfg.query_cap,
                Some(Duration::from_secs_f64(cfg.search_query_ttl.max(1.0))),
            )),
            memo: Mutex::new(LruTtl::new(cfg.memo_cap, None)),
            cooldown: Mutex::new(LruTtl::new(cfg.cooldown_cap, None)),
            token_ttl: Duration::from_secs_f64(cfg.token_ttl.max(1.0)),
            query_ttl: Duration::from_secs_f64(cfg.search_query_ttl.max(1.0)),
            song_ttl: Duration::from_secs_f64(cfg.search_cache_ttl.max(1.0)),
            probe_ttl: Duration::from_secs_f64(cfg.probe_ttl.max(1.0)),
            enrich_ttl: Duration::from_secs_f64(cfg.enrich_ttl.max(1.0)),
            cooldown_secs: cfg.source_cooldown.max(0.0),
            www_cooldown_secs: cfg.kuwo_www_cooldown.max(0.0),
        }
    }

    // ---------------------------------------------------------------- token

    pub fn song_key(key: &str, id: &str) -> String {
        format!("song:{key}:{id}")
    }

    /// 下发一个 token（`/search` 的 `items[].token`）。
    pub fn issue_token(&self, song: &Song) -> String {
        let token = new_token();
        lock(&self.token).put_ttl(token.clone(), song.clone(), Some(self.token_ttl));
        token
    }

    pub fn put_token(&self, token: &str, song: &Song) {
        lock(&self.token)
            .put_ttl(token.to_string(), song.clone(), Some(self.token_ttl));
    }

    pub fn get_token(&self, token: &str) -> Option<Song> {
        lock(&self.token).get(token)
    }

    // ---------------------------------------------------------------- song

    pub fn put_song(&self, key: &str, id: &str, song: &Song) {
        lock(&self.memo).put_ttl(
            Self::song_key(key, id),
            serde_json::to_value(song).unwrap_or(Value::Null),
            Some(self.song_ttl),
        );
    }

    pub fn get_song(&self, key: &str, id: &str) -> Option<Song> {
        let value = lock(&self.memo).get(&Self::song_key(key, id))?;
        serde_json::from_value(value).ok()
    }

    // ---------------------------------------------------------------- query

    pub fn put_query(&self, query_key: &str, items: &[Item]) {
        if items.is_empty() {
            return;
        }
        lock(&self.query)
            .put_ttl(query_key.to_string(), items.to_vec(), Some(self.query_ttl));
    }

    pub fn get_query(&self, query_key: &str) -> Option<Vec<Item>> {
        lock(&self.query).get(query_key)
    }

    // ---------------------------------------------------------------- memo

    pub fn put_probe(&self, key: &str, entry: &ProbeEntry) {
        let value = serde_json::to_value(entry).unwrap_or(Value::Null);
        lock(&self.memo).put_ttl(
            format!("probe:{key}"),
            value,
            Some(self.probe_ttl),
        );
    }

    pub fn get_probe(&self, key: &str) -> Option<ProbeEntry> {
        let value = lock(&self.memo).get(&format!("probe:{key}"))?;
        serde_json::from_value(value).ok()
    }

    pub fn put_enrich(&self, key: &str, value: Value) {
        lock(&self.memo).put_ttl(
            format!("enrich:{key}"),
            value,
            Some(self.enrich_ttl),
        );
    }

    pub fn get_enrich(&self, key: &str) -> Option<Value> {
        lock(&self.memo).get(&format!("enrich:{key}"))
    }

    // ---------------------------------------------------------------- cooldown

    /// 剩余冷却秒数（0 表示可用）。
    pub fn cooldown_remaining(&self, key: &str) -> f64 {
        let cache = lock(&self.cooldown);
        match cache.peek(key) {
            Some(until) => {
                let left = until.saturating_duration_since(Instant::now());
                left.as_secs_f64()
            }
            None => 0.0,
        }
    }

    pub fn mark_failed(&self, key: &str, secs: f64) {
        let secs = if secs > 0.0 { secs } else { self.cooldown_secs };
        if secs <= 0.0 {
            return;
        }
        lock(&self.cooldown).put_ttl(
            key.to_string(),
            Instant::now() + Duration::from_secs_f64(secs),
            Some(Duration::from_secs_f64(secs)),
        );
    }

    pub fn mark_ok(&self, key: &str) {
        lock(&self.cooldown).remove(key);
    }

    pub fn kuwo_www_remaining(&self) -> f64 {
        let cache = lock(&self.cooldown);
        match cache.peek(WW_COOLDOWN_KEY) {
            Some(until) => until.saturating_duration_since(Instant::now()).as_secs_f64(),
            None => 0.0,
        }
    }

    pub fn kuwo_www_mark(&self, secs: f64) {
        let secs = if secs > 0.0 {
            secs
        } else {
            self.www_cooldown_secs
        };
        if secs <= 0.0 {
            return;
        }
        lock(&self.cooldown).put_ttl(
            WW_COOLDOWN_KEY.to_string(),
            Instant::now() + Duration::from_secs_f64(secs),
            Some(Duration::from_secs_f64(secs)),
        );
    }

    // ---------------------------------------------------------------- admin

    pub fn clear_all(&self) {
        lock(&self.token).clear();
        lock(&self.query).clear();
        lock(&self.memo).clear();
        lock(&self.cooldown).clear();
    }

    /// 主动清理过期项（server 可挂到定时任务上）。
    pub fn prune(&self) -> usize {
        let mut total = 0;
        total += lock(&self.token).prune();
        total += lock(&self.query).prune();
        total += lock(&self.memo).prune();
        total += lock(&self.cooldown).prune();
        total
    }

    pub fn stats(&self) -> Value {
        let token = lock(&self.token).stat();
        let query = lock(&self.query).stat();
        let memo = lock(&self.memo).stat();
        let cooldown = lock(&self.cooldown).stat();
        serde_json::json!({
            "token": {
                "len": token.len, "cap": token.cap, "hit_rate": token.hit_rate(),
                "evictions": token.evictions, "expirations": token.expirations,
            },
            "query": {
                "len": query.len, "cap": query.cap, "hit_rate": query.hit_rate(),
                "evictions": query.evictions, "expirations": query.expirations,
            },
            "memo": {
                "len": memo.len, "cap": memo.cap, "hit_rate": memo.hit_rate(),
                "evictions": memo.evictions, "expirations": memo.expirations,
            },
            "cooldown": {
                "len": cooldown.len, "cap": cooldown.cap,
            },
        })
    }
}

/// `/search` 的缓存键：关键词 + 源集合 + limit（顺序无关）。
pub fn query_key(keyword: &str, keys: &[String], limit: usize) -> String {
    query_key_page(keyword, keys, limit, 0)
}

/// 分页版查询缓存键：关键词 + 源集合 + limit + offset（顺序无关）。
/// `offset == 0` 时与 [`query_key`] 完全一致，老缓存键保持兼容。
pub fn query_key_page(keyword: &str, keys: &[String], limit: usize, offset: usize) -> String {
    let mut sorted: Vec<String> = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
    sorted.sort();
    sorted.dedup();
    let base = format!(
        "q:{}|{}|{}",
        keyword.trim().to_lowercase(),
        sorted.join(","),
        limit
    );
    if offset == 0 {
        base
    } else {
        format!("{base}|o:{offset}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache<V: Clone>(cap: usize, ttl_ms: u64) -> LruTtl<V> {
        LruTtl::new(cap, Some(Duration::from_millis(ttl_ms)))
    }

    #[test]
    fn get_and_put_roundtrip() {
        let mut c = cache::<u32>(4, 10_000);
        c.put("a", 1);
        assert_eq!(c.get("a"), Some(1));
        assert_eq!(c.get("missing"), None);
        let stat = c.stat();
        assert_eq!(stat.hits, 1);
        assert_eq!(stat.misses, 1);
        assert_eq!(stat.len, 1);
    }

    #[test]
    fn ttl_expires_on_read() {
        let mut c = cache::<u32>(4, 20);
        c.put("a", 1);
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(c.get("a"), None);
        assert_eq!(c.stat().expirations, 1);
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn lru_evicts_least_recently_used() {
        let mut c = cache::<u32>(2, 10_000);
        c.put("a", 1);
        c.put("b", 2);
        // 触一下 a，让 b 变成最久未用
        assert_eq!(c.get("a"), Some(1));
        c.put("c", 3);
        assert_eq!(c.len(), 2);
        assert_eq!(c.get("a"), Some(1), "a 刚被用过，应留下");
        assert_eq!(c.get("b"), None, "b 被淘汰");
        assert_eq!(c.get("c"), Some(3));
        assert!(c.stat().evictions >= 1);
    }

    #[test]
    fn capacity_is_respected_under_many_writes() {
        let mut c = cache::<u32>(8, 60_000);
        for i in 0..500 {
            c.put(format!("k{i}"), i);
        }
        assert!(c.len() <= 8, "len={}", c.len());
        // 最新的键一定在
        assert_eq!(c.get("k499"), Some(499));
        assert!(c.stat().evictions >= 400);
    }

    #[test]
    fn remove_and_clear() {
        let mut c = cache::<u32>(4, 10_000);
        c.put("a", 1);
        assert_eq!(c.remove("a"), Some(1));
        assert_eq!(c.get("a"), None);
        c.put("b", 2);
        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn prune_drops_expired_only() {
        let mut c = LruTtl::<u32>::new(8, None);
        c.put_ttl("short", 1, Some(Duration::from_millis(10)));
        c.put_ttl("long", 2, Some(Duration::from_secs(60)));
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(c.prune(), 1);
        assert_eq!(c.get("long"), Some(2));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn peek_does_not_count_hits() {
        let mut c = cache::<u32>(4, 10_000);
        c.put("a", 1);
        assert_eq!(c.peek("a"), Some(&1));
        assert_eq!(c.stat().hits, 0);
    }

    #[test]
    fn query_key_is_order_insensitive() {
        let a = query_key("晴天", &["wy".to_string(), "kw".to_string()], 10);
        let b = query_key(" 晴天 ", &["kw".to_string(), "wy".to_string()], 10);
        assert_eq!(a, b);
        let c = query_key("晴天", &["wy".to_string()], 10);
        assert_ne!(a, c);
        // 分页键：offset=0 与旧键一致，offset>0 必须区分开。
        assert_eq!(query_key_page("晴天", &["wy".to_string(), "kw".to_string()], 10, 0), a);
        let p2 = query_key_page("晴天", &["wy".to_string(), "kw".to_string()], 10, 10);
        assert_ne!(a, p2);
        let p3 = query_key_page("晴天", &["kw".to_string(), "wy".to_string()], 10, 10);
        assert_eq!(p2, p3, "offset 键也应与源顺序无关");
    }

    #[test]
    fn song_and_probe_namespaces_are_isolated() {
        let cfg = Config::default();
        let caches = Caches::new(&cfg);
        let song = Song {
            source: "wy".into(),
            id: "1".into(),
            name: "晴天".into(),
            ..Default::default()
        };
        caches.put_song("wy", "1", &song);
        assert_eq!(caches.get_song("wy", "1").unwrap().name, "晴天");
        assert!(caches.get_probe("wy:1").is_none());

        let entry = ProbeEntry {
            playable: true,
            size: Some(1024),
            ..Default::default()
        };
        caches.put_probe("wy:1", &entry);
        assert_eq!(caches.get_probe("wy:1"), Some(entry));
        assert!(caches.get_song("wy", "1").is_some());
    }

    #[test]
    fn cooldown_marks_and_clears() {
        let cfg = Config::default();
        let caches = Caches::new(&cfg);
        assert_eq!(caches.cooldown_remaining("kg"), 0.0);
        caches.mark_failed("kg", 5.0);
        assert!(caches.cooldown_remaining("kg") > 1.0);
        caches.mark_ok("kg");
        assert_eq!(caches.cooldown_remaining("kg"), 0.0);

        caches.kuwo_www_mark(30.0);
        assert!(caches.kuwo_www_remaining() > 1.0);
        caches.clear_all();
        assert_eq!(caches.kuwo_www_remaining(), 0.0);
    }

    #[test]
    fn stats_shape_has_four_namespaces() {
        let caches = Caches::new(&Config::default());
        let stats = caches.stats();
        for key in ["token", "query", "memo", "cooldown"] {
            assert!(stats.get(key).is_some(), "缺少 {key}");
        }
    }
}
