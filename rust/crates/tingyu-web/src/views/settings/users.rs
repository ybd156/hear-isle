//! 设置 · 用户与分享。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ShareItem, UserItem};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn Users() -> impl IntoView {
    let s = store();
    let users = RwSignal::new(Vec::<UserItem>::new());
    let shares = RwSignal::new(Vec::<ShareItem>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let new_user = RwSignal::new(String::new());
    let new_pw = RwSignal::new(String::new());
    let new_admin = RwSignal::new(false);
    let share_kind = RwSignal::new("album".to_string());
    let share_id = RwSignal::new(String::new());
    let share_ttl = RwSignal::new("0".to_string());
    // 分享对象候选（按类型拉取：专辑 / 歌单 / 艺术家），代替手填目标 ID。
    let share_opts = RwSignal::new(Vec::<(String, String)>::new());
    let share_opts_err = RwSignal::new(String::new());
    let share_opts_busy = RwSignal::new(false);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let kind = share_kind.get();
        share_opts_busy.set(true);
        share_opts_err.set(String::new());
        spawn_local(async move {
            let res: Result<Vec<(String, String)>, String> = match kind.as_str() {
                "album" => api::albums("?limit=500").await.map(|l| {
                    l.items
                        .into_iter()
                        .map(|a| {
                            let label = if a.artist.trim().is_empty() {
                                a.name.clone()
                            } else {
                                format!("{} — {}", a.name, a.artist)
                            };
                            (a.id, label)
                        })
                        .collect()
                }),
                "playlist" => api::playlists().await.map(|l| {
                    l.items
                        .into_iter()
                        .map(|p| {
                            let label = format!("{}（{} 首）", p.name, p.count());
                            (p.id, label)
                        })
                        .collect()
                }),
                _ => api::artists().await.map(|l| {
                    l.items.into_iter().map(|a| (a.id, a.name)).collect()
                }),
            };
            match res {
                Ok(opts) => share_opts.set(opts),
                Err(e) => {
                    share_opts.set(Vec::new());
                    share_opts_err.set(e);
                }
            }
            share_opts_busy.set(false);
        });
    });

    let reload = move || {
        // 用户列表与分享列表互不依赖，并发请求。
        let bar = crate::logic::par::Barrier::new(2, move || loading.set(false));
        let b = bar.clone();
        spawn_local(async move {
            match api::users().await {
                Ok(v) => users.set(v.items),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::shares().await {
                Ok(v) => shares.set(v.items),
                Err(e) => err.set(e),
            }
            b.finish();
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
                let me = s.user.get().unwrap_or_default();
                let self_row = name == me;
                view! {
                    <div class="ty-row">
                        <span class="name">{name.clone()}</span>
                        <Show when=move || is_admin fallback=|| view! { <span class="tag">"普通"</span> }>
                            <span class="tag ok">"管理员"</span>
                        </Show>
                        <span class="dim">{crate::util::fmt_stamp(u.created_at)}</span>
                        <div class="ty-actions">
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

    let share_rows = move || {
        shares
            .get()
            .into_iter()
            .map(|it| {
                let token = it.token.clone();
                // 服务端只回 token/trackIds/playlistId/title/createdAt/expiresAt，
                // 其余展示字段在这里推出来（见 api.rs ShareItem 注释）。
                let is_pl = !it.playlist_id.is_empty();
                let kind = if !it.kind.is_empty() {
                    it.kind.clone()
                } else if is_pl {
                    "歌单".to_string()
                } else {
                    "曲目".to_string()
                };
                let subtitle = if !it.subtitle.is_empty() {
                    it.subtitle.clone()
                } else if is_pl {
                    format!("{} 首", it.track_ids.len())
                } else if it.track_ids.is_empty() {
                    String::new()
                } else {
                    format!("{} 个曲目 id", it.track_ids.len())
                };
                let title = if !it.title.is_empty() {
                    it.title.clone()
                } else if is_pl {
                    "未命名分享".to_string()
                } else {
                    "未命名分享".to_string()
                };
                let url = if !it.url.is_empty() {
                    it.url.clone()
                } else {
                    format!("{}/s/{}", crate::util::win().location().origin().unwrap_or_default(), it.token)
                };
                let exp = if it.expires_at <= 0 {
                    "永久".to_string()
                } else {
                    crate::util::fmt_stamp(it.expires_at)
                };
                view! {
                    <div class="ty-row">
                        <span class="tag">{kind}</span>
                        <span class="name">{title}</span>
                        <span class="dim">{subtitle}</span>
                        <span class="dim">{format!("{} 次", it.hits)}</span>
                        <span class="dim">{exp}</span>
                        <div class="ty-actions">
                            <button
                                class="icon-btn"
                                title="复制链接"
                                on:click=move |_| crate::util::copy_text(&url)
                            >
                                <Icon name="i-share" />
                            </button>
                            <button
                                class="icon-btn"
                                title="删除分享"
                                on:click=move |_| {
                                    let t = token.clone();
                                    spawn_local(async move {
                                        match api::share_delete(&t).await {
                                            Ok(_) => crate::state::toast("已删除"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                    s.reload.update(|n| *n += 1);
                                }
                            >
                                <Icon name="i-trash" />
                            </button>
                        </div>
                    </div>
                }
            })
            .collect_view()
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
                <div class="ty-sec-head">
                    <h2>"新建用户"</h2>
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
                    <label for="st-users-3">"设为管理员"</label>
                    <input id="st-users-3"
                        type="checkbox"
                        prop:checked=move || new_admin.get()
                        on:change=move |ev| new_admin.set(event_target_checked(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let n = new_user.get();
                            let p = new_pw.get();
                            let a = new_admin.get();
                            if n.trim().is_empty() || p.len() < 4 {
                                crate::state::toast_err("用户名不能为空，密码至少 4 位");
                                return;
                            }
                            spawn_local(async move {
                                match api::create_user(n.trim(), &p, a).await {
                                    Ok(_) => {
                                        crate::state::toast("用户已创建");
                                        new_user.set(String::new());
                                        new_pw.set(String::new());
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-plus" />
                        "创建"
                    </button>
                </div>
            </section>

            <section class="ty-card">
                <h2>"分享链接"</h2>
                <div class="ty-field">
                    <label for="st-users-4">"类型"</label>
                    <select id="st-users-4"
                        class="ty-select"
                        prop:value=move || share_kind.get()
                        on:change=move |ev| {
                            share_kind.set(event_target_value(&ev));
                            share_id.set(String::new());
                        }
                    >
                        <option value="album">"专辑"</option>
                        <option value="playlist">"歌单"</option>
                        <option value="artist">"艺术家"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-users-5">"分享对象"</label>
                    <select
                        id="st-users-5"
                        class="ty-select"
                        disabled=move || share_opts_busy.get()
                        on:change=move |ev| share_id.set(event_target_value(&ev))
                    >
                        <option value="" selected=move || share_id.get().is_empty()>
                            {move || if share_opts_busy.get() {
                                "正在读取列表…"
                            } else if share_opts.get().is_empty() {
                                "（没有可选对象）"
                            } else {
                                "请选择…"
                            }}
                        </option>
                        {move || {
                            let cur = share_id.get();
                            share_opts
                                .get()
                                .into_iter()
                                .map(|(v, l)| {
                                    let sel = cur == v;
                                    view! {
                                        <option value=v.clone() selected=sel>
                                            {l}
                                        </option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                    <Show when=move || !share_opts_err.get().is_empty() fallback=|| ()>
                        <p class="dim small">{move || format!("读取可选对象失败：{}", share_opts_err.get())}</p>
                    </Show>
                </div>
                <div class="ty-field">
                    <label for="st-users-6">"有效期（小时，0 = 永久）"</label>
                    <input id="st-users-6"
                        type="number"
                        min="0"
                        prop:value=move || share_ttl.get()
                        on:input=move |ev| share_ttl.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let kind = share_kind.get();
                            let id = share_id.get();
                            let ttl: i64 = share_ttl.get().parse().unwrap_or(0);
                            if id.trim().is_empty() {
                                crate::state::toast_err("请选择要分享的对象");
                                return;
                            }
                            spawn_local(async move {
                                match api::share_create(&kind, id.trim(), ttl).await {
                                    Ok(it) => {
                                        crate::util::copy_text(&it.url);
                                        crate::state::toast("已创建并复制链接");
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-share" />
                        "创建分享"
                    </button>
                </div>
                <Show
                    when=move || !shares.get().is_empty()
                    fallback=|| view! { <Empty text="还没有分享链接" /> }
                >
                    <div class="ty-list">{share_rows}</div>
                </Show>
            </section>
        </div>
    }
}
