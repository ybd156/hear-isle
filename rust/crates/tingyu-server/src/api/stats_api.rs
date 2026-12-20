//! 播放统计读接口（t127 建、t152 改数据源）：`/api/stats/recent`、`/api/stats/top`。
//!
//! # 数据源：`history`，不是 `playStats`（t152 的结论，别改回去）
//!
//! t127 第一版从 `Db::play_stats()`（`playStats` map）读，线上表现是**永远空列表**：
//! NAS 上 `library.json` 里 `history = 488` 条、`playStats = 0` 条。原因是两套东西
//! 的写入方不同——
//!
//! | 数据 | 谁写 | 线上条数（2026-12-15 实测） |
//! |---|---|---|
//! | `history` | `POST /api/history`（前端切歌时上报）→ `collections::add_history` | 488（46 首，最高 118 次） |
//! | `playStats`/`playHours` | `GET /api/stream` 首包 → `Db::record_play`（3 秒去重，t127 才加） | 0（部署早于该改动） |
//!
//! 现在两个接口**只从 `history` 派生**，`playStats` 不再被读（`record_play` 保留，
//! 因为 `playHours` 还在给 `/api/system/metrics.plays24h` 供数）。同一份统计只有一个
//! 来源，不会再出现「最近播放有数据、热门是空的」这种半边空。
//!
//! # 与旧口径的差别（t152 任务书要求「真的按 at 过滤」）
//!
//! 旧 `top?window=30d` 是「近 30 天播过 → 按**累计** plays 排」；现在是**窗口内计数**：
//! 30 天里播了 3 次，`plays` 就是 3。代价是 `history` 只留最近 500 条
//! （`store::Db::add_history` 的 `drain`），所以 `window=all` 也只覆盖最近 500 次播放
//! ——写在这里，免得以后有人以为它是全量账本。
//!
//! # 「先丢弃再截断」，不是「先截断再丢弃」
//!
//! 历史里会有**已经删掉的曲目**（NAS 实测：488 条历史指向 46 个 id，只有 19 个还在库）。
//! 旧实现（连同 t127 那版）是「排序 → `truncate(limit)` → `filter_map(查曲目)`」，
//! 于是删掉的曲目一旦占据榜首，整页就空了——实测 `top?window=all` 返回
//! `items: []`，而底下明明有 19 首能播的。现在改成「聚合 → 排序 → **丢掉查不到的**
//! → 取前 limit」，榜单一定填满能播的歌（除非真的没有）。

use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde_json::{json, Value};

use super::{auth, St};
use crate::envelope::{ok, ApiError};
use crate::util::{now_unix, q_int, q_str};
use tingyu_core::model::{HistoryEntry, Track};

/// `limit` 上限。前端只会要 20，这里防的是"手动 curl 一个 limit=100000 把整库
/// 连 stats 一起序列化"。
const MAX_LIMIT: usize = 200;

fn page_limit(q: &HashMap<String, String>) -> usize {
    let n = q_int(q, "limit", 20);
    if n <= 0 {
        20
    } else {
        (n as usize).min(MAX_LIMIT)
    }
}

/// `window` → 秒数。`None` = 不筛（`all`）。
///
/// 不认识的值按 `all` 处理：旧实现也是这个行为（只有 `30d` 会筛），
/// 前端传 `7d/30d/all`，其他情况下宁可给全量也别给空列表。
fn window_span(window: &str) -> Option<i64> {
    match window.trim().to_ascii_lowercase().as_str() {
        "7d" => Some(7 * 86_400),
        "30d" => Some(30 * 86_400),
        _ => None,
    }
}

