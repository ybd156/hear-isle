//! 歌单「缺歌体检」：把歌单里的每一首按本地文件 / 在线解析状态分类，
//! 供前端展示缺失原因并做批量补救。
//!
//! 分类口径：
//! * `local_missing`：曲目记录不存在，或本地曲目文件已不在磁盘上；
//! * `no_copyright`：在线曲目源站明确无版权 / 无可用音源；
//! * `resolve_failed`：在线取链遇到网络、超时、解析异常等失败；
//! * `unchecked`：本次没有真正检查（关闭在线检查、超出上限、总时限内没跑完、
//!   在线体系未初始化）—— 单独返回，绝不冒充「缺歌」。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::stream::{self, StreamExt};
use serde::Serialize;
use tingyu_core::online::{Budget, ErrKind, LxPolicy, OnlineError, PlayRequest};
use tingyu_core::Track;

use crate::state::AppState;

/// 在线取链并发度：太高容易触发源站限流，太低会让大歌单体检很慢。
const ONLINE_CONCURRENCY: usize = 6;
/// 单首在线解析的预算。
const ONLINE_PER_TRACK: Duration = Duration::from_secs(10);
/// 整个在线阶段的硬上限；超过后未完成的曲目记为 `unchecked`，不误判为失败。
const ONLINE_TOTAL: Duration = Duration::from_secs(25);
/// 默认最多在线检查多少首（按歌单顺序）。
pub const DEFAULT_ONLINE_LIMIT: usize = 60;
pub const MAX_ONLINE_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy)]
pub struct HealthOptions {
    /// 是否真的向在线源取链（false = 只查本地文件）。
    pub online: bool,
    /// 本次最多检查多少首在线曲目。
    pub limit: usize,
}

