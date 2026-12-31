//! 排行榜的**真实**取数（对齐 Go `tingyu/charts.go`）。
//!
//! 为什么需要它：`tingyu-core/src/online/charts.rs` 里的 `CHARTS` 只是**目录**
//! （id/名字/分类），没有曲目；早先 `/api/online/charts` 直接回目录，于是
//! `count` 恒 0、`cover` 恒空——前端看到「榜单都是零首」。
//!
//! 这里做三件事：
//! 1. 每个源各自的公开接口真取曲目（网易云 `v6/playlist/detail`、
//!    QQ `fcg_v8_toplist_cp`、酷狗 `rank/song` + `album/info` 补封面、
//!    酷我 `kbangserver.kuwo.cn/ksong.s`、咪咕 `bmw/rank/rank-info`）；
//! 2. 进程内缓存（[`CACHE_TTL`]，键 `源:id`），**取到 0 条不缓存**，
//!    否则上游限流一次就会在 TTL 内稳定返回空榜；
//! 3. 单源失败只降级该源：`ChartData.error` 带原因，其它源照常返回。
//!
//! 解析与网络分开（`parse_*` 纯函数），单测不需要联网。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Ctx, PREVIEW_UA};

/// 榜单缓存 TTL（Go `chartCacheTTL = 10 * time.Minute`）。
pub const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// 单个榜单的一次取数预算。Go 是整表 8s 并行，这里按榜单给 6s。
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
/// `/api/online/charts` 整批的等待预算：到点还没回来的源按「超时」降级，
/// 保证冷启动首屏不会卡在一个慢源上。
pub const LIST_BUDGET: Duration = Duration::from_secs(8);
/// 缓存条数上限（15 个目录项 + 手动 `fresh=1`）。
const CACHE_CAP: usize = 64;
/// 酷狗 `album/info` 并发与预算（Go `fillKugouAlbums`：并发 10、6s）。
///
/// 封面补全只是锦上添花：之前并发 10、最多 60 个专辑、预算 6s，和整条榜单的
/// `FETCH_TIMEOUT`（也是 6s）撞在一起，酷狗榜单接口本身明明返回了 100 首，却会在
/// 补封面阶段被外层超时整条取消 → 线上「酷狗 0 首」。现在收紧预算并在
/// `fetch_kugou` 里硬超时兜底：补不到封面就保留榜单单曲（封面留空，前端有占位图）。
const KG_ALBUM_CONCURRENCY: usize = 16;
const KG_ALBUM_BUDGET: Duration = Duration::from_millis(2500);
const KG_ALBUM_MAX: usize = 24;

pub const NETEASE_DETAIL_API: &str = "https://music.163.com/api/v6/playlist/detail";
/// 网易云歌曲详情接口：`v6/playlist/detail` 只内联前 100 首，
/// 其余曲目要按 `playlist.trackIds` 批量补（单批最多 100 个 id）。
pub const NETEASE_SONG_DETAIL_API: &str = "https://music.163.com/api/song/detail";
/// 单批 `song/detail` 的 id 数（与 `netease.rs::SONG_DETAIL_BATCH` 一致）。
pub const NETEASE_SONG_DETAIL_BATCH: usize = 100;
pub const NETEASE_REFERER: &str = "https://music.163.com/";
/// 网易云榜单接口缺这三个 cookie 会回空 `tracks`（Go 原样照抄）。
pub const NETEASE_CHART_COOKIE: &str = "appver=8.9.70; os=pc; NMTID=00O1234567890abcdef";
pub const QQ_TOPLIST_API: &str = "https://c.y.qq.com/v8/fcg-bin/fcg_v8_toplist_cp.fcg";
pub const QQ_REFERER: &str = "https://y.qq.com/";
pub const QQ_ALBUM_COVER: &str = "https://y.gtimg.cn/music/photo_new/T002R300x300M000{albummid}_3.jpg";
pub const KUGOU_RANK_API: &str = "http://mobilecdn.kugou.com/api/v3/rank/song";
pub const KUGOU_ALBUM_API: &str = "http://mobilecdn.kugou.com/api/v3/album/info";
/// 酷我旧版榜单接口（`ksong.s`）：无需登录/CSRF，`fmt=json` 直接回 `musiclist`。
/// Web 的 `/api/www/bang/bang/musicList` 要 CSRF，裸请求会回 `The request is illegal!`。
pub const KUWO_RANK_API: &str = "https://kbangserver.kuwo.cn/ksong.s";
pub const KUWO_REFERER: &str = "http://www.kuwo.cn/rankList";
/// 咪咕榜单接口（免登录）：`data.contents[].songData` 是内嵌 JSON 字符串。
pub const MIGU_RANK_API: &str = "https://app.c.nf.migu.cn/bmw/rank/rank-info/v1.0";
pub const MIGU_REFERER: &str = "https://music.migu.cn/";

/// 榜单里的一首曲目。字段名与 `tingyu_core::online::charts::ChartTrack` 对齐，
/// 由 server 侧转成 `Value`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChartItem {
    pub source: String,
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    pub duration: i64,
    pub rank: i64,
}

/// 一个榜单的取数结果。`error` 非空表示这次没取到（曲目可能为空）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChartData {
    pub source: String,
    pub id: String,
    pub name: String,
    pub cover: String,
    pub items: Vec<ChartItem>,
    pub error: Option<String>,
}

impl ChartData {
    fn new(source: &str, id: &str) -> Self {
        ChartData {
            source: source.to_string(),
            id: id.to_string(),
            ..Default::default()
        }
    }

    pub fn ok(&self) -> bool {
        self.error.is_none() && !self.items.is_empty()
    }
}

/// 该源是否有真取实现（网易云/QQ/酷狗/酷我/咪咕）。
/// `/api/online/charts` 只回能取到的源，避免再出现「零首」的条目。
pub fn fetchable(source: &str) -> bool {
    matches!(norm_key(source).as_str(), "wy" | "kg" | "tx" | "kw" | "mg")
}

/// 源键归一：认别名（`netease`→`wy`、`qq`→`tx`、`kuwo`→`kw`、`migu`→`mg`…），
/// 不认的原样保留。
fn norm_key(source: &str) -> String {
    let s = source.trim().to_ascii_lowercase();
    crate::normalize_source(&s)
        .map(str::to_string)
        .unwrap_or(s)
}

// --------------------------------------------------------------------------
// 缓存
// --------------------------------------------------------------------------

struct Cached {
    at: Instant,
    data: ChartData,
}

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(source: &str, id: &str) -> String {
    format!("{source}:{id}")
}

