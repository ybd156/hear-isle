//! 「在线曲目 → 本地曲目」的绑定意图。
//!
//! 用户收藏一首还没下载的在线歌时，不能直接写收藏表（收藏里存的是本地曲目 id）。
//! 所以先记一条 *pending*：等下载入库拿到本地 id，再把它补进收藏/歌单，并把这条
//! 记录标成 done。旧版把这段逻辑摊在 HTTP handler 里，重试和去重全靠临时判断；
//! 这里收成纯函数，状态机和去重规则都能单测。
//!
//! 状态：`pending → running → done | failed`。`failed` 允许重试回到 `pending`。

use serde::{Deserialize, Serialize};

use crate::model::Pending;

use super::download_meta::sanitize_component;

/// 一条 pending 超过这么久还没完成，就当失败（下载队列可能被清过）。
pub const STALE_SECS: i64 = 7 * 24 * 3600;
/// 收藏目标的固定写法。
pub const TARGET_FAV: &str = "fav";
/// 歌单目标前缀。
pub const TARGET_PLAYLIST: &str = "playlist:";

/// 绑定目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Favorites,
    Playlist(String),
}

impl Target {
    /// 解析 `target` 字符串。只接受 `fav` 和 `playlist:<非空 id>`。
    pub fn parse(raw: &str) -> Option<Target> {
        let t = raw.trim();
        if t == TARGET_FAV {
            return Some(Target::Favorites);
        }
        let id = t.strip_prefix(TARGET_PLAYLIST)?.trim();
        if id.is_empty() {
            None
        } else {
            Some(Target::Playlist(id.to_string()))
        }
    }

    pub fn as_target(&self) -> String {
        match self {
            Target::Favorites => TARGET_FAV.to_string(),
            Target::Playlist(id) => format!("{TARGET_PLAYLIST}{id}"),
        }
    }

    pub fn playlist_id(&self) -> Option<&str> {
        match self {
            Target::Favorites => None,
            Target::Playlist(id) => Some(id.as_str()),
        }
    }
}

/// 新建 pending 的入参。
#[derive(Debug, Clone, Default)]
pub struct PendingRequest {
    pub source: String,
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    /// `fav` 或 `playlist:<id>`。
    pub target: String,
    /// 同一次操作的幂等标记（可选）。
    pub token: String,
}

impl PendingRequest {
    pub fn new(source: &str, track_id: &str, name: &str, target: &str) -> Self {
        PendingRequest {
            source: source.to_string(),
            track_id: track_id.to_string(),
            name: name.to_string(),
            target: target.to_string(),
            ..Default::default()
        }
    }
}

/// 造一条 pending。
pub fn create(req: &PendingRequest, id: &str, now: i64) -> Result<Pending, String> {
    if req.source.trim().is_empty() {
        return Err("缺少源".to_string());
    }
    if req.track_id.trim().is_empty() {
        return Err("缺少曲目 id".to_string());
    }
    if Target::parse(&req.target).is_none() {
        return Err(format!("不认识的目标：{}", req.target));
    }
    let name = sanitize_component(&req.name, 200);
    Ok(Pending {
        id: id.to_string(),
        source: req.source.trim().to_string(),
        track_id: req.track_id.trim().to_string(),
        token: req.token.trim().to_string(),
        name: if name == "未命名" { String::new() } else { name },
        singer: req.singer.trim().to_string(),
        album: req.album.trim().to_string(),
        cover: req.cover.trim().to_string(),
        target: req.target.trim().to_string(),
        status: Pending::STATUS_PENDING.to_string(),
        error: String::new(),
        local_track_id: String::new(),
        created_at: now,
        updated_at: now,
    })
}

/// 同一个源 + 同一首歌 + 同一目标，只该有一条未完成记录。
pub fn find_open<'a>(
    list: &'a [Pending],
    source: &str,
    track_id: &str,
    target: &str,
) -> Option<&'a Pending> {
    list.iter().find(|p| {
        p.source == source
            && p.track_id == track_id
            && p.target == target
            && (p.status == Pending::STATUS_PENDING || p.status == Pending::STATUS_RUNNING)
    })
}

/// 同一首歌已经在某个目标里完成过（不必重复下载）。
pub fn find_done<'a>(
    list: &'a [Pending],
    source: &str,
    track_id: &str,
    target: &str,
) -> Option<&'a Pending> {
    list.iter().find(|p| {
        p.source == source
            && p.track_id == track_id
            && p.target == target
            && p.status == Pending::STATUS_DONE
    })
}

/// 开始处理。
pub fn mark_running(p: &mut Pending, now: i64) {
    p.status = Pending::STATUS_RUNNING.to_string();
    p.error.clear();
    p.updated_at = now;
}

/// 下载入库成功：记下本地曲目 id。
pub fn mark_done(p: &mut Pending, local_track_id: &str, now: i64) {
    p.status = Pending::STATUS_DONE.to_string();
    p.local_track_id = local_track_id.to_string();
    p.error.clear();
    p.updated_at = now;
}

