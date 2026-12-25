use leptos::prelude::*;

use crate::api::{self, OnlineItem, OnlineSearch};
use crate::state::Store;

pub async fn search(q: &str, sources: &str, limit: usize) -> Result<OnlineSearch, String> {
    api::online_search(q, sources, limit as i64).await
}

pub async fn charts() -> Result<Vec<api::OnlineChartEntry>, String> {
    Ok(api::online_charts().await?.items)
}

pub async fn chart(source: &str, id: &str) -> Result<api::OnlineChart, String> {
    api::online_chart(source, id).await
}

/// 用户主动点「刷新」时用：带 `fresh=1` 跳过服务端短时缓存并回填。
pub async fn chart_fresh(source: &str, id: &str) -> Result<api::OnlineChart, String> {
    api::online_chart_fresh(source, id).await
}

pub async fn playlist(source: &str, id: &str) -> Result<api::OnlinePlaylist, String> {
    api::online_playlist(source, id).await
}

/// 把用户粘贴的歌单链接解成 `(source, id)`。
///
/// 服务端 `/api/online/playlist` 的 `source` 是必需的：`CoreBackend::playlist_body`
/// 用 `registry.get(source)` 取音源，空串会直接 `Err("未知音源：")`，它不会按链接
/// 自动认站点。所以站点识别放在前端做，认出来再带 `source` 请求。
pub fn parse_playlist_link(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // 形如 "netease:123" / "kugou:abc" 的显式写法
    if let Some((k, v)) = s.split_once(':') {
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        if !v.is_empty()
            && !v.contains('/')
            && !k.contains('/')
            && !k.contains('.')
            && matches!(
                k.as_str(),
                "netease" | "kugou" | "kuwo" | "migu" | "qq" | "bilibili"
            )
        {
            return Some((k, v.to_string()));
        }
    }
    let lower = s.to_ascii_lowercase();
    let source = if lower.contains("163.com") {
        "netease"
    } else if lower.contains("qq.com") {
        "qq"
    } else if lower.contains("kugou.com") {
        "kugou"
    } else if lower.contains("kuwo.cn") {
        "kuwo"
    } else if lower.contains("migu") {
        "migu"
    } else if lower.contains("bilibili.com") || lower.contains("b23.tv") {
        "bilibili"
    } else {
        return None;
    };
    // 1) 优先 `?id=xxx` / `#/playlist?id=xxx`
    if let Some(p) = lower.find("id=") {
        let id: String = lower[p + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if !id.is_empty() {
            return Some((source.to_string(), id));
        }
    }
    // 2) 否则取最靠后的、以数字开头的路径段（`/playlist/123`、`/single/123.html`…）
    for seg in lower
        .split(|c: char| c == '/' || c == '?' || c == '#' || c == '&' || c == '=')
        .rev()
    {
        let seg = seg.trim_end_matches(".html");
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 4 {
            return Some((source.to_string(), digits));
        }
    }
    None
}

/// 歌单链接/裸 ID → 歌单内容。裸 ID 用界面上选中的 `fallback_source` 兜底。
pub async fn playlist_link(
    input: &str,
    fallback_source: &str,
) -> Result<api::OnlinePlaylist, String> {
    let (source, id) = match parse_playlist_link(input) {
        Some(v) => v,
        None => {
            let id = input.trim();
            if !id.is_empty()
                && id.chars().all(|c| c.is_ascii_alphanumeric())
                && !fallback_source.is_empty()
            {
                (fallback_source.to_string(), id.to_string())
            } else {
                return Err(
                    "认不出这个歌单链接：请粘贴完整链接，或先在左侧选中一个源再填歌单 ID".to_string(),
                );
            }
        }
    };
    api::online_playlist(&source, &id).await
}

/// 下载一首在线曲目；`format` 是首选格式（flac/mp3/320/128 …），`quality` 是首选音质档。
///
/// 解析取链可能要 8–15 秒（要先向各源脚本/原生源要直链），所以先给一条即时提示，
/// 免得用户以为点了没反应；失败时把原因原样带出来（"下载失败：…"）。
/// 下载前应用「换源」记录：用户把某首歌换过源的，要下替换后的那一版。
pub fn apply_swap_item(mut it: api::OnlineItem) -> api::OnlineItem {
    let Some(sw) = crate::util::swap_lookup_online(&it.source, &it.id) else {
        return it;
    };
    let changed_source = !sw.source.eq_ignore_ascii_case(it.source.trim());
    it.source = sw.source;
    it.id = sw.id;
    if !sw.title.is_empty() {
        it.name = sw.title;
    }
    if !sw.artist.is_empty() {
        it.singer = sw.artist;
    }
    it.album = sw.album;
    if !sw.cover.is_empty() {
        it.cover = sw.cover;
    }
    if !sw.format.is_empty() {
        it.ext = sw.format;
    }
    if sw.duration > 0 {
        it.duration = sw.duration;
        it.duration_s = sw.duration as f64;
    }
    if changed_source {
        // 旧源的 token / songmid / 额外字段对新源无意义，留着只会让取链失败。
        it.token.clear();
        it.songmid.clear();
        it.rest.clear();
    }
    it
}

pub fn download(s: Store, it: &OnlineItem, format: &str, quality: &str) {
    let it = apply_swap_item(it.clone());
    let format = format.to_string();
    let quality = quality.to_string();
    crate::state::toast(&format!("正在解析并加入下载：{}…", it.name));
    leptos::task::spawn_local(async move {
        match api::online_download(&it, &format, &quality, &it.source).await {
            Ok(_) => {
                s.toast(format!("已加入下载队列：{}", it.name));
                s.reload.update(|v| *v += 1);
            }
            Err(e) => crate::state::toast_err(&format!("下载失败：{e}")),
        }
    });
}

pub fn download_batch(s: Store, items: Vec<OnlineItem>, format: &str, quality: &str) {
    let items: Vec<OnlineItem> = items.into_iter().map(apply_swap_item).collect();
    if items.is_empty() {
        return;
    }
    let n = items.len();
    let format = format.to_string();
    let quality = quality.to_string();
    let source = items.first().map(|i| i.source.clone()).unwrap_or_default();
    crate::state::toast(&format!("已将 {n} 首加入等待下载，后台解析中…"));
    leptos::task::spawn_local(async move {
        match api::online_download_batch(&items, &format, &quality, &source).await {
            Ok(v) => {
                // 新服务端立即返回「已进入等待列表」，真实取链在后台进行；
                // 旧服务端的 `queued` 字段保留兜底。
                let waiting = v
                    .get("waiting")
                    .or_else(|| v.get("pending"))
                    .or_else(|| v.get("queued"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(n as i64);
                let skipped = v
                    .get("skipped")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0);
                let failed = v
                    .get("failed")
                    .and_then(|x| x.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let mut parts: Vec<String> = Vec::new();
                parts.push(format!("已加入等待下载 {waiting} 首，后台解析中"));
                if skipped > 0 {
                    parts.push(format!("跳过已在等待/下载中 {skipped} 首"));
                }
                if failed > 0 {
                    parts.push(format!("{failed} 首无法加入（{failed} 条原因见返回）"));
                }
                let msg = parts.join("，");
                if failed > 0 && waiting == 0 {
                    crate::state::toast_err(&msg);
                } else {
                    s.toast(msg);
                }
                s.reload.update(|v| *v += 1);
            }
            Err(e) => crate::state::toast_err(&format!("下载失败：{e}")),
        }
    });
}

/// 一次同步最多查多少条队列项（防止超大的在线歌单把轮询变成请求风暴）。
const LOCAL_SYNC_MAX: usize = 200;

/// 空闲轮询的曲目数基线校准：返回 true 表示曲库曲目数相对基线有变化。
///
/// 调用方除了 bump `s.reload` 刷新侧栏/列表，还必须调用 [`sync_local_queue`]。
/// 原因：服务端 `online_download` 在入队前就同步解析完，极快的下载可能在两次
/// 空闲轮询（5s 一拍、每 2 拍校准一次）之间走完「入队 → 完成」，此时 `was_active`
/// 从未为 true，归零翻转分支不会执行；若空闲基线检测到入库却不做本地替换，
/// 队列里的虚拟在线曲目就会一直留着（反馈 2 的时序窗口）。
pub fn idle_tracks_changed(baseline: &mut Option<i64>, tracks: i64) -> bool {
    let changed = baseline.map(|b| b != tracks).unwrap_or(false);
    *baseline = Some(tracks);
    changed
}

/// 下载完成后把队列里的虚拟在线曲目原位换成本地曲目（反馈 2）。
///
/// 下载入库发生在服务端后台，前端没有回调：`app.rs` 的下载轮询在「有活动 →
/// 归零」、入库观察期以及进循环前各调一次。对队列里每一条仍是虚拟在线曲目的
/// 项查 `/api/online/local`，命中就原位换成本地 Track —— 底栏、右侧面板与
/// 「正在播放」随之显示本地文件与本地参数，之后的播放 / 预取也走 `/api/stream`。
/// 正在播的那条被换掉时不打断播放：音频还是那条 URL（后端 `/api/online/preview`
/// 对已下载曲目同样直接出本地文件），只把歌词 / 在线信息 / 媒体会话按本地曲目重载。
pub fn sync_local_queue(s: Store) {
    let queue = s.queue.get_untracked();
    let pending: Vec<(usize, String, String)> = queue
        .iter()
        .enumerate()
        .filter(|(_, t)| crate::util::is_online_track(t))
        .filter_map(|(i, t)| {
            let src = t.online_source.trim().to_string();
            let oid = if t.online_id.trim().is_empty() {
                t.id.trim().to_string()
            } else {
                t.online_id.trim().to_string()
            };
            if src.is_empty() || oid.is_empty() {
                None
            } else {
                Some((i, src, oid))
            }
        })
        .take(LOCAL_SYNC_MAX)
        .collect();
    if pending.is_empty() {
        return;
    }
    leptos::task::spawn_local(async move {
        let mut hits: Vec<(usize, String, String, crate::api::Track)> = Vec::new();
        for (i, src, oid) in pending {
            if let Ok(Some(local)) = api::online_local(&src, &oid).await {
                hits.push((i, src, oid, local));
            }
        }
        if hits.is_empty() {
            return;
        }
        // 重新读队列再写：异步期间可能切歌、增删项，下标不能盲信。
        let cur_idx = s.qindex.get_untracked();
        let mut q = s.queue.get_untracked();
        let mut changed = false;
        let mut current_replaced = false;
        for (i, src, oid, local) in hits {
            let same = q
                .get(i)
                .map(|slot| {
                    crate::util::is_online_track(slot)
                        && slot.online_source.eq_ignore_ascii_case(&src)
                        && (slot.online_id == oid || slot.id.trim() == oid)
                })
                .unwrap_or(false);
            if !same {
                continue;
            }
            q[i] = local;
            changed = true;
            if i as i32 == cur_idx {
                current_replaced = true;
            }
        }
        if !changed {
            return;
        }
        s.queue.set(q);
        if current_replaced {
            if let Some(t) = s.current() {
                s.lyric_for.set(t.id.clone());
                crate::lyrics::load(s, &t);
                crate::online_info::load(s, &t);
                crate::player::install_media_session(s);
                crate::persist::save(s);
            }
        }
    });
}

/// 一次解析的完整结果：直链之外，把「实际是哪个源」「有没有回退」「为什么回退」也带回来。
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub url: String,
    /// 实际解析成功的源（服务端 `item.source`）
    pub source: String,
    /// 请求时的源（用户点的那个）
    pub requested: String,
    /// 服务端标记跨源兜底，或实际源与请求源不一致
    pub fallback: bool,
    /// 服务端给的回退原因（`item.note`）
    pub note: String,
    /// LX 自定义脚本的报错（`item.lx_error`）
    pub lx_error: String,
}

impl Resolved {
    /// 需要提示用户时返回一句话；正常命中首选源则返回 None。
    pub fn notice(&self) -> Option<String> {
        // 服务端给的是内部短 key（`wy`），请求里是别名（`netease`），按展示名比较，
        // 否则同源正常命中也会被当成「已切换到网易云」。
        let changed = !self.source.trim().is_empty()
            && crate::source::label(&self.source) != crate::source::label(&self.requested);
        if !changed && !self.fallback && self.note.trim().is_empty() {
            return None;
        }
        let from = crate::source::label(&self.requested);
        let to = if self.source.trim().is_empty() {
            from.clone()
        } else {
            crate::source::label(&self.source)
        };
        let head = if changed {
            format!("{from}不可用，已切换到{to}")
        } else if self.fallback {
            format!("{from}首选解析失败，已换源（{to}）")
        } else {
            format!("{from}：已回退解析")
        };
        let note = self.note.trim();
        let mut out = head;
        if !note.is_empty() {
            out.push_str(&format!("（{note}）"));
        }
        if !self.lx_error.trim().is_empty() {
            out.push_str(&format!("；自定义源报错：{}", self.lx_error.trim()));
        }
        Some(out)
    }
}

/// 解析临时播放直链，并保留源信息。
///
/// 失败时会用 `source::unavailable_message` 拼一句可解释的话：
/// 「该曲目在当前网络环境下不可用（已尝试：网易云 → 酷狗 → QQ 音乐）：<服务端原因>」
pub async fn resolve_full(it: &OnlineItem, quality: &str) -> Result<Resolved, String> {
    let duration = if it.duration > 0 {
        it.duration
    } else if it.duration_s > 0.0 {
        it.duration_s.round() as i64
    } else {
        0
    };
    let resp = api::online_resolve(
        &it.source,
        &it.id,
        &it.name,
        &it.singer,
        &it.album,
        duration,
        quality,
        &it.token,
    )
    .await;
    let v = match resp {
        Ok(v) => v,
        Err(e) => {
            let tried = crate::source::tried_sources(&it.source).await;
            return Err(crate::source::unavailable_message(&e, &tried));
        }
    };

    let item = v.get("item").cloned().unwrap_or(serde_json::Value::Null);
    let pick = |k: &str| {
        item.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let mut url = pick("url");
    if url.is_empty() {
        url = v
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
    }
    if url.is_empty() {
        let tried = crate::source::tried_sources(&it.source).await;
        return Err(crate::source::unavailable_message(
            "服务端没有返回可播直链",
            &tried,
        ));
    }
    let source = {
        let s = pick("source");
        if s.is_empty() {
            it.source.clone()
        } else {
            s
        }
    };
    let fallback = v.get("fallback").and_then(|x| x.as_bool()).unwrap_or(false)
        || item.get("fallback").and_then(|x| x.as_bool()).unwrap_or(false)
        || source != it.source;
    Ok(Resolved {
        url,
        source,
        requested: it.source.clone(),
        fallback,
        note: pick("note"),
        lx_error: pick("lx_error"),
    })
}

#[cfg(test)]
mod tests {
    use super::idle_tracks_changed;

    #[test]
    fn idle_baseline_change_requests_local_sync() {
        // 初始基线 10 首：同数不触发。
        let mut baseline = Some(10);
        assert!(!idle_tracks_changed(&mut baseline, 10));
        assert_eq!(baseline, Some(10));
        // 两次空闲轮询之间下载入库：曲目数 +1 必须触发（调用方据此 bump reload 并 sync_local_queue）。
        assert!(idle_tracks_changed(&mut baseline, 11));
        assert_eq!(baseline, Some(11));
        // 基线已更新，下一拍同数不再重复触发。
        assert!(!idle_tracks_changed(&mut baseline, 11));
        // 删除歌曲（曲目数 -1）同样触发。
        assert!(idle_tracks_changed(&mut baseline, 10));
    }

    #[test]
    fn idle_baseline_missing_does_not_trigger() {
        // 与旧逻辑一致：基线尚未取到（stats 失败）时不算变化，但会补上基线。
        let mut baseline = None;
        assert!(!idle_tracks_changed(&mut baseline, 3));
        assert_eq!(baseline, Some(3));
    }
}
