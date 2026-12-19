//! 直链记忆、同曲并发合并（singleflight）、四类缓存容器。
//!
//! 旧版每次播放都要重跑一遍取链链路（搜索 → 试脚本 → 探活 → 算码率），
//! 一次几十秒；同一首歌连点两次还会跑两遍。这里补三件事：
//!
//! * [`LinkMemo`]：`source\0id → 直链` 的 LRU+TTL（默认 15 分钟）。
//! * [`Flight`]：同键并发只跑一次，其余等待同一结果（不会打出 N 倍上游压力）。
//! * [`Caches`]：token / query / cooldown / memo 四类都带上限与 TTL。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use super::cache::LruTtl;
use super::error::{ErrKind, OnlineError, OnlineResult};

/// 直链默认记忆时长。
pub const LINK_MEMO_TTL: Duration = Duration::from_secs(15 * 60);

/// 一条解析出来的直链。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Link {
    pub url: String,
    /// 实际拿到的音质档位（`flac24bit` / `flac` / `320k` / `128k`）。
    pub quality: String,
    /// 产出它的脚本名（诊断用；非 LX 来源为空）。
    pub script: String,
    pub script_id: String,
    /// 内容长度（探测拿到的，0 表示未知）。
    pub size: i64,
    /// 探测到的真实容器扩展名（`flac` / `mp3` / `m4a`…；未知为空）。
    /// 脚本声明的 quality 只是它「打算给」的档位，本字段才是下载到的实际格式。
    pub ext: String,
    /// 实测码率（kbps，按时长折算；0 表示无法判断）。
    pub kbps: i64,
}

impl Link {
    pub fn new(url: impl Into<String>) -> Self {
        Link {
            url: url.into(),
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.url.trim().is_empty()
    }
}

/// `source` + `id` 的复合键（用 `\0` 分隔，避免 `a:b` 与 `a` + `:b` 撞车）。
pub fn memo_key(source: &str, id: &str) -> String {
    format!("{source}\u{0}{id}")
}

/// 直链记忆表。
pub struct LinkMemo {
    inner: LruTtl<String, Link>,
}

impl LinkMemo {
    pub fn new(cap: usize, ttl: Duration) -> Self {
        LinkMemo {
            inner: LruTtl::new(cap, ttl),
        }
    }

    pub fn default_sized() -> Self {
        LinkMemo::new(1024, LINK_MEMO_TTL)
    }

    pub fn get(&mut self, source: &str, id: &str) -> Option<Link> {
        let k = memo_key(source, id);
        self.inner.get(&k).filter(|l| !l.is_empty())
    }

    pub fn get_at(&mut self, source: &str, id: &str, now: Instant) -> Option<Link> {
        let k = memo_key(source, id);
        self.inner.get_at(&k, now).filter(|l| !l.is_empty())
    }

    pub fn put(&mut self, source: &str, id: &str, link: Link) {
        if link.is_empty() {
            return;
        }
        self.inner.put(memo_key(source, id), link);
    }

    pub fn forget(&mut self, source: &str, id: &str) {
        self.inner.remove(&memo_key(source, id));
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

struct FlightSlot<T> {
    done: Notify,
    value: Mutex<Option<OnlineResult<T>>>,
}

impl<T> Default for FlightSlot<T> {
    fn default() -> Self {
        FlightSlot {
            done: Notify::new(),
            value: Mutex::new(None),
        }
    }
}

impl<T: Clone> FlightSlot<T> {
    fn settle(&self, v: OnlineResult<T>) {
        let mut slot = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(v);
        }
        drop(slot);
        self.done.notify_waiters();
    }
}

/// 同键合并：同一时刻只有一个执行者，其余等它的结果。
pub struct Flight<T> {
    inflight: Mutex<HashMap<String, Arc<FlightSlot<T>>>>,
}

impl<T: Clone> Default for Flight<T> {
    fn default() -> Self {
        Flight {
            inflight: Mutex::new(HashMap::new()),
        }
    }
}

impl<T: Clone> Flight<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 领跑或跟随。
    ///
    /// 领跑者执行 `work`；跟随者等待同一个结果。领跑者 panic 时由 [`LeaderGuard`]
    /// 兜底写入一个错误并唤醒等待者——否则跟随者会永久挂住。
    pub async fn run<F, Fut>(&self, key: String, work: F) -> OnlineResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = OnlineResult<T>>,
    {
        let (slot, leader) = {
            let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&key) {
                (existing.clone(), false)
            } else {
                let slot = Arc::new(FlightSlot::<T>::default());
                map.insert(key.clone(), slot.clone());
                (slot, true)
            }
        };

        if !leader {
            loop {
                // 先注册等待再检查结果，避免「检查完、通知已发」的丢失唤醒。
                let waiter = slot.done.notified();
                if let Some(v) = slot
                    .value
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    return v;
                }
                waiter.await;
            }
        }

        let guard = LeaderGuard {
            flight: self,
            key: key.clone(),
            slot: slot.clone(),
            settled: false,
        };
        let result = work().await;
        guard.finish(result)
    }
}

struct LeaderGuard<'a, T: Clone> {
    flight: &'a Flight<T>,
    key: String,
    slot: Arc<FlightSlot<T>>,
    settled: bool,
}

