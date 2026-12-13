//! 设置 · 存储：曲库根、回收站、备份、缓存。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, BackupItem, CacheStats, RootItem, TrashItem};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn Storage() -> impl IntoView {
    let s = store();
    let roots = RwSignal::new(Vec::<RootItem>::new());
    let trash = RwSignal::new(Vec::<TrashItem>::new());
    let trash_total = RwSignal::new(String::new());
    let backups = RwSignal::new(Vec::<BackupItem>::new());
    let backup_dir = RwSignal::new(String::new());
    let cache = RwSignal::new(Option::<CacheStats>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let new_root = RwSignal::new(String::new());
    let max_mb = RwSignal::new("512".to_string());
    let min_age = RwSignal::new("60".to_string());

    let reload = move || {
        spawn_local(async move {
            match api::roots().await {
                Ok(v) => roots.set(v.items),
                Err(e) => err.set(e),
            }
            match api::trash().await {
                Ok(v) => {
                    trash_total.set(v.total_txt);
                    trash.set(v.items);
                }
                Err(e) => err.set(e),
            }
            match api::backup_list().await {
                Ok(v) => {
                    backup_dir.set(v.dir);
                    backups.set(v.items);
                }
                Err(e) => err.set(e),
            }
            match api::cache_stats().await {
                Ok(v) => cache.set(Some(v)),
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

    let root_rows = move || {
        roots
            .get()
            .into_iter()
            .map(|r| {
                let path = r.path.clone();
                let path_del = r.path.clone();
                let bad = !r.available;
                view! {
                    <div class="ty-row" class:bad=bad>
                        <Icon name="i-folder" />
                        <span class="name">{path.clone()}</span>
                        <span class="dim">{format!("{} 首", r.track_count)}</span>
                        <Show when=move || bad fallback=|| ()>
                            <span class="tag bad">"不可访问"</span>
                        </Show>
                        <div class="ty-actions">
                            <button
                                class="icon-btn"
                                title="浏览"
                                on:click=move |_| {
                                    crate::util::navigate(&format!(
                                        "#/folders?root={}",
                                        crate::util::enc(&path)
                                    ));
                                }
                            >
                                <Icon name="i-arrow-right" />
                            </button>
                            <button
                                class="icon-btn"
                                title="移除根目录"
                                on:click=move |_| {
                                    let p = path_del.clone();
                                    s.confirm(
                                        "移除曲库根",
                                        &format!("从曲库移除「{p}」？不会删除磁盘文件。"),
                                        "移除",
                                        true,
                                        move || {
                                            let p = p.clone();
                                            spawn_local(async move {
                                                match api::remove_root(&p).await {
                                                    Ok(_) => crate::state::toast("已移除"),
                                                    Err(e) => crate::state::toast_err(&e),
                                                }
                                            });
                                            s.reload.update(|n| *n += 1);
                                        },
                                    );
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

    let trash_rows = move || {
        trash
            .get()
            .into_iter()
            .map(|t| {
                let id = t.id.clone();
                view! {
                    <div class="ty-row">
                        <span class="name">{t.name.clone()}</span>
                        <span class="dim small">{t.original.clone()}</span>
                        <span class="dim">{t.size_txt.clone()}</span>
                        <span class="dim">{t.deleted_at.clone()}</span>
                        <div class="ty-actions">
                            <button
                                class="icon-btn"
                                title="恢复"
                                on:click=move |_| {
                                    let id = id.clone();
                                    spawn_local(async move {
                                        match api::trash_restore(&id).await {
                                            Ok(_) => crate::state::toast("已恢复"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                    s.reload.update(|n| *n += 1);
                                }
                            >
                                <Icon name="i-swap" />
                            </button>
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    let backup_rows = move || {
        backups
            .get()
            .into_iter()
            .map(|b| {
                view! {
                    <div class="ty-row">
                        <span class="name">{b.name.clone()}</span>
                        <span class="dim">{b.size_txt.clone()}</span>
                        <span class="dim">{b.mod_time.clone()}</span>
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
                <h2>"曲库根目录"</h2>
                <Show
                    when=move || !roots.get().is_empty()
                    fallback=|| view! { <Empty text="还没有添加曲库根目录" /> }
                >
                    <div class="ty-list">{root_rows}</div>
                </Show>
                <div class="ty-field">
                    <label>"添加目录"</label>
                    <input
                        type="text"
                        placeholder="/music 或 D:\\Music"
                        prop:value=move || new_root.get()
                        on:input=move |ev| new_root.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let p = new_root.get();
                            if p.trim().is_empty() {
                                return;
                            }
                            spawn_local(async move {
                                match api::add_root(p.trim()).await {
                                    Ok(_) => {
                                        crate::state::toast("已添加，正在扫描");
                                        new_root.set(String::new());
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-plus" />
                        "添加"
                    </button>
                    <button class="ty-btn ghost" on:click=move |_| crate::logic::library::rescan(s, true)>
                        <Icon name="i-sparkle" />
                        "强制重扫"
                    </button>
                </div>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"回收站"</h2>
                    <span class="dim">{move || trash_total.get()}</span>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            s.confirm(
                                "清空回收站",
                                "彻底删除回收站内全部文件，不可恢复。",
                                "清空",
                                true,
                                move || {
                                    spawn_local(async move {
                                        match api::trash_purge(0).await {
                                            Ok(_) => crate::state::toast("已清空"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                    s.reload.update(|n| *n += 1);
                                },
                            );
                        }
                    >
                        <Icon name="i-trash" />
                        "清空"
                    </button>
                </div>
                <Show
                    when=move || !trash.get().is_empty()
                    fallback=|| view! { <Empty text="回收站是空的" /> }
                >
                    <div class="ty-list">{trash_rows}</div>
                </Show>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"备份"</h2>
                    <span class="dim small">{move || backup_dir.get()}</span>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            spawn_local(async move {
                                match api::backup_run().await {
                                    Ok(_) => crate::state::toast("备份完成"),
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-download" />
                        "立即备份"
                    </button>
                </div>
                <Show
                    when=move || !backups.get().is_empty()
                    fallback=|| view! { <Empty text="还没有备份" /> }
                >
                    <div class="ty-list">{backup_rows}</div>
                </Show>
            </section>

            <section class="ty-card">
                <h2>"缓存"</h2>
                <div class="ty-row">
                    <span class="name">"封面缓存"</span>
                    <span class="dim">
                        {move || {
                            cache.get()
                                .map(|c| format!("{} 个文件 · {}", c.cover.files, c.cover.bytes_txt))
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
                <div class="ty-row">
                    <span class="name">"磁盘可用"</span>
                    <span class="dim">
                        {move || cache.get().map(|c| c.disk_free_txt).unwrap_or_default()}
                    </span>
                </div>
                <div class="ty-field">
                    <label>"清理上限（MB）"</label>
                    <input
                        type="number"
                        min="0"
                        prop:value=move || max_mb.get()
                        on:input=move |ev| max_mb.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label>"最小文件年龄（分钟）"</label>
                    <input
                        type="number"
                        min="0"
                        prop:value=move || min_age.get()
                        on:input=move |ev| min_age.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let mb: i64 = max_mb.get().parse().unwrap_or(512);
                            let age: i64 = min_age.get().parse().unwrap_or(60);
                            spawn_local(async move {
                                match api::cache_prune(mb, age).await {
                                    Ok(_) => crate::state::toast("清理完成"),
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-trash" />
                        "清理缓存"
                    </button>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            spawn_local(async move {
                                match api::cache_tee_clean(60).await {
                                    Ok(_) => crate::state::toast("已清理转码临时文件"),
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                        }
                    >
                        <Icon name="i-swap" />
                        "清理转码临时文件"
                    </button>
                </div>
            </section>
        </div>
    }
}
