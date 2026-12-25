//! 设置 · 分享。
//!
//! 独立于「用户」分组：列出已创建的分享链接，可新建分享并选择访问方式
//! （公开 / 仅分享者账号 / 链接密钥）。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ShareItem};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, Spinner};

/// 拼出可复制的分享链接：key 模式带 `?key=...`。
pub fn share_url(it: &ShareItem) -> String {
    let base = if !it.url.is_empty() {
        it.url.clone()
    } else {
        let origin = crate::util::win().location().origin().unwrap_or_default();
        format!("{origin}/s/{}", it.token)
    };
    if it.access == "key" && !it.access_key.is_empty() {
        let sep = if base.contains('?') { '&' } else { '?' };
        format!("{base}{sep}key={}", crate::util::enc(&it.access_key))
    } else {
        base
    }
}

fn access_label(access: &str) -> &'static str {
    match access {
        "account" => "仅分享者账号",
        "key" => "链接密钥",
        _ => "公开",
    }
}

#[component]
pub fn Shares() -> impl IntoView {
    let s = store();
    let shares = RwSignal::new(Vec::<ShareItem>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    let share_kind = RwSignal::new("album".to_string());
    let share_id = RwSignal::new(String::new());
    let share_title = RwSignal::new(String::new());
    let share_ttl = RwSignal::new("0".to_string());
    let share_access = RwSignal::new("public".to_string());
    let share_key = RwSignal::new(String::new());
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
        spawn_local(async move {
            match api::shares().await {
                Ok(v) => shares.set(v.items),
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

    let share_rows = move || {
        shares
            .get()
            .into_iter()
            .map(|it| {
                let token = it.token.clone();
                let is_pl = !it.playlist_id.is_empty();
                let kind = if !it.kind.is_empty() {
                    it.kind.clone()
                } else if is_pl {
                    "歌单".to_string()
                } else {
                    "歌曲".to_string()
                };
                let subtitle = if !it.subtitle.is_empty() {
                    it.subtitle.clone()
                } else if is_pl {
                    format!("{} 首", it.track_ids.len())
                } else if it.track_ids.is_empty() {
                    String::new()
                } else {
                    format!("{} 个歌曲 id", it.track_ids.len())
                };
                let title = if !it.title.is_empty() {
                    it.title.clone()
                } else {
                    "未命名分享".to_string()
                };
                let url = share_url(&it);
                let access = access_label(&it.access);
                let key_hint = if it.access == "key" {
                    format!("密钥：{}", it.access_key)
                } else {
                    String::new()
                };
                let key_show = key_hint.clone();
                let key_text = key_hint.clone();
                let exp = if it.expires_at <= 0 {
                    "永久".to_string()
                } else {
                    crate::util::fmt_stamp(it.expires_at)
                };
                view! {
                    <div class="ty-row wb-share-row">
                        <span class="tag">{kind}</span>
                        <span class="name">{title}</span>
                        <span class="dim">{subtitle}</span>
                        <span class="tag wb-share-access">{access}</span>
                        <Show when=move || !key_show.is_empty() fallback=|| ()>
                            <span class="dim wb-share-key">{key_text.clone()}</span>
                        </Show>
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
                <h2>"创建分享"</h2>
                <div class="ty-field">
                    <label for="st-shares-1">"类型"</label>
                    <select id="st-shares-1"
                        class="ty-select"
                        prop:value=move || share_kind.get()
                        on:change=move |ev| {
                            share_kind.set(event_target_value(&ev));
                            share_id.set(String::new());
                        }
                    >
                        <option value="album">"专辑"</option>
                        <option value="playlist">"歌单"</option>
                        <option value="artist">"歌手"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-shares-2">"分享对象"</label>
                    <select
                        id="st-shares-2"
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
                    <label for="st-shares-3">"名称（留空自动生成）"</label>
                    <input id="st-shares-3"
                        type="text"
                        placeholder="留空则用歌单/歌曲名"
                        prop:value=move || share_title.get()
                        on:input=move |ev| share_title.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-shares-4">"有效期（小时，0 = 永久）"</label>
                    <input id="st-shares-4"
                        type="number"
                        min="0"
                        prop:value=move || share_ttl.get()
                        on:input=move |ev| share_ttl.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-shares-5">"访问方式"</label>
                    <select id="st-shares-5"
                        class="ty-select"
                        prop:value=move || share_access.get()
                        on:change=move |ev| share_access.set(event_target_value(&ev))
                    >
                        <option value="public">"公开（任何人可访问）"</option>
                        <option value="account">"仅分享者账号（需登录）"</option>
                        <option value="key">"链接密钥（需带密钥）"</option>
                    </select>
                </div>
                <Show when=move || share_access.get() == "key" fallback=|| ()>
                    <div class="ty-field">
                        <label for="st-shares-6">"访问密钥（留空自动生成）"</label>
                        <input id="st-shares-6"
                            type="text"
                            placeholder="4-64 位，留空自动生成"
                            prop:value=move || share_key.get()
                            on:input=move |ev| share_key.set(event_target_value(&ev))
                        />
                    </div>
                </Show>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let kind = share_kind.get();
                            let id = share_id.get();
                            let title = share_title.get();
                            let ttl: i64 = share_ttl.get().parse().unwrap_or(0);
                            let access = share_access.get();
                            let key = share_key.get();
                            if id.trim().is_empty() {
                                crate::state::toast_err("请选择要分享的对象");
                                return;
                            }
                            if access == "key" && !key.trim().is_empty() && !(4..=64).contains(&key.trim().len()) {
                                crate::state::toast_err("访问密钥长度需为 4-64 位");
                                return;
                            }
                            spawn_local(async move {
                                match api::share_create(&kind, id.trim(), title.trim(), ttl, &access, key.trim()).await {
                                    Ok(it) => {
                                        crate::util::copy_text(&share_url(&it));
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
            </section>

            <section class="ty-card">
                <h2>"分享链接"</h2>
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
