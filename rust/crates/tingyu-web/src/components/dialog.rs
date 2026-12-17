use leptos::prelude::*;

use crate::api;
use crate::state::store;

/// 通用确认框 + 输入框 + 歌单选择器（全部走 store 里的信号）
#[component]
pub fn DialogHost() -> impl IntoView {
    let s = store();
    let buf = RwSignal::new(String::new());
    let pls = RwSignal::new(Vec::<api::Playlist>::new());
    let pl_loading = RwSignal::new(false);

    Effect::new(move |_| {
        if let Some(p) = s.prompt.get() {
            buf.set(p.value);
        }
    });

    // 打开歌单选择器时拉一次列表
    Effect::new(move |_| {
        if (s.pl_pick.get().is_some() || s.pl_pick_online.get().is_some())
            && pls.get_untracked().is_empty()
            && !pl_loading.get_untracked()
        {
            pl_loading.set(true);
            leptos::task::spawn_local(async move {
                if let Ok(r) = api::get_json::<api::List<api::Playlist>>("/api/playlists").await {
                    pls.set(r.items);
                }
                pl_loading.set(false);
            });
        }
    });

    let add_to = move |pid: String| {
        // 在线曲目：走 online playlist import（服务端登记虚拟 Track 再进歌单）
        if let Some(items) = s.pl_pick_online.get_untracked() {
            s.pl_pick_online.set(None);
            s.pl_pick.set(None);
            let me = s;
            leptos::task::spawn_local(async move {
                match api::online_add_to_playlist(&pid, "", "", &items).await {
                    Ok(_) => {
                        me.toast("已加入歌单");
                        me.reload.update(|n| *n += 1);
                    }
                    Err(e) => me.toast(e),
                }
            });
            return;
        }
        let Some(ids) = s.pl_pick.get_untracked() else { return };
        s.pl_pick.set(None);
        let body = serde_json::json!({ "track_ids": ids }).to_string();
        let me = s;
        leptos::task::spawn_local(async move {
            let path = format!("/api/playlist/{}/tracks", crate::util::enc(&pid));
            match api::post_json::<serde_json::Value>(&path, &body).await {
                Ok(_) => {
                    me.toast("已加入歌单");
                    me.reload.update(|n| *n += 1);
                }
                Err(e) => me.toast(e),
            }
        });
    };

    let do_confirm = move || {
        if let Some(c) = s.confirm.get_untracked() {
            s.confirm.set(None);
            (c.on_ok)();
        }
    };
    let do_prompt = move || {
        if let Some(p) = s.prompt.get_untracked() {
            let v = buf.get_untracked();
            s.prompt.set(None);
            (p.on_ok)(v);
        }
    };

    view! {
        // ---- 确认框
        <div class="modal" class:hidden=move || s.confirm.get().is_none() role="dialog" aria-modal="true">
            <div class="modal-card">
                <div class="modal-head">
                    <b>{move || s.confirm.get().map(|c| c.title).unwrap_or_default()}</b>
                    <button class="icon-btn" type="button" title="关闭" on:click=move |_| s.confirm.set(None)>
                        <crate::components::icons::Icon name="i-close" />
                    </button>
                </div>
                <div class="modal-body wb-m-dlg-body">
                    <p class="wb-m-dlg-msg">
                        {move || s.confirm.get().map(|c| c.body).unwrap_or_default()}
                    </p>
                </div>
                <div class="modal-foot" style="justify-content:flex-end">
                    <button class="btn ghost" type="button" on:click=move |_| s.confirm.set(None)>"取消"</button>
                    <button
                        class="btn primary"
                        class:danger=move || s.confirm.get().map(|c| c.danger).unwrap_or(false)
                        type="button"
                        on:click=move |_| do_confirm()
                    >
                        {move || s.confirm.get().map(|c| c.ok).unwrap_or_else(|| "确定".into())}
                    </button>
                </div>
            </div>
        </div>

        // ---- 输入框
        <div class="modal" class:hidden=move || s.prompt.get().is_none() role="dialog" aria-modal="true">
            <div class="modal-card">
                <div class="modal-head">
                    <b>{move || s.prompt.get().map(|p| p.title).unwrap_or_default()}</b>
                    <button class="icon-btn" type="button" title="关闭" on:click=move |_| s.prompt.set(None)>
                        <crate::components::icons::Icon name="i-close" />
                    </button>
                </div>
                <div class="modal-body wb-m-dlg-body">
                    <p class="hint">{move || s.prompt.get().map(|p| p.body).unwrap_or_default()}</p>
                    <input
                        class="wb-m-dlg-input"
                        prop:value=move || buf.get()
                        placeholder=move || s.prompt.get().map(|p| p.placeholder).unwrap_or_default()
                        on:input=move |ev| buf.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" { do_prompt(); }
                        }
                    />
                </div>
                <div class="modal-foot" style="justify-content:flex-end">
                    <button class="btn ghost" type="button" on:click=move |_| s.prompt.set(None)>"取消"</button>
                    <button class="btn primary" type="button" on:click=move |_| do_prompt()>
                        {move || s.prompt.get().map(|p| p.ok).unwrap_or_else(|| "确定".into())}
                    </button>
                </div>
            </div>
        </div>

        // ---- 歌单选择器
        <div
            class="modal"
            class:hidden=move || s.pl_pick.get().is_none() && s.pl_pick_online.get().is_none()
            role="dialog"
            aria-modal="true"
        >
            <div class="modal-card">
                <div class="modal-head">
                    <b>"加入歌单"</b>
                    <button
                        class="icon-btn"
                        type="button"
                        title="关闭"
                        on:click=move |_| {
                            s.pl_pick.set(None);
                            s.pl_pick_online.set(None);
                        }
                    >
                        <crate::components::icons::Icon name="i-close" />
                    </button>
                </div>
                <div class="modal-body wb-m-dlg-body wb-m-pl-body">
                    <div class="pl-head wb-m-pl-head" class:hidden=move || !pl_loading.get()>
                        <span class="wait">"载入中…"</span>
                    </div>
                    <div class="pl-head wb-m-pl-head" class:hidden=move || !pls.get().is_empty() || pl_loading.get()>
                        <span class="hint">"还没有歌单，先到侧栏新建一个。"</span>
                    </div>
                    <div class="pl-head wb-m-pl-head">
                        <button
                            class="btn primary small"
                            type="button"
                            on:click=move |_| {
                                // 在线曲目：新歌单名 = 提示输入，服务端 import 时新建
                                if let Some(items) = s.pl_pick_online.get_untracked() {
                                    s.pl_pick_online.set(None);
                                    s.pl_pick.set(None);
                                    let me = s;
                                    me.prompt("新建歌单", "给这个歌单起个名字", "", "歌单名", "创建", move |name| {
                                        let name = name.trim().to_string();
                                        if name.is_empty() { return; }
                                        let items = items.clone();
                                        leptos::task::spawn_local(async move {
                                            match api::online_add_to_playlist("", &name, "", &items).await {
                                                Ok(_) => { me.toast("歌单已创建并加入"); me.reload.update(|n| *n += 1); }
                                                Err(e) => me.toast(e),
                                            }
                                        });
                                    });
                                    return;
                                }
                                let ids = s.pl_pick.get_untracked().unwrap_or_default();
                                s.pl_pick.set(None);
                                let me = s;
                                me.prompt("新建歌单", "给这个歌单起个名字", "", "歌单名", "创建", move |name| {
                                    let name = name.trim().to_string();
                                    if name.is_empty() { return; }
                                    let ids = ids.clone();
                                    leptos::task::spawn_local(async move {
                                        let body = serde_json::json!({ "name": name, "track_ids": ids }).to_string();
                                        match api::post_json::<api::Playlist>("/api/playlists", &body).await {
                                            Ok(_) => { me.toast("歌单已创建"); me.reload.update(|n| *n += 1); }
                                            Err(e) => me.toast(e),
                                        }
                                    });
                                });
                            }
                        >
                            "新建歌单并加入"
                        </button>
                    </div>
                    <div class="co-list wb-m-pl-list">
                        <For
                            each=move || pls.get()
                            key=|p| p.id.clone()
                            let:p
                        >
                            {
                                let pid = p.id.clone();
                                let name = p.name.clone();
                                let n = p.count();
                                view! {
                                    <button
                                        class="co-row wb-m-pl-row"
                                        type="button"
                                        on:click=move |_| add_to(pid.clone())
                                    >
                                        <span class="co-name wb-m-pl-name">{name}</span>
                                        <span class="co-mv wb-m-pl-mv">{format!("{n} 首")}</span>
                                    </button>
                                }
                            }
                        </For>
                    </div>
                </div>
            </div>
        </div>
    }
}
