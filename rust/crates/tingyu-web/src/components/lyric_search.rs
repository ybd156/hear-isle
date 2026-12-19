//! 歌词搜索 / 换歌词面板（正在播放页歌词区头部挂载）。
//!
//! 流程：点「搜歌词」→ 输入框默认填当前「歌名 歌手」→ 搜在线候选歌曲 →
//! 每条「查看歌词」取该版本 LRC 并预览前 6 行 → 「用这个歌词」替换当前曲目歌词。
//! 替换只对当前曲目生效（`lyrics::apply_online_lyric` 校验 `track_id`），
//! 换歌后 `lyrics::load` 会把手动覆盖清掉、回到默认歌词。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, OnlineItem};
use crate::components::icons::Icon;
use crate::lyrics;
use crate::state::{store, Store};
use gloo_timers::future::TimeoutFuture;

const PREVIEW_LINES: usize = 6;
/// 预览请求的前端兜底超时：比服务端取词总预算（12s）略长一点，正常情况下
/// 服务端的明确错误（超时 / 该版本没有歌词）会先到；这里只兜住「请求挂住
/// 不返回 / 网络半开」的情况，到点必须复位 `preview_busy`，不能一直停在
/// 「正在取歌词…」。
const PREVIEW_TIMEOUT_MS: u32 = 13_000;
/// 前端兜底超时提示。
const PREVIEW_TIMEOUT_MSG: &str = "取歌词超时，换一条试试";
/// 接口返回空歌词时的提示。
const PREVIEW_EMPTY_MSG: &str = "该版本没有歌词，换一条候选试试";

/// 歌词预览文本：有 `[mm:ss]` 时间轴按解析结果取前 6 行；纯文本按原始非空行取前 6 行。
fn preview_lines(raw: &str) -> Vec<String> {
    let parsed = lyrics::parse_lrc(raw);
    if !parsed.is_empty() {
        return parsed
            .into_iter()
            .take(PREVIEW_LINES)
            .map(|(_, t)| t)
            .collect();
    }
    raw.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .take(PREVIEW_LINES)
        .map(|l| l.to_string())
        .collect()
}

/// 搜索框默认词：当前歌名 + 歌手。
fn default_query(s: Store) -> String {
    let Some(t) = s.current() else {
        return String::new();
    };
    let title = t.title.trim();
    let artist = t.artist.trim();
    match (title.is_empty(), artist.is_empty()) {
        (false, false) => format!("{title} {artist}"),
        (false, true) => title.to_string(),
        (true, false) => artist.to_string(),
        _ => String::new(),
    }
}

