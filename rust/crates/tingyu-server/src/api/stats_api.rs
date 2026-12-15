//! 播放统计读接口（t127）：`/api/stats/recent`、`/api/stats/top`。
//!
//! 数据只来自 `Db::play_stats`（`playStats` 一个 map），**没有第二张表**：
//! 「最近播放」就是按 `lastPlayedAt` 排，"热门"就是按 `plays` 排。少一张表就少一处
//! 要和曲目删除同步的状态。
//!
//! 两个关键取舍：
//! 1. **`top?window=30d` 是"近 30 天内播过的曲目，再按累计 plays 排"**，不是精确的
//!    "30 天窗口内计数"。精确窗口需要按日分桶（每天每曲一格），那是另一个量级的状态；
//!    7 天/30 天榜单的用途是"我最近在循环什么"，用最近性筛 + 累计次数排已经对得上直觉，
//!    而媒体服务器上"某首歌三年前播了 5000 次"这种情况本来就该沉在下面。
//! 2. **删曲目时同步删统计行**（`library_api::delete_tracks` 调 `forget_play_stat`）
//!    **并且**读接口仍然跳过查不到曲目的 id。前者防库文件里长孤儿行，后者防
//!    "扫描把曲目挪走了但删除路径没走到"的残留——两道闸门都留着，是因为
//!    `playStats` 与 `tracks` 的同步点不止一处（删除 / 重扫 / 在线曲目转本地）。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde_json::{json, Value};

use super::{auth, St};
use crate::envelope::{ok, ApiError};
use crate::util::{now_unix, q_int, q_str};
use tingyu_core::model::Track;
use tingyu_core::store::PlayStat;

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

/// 一条统计 → 前端要的 item 形状。
///
/// 字段名与任务书逐字对齐（`lastPlayedAt` 驼峰，其余全小写）：前端刚合过五态组件，
/// 接口形状不许动。
fn item(t: &Track, s: &PlayStat) -> Value {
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
        "lastPlayedAt": s.last_played_at,
        "plays": s.plays,
    })
}

/// 最近播放的排序：`lastPlayedAt` 降序，同刻按 `plays` 降序，再同则按 id 升序。
///
/// 三级 tie-breaker 不是为了好看：`record_play` 的去重窗口是 3 秒，**同一秒播两首**
/// 完全可能（无缝播放/预载），没有确定的末级比较，两次请求可能返回不同顺序，
/// 前端列表会自己抖。
fn recent_rows(mut all: Vec<(String, PlayStat)>, limit: usize) -> Vec<(String, PlayStat)> {
    all.retain(|(_, s)| s.last_played_at > 0);
    all.sort_by(|a, b| {
        b.1.last_played_at
            .cmp(&a.1.last_played_at)
            .then_with(|| b.1.plays.cmp(&a.1.plays))
            .then_with(|| a.0.cmp(&b.0))
    });
    all.truncate(limit);
    all
}

/// 热门排序：`plays` 降序，同次数按 `lastPlayedAt` 降序，再同则按 id 升序。
///
/// `window=30d` 先按「最近 30 天内播过」筛一遍（见文件头取舍 1）。
fn top_rows(
    mut all: Vec<(String, PlayStat)>,
    now: i64,
    window: &str,
    limit: usize,
) -> Vec<(String, PlayStat)> {
    if window.eq_ignore_ascii_case("30d") {
        let cutoff = now - 30 * 86_400;
        all.retain(|(_, s)| s.last_played_at >= cutoff);
    }
    all.retain(|(_, s)| s.plays > 0);
    all.sort_by(|a, b| {
        b.1.plays
            .cmp(&a.1.plays)
            .then_with(|| b.1.last_played_at.cmp(&a.1.last_played_at))
            .then_with(|| a.0.cmp(&b.0))
    });
    all.truncate(limit);
    all
}

/// `GET /api/stats/recent?limit=20` —— 最近播放。
pub async fn recent(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let limit = page_limit(&q);
    let rows = recent_rows(st.db.play_stats(), limit);
    // 查不到曲目的 id 直接丢（见文件头取舍 2）；`.filter_map` 之后可能不足 limit 条，
    // 这是对的——列表要的是"能播的歌"，不是"凑够 20 行"。
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|(id, s)| st.lib.track(id).map(|t| item(&t, s)))
        .collect();
    Ok(ok(json!({ "items": items })))
}

