//! 曲库读接口：统计、专辑、艺术家、曲目、搜索、目录浏览、曲库根、扫描、设置、日志。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{admin, auth, json_body, St};
use crate::domain::library::TrackQuery;
use crate::envelope::{ok, ApiError};

fn track_query(q: &HashMap<String, String>) -> TrackQuery {
    let mut tq = TrackQuery::default();
    tq.album_id = crate::util::q_opt(q, "albumId");
    tq.artist_id = crate::util::q_opt(q, "artistId");
    tq.genre = crate::util::q_opt(q, "genre");
    tq.format = crate::util::q_opt(q, "format");
    tq.q = crate::util::q_opt(q, "q");
    tq.dup_only = crate::util::q_flag(q, "dup");
    tq.include_hidden = crate::util::q_flag(q, "hidden");
    tq.sort = crate::util::q_str(q, "sort", "default");
    let (limit, offset) = crate::util::page_params(q, 500);
    tq.limit = limit;
    tq.offset = offset;
    tq
}

pub async fn stats(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    // Go 的 db.Stats() 把 LastScan 一并塞进响应（前端首页直接读 scan.running 判扫描态），
    // 这里保持同构，不是冗余字段。
    let mut s = st.ops.stats();
    s["scan"] = serde_json::to_value(st.ops.scan_state()).unwrap_or(serde_json::Value::Null);
    Ok(ok(s))
}

pub async fn albums(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let sort = crate::util::q_str(&q, "sort", "name").to_string();
    let (limit, offset) = crate::util::page_params(&q, 200);
    let page = st.lib.albums(&sort, limit, offset);
    Ok(ok(page))
}

pub async fn album(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::normalize_sub(&id).ok_or_else(|| ApiError::bad_request("路径非法"))?;
    let Some(a) = st.lib.album(&id) else {
        return Err(ApiError::not_found("专辑不存在"));
    };
    let tracks = st.lib.album_tracks(&id);
    Ok(ok(json!({
        "album": a,
        "cover": st.lib.album_online_cover(&id),
        "tracks": tracks,
    })))
}

pub async fn delete_album(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.lib.album(&id).is_none() {
        return Err(ApiError::not_found("专辑不存在"));
    }
    let ids: Vec<String> = st.lib.album_tracks(&id).into_iter().map(|t| t.id).collect();
    Ok(ok(delete_tracks(&st, &ids, &q).await))
}

pub async fn artists(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let sort = crate::util::q_str(&q, "sort", "name").to_string();
    let (limit, offset) = crate::util::page_params(&q, 500);
    Ok(ok(st.lib.artists(&sort, limit, offset)))
}

pub async fn artist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::normalize_sub(&id).ok_or_else(|| ApiError::bad_request("路径非法"))?;
    let Some(a) = st.lib.artist(&id) else {
        return Err(ApiError::not_found("艺术家不存在"));
    };
    Ok(ok(json!({
        "artist": a,
        "albums": st.lib.artist_albums(&id),
        "tracks": st.lib.artist_tracks(&id),
    })))
}

pub async fn delete_artist(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.lib.artist(&id).is_none() {
        return Err(ApiError::not_found("艺术家不存在"));
    }
    let ids: Vec<String> = st.lib.artist_tracks(&id).into_iter().map(|t| t.id).collect();
    Ok(ok(delete_tracks(&st, &ids, &q).await))
}

pub async fn artist_rules(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    Ok(ok(artist_rules_body(&st)))
}

/// 用户可编辑的艺术家规则文件（`<data>/artist-alias.json`）。
const ARTIST_ALIAS_FILE: &str = "artist-alias.json";

/// 规则文件不存在时给前端看的示例（与旧版 `artistAliasExample` 一致）。
const ARTIST_ALIAS_EXAMPLE: &str = r#"{
  "aliases": {
    "周杰伦": ["周杰倫", "Jay Chou"],
    "蒋雪儿": ["蒋雪儿Snow.J", "Snow.J"]
  },
  "drop": ["群星", "Various Artists", "佚名"],
  "strip": ["官方", "退网", "翻唱"]
}"#;

