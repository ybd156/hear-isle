//! 「正在播放」全屏页（t159）：大封面 / 进度 / 控制 / 同步歌词 / 返回。
//!
//! 歌词的解析、偏移与高亮**全部复用 `lyrics.rs`**（同一份 `lyric_lines` /
//! `lyric_idx` / `lyric_offset` / `ty_lyric_offset`），这里只负责排版和
//! 「把当前行滚到容器中部」；不复制第二份解析逻辑，也不另建播放状态。
//!
//! 进入时的来源页 hash 存在 sessionStorage（`ty_now_from`），返回是一次性的：
//! 取走即删，取不到就回首页。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api::{OnlineItem, Track};
use crate::components::icons::Icon;
use crate::components::lyric_search::LyricSearchButton;
use crate::components::play_info::{LoadingHint, NowInfoView};
use crate::lyrics;
use crate::player;
use crate::state::{store, PlayMode};
use crate::util::{current_hash, fmt_dur, navigate, track_cover, ss_del, ss_get, ss_set};

/// 搜相似歌曲弹窗每页显示的候选数。
const SIM_PAGE_SIZE: usize = 8;

/// 搜索结果总页数（空结果也按 1 页计，页码始终从 1 开始）。
fn sim_total_pages(len: usize) -> usize {
    ((len + SIM_PAGE_SIZE - 1) / SIM_PAGE_SIZE).max(1)
}

/// 页码按钮窗口：最多 7 个连续页码，当前页尽量居中。
fn sim_page_window(page: usize, total: usize) -> Vec<usize> {
    const MAX_BUTTONS: usize = 7;
    if total <= MAX_BUTTONS {
        return (1..=total).collect();
    }
    let current = page.clamp(1, total);
    let mut start = current.saturating_sub(MAX_BUTTONS / 2);
    let max_start = total - MAX_BUTTONS + 1;
    if start > max_start {
        start = max_start;
    }
    if start < 1 {
        start = 1;
    }
    (start..start + MAX_BUTTONS).collect()
}

/// 解析失败原因可能很长（含 URL/换行），压成弹窗里一行可读的短句。
fn short_sim_error(err: &str) -> String {
    let flat = err.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX_CHARS: usize = 80;
    if flat.chars().count() <= MAX_CHARS {
        return flat;
    }
    let mut out: String = flat.chars().take(MAX_CHARS).collect();
    out.push('…');
    out
}

/// 把当前在线曲目还原成 `OnlineItem`，供下载队列复用现有入队接口。
fn track_as_online_item(t: &Track) -> OnlineItem {
    OnlineItem {
        source: t.online_source.trim().to_string(),
        id: t.online_id.trim().to_string(),
        name: t.title.clone(),
        singer: t.artist.clone(),
        album: t.album.clone(),
        cover: t.online_cover.clone(),
        ext: t.format.trim().trim_start_matches('.').to_string(),
        duration: t.duration,
        duration_s: t.duration as f64,
        ..Default::default()
    }
}

/// 候选行的稳定标识（与 `<For>` 的 key 一致）。
fn sim_key(it: &OnlineItem) -> String {
    format!("{}:{}", it.source.trim(), it.id.trim())
}

/// 复制当前在线曲目的可播放链接：优先解析出的直链，解析未完成时退回复制
/// 带 token 的试听地址（绝对地址，便于直接发给别人/浏览器打开）。
fn copy_current_link(s: crate::state::Store) {
    let Some(t) = s.current() else { return };
    if !crate::util::is_online_track(&t) {
        let link = crate::util::play_src(&t);
        crate::util::copy_text(&link);
        return;
    }
    let resolved = {
        let _ = (s.queue.get(), s.qindex.get());
        s.now_info
            .get_untracked()
            .filter(|ni| ni.track_id == t.id)
            .map(|ni| ni.url)
            .unwrap_or_default()
    };
    if !resolved.trim().is_empty() {
        crate::util::copy_text(resolved.trim());
        return;
    }
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    let url = format!("{origin}{}", crate::util::play_src(&t));
    crate::util::copy_text(&url);
}

/// 进入前所在页的 hash（sessionStorage）。
pub const FROM_KEY: &str = "ty_now_from";

/// 点播放条进全屏页之前调用：记住来源页。
/// 已经在 `#/now` 上时不覆盖 —— 否则返回目标会被改成自己。
pub fn remember_from() {
    let h = current_hash();
    if h.is_empty() || h == "#" || h == "#/" || h == "#/now" {
        return;
    }
    ss_set(FROM_KEY, &h);
}