/// `GET /api/stats/top?limit=20&window=30d|all` —— 热门。
pub async fn top(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let limit = page_limit(&q);
    let window = q_str(&q, "window", "all");
    let rows = top_rows(st.db.play_stats(), now_unix(), &window, limit);
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|(id, s)| st.lib.track(id).map(|t| item(&t, s)))
        .collect();
    Ok(ok(json!({ "items": items, "window": window })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tingyu_core::model::Track;

    fn stat(plays: i64, at: i64) -> PlayStat {
        PlayStat {
            plays,
            last_played_at: at,
        }
    }

    fn row(id: &str, plays: i64, at: i64) -> (String, PlayStat) {
        (id.to_string(), stat(plays, at))
    }

    /// item 形状就是前端契约：7 个键，一个不多一个不少。
    #[test]
    fn item_shape_matches_contract() {
        let mut t = Track::default();
        t.id = "a".into();
        t.title = "歌".into();
        t.artist = "艺人".into();
        t.album = "专辑".into();
        t.cover_key = "v3abc".into();
        let v = item(&t, &stat(3, 100));
        assert_eq!(v["cover"], "/api/cover/v3abc", "本地封面走 /api/cover/<key>");
        assert_eq!(v["lastPlayedAt"], 100);
        assert_eq!(v["plays"], 3);
        let obj = v.as_object().expect("item 应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["album", "artist", "cover", "id", "lastPlayedAt", "plays", "title"],
            "字段集合必须与任务书一致"
        );

        // 没有本地封面时退到在线封面（走图片代理）。
        let mut t2 = Track::default();
        t2.id = "b".into();
        t2.online_cover = "https://img/x.jpg".into();
        let v2 = item(&t2, &stat(1, 1));
        assert_eq!(v2["cover"], "/api/proxy/image?url=https%3A%2F%2Fimg%2Fx.jpg");
        // 两者都没有 → 空串（前端自己画占位图，不要回 null 让它崩）。
        let t3 = Track::default();
        assert_eq!(item(&t3, &stat(1, 1))["cover"], "");
    }

    /// 最近播放：降序 + 未播过的不出现 + limit 截断。
    #[test]
    fn recent_sorts_by_last_played_at_desc() {
        let all = vec![
            row("old", 9, 100),
            row("new", 1, 300),
            row("never", 0, 0),
            row("mid", 5, 200),
        ];
        let got: Vec<String> = recent_rows(all, 20).into_iter().map(|(id, _)| id).collect();
        assert_eq!(got, vec!["new", "mid", "old"], "lastPlayedAt 降序，never 剔除");

        let all2 = vec![row("a", 1, 100), row("b", 2, 100), row("c", 3, 100)];
        let got2: Vec<String> = recent_rows(all2, 2).into_iter().map(|(id, _)| id).collect();
        assert_eq!(got2, vec!["c", "b"], "同刻按 plays 降序，再按 id 升序，且 limit 生效");
    }

    /// 热门：plays 降序；`window=30d` 只留最近 30 天内播过的。
    #[test]
    fn top_sorts_by_plays_and_filters_window() {
        let now = 1_000_000_000_i64;
        let day = 86_400;
        let all = vec![
            row("ancient-hit", 5000, now - 400 * day), // 累计很高但早就没播了
            row("recent-hit", 40, now - 2 * day),
            row("recent-mid", 40, now - 20 * day),
            row("recent-low", 3, now - day),
        ];
        let all_sorted: Vec<String> = top_rows(all.clone(), now, "all", 20)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            all_sorted,
            vec!["ancient-hit", "recent-hit", "recent-mid", "recent-low"],
            "all：按累计 plays 降序；同为 40 次时更近播过的 recent-hit 在前"
        );

        let windowed: Vec<String> = top_rows(all, now, "30d", 20)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            windowed,
            vec!["recent-hit", "recent-mid", "recent-low"],
            "30d：400 天前那首即使 plays=5000 也要被筛掉"
        );
    }

    /// 真正把「同 plays 按 lastPlayedAt 降序」钉死：上一版的期望值写错了方向，
    /// 现在用刻意构造的数据把它分开验证。
    #[test]
    fn top_ties_break_by_recency_then_id() {
        let now = 1_000_000_000_i64;
        let all = vec![
            row("older", 10, now - 100),
            row("newer", 10, now - 10),
            row("same-age-b", 7, now - 50),
            row("same-age-a", 7, now - 50),
        ];
        let got: Vec<String> = top_rows(all, now, "all", 20)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            got,
            vec!["newer", "older", "same-age-a", "same-age-b"],
            "plays 相同看 lastPlayedAt（新的在前），再相同看 id 升序"
        );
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
