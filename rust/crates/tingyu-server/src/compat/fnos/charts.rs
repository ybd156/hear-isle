//! 在线榜单 → 飞牛「只读歌单」适配。
//!
//! 飞牛音乐（fnOS）协议里没有任何榜单接口（`docs/fnos.md` / 参考客户端都没有），
//! 所以要让飞牛 App 里能看到听屿的在线榜单，只能把它们**伪装成歌单**注入
//! `playlist/list`、`playlist/batch-detail`、`playlist/detail`、
//! `track/playlist-detail/list`，曲目本身仍走已注册的在线虚拟曲目。
//!
//! - guid 固定为 `fnchart-<source>-<id>`（例如 `fnchart-wy-3778678`）；
//! - 榜单目录（11 条）来自 `st.online.call("charts", {})`，磁盘 + 内存双缓存，
//!   请求路径上**只读缓存、不阻塞**，过期后后台刷新（`ensure_refresh`）；
//! - 榜单曲目来自 `st.online.call("chart", {source,id})`，首次打开榜单详情时
//!   把曲目批量登记为虚拟曲目并复用 `View::track` / `stream` / 歌词 / 封面。

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::collections::VirtualTrack;
use crate::state::AppState;

/// 榜单歌单 guid 前缀。
pub(super) const GUID_PREFIX: &str = "fnchart-";
/// 磁盘缓存文件（位于数据目录下）。
const CACHE_FILE: &str = "fnos-charts-cache.json";
/// 榜单目录刷新周期。
const TTL_SECS: i64 = 30 * 60;
/// 刷新失败后的重试间隔。
const RETRY_SECS: i64 = 2 * 60;
/// 发给上游的曲目上限（`charts_value("", 0)` 表示不限）。
const UPSTREAM_CHART_LIMIT: usize = 0;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChartEntry {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cover: String,
    /// 本次真实取到的曲目数（上游取不到时为 0，列表里会被藏掉）。
    #[serde(default)]
    pub count: i64,
    /// 目录刷新时间（秒），用作歌单的 createdAt / updatedAt。
    #[serde(default)]
    pub updated_at: i64,
}