impl<T: Clone> LeaderGuard<'_, T> {
    fn finish(mut self, result: OnlineResult<T>) -> OnlineResult<T> {
        self.settled = true;
        self.slot.settle(result.clone());
        let mut map = self
            .flight
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.remove(&self.key);
        result
    }
}

impl<T: Clone> Drop for LeaderGuard<'_, T> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        // 领跑者被取消或 panic：给等待者一个明确错误，别让它们挂死。
        self.slot
            .settle(Err(OnlineError::new(ErrKind::Internal, "取链任务被中断")));
        if let Ok(mut map) = self.flight.inflight.lock() {
            map.remove(&self.key);
        }
    }
}

/// 四类缓存的统一容器。
///
/// 容量与 TTL 由调用方给（对应配置里的 `*_cap` / `*_ttl`），
/// 保证「长跑不涨内存」这条不是靠谁记得手动清。
pub struct Caches {
    pub token: LruTtl<String, String>,
    pub query: LruTtl<String, serde_json::Value>,
    /// 源冷却：key → 冷却截止时刻。用它替代「失败后睡一会儿」。
    pub cooldown: LruTtl<String, Instant>,
    pub memo: LruTtl<String, Link>,
}

impl Caches {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        token_cap: usize,
        token_ttl: Duration,
        query_cap: usize,
        query_ttl: Duration,
        cooldown_cap: usize,
        cooldown_ttl: Duration,
        memo_cap: usize,
        memo_ttl: Duration,
    ) -> Self {
        Caches {
            token: LruTtl::new(token_cap, token_ttl),
            query: LruTtl::new(query_cap, query_ttl),
            cooldown: LruTtl::new(cooldown_cap, cooldown_ttl),
            memo: LruTtl::new(memo_cap, memo_ttl),
        }
    }

    /// 默认尺寸（对应 sources 默认配置的量级）。
    pub fn default_sized() -> Self {
        Caches::new(
            4096,
            Duration::from_secs(600),
            512,
            Duration::from_secs(600),
            256,
            Duration::from_secs(20),
            4096,
            LINK_MEMO_TTL,
        )
    }

    /// 该源是否还在冷却中。
    pub fn cooling(&mut self, key: &str) -> bool {
        match self.cooldown.get(&key.to_string()) {
            Some(until) => Instant::now() < until,
            None => false,
        }
    }

    /// 让某源冷却一段时间。
    pub fn cool_down(&mut self, key: &str, dur: Duration) {
        self.cooldown.put(key.to_string(), Instant::now() + dur);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn memo_key_is_unambiguous() {
        assert_ne!(memo_key("a:b", "c"), memo_key("a", "b:c"));
        assert_eq!(memo_key("wy", "1"), "wy\u{0}1");
    }

    #[test]
    fn link_memo_hits_and_forgets() {
        let mut m = LinkMemo::new(8, Duration::from_secs(60));
        assert!(m.get("wy", "1").is_none());
        m.put("wy", "1", Link::new("http://a/1.mp3"));
        assert_eq!(m.get("wy", "1").unwrap().url, "http://a/1.mp3");
        m.forget("wy", "1");
        assert!(m.get("wy", "1").is_none());
    }

    #[test]
    fn empty_link_is_not_memoized() {
        let mut m = LinkMemo::new(8, Duration::from_secs(60));
        m.put("wy", "1", Link::default());
        assert!(m.get("wy", "1").is_none());
        assert!(m.is_empty());
    }

    #[test]
    fn link_memo_expires() {
        let mut m = LinkMemo::new(8, Duration::from_secs(10));
        let t0 = Instant::now();
        m.put("wy", "1", Link::new("http://a/1.mp3"));
        assert!(m.get_at("wy", "1", t0 + Duration::from_secs(11)).is_none());
    }

    #[tokio::test]
    async fn flight_runs_work_once_for_concurrent_callers() {
        let flight: Arc<Flight<u32>> = Arc::new(Flight::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let f = flight.clone();
            let h = hits.clone();
            tasks.push(tokio::spawn(async move {
                f.run("k".to_string(), || async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Ok(7u32)
                })
                .await
            }));
        }
        for t in tasks {
            assert_eq!(t.await.unwrap().unwrap(), 7);
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "同键只该跑一次");
        assert!(flight.is_empty(), "跑完应清空 in-flight 表");
    }

    #[tokio::test]
    async fn flight_propagates_error_to_all_waiters() {
        let flight: Arc<Flight<u32>> = Arc::new(Flight::new());
        let a = {
            let f = flight.clone();
            tokio::spawn(async move {
                f.run("k".to_string(), || async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Err(OnlineError::network("boom"))
                })
                .await
            })
        };
        let b = {
            let f = flight.clone();
            tokio::spawn(async move { f.run("k".to_string(), || async { Ok(1u32) }).await })
        };
        assert_eq!(a.await.unwrap().unwrap_err().kind(), ErrKind::Network);
        assert_eq!(b.await.unwrap().unwrap_err().kind(), ErrKind::Network);
    }

    #[test]
    fn caches_cooldown_window() {
        let mut c = Caches::default_sized();
        assert!(!c.cooling("wy"));
        c.cool_down("wy", Duration::from_secs(30));
        assert!(c.cooling("wy"));
        assert!(!c.cooling("kw"));
    }
}
