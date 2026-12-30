//! 播放状态持久化：刷新 / 重启后把队列、当前曲、进度、音量、循环模式复位到上次。
//!
//! 设计要点：
//! - 只存 **trackId 列表**，不存整份 `Track`（服务端才是真相源）。恢复时按 id 逐个
//!   `GET /api/track/:id` 取回，已经被删除的曲目自然拿不到 → 过滤掉、`index` 重新对齐。
//!   例外是在线虚拟曲目（`online:平台:平台id`）：服务端曲库里没有它们，`/api/track/:id`
//!   必然查不到，所以额外落一份精简快照到 `virtuals`，恢复时直接按快照还原、不发请求。
//! - 写入是**节流**的：进度每 5 秒最多写一次，另外在暂停 / 切歌 / 页面隐藏时强制写。
//!   每帧写 localStorage 会拖慢主线程，而且没有必要（用户不会在乎 1 秒的精度）。
//! - 恢复**不自动播放**：只把界面状态（当前曲、进度条、队列）复位，`<audio>` 停在
//!   pause。浏览器本来就禁止无手势自动播放，用户预期也是「点播放才出声」。
//! - 读回失败（JSON 坏、字段缺失）静默丢弃并清键，绝不让一条坏数据把启动流程带崩。

use std::cell::Cell;

use leptos::prelude::*;

use crate::api::{self, Track};
use crate::state::{PlayMode, Store};
use crate::util::{enc, ls_del, ls_get, ls_set};

/// localStorage 键（沿用 `ty_` 前缀风格，带版本号方便以后改结构）
pub const KEY: &str = "ty_player_state_v1";

/// 队列最多恢复这么多首：再长也没意义（接口是逐个取的），还会拖慢启动。
const MAX_IDS: usize = 300;

/// 进度写入间隔（秒）
const SAVE_EVERY: f64 = 5.0;

