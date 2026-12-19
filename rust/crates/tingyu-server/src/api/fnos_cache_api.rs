//! 飞牛客户端「缓存飞牛听过的音乐」管理接口（Web 设置 → 飞牛）。
//!
//! - `GET  /api/fnos/cache/list`   → `{enabled, total:{files,bytes,bytesTxt}, items:[…]}`
//! - `POST /api/fnos/cache/delete` → `{ids:[…]}` → `{removed, freed, freedTxt}`
//! - `POST /api/fnos/cache/clear`  → `{removed, freed, freedTxt}`

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;

use crate::api::{admin, auth, ok, St};
use crate::compat::fnos::cache as fcache;
use crate::envelope::ApiError;
use crate::util::human_bytes;

pub async fn list(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let entries = fcache::list_entries(&st);
    let bytes: u64 = entries.iter().map(|e| e.size).sum();
    let items: Vec<serde_json::Value> = entries.iter().map(fcache::entry_json).collect();
    let enabled = st.settings().fnos_cache_played;
    Ok(ok(json!({
        "enabled": enabled,
        "total": {
            "files": entries.len(),
            "bytes": bytes,
            "bytesTxt": human_bytes(bytes as i64),
        },
        "items": items,
    })))
}

#[derive(Deserialize, Default)]
pub struct IdsBody {
    #[serde(default)]
    pub ids: Vec<String>,
}

pub async fn delete(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: IdsBody = if body.is_empty() {
        IdsBody::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    if b.ids.is_empty() {
        return Err(ApiError::bad_request("ids 不能为空"));
    }
    let (removed, freed) = fcache::remove_ids(&st, &b.ids);
    Ok(ok(json!({
        "removed": removed,
        "freed": freed,
        "freedTxt": human_bytes(freed as i64),
    })))
}

pub async fn clear(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let (removed, freed) = fcache::clear_all(&st);
    Ok(ok(json!({
        "removed": removed,
        "freed": freed,
        "freedTxt": human_bytes(freed as i64),
    })))
}