/// 命中且未过期时返回缓存。
pub fn cached(source: &str, id: &str) -> Option<ChartData> {
    let guard = cache().lock().ok()?;
    let hit = guard.get(&cache_key(source, id))?;
    if hit.at.elapsed() >= CACHE_TTL {
        return None;
    }
    Some(hit.data.clone())
}

fn store(data: &ChartData) {
    if data.items.is_empty() {
        // 取空不入缓存：上游限流一次不该让榜单空 10 分钟。
        return;
    }
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= CACHE_CAP {
            let ttl = CACHE_TTL;
            guard.retain(|_, v| v.at.elapsed() < ttl);
            if guard.len() >= CACHE_CAP {
                guard.clear();
            }
        }
        guard.insert(
            cache_key(&data.source, &data.id),
            Cached {
                at: Instant::now(),
                data: data.clone(),
            },
        );
    }
}

/// 手动失效（测试与 `fresh=1` 用）。
pub fn invalidate(source: &str, id: &str) {
    if let Ok(mut guard) = cache().lock() {
        guard.remove(&cache_key(source, id));
    }
}

// --------------------------------------------------------------------------
// 对外入口
// --------------------------------------------------------------------------

/// 取一个榜单：先看缓存，`force` 时跳过缓存。
pub async fn get(ctx: &Ctx, source: &str, id: &str, force: bool) -> ChartData {
    let key = norm_key(source);
    if !force {
        if let Some(hit) = cached(&key, id) {
            return hit;
        }
    }
    let data = match tokio::time::timeout(FETCH_TIMEOUT, fetch(ctx, &key, id)).await {
        Ok(d) => d,
        Err(_) => ChartData {
            source: key.clone(),
            id: id.to_string(),
            error: Some(format!("取数超时（{}s）", FETCH_TIMEOUT.as_secs())),
            ..Default::default()
        },
    };
    store(&data);
    data
}