/// 失败。`err` 会被截断，避免把整段 HTML 写进库。
pub fn mark_failed(p: &mut Pending, err: &str, now: i64) {
    p.status = Pending::STATUS_FAILED.to_string();
    p.error = truncate(err, 300);
    p.updated_at = now;
}

/// 失败的能不能再试：failed 且没有本地 id 就行（队列那边有自己的次数上限）。
pub fn can_retry(p: &Pending) -> bool {
    p.status == Pending::STATUS_FAILED && p.local_track_id.is_empty()
}

/// 回到排队状态。
pub fn reset_for_retry(p: &mut Pending, now: i64) -> bool {
    if !can_retry(p) {
        return false;
    }
    p.status = Pending::STATUS_PENDING.to_string();
    p.error.clear();
    p.updated_at = now;
    true
}

/// 超时未完成的记录（返回 id，调用方自己改）。
pub fn stale_ids(list: &[Pending], now: i64) -> Vec<String> {
    list.iter()
        .filter(|p| {
            (p.status == Pending::STATUS_PENDING || p.status == Pending::STATUS_RUNNING)
                && now - p.created_at > STALE_SECS
        })
        .map(|p| p.id.clone())
        .collect()
}

/// 按状态过滤。
pub fn by_status<'a>(list: &'a [Pending], status: &str) -> Vec<&'a Pending> {
    list.iter().filter(|p| p.status == status).collect()
}

/// 还没落地的（pending + running）。
pub fn open<'a>(list: &'a [Pending]) -> Vec<&'a Pending> {
    list.iter()
        .filter(|p| {
            p.status == Pending::STATUS_PENDING || p.status == Pending::STATUS_RUNNING
        })
        .collect()
}