/// 歌词区头部的「搜歌词」按钮 + 弹出面板。
/// 挂载示例（now.rs 的 `.wb-m-now-lyr-head` 内）：
/// `<LyricSearchButton track_id=Signal::derive(move || s.lyric_for.get()) />`
#[component]
pub fn LyricSearchButton(#[prop(into)] track_id: Signal<String>) -> impl IntoView {
    let s = store();

    let open = RwSignal::new(false);
    let q = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let msg = RwSignal::new(String::new());
    let msg_err = RwSignal::new(false);
    let items = RwSignal::new(Vec::<OnlineItem>::new());

    // 当前预览的候选（source:id）与预览内容
    let preview_key = RwSignal::new(String::new());
    let preview_for = RwSignal::new(String::new());
    let preview_busy = RwSignal::new(false);
    let pv_msg = RwSignal::new(String::new());
    let preview = RwSignal::new(Vec::<String>::new());
    let preview_raw = RwSignal::new(String::new());
    // 预览请求代号：每次发起 / 超时 / 换歌 / 重新搜索都 +1；晚到的响应发现
    // 代号变了就直接丢弃，避免把已经复位/切走的预览又写回界面。
    let preview_gen = RwSignal::new(0u32);

    // 换歌：收起面板并清空旧结果/预览，避免把上一首的候选套到新歌上。
    Effect::new(move |_| {
        let _ = track_id.get();
        preview_gen.update(|g| *g = g.wrapping_add(1));
        open.set(false);
        items.set(Vec::new());
        msg.set(String::new());
        msg_err.set(false);
        preview_key.set(String::new());
        preview_for.set(String::new());
        pv_msg.set(String::new());
        preview.set(Vec::new());
        preview_raw.set(String::new());
        preview_busy.set(false);
    });

    let do_search = move || {
        if busy.get_untracked() {
            return;
        }
        let kw = q.get_untracked().trim().to_string();
        if kw.is_empty() {
            msg.set("先输入歌名或歌手".to_string());
            msg_err.set(true);
            return;
        }
        let tid = track_id.get_untracked();
        busy.set(true);
        msg.set("搜索中…".to_string());
        msg_err.set(false);
        items.set(Vec::new());
        preview_gen.update(|g| *g = g.wrapping_add(1));
        preview_key.set(String::new());
        preview_for.set(String::new());
        pv_msg.set(String::new());
        preview.set(Vec::new());
        preview_raw.set(String::new());
        spawn_local(async move {
            match api::online_search(&kw, "", 20).await {
                Ok(r) => {
                    if track_id.get_untracked() != tid {
                        busy.set(false);
                        return;
                    }
                    let n = r.items.len();
                    items.set(r.items);
                    if n == 0 {
                        msg.set("没有搜到候选歌曲，换个关键词试试".to_string());
                        msg_err.set(true);
                    } else {
                        msg.set(format!("找到 {n} 条候选，点「查看歌词」预览前 {PREVIEW_LINES} 行"));
                    }
                }
                Err(e) => {
                    if track_id.get_untracked() == tid {
                        msg.set(format!("搜索失败：{e}"));
                        msg_err.set(true);
                    }
                }
            }
            busy.set(false);
        });
    };

    let toggle = move |_| {
        if open.get_untracked() {
            open.set(false);
            return;
        }
        q.set(default_query(s));
        msg.set(String::new());
        msg_err.set(false);
        items.set(Vec::new());
        preview_gen.update(|g| *g = g.wrapping_add(1));
        preview_key.set(String::new());
        preview_for.set(String::new());
        pv_msg.set(String::new());
        preview.set(Vec::new());
        preview_raw.set(String::new());
        preview_busy.set(false);
        open.set(true);
    };

    let use_click = move |_| {
        let raw = preview_raw.get_untracked();
        if raw.trim().is_empty() {
            return;
        }
        let tid = track_id.get_untracked();
        if lyrics::apply_online_lyric(s, &tid, &raw) {
            s.toast("已换成所选歌词");
        } else {
            s.toast("当前歌曲已切换，请重新搜索");
        }
        open.set(false);
    };

    view! {
        <div class="wb-ls-wrap">
            <button
                type="button"
                class="btn ghost small wb-ls-btn"
                title="搜索并更换当前歌曲的歌词"
                on:click=toggle
            >
                <Icon name="i-search" />
                <span>"搜歌词"</span>
            </button>
            <Show when=move || open.get()>
                <div class="wb-ls-mask" role="presentation" on:click=move |_| open.set(false)>
                    <div
                        class="wb-ls-panel"
                        role="dialog"
                        aria-modal="true"
                        aria-label="搜索歌词"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="wb-ls-head">
                            <strong class="wb-ls-title">"搜索歌词"</strong>
                            <button
                                type="button"
                                class="wb-ls-close"
                                aria-label="关闭"
                                on:click=move |_| open.set(false)
                            >
                                "×"
                            </button>
                        </div>
                        <div class="wb-ls-form">
                            <input
                                class="wb-ls-input"
                                type="search"
                                aria-label="歌词搜索关键词"
                                placeholder="歌名 / 歌手，如：游山恋 海伦"
                                prop:value=move || q.get()
                                on:input=move |ev| q.set(event_target_value(&ev))
                                on:keydown=move |ev| {
                                    if ev.key() == "Enter" {
                                        do_search();
                                    }
                                }
                            />
                            <button
                                type="button"
                                class="btn primary wb-ls-go"
                                disabled=move || busy.get()
                                on:click=move |_| do_search()
                            >
                                {move || if busy.get() { "搜索中…" } else { "搜索" }}
                            </button>
                        </div>
                        <p class="wb-ls-status" class:err=move || msg_err.get()>
                            {move || msg.get()}
                        </p>
                        <div class="wb-ls-list">
                            {move || {
                                items
                                    .get()
                                    .into_iter()
                                    .map(|it| {
                                        let key = format!("{}:{}", it.source, it.id);
                                        let key_on = key.clone();
                                        let key_view = key.clone();
                                        let it_view = it.clone();
                                        view! {
                                            <div
                                                class="wb-ls-item"
                                                class:on=move || preview_key.get() == key_on.clone()
                                            >
                                                <div class="wb-ls-item-main">
                                                    <span class="wb-ls-name">{it.name.clone()}</span>
                                                    <span class="wb-ls-sub">
                                                        <span class="wb-ls-singer">{it.singer.clone()}</span>
                                                        <span class="wb-ls-dot">"·"</span>
                                                        <span class="wb-ls-src">
                                                            {crate::source::label(&it.source)}
                                                        </span>
                                                    </span>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="btn ghost small wb-ls-view"
                                                    on:click=move |_| {
                                                        let it = it_view.clone();
                                                        let key = key_view.clone();
                                                        if preview_busy.get_untracked()
                                                            && preview_key.get_untracked() == key
                                                        {
                                                            return;
                                                        }
                                                        let tid = track_id.get_untracked();
                                                        let my = preview_gen
                                                            .get_untracked()
                                                            .wrapping_add(1);
                                                        preview_gen.set(my);
                                                        preview_key.set(key.clone());
                                                        preview_for.set(format!(
                                                            "{} - {}",
                                                            it.name, it.singer
                                                        ));
                                                        preview_busy.set(true);
                                                        pv_msg.set("正在取歌词…".to_string());
                                                        preview.set(Vec::new());
                                                        preview_raw.set(String::new());
                                                        let key_req = key.clone();
                                                        let tid_req = tid.clone();
                                                        spawn_local(async move {
                                                            let res = api::online_lyric(
                                                                    &it.source,
                                                                    &it.id,
                                                                    &it.name,
                                                                    &it.singer,
                                                                )
                                                                .await;
                                                            if preview_gen.get_untracked() != my
                                                                || preview_key.get_untracked()
                                                                    != key_req
                                                                || track_id.get_untracked() != tid_req
                                                            {
                                                                return;
                                                            }
                                                            // 本次预览已结束：代号 +1，使超时兜底任务作废。
                                                            preview_gen
                                                                .update(|g| {
                                                                    *g = g.wrapping_add(1)
                                                                });
                                                            preview_busy.set(false);
                                                            match res {
                                                                Ok(raw) if !raw.trim().is_empty() => {
                                                                    let lines = preview_lines(&raw);
                                                                    if lines.is_empty() {
                                                                        pv_msg
                                                                            .set(
                                                                                "这个版本没有可预览的歌词，换一条候选试试"
                                                                                    .to_string(),
                                                                            );
                                                                    } else {
                                                                        pv_msg.set(String::new());
                                                                        preview.set(lines);
                                                                        preview_raw.set(raw);
                                                                    }
                                                                }
                                                                Ok(_) => {
                                                                    pv_msg
                                                                        .set(
                                                                            PREVIEW_EMPTY_MSG
                                                                                .to_string(),
                                                                        );
                                                                }
                                                                Err(e) => {
                                                                    pv_msg
                                                                        .set(format!("取歌词失败：{e}"));
                                                                }
                                                            }
                                                        });
                                                        // 前端超时兜底：到点仍未返回就作废这次请求并复位状态。
                                                        spawn_local(async move {
                                                            TimeoutFuture::new(PREVIEW_TIMEOUT_MS)
                                                                .await;
                                                            if preview_gen.get_untracked() != my
                                                                || !preview_busy.get_untracked()
                                                                || track_id.get_untracked() != tid
                                                                || preview_key.get_untracked()
                                                                    != key
                                                            {
                                                                return;
                                                            }
                                                            preview_gen
                                                                .update(|g| {
                                                                    *g = g.wrapping_add(1)
                                                                });
                                                            preview_busy.set(false);
                                                            preview.set(Vec::new());
                                                            preview_raw.set(String::new());
                                                            pv_msg
                                                                .set(
                                                                    PREVIEW_TIMEOUT_MSG
                                                                        .to_string(),
                                                                );
                                                        });
                                                    }
                                                >
                                                    "查看歌词"
                                                </button>
                                            </div>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </div>
                        <Show when=move || !preview_for.get().is_empty()>
                            <div class="wb-ls-preview">
                                <div class="wb-ls-pv-head">
                                    <span class="wb-ls-pv-title">{move || preview_for.get()}</span>
                                    <span class="wb-ls-pv-tag">
                                        {format!("歌词预览（前 {PREVIEW_LINES} 行）")}
                                    </span>
                                </div>
                                <Show when=move || !pv_msg.get().is_empty()>
                                    <p class="wb-ls-pv-msg" class:err=move || !preview_busy.get()>
                                        {move || pv_msg.get()}
                                    </p>
                                </Show>
                                <div class="wb-ls-pv-lines">
                                    {move || {
                                        preview
                                            .get()
                                            .into_iter()
                                            .map(|l| view! { <p class="wb-ls-pv-line">{l}</p> })
                                            .collect_view()
                                    }}
                                </div>
                                <div class="wb-ls-pv-foot">
                                    <span class="wb-ls-pv-hint">
                                        "应用后替换当前歌曲歌词；换歌后自动恢复默认歌词"
                                    </span>
                                    <button
                                        type="button"
                                        class="btn primary wb-ls-use"
                                        disabled=move || preview_raw.get().trim().is_empty()
                                        on:click=use_click
                                    >
                                        "用这个歌词"
                                    </button>
                                </div>
                            </div>
                        </Show>
                    </div>
                </div>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_first_six_timed_lines() {
        let raw = "[ti:x]\n[00:01.00]一\n[00:02.00]二\n[00:03.00]三\n[00:04.00]四\n[00:05.00]五\n[00:06.00]六\n[00:07.00]七\n";
        assert_eq!(preview_lines(raw), vec!["一", "二", "三", "四", "五", "六"]);
    }

    #[test]
    fn previews_plain_text_without_timeline() {
        let raw = "第一行\n\n第二行\n第三行\n";
        assert_eq!(preview_lines(raw), vec!["第一行", "第二行", "第三行"]);
    }
}