thread_local! {
    /// 上次落盘时的播放位置（秒），用于节流
    static LAST_SAVED_POS: Cell<f64> = const { Cell::new(-1e9) };
    /// 上次落盘时的队列长度 + 当前索引：队列一变就立刻写，不靠计时
    static LAST_SHAPE: Cell<(usize, i32)> = const { Cell::new((usize::MAX, i32::MIN)) };
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct Saved {
    #[serde(default)]
    queue: Vec<String>,
    #[serde(default)]
    index: i32,
    #[serde(default)]
    position: f64,
    #[serde(default)]
    volume: f64,
    #[serde(default)]
    muted: bool,
    /// `loop` / `one` / `shuffle`
    #[serde(default)]
    repeat: String,
    /// 与 `repeat` 冗余，方便外部工具读；恢复时以 `repeat` 为准
    #[serde(default)]
    shuffle: bool,
    /// 在线虚拟曲目的落盘快照（`queue` 里的虚拟 id 靠它还原，否则刷新就丢）
    #[serde(default)]
    virtuals: Vec<Track>,
}

/// `GET /api/track/:id` 的 `data` 是 `{ track, lyric }`，不是裸 `Track`。
/// （直接按 `Track` 反序列化会因为各字段都有 default 而「成功」返回一个**空 id** 的
/// 曲目 —— 队列里全是 `""`，`/api/stream/` 直接 404。这里必须包一层。）
#[derive(serde::Deserialize)]
struct TrackResp {
    track: Track,
}

/// 立即落盘（暂停 / 切歌 / 页面隐藏 / 退出登录时调）
pub fn save(s: Store) {
    let q = s.queue.get_untracked();
    if q.is_empty() {
        ls_del(KEY);
        LAST_SAVED_POS.with(|c| c.set(-1e9));
        LAST_SHAPE.with(|c| c.set((usize::MAX, i32::MIN)));
        return;
    }
    let mode = s.mode.get_untracked();
    let queue: Vec<String> = q.iter().take(MAX_IDS).map(|t| t.id.clone()).collect();
    let virtuals: Vec<Track> = q
        .iter()
        .take(MAX_IDS)
        .filter(|t| crate::util::is_online_track(t))
        .cloned()
        .collect();
    // 当前索引不能超过实际落盘的队列长度（超长队列截断后仍指向最后一首）
    let index = s
        .qindex
        .get_untracked()
        .clamp(-1, queue.len() as i32 - 1);
    let saved = Saved {
        queue,
        index,
        position: s.pos.get_untracked().max(0.0).floor(),
        volume: s.volume.get_untracked(),
        muted: s.muted.get_untracked(),
        repeat: mode.as_str().to_string(),
        shuffle: mode == PlayMode::Shuffle,
        virtuals,
    };
    match serde_json::to_string(&saved) {
        Ok(txt) => {
            ls_set(KEY, &txt);
            LAST_SAVED_POS.with(|c| c.set(saved.position));
            LAST_SHAPE.with(|c| c.set((saved.queue.len(), saved.index)));
        }
        Err(_) => ls_del(KEY),
    }
}

/// 进度事件里的节流写：位置变化超过 5 秒、或队列形状变了才写。
pub fn tick(s: Store) {
    let pos = s.pos.get_untracked();
    let shape = (s.queue.get_untracked().len(), s.qindex.get_untracked());
    let last_pos = LAST_SAVED_POS.with(|c| c.get());
    let last_shape = LAST_SHAPE.with(|c| c.get());
    if shape != last_shape || (pos - last_pos).abs() >= SAVE_EVERY {
        save(s);
    }
}

/// 清键（退出登录时调：换个人登录不该看到上一个人的队列）
pub fn clear() {
    ls_del(KEY);
    LAST_SAVED_POS.with(|c| c.set(-1e9));
    LAST_SHAPE.with(|c| c.set((usize::MAX, i32::MIN)));
}

/// 只读上次落盘的队列 id（**不恢复、不改任何信号**）。首页「继续听」用它。
///
/// 与 `restore` 的区别：`restore` 会把队列灌进 `Store` 并让 `<audio>` 挂上去；
/// 首页只是想把「上次听的那几首」摆出来，不能顺手改掉用户当前的播放状态。
pub fn saved_ids(limit: usize) -> Vec<String> {
    let Some(txt) = ls_get(KEY) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Saved>(&txt) else { return Vec::new() };
    // 虚拟在线曲目走不了 `/api/track/:id`，别让首页「继续听」为它们白发请求
    let virtuals: std::collections::HashSet<String> =
        v.virtuals.iter().map(|t| t.id.clone()).collect();
    v.queue
        .into_iter()
        .filter(|id| !id.is_empty() && !virtuals.contains(id))
        .take(limit)
        .collect()
}

/// 首页「继续听」：把上次队列的前 `limit` 首取回来（已删除的自动跳过）。
///
/// 走 `GET /api/track/:id` 逐个取，和 `restore` 同一套容错——宁可少几首，
/// 也不要往界面上塞空 id 的幽灵曲目。
pub async fn saved_tracks(limit: usize) -> Vec<Track> {
    let ids = saved_ids(limit);
    let mut out = Vec::new();
    for id in ids {
        match api::get_json::<TrackResp>(&format!("/api/track/{}", enc(&id))).await {
            Ok(r) if !r.track.id.is_empty() => out.push(r.track),
            _ => {}
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// 启动时恢复。**只复位界面，不自动播放。**
pub fn restore(s: Store) {
    let Some(txt) = ls_get(KEY) else { return };
    let Ok(v) = serde_json::from_str::<Saved>(&txt) else {
        ls_del(KEY);
        return;
    };
    if v.queue.is_empty() {
        ls_del(KEY);
        return;
    }
    leptos::task::spawn_local(async move {
        let mut tracks: Vec<Track> = Vec::new();
        let mut index = v.index;
        let ids: Vec<String> = v.queue.into_iter().take(MAX_IDS).collect();
        // 虚拟在线曲目的快照：按 id 索引，恢复时优先命中，不发网络请求
        let virtuals: std::collections::HashMap<String, Track> = v
            .virtuals
            .into_iter()
            .filter(|t| !t.id.is_empty() && crate::util::is_online_track(t))
            .map(|t| (t.id.clone(), t))
            .collect();
        for (i, id) in ids.iter().enumerate() {
            if id.is_empty() {
                continue;
            }
            if let Some(t) = virtuals.get(id) {
                tracks.push(t.clone());
                continue;
            }
            match api::get_json::<TrackResp>(&format!("/api/track/{}", enc(id))).await {
                Ok(r) if !r.track.id.is_empty() => tracks.push(r.track),
                // 曲目已被删除 / 库重建：丢掉它，并把当前索引往前挪
                _ => {
                    if (i as i32) <= index {
                        index -= 1;
                    }
                }
            }
        }
        if tracks.is_empty() {
            clear();
            return;
        }
        // 等待网络期间用户已经自己点播了别的歌：不要用旧会话把新队列冲掉
        if !s.queue.get_untracked().is_empty() {
            return;
        }
        let i = if index < 0 {
            0
        } else {
            (index as usize).min(tracks.len() - 1)
        };
        let mode = PlayMode::parse(&v.repeat);
        s.queue.set(tracks);
        s.qindex.set(i as i32);
        s.mode.set(if v.shuffle { PlayMode::Shuffle } else { mode });
        s.volume.set(v.volume.clamp(0.0, 1.0));
        s.muted.set(v.muted);
        s.pos.set(v.position.max(0.0));
        s.dur.set(s.current().map(|t| t.duration as f64).unwrap_or(0.0));
        // 会话恢复：只把 <audio> 挂到当前曲并 seek 回上次进度，保持暂停
        crate::player::restore_current(s, v.position.max(0.0));
        crate::player::apply_volume(s);
    });
}
