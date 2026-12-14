//! 事件上报：`POST /event/report`，body `{events:[{eventType,occurredAt,payload}]}`。
//!
//! 客户端上报失败会吞异常（不影响播放），所以这里**永远回成功**：落盘成一行行
//! JSONL 供排查，顺便把 `track_play` 记成播放历史（否则飞牛侧的「最近播放」永远空）。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use super::{envelope, require};
use crate::domain::ops::EventIn;
use crate::state::AppState;

/// `POST /event/report`。
pub async fn report(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let mut events: Vec<EventIn> = Vec::new();
    if let Some(arr) = v.get("events").and_then(|x| x.as_array()) {
        for item in arr {
            if let Ok(e) = serde_json::from_value::<EventIn>(item.clone()) {
                events.push(e);
            }
        }
    }
    if events.is_empty() {
        return envelope::ok(json!({"accepted": 0}));
    }
    // 先记历史，再落盘（历史写库，事件写文件）。
    for e in &events {
        if !e.event_type.eq_ignore_ascii_case("track_play") {
            continue;
        }
        let Some(guid) = e.payload.get("trackGUID").and_then(|x| x.as_str()) else {
            continue;
        };
        let guid = guid.trim();
        if guid.is_empty() {
            continue;
        }
        st.coll.add_history(&who.user, guid, 0, "fnos");
    }
    let n = st.ops.record_events(&events);
    envelope::ok(json!({"accepted": n}))
}