/// 一条统计 → 前端要的 item 形状。
///
/// 字段名与任务书逐字对齐（`lastPlayedAt` / `onlineSource` 驼峰，其余全小写）；
/// 前端 `api::StatItem` 就这 11 个字段。`format` / `bitrate` / `onlineSource` /
/// `duration` 是首页统计行渲染副信息标签（与「继续听」同一套 chip）用的。
fn item(t: &Track, last_played_at: i64, plays: i64) -> Value {
    let cover = if !t.cover_key.trim().is_empty() {
        format!("/api/cover/{}", t.cover_key.trim())
    } else if !t.online_cover.trim().is_empty() {
        // 在线曲目的封面是外链，走图片代理（与 `collections::cover_url` 同一约定）。
        format!(
            "/api/proxy/image?url={}",
            crate::util::q_escape(t.online_cover.trim())
        )
    } else {
        String::new()
    };
    json!({
        "id": t.id,
        "title": t.title,
        "artist": t.artist,
        "album": t.album,
        "cover": cover,
        "lastPlayedAt": last_played_at,
        "plays": plays,
        "format": t.format,
        "bitrate": t.bitrate,
        "onlineSource": t.online_source,
        "duration": t.duration,
    })
}

/// 聚合后的一行（还没套到 `Track` 上）。
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: String,
    /// 该曲目在统计范围里**最后一次**播放的时刻。
    last_at: i64,
    /// 统计范围里的播放次数（`recent` = 全历史次数，`top` = 窗口内次数）。
    plays: i64,
}

