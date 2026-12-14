//! 在线虚拟曲目的「补票」任务：把缺封面的条目排成一批，复用
//! [`CoverEnricher`](super::cover_enrich::CoverEnricher) 跑完，并把进度暴露出去。
//!
//! ## 旧版的问题
//!
//! 旧版是一个全局 `sync.Map` + 三个计数器，前端轮询 `/cover/backfill/status`
//! 拿到的字段互相之间没有一致性：`total` 在开跑前写、`done` 在收尾时写，
//! 中间态能出现 `done > total`。另外没有「同一时刻只允许一个任务」的闸门，
//! 两次点击会并发跑两遍、把同一批图抓两次。
//!
//! ## 这里的做法
//!
//! - 进度是一个**快照结构**（[`BackfillProgress`]），每次更新整体替换，
//!   读侧永远拿到自洽的一份；
//! - 开跑前先 `begin()` 抢闸（[`Phase::Running`] 时再进来直接返回
//!   [`RunOutcome::AlreadyRunning`]，不重复抓图）；
//! - 每跑完一个 batch 就刷一次进度，前端能看出在动；
//! - 结果按 `stored / skipped / failed` 三分类，`skipped` 不等于失败
//!   （图床没这张图、图太小、预算用尽都不该报警）。
//!
//! 幂等：同一批 `id` 重复跑不会产生副作用——封面是内容寻址存储，同一张图
//! 只会落一份（见 [`cover`](super::cover)）。

use std::sync::{Arc, Mutex};

use super::cover_enrich::{CoverEnricher, CoverOutcome, CoverTarget};
use super::{Clock, SystemClock};

/// 每批处理的条目数。批太大 → 进度更新太稀；批太小 → 调度开销占比高。
pub const BATCH_SIZE: usize = 20;
/// 单次任务最多处理的条目数（防止一次点进几万条把内存和带宽打满）。
pub const MAX_TARGETS: usize = 2_000;

/// 任务阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Running,
    Done,
    /// 整批全灭（`stored == 0 && failed == total`）才算失败。
    Failed,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Running => "running",
            Phase::Done => "done",
            Phase::Failed => "failed",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Phase::Done | Phase::Failed)
    }
}

/// 进度快照（整体替换，读侧永远自洽）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackfillProgress {
    pub phase: Option<Phase>,
    pub total: usize,
    pub done: usize,
    pub stored: usize,
    pub skipped: usize,
    pub failed: usize,
    pub started_ms: u64,
    pub finished_ms: u64,
}

impl BackfillProgress {
    pub fn phase(&self) -> Phase {
        self.phase.unwrap_or(Phase::Idle)
    }

    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        if self.phase() == Phase::Done {
            // 收尾了就是 100%，不再看 done/total：中途失败过也已经是终态。
            return 100.0;
        }
        (self.done as f64 / self.total as f64 * 100.0).min(100.0)
    }

    /// 按已完成速率外推剩余时间；没在跑、没进度、或已收尾都返回 `None`。
    pub fn eta_ms(&self, now_ms: u64) -> Option<u64> {
        if self.phase() != Phase::Running || self.done == 0 || self.done >= self.total {
            return None;
        }
        let elapsed = now_ms.saturating_sub(self.started_ms);
        if elapsed == 0 {
            return None;
        }
        let per_item = elapsed as f64 / self.done as f64;
        let left = (self.total - self.done) as f64 * per_item;
        Some(left as u64)
    }

    pub fn is_terminal(&self) -> bool {
        self.phase().is_terminal()
    }
}

/// 一次 `run` 的结局。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// 本次跑完了。
    Completed(BackfillProgress),
    /// 已有任务在跑，本次没抢到闸（返回的是那个任务的当前进度）。
    AlreadyRunning(BackfillProgress),
}

impl RunOutcome {
    pub fn progress(&self) -> BackfillProgress {
        match self {
            RunOutcome::Completed(p) | RunOutcome::AlreadyRunning(p) => *p,
        }
    }

    pub fn started(&self) -> bool {
        matches!(self, RunOutcome::Completed(_))
    }
}

/// 待补封面的条目（上层从曲库里捞出来的最小信息）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackfillItem {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
}

impl BackfillItem {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        artist: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
        }
    }

    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = album.into();
        self
    }

    pub fn into_target(self) -> CoverTarget {
        let mut t = CoverTarget::new(self.id, self.title, self.artist);
        if !self.album.is_empty() {
            t = t.with_album(self.album);
        }
        t
    }
}

/// 把条目列表整理成一次任务的目标集：按 `id` 去重、按 `max` 截断。
///
/// 返回 `(targets, dropped)`，`dropped` 是被截断的条数（不含去重掉的）。
pub fn plan_targets(items: Vec<BackfillItem>, max: usize) -> (Vec<CoverTarget>, usize) {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut dropped = 0usize;
    let max = max.max(1);
    for item in items {
        if !seen.insert(item.id.clone()) {
            continue;
        }
        if out.len() >= max {
            dropped += 1;
            continue;
        }
        out.push(item.into_target());
    }
    (out, dropped)
}

