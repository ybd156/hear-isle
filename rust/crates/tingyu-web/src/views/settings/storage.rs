//! 设置 · 存储：曲库根、回收站、备份、缓存。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, BackupItem, CacheStats, RootItem, TrashItem};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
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
        // 根目录 / 回收站 / 备份 / 缓存互不依赖，并发请求（原来串行 4 次）。
        let bar = crate::logic::par::Barrier::new(4, move || loading.set(false));
        let b = bar.clone();
        spawn_local(async move {
            match api::roots().await {
                Ok(v) => roots.set(v.items),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::trash().await {
                Ok(v) => {
                    trash_total.set(v.total_txt);
                    trash.set(v.items);
                }
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::backup_list().await {
                Ok(v) => {
                    backup_dir.set(v.dir);
                    backups.set(v.items);
                }
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::cache_stats().await {
                Ok(v) => cache.set(Some(v)),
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

    // ---- 数据（导出 / 导入，t131 的服务端能力接到界面上）
    let io_busy = RwSignal::new(false);
    let io_mode = RwSignal::new("merge".to_string());
    let io_ack = RwSignal::new(false);
    let io_file = RwSignal::new(false);
    let io_last = RwSignal::new(String::new());
    let import_input = NodeRef::<leptos::html::Input>::new();

    let do_export = move |_| {
        if io_busy.get_untracked() {
            return;
        }
        io_busy.set(true);
        spawn_local(async move {
            match api::library_export_text().await {
                Ok(text) => {
                    let name = format!("tingyu-library-{}.json", crate::util::today_stamp());
                    crate::util::download_text_file(&name, &text);
                    crate::state::toast(&format!("已导出 {name}"));
                }
                Err(e) => crate::state::toast_err(&e),
            }
            io_busy.set(false);
        });
    };

    let do_import = move |_| {
        if io_busy.get_untracked() {
            return;
        }
        let Some(el) = import_input.get() else {
            crate::state::toast("请先选择要导入的 JSON 文件");
            return;
        };
        let mode = io_mode.get_untracked();
        let confirm = mode == "replace" && io_ack.get_untracked();
        io_busy.set(true);
        spawn_local(async move {
            match crate::util::read_input_file_text(&el).await {
                Ok(text) => match api::library_import(&text, &mode, confirm).await {
                    Ok(v) => {
                        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
                        let line = format!(
                            "新增 {} · 跳过 {} · 失败 {}",
                            n("added"),
                            n("skipped"),
                            n("failed")
                        );
                        io_last.set(line.clone());
                        crate::state::toast(&format!("导入完成：{line}"));
                        s.reload.update(|x| *x += 1);
                    }
                    Err(e) => crate::state::toast_err(&e),
                },
                Err(e) => crate::state::toast_err(&e),
            }
            io_busy.set(false);
        });
    };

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
                        <span class="dim">{crate::util::fmt_stamp(t.deleted_at)}</span>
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
                        <span class="dim">{crate::util::fmt_stamp(b.created_at)}</span>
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
                <p class="hint">
                    "添加目录后服务端会立即扫描该目录（进度看「关于 → 扫描状态」）。\
                     移除只删掉曲库记录，磁盘上的音频文件不动。"
                </p>
                <div class="ty-field">
                    <label for="st-storage-1">"添加目录"</label>
                    <input id="st-storage-1"
                        type="text"
                        placeholder="/music 或 /mnt/music"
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
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            s.confirm(
                                "强制重扫全部根目录",
                                "会丢弃现有扫描结果，把每个根目录从头再读一遍（按文件重新入库）。\
                                 音频文件不会被删除；收藏/歌单按歌曲 ID 关联，重扫后仍指向原歌曲。\
                                 曲库大时可能要几分钟，期间播放不受影响。",
                                "开始重扫",
                                true,
                                move || crate::logic::library::rescan(s, true),
                            );
                        }
                    >
                        <Icon name="i-sparkle" />
                        "强制重扫"
                    </button>
                </div>
            </section>

            <section class="ty-card">
                <h2>"歌曲库显示"</h2>
                <div class="ty-field">
                    <label for="st-charts-in-library">"歌曲库收录榜单曲目"</label>
                    <input id="st-charts-in-library"
                        type="checkbox"
                        prop:checked=move || s.settings.get().charts_in_library
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "chartsInLibrary",
                                serde_json::json!({ "chartsInLibrary": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "开启后，打开过的在线榜单曲目会出现在网页端歌曲库里；关闭后榜单照常展示和播放，只是不再写进歌曲库。飞牛音乐 App 的歌曲库由「设置 → 飞牛」中的对应开关单独控制。"
                    </p>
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
                                "彻底删除回收站内全部文件，不可恢复。删除后无法撤销，\
                                 也不会进系统的系统回收站。",
                                "清空",
                                true,
                                move || {
                                    spawn_local(async move {
                                        // 走 `/api/trash/empty`（all=true）：`trash_purge(0)` 在
                                        // 服务端会被兜成「只删 30 天前的」，刚删进来的条目不动，
                                        // 表现就是「点了没反应、列表还在」。
                                        match api::trash_empty().await {
                                            Ok(v) => {
                                                let n = v
                                                    .get("removed")
                                                    .and_then(|x| x.as_i64())
                                                    .unwrap_or(0);
                                                crate::state::toast(&format!(
                                                    "已清空回收站（{n} 项）"
                                                ));
                                                // 刷列表必须等接口回来：提前刷会读到删除前的快照
                                                s.reload.update(|n| *n += 1);
                                            }
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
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
                    <label for="st-storage-2">"清理上限（MB）"</label>
                    <input id="st-storage-2"
                        type="number"
                        min="0"
                        prop:value=move || max_mb.get()
                        on:input=move |ev| max_mb.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-storage-3">"最小文件年龄（分钟）"</label>
                    <input id="st-storage-3"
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

            <section class="ty-card">
                <h2>"数据"</h2>
                <p class="hint">
                    "导出为 JSON（歌曲元数据与歌单，不含账号和口令），可用于迁移或备份。\
                     导入支持 merge（按内容指纹去重合并）与 replace（整库覆盖，服务端会先自动备份）。"
                </p>
                <div class="ty-actions">
                    <button class="ty-btn" disabled=move || io_busy.get() on:click=do_export>
                        <Icon name="i-download" />
                        {move || if io_busy.get() { "处理中…" } else { "导出曲库" }}
                    </button>
                </div>
                <div class="ty-field">
                    <label for="st-storage-4">"导入 JSON 文件"</label>
                    <input id="st-storage-4"
                        type="file"
                        accept=".json,application/json"
                        node_ref=import_input
                        on:change=move |_| io_file.set(true)
                    />
                </div>
                <div class="ty-field">
                    <label>"导入方式"</label>
                    <div class="dl-opt">
                        <label>
                            <input
                                type="radio"
                                name="io_mode"
                                prop:checked=move || io_mode.get() == "merge"
                                on:change=move |_| io_mode.set("merge".to_string())
                            />
                            "合并 merge"
                        </label>
                        <label>
                            <input
                                type="radio"
                                name="io_mode"
                                prop:checked=move || io_mode.get() == "replace"
                                on:change=move |_| io_mode.set("replace".to_string())
                            />
                            "覆盖 replace"
                        </label>
                    </div>
                </div>
                <Show when=move || io_mode.get() == "replace">
                    <label class="ty-check">
                        <input
                            type="checkbox"
                            prop:checked=move || io_ack.get()
                            on:change=move |ev| io_ack.set(event_target_checked(&ev))
                        />
                        "我明白 replace 会先清空现有歌曲元数据（磁盘音频文件不受影响）"
                    </label>
                </Show>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        disabled=move || {
                            io_busy.get() || !io_file.get()
                                || (io_mode.get() == "replace" && !io_ack.get())
                        }
                        on:click=do_import
                    >
                        <Icon name="i-download" />
                        {move || if io_busy.get() { "导入中…" } else { "导入曲库" }}
                    </button>
                    <Show when=move || !io_last.get().is_empty()>
                        <span class="dim">{move || io_last.get()}</span>
                    </Show>
                </div>
            </section>
        </div>
    }
}