/// 批量取榜单：缓存优先，其余并行，整体最多等 [`LIST_BUDGET`]。
///
/// 返回值顺序与 `reqs` 一致；某源超时/失败只影响它自己。
pub async fn list(ctx: &Ctx, reqs: &[(String, String)]) -> Vec<ChartData> {
    let mut out: Vec<Option<ChartData>> = vec![None; reqs.len()];
    let mut todo: Vec<(usize, String, String)> = Vec::new();
    for (i, (source, id)) in reqs.iter().enumerate() {
        let key = norm_key(source);
        if let Some(hit) = cached(&key, id) {
            out[i] = Some(hit);
        } else {
            todo.push((i, key, id.clone()));
        }
    }
    if todo.is_empty() {
        return out.into_iter().flatten().collect();
    }

    let mut set = tokio::task::JoinSet::new();
    for (i, source, id) in todo {
        let ctx = ctx.clone();
        set.spawn(async move {
            let r = tokio::time::timeout(FETCH_TIMEOUT, fetch(&ctx, &source, &id)).await;
            (i, source, id, r)
        });
    }

    let deadline = tokio::time::Instant::now() + LIST_BUDGET;
    while !set.is_empty() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, set.join_next()).await {
            Ok(Some(Ok((i, source, id, r)))) => {
                let data = match r {
                    Ok(d) => d,
                    Err(_) => ChartData {
                        source,
                        id,
                        error: Some(format!("取数超时（{}s）", FETCH_TIMEOUT.as_secs())),
                        ..Default::default()
                    },
                };
                store(&data);
                out[i] = Some(data);
            }
            Ok(Some(Err(e))) => {
                tracing::warn!(error = %e, "榜单取数任务失败");
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    set.abort_all();

    reqs.iter()
        .enumerate()
        .map(|(i, (source, id))| {
            out[i].take().unwrap_or_else(|| ChartData {
                source: norm_key(source),
                id: id.clone(),
                error: Some(format!("整批等待超过 {}s，本次没有返回", LIST_BUDGET.as_secs())),
                ..Default::default()
            })
        })
        .collect()
}

async fn fetch(ctx: &Ctx, source: &str, id: &str) -> ChartData {
    match source {
        "wy" => fetch_netease(ctx, id).await,
        "tx" => fetch_qq(ctx, id).await,
        "kg" => fetch_kugou(ctx, id).await,
        "kw" => fetch_kuwo(ctx, id).await,
        "mg" => fetch_migu(ctx, id).await,
        other => ChartData {
            source: other.to_string(),
            id: id.to_string(),
            error: Some(format!("该源没有榜单取数实现：{other}")),
            ..Default::default()
        },
    }
}

// --------------------------------------------------------------------------
// 网易云
// --------------------------------------------------------------------------

async fn fetch_netease(ctx: &Ctx, id: &str) -> ChartData {
    let url = format!("{NETEASE_DETAIL_API}?id={id}&n=100&s=8");
    let resp = ctx
        .http
        .get(&url)
        .header(reqwest::header::USER_AGENT, PREVIEW_UA)
        .header(reqwest::header::REFERER, NETEASE_REFERER)
        .header(reqwest::header::COOKIE, NETEASE_CHART_COOKIE)
        .send()
        .await;
    let body: Result<Value, _> = match resp {
        Ok(r) => r.json().await,
        Err(e) => {
            return ChartData {
                source: "wy".to_string(),
                id: id.to_string(),
                error: Some(format!("请求榜单失败：{e}")),
                ..Default::default()
            }
        }
    };
    let v = match body {
        Ok(v) => v,
        Err(e) => {
            return ChartData {
            source: "wy".to_string(),
            id: id.to_string(),
            error: Some(format!("榜单返回不是 JSON：{e}")),
            ..Default::default()
            }
        }
    };
    let mut out = parse_netease(&v, id);
    // `v6/playlist/detail` 的 `tracks` 只给前 100 首；完整体在 `trackIds`，
    // 缺的按 `song/detail` 补齐，榜单曲目数才与源站一致（如热歌榜 200 首）。
    let have: HashSet<String> = out.items.iter().map(|t| t.id.clone()).collect();
    let missing = netease_missing_ids(&v, &have);
    if missing.is_empty() {
        return out;
    }
    let mut extra = Vec::new();
    for chunk in missing.chunks(NETEASE_SONG_DETAIL_BATCH) {
        let api = format!(
            "{NETEASE_SONG_DETAIL_API}?ids={}",
            netease_ids_json(chunk)
        );
        let resp = ctx
            .http
            .get(&api)
            .header(reqwest::header::USER_AGENT, PREVIEW_UA)
            .header(reqwest::header::REFERER, NETEASE_REFERER)
            .header(reqwest::header::COOKIE, NETEASE_CHART_COOKIE)
            .timeout(Duration::from_secs(4))
            .send()
            .await;
        let Ok(resp) = resp else { continue };
        let Ok(detail) = resp.json::<Value>().await else { continue };
        extra.extend(parse_netease_song_detail(&detail, &out.cover));
    }
    merge_netease_items(&v, &mut out, extra);
    out
}

/// 网易云 `trackIds` 里还没出现在 `have` 中的歌曲 id（保持原顺序、去重）。
pub fn netease_missing_ids(v: &Value, have: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let Some(ids) = v
        .get("playlist")
        .and_then(|p| p.get("trackIds"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for it in ids {
        let tid = match it.get("id") {
            Some(x) => json_id(Some(x)),
            None => json_id(Some(it)),
        };
        if tid.is_empty() || have.contains(&tid) || !seen.insert(tid.clone()) {
            continue;
        }
        out.push(tid);
    }
    out
}

/// 解析 `song/detail` 响应的 `songs[]`（补齐缺的曲目用）。
pub fn parse_netease_song_detail(v: &Value, fallback_cover: &str) -> Vec<ChartItem> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(songs) = v.get("songs").and_then(Value::as_array) {
        for s in songs {
            let Some(item) = netease_song_item(s, fallback_cover) else {
                continue;
            };
            if seen.insert(item.id.clone()) {
                out.push(item);
            }
        }
    }
    out
}

/// 把补齐的曲目按 `playlist.trackIds` 顺序合回 `out`，并从 1 重排名次。
pub fn merge_netease_items(v: &Value, out: &mut ChartData, extra: Vec<ChartItem>) {
    if extra.is_empty() {
        return;
    }
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, ChartItem> = HashMap::new();
    for it in out.items.drain(..).chain(extra) {
        if !by_id.contains_key(&it.id) {
            order.push(it.id.clone());
        }
        by_id.insert(it.id.clone(), it);
    }
    let mut ordered = Vec::new();
    let mut used = HashSet::new();
    if let Some(ids) = v
        .get("playlist")
        .and_then(|p| p.get("trackIds"))
        .and_then(Value::as_array)
    {
        for it in ids {
            let tid = match it.get("id") {
                Some(x) => json_id(Some(x)),
                None => json_id(Some(it)),
            };
            if tid.is_empty() || !used.insert(tid.clone()) {
                continue;
            }
            if let Some(item) = by_id.get(&tid) {
                ordered.push(item.clone());
            }
        }
    }
    for id in &order {
        if used.insert(id.clone()) {
            if let Some(item) = by_id.get(id) {
                ordered.push(item.clone());
            }
        }
    }
    for (i, item) in ordered.iter_mut().enumerate() {
        item.rank = (i + 1) as i64;
    }
    out.items = ordered;
    if !out.items.is_empty() {
        out.error = None;
    }
}

/// 解析 `v6/playlist/detail`。空曲目时给一句能自解释的话（Go 文案）。
pub fn parse_netease(v: &Value, id: &str) -> ChartData {
    let pl = v.get("playlist").filter(|p| !p.is_null());
    let mut out = ChartData::new("wy", id);
    let Some(pl) = pl else {
        out.error = Some("榜单返回里没有 playlist（接口限流或缺 cookie）".to_string());
        return out;
    };
    out.name = pl
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    out.cover = https_cover(pl.get("coverImgUrl").and_then(Value::as_str).unwrap_or(""));
    if out.cover.is_empty() {
        out.cover = https_cover(pl.get("coverImgUrl").and_then(Value::as_str).unwrap_or(""));
    }
    let mut seen = HashSet::new();
    if let Some(tracks) = pl.get("tracks").and_then(Value::as_array) {
        for t in tracks {
            let Some(item) = netease_song_item(t, &out.cover) else {
                continue;
            };
            if !seen.insert(item.id.clone()) {
                continue;
            }
            out.items.push(item);
        }
    }
    for (i, item) in out.items.iter_mut().enumerate() {
        item.rank = (i + 1) as i64;
    }
    if out.items.is_empty() {
        out.error = Some("榜单这次没取到曲目（接口限流或缺 cookie）".to_string());
    }
    out
}

/// 一首网易云歌曲（`tracks[]` 内联或 `song/detail` 的 `songs[]`）→ `ChartItem`。
fn netease_song_item(t: &Value, fallback_cover: &str) -> Option<ChartItem> {
    let tid = json_id(t.get("id"));
    if tid.is_empty() {
        return None;
    }
    let name = t
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let ar = t
        .get("ar")
        .or_else(|| t.get("artists"))
        .and_then(Value::as_array);
    let singer = ar
        .map(|ars| {
            ars.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let al = t.get("al").or_else(|| t.get("album"));
    let album = al
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let cover = al
        .and_then(|a| a.get("picUrl"))
        .and_then(Value::as_str)
        .map(https_cover)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_cover.to_string());
    let dt_ms = t
        .get("dt")
        .and_then(Value::as_u64)
        .or_else(|| t.get("duration").and_then(Value::as_u64))
        .unwrap_or(0);
    Some(ChartItem {
        source: "wy".to_string(),
        id: tid,
        name,
        singer,
        album,
        cover,
        duration: (dt_ms / 1000) as i64,
        rank: 0,
    })
}

fn netease_ids_json(ids: &[String]) -> String {
    let joined = ids
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{joined}]")
}

// --------------------------------------------------------------------------
// QQ 音乐（只用于榜单；搜索没有实现，别把 tx 挂回搜索源列表）
// --------------------------------------------------------------------------

async fn fetch_qq(ctx: &Ctx, id: &str) -> ChartData {
    let mut pages = Vec::new();
    for begin in [0usize, 50] {
        let url = format!(
            "{QQ_TOPLIST_API}?topid={id}&format=json&page=detail&type=top&song_begin={begin}&song_num=50&g_tk=5381&uin=0&hostUin=0&platform=yqq&needNewCode=0"
        );
        let resp = ctx
            .http
            .get(&url)
            .header(reqwest::header::USER_AGENT, PREVIEW_UA)
            .header(reqwest::header::REFERER, QQ_REFERER)
            .send()
            .await;
        match resp {
            Ok(r) => match r.json::<Value>().await {
                Ok(v) => pages.push(v),
                Err(e) => {
                    if pages.is_empty() {
                        return ChartData {
                            source: "tx".to_string(),
                            id: id.to_string(),
                            error: Some(format!("榜单返回不是 JSON：{e}")),
                            ..Default::default()
                        };
                    }
                }
            },
            Err(e) => {
                if pages.is_empty() {
                    return ChartData {
                        source: "tx".to_string(),
                        id: id.to_string(),
                        error: Some(format!("请求榜单失败：{e}")),
                        ..Default::default()
                    };
                }
            }
        }
    }
    parse_qq(&pages, id)
}

/// 解析 `fcg_v8_toplist_cp` 的多页响应。
pub fn parse_qq(pages: &[Value], id: &str) -> ChartData {
    let mut out = ChartData::new("tx", id);
    let (mut rank, mut seen) = (0i64, HashSet::new());
    for (i, page) in pages.iter().enumerate() {
        if i == 0 {
            out.name = page
                .get("topinfo")
                .and_then(|t| t.get("ListName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
        }
        let Some(list) = page.get("songlist").and_then(Value::as_array) else {
            continue;
        };
        for row in list {
            let data = row.get("data").unwrap_or(row);
            let songmid = data
                .get("songmid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let name = data
                .get("songname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if songmid.is_empty() || name.is_empty() || !seen.insert(songmid.clone()) {
                continue;
            }
            let singer = data
                .get("singer")
                .and_then(Value::as_array)
                .map(|xs| {
                    xs.iter()
                        .filter_map(|s| s.get("name").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default();
            let albummid = data
                .get("albummid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            rank += 1;
            out.items.push(ChartItem {
                source: "tx".to_string(),
                id: songmid,
                name,
                singer,
                album: data
                    .get("albumname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                cover: if albummid.is_empty() {
                    String::new()
                } else {
                    QQ_ALBUM_COVER.replace("{albummid}", &albummid)
                },
                duration: data.get("interval").and_then(Value::as_i64).unwrap_or(0),
                rank,
            });
        }
    }
    if out.items.is_empty() {
        out.error = Some("榜单这次没取到曲目（接口可能改了或限流）".to_string());
    }
    out
}

// --------------------------------------------------------------------------
// 酷狗
// --------------------------------------------------------------------------

/// 酷狗榜单单页条数（`rank/song` 的 `pagesize` 上限 100）。
const KG_PAGE_SIZE: usize = 100;
/// 酷狗榜单最多翻多少页（防上游 total 异常导致狂翻）。
const KG_MAX_PAGES: usize = 10;

/// 根据接口返回的 `data.total` 计算要取几页；读不到总数时只取第 1 页。
fn kugou_page_count(total: usize) -> usize {
    if total == 0 {
        return 1;
    }
    ((total + KG_PAGE_SIZE - 1) / KG_PAGE_SIZE).clamp(1, KG_MAX_PAGES)
}

/// 取酷狗榜单的一页（`page` 从 1 开始）。
async fn fetch_kugou_page(ctx: &Ctx, id: &str, page: usize) -> Result<Value, String> {
    let url = format!(
        "{KUGOU_RANK_API}?rankid={id}&page={page}&pagesize={KG_PAGE_SIZE}&format=json"
    );
    let resp = ctx
        .http
        .get(&url)
        .header(reqwest::header::USER_AGENT, PREVIEW_UA)
        .send()
        .await
        .map_err(|e| format!("请求榜单失败：{e}"))?;
    resp.json()
        .await
        .map_err(|e| format!("榜单返回不是 JSON：{e}"))
}

/// 把多页 `rank/song` 响应按页序合并：按 hash 去重、重排连续名次。
/// 榜单名取第一个非空的 `data.rankname`。
fn merge_kugou_pages(pages: &[Value], id: &str) -> ChartData {
    let mut out = ChartData::new("kg", id);
    let mut seen = HashSet::new();
    for v in pages {
        if out.name.is_empty() {
            out.name = v
                .get("data")
                .and_then(|d| d.get("rankname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
        }
        let part = parse_kugou(v, id);
        for it in part.items {
            if seen.insert(it.id.clone()) {
                out.items.push(it);
            }
        }
    }
    for (i, it) in out.items.iter_mut().enumerate() {
        it.rank = (i + 1) as i64;
    }
    if out.items.is_empty() {
        out.error = Some("榜单这次没取到曲目（接口可能改了或限流）".to_string());
    }
    out
}

/// 把多页响应的 `data.info` 拼成一份，供 `fill_kugou_albums` 补封面用。
fn combine_kugou_info(pages: &[Value]) -> Value {
    let mut info: Vec<Value> = Vec::new();
    for p in pages {
        if let Some(arr) = p
            .get("data")
            .and_then(|d| d.get("info"))
            .and_then(Value::as_array)
        {
            info.extend(arr.iter().cloned());
        }
    }
    serde_json::json!({ "data": { "info": info } })
}

async fn fetch_kugou(ctx: &Ctx, id: &str) -> ChartData {
    let first = match fetch_kugou_page(ctx, id, 1).await {
        Ok(v) => v,
        Err(msg) => {
            return ChartData {
                source: "kg".to_string(),
                id: id.to_string(),
                error: Some(msg),
                ..Default::default()
            }
        }
    };
    let total = first
        .get("data")
        .and_then(|d| d.get("total"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let pages_n = kugou_page_count(total);
    let mut pages: Vec<Value> = vec![first];
    if pages_n > 1 {
        // 其余页并发取（酷狗 TOP500 共 5 页）：按页号排序后再合并，名次不串。
        let mut set = tokio::task::JoinSet::new();
        for p in 2..=pages_n {
            let ctx2 = ctx.clone();
            let id2 = id.to_string();
            set.spawn(async move { (p, fetch_kugou_page(&ctx2, &id2, p).await) });
        }
        let mut rest: Vec<(usize, Value)> = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok((p, Ok(v))) = joined {
                rest.push((p, v));
            }
        }
        rest.sort_by_key(|(p, _)| *p);
        pages.extend(rest.into_iter().map(|(_, v)| v));
    }
    let mut out = merge_kugou_pages(&pages, id);
    if out.ok() {
        // 给封面补全留够「不把榜单整条拖超时」的时间：外层单榜预算 6s，
        // 这里最多只花剩余预算的一半（且不超过 KG_ALBUM_BUDGET），超时直接保留
        // 已解析的曲目返回，不要让外层 `timeout(FETCH_TIMEOUT, fetch)` 取消整个结果。
        let started = Instant::now();
        let remaining = FETCH_TIMEOUT.saturating_sub(started.elapsed());
        let budget = remaining / 2;
        if !budget.is_zero() {
            let budget = budget.min(KG_ALBUM_BUDGET);
            let combined = combine_kugou_info(&pages);
            let _ = tokio::time::timeout(
                budget,
                fill_kugou_albums(ctx, &combined, &mut out, budget),
            )
            .await;
        }
    }
    out
}

/// 解析 `rank/song`。`filename` 形如「歌手 - 歌名」。
pub fn parse_kugou(v: &Value, id: &str) -> ChartData {
    let mut out = ChartData::new("kg", id);
    out.name = v
        .get("data")
        .and_then(|d| d.get("rankname"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let (mut rank, mut seen) = (0i64, HashSet::new());
    if let Some(info) = v
        .get("data")
        .and_then(|d| d.get("info"))
        .and_then(Value::as_array)
    {
        for t in info {
            let hash = t.get("hash").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if hash.is_empty() || !seen.insert(hash.clone()) {
                continue;
            }
            let (singer, name) = split_kugou_filename(
                t.get("filename").and_then(Value::as_str).unwrap_or(""),
            );
            if name.is_empty() {
                continue;
            }
            rank += 1;
            out.items.push(ChartItem {
                source: "kg".to_string(),
                id: hash,
                name,
                singer,
                album: t
                    .get("remark")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                cover: String::new(),
                duration: t.get("duration").and_then(Value::as_i64).unwrap_or(0),
                rank,
            });
        }
    }
    if out.items.is_empty() {
        out.error = Some("榜单这次没取到曲目（接口可能改了或限流）".to_string());
    }
    out
}

/// 「1. 周杰伦 - 晴天」→ `("周杰伦", "晴天")`。
pub fn split_kugou_filename(raw: &str) -> (String, String) {
    let mut s = raw.trim();
    // 去掉开头的「序号. 」
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &s[digits..];
        if let Some(r) = rest.strip_prefix('.').or_else(|| rest.strip_prefix('、')) {
            s = r.trim();
        }
    }
    match s.split_once(" - ") {
        Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
        None => (String::new(), s.to_string()),
    }
}

async fn fill_kugou_albums(
    ctx: &Ctx,
    raw: &Value,
    out: &mut ChartData,
    budget: Duration,
) {
    let mut want: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(info) = raw
        .get("data")
        .and_then(|d| d.get("info"))
        .and_then(Value::as_array)
    {
        for t in info {
            let album_id = t
                .get("album_id")
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if !album_id.is_empty() && album_id != "0" && seen.insert(album_id.clone()) {
                want.push(album_id);
            }
            if want.len() >= KG_ALBUM_MAX {
                break;
            }
        }
    }
    if want.is_empty() {
        return;
    }

    let mut albums: HashMap<String, (String, String)> = HashMap::new();
    let deadline = tokio::time::Instant::now() + budget;
    for chunk in want.chunks(KG_ALBUM_CONCURRENCY) {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        let mut set = tokio::task::JoinSet::new();
        for album_id in chunk.to_vec() {
            let ctx = ctx.clone();
            set.spawn(async move {
                let url = format!("{KUGOU_ALBUM_API}?albumid={album_id}&version=9108&plat=0");
                let v: Value = ctx
                    .http
                    .get(&url)
                    .header(reqwest::header::USER_AGENT, PREVIEW_UA)
                    .send()
                    .await
                    .ok()?
                    .json()
                    .await
                    .ok()?;
                let data = v.get("data")?;
                let name = data
                    .get("albumname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let cover = data
                    .get("imgurl")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace("{size}", "400");
                Some((album_id, name, cover))
            });
        }
        while let Ok(Some(Ok(Some((id, name, cover))))) =
            tokio::time::timeout(deadline.saturating_duration_since(tokio::time::Instant::now()), set.join_next()).await
        {
            albums.insert(id, (name, cover));
        }
        set.abort_all();
    }

    if albums.is_empty() {
        return;
    }
    let mut by_id: HashMap<String, String> = HashMap::new();
    if let Some(info) = raw
        .get("data")
        .and_then(|d| d.get("info"))
        .and_then(Value::as_array)
    {
        for t in info {
            let hash = t.get("hash").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let album_id = t
                .get("album_id")
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if !hash.is_empty() {
                by_id.insert(hash, album_id);
            }
        }
    }
    for item in &mut out.items {
        let Some(album_id) = by_id.get(&item.id) else { continue };
        let Some((name, cover)) = albums.get(album_id) else { continue };
        if item.album.is_empty() && !name.is_empty() {
            item.album = name.clone();
        }
        if item.cover.is_empty() && !cover.is_empty() {
            item.cover = cover.clone();
        }
    }
}

// --------------------------------------------------------------------------
// 酷我
// --------------------------------------------------------------------------

async fn fetch_kuwo(ctx: &Ctx, id: &str) -> ChartData {
    let url = format!(
        "{KUWO_RANK_API}?from=pc&fmt=json&pn=0&rn=100&type=bang&data=content&id={id}&show_copyright_off=1&pcmp4=1"
    );
    let resp = ctx
        .http
        .get(&url)
        .header(reqwest::header::USER_AGENT, PREVIEW_UA)
        .header(reqwest::header::REFERER, KUWO_REFERER)
        .send()
        .await;
    let body: Value = match resp {
        Ok(r) => match r.json().await {
            Ok(v) => v,
            Err(e) => {
                return ChartData {
                    source: "kw".to_string(),
                    id: id.to_string(),
                    error: Some(format!("榜单返回不是 JSON：{e}")),
                    ..Default::default()
                }
            }
        },
        Err(e) => {
            return ChartData {
                source: "kw".to_string(),
                id: id.to_string(),
                error: Some(format!("请求榜单失败：{e}")),
                ..Default::default()
            }
        }
    };
    parse_kuwo(&body, id)
}

/// 解析酷我 `ksong.s`。`musiclist[].song_duration` 是秒；`duration` 是分钟，
/// 只在 `song_duration` 缺失时兜底。接口不返回单曲封面，统一用榜单图。
pub fn parse_kuwo(v: &Value, id: &str) -> ChartData {
    let mut out = ChartData::new("kw", id);
    out.name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let pic = v.get("pic").and_then(Value::as_str).unwrap_or("");
    out.cover = if pic.trim().is_empty() {
        https_cover(v.get("v9_pic2").and_then(Value::as_str).unwrap_or(""))
    } else {
        https_cover(pic)
    };
    let (mut rank, mut seen) = (0i64, HashSet::new());
    if let Some(list) = v.get("musiclist").and_then(Value::as_array) {
        for t in list {
            let rid = json_id(t.get("id"));
            let name = t
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if rid.is_empty() || name.is_empty() || !seen.insert(rid.clone()) {
                continue;
            }
            let mut duration = json_i64(t.get("song_duration"));
            if duration <= 0 {
                duration = json_i64(t.get("duration"));
            }
            rank += 1;
            out.items.push(ChartItem {
                source: "kw".to_string(),
                id: rid,
                name,
                singer: t
                    .get("artist")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                album: t
                    .get("album")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                cover: out.cover.clone(),
                duration,
                rank,
            });
        }
    }
    if out.items.is_empty() {
        out.error = Some("榜单这次没取到曲目（接口可能改了或限流）".to_string());
    }
    out
}

// --------------------------------------------------------------------------
// 咪咕
// --------------------------------------------------------------------------

async fn fetch_migu(ctx: &Ctx, id: &str) -> ChartData {
    let mut pages = Vec::new();
    for page_no in 1..=4 {
        let url = format!("{MIGU_RANK_API}?pageNo={page_no}&rankId={id}");
        let resp = ctx
            .http
            .get(&url)
            .header(reqwest::header::USER_AGENT, PREVIEW_UA)
            .header(reqwest::header::REFERER, MIGU_REFERER)
            .send()
            .await;
        match resp {
            Ok(r) => match r.json::<Value>().await {
                Ok(v) => {
                    let has_next = v
                        .pointer("/data/hasNextPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let count = v
                        .pointer("/data/contents")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0);
                    pages.push(v);
                    if !has_next || count == 0 {
                        break;
                    }
                }
                Err(e) => {
                    if pages.is_empty() {
                        return ChartData {
                            source: "mg".to_string(),
                            id: id.to_string(),
                            error: Some(format!("榜单返回不是 JSON：{e}")),
                            ..Default::default()
                        };
                    }
                    break;
                }
            },
            Err(e) => {
                if pages.is_empty() {
                    return ChartData {
                        source: "mg".to_string(),
                        id: id.to_string(),
                        error: Some(format!("请求榜单失败：{e}")),
                        ..Default::default()
                    };
                }
                break;
            }
        }
    }
    parse_migu(&pages, id)
}

/// 解析咪咕 `bmw/rank/rank-info`（多页合并、按 id 去重）。
/// `songData` 是内嵌 JSON 字符串；`id` 与搜索一致，编码为 `contentId:copyrightId`
/// （两者相同或缺失一侧时退化为单值），保证换链时能同时带上两个参数。
pub fn parse_migu(pages: &[Value], id: &str) -> ChartData {
    let mut out = ChartData::new("mg", id);
    let (mut rank, mut seen) = (0i64, HashSet::new());
    for (i, page) in pages.iter().enumerate() {
        let code = page.get("code").and_then(Value::as_str).unwrap_or("");
        if !code.is_empty() && code != "000000" {
            if out.items.is_empty() {
                let info = page.get("info").and_then(Value::as_str).unwrap_or("").trim();
                out.error = Some(format!("榜单接口报错：{info}（code {code}）"));
            }
            return out;
        }
        let Some(data) = page.get("data").filter(|d| !d.is_null()) else {
            continue;
        };
        if i == 0 {
            out.name = data
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            out.cover = https_cover(data.get("titlePic").and_then(Value::as_str).unwrap_or(""));
        }
        let Some(contents) = data.get("contents").and_then(Value::as_array) else {
            continue;
        };
        for row in contents {
            let parsed: Option<Value> = match row.get("songData") {
                Some(Value::String(raw)) => serde_json::from_str(raw.trim()).ok(),
                Some(v @ Value::Object(_)) => Some(v.clone()),
                _ => None,
            };
            let Some(sd) = parsed.as_ref() else {
                continue;
            };
            let content_id = first_nonempty(&[
                json_id(sd.get("contentId")),
                json_id(row.get("contentId")),
                json_id(row.get("resId")),
                json_id(sd.get("songId")),
            ]);
            let copyright_id = first_nonempty(&[
                json_id(sd.get("copyrightId")),
                json_id(row.get("copyrightId")),
            ]);
            let sid = crate::migu::encode_id(&content_id, &copyright_id);
            let name = sd
                .get("songName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if sid.is_empty() || name.is_empty() || !seen.insert(sid.clone()) {
                continue;
            }
            let mut singer = migu_singers(sd);
            if singer.is_empty() {
                singer = row
                    .get("txt2")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
            let mut cover = String::new();
            for key in ["img1", "img2", "img3"] {
                let u = sd.get(key).and_then(Value::as_str).unwrap_or("");
                if !u.trim().is_empty() {
                    cover = https_cover(u);
                    break;
                }
            }
            if cover.is_empty() {
                cover = https_cover(row.get("img").and_then(Value::as_str).unwrap_or(""));
            }
            if cover.is_empty() {
                cover = out.cover.clone();
            }
            let duration =
                crate::migu::duration_secs(json_i64(sd.get("duration")).max(0) as u64) as i64;
            rank += 1;
            out.items.push(ChartItem {
                source: "mg".to_string(),
                id: sid,
                name,
                singer,
                album: sd
                    .get("album")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                cover,
                duration,
                rank,
            });
        }
    }
    if out.items.is_empty() && out.error.is_none() {
        out.error = Some("榜单这次没取到曲目（接口可能改了或限流）".to_string());
    }
    out
}

// --------------------------------------------------------------------------
// 小工具
// --------------------------------------------------------------------------

fn json_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn json_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn first_nonempty(xs: &[String]) -> String {
    xs.iter()
        .find(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

/// 咪咕 `singerList` 兼容数组与单对象两种形状，多人用 `/` 连接（对齐其它源）。
fn migu_singers(sd: &Value) -> String {
    let mut names: Vec<&str> = Vec::new();
    match sd.get("singerList") {
        Some(Value::Array(xs)) => {
            for x in xs {
                if let Some(n) = x.get("name").and_then(Value::as_str) {
                    let n = n.trim();
                    if !n.is_empty() {
                        names.push(n);
                    }
                }
            }
        }
        Some(Value::Object(o)) => {
            if let Some(n) = o.get("name").and_then(Value::as_str) {
                let n = n.trim();
                if !n.is_empty() {
                    names.push(n);
                }
            }
        }
        _ => {}
    }
    names.join("/")
}

/// 封面地址归一：`http://` → `https://`，去掉 `?param=` 之类的尺寸参数
/// （上游给什么尺寸就用什么，本机没有图片解码器，不做缩放）。
pub fn https_cover(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let no_query = raw.split('?').next().unwrap_or(raw);
    if let Some(rest) = no_query.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        no_query.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn netease_playlist_is_parsed_with_count_and_cover() {
        let v = json!({
            "playlist": {
                "name": "飙升榜",
                "coverImgUrl": "http://p1.music.126.net/abc.jpg",
                "tracks": [
                    {
                        "id": 111,
                        "name": "晴天",
                        "dt": 269000,
                        "ar": [{"name": "周杰伦"}, {"name": "方文山"}],
                        "al": {"name": "叶惠美", "picUrl": "http://p2.music.126.net/xyz.jpg?param=90y90"}
                    },
                    {"id": 111, "name": "重复的 id 应被跳过", "dt": 1000, "ar": [], "al": {}},
                    {"id": 222, "name": "稻香", "dt": 223000, "ar": [{"name": "周杰伦"}], "al": {}}
                ]
            }
        });
        let d = parse_netease(&v, "3778678");
        assert!(d.ok(), "error={:?}", d.error);
        assert_eq!(d.name, "飙升榜");
        assert_eq!(d.cover, "https://p1.music.126.net/abc.jpg");
        assert_eq!(d.items.len(), 2);
        let first = &d.items[0];
        assert_eq!(first.id, "111");
        assert_eq!(first.name, "晴天");
        assert_eq!(first.singer, "周杰伦/方文山");
        assert_eq!(first.album, "叶惠美");
        assert_eq!(first.cover, "https://p2.music.126.net/xyz.jpg");
        assert_eq!(first.duration, 269);
        assert_eq!(first.rank, 1);
        // 第二首 al 没图，回落到榜单封面
        assert_eq!(d.items[1].cover, d.cover);
        assert_eq!(d.items[1].rank, 2);
    }

    #[test]
    fn netease_empty_playlist_reports_a_reason() {
        let d = parse_netease(&json!({"playlist": {"name": "x", "tracks": []}}), "1");
        assert!(!d.ok());
        assert!(d.error.unwrap().contains("没取到曲目"));
        let d = parse_netease(&json!({"code": 503}), "1");
        assert!(d.error.unwrap().contains("没有 playlist"));
    }

    #[test]
    fn netease_track_ids_are_padded_via_song_detail_in_rank_order() {
        // v6/playlist/detail 只内联前 1 首，trackIds 却给出全部 3 首。
        let v = json!({
            "playlist": {
                "name": "热歌榜",
                "coverImgUrl": "http://p1.music.126.net/cover.jpg",
                "tracks": [
                    {"id": 111, "name": "晴天", "dt": 269000, "ar": [{"name": "周杰伦"}], "al": {"name": "叶惠美"}}
                ],
                "trackIds": [{"id": 111}, {"id": 222}, {"id": 333}]
            }
        });
        let mut d = parse_netease(&v, "3778678");
        assert_eq!(d.items.len(), 1);
        let have: HashSet<String> = d.items.iter().map(|t| t.id.clone()).collect();
        let missing = netease_missing_ids(&v, &have);
        assert_eq!(missing, vec!["222".to_string(), "333".to_string()]);

        let detail = json!({
            "songs": [
                {"id": 333, "name": "稻香", "duration": 223000, "artists": [{"name": "周杰伦"}], "album": {"name": "魔杰座"}},
                {"id": 222, "name": "七里香", "dt": 299000, "ar": [{"name": "周杰伦"}], "al": {"name": "七里香"}}
            ]
        });
        let extra = parse_netease_song_detail(&detail, &d.cover);
        assert_eq!(extra.len(), 2);
        merge_netease_items(&v, &mut d, extra);
        assert!(d.ok(), "error={:?}", d.error);
        assert_eq!(d.items.len(), 3);
        let ids: Vec<&str> = d.items.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["111", "222", "333"]);
        assert_eq!(d.items[1].name, "七里香");
        assert_eq!(d.items[1].duration, 299);
        assert_eq!(d.items[2].name, "稻香");
        assert_eq!(d.items[2].singer, "周杰伦");
        assert_eq!(d.items[2].cover, d.cover);
        let ranks: Vec<i64> = d.items.iter().map(|t| t.rank).collect();
        assert_eq!(ranks, vec![1, 2, 3]);
    }

    #[test]
    fn qq_two_pages_are_merged_and_deduped() {
        let p1 = json!({
            "topinfo": {"ListName": "热歌榜"},
            "songlist": [
                {"data": {"songmid": "aaa", "songname": "晴天", "albumname": "叶惠美", "albummid": "alb1", "interval": 269,
                          "singer": [{"name": "周杰伦"}]}},
                {"data": {"songmid": "aaa", "songname": "重复", "interval": 1}}
            ]
        });
        let p2 = json!({
            "songlist": [
                {"data": {"songmid": "bbb", "songname": "稻香", "albummid": "", "interval": 223,
                          "singer": [{"name": "周杰伦"}, {"name": "袁咏琳"}]}}
            ]
        });
        let d = parse_qq(&[p1, p2], "26");
        assert!(d.ok());
        assert_eq!(d.name, "热歌榜");
        assert_eq!(d.items.len(), 2);
        assert_eq!(d.items[0].cover, "https://y.gtimg.cn/music/photo_new/T002R300x300M000alb1_3.jpg");
        assert_eq!(d.items[1].singer, "周杰伦/袁咏琳");
        assert_eq!(d.items[1].cover, "");
        assert_eq!(d.items[1].rank, 2);
    }

    #[test]
    fn kugou_filename_split_handles_index_prefix() {
        assert_eq!(
            split_kugou_filename("1. 周杰伦 - 晴天"),
            ("周杰伦".to_string(), "晴天".to_string())
        );
        assert_eq!(
            split_kugou_filename("12、A - B - C"),
            ("A".to_string(), "B - C".to_string())
        );
        assert_eq!(split_kugou_filename("只有歌名"), (String::new(), "只有歌名".to_string()));
    }

    #[test]
    fn kugou_rank_is_parsed() {
        let v = json!({
            "data": {
                "rankname": "酷狗飙升榜",
                "info": [
                    {"filename": "1. 周杰伦 - 晴天", "hash": "H1", "duration": 269, "album_id": "77", "remark": "叶惠美"},
                    {"filename": "2. 林俊杰 - 江南", "hash": "H2", "duration": 250, "album_id": ""}
                ]
            }
        });
        let d = parse_kugou(&v, "8888");
        assert!(d.ok());
        assert_eq!(d.name, "酷狗飙升榜");
        assert_eq!(d.items[0].singer, "周杰伦");
        assert_eq!(d.items[0].name, "晴天");
        assert_eq!(d.items[1].singer, "林俊杰");
        assert_eq!(d.items.len(), 2);
    }

    #[test]
    fn kugou_page_count_uses_total_and_caps() {
        assert_eq!(kugou_page_count(0), 1);
        assert_eq!(kugou_page_count(99), 1);
        assert_eq!(kugou_page_count(100), 1);
        assert_eq!(kugou_page_count(101), 2);
        assert_eq!(kugou_page_count(500), 5);
        assert_eq!(kugou_page_count(100_000), KG_MAX_PAGES);
    }

    #[test]
    fn kugou_pages_merge_dedupes_and_reranks() {
        let p1 = json!({
            "data": {
                "rankname": "酷狗TOP500",
                "total": 500,
                "info": [
                    {"filename": "1. A - a", "hash": "H1", "duration": 200},
                    {"filename": "2. B - b", "hash": "H2", "duration": 210}
                ]
            }
        });
        let p2 = json!({
            "data": {
                "rankname": "酷狗TOP500",
                "total": 500,
                "info": [
                    {"filename": "1. B - b", "hash": "H2", "duration": 210},
                    {"filename": "2. C - c", "hash": "H3", "duration": 220}
                ]
            }
        });
        let d = merge_kugou_pages(&[p1, p2], "8888");
        assert!(d.ok(), "error={:?}", d.error);
        assert_eq!(d.name, "酷狗TOP500");
        assert_eq!(d.items.len(), 3);
        assert_eq!(d.items[0].id, "H1");
        assert_eq!(d.items[1].id, "H2");
        assert_eq!(d.items[2].id, "H3");
        assert_eq!(d.items[0].rank, 1);
        assert_eq!(d.items[1].rank, 2);
        assert_eq!(d.items[2].rank, 3);
        let combined = combine_kugou_info(&[json!({"data":{"info":[{"hash":"H1"}]}}), json!({"data":{"info":[{"hash":"H2"}]}})]);
        assert_eq!(combined["data"]["info"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn kuwo_rank_is_parsed() {
        let v = json!({
            "name": "酷我热歌榜",
            "pic": "http://img1.kuwo.cn/star/mboxAlbum/BangPic/small/au_16_30.jpg",
            "musiclist": [
                {"id": "668801544", "name": "慌啥子嘛 (赵本山版)", "artist": "赵本山", "album": "慌啥子嘛 (赵本山版)", "song_duration": "189", "duration": "35"},
                {"id": "668801544", "name": "重复", "artist": "x", "album": "", "song_duration": "1"},
                {"id": 2, "name": "第二首", "artist": "A&B", "album": "专辑", "duration": "200"}
            ]
        });
        let d = parse_kuwo(&v, "16");
        assert!(d.ok(), "error={:?}", d.error);
        assert_eq!(d.name, "酷我热歌榜");
        assert_eq!(d.cover, "https://img1.kuwo.cn/star/mboxAlbum/BangPic/small/au_16_30.jpg");
        assert_eq!(d.items.len(), 2);
        assert_eq!(d.items[0].id, "668801544");
        assert_eq!(d.items[0].name, "慌啥子嘛 (赵本山版)");
        assert_eq!(d.items[0].singer, "赵本山");
        assert_eq!(d.items[0].album, "慌啥子嘛 (赵本山版)");
        assert_eq!(d.items[0].cover, d.cover);
        assert_eq!(d.items[0].duration, 189);
        assert_eq!(d.items[0].rank, 1);
        assert_eq!(d.items[1].id, "2");
        assert_eq!(d.items[1].duration, 200);
        assert_eq!(d.items[1].rank, 2);
    }

    #[test]
    fn migu_rank_is_parsed() {
        let song1 = json!({
            "copyrightId": "60054701923",
            "contentId": "600902000006889366",
            "songId": "3790007",
            "songName": "晴天",
            "album": "叶惠美",
            "duration": 270,
            "img1": "https://d.musicapp.migu.cn/data/oss/resource/00/4t/9y/a.webp",
            "singerList": [{"name": "周杰伦"}, {"name": "方文山"}]
        });
        let song2 = json!({
            "copyrightId": "C2",
            "songName": "第二首",
            "album": "专辑",
            "duration": 210000,
            "singerList": {"name": "林俊杰"}
        });
        let page = json!({
            "code": "000000",
            "info": "SUCCESS",
            "data": {
                "title": "尖叫热歌榜",
                "titlePic": "https://d.musicapp.migu.cn/data/oss/column/cover.webp",
                "hasNextPage": false,
                "contents": [
                    {"songData": song1.to_string(), "txt2": "周杰伦"},
                    {"songData": song2.to_string()},
                    {"songData": "not-json"},
                    {"songData": song1.to_string()}
                ]
            }
        });
        let d = parse_migu(&[page], "27186466");
        assert!(d.ok(), "error={:?}", d.error);
        assert_eq!(d.name, "尖叫热歌榜");
        assert_eq!(d.cover, "https://d.musicapp.migu.cn/data/oss/column/cover.webp");
        assert_eq!(d.items.len(), 2);
        let first = &d.items[0];
        assert_eq!(first.id, "600902000006889366:60054701923");
        assert_eq!(first.name, "晴天");
        assert_eq!(first.singer, "周杰伦/方文山");
        assert_eq!(first.album, "叶惠美");
        assert_eq!(first.cover, "https://d.musicapp.migu.cn/data/oss/resource/00/4t/9y/a.webp");
        assert_eq!(first.duration, 270);
        assert_eq!(first.rank, 1);
        let second = &d.items[1];
        assert_eq!(second.id, "C2");
        assert_eq!(second.singer, "林俊杰");
        assert_eq!(second.duration, 210, "毫秒要归一成秒");
        assert_eq!(second.rank, 2);
        assert_eq!(second.cover, d.cover, "无单曲封面回落榜单图");
    }

    #[test]
    fn migu_api_error_is_reported() {
        let d = parse_migu(&[json!({"code": "1001", "info": "参数错误"})], "1");
        assert!(!d.ok());
        assert!(d.error.unwrap().contains("参数错误"));
    }

    #[test]
    fn cache_roundtrips_and_ignores_empty_results() {
        let key = ("wy", "test-cache-only");
        invalidate(key.0, key.1);
        assert!(cached(key.0, key.1).is_none());
        let empty = ChartData::new(key.0, key.1);
        store(&empty);
        assert!(cached(key.0, key.1).is_none(), "空结果不该进缓存");

        let mut d = ChartData::new(key.0, key.1);
        d.items.push(ChartItem {
            source: "wy".to_string(),
            id: "1".to_string(),
            name: "x".to_string(),
            ..Default::default()
        });
        store(&d);
        let hit = cached(key.0, key.1).expect("应命中缓存");
        assert_eq!(hit.items.len(), 1);
        invalidate(key.0, key.1);
        assert!(cached(key.0, key.1).is_none());
    }

    #[test]
    fn only_implemented_sources_are_fetchable() {
        assert!(fetchable("wy"));
        assert!(fetchable("netease"));
        assert!(fetchable("qq"));
        assert!(fetchable("kugou"));
        assert!(fetchable("kw"));
        assert!(fetchable("kuwo"));
        assert!(fetchable("mg"));
        assert!(fetchable("migu"));
    }

    #[test]
    fn https_cover_normalizes_scheme_and_drops_size_query() {
        assert_eq!(https_cover(" http://a.b/c.jpg?param=100y100 "), "https://a.b/c.jpg");
        assert_eq!(https_cover("https://a.b/c.jpg"), "https://a.b/c.jpg");
        assert_eq!(https_cover(""), "");
    }
}
