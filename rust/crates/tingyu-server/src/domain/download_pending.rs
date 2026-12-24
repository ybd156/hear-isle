//! 「等待下载」列表：批量下载先把曲目排进这里，后台 worker 逐首解析直链后再
//! 交给真正的下载队列（`dl_queue`）。
//!
//! 以前 `POST /api/online/download/batch` 在请求线程里逐首 `core.play()` 取链，
//! 一批 50 首要等几十秒，前端「全部下载」和整个页面都跟着卡住。现在：
//!
//! 1. 批量端点只做参数校验 + 入等待列表，立刻返回；
//! 2. 固定几个后台 worker 从列表取 `waiting` 项，状态改为 `resolving`，
//!    调在线层 `core.play()`，成功后构造 `DownloadRequest` 进 `dl_queue` 并移出列表；
//! 3. 取链/入队失败时保留在列表里，状态 `failed` 并带 `error`，前端可重试或移除。
//!
//! 列表是进程内状态（和 `dl_queue` 一致，重启即清空）；同一用户同 `source:id`
//! 已有等待/解析中的条目、或已在下载队列活动中的条目不会重复入列。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tingyu_core::online::downloads::{DownloadRequest, Queue};
use tingyu_core::online::{Budget, LxPolicy, Online, PlayRequest};

pub const STATE_WAITING: &str = "waiting";
pub const STATE_RESOLVING: &str = "resolving";
pub const STATE_FAILED: &str = "failed";

/// 等待列表容量上限。批量端点单次最多 200 首，这里给足多次排队空间。
pub const MAX_PENDING: usize = 1000;

/// 后台解析 worker 数量。取链是网络 I/O 为主（单首最长 45s），几个并发就够，
/// 太多会把上游脚本同时打满。
pub const WORKER_COUNT: usize = 3;

/// 提交到等待列表的一首曲目（已由 handler 从请求体解析）。
#[derive(Debug, Clone, Default)]
pub struct NewItem {
    pub source: String,
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    pub duration: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingItem {
    pub id: String,
    pub user: String,
    pub source: String,
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    pub duration: i64,
    /// 期望音质/格式（原样传给 `PlayRequest.quality`）。
    pub quality: String,
    pub lx_only: bool,
    pub lx_policy: LxPolicy,
    /// `waiting` | `resolving` | `failed`
    pub state: String,
    pub error: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Default)]
pub struct AddResult {
    /// 本次真正进入等待列表（含把 failed 重置为 waiting）的条目。
    pub added: Vec<PendingItem>,
    /// 入列失败（缺少身份或超出上限）的条目：`(id, name, error)`。
    pub failed: Vec<(String, String, String)>,
    /// 已在等待/解析中，或已在下载队列活动中的重复条目数。
    pub skipped: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OwnerCheck {
    Ok,
    NotFound,
    Forbidden,
}

pub struct PendingDownloads {
    inner: Mutex<Vec<PendingItem>>,
    seq: AtomicU64,
    max: usize,
}

impl Default for PendingDownloads {
    fn default() -> Self {
        Self::new()
    }
}

impl PendingDownloads {
    pub fn new() -> Self {
        Self::with_max(MAX_PENDING)
    }