impl ChartEntry {
    pub fn guid(&self) -> String {
        chart_guid(&self.source, &self.id)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    fetched_at: i64,
    #[serde(default)]
    entries: Vec<ChartEntry>,
}

struct Mem {
    data_dir: PathBuf,
    entries: Vec<ChartEntry>,
    fetched_at: i64,
    failed_at: i64,
    refreshing: bool,
    /// 刷新代号：每次刷新完成只有最新代号才写回，防止旧任务覆盖新缓存。
    generation: u64,
}

static MEM: LazyLock<Mutex<Option<Mem>>> = LazyLock::new(|| Mutex::new(None));
static NEXT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// `fnchart-wy-3778678` → `("wy", "3778678")`。
pub(super) fn parse_chart_guid(guid: &str) -> Option<(String, String)> {
    let rest = guid.trim().strip_prefix(GUID_PREFIX)?;
    let (source, id) = rest.split_once('-')?;
    let source = source.trim().to_ascii_lowercase();
    let id = id.trim().to_string();
    if source.is_empty() || id.is_empty() {
        return None;
    }
    Some((source, id))
}

pub(super) fn chart_guid(source: &str, id: &str) -> String {
    format!(
        "{GUID_PREFIX}{}-{}",
        source.trim().to_ascii_lowercase(),
        id.trim()
    )
}

fn cache_path(st: &AppState) -> PathBuf {
    st.data_dir().join(CACHE_FILE)
}

fn read_disk(st: &AppState) -> Option<CacheFile> {
    let txt = std::fs::read_to_string(cache_path(st)).ok()?;
    serde_json::from_str::<CacheFile>(&txt).ok()
}

fn write_disk(st: &AppState, file: &CacheFile) {
    let path = cache_path(st);
    let Ok(txt) = serde_json::to_string(file) else {
        return;
    };
    let tmp = path.with_extension("json.part");
    if std::fs::write(&tmp, txt).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 读当前数据目录对应的缓存（内存没有就从磁盘加载）。不触发刷新。
fn load_mem(st: &AppState) -> Vec<ChartEntry> {
    let dir = st.data_dir().to_path_buf();
    let mut g = MEM.lock().unwrap();
    if let Some(m) = g.as_ref() {
        if m.data_dir == dir {
            return m.entries.clone();
        }
    }
    let (entries, fetched_at) = match read_disk(st) {
        Some(f) => (f.entries, f.fetched_at),
        None => (Vec::new(), 0),
    };
    *g = Some(Mem {
        data_dir: dir,
        entries: entries.clone(),
        fetched_at,
        failed_at: 0,
        refreshing: false,
        generation: 0,
    });
    entries
}

/// 是否到了该刷新的时候（从未成功过 / 过期 / 失败后过了重试窗口）。
fn needs_refresh(entries: &[ChartEntry], fetched_at: i64, failed_at: i64, now: i64) -> bool {
    if entries.is_empty() {
        // 从没拿到过榜单：失败后 2 分钟重试，别每次请求都打上游。
        return now - failed_at >= RETRY_SECS;
    }
    if fetched_at <= 0 {
        return true;
    }
    now - fetched_at >= TTL_SECS
}

/// 当前榜单目录快照（只读缓存）。顺带在过期时踢一次后台刷新。
pub(super) fn catalog(st: &Arc<AppState>) -> Vec<ChartEntry> {
    let entries = load_mem(st);
    {
        let g = MEM.lock().unwrap();
        let now = crate::util::now_unix();
        if let Some(m) = g.as_ref() {
            if m.refreshing || !needs_refresh(&m.entries, m.fetched_at, m.failed_at, now) {
                return entries;
            }
        }
    }
    spawn_refresh(st);
    entries
}

/// 后台刷新榜单目录（`charts` 上游调用）。从不阻塞请求路径。
pub(super) fn spawn_refresh(st: &Arc<AppState>) {
    let generation = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
        let mut g = MEM.lock().unwrap();
        let dir = st.data_dir().to_path_buf();
        match g.as_mut() {
            Some(m) if m.data_dir == dir => {
                if m.refreshing {
                    return;
                }
                m.refreshing = true;
                m.generation = generation;
            }
            _ => {
                *g = Some(Mem {
                    data_dir: dir,
                    entries: Vec::new(),
                    fetched_at: 0,
                    failed_at: 0,
                    refreshing: true,
                    generation,
                });
            }
        }
    }
    let st2 = st.clone();
    let handle = tokio::runtime::Handle::try_current();
    let Ok(handle) = handle else {
        // 没有 tokio 运行时（同步测试环境）：清掉标记，别永远卡在 refreshing。
        if let Some(m) = MEM.lock().unwrap().as_mut() {
            m.refreshing = false;
        }
        return;
    };
    handle.spawn(async move {
        let res = st2
            .online
            .call("charts", &json!({ "kind": "", "limit": UPSTREAM_CHART_LIMIT }))
            .await;
        let now = crate::util::now_unix();
        let entries = match res {
            Ok(v) => parse_catalog(&v, now),
            Err(e) => {
                tracing::debug!("[fnos:charts] 刷新榜单目录失败：{e}");
                Vec::new()
            }
        };
        let ok = !entries.is_empty();
        if ok {
            write_disk(
                &st2,
                &CacheFile {
                    fetched_at: now,
                    entries: entries.clone(),
                },
            );
        }
        let mut g = MEM.lock().unwrap();
        let dir = st2.data_dir().to_path_buf();
        match g.as_mut() {
            Some(m) if m.data_dir == dir => {
                // 只让所属刷新任务收尾；被别的数据目录替换过就什么都不做。
                if m.generation != generation {
                    return;
                }
                m.refreshing = false;
                if ok {
                    m.entries = entries;
                    m.fetched_at = now;
                    m.failed_at = 0;
                } else {
                    m.failed_at = now;
                }
            }
            _ => {}
        }
    });
}

fn parse_catalog(v: &Value, now: i64) -> Vec<ChartEntry> {
    let mut out = Vec::new();
    let Some(arr) = v.get("items").and_then(Value::as_array) else {
        return out;
    };
    for it in arr {
        let source = it.get("source").and_then(Value::as_str).unwrap_or("").trim();
        let id = it.get("id").and_then(Value::as_str).unwrap_or("").trim();
        let count = it.get("count").and_then(Value::as_i64).unwrap_or(0);
        let name = it.get("name").and_then(Value::as_str).unwrap_or("").trim();
        // 上游取不到曲目的榜单（count=0，例如之前酷我/咪咕的「0 首」占位）直接不进目录。
        if source.is_empty() || id.is_empty() || count <= 0 || name.is_empty() {
            continue;
        }
        out.push(ChartEntry {
            source: source.to_ascii_lowercase(),
            id: id.to_string(),
            name: name.to_string(),
            cover: it
                .get("cover")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            count,
            updated_at: now,
        });
    }
    out
}

/// 按 `source + id` 在缓存里找榜单条目。
pub(super) fn find_entry(st: &AppState, source: &str, id: &str) -> Option<ChartEntry> {
    load_mem(st)
        .into_iter()
        .find(|e| e.source.eq_ignore_ascii_case(source.trim()) && e.id == id.trim())
}

/// `static/cover` 解析 `playlist_fnchart-..._v2` 用：返回榜单封面图 URL。
pub(super) fn cover_of(st: &AppState, guid: &str) -> String {
    let Some((source, id)) = parse_chart_guid(guid) else {
        return String::new();
    };
    find_entry(st, &source, &id)
        .map(|e| e.cover)
        .unwrap_or_default()
}

/// 只读歌单列表项（字段与 `collection::playlist_json` 一致）。
pub(super) fn playlist_json(e: &ChartEntry) -> Value {
    let guid = e.guid();
    let cover = if e.cover.trim().is_empty() {
        Value::Null
    } else {
        Value::String(format!("playlist_{guid}_v2"))
    };
    json!({
        "guid": guid,
        "name": e.name,
        "coverId": cover,
        "trackCount": e.count,
        "createdAt": e.updated_at,
        "updatedAt": e.updated_at,
    })
}

/// 榜单歌单的曲目（首次打开时把曲目登记为虚拟曲目）。返回 `(name, cover, track_ids)`。
pub(super) async fn load_chart_playlist(
    st: &Arc<AppState>,
    source: &str,
    id: &str,
) -> Result<(String, String, Vec<String>), String> {
    let v = st
        .online
        .call("chart", &json!({ "source": source, "id": id }))
        .await?;
    let entry = find_entry(st, source, id);
    let mut name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut cover = v
        .get("cover")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        name = entry
            .as_ref()
            .map(|e| e.name.clone())
            .unwrap_or_else(|| id.to_string());
    }
    if cover.is_empty() {
        cover = entry.as_ref().map(|e| e.cover.clone()).unwrap_or_default();
    }
    let mut tracks: Vec<VirtualTrack> = Vec::new();
    if let Some(arr) = v.get("items").and_then(Value::as_array) {
        for it in arr {
            let s = it
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or(source)
                .trim()
                .to_ascii_lowercase();
            let tid = it.get("id").and_then(Value::as_str).unwrap_or("").trim();
            if s.is_empty() || tid.is_empty() {
                continue;
            }
            let dur = it
                .get("duration")
                .and_then(Value::as_i64)
                .or_else(|| it.get("duration_s").and_then(Value::as_f64).map(|f| f as i64))
                .unwrap_or(0);
            tracks.push(VirtualTrack {
                source: s,
                id: tid.to_string(),
                name: it.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                singer: it.get("singer").and_then(Value::as_str).unwrap_or("").to_string(),
                album: it.get("album").and_then(Value::as_str).unwrap_or("").to_string(),
                cover: it.get("cover").and_then(Value::as_str).unwrap_or("").to_string(),
                duration_s: dur,
            });
        }
    }
    let ids = st.coll.register_virtual_tracks(&tracks);
    Ok((name, cover, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trip() {
        let g = chart_guid("WY", "3778678");
        assert_eq!(g, "fnchart-wy-3778678");
        assert_eq!(
            parse_chart_guid(&g),
            Some(("wy".to_string(), "3778678".to_string()))
        );
        assert!(parse_chart_guid("pldf0a9900c5aab5dd").is_none());
        assert!(parse_chart_guid("fnchart-wy").is_none());
        assert!(parse_chart_guid("fnchart--1").is_none());
    }

    #[test]
    fn parse_catalog_drops_empty_and_zero_count_charts() {
        let v = json!({
            "items": [
                {"source": "wy", "id": "3778678", "name": "热歌榜", "cover": "http://c/1.jpg", "count": 100},
                {"source": "kg", "id": "8888", "name": "酷狗TOP500", "cover": "", "count": 0},
                {"source": "", "id": "1", "name": "x", "count": 3},
                {"source": "tx", "id": "4", "name": "QQ飙升榜", "cover": "http://c/2.jpg", "count": 50}
            ]
        });
        let out = parse_catalog(&v, 1000);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].guid(), "fnchart-wy-3778678");
        assert_eq!(out[1].source, "tx");
        assert_eq!(out[1].count, 50);
        assert_eq!(out[1].updated_at, 1000);
    }

