//! 设置 · 用户。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, UserItem};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{ErrLine, Spinner};

/// 可分配的设置分组权限（与后端 `PERM_GROUPS` 一致）。
const PERM_OPTIONS: &[(&str, &str)] = &[
    ("general", "通用"),
    ("storage", "曲库与存储"),
    ("sources", "在线源"),
    ("fnos", "飞牛"),
    ("playback", "播放"),
    ("appearance", "界面"),
    ("network", "网络"),
];

#[component]
pub fn Users() -> impl IntoView {
    let s = store();
    let users = RwSignal::new(Vec::<UserItem>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let new_user = RwSignal::new(String::new());
    let new_pw = RwSignal::new(String::new());
    let new_admin = RwSignal::new(false);
    let new_perms = RwSignal::new(Vec::<String>::new());
    let create_open = RwSignal::new(false);
    let perm_user = RwSignal::new(Option::<String>::None);
    let perm_sel = RwSignal::new(Vec::<String>::new());

    let reload = move || {
        spawn_local(async move {
            match api::users().await {
                Ok(v) => users.set(v.items),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        reload();
    });

    let user_rows = move || {
        users
            .get()
            .into_iter()
            .map(|u| {
                let name = u.name.clone();
                let name_sv = StoredValue::new(u.name.clone());
                let is_admin = u.admin;
                let perms_txt = u
                    .perms
                    .iter()
                    .filter_map(|p| PERM_OPTIONS.iter().find(|(k, _)| *k == p).map(|(_, l)| *l))
                    .collect::<Vec<_>>()
                    .join("、");
                let perms_show = perms_txt.clone();
                let perms_text = perms_txt.clone();
                let perms_sv = StoredValue::new(u.perms.clone());
                let me = s.user.get().unwrap_or_default();
                let self_row = name == me;
                view! {
                    <div class="ty-row">
                        <span class="name">{name.clone()}</span>
                        <Show when=move || is_admin fallback=|| view! { <span class="tag">"普通"</span> }>
                            <span class="tag ok">"管理员"</span>
                        </Show>
                        <Show when=move || !perms_show.is_empty() fallback=|| ()>
                            <span class="tag wb-user-perms-tag">{perms_text.clone()}</span>
                        </Show>
                        <span class="dim">{crate::util::fmt_stamp(u.created_at)}</span>
                        <div class="ty-actions">
                            <button
                                class="icon-btn"
                                title="设置权限"
                                on:click=move |_| {
                                    let n = name_sv.get_value();
                                    let cur = perms_sv.get_value();
                                    perm_sel.set(cur);
                                    perm_user.set(Some(n));
                                }
                            >
                                <Icon name="i-lock" />
                            </button>
                            <button
                                class="icon-btn"
                                title="重置密码"
                                on:click=move |_| {
                                    let n = name_sv.get_value();
                                    s.prompt(
                                        "重置密码",
                                        &format!("为「{n}」设置新密码"),
                                        "",
                                        "新密码",
                                        "保存",
                                        move |v: String| {
                                            if v.len() < 4 {
                                                crate::state::toast_err("密码太短");
                                                return;
                                            }
                                            let n = n.clone();
                                            spawn_local(async move {
                                                match api::set_user_pw(&n, &v).await {
                                                    Ok(_) => crate::state::toast("密码已更新"),
                                                    Err(e) => crate::state::toast_err(&e),
                                                }
                                            });
                                        },
                                    );
                                }
                            >
                                <Icon name="i-settings" />
                            </button>
                            <button
                                class="icon-btn"
                                title="切换管理员"
                                on:click=move |_| {
                                    let n = name_sv.get_value();
                                    let v = !is_admin;
                                    spawn_local(async move {
                                        match api::set_user_admin(&n, v).await {
                                            Ok(_) => crate::state::toast("权限已更新"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                }
                            >
                                <Icon name="i-check" />
                            </button>
                            <Show when=move || !self_row fallback=|| ()>
                                <button
                                    class="icon-btn"
                                    title="删除用户"
                                    on:click=move |_| {
                                        let n = name_sv.get_value();
                                        s.confirm(
                                            "删除用户",
                                            &format!("确定删除用户「{n}」？"),
                                            "删除",
                                            true,
                                            move || {
                                                let n = n.clone();
                                                spawn_local(async move {
                                                    match api::delete_user(&n).await {
                                                        Ok(_) => crate::state::toast("已删除"),
                                                        Err(e) => crate::state::toast_err(&e),
                                                    }
                                                });
                                            },
                                        );
                                    }
                                >
                                    <Icon name="i-trash" />
                                </button>
                            </Show>
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    let toggle_perm = move |sel: RwSignal<Vec<String>>, key: &'static str, on: bool| {
        sel.update(|v| {
            if on {
                if !v.iter().any(|x| x == key) {
                    v.push(key.to_string());
                }
            } else {
                v.retain(|x| x != key);
            }
        });
    };

    view! {
        <div class="ty-settings">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-card">
                <h2>"用户"</h2>
                <div class="ty-list">{user_rows}</div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            new_user.set(String::new());
                            new_pw.set(String::new());
                            new_admin.set(false);
                            new_perms.set(Vec::new());
                            create_open.set(true);
                        }
                    >
                        <Icon name="i-plus" />
                        "新增用户"
                    </button>
                </div>
            </section>

            // 新增用户弹窗
            <Show when=move || create_open.get() fallback=|| ()>
                <div class="wb-user-mask" on:click=move |_| create_open.set(false)>
                    <div
                        class="wb-user-modal"
                        role="dialog"
                        aria-modal="true"
                        aria-label="新增用户"
                        on:click=move |ev| ev.stop_propagation()
                    >
                        <div class="wb-user-modal-head">
                            <h3>"新增用户"</h3>
                            <button class="icon-btn" title="关闭" on:click=move |_| create_open.set(false)>
                                <Icon name="i-close" />
                            </button>
                        </div>
                        <div class="ty-field">
                            <label for="st-users-1">"用户名"</label>
                            <input id="st-users-1"
                                type="text"
                                prop:value=move || new_user.get()
                                on:input=move |ev| new_user.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="ty-field">
                            <label for="st-users-2">"初始密码"</label>
                            <input id="st-users-2"
                                type="password"
                                prop:value=move || new_pw.get()
                                on:input=move |ev| new_pw.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="ty-field">
                            <label for="st-users-3">"设为管理员（拥有全部权限）"</label>
                            <input id="st-users-3"
                                type="checkbox"
                                prop:checked=move || new_admin.get()
                                on:change=move |ev| new_admin.set(event_target_checked(&ev))
                            />
                        </div>
                        <div class="wb-user-perm-title">"可管理的设置分组"</div>
                        <div class="wb-user-perm-grid">
                            {PERM_OPTIONS
                                .iter()
                                .map(|(key, label)| {
                                    let key = *key;
                                    let checked = move || new_perms.get().iter().any(|x| x == key);
                                    view! {
                                        <label class="wb-user-perm-item">
                                            <input
                                                type="checkbox"
                                                prop:checked=checked
                                                on:change=move |ev| toggle_perm(new_perms, key, event_target_checked(&ev))
                                            />
                                            <span>{*label}</span>
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </div>
                        <div class="ty-actions">
                            <button class="ty-btn" on:click=move |_| create_open.set(false)>
                                "取消"
                            </button>
                            <button
                                class="ty-btn"
                                on:click=move |_| {
                                    let n = new_user.get();
                                    let p = new_pw.get();
                                    let a = new_admin.get();
                                    let perms = new_perms.get();
                                    if n.trim().is_empty() || p.len() < 4 {
                                        crate::state::toast_err("用户名不能为空，密码至少 4 位");
                                        return;
                                    }
                                    create_open.set(false);
                                    spawn_local(async move {
                                        match api::create_user(n.trim(), &p, a, &perms).await {
                                            Ok(_) => crate::state::toast("用户已创建"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                    s.reload.update(|n| *n += 1);
                                }
                            >
                                "创建"
                            </button>
                        </div>
                    </div>
                </div>
            </Show>

            // 设置权限弹窗
            <Show when=move || perm_user.get().is_some() fallback=|| ()>
                <div class="wb-user-mask" on:click=move |_| perm_user.set(None)>
                    <div
                        class="wb-user-modal"
                        role="dialog"
                        aria-modal="true"
                        aria-label="设置权限"
                        on:click=move |ev| ev.stop_propagation()
                    >
                        <div class="wb-user-modal-head">
                            <h3>{move || format!("设置权限 · {}", perm_user.get().unwrap_or_default())}</h3>
                            <button class="icon-btn" title="关闭" on:click=move |_| perm_user.set(None)>
                                <Icon name="i-close" />
                            </button>
                        </div>
                        <div class="wb-user-perm-title">"可管理的设置分组"</div>
                        <div class="wb-user-perm-grid">
                            {PERM_OPTIONS
                                .iter()
                                .map(|(key, label)| {
                                    let key = *key;
                                    let checked = move || perm_sel.get().iter().any(|x| x == key);
                                    view! {
                                        <label class="wb-user-perm-item">
                                            <input
                                                type="checkbox"
                                                prop:checked=checked
                                                on:change=move |ev| toggle_perm(perm_sel, key, event_target_checked(&ev))
                                            />
                                            <span>{*label}</span>
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </div>
                        <div class="ty-actions">
                            <button class="ty-btn" on:click=move |_| perm_user.set(None)>
                                "取消"
                            </button>
                            <button
                                class="ty-btn"
                                on:click=move |_| {
                                    let Some(n) = perm_user.get() else {
                                        return;
                                    };
                                    let perms = perm_sel.get();
                                    perm_user.set(None);
                                    spawn_local(async move {
                                        match api::set_user_perms(&n, &perms).await {
                                            Ok(_) => crate::state::toast("权限已更新"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                    s.reload.update(|n| *n += 1);
                                }
                            >
                                "保存"
                            </button>
                        </div>
                    </div>
                </div>
            </Show>
        </div>
    }
}