/// 返回来源页：来源是一次性的（取走即删）；没有或非法就回首页。
pub fn leave() {
    let target = ss_get(FROM_KEY)
        .filter(|h| !h.is_empty() && h != "#" && h != "#/" && h != "#/now")
        .unwrap_or_else(|| "#/home".to_string());
    ss_del(FROM_KEY);
    navigate(&target);
}

#[component]
pub fn NowPage() -> impl IntoView {
    let s = store();
    // `current()` 内部是 untracked 快照；显式读两个底层 signal 建立响应式依赖。
    let cur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    };
    // 当前曲目在搜相似列表里的 key（`source:id`），用于行高亮与试听按钮文案。
    let cur_sim_key = move || {
        cur()
            .map(|t| format!("{}:{}", t.online_source.trim(), t.online_id.trim()))
            .unwrap_or_default()
    };
    let has = move || cur().is_some();
    // 当前队列原始曲目（未应用替换映射）；保存/恢复替换映射时用于拿原曲身份与原名。
    let cur_raw = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current_raw()
    };
    // 当前曲目命中替换映射时：原始曲目 + 映射条目（含原曲名/歌手）。
    let swap_info = move || {
        let raw = cur_raw()?;
        if !crate::util::is_online_track(&raw) {
            return None;
        }
        let sw = crate::util::swap_lookup_track(&raw)?;
        Some((raw, sw))
    };
    let swap_text = move || {
        let Some((raw, sw)) = swap_info() else {
            return String::new();
        };
        let title = if !sw.orig_title.trim().is_empty() {
            sw.orig_title.trim().to_string()
        } else if !raw.title.trim().is_empty() {
            raw.title.trim().to_string()
        } else {
            "未知歌曲".to_string()
        };
        let artist = if !sw.orig_artist.trim().is_empty() {
            sw.orig_artist.trim().to_string()
        } else {
            raw.artist.trim().to_string()
        };
        if artist.is_empty() {
            format!("已从《{title}》替换")
        } else {
            format!("已从《{title} - {artist}》替换")
        }
    };
    // 恢复原曲：删掉映射 → 重载当前曲目（原曲身份重新解析音源、歌词与在线信息）。
    let restore_original = move |_| {
        let Some(raw) = s.current_raw() else { return };
        crate::util::swap_forget_track(&raw);
        // 重置 queue 信号以触发依赖 queue/qindex 的视图（标题、提示、底栏）重算；
        // `set` 无条件通知订阅者，即使 Vec 内容相同。
        let q = s.queue.get_untracked();
        s.queue.set(q);
        crate::player::load_current(s);
        s.toast("已恢复原曲");
    };

    let cover = move || cur().map(|t| track_cover(&t)).unwrap_or_default();
    // 封面可能为空串（没封面）或 404（在线源挂了）：两种都回落占位图，
    // 不能让 `<img src="">` 变破图。判定沿用播放条那套「看 naturalWidth」——
    // `error` 不冒泡，Leptos 的委托接不到。
    let cover_fail = RwSignal::new(false);
    let cover_img = NodeRef::<leptos::html::Img>::new();
    // 组件卸载（返回上一页）后，还在 sleep 的封面探测任务必须立刻收手：
    // 去读已释放的 NodeRef / 写已释放的 `cover_fail` 会让 reactive_graph panic
    // （实测 Esc 返回时报 "Tried to access a reactive value that has already been disposed"）。
    // 用一个普通 Arc<AtomicBool> 标记存活（on_cleanup 要求 Send + Sync），on_cleanup 置 false。
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_drop = alive.clone();
    on_cleanup(move || alive_drop.store(false, std::sync::atomic::Ordering::Relaxed));
    Effect::new(move |_| {
        let src = cover();
        cover_fail.set(false);
        if src.is_empty() {
            return;
        }
        let alive = alive.clone();
        leptos::task::spawn_local(async move {
            for _ in 0..2 {
                gloo_timers::future::TimeoutFuture::new(900).await;
                if !alive.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let bad = match cover_img.get() {
                    Some(el) => js_sys::Reflect::get(&el, &"naturalWidth".into())
                        .ok()
                        .and_then(|v| v.as_f64())
                        .map(|w| w <= 0.0)
                        .unwrap_or(false),
                    None => false,
                };
                if bad {
                    cover_fail.set(true);
                    return;
                }
            }
        });
    });
    let show_cover = move || !cover().is_empty() && !cover_fail.get();

    let title = move || {
        cur()
            .map(|t| if t.title.is_empty() { "未命名歌曲".to_string() } else { t.title })
            .unwrap_or_else(|| "未在播放".to_string())
    };
    let sub = move || {
        cur()
            .map(|t| match (t.artist.is_empty(), t.album.is_empty()) {
                (false, false) => format!("{} · {}", t.artist, t.album),
                (false, true) => t.artist,
                (true, false) => t.album,
                (true, true) => "未知歌手".to_string(),
            })
            .unwrap_or_default()
    };

    let pct = move || {
        let d = s.dur.get();
        if d > 0.0 {
            (s.pos.get() / d * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    };
    let vol_pct = move || (s.volume.get() * 100.0).clamp(0.0, 100.0);
    let muted = move || s.muted.get() || s.volume.get() <= 0.001;
    let is_online = move || cur().map(|t| crate::util::is_online_track(&t)).unwrap_or(false);
    // 下载按钮：在线曲目解析中或明确不可下载时置灰（本地曲目不显示这一行）。
    let dl_blocked = move || {
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return true };
        if !crate::util::is_online_track(&t) {
            return true;
        }
        match s.now_info.get() {
            Some(ni) if ni.track_id == t.id => ni.pending || !ni.downloadable,
            _ => false,
        }
    };

    // ---------------------------------------------------- 搜相似 / 换源替换当前曲目
    // 判定匹配错了（版本不对、翻唱、音源太差、歌词对不上）：按当前歌名/歌手搜其他
    // 平台与版本，挑一条替换队列里当前这首并立刻播放。
    let sim_open = RwSignal::new(false);
    let sim_q = RwSignal::new(String::new());
    let sim_items = RwSignal::new(Vec::<OnlineItem>::new());
    let sim_loading = RwSignal::new(false);
    let sim_err = RwSignal::new(String::new());
    let sim_done = RwSignal::new(false);
    // 试听/替换触发换歌时置真，让下面的「换歌 Effect」跳过清空重搜（下次真换歌再恢复跟随）。
    let sim_suppress = RwSignal::new(false);
    // 上次同步到搜索框的曲目 id：只有当前曲目真的换了才覆盖输入框，手动输入不被抢。
    let sim_last_id = RwSignal::new(String::new());
    // 搜索请求代次：换歌/重新搜索后，迟到的旧响应一律丢弃。
    let sim_gen = RwSignal::new(0u32);
    // 分页：1 基；搜索成功 / 换歌 / 打开弹窗时回到第 1 页。
    let sim_page = RwSignal::new(1usize);
    // 解析失败自动弹窗时显示的提示文案；手动打开弹窗 / 换歌时清空。
    let sim_banner = RwSignal::new(String::new());
    // 已自动提示过解析失败的 track_id：同一首只自动弹一次，换歌时重置。
    let sim_err_shown = RwSignal::new(String::new());

    let sim_total = move || sim_total_pages(sim_items.get().len());
    let sim_cur_page = move || sim_page.get().clamp(1, sim_total());
    let sim_page_items = move || {
        let all = sim_items.get();
        let total = sim_total_pages(all.len());
        let page = sim_page.get().clamp(1, total);
        all.into_iter()
            .skip((page - 1) * SIM_PAGE_SIZE)
            .take(SIM_PAGE_SIZE)
            .collect::<Vec<_>>()
    };
    let sim_pg_info = move || {
        format!(
            "第 {} / {} 页 · 共 {} 条",
            sim_cur_page(),
            sim_total(),
            sim_items.get().len()
        )
    };
    let sim_page_nums = move || sim_page_window(sim_cur_page(), sim_total());
    let sim_status_err = move || !sim_err.get().trim().is_empty();
    let sim_status_msg = move || {
        let err = sim_err.get();
        if !err.trim().is_empty() {
            return err;
        }
        if sim_loading.get() && sim_items.get().is_empty() {
            return "正在各平台搜索…".to_string();
        }
        if sim_done.get() && sim_items.get().is_empty() {
            return "没有搜到同名歌曲，换个关键词试试。".to_string();
        }
        String::new()
    };

    let run_sim = move || {
        let q = sim_q.get_untracked().trim().to_string();
        if q.is_empty() {
            sim_err.set("先输入歌名或歌手".to_string());
            return;
        }
        let gen = sim_gen.get_untracked().wrapping_add(1);
        sim_gen.set(gen);
        sim_loading.set(true);
        sim_err.set(String::new());
        sim_done.set(false);
        leptos::task::spawn_local(async move {
            let res = crate::api::online_search(&q, "", 30).await;
            if sim_gen.get_untracked() != gen {
                return;
            }
            match res {
                Ok(res) => {
                    sim_items.set(res.items);
                    sim_page.set(1);
                    sim_loading.set(false);
                    sim_done.set(true);
                }
                Err(e) => {
                    sim_loading.set(false);
                    sim_err.set(e);
                }
            }
        });
    };

    // 换歌后：搜索框跟随当前歌曲（歌名 歌手），清掉旧结果/错误；
    // 面板开着时自动按新歌名重搜。只有当前曲目 id 变化才覆盖，手动输入不受影响。
    Effect::new(move |_| {
        let _ = (s.queue.get(), s.qindex.get());
        let cur_t = s.current();
        // 面板里的试听/替换会切歌：不当作「用户换了歌」，保留面板与搜索结果。
        if sim_suppress.get_untracked() {
            sim_suppress.set(false);
            if let Some(t) = cur_t {
                if sim_last_id.get_untracked() != t.id {
                    sim_banner.set(String::new());
                    sim_err_shown.set(String::new());
                    sim_page.set(1);
                }
                sim_last_id.set(t.id);
            }
            return;
        }
        let Some(t) = cur_t else { return };
        let id = t.id.clone();
        if sim_last_id.get_untracked() == id {
            return;
        }
        sim_last_id.set(id);
        sim_banner.set(String::new());
        sim_err_shown.set(String::new());
        sim_page.set(1);
        let q = format!("{} {}", t.title.trim(), t.artist.trim());
        let q = q.trim().to_string();
        sim_q.set(q.clone());
        sim_items.set(Vec::new());
        sim_err.set(String::new());
        sim_done.set(false);
        sim_loading.set(false);
        sim_gen.set(sim_gen.get_untracked().wrapping_add(1));
        if sim_open.get_untracked() && !q.is_empty() {
            run_sim();
        }
    });

    // 当前在线曲目解析失败：自动打开搜相似弹窗，带入「歌名 歌手」重搜可替换版本。
    // 同一 track_id 只自动提示一次；手动打开 / 换歌会清掉提示与记录。
    Effect::new(move |_| {
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return };
        if !crate::util::is_online_track(&t) {
            return;
        }
        let Some(ni) = s.now_info.get() else { return };
        if ni.track_id != t.id || ni.pending {
            return;
        }
        let Some(err) = ni.error.as_deref() else { return };
        if sim_err_shown.get_untracked() == t.id {
            return;
        }
        let q = format!("{} {}", t.title.trim(), t.artist.trim());
        let q = q.trim().to_string();
        let short = short_sim_error(err);
        let short = if short.is_empty() {
            "未知错误".to_string()
        } else {
            short
        };
        sim_err_shown.set(t.id.clone());
        sim_banner.set(format!("没能解析到可播放的音源：{short}"));
        sim_q.set(q.clone());
        sim_open.set(true);
        sim_page.set(1);
        if !q.is_empty() {
            run_sim();
        }
    });

    let toggle_sim = move |_| {
        let opening = !sim_open.get_untracked();
        sim_open.set(opening);
        if !opening {
            return;
        }
        sim_banner.set(String::new());
        sim_page.set(1);
        if sim_q.get_untracked().trim().is_empty() {
            if let Some(t) = cur() {
                let q = format!("{} {}", t.title.trim(), t.artist.trim());
                sim_q.set(q.trim().to_string());
            }
        }
    };
    let replace_with = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            return;
        }
        // 替换前先记下原曲原始快照（不是已应用替换的 current()），
        // 按在线身份写入「原曲 → 替换版本」映射。
        let orig = s.current_raw();
        // 替换即换歌：关面板，避免换歌 Effect 在面板仍开着时白搜一次。
        sim_open.set(false);
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        if let Some(o) = orig.as_ref() {
            crate::util::swap_save_track(o, &t);
        }
        sim_suppress.set(true);
        if !s.replace_current(t.clone()) {
            s.play_list(vec![t], 0);
        }
        s.toast(format!(
            "已替换为 {} — {}（{}），下次播放原曲自动使用",
            it.name,
            it.singer,
            crate::source::label(&source)
        ));
    };

    // 试听一行候选：走主播放器（同一时刻只有一路音频）。当前正是该候选时切换
    // 暂停/继续；否则用它替换下方正在播放的曲目并立刻播放。
    let toggle_preview = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            s.toast("这条结果缺少音源信息，换一条试试");
            return;
        }
        if let Some(cur_t) = s.current() {
            if cur_t.online_source.trim() == source && cur_t.online_id.trim() == oid {
                crate::player::toggle(s);
                return;
            }
        }
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        sim_suppress.set(true);
        if !s.replace_current(t.clone()) {
            s.play_list(vec![t], 0);
        }
    };

    let seek = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        let d = s.dur.get_untracked();
        player::seek(s, d * v / 100.0);
    };
    let vol = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        s.set_volume(v / 100.0);
    };

    // ---------------------------------------------------------------- 歌词
    // 暂停时没有 timeupdate，高亮不会跟着 pos 走；这里显式跟随
    // 歌词/偏移/进度重算一次（`tick` 内部是 untracked 读取，不会成环）。
    Effect::new(move |_| {
        let _ = s.lyric_lines.get();
        let _ = s.lyric_offset.get();
        let _ = s.lyric_rate.get();
        let _ = s.pos.get();
        // 时长元数据晚到时，歌词时间轴缩放（0.8x/1.2x 变速版）要跟着重算。
        let _ = s.dur.get();
        lyrics::tick(s);
    });

    // 当前行滚到容器中部（抽屉那套 `el("ty-lyrics")` 在开关页里不存在，
    // 这里用自己的容器 NodeRef 做同样的几何计算）。
    let lines_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if s.lyric_idx.get() < 0 {
            return;
        }
        let Some(box_el) = lines_ref.get() else {
            return;
        };
        let Ok(Some(active)) = box_el.query_selector(".wb-m-now-line.on") else {
            return;
        };
        let Ok(el) = active.dyn_into::<web_sys::HtmlElement>() else {
            return;
        };
        let box_h = box_el.client_height() as f64;
        let target = (el.offset_top() as f64 - box_h / 2.0 + el.offset_height() as f64 / 2.0).max(0.0);
        box_el.set_scroll_top(target as i32);
    });

    let lines = move || {
        // 双语：翻译行按时间戳与主歌词对齐（同时间戳或最近 ±0.3s），无翻译不渲染。
        let trans = s.lyric_trans.get();
        s.lyric_lines
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (t, text))| {
                let idx = i as i32;
                let tr = lyrics::trans_at(&trans, t);
                view! {
                    <p
                        class="wb-m-now-line"
                        class:on=move || s.lyric_idx.get() == idx
                        class:next=move || s.lyric_idx.get() + 1 == idx
                        title="点击跳到这一句"
                        on:click=move |_| lyrics::seek_line(s, t)
                    >
                        <span class="wb-m-now-line-main">{text}</span>
                        {tr.map(|tr| view! { <span class="wb-m-now-line-trans">{tr}</span> })}
                    </p>
                }
            })
            .collect_view()
    };
    let plain = move || s.lyric_plain.get();
    // 有时间轴 → 双行歌词；只有纯文本 → 整段展示；两者都没有 → 明确的空态（不留空白）。
    let plain_show = move || s.lyric_lines.get().is_empty() && !s.lyric_plain.get().trim().is_empty();
    let no_lyric = move || s.lyric_lines.get().is_empty() && s.lyric_plain.get().trim().is_empty();

    let off_label = move || format!("偏移 {:+.1}s", s.lyric_offset.get());
    let off_aria = move || {
        format!(
            "歌词偏移 {:.1} 秒（正数表示歌词提前，负数表示歌词延后）",
            s.lyric_offset.get()
        )
    };
    let rate_label = move || format!("{:.2}x", s.lyric_rate.get());
    let rate_aria = move || {
        format!(
            "歌词速度 {:.2} 倍（1.00 为原速，数值越大歌词越快）",
            s.lyric_rate.get()
        )
    };

    view! {
        <div class="ty-page wb-m-now" class:playing=move || s.playing.get()>
            // 氛围背景：封面模糊放大 + 渐变遮罩（纯装饰，不参与交互）
            <div class="wb-m-now-bg" aria-hidden="true">
                <img
                    class="wb-m-now-bgimg"
                    src=cover
                    alt=""
                    class:hidden=move || !show_cover()
                />
            </div>
            <div class="wb-m-now-top">
                <button
                    class="ty-btn ghost wb-m-now-back"
                    title="返回（Esc）"
                    aria-label="返回"
                    on:click=move |_| leave()
                >
                    <Icon name="i-arrow-left" />
                    <span>"返回"</span>
                </button>
                <span class="wb-m-now-crumb">"正在播放"</span>
            </div>

            <Show
                when=has
                fallback=|| {
                    view! {
                        <div class="wb-m-now-empty">
                            <div class="empty small">"还没有在播放的歌曲"</div>
                            <p class="hint">"到曲库里挑一首，或在上面的搜索框里找点新东西。"</p>
                        </div>
                    }
                }
            >
                <div class="wb-m-now-body">
                    <section class="wb-m-now-left">
                        <div class="wb-m-now-cover">
                            <div
                                class="pl-cover-ph"
                                class:hidden=move || show_cover()
                                aria-hidden="true"
                            >
                                <span>"♪"</span>
                            </div>
                            <img
                                node_ref=cover_img
                                src=cover
                                alt=""
                                class:hidden=move || !show_cover()
                            />
                        </div>

                        <div class="wb-m-now-meta">
                            <h1 class="wb-m-now-title" title=title>
                                {title}
                            </h1>
                            <p class="wb-m-now-sub" title=sub>
                                {sub}
                            </p>
                        </div>
                        // 当前曲目用了替换版本：说明是从哪首原曲替换来的，并可一键恢复原曲
                        <Show when=move || swap_info().is_some() fallback=|| ()>
                            <div class="wb-m-now-swap" role="status">
                                <span class="wb-m-now-swap-text" title=swap_text>
                                    {swap_text}
                                </span>
                                <button
                                    class="btn ghost small wb-m-now-swap-restore"
                                    title="不再使用替换版本，恢复播放原曲"
                                    on:click=restore_original
                                >
                                    <span>"恢复原曲"</span>
                                </button>
                            </div>
                        </Show>

                        // 加载反馈：正在解析音源时显示计时 + 当前平台/曲名，不让人干等
                        <LoadingHint
                            active=Signal::derive(move || s.loading.get())
                            detail=Signal::derive(move || {
                                let _ = (s.queue.get(), s.qindex.get());
                                crate::components::play_info::loading_detail(s)
                            })
                        />
                        // 在线播放信息：平台 / LX 脚本与版本 / 音质 / 大小 / 链接形态 / 可下载
                        <NowInfoView />
                        <div class="wb-m-now-actions">
                            <button
                                class="btn ghost small"
                                title="当前这首匹配不对？搜同名的其他版本或其他音源，点一下替换当前曲目"
                                on:click=toggle_sim
                            >
                                <span class="ico"><Icon name="i-search" /></span>
                                <span>"搜相似歌曲"</span>
                            </button>
                        </div>
                        <Show when=is_online fallback=|| ()>
                            <div class="wb-m-now-actions">
                                <button
                                    class="btn ghost small"
                                    title="复制可播放链接"
                                    on:click=move |_| copy_current_link(s)
                                >
                                    <span class="ico"><Icon name="i-share" /></span>
                                    <span>"复制链接"</span>
                                </button>
                                <button
                                    class="btn ghost small"
                                    title=move || if dl_blocked() { "解析中或该歌曲不可下载" } else { "加入下载队列" }
                                    disabled=move || dl_blocked()
                                    on:click=move |_| {
                                        if let Some(t) = s.current() {
                                            if !crate::util::is_online_track(&t) {
                                                return;
                                            }
                                            let it = track_as_online_item(&t);
                                            let st = s.settings.get_untracked();
                                            let f = st.prefer_format;
                                            let q = st.preview_quality;
                                            crate::logic::online::download(s, &it, &f, &q);
                                        }
                                    }
                                >
                                    <span class="ico"><Icon name="i-download" /></span>
                                    <span>"下载"</span>
                                </button>
                            </div>
                        </Show>

                    </section>

                    <section class="wb-m-now-lyr" aria-label="歌词">
                        <div class="wb-m-now-lyr-head">
                            <h2>"歌词"</h2>
                            <p class="hint">"点某一句直接跳到那里；时间轴不准时用下面的偏移微调。"</p>
                            <LyricSearchButton track_id=Signal::derive(move || s.lyric_for.get()) />
                        </div>
                        <div
                            class="wb-m-now-lines"
                            class:hidden=move || s.lyric_lines.get().is_empty()
                            node_ref=lines_ref
                        >
                            {lines}
                        </div>
                        <div class="wb-m-now-plain" class:hidden=move || !plain_show()>
                            {plain}
                        </div>
                        <div class="empty small wb-m-now-nolyr" class:hidden=move || !no_lyric()>
                            "这首歌没有歌词"
                        </div>
                        <footer class="wb-m-now-lxfoot">
                            <div class="wb-m-now-lxrow">
                                <span class="wb-m-now-offset-label" aria-hidden="true">
                                    "歌词偏移"
                                </span>
                                <div class="wb-m-now-offset-ctl">
                                    <button
                                        class="btn ghost small"
                                        title="歌词延后 0.5 秒"
                                        aria-label="歌词延后 0.5 秒"
                                        on:click=move |_| lyrics::set_offset(s, -lyrics::OFFSET_STEP)
                                    >
                                        "−0.5s"
                                    </button>
                                    <button
                                        class="wb-m-now-off"
                                        title="点此把偏移归零"
                                        aria-label=off_aria
                                        on:click=move |_| lyrics::reset_offset(s)
                                    >
                                        {off_label}
                                    </button>
                                    <button
                                        class="btn ghost small"
                                        title="歌词提前 0.5 秒"
                                        aria-label="歌词提前 0.5 秒"
                                        on:click=move |_| lyrics::set_offset(s, lyrics::OFFSET_STEP)
                                    >
                                        "+0.5s"
                                    </button>
                                </div>
                            </div>
                            <div class="wb-m-now-lxrow">
                                <span class="wb-m-now-offset-label" aria-hidden="true">
                                    "歌词速度"
                                </span>
                                <div class="wb-m-now-offset-ctl wb-m-now-rate-ctl">
                                    <button
                                        class="btn ghost small"
                                        title="歌词变慢 0.01x"
                                        aria-label="歌词变慢 0.01 倍"
                                        on:click=move |_| lyrics::set_rate(s, -lyrics::RATE_STEP)
                                    >
                                        "慢"
                                    </button>
                                    <button
                                        class="wb-m-now-off"
                                        title="点此把歌词速度重置为 1.00x"
                                        aria-label=rate_aria
                                        on:click=move |_| lyrics::reset_rate(s)
                                    >
                                        {rate_label}
                                    </button>
                                    <button
                                        class="btn ghost small"
                                        title="歌词变快 0.01x"
                                        aria-label="歌词变快 0.01 倍"
                                        on:click=move |_| lyrics::set_rate(s, lyrics::RATE_STEP)
                                    >
                                        "快"
                                    </button>
                                </div>
                            </div>
                        </footer>
                    </section>

                    <div class="wb-m-now-ctl">
                        <div class="wb-m-now-seek">
                            <span class="t num">{move || fmt_dur(s.pos.get())}</span>
                            <input
                                class="range"
                                type="range"
                                min="0"
                                max="100"
                                step="0.1"
                                aria-label="播放进度"
                                prop:value=move || format!("{:.2}", pct())
                                style=move || format!("--fill:{:.4}", pct() / 100.0)
                                on:input=seek
                            />
                            <span class="t num">{move || fmt_dur(s.dur.get())}</span>
                        </div>

                        <div class="wb-m-now-btns">
                            <button
                                class="icon-btn"
                                title=move || s.mode.get().label()
                                aria-label=move || s.mode.get().label()
                                on:click=move |_| player::cycle_mode(s)
                            >
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::Loop>
                                    <Icon name="i-mode-loop" />
                                </span>
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::One>
                                    <Icon name="i-mode-one" />
                                </span>
                                <span
                                    class="ico"
                                    class:hidden=move || s.mode.get() != PlayMode::Shuffle
                                >
                                    <Icon name="i-mode-shuffle" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="上一首"
                                aria-label="上一首"
                                on:click=move |_| player::back(s)
                            >
                                <Icon name="i-prev" />
                            </button>
                            <button
                                class="wb-m-now-play"
                                title="播放/暂停"
                                aria-label="播放/暂停"
                                on:click=move |_| player::toggle(s)
                            >
                                <span class="ico" class:hidden=move || s.playing.get()>
                                    <Icon name="i-play" />
                                </span>
                                <span class="ico" class:hidden=move || !s.playing.get()>
                                    <Icon name="i-pause" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="下一首"
                                aria-label="下一首"
                                on:click=move |_| player::advance(s, false)
                            >
                                <Icon name="i-next" />
                            </button>
                            <div class="wb-m-now-vol">
                                <button
                                    class="icon-btn"
                                    title=move || if muted() { "取消静音" } else { "静音" }
                                    aria-label=move || if muted() { "取消静音" } else { "静音" }
                                    on:click=move |_| player::toggle_mute(s)
                                >
                                    <span class="ico" class:hidden=muted>
                                        <Icon name="i-volume" />
                                    </span>
                                    <span class="ico" class:hidden=move || !muted()>
                                        <Icon name="i-volume-off" />
                                    </span>
                                </button>
                                <input
                                    class="range"
                                    type="range"
                                    min="0"
                                    max="100"
                                    step="1"
                                    aria-label="音量"
                                    prop:value=move || format!("{:.0}", vol_pct())
                                    style=move || format!("--fill:{:.4}", vol_pct() / 100.0)
                                    on:input=vol
                                />
                            </div>
                        </div>
                    </div>

                    <Show when=move || sim_open.get()>
                        <div
                            class="wb-ls-mask"
                            role="presentation"
                            on:click=move |_| sim_open.set(false)
                        >
                            <div
                                class="wb-ls-panel"
                                role="dialog"
                                aria-modal="true"
                                aria-label="搜索相似歌曲"
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="wb-ls-head">
                                    <strong class="wb-ls-title">"搜索相似歌曲"</strong>
                                    <button
                                        type="button"
                                        class="wb-ls-close"
                                        aria-label="关闭"
                                        on:click=move |_| sim_open.set(false)
                                    >
                                        "×"
                                    </button>
                                </div>
                                <Show when=move || !sim_banner.get().trim().is_empty()>
                                    <p class="wb-ls-status err" role="alert">
                                        {move || sim_banner.get()}
                                    </p>
                                </Show>
                                <div class="wb-ls-form">
                                    <input
                                        class="wb-ls-input"
                                        type="search"
                                        aria-label="歌曲搜索关键词"
                                        placeholder="歌名 歌手"
                                        prop:value=sim_q
                                        on:input=move |ev| sim_q.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Enter" {
                                                run_sim();
                                            }
                                        }
                                    />
                                    <button
                                        type="button"
                                        class="btn primary wb-ls-go"
                                        disabled=move || sim_loading.get()
                                        on:click=move |_| run_sim()
                                    >
                                        {move || if sim_loading.get() { "搜索中…" } else { "搜索" }}
                                    </button>
                                </div>
                                <p class="wb-ls-status" class:err=move || sim_status_err()>
                                    {move || sim_status_msg()}
                                </p>
                                <div class="wb-ls-list">
                                    <For
                                        each=move || sim_page_items()
                                        key=|it: &OnlineItem| sim_key(it)
                                        let:item
                                    >
                                        {
                                            let row_key = sim_key(&item);
                                            let row_key_on = row_key.clone();
                                            let row_key_btn = row_key.clone();
                                            let row_key_txt = row_key;
                                            view! {
                                                <div
                                                    class="wb-m-sim-row"
                                                    class:on=move || cur_sim_key() == row_key_on
                                                >
                                                    <div class="wb-m-sim-main">
                                                        <span class="wb-m-sim-name">
                                                            {item.name.clone()}
                                                        </span>
                                                        <span class="wb-m-sim-sub">
                                                            {format!("{} · {}", item.singer, item.album)}
                                                        </span>
                                                    </div>
                                                    <span class="wb-m-sim-src">
                                                        {crate::source::label(&item.source)}
                                                    </span>
                                                    <span class="wb-m-sim-q">{item.quality.clone()}</span>
                                                    <button
                                                        class="btn ghost small wb-m-sim-try"
                                                        class:on=move || cur_sim_key() == row_key_btn
                                                        title="用主播放器播放这条候选（替换当前正在播放的曲目）"
                                                        on:click={
                                                            let it = item.clone();
                                                            move |_| toggle_preview(it.clone())
                                                        }
                                                    >
                                                        {move || {
                                                            if cur_sim_key() == row_key_txt {
                                                                "暂停"
                                                            } else {
                                                                "试听"
                                                            }
                                                        }}
                                                    </button>
                                                    <button
                                                        class="btn small"
                                                        on:click={
                                                            let it = item.clone();
                                                            move |_| replace_with(it.clone())
                                                        }
                                                    >
                                                        "替换"
                                                    </button>
                                                </div>
                                            }
                                        }
                                    </For>
                                </div>
                                <Show when=move || !sim_items.get().is_empty()>
                                    <nav class="wb-sim-pager" aria-label="搜索结果分页">
                                        <span class="wb-sim-pg-info">
                                            {move || sim_pg_info()}
                                        </span>
                                        <div class="wb-sim-pg-btns">
                                            <button
                                                type="button"
                                                class="wb-sim-pg-btn"
                                                disabled=move || sim_cur_page() <= 1
                                                on:click=move |_| {
                                                    sim_page.update(|p| {
                                                        *p = p.saturating_sub(1).max(1);
                                                    });
                                                }
                                            >
                                                "上一页"
                                            </button>
                                            <For
                                                each=move || sim_page_nums()
                                                key=|p: &usize| *p
                                                let:page
                                            >
                                                <button
                                                    type="button"
                                                    class="wb-sim-pg-btn"
                                                    class:on=move || sim_cur_page() == page
                                                    aria-current=move || {
                                                        if sim_cur_page() == page {
                                                            "page"
                                                        } else {
                                                            "false"
                                                        }
                                                    }
                                                    on:click=move |_| sim_page.set(page)
                                                >
                                                    {page}
                                                </button>
                                            </For>
                                            <button
                                                type="button"
                                                class="wb-sim-pg-btn"
                                                disabled=move || sim_cur_page() >= sim_total()
                                                on:click=move |_| {
                                                    let total =
                                                        sim_total_pages(sim_items.get_untracked().len());
                                                    sim_page.update(|p| {
                                                        *p = (*p + 1).min(total);
                                                    });
                                                }
                                            >
                                                "下一页"
                                            </button>
                                        </div>
                                    </nav>
                                </Show>
                            </div>
                        </div>
                    </Show>
                </div>
            </Show>
        </div>
    }
}