/// 规则文件内容 + 编译后的三张表，一次性下发给前端。
///
/// 原始文本一并返回：前端保存时要在原文上只改三个字段，整份重建会把手写的
/// 其它键悄悄吃掉（保存接口只收整份 JSON 文本）。
fn artist_rules_body(st: &St) -> Value {
    use tingyu_core::media::norm::{self, ArtistRules};

    let path = st.data_dir().join(ARTIST_ALIAS_FILE);
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    let builtin = ArtistRules::builtin();
    let rules = if content.trim().is_empty() {
        builtin.clone()
    } else {
        // 文件写坏了不能让面板打不开：退回内置规则，content 原样带出去让人修。
        builtin.with_user_json(&content).unwrap_or_else(|_| builtin.clone())
    };
    let user: Value = serde_json::from_str(&content).unwrap_or(Value::Null);
    let list_of = |key: &str, fallback: &[&str]| -> Vec<Value> {
        match user.get(key).and_then(|v| v.as_array()) {
            Some(a) => a.clone(),
            None => fallback.iter().map(|s| json!(s)).collect(),
        }
    };
    json!({
        "path": path.to_string_lossy(),
        "content": content,
        "aliases": rules.aliases(),
        "drop": list_of("drop", norm::DROP_NAMES),
        "strip": list_of("strip", norm::STRIP_WORDS),
        "unknown": norm::ARTIST_UNKNOWN,
        "example": ARTIST_ALIAS_EXAMPLE,
    })
}

/// 保存规则文件并立即生效（不必重启）。
///
/// `changed` 在旧版是 `RenormalizeArtists()` 的返回值；Rust 侧没有那个入口，
/// 用「重扫后艺术家数量是否变化」作为近似，前端只拿它做提示文案。
pub async fn artist_rules_save(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct In {
        content: String,
    }
    let inp: In = json_body(&body, 1 << 20, "参数错误")?;
    if let Err(e) = tingyu_core::media::norm::ArtistRules::builtin().with_user_json(&inp.content) {
        return Err(ApiError::bad_request(format!("规则不是合法 JSON：{e}")));
    }
    let dir = st.data_dir().to_path_buf();
    let path = dir.join(ARTIST_ALIAS_FILE);
    let tmp = dir.join(format!("{ARTIST_ALIAS_FILE}.tmp"));
    std::fs::write(&tmp, inp.content.as_bytes())
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ApiError::internal(format!("写规则文件失败：{e}"))
        })?;
    let before = st.lib.artists("name", 1, 0).total;
    st.db.reindex();
    let artists = st.lib.artists("name", 1, 0).total;
    Ok(ok(json!({
        "changed": if artists == before { 0 } else { artists },
        "artists": artists,
        "path": path.to_string_lossy(),
    })))
}

pub async fn artist_renormalize(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    st.db.reindex_and_save();
    Ok(ok(json!({"ok": true})))
}

pub async fn tracks(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let tq = track_query(&q);
    Ok(ok(st.lib.tracks(&tq)))
}

pub async fn track(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(t) = st.lib.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let lyric = st.play.lyric(&t).await;
    Ok(ok(json!({"track": t, "lyric": lyric})))
}

pub async fn search(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let term = crate::util::q_trim(&q, "q").to_string();
    if term.is_empty() {
        return Ok(ok(json!({"tracks": [], "albums": [], "artists": []})));
    }
    Ok(ok(st.lib.search(&term, 100)))
}

pub async fn folders(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let root_raw = crate::util::q_trim(&q, "root").to_string();
    let path = crate::util::q_trim(&q, "path").to_string();
    // Go 的 handleFolders：不传 root 时回落到第一个曲库根，空库直接列空；
    // 只有「显式传了 root 且越界」才 403。原来的实现拿拼好的 sub 去校验，
    // 空库（没有 root）下必然 403，与 Go 不一致。
    let root = if root_raw.is_empty() {
        st.db.roots().into_iter().next().unwrap_or_default()
    } else {
        if !st.ops.within_roots(&root_raw) {
            return Err(ApiError::forbidden("目录不在曲库范围内"));
        }
        root_raw
    };
    let sub = if path.is_empty() {
        root.clone()
    } else if root.is_empty() {
        path
    } else {
        crate::util::join_under(&root, &path)
            .to_string_lossy()
            .to_string()
    };
    if crate::util::normalize_sub(&sub).is_none() {
        return Err(ApiError::bad_request("路径非法"));
    }
    Ok(ok(st.lib.folder_view(&root, &sub)))
}