    #[test]
    fn playlist_json_shape_matches_normal_playlists() {
        let e = ChartEntry {
            source: "wy".to_string(),
            id: "3778678".to_string(),
            name: "网易云热歌榜".to_string(),
            cover: "http://c/1.jpg".to_string(),
            count: 100,
            updated_at: 1700000000,
        };
        let v = playlist_json(&e);
        assert_eq!(v["guid"], "fnchart-wy-3778678");
        assert_eq!(v["coverId"], "playlist_fnchart-wy-3778678_v2");
        assert_eq!(v["trackCount"], 100);
        assert_eq!(v["createdAt"], 1700000000);

        let no_cover = ChartEntry { cover: String::new(), ..e };
        assert!(playlist_json(&no_cover)["coverId"].is_null());
    }

    #[test]
    fn refresh_policy_retries_failures_every_two_minutes() {
        let now = 10_000;
        // 从未成功：失败后 2 分钟内不重试，之后重试
        assert!(!needs_refresh(&[], 0, now - 30, now));
        assert!(needs_refresh(&[], 0, now - RETRY_SECS, now));
        // 有数据：按 TTL 过期
        let e = vec![ChartEntry::default()];
        assert!(!needs_refresh(&e, now - TTL_SECS + 1, 0, now));
        assert!(needs_refresh(&e, now - TTL_SECS, 0, now));
    }

    #[test]
    fn cache_file_round_trips() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-charts-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let f = CacheFile {
            fetched_at: 123,
            entries: vec![ChartEntry {
                source: "wy".into(),
                id: "3778678".into(),
                name: "热歌榜".into(),
                cover: "http://c".into(),
                count: 5,
                updated_at: 123,
            }],
        };
        let txt = serde_json::to_string(&f).unwrap();
        let parsed: CacheFile = serde_json::from_str(&txt).unwrap();
        assert_eq!(parsed.fetched_at, 123);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].guid(), "fnchart-wy-3778678");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 编译期确认常量存在（TTL / RETRY 的语义在 refresh_policy 用例里验）。
    #[test]
    fn constants_are_sane() {
        assert!(TTL_SECS > RETRY_SECS);
        assert!(RETRY_SECS > 0);
    }
}