/// 某首歌的绑定目标列表（展示「已收藏 / 已在歌单」）。
pub fn targets_of(list: &[Pending], source: &str, track_id: &str) -> Vec<String> {
    let mut out: Vec<String> = list
        .iter()
        .filter(|p| p.source == source && p.track_id == track_id && p.status == Pending::STATUS_DONE)
        .map(|p| p.target.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 计数汇总。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingSummary {
    pub pending: i32,
    pub running: i32,
    pub done: i32,
    pub failed: i32,
}

impl PendingSummary {
    pub fn open(&self) -> i32 {
        self.pending + self.running
    }

    pub fn total(&self) -> i32 {
        self.pending + self.running + self.done + self.failed
    }
}

pub fn summarize(list: &[Pending]) -> PendingSummary {
    let mut s = PendingSummary::default();
    for p in list {
        match p.status.as_str() {
            Pending::STATUS_PENDING => s.pending += 1,
            Pending::STATUS_RUNNING => s.running += 1,
            Pending::STATUS_DONE => s.done += 1,
            Pending::STATUS_FAILED => s.failed += 1,
            _ => {}
        }
    }
    s
}

/// 生成 pending 的 id：时间 + 源 + 曲目 id 的稳定散列，天然幂等。
pub fn pending_id(source: &str, track_id: &str, target: &str) -> String {
    let raw = format!("{source}\u{1}{track_id}\u{1}{target}");
    format!("pd-{}", &crate::model::sha1hex(&raw)[..16])
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.trim().to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, status: &str, source: &str, track: &str, target: &str) -> Pending {
        Pending {
            id: id.to_string(),
            source: source.to_string(),
            track_id: track.to_string(),
            name: "歌".to_string(),
            target: target.to_string(),
            status: status.to_string(),
            created_at: 100,
            updated_at: 100,
            ..Default::default()
        }
    }

    #[test]
    fn target_parsing() {
        assert_eq!(Target::parse("fav"), Some(Target::Favorites));
        assert_eq!(
            Target::parse("playlist:abc"),
            Some(Target::Playlist("abc".to_string()))
        );
        assert_eq!(Target::parse(" playlist: abc "), Some(Target::Playlist("abc".to_string())));
        assert_eq!(Target::parse("playlist:"), None);
        assert_eq!(Target::parse("playlist:   "), None);
        assert_eq!(Target::parse("favorites"), None);
        assert_eq!(Target::parse(""), None);
        assert_eq!(Target::Favorites.as_target(), "fav");
        assert_eq!(Target::Playlist("x".into()).as_target(), "playlist:x");
        assert_eq!(Target::Playlist("x".into()).playlist_id(), Some("x"));
        assert_eq!(Target::Favorites.playlist_id(), None);
    }

    #[test]
    fn create_validates_and_normalizes() {
        let req = PendingRequest::new("wy", "42", "同花顺", "fav");
        let got = create(&req, "pd1", 1000).expect("ok");
        assert_eq!(got.status, Pending::STATUS_PENDING);
        assert_eq!(got.created_at, 1000);
        assert_eq!(got.name, "同花顺");

        let bad = PendingRequest::new("", "42", "x", "fav");
        assert!(create(&bad, "pd2", 0).unwrap_err().contains("缺少源"));
        let bad = PendingRequest::new("wy", "  ", "x", "fav");
        assert!(create(&bad, "pd2", 0).unwrap_err().contains("缺少曲目 id"));
        let bad = PendingRequest::new("wy", "42", "x", "playlist:");
        assert!(create(&bad, "pd2", 0).unwrap_err().contains("不认识的目标"));
    }

    #[test]
    fn create_strips_illegal_chars_from_name() {
        let req = PendingRequest::new("wy", "42", "a/b:c", "fav");
        let got = create(&req, "pd1", 0).expect("ok");
        assert_eq!(got.name, "a b c");
    }

    #[test]
    fn dedupe_finds_open_but_not_done() {
        let list = vec![
            p("a", Pending::STATUS_RUNNING, "wy", "42", "fav"),
            p("b", Pending::STATUS_DONE, "wy", "43", "fav"),
        ];
        assert_eq!(find_open(&list, "wy", "42", "fav").map(|p| p.id.as_str()), Some("a"));
        assert!(find_open(&list, "wy", "43", "fav").is_none());
        assert_eq!(find_done(&list, "wy", "43", "fav").map(|p| p.id.as_str()), Some("b"));
        assert!(find_done(&list, "wy", "42", "fav").is_none());
    }

    #[test]
    fn state_transitions() {
        let mut item = p("a", Pending::STATUS_PENDING, "wy", "42", "fav");
        mark_running(&mut item, 200);
        assert_eq!(item.status, Pending::STATUS_RUNNING);
        assert_eq!(item.updated_at, 200);
        mark_done(&mut item, "track-1", 300);
        assert_eq!(item.status, Pending::STATUS_DONE);
        assert_eq!(item.local_track_id, "track-1");
        assert!(!can_retry(&item), "done 不能再重试");
    }

    #[test]
    fn failure_can_retry_and_reset() {
        let mut item = p("a", Pending::STATUS_PENDING, "wy", "42", "fav");
        mark_failed(&mut item, "403 防盗链", 300);
        assert_eq!(item.status, Pending::STATUS_FAILED);
        assert_eq!(item.error, "403 防盗链");
        assert!(can_retry(&item));
        assert!(reset_for_retry(&mut item, 400));
        assert_eq!(item.status, Pending::STATUS_PENDING);
        assert!(item.error.is_empty());
        // 已完成的不给重试
        let mut done = p("b", Pending::STATUS_DONE, "wy", "43", "fav");
        assert!(!reset_for_retry(&mut done, 400));
    }

    #[test]
    fn failure_message_is_truncated() {
        let mut item = p("a", Pending::STATUS_PENDING, "wy", "42", "fav");
        mark_failed(&mut item, &"错".repeat(500), 1);
        assert_eq!(item.error.chars().count(), 301, "300 字 + 省略号");
        assert!(item.error.ends_with('…'));
    }

    #[test]
    fn stale_only_touches_open_and_old() {
        let mut old = p("a", Pending::STATUS_PENDING, "wy", "42", "fav");
        old.created_at = 100;
        let mut fresh = p("b", Pending::STATUS_RUNNING, "wy", "43", "fav");
        fresh.created_at = 1000;
        let done = p("c", Pending::STATUS_DONE, "wy", "44", "fav");
        let list = vec![old, fresh, done];
        let ids = stale_ids(&list, 100 + STALE_SECS + 1);
        assert_eq!(ids, vec!["a".to_string()]);
    }

    #[test]
    fn summary_and_open() {
        let list = vec![
            p("a", Pending::STATUS_PENDING, "wy", "1", "fav"),
            p("b", Pending::STATUS_RUNNING, "wy", "2", "fav"),
            p("c", Pending::STATUS_DONE, "wy", "3", "fav"),
            p("d", Pending::STATUS_FAILED, "wy", "4", "fav"),
            p("e", Pending::STATUS_FAILED, "wy", "5", "fav"),
        ];
        let s = summarize(&list);
        assert_eq!(
            s,
            PendingSummary {
                pending: 1,
                running: 1,
                done: 1,
                failed: 2
            }
        );
        assert_eq!(s.open(), 2);
        assert_eq!(s.total(), 5);
        assert_eq!(open(&list).len(), 2);
        assert_eq!(by_status(&list, Pending::STATUS_FAILED).len(), 2);
    }

    #[test]
    fn targets_of_dedupes_and_ignores_open() {
        let list = vec![
            p("a", Pending::STATUS_DONE, "wy", "42", "fav"),
            p("b", Pending::STATUS_DONE, "wy", "42", "playlist:x"),
            p("c", Pending::STATUS_DONE, "wy", "42", "fav"),
            p("d", Pending::STATUS_PENDING, "wy", "42", "playlist:y"),
            p("e", Pending::STATUS_DONE, "kw", "42", "fav"),
        ];
        assert_eq!(
            targets_of(&list, "wy", "42"),
            vec!["fav".to_string(), "playlist:x".to_string()]
        );
    }

    #[test]
    fn pending_id_is_stable_and_distinct() {
        let a = pending_id("wy", "42", "fav");
        assert_eq!(a, pending_id("wy", "42", "fav"));
        assert_ne!(a, pending_id("wy", "42", "playlist:x"));
        assert_ne!(a, pending_id("kw", "42", "fav"));
        assert!(a.starts_with("pd-"));
        assert_eq!(a.len(), 3 + 16);
    }
}