pub async fn fs_dirs(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let raw = crate::util::q_trim(&q, "path").to_string();
    match st.ops.fs_dirs(&raw) {
        Ok(v) => Ok(ok(v)),
        Err(e) => {
            let _ = ctx;
            Err(ApiError::bad_request(e))
        }
    }
}

pub async fn roots(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let items = st.ops.roots();
    Ok(ok(json!({"total": items.len(), "items": items})))
}

pub async fn add_root(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        path: String,
    }
    let b: B = json_body(&body, 1 << 20, "参数错误")?;
    match st.ops.add_root(&b.path) {
        Ok(v) => Ok(ok(v)),
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn remove_root(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let path = crate::util::q_trim(&q, "path").to_string();
    if path.is_empty() {
        return Err(ApiError::bad_request("缺少 path 参数"));
    }
    let removed = st.ops.remove_root(&path);
    Ok(ok(json!({"removed": removed, "path": path})))
}

pub async fn scan_state(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    Ok(ok(st.ops.scan_state()))
}

pub async fn start_scan(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let force = crate::util::q_flag(&q, "force");
    let started = st.ops.start_scan(force);
    Ok(ok(json!({
        "started": started,
        "force": force,
        "state": st.ops.scan_state(),
    })))
}

pub async fn stop_scan(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let stopping = st.ops.stop_scan();
    Ok(ok(json!({
        "stopping": stopping,
        "state": st.ops.scan_state(),
    })))
}

pub async fn get_settings(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    // Go 的 handleSettings 返回的是「运行时面板」而不是裸配置：前端 auth.js:54
    // 直接读 s.weakPassword 决定是否显示改密横幅，views-online.js:355 读 s.settings
    // 里的在线源字段。只回 db.settings() 前端会静默拿不到这些值。
    let stats = st.ops.stats();
    Ok(ok(json!({
        "version": crate::config::VERSION,
        "user": ctx.user,
        "roots": st.ops.roots(),
        "settings": st.settings(),
        "weakPassword": st.weak_admin_password(),
        "dataDir": st.cfg.data_dir.to_string_lossy(),
        "ffmpeg": st.play.ffmpeg_path(),
        "transcode": st.play.ffmpeg_available(),
        "online": st.online.status(),
        "stats": {
            "tracks": stats["tracks"].clone(),
            "albums": stats["albums"].clone(),
            "artists": stats["artists"].clone(),
            "hidden": stats["hidden"].clone(),
        },
    })))
}

pub async fn put_settings(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let patch: HashMap<String, Value> = json_body(&body, 1 << 20, "参数错误")?;
    let patch: serde_json::Map<String, Value> = patch.into_iter().collect();
    match st.ops.update_settings(&patch) {
        Ok(s) => {
            // 设置写入成功后立刻作用到活着的队列：并发数与限速都不需要重启。
            st.dl_queue
                .set_concurrency(s.download_concurrency.clamp(1, 8) as usize);
            st.dl_queue.set_rate_kbps(s.download_rate_kbps.max(0) as u32);
            Ok(ok(s))
        }
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn logs(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let tail = crate::util::q_int_opt(&q, "lines").unwrap_or(200);
    let tail = tail.clamp(1, 2000) as usize;
    let Some(log_path) = st.cfg.log_file.clone() else {
        return Err(ApiError::bad_request("日志文件未配置"));
    };
    match st.ops.logs(&log_path, tail) {
        Ok(v) => Ok(ok(v)),
        Err(e) => Err(ApiError::bad_request(e)),
    }
}

pub async fn system_info(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let stats = st.ops.stats();
    Ok(ok(json!({
        "version": crate::config::VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "dataDir": st.cfg.data_dir.to_string_lossy(),
        "webDist": st.cfg.web_dist.as_ref().map(|p| p.to_string_lossy().to_string()),
        "ffmpeg": st.play.ffmpeg_available(),
        "startedAt": st.started_at,
        "tracks": stats.get("tracks").cloned().unwrap_or(json!(0)),
        "albums": stats.get("albums").cloned().unwrap_or(json!(0)),
        "artists": stats.get("artists").cloned().unwrap_or(json!(0)),
    })))
}

pub async fn restart(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    st.request_restart();
    let st2 = st.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        if st2.restart_requested() {
            // 这是**有意的**退出（前端点「重启」），但同样必须留痕：
            // 否则运维只能看到进程消失，分不清是崩溃还是重启。
            tracing::warn!(
                "[exit] 按 /api/restart 请求退出（设计如此：exit(0)，由外部守护/新进程接管）pid={}",
                std::process::id()
            );
            // 重启/退出都会 `process::exit`（不跑 Drop）：数据目录锁必须显式放掉，
            // 否则下一个进程要被自己的上一代挡住。
            crate::instlock::release_current();
            std::process::exit(0);
        }
    });
    Ok(ok(json!({"ok": true, "restarting": true})))
}

// ── 删除（单条 / 批量，供专辑、艺术家复用） ──────────────────────────────

pub async fn delete_track(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    Ok(ok(delete_tracks(&st, &[id], &q).await))
}

#[derive(Deserialize)]
struct BatchBody {
    #[serde(default, alias = "ids", alias = "trackGUIDs")]
    track_ids: Vec<String>,
}

pub async fn batch_delete(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: BatchBody = json_body(&body, 1 << 20, "参数错误")?;
    if b.track_ids.is_empty() {
        return Err(ApiError::bad_request("没有要删除的曲目"));
    }
    if b.track_ids.len() > 500 {
        return Err(ApiError::bad_request("一次最多删除 500 首"));
    }
    Ok(ok(delete_tracks(&st, &b.track_ids, &q).await))
}

/// 删除语义：`mode=lib` 只出库；`file` 只删文件；其它（默认）先移入回收站。
/// 返回 `{ok, removed, files[, failed, error]}`。
async fn delete_tracks(
    st: &crate::state::AppState,
    ids: &[String],
    q: &HashMap<String, String>,
) -> Value {
    let mode = st.ops.delete_mode(&crate::util::q_trim(q, "mode"));
    let mut removed = 0usize;
    let mut files = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;

    for id in ids {
        let Some(track) = st.db.track(id) else {
            continue;
        };
        let path = st.play.local_path(&track);
        let mut file_gone = false;
        if mode != "lib" {
            if let Some(p) = &path {
                let res: Result<(), String> = if mode == "file" {
                    std::fs::remove_file(p).map(|_| ()).map_err(|e| e.to_string())
                } else {
                    st.trash
                        .move_in(p)
                        .map(|_| ())
                        .ok_or_else(|| "移入回收站失败".to_string())
                };
                match res {
                    Ok(()) => {
                        files += 1;
                        file_gone = true;
                    }
                    Err(e) => {
                        failed += 1;
                        if first_err.is_none() {
                            first_err = Some(e.to_string());
                        }
                    }
                }
            }
        }
        if mode == "file" && !file_gone && path.is_some() {
            // 删文件失败时不出库，避免出现"记录还在、文件没了"的半状态。
            continue;
        }
        st.db.remove_track(id);
        st.coll.purge_track_refs(id);
        // 播放统计跟着曲目走（t127）。这里用**不落盘**的 `forget_play_stat`：
        // 删专辑会一次删几十首，逐首 `save_locked` 等于把整个 `library.json`
        // 重写几十遍；循环末尾的 `reindex_and_save()` 一次落盘就够。
        // 读接口仍会跳过查不到曲目的 id（双保险，见 `stats_api` 文件头）。
        st.db.forget_play_stat(id);
        removed += 1;
    }
    st.db.reindex_and_save();

    let mut v = json!({"ok": failed == 0, "removed": removed, "files": files});
    if failed > 0 {
        if let Some(m) = v.as_object_mut() {
            m.insert("failed".into(), json!(failed));
            m.insert("error".into(), json!(first_err.unwrap_or_default()));
        }
    }
    v
}
