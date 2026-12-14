//! 任务中心：`task/{list,ack,retry}` 与 `search/index/rebuild`。
//!
//! 飞牛客户端用任务列表显示「删除曲目」这类一次性操作的进度，用 `ack` 打卡、
//! `retry` 重试。Go 侧 `compatAddTask`（`compat.go:785`）**只在内存里保留最近 20 条**，
//! 进程重启即清空 —— 这里照抄这个语义，不落盘：留一堆过期任务比清空更让客户端困惑。
//!
//! 曲库扫描不是一次性的「任务」，它有自己的状态机（`tingyu_core::ScanState`），
//! 所以 `list` 里由扫描状态现场拼出来，而不是塞进内存环。

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};
use std::sync::Arc;

use super::{envelope, require, require_admin};
use crate::state::AppState;

/// 内存里最多留几条（Go `compat.go:790`）。
const KEEP: usize = 20;

static TASKS: Mutex<Vec<Value>> = Mutex::new(Vec::new());

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 登记一条「已完成」的一次性任务，返回 `taskId`。
///
/// id 形状与 Go 一致：`<type>-<毫秒>-<6 位 hex>`。
pub fn add(typ: &str, name: &str, total: usize, ok: usize, fail: usize) -> String {
    let at = now_ms();
    let id = format!("{typ}-{at}-{}", crate::util::random_hex(3));
    let v = json!({
        "id": id,
        "type": typ,
        "name": name,
        "total": total,
        "successCount": ok,
        "failCount": fail,
        "done": true,
        "retryable": false,
        "canceled": false,
        "createdAt": at,
        "doneAt": at,
    });
    if let Ok(mut list) = TASKS.lock() {
        list.push(v);
        while list.len() > KEEP {
            list.remove(0);
        }
    }
    id
}

/// `GET /task/list` —— 扫描任务（若有）+ 最近的一次性任务。
pub async fn task_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let mut list: Vec<Value> = Vec::new();
    let scan = st.scanner.state();
    if scan.started_at > 0 {
        list.push(json!({
            "id": format!("scan-{}", scan.started_at),
            "type": "fileScan",
            "name": "曲库扫描",
            "total": scan.total,
            "successCount": scan.done,
            "failCount": scan.failed,
            "done": !scan.running,
            "retryable": false,
            "canceled": scan.cancelled,
            "createdAt": scan.started_at.saturating_mul(1000),
            "doneAt": scan.ended_at.saturating_mul(1000),
        }));
    }
    if let Ok(items) = TASKS.lock() {
        list.extend(items.iter().cloned());
    }
    envelope::ok(json!({ "list": list }))
}

/// `POST /task/ack`：`{taskId}`。Go 侧同样只回 `{ok:true}`，不记账。
pub async fn task_ack(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    _body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    envelope::ok(json!({"ok": true}))
}

/// `POST /task/retry`：Go 侧一律重扫曲库（失败任务没有可重放的粒度）。
pub async fn task_retry(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    // 管理端点（Go `compat.go:154`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    st.ops.start_scan(true);
    envelope::ok(json!({"ok": true}))
}

/// `POST /search/index/rebuild` —— 重建索引并回报三个计数。
pub async fn rebuild_index(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    // 管理端点（Go `compat.go:155`，`compatAdmin`）。
    let _who = match require_admin(&st, &headers) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    st.db.reindex();
    let stats = st.db.stats();
    envelope::ok(json!({
        "trackCount": stats.tracks,
        "albumCount": stats.albums,
        "artistCount": stats.artists,
    }))
}