/// 最近播放：`history` 是「最新在前」的（`Db::history` 里 `reverse` 过），
/// 按首次出现的顺序去重就是这个人的真实播放倒序。
///
/// 去重是必须的：`/api/history` 每次切歌都写一条，同一首歌连着听十遍就有十行。
/// `plays` 仍报**这首曲子在这个用户历史里的总次数**，让前端那行小字有意义。
///
/// **不截断**：limit 要在丢掉「查不到的曲目」之后再算，否则删过的歌会占掉名额。
fn recent_rows(entries: &[HistoryEntry]) -> Vec<Row> {
    let mut total: HashMap<&str, i64> = HashMap::new();
    for e in entries {
        if e.at > 0 {
            *total.entry(e.track_id.as_str()).or_insert(0) += 1;
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<Row> = Vec::new();
    for e in entries {
        // `at <= 0` 的行没有时间语义，排不出先后，直接跳过（旧实现对 `lastPlayedAt=0`
        // 也是剔除的）。
        if e.at <= 0 {
            continue;
        }
        if !seen.insert(e.track_id.as_str()) {
            continue;
        }
        let plays = total.get(e.track_id.as_str()).copied().unwrap_or(1);
        out.push(Row {
            id: e.track_id.clone(),
            last_at: e.at,
            plays,
        });
    }
    out
}

/// 热门：窗口内计数，`plays` 降序；同次数按最后一次播放更近优先，再同则 id 升序。
///
/// 三级 tie-breaker 不是为了好看：既定顺序缺了末级比较时，换一条读路径（以后加缓存）
/// 就可能抖，前端列表会自己跳。
///
/// **不截断**，理由同 `recent_rows`。
fn top_rows(entries: &[HistoryEntry], now: i64, window: &str) -> Vec<Row> {
    let cutoff = window_span(window).map(|span| now - span);
    let mut agg: HashMap<&str, Row> = HashMap::new();
    for e in entries {
        if e.at <= 0 {
            continue;
        }
        if let Some(c) = cutoff {
            if e.at < c {
                continue;
            }
        }
        let r = agg.entry(e.track_id.as_str()).or_insert_with(|| Row {
            id: e.track_id.clone(),
            last_at: e.at,
            plays: 0,
        });
        r.plays += 1;
        if e.at > r.last_at {
            r.last_at = e.at;
        }
    }
    let mut rows: Vec<Row> = agg.into_values().collect();
    rows.sort_by(|a, b| {
        b.plays
            .cmp(&a.plays)
            .then_with(|| b.last_at.cmp(&a.last_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// 把聚合行套回曲目：**查不到的丢掉，然后才按 limit 截断**（见文件头）。
///
/// `look` 用闭包而不是 `&St`，是为了让单测能喂一份「只有部分 id」的假索引，
/// 把「删掉的歌不占名额」这条钉死。
fn render<F>(rows: Vec<Row>, limit: usize, look: F) -> Vec<Value>
where
    F: Fn(&str) -> Option<Track>,
{
    let mut out: Vec<Value> = Vec::with_capacity(limit.min(rows.len()));
    for r in rows {
        if out.len() >= limit {
            break;
        }
        if let Some(t) = look(&r.id) {
            out.push(item(&t, r.last_at, r.plays));
        }
    }
    out
}

/// `GET /api/stats/recent?limit=20` —— 最近播放。
pub async fn recent(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let limit = page_limit(&q);
    // `usize::MAX` = 整份历史（上限由 `add_history` 的 500 条保证）。
    let entries = st.db.history(&ctx.user, usize::MAX);
    let items = render(recent_rows(&entries), limit, |id| st.lib.track(id));
    let total = items.len();
    Ok(ok(json!({ "items": items, "total": total })))
}

/// `GET /api/stats/top?limit=20&window=7d|30d|all` —— 热门。
pub async fn top(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let limit = page_limit(&q);
    let window = q_str(&q, "window", "all");
    let entries = st.db.history(&ctx.user, usize::MAX);
    let items = render(
        top_rows(&entries, now_unix(), &window),
        limit,
        |id| st.lib.track(id),
    );
    let total = items.len();
    Ok(ok(json!({ "items": items, "total": total, "window": window })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(track: &str, at: i64) -> HistoryEntry {
        HistoryEntry {
            track_id: track.to_string(),
            at,
            source: String::new(),
            position: 0,
            user: "admin".to_string(),
        }
    }

    /// `history` 是「最新在前」（`Db::history` 已 reverse），这里按同样顺序喂。
    fn hist(pairs: &[(&str, i64)]) -> Vec<HistoryEntry> {
        pairs.iter().map(|(id, at)| h(id, *at)).collect()
    }

    fn ids(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| r.id.clone()).collect()
    }

    /// 假曲目索引：只有给定 id 存在，其余当作「已删除」。
    fn lib(ids: &[&str]) -> Vec<Track> {
        ids.iter()
            .map(|id| {
                let mut t = Track::default();
                t.id = (*id).to_string();
                t.title = format!("T-{id}");
                t
            })
            .collect()
    }

    fn lookup(all: &[Track]) -> impl Fn(&str) -> Option<Track> + '_ {
        move |id: &str| all.iter().find(|t| t.id == id).cloned()
    }

    /// item 形状就是前端契约：11 个键，一个不多一个不少。
    #[test]
    fn item_shape_matches_contract() {
        let mut t = Track::default();
        t.id = "a".into();
        t.title = "歌".into();
        t.artist = "艺人".into();
        t.album = "专辑".into();
        t.cover_key = "v3abc".into();
        t.format = "flac".into();
        t.bitrate = 1411;
        t.online_source = "kugou".into();
        t.duration = 245;
        let v = item(&t, 100, 3);
        assert_eq!(v["cover"], "/api/cover/v3abc", "本地封面走 /api/cover/<key>");
        assert_eq!(v["lastPlayedAt"], 100);
        assert_eq!(v["plays"], 3);
        assert_eq!(v["format"], "flac");
        assert_eq!(v["bitrate"], 1411);
        assert_eq!(v["onlineSource"], "kugou");
        assert_eq!(v["duration"], 245);
        let obj = v.as_object().expect("item 应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "album",
                "artist",
                "bitrate",
                "cover",
                "duration",
                "format",
                "id",
                "lastPlayedAt",
                "onlineSource",
                "plays",
                "title"
            ],
            "字段集合必须与任务书一致"
        );

        // 没有本地封面时退到在线封面（走图片代理）。
        let mut t2 = Track::default();
        t2.id = "b".into();
        t2.online_cover = "https://img/x.jpg".into();
        let v2 = item(&t2, 1, 1);
        assert_eq!(v2["cover"], "/api/proxy/image?url=https%3A%2F%2Fimg%2Fx.jpg");
        // 两者都没有 → 空串（前端自己画占位图，不要回 null 让它崩）。
        let t3 = Track::default();
        assert_eq!(item(&t3, 1, 1)["cover"], "");
        assert_eq!(item(&t3, 1, 1)["format"], "");
        assert_eq!(item(&t3, 1, 1)["bitrate"], 0);
        assert_eq!(item(&t3, 1, 1)["onlineSource"], "");
        assert_eq!(item(&t3, 1, 1)["duration"], 0);
    }

    /// 最近播放：按历史倒序去重（同一首只出现一次，取最新那次）+ 未播过的不出现。
    #[test]
    fn recent_dedupes_and_orders_by_recency() {
        // 最新在前：c(300) 出现两次 → 只留一行，plays=3。
        let e = hist(&[
            ("c", 300),
            ("b", 250),
            ("c", 200),
            ("a", 100),
            ("b", 50),
            ("c", 10),
        ]);
        let got = recent_rows(&e);
        assert_eq!(ids(&got), vec!["c", "b", "a"], "首次出现顺序即最近性");
        assert_eq!(
            got.iter().map(|r| r.plays).collect::<Vec<_>>(),
            vec![3, 2, 1],
            "plays 报该曲在历史里的总次数"
        );
        assert_eq!(got[0].last_at, 300, "lastPlayedAt 取最新那次");

        // 没有时间语义的行（at=0）跳过，不进列表。
        let e2 = hist(&[("z", 0), ("y", 20)]);
        assert_eq!(ids(&recent_rows(&e2)), vec!["y"]);
    }

    /// 截断发生在「查曲目」之后：删掉的曲目**不占名额**（t152 线上实测的 bug）。
    ///
    /// 历史里 play 次数最高的 `gone` 已经删了；旧实现「先截断再丢弃」会让
    /// `limit=2` 只剩 0 条，现在是 `live-b`、`live-a`。
    #[test]
    fn render_drops_missing_before_limit() {
        let e = hist(&[("gone", 900), ("gone", 800), ("live-b", 700), ("live-a", 600)]);
        let all = lib(&["live-a", "live-b"]);
        let items = render(top_rows(&e, 1_000, "all"), 1, lookup(&all));
        assert_eq!(items.len(), 1, "limit 由能播的歌填满");
        assert_eq!(items[0]["id"], "live-b", "排序仍是 plays 降序，只是跳过了 deleted");

        let items2 = render(top_rows(&e, 1_000, "all"), 5, lookup(&all));
        assert_eq!(
            items2.iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>(),
            vec!["live-b", "live-a"],
            "能播的都给出，不足 limit 不补"
        );

        // 最近播放同理：最新一条是已删除的曲目，也不能吃掉名额。
        let r = hist(&[("gone", 500), ("live-a", 400)]);
        let r_items = render(recent_rows(&r), 1, lookup(&all));
        assert_eq!(r_items[0]["id"], "live-a");
    }

    /// 热门：窗口内计数是真的按 `at` 筛出来的次数，不是"最近性筛 + 累计次数"。
    ///
    /// 构造：`old-fan` 在 200 天前播了 4 次、今天 1 次（all=5，30d=1）；
    /// `recent-fan` 最近 5 天播了 3 次（all=3，30d=3）。旧口径下 all 与 30d 都会让
    /// `old-fan` 靠 5 次压住对手，新口径在 30d 里它只有 1 次，必须掉下去。
    #[test]
    fn top_counts_inside_window_not_cumulative() {
        let now = 1_000_000_000_i64;
        let day = 86_400;
        let old = now - 200 * day;
        let e = hist(&[
            ("old-fan", now - day),
            ("old-fan", old + 3),
            ("old-fan", old + 2),
            ("old-fan", old + 1),
            ("old-fan", old),
            ("recent-fan", now - day),
            ("recent-fan", now - 2 * day),
            ("recent-fan", now - 5 * day),
        ]);

        let all = top_rows(&e, now, "all");
        assert_eq!(ids(&all), vec!["old-fan", "recent-fan"], "all：5 次 vs 3 次");
        assert_eq!(all[0].plays, 5);

        let w30 = top_rows(&e, now, "30d");
        assert_eq!(
            ids(&w30),
            vec!["recent-fan", "old-fan"],
            "30d：窗口内 3 次 vs 1 次，累计高的反而靠后"
        );
        assert_eq!(w30[0].plays, 3);
        assert_eq!(w30[1].plays, 1, "窗口内计数只算 30 天内的那一次");

        // 7d 更窄：recent-fan 的三次全在窗口内（5/2/1 天前），old-fan 只剩今天那次。
        let w7 = top_rows(&e, now, "7d");
        assert_eq!(w7[0].plays, 3);
        assert_eq!(w7[1].plays, 1);

        // 不认识的窗口按 all 处理（与旧实现一致，不给空列表）。
        assert_eq!(ids(&top_rows(&e, now, "90d")), ids(&all));
    }

    /// 同次数：最后一次播放更近的在前，再相同按 id 升序。
    #[test]
    fn top_ties_break_by_recency_then_id() {
        let now = 1_000_000_000_i64;
        let e = hist(&[
            ("newer", now - 10),
            ("older", now - 100),
            ("same-age-b", now - 50),
            ("same-age-a", now - 50),
            ("newer", now - 200),
            ("older", now - 300),
            ("same-age-b", now - 400),
            ("same-age-a", now - 500),
        ]);
        // 全是 2 次；最后一次播放：newer=-10、same-age-a/b=-50、older=-100。
        assert_eq!(
            ids(&top_rows(&e, now, "all")),
            vec!["newer", "same-age-a", "same-age-b", "older"],
            "同次数按最后一次播放降序，再同则 id 升序"
        );
    }

    /// 空历史 / 全在窗口外 → 空聚合（handler 层就是 `{"items":[],"total":0}`）。
    #[test]
    fn empty_and_out_of_window_yield_nothing() {
        assert!(top_rows(&[], 1_000_000_000, "all").is_empty());
        assert!(top_rows(&[], 1_000_000_000, "7d").is_empty());
        let now = 1_000_000_000_i64;
        let e = hist(&[("gone", now - 400 * 86_400)]);
        assert!(top_rows(&e, now, "30d").is_empty(), "400 天前的不进 30d 榜");
        assert_eq!(ids(&top_rows(&e, now, "all")), vec!["gone"]);
    }

    /// `window` 解析：7d/30d/all/未知。
    #[test]
    fn window_span_parsing() {
        assert_eq!(window_span("7d"), Some(7 * 86_400));
        assert_eq!(window_span("30d"), Some(30 * 86_400));
        assert_eq!(window_span(" 30D "), Some(30 * 86_400), "大小写与空白不敏感");
        assert_eq!(window_span("all"), None);
        assert_eq!(window_span(""), None);
        assert_eq!(window_span("90d"), None, "未知窗口按 all");
    }

    /// limit 边界：`limit=0`/负数/超大值都收敛到 [1, 200]，不会把整库吐出来。
    #[test]
    fn page_limit_is_clamped() {
        let mut q = HashMap::new();
        assert_eq!(page_limit(&q), 20, "缺省 20");
        q.insert("limit".into(), "0".into());
        assert_eq!(page_limit(&q), 20, "0 → 缺省");
        q.insert("limit".into(), "-5".into());
        assert_eq!(page_limit(&q), 20, "负数 → 缺省");
        q.insert("limit".into(), "100000".into());
        assert_eq!(page_limit(&q), MAX_LIMIT, "超大 → 200");
        q.insert("limit".into(), "7".into());
        assert_eq!(page_limit(&q), 7);
    }
}