impl Default for HealthOptions {
    fn default() -> Self {
        HealthOptions {
            online: true,
            limit: DEFAULT_ONLINE_LIMIT,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HealthCounts {
    pub local_missing: usize,
    pub no_copyright: usize,
    pub resolve_failed: usize,
    pub unchecked: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthIssue {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source: String,
    pub online_id: String,
    /// `local_missing` / `no_copyright` / `resolve_failed` / `unchecked`
    pub kind: &'static str,
    /// 给用户看的简短中文原因。
    pub reason: String,
    /// 底层错误原文（排查用，可能为空）。
    pub detail: String,
    /// 在歌单里的原始顺序（0 起）。
    pub position: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistHealth {
    pub playlist_id: String,
    /// 歌单原始曲目数（含已失效的引用）。
    pub total: usize,
    /// 确认正常的曲目数。
    pub ok: usize,
    /// 实际检查过的曲目数（`total - unchecked`）。
    pub checked: usize,
    pub counts: HealthCounts,
    /// 确认有问题的曲目（按歌单顺序）。
    pub issues: Vec<HealthIssue>,
    /// 本次未检查的曲目（按歌单顺序）。
    pub unchecked: Vec<HealthIssue>,
    pub checked_at: i64,
}

fn issue_for(t: &Track, position: usize, kind: &'static str, reason: String, detail: String) -> HealthIssue {
    HealthIssue {
        track_id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        source: t.online_source.clone(),
        online_id: t.online_id.clone(),
        kind,
        reason,
        detail,
        position,
    }
}

fn dangling_issue(track_id: &str, position: usize) -> HealthIssue {
    HealthIssue {
        track_id: track_id.to_string(),
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        source: String::new(),
        online_id: String::new(),
        kind: "local_missing",
        reason: "曲目记录已不存在（可能已被删除或移出曲库）".to_string(),
        detail: String::new(),
        position,
    }
}

fn classify_online_error(err: &OnlineError) -> (&'static str, String) {
    let msg = err.message().to_lowercase();
    let looks_missing = matches!(err.kind(), ErrKind::NotFound | ErrKind::Unsupported)
        || msg.contains("没有返回直链")
        || msg.contains("无版权")
        || msg.contains("没有版权")
        || msg.contains("版权")
        || msg.contains("下架")
        || msg.contains("not found")
        || msg.contains("no copyright")
        || msg.contains("404");
    if looks_missing {
        ("no_copyright", "在线无版权或无可用音源".to_string())
    } else if err.kind() == ErrKind::Budget {
        ("resolve_failed", "解析超时".to_string())
    } else {
        ("resolve_failed", "在线解析失败".to_string())
    }
}

/// 对歌单做一次体检。调用方已完成权限校验并传入歌单详情。
pub async fn check(
    st: &AppState,
    playlist_id: &str,
    raw_track_ids: &[String],
    visible_tracks: &[Track],
    opts: HealthOptions,
) -> PlaylistHealth {
    let by_id: HashMap<&str, &Track> = visible_tracks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut issues: Vec<HealthIssue> = Vec::new();
    let mut unchecked: Vec<HealthIssue> = Vec::new();
    let mut online_tasks: Vec<(usize, Track)> = Vec::new();
    let mut total = 0usize;

    for (position, raw_id) in raw_track_ids.iter().enumerate() {
        let tid = raw_id.as_str();
        if tid.trim().is_empty() || !seen.insert(tid) {
            continue;
        }
        total += 1;
        let Some(t) = by_id.get(tid).copied() else {
            // 不是可见曲目：库里彻底没有记录才算缺歌；hidden 曲目（重复副本/
            // 已下载转正的在线曲）本来就按详情口径不展示，不应报缺。
            if st.db.track(tid).is_none() {
                issues.push(dangling_issue(tid, position));
            }
            continue;
        };
        if t.is_virtual() {
            if t.online_id.trim().is_empty() || t.online_source.trim().is_empty() {
                issues.push(issue_for(
                    t,
                    position,
                    "resolve_failed",
                    "在线曲目缺少音源信息，无法解析".to_string(),
                    "online_source/online_id 为空".to_string(),
                ));
            } else {
                online_tasks.push((position, t.clone()));
            }
        } else {
            let path = t.path.trim();
            if path.is_empty() {
                issues.push(issue_for(
                    t,
                    position,
                    "local_missing",
                    "曲目缺少本地文件路径".to_string(),
                    String::new(),
                ));
            } else if !Path::new(path).is_file() {
                issues.push(issue_for(
                    t,
                    position,
                    "local_missing",
                    format!("本地文件不存在：{path}"),
                    String::new(),
                ));
            }
        }
    }

    // 在线曲目：按歌单顺序取前 `limit` 首真正检查，其余明确标为未检查。
    let online_total = online_tasks.len();
    let core = st.core_online.as_ref();
    let mut to_check: Vec<(usize, Track)> = Vec::new();
    for (idx, (position, t)) in online_tasks.into_iter().enumerate() {
        if !opts.online {
            unchecked.push(issue_for(
                &t,
                position,
                "unchecked",
                "未检查在线曲目（本次仅检查本地文件）".to_string(),
                String::new(),
            ));
        } else if core.is_none() {
            unchecked.push(issue_for(
                &t,
                position,
                "unchecked",
                "在线音源未初始化，无法检查在线曲目".to_string(),
                String::new(),
            ));
        } else if idx >= opts.limit {
            unchecked.push(issue_for(
                &t,
                position,
                "unchecked",
                format!(
                    "超出单次体检上限（{} 首），还有 {} 首在线曲目未检查",
                    opts.limit,
                    online_total.saturating_sub(opts.limit)
                ),
                String::new(),
            ));
        } else {
            to_check.push((position, t));
        }
    }

    if let Some(online) = core {
        if !to_check.is_empty() {
            let settings = st.db.settings();
            let lx_only = settings.lx_only;
            let lx_policy = LxPolicy {
                first: settings.lx_first,
                fixed_order: settings.lx_fixed_order,
                top_only: settings.lx_top_only,
            };
            let quality = {
                let q = settings.preview_quality.trim();
                if q.is_empty() {
                    "auto".to_string()
                } else {
                    q.to_string()
                }
            };
            // 完成即写入：`None` = 解析正常，`Some(issue)` = 失败；超时被取消的
            // 任务不会留下记录，据此区分「正常」与「未检查」。
            let finished: Arc<Mutex<HashMap<String, Option<HealthIssue>>>> =
                Arc::new(Mutex::new(HashMap::new()));
            let work = stream::iter(to_check.iter().cloned()).for_each_concurrent(
                ONLINE_CONCURRENCY,
                |(position, t)| {
                let online = Arc::clone(online);
                let finished = Arc::clone(&finished);
                let quality = quality.clone();
                async move {
                    let req = PlayRequest {
                        source: t.online_source.clone(),
                        id: t.online_id.clone(),
                        name: t.title.clone(),
                        singer: t.artist.clone(),
                        album: t.album.clone(),
                        duration: i64::from(t.duration),
                        quality,
                        stream: true,
                        lx_only,
                        lx_policy,
                    };
                    let budget = Budget::new(ONLINE_PER_TRACK);
                    let outcome = online.play(&req, &budget).await;
                    let issue = match outcome {
                        Ok(p) if !p.url.trim().is_empty() => None,
                        Ok(_) => Some(issue_for(
                            &t,
                            position,
                            "resolve_failed",
                            "在线解析失败：未返回可播放地址".to_string(),
                            "empty url".to_string(),
                        )),
                        Err(e) => {
                            let (kind, reason) = classify_online_error(&e);
                            Some(issue_for(
                                &t,
                                position,
                                kind,
                                reason,
                                e.message().to_string(),
                            ))
                        }
                    };
                    if let Ok(mut map) = finished.lock() {
                        map.insert(t.id.clone(), issue);
                    }
                }
            },
            );
            let _ = tokio::time::timeout(ONLINE_TOTAL, work).await;
            let finished = finished.lock().map(|m| m.clone()).unwrap_or_default();
            for (position, t) in to_check {
                match finished.get(&t.id) {
                    Some(Some(issue)) => issues.push(issue.clone()),
                    Some(None) => {}
                    None => unchecked.push(issue_for(
                        &t,
                        position,
                        "unchecked",
                        "体检超时，未完成在线解析，请重试".to_string(),
                        String::new(),
                    )),
                }
            }
        }
    }

    let mut health = finalize(
        playlist_id,
        total,
        issues,
        unchecked,
    );
    health.checked_at = crate::util::now_unix();
    health
}

fn finalize(
    playlist_id: &str,
    total: usize,
    mut issues: Vec<HealthIssue>,
    mut unchecked: Vec<HealthIssue>,
) -> PlaylistHealth {
    issues.sort_by_key(|i| i.position);
    unchecked.sort_by_key(|i| i.position);
    let mut counts = HealthCounts::default();
    for i in &issues {
        match i.kind {
            "local_missing" => counts.local_missing += 1,
            "no_copyright" => counts.no_copyright += 1,
            "resolve_failed" => counts.resolve_failed += 1,
            _ => {}
        }
    }
    counts.unchecked = unchecked.len();
    let checked = total.saturating_sub(counts.unchecked);
    let ok = checked.saturating_sub(issues.len());
    PlaylistHealth {
        playlist_id: playlist_id.to_string(),
        total,
        ok,
        checked,
        counts,
        issues,
        unchecked,
        checked_at: 0,
    }
}