    pub fn with_max(max: usize) -> Self {
        Self {
            inner: Mutex::new(Vec::new()),
            seq: AtomicU64::new(1),
            max: max.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<PendingItem>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list_for(&self, user: &str, admin: bool) -> Vec<PendingItem> {
        self.lock()
            .iter()
            .filter(|it| admin || (!user.is_empty() && it.user == user))
            .cloned()
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<PendingItem> {
        self.lock().iter().find(|it| it.id == id).cloned()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.lock().iter().any(|it| it.id == id)
    }

    /// 把一批曲目放进等待列表。调用方负责提供该用户当前下载队列里的活动身份键
    /// （`(source_lower, track_id)`），避免用户连点「全部下载」重复排队。
    pub fn add_batch(
        &self,
        user: &str,
        quality: &str,
        lx_only: bool,
        lx_policy: LxPolicy,
        items: Vec<NewItem>,
        active: &HashSet<(String, String)>,
    ) -> Result<AddResult, String> {
        {
            let g = self.lock();
            if g.len() + items.len() > self.max {
                return Err(format!(
                    "等待下载列表已满（最多 {} 首），请等待后台解析完成或清理后再试",
                    self.max
                ));
            }
        }
        let mut out = AddResult::default();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut g = self.lock();
        let now = crate::util::now_unix();
        for it in items {
            let source = it.source.trim().to_string();
            let track_id = it.track_id.trim().to_string();
            if source.is_empty() || track_id.is_empty() {
                out.failed.push((
                    track_id,
                    it.name,
                    "缺少音源或曲目 id，无法加入等待下载".to_string(),
                ));
                continue;
            }
            let key = (source.to_ascii_lowercase(), track_id.clone());
            if !seen.insert(key.clone()) {
                // 同一批请求里重复出现的歌只排一次。
                out.skipped += 1;
                continue;
            }
            if active.contains(&key) {
                out.skipped += 1;
                continue;
            }
            if let Some(existing) = g
                .iter_mut()
                .find(|x| x.user == user && x.source.eq_ignore_ascii_case(&source) && x.track_id == track_id)
            {
                if existing.state == STATE_FAILED {
                    // 失败条目再次提交视为重试：覆盖为新的等待条目。
                    existing.name = it.name;
                    existing.singer = it.singer;
                    existing.album = it.album;
                    existing.cover = it.cover;
                    existing.duration = it.duration;
                    existing.quality = quality.to_string();
                    existing.lx_only = lx_only;
                    existing.lx_policy = lx_policy;
                    existing.state = STATE_WAITING.to_string();
                    existing.error.clear();
                    existing.updated_at = now;
                    out.added.push(existing.clone());
                } else {
                    out.skipped += 1;
                }
                continue;
            }
            if g.len() >= self.max {
                out.failed.push((
                    track_id,
                    it.name,
                    format!("等待下载列表已满（最多 {} 首）", self.max),
                ));
                continue;
            }
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let item = PendingItem {
                id: format!("pd-{now}-{seq}"),
                user: user.to_string(),
                source,
                track_id,
                name: it.name,
                singer: it.singer,
                album: it.album,
                cover: it.cover,
                duration: it.duration,
                quality: quality.to_string(),
                lx_only,
                lx_policy,
                state: STATE_WAITING.to_string(),
                error: String::new(),
                created_at: now,
                updated_at: now,
            };
            g.push(item.clone());
            out.added.push(item);
        }
        Ok(out)
    }

    /// 取出一条等待中的条目并置为 `resolving`。多个 worker 并发调用互不重复。
    pub fn claim_next(&self) -> Option<PendingItem> {
        let mut g = self.lock();
        let now = crate::util::now_unix();
        for it in g.iter_mut() {
            if it.state == STATE_WAITING {
                it.state = STATE_RESOLVING.to_string();
                it.error.clear();
                it.updated_at = now;
                return Some(it.clone());
            }
        }
        None
    }

    /// 解析成功并已进入下载队列：从等待列表移除。
    pub fn finish(&self, id: &str) {
        self.lock().retain(|it| it.id != id);
    }

    /// 解析/入队失败：保留条目并标记 failed，供前端展示与重试。
    pub fn fail(&self, id: &str, error: &str) {
        let mut g = self.lock();
        if let Some(it) = g.iter_mut().find(|x| x.id == id) {
            it.state = STATE_FAILED.to_string();
            it.error = error.to_string();
            it.updated_at = crate::util::now_unix();
        }
    }

    pub fn remove_for(&self, id: &str, user: &str, admin: bool) -> OwnerCheck {
        let mut g = self.lock();
        let Some(pos) = g.iter().position(|it| it.id == id) else {
            return OwnerCheck::NotFound;
        };
        if !admin && g[pos].user != user {
            return OwnerCheck::Forbidden;
        }
        g.remove(pos);
        OwnerCheck::Ok
    }

    /// 重试一条失败条目（重置为 `waiting` 等 worker 取走）。
    pub fn retry_for(&self, id: &str, user: &str, admin: bool) -> OwnerCheck {
        let mut g = self.lock();
        let Some(it) = g.iter_mut().find(|it| it.id == id) else {
            return OwnerCheck::NotFound;
        };
        if !admin && it.user != user {
            return OwnerCheck::Forbidden;
        }
        if it.state == STATE_FAILED {
            it.state = STATE_WAITING.to_string();
            it.error.clear();
            it.updated_at = crate::util::now_unix();
        }
        OwnerCheck::Ok
    }
}

/// 该用户在下载队列里仍活动的任务身份键（用于等待列表去重）。
pub fn active_keys(queue: &Queue, user: &str) -> HashSet<(String, String)> {
    queue
        .tasks()
        .into_iter()
        .filter(|t| t.user == user && t.state.is_active())
        .map(|t| (t.source.trim().to_ascii_lowercase(), t.track_id.trim().to_string()))
        .collect()
}

/// 源没给质量标签时按实际拿到扩展名反推（与 `online_api::quality_from_ext` 同口径）。
fn quality_from_ext(ext: &str) -> String {
    match ext.trim().to_ascii_lowercase().as_str() {
        "flac" | "ape" | "wav" | "dsf" | "dff" | "aiff" => "flac".to_string(),
        "mp3" => "320k".to_string(),
        "m4a" | "aac" => "128k".to_string(),
        _ => String::new(),
    }
}

/// 后台 worker：轮询等待列表，取链成功后进入下载队列。进程生命周期内常驻。
pub async fn run_worker(
    core: Arc<Online>,
    queue: Arc<Queue>,
    pending: Arc<PendingDownloads>,
    download_dir: PathBuf,
) {
    loop {
        let Some(it) = pending.claim_next() else {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        };
        // 用户可能在解析期间移除了这一条：解析完不再入队。
        let req = PlayRequest {
            source: it.source.clone(),
            id: it.track_id.clone(),
            name: it.name.clone(),
            singer: it.singer.clone(),
            album: it.album.clone(),
            duration: it.duration,
            quality: it.quality.clone(),
            stream: false,
            lx_only: it.lx_only,
            lx_policy: it.lx_policy,
        };
        let budget = Budget::new(Duration::from_secs(45));
        let played = match core.play(&req, &budget).await {
            Ok(p) => p,
            Err(e) => {
                pending.fail(&it.id, &format!("取链失败：{e}"));
                continue;
            }
        };
        if !pending.contains(&it.id) {
            continue;
        }
        let mut dreq = DownloadRequest::new(
            &played.source,
            &played.id,
            &played.name,
            &played.singer,
            &played.url,
        );
        dreq.album = played.album.clone();
        dreq.quality = if played.quality.is_empty() {
            quality_from_ext(&played.ext)
        } else {
            played.quality.clone()
        };
        dreq.ext = played.ext.clone();
        dreq.headers = played.headers.clone();
        dreq.dest_dir = download_dir.clone();
        dreq.user = it.user.clone();
        match queue.enqueue(dreq) {
            Ok(_task_id) => pending.finish(&it.id),
            Err(e) => pending.fail(&it.id, &format!("加入下载队列失败：{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> NewItem {
        NewItem {
            source: "wy".into(),
            track_id: id.into(),
            name: format!("歌{id}"),
            singer: "歌手".into(),
            ..Default::default()
        }
    }

    #[test]
    fn add_claim_fail_retry_and_remove() {
        let p = PendingDownloads::with_max(10);
        let empty = HashSet::new();
        let r = p.add_batch("u1", "flac", false, LxPolicy::default(), vec![item("1"), item("2")], &empty).unwrap();
        assert_eq!(r.added.len(), 2);
        assert!(r.added.iter().all(|x| x.state == STATE_WAITING));

        let first = p.claim_next().unwrap();
        assert_eq!(first.state, STATE_RESOLVING);
        let second = p.claim_next().unwrap();
        assert_ne!(first.id, second.id);
        assert!(p.claim_next().is_none());

        p.fail(&first.id, "取链失败");
        let got = p.get(&first.id).unwrap();
        assert_eq!(got.state, STATE_FAILED);
        assert_eq!(got.error, "取链失败");

        // 其他用户不能删/重试
        assert_eq!(p.remove_for(&first.id, "u2", false), OwnerCheck::Forbidden);
        assert_eq!(p.retry_for(&first.id, "u2", false), OwnerCheck::Forbidden);
        // 管理员可以
        assert_eq!(p.retry_for(&first.id, "admin", true), OwnerCheck::Ok);
        assert_eq!(p.get(&first.id).unwrap().state, STATE_WAITING);

        p.finish(&second.id);
        assert!(!p.contains(&second.id));
        assert_eq!(p.remove_for(&first.id, "u1", false), OwnerCheck::Ok);
        assert_eq!(p.remove_for(&first.id, "u1", false), OwnerCheck::NotFound);
    }

    #[test]
    fn dedupe_within_batch_and_against_active_and_pending() {
        let p = PendingDownloads::with_max(10);
        let mut active = HashSet::new();
        active.insert(("wy".to_string(), "9".to_string()));
        let r = p
            .add_batch(
                "u1",
                "",
                false,
                LxPolicy::default(),
                vec![item("1"), item("1"), item("9"), NewItem { source: "".into(), ..item("x") }],
                &active,
            )
            .unwrap();
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.skipped, 2);
        assert_eq!(r.failed.len(), 1);

        // 等待中的同身份再提交只跳过；失败条目再提交会重置为 waiting
        let r2 = p.add_batch("u1", "", false, LxPolicy::default(), vec![item("1")], &HashSet::new()).unwrap();
        assert!(r2.added.is_empty());
        assert_eq!(r2.skipped, 1);
        let id = p.list_for("u1", false)[0].id.clone();
        p.fail(&id, "失败");
        let r3 = p.add_batch("u1", "", false, LxPolicy::default(), vec![item("1")], &HashSet::new()).unwrap();
        assert_eq!(r3.added.len(), 1);
        assert_eq!(r3.added[0].state, STATE_WAITING);

        // 其他用户看不到 u1 的条目
        assert!(p.list_for("u2", false).is_empty());
        assert_eq!(p.list_for("u2", true).len(), 1);
    }

    #[test]
    fn capacity_is_enforced() {
        let p = PendingDownloads::with_max(2);
        let empty = HashSet::new();
        assert!(p
            .add_batch("u", "", false, LxPolicy::default(), vec![item("1"), item("2"), item("3")], &empty)
            .is_err());
        assert_eq!(p.list_for("u", false).len(), 0);
        assert!(p.add_batch("u", "", false, LxPolicy::default(), vec![item("1"), item("2")], &empty).is_ok());
        assert_eq!(p.list_for("u", false).len(), 2);
    }
}