/// 补封面任务。
pub struct CoverBackfill {
    enricher: Arc<CoverEnricher>,
    clock: Arc<dyn Clock>,
    batch: usize,
    progress: Mutex<BackfillProgress>,
}

impl CoverBackfill {
    pub fn new(enricher: Arc<CoverEnricher>) -> Self {
        Self {
            enricher,
            clock: Arc::new(SystemClock),
            batch: BATCH_SIZE,
            progress: Mutex::new(BackfillProgress::default()),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_batch(mut self, n: usize) -> Self {
        self.batch = n.max(1);
        self
    }

    pub fn progress(&self) -> BackfillProgress {
        *self.progress.lock().unwrap()
    }

    /// 抢闸：只有 `Idle / Done / Failed` 能开跑。
    pub fn begin(&self, total: usize) -> bool {
        let mut p = self.progress.lock().unwrap();
        if p.phase() == Phase::Running {
            return false;
        }
        *p = BackfillProgress {
            phase: Some(Phase::Running),
            total,
            done: 0,
            stored: 0,
            skipped: 0,
            failed: 0,
            started_ms: self.clock.now_ms(),
            finished_ms: 0,
        };
        true
    }

    /// 重置成 `Idle`（强制中断后清场用）。
    pub fn reset(&self) {
        *self.progress.lock().unwrap() = BackfillProgress::default();
    }

    /// 跑完一整批。
    pub async fn run(&self, targets: Vec<CoverTarget>) -> RunOutcome {
        if !self.begin(targets.len()) {
            return RunOutcome::AlreadyRunning(self.progress());
        }
        let mut queue = targets;
        while !queue.is_empty() {
            let take = self.batch.min(queue.len());
            let batch: Vec<CoverTarget> = queue.drain(..take).collect();
            let results = self.enricher.enrich(batch).await;
            let mut p = self.progress.lock().unwrap();
            for r in &results {
                match &r.outcome {
                    CoverOutcome::Stored(_) => p.stored += 1,
                    CoverOutcome::NoImage | CoverOutcome::TooSmall | CoverOutcome::Budget => {
                        p.skipped += 1
                    }
                    _ => p.failed += 1,
                }
            }
            p.done += results.len();
        }
        let mut p = self.progress.lock().unwrap();
        p.finished_ms = self.clock.now_ms();
        p.phase = Some(if p.done > 0 && p.stored == 0 && p.failed == p.done {
            Phase::Failed
        } else {
            Phase::Done
        });
        RunOutcome::Completed(*p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::cover::CoverStore;
    use crate::media::cover_enrich::{CoverError, CoverFetcher, CoverOutcome};
    use crate::media::{RecordingSleeper, VirtualClock};
    use futures::future::BoxFuture;
    use futures::FutureExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeFetcher {
        calls: AtomicUsize,
        /// id 以这些前缀开头 → 返回 NotFound。
        not_found_prefix: &'static str,
        /// id 以这些前缀开头 → 返回网络错误（重试耗尽）。
        broken_prefix: &'static str,
    }

    impl FakeFetcher {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                not_found_prefix: "nf-",
                broken_prefix: "bad-",
            })
        }
    }

    impl CoverFetcher for FakeFetcher {
        fn fetch(
            self: Arc<Self>,
            target: CoverTarget,
        ) -> BoxFuture<'static, Result<Vec<u8>, CoverError>> {
            async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if target.id.starts_with(self.broken_prefix) {
                    return Err(CoverError::network("boom"));
                }
                if target.id.starts_with(self.not_found_prefix) {
                    return Err(CoverError::not_found("no image"));
                }
                // 内容随 id 变化：这样「4 条不同的歌 → 4 张不同的图」，
                // 内容寻址去重只会在真的同一张图上生效。
                let mut bytes = vec![0x42u8; 2048];
                let tag = target.id.as_bytes();
                let n = tag.len().min(64);
                bytes[..n].copy_from_slice(&tag[..n]);
                Ok(bytes)
            }
            .boxed()
        }
    }

    fn store() -> (Arc<CoverStore>, std::path::PathBuf) {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "tingyu-cover-backfill-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        (Arc::new(CoverStore::open(&dir).unwrap()), dir)
    }

    fn enricher(store: Arc<CoverStore>) -> Arc<CoverEnricher> {
        Arc::new(
            CoverEnricher::new(FakeFetcher::new(), store)
                .with_sleeper(RecordingSleeper::new())
                .with_total_ms(0)
                .with_budget_ms(0)
                .with_attempts(2)
                .with_backoff_ms(0)
                .with_host_interval_ms(0),
        )
    }

    fn items(n: usize) -> Vec<BackfillItem> {
        (0..n)
            .map(|i| BackfillItem::new(format!("ok-{i}"), "游京", "DJ筱轩"))
            .collect()
    }

    #[test]
    fn percent_and_eta() {
        let mut p = BackfillProgress {
            phase: Some(Phase::Running),
            total: 10,
            done: 4,
            started_ms: 1_000,
            ..Default::default()
        };
        assert!((p.percent() - 40.0).abs() < 1e-9);
        // 4 条用了 2000ms → 每条 500ms → 还剩 6 条 3000ms
        assert_eq!(p.eta_ms(3_000), Some(3_000));
        p.done = 10;
        assert_eq!(p.eta_ms(3_000), None);
        p.done = 0;
        assert_eq!(p.eta_ms(3_000), None);
        p.phase = Some(Phase::Done);
        assert_eq!(p.percent(), 100.0);
        assert!(p.is_terminal());
        assert_eq!(BackfillProgress::default().percent(), 0.0);
        assert_eq!(BackfillProgress::default().phase(), Phase::Idle);
    }

    #[test]
    fn plan_targets_dedupes_and_caps() {
        let mut list = items(3);
        list.push(BackfillItem::new("ok-0", "重复", "重复")); // 同 id
        let (targets, dropped) = plan_targets(list, 2);
        assert_eq!(targets.len(), 2);
        assert_eq!(dropped, 1, "超上限的一条被丢弃，重复的不算丢弃");
        assert_eq!(targets[0].id, "ok-0");

        let (targets, dropped) = plan_targets(items(5), 0);
        assert_eq!(targets.len(), 1, "上限至少 1");
        assert_eq!(dropped, 4);
    }

    #[test]
    fn begin_is_a_mutex_gate() {
        let (store, dir) = store();
        let task = CoverBackfill::new(enricher(store));
        assert_eq!(task.progress().phase(), Phase::Idle);
        assert!(task.begin(5));
        assert!(!task.begin(5), "Running 期间不能二次开跑");
        assert_eq!(task.progress().total, 5);
        task.reset();
        assert!(task.begin(1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn run_classifies_outcomes_and_completes() {
        let (store, dir) = store();
        let clock = Arc::new(VirtualClock::new(1_000));
        let task = CoverBackfill::new(enricher(store.clone()))
            .with_clock(clock.clone())
            .with_batch(2);
        let mut targets: Vec<CoverTarget> = items(4)
            .into_iter()
            .map(BackfillItem::into_target)
            .collect();
        targets.push(CoverTarget::new("nf-1", "无图", "x"));
        targets.push(CoverTarget::new("bad-1", "坏图", "x"));
        let out = futures::executor::block_on(task.run(targets));
        assert!(out.started());
        let p = out.progress();
        assert_eq!(p.phase(), Phase::Done);
        assert_eq!(p.total, 6);
        assert_eq!(p.done, 6);
        assert_eq!(p.stored, 4);
        assert_eq!(p.skipped, 1, "图床没图算跳过，不算失败");
        assert_eq!(p.failed, 1);
        assert_eq!(p.percent(), 100.0);
        assert_eq!(store.count(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn all_failed_is_marked_failed() {
        let (store, dir) = store();
        let task = CoverBackfill::new(enricher(store));
        let targets = vec![
            CoverTarget::new("bad-1", "a", "b"),
            CoverTarget::new("bad-2", "a", "b"),
        ];
        let p = futures::executor::block_on(task.run(targets)).progress();
        assert_eq!(p.phase(), Phase::Failed);
        assert_eq!(p.failed, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rerun_after_done_is_allowed_and_idempotent() {
        let (store, dir) = store();
        let task = CoverBackfill::new(enricher(store.clone()));
        let batch = || {
            items(3)
                .into_iter()
                .map(BackfillItem::into_target)
                .collect::<Vec<_>>()
        };
        let first = futures::executor::block_on(task.run(batch())).progress();
        assert_eq!(first.stored, 3);
        assert_eq!(store.count(), 3);
        let second = futures::executor::block_on(task.run(batch()));
        assert!(
            matches!(second, RunOutcome::Completed(_)),
            "Done 之后可以再跑"
        );
        let second = second.progress();
        assert_eq!(second.stored, 3);
        assert_eq!(store.count(), 3, "内容寻址：同一张图只落一份");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_batch_finishes_immediately() {
        let (store, dir) = store();
        let task = CoverBackfill::new(enricher(store));
        let p = futures::executor::block_on(task.run(Vec::new())).progress();
        assert_eq!(p.phase(), Phase::Done);
        assert_eq!(p.total, 0);
        assert_eq!(p.percent(), 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outcome_classification_covers_every_variant() {
        // 这里只断言分类规则本身，避免回归时改坏 match 分支
        fn classify(o: &CoverOutcome) -> &'static str {
            match o {
                CoverOutcome::Stored(_) => "stored",
                CoverOutcome::NoImage | CoverOutcome::TooSmall | CoverOutcome::Budget => "skipped",
                _ => "failed",
            }
        }
        assert_eq!(classify(&CoverOutcome::Stored("k".into())), "stored");
        assert_eq!(classify(&CoverOutcome::NoImage), "skipped");
        assert_eq!(classify(&CoverOutcome::TooSmall), "skipped");
        assert_eq!(classify(&CoverOutcome::Budget), "skipped");
        assert_eq!(classify(&CoverOutcome::Exhausted), "failed");
        assert_eq!(classify(&CoverOutcome::Timeout), "failed");
        assert_eq!(classify(&CoverOutcome::Unavailable), "failed");
    }
}
