use leptos::prelude::*;

use crate::api::Track;
use crate::components::icons::Icon;
use crate::state::{store, Store};
use crate::util::{enc, fmt_dur, track_cover};

/// 多选态控制（由曲库页注入；`None` = 这个列表不支持多选）。
///
/// 勾选框塞进「序号」格而不是新增表格列，避免表头/列宽/窄屏三处连锁改动。
#[derive(Clone, Copy)]
pub struct PickCtl {
    pub on: RwSignal<bool>,
    pub picked: RwSignal<std::collections::HashSet<String>>,
}


fn sub_line(t: &Track) -> String {
    let artist = if t.artist.is_empty() {
        t.album_artist.clone()
    } else {
        t.artist.clone()
    };
    let mut parts: Vec<String> = Vec::new();
    if !artist.is_empty() {
        parts.push(artist);
    }
    if !t.album.is_empty() {
        parts.push(t.album.clone());
    }
    if !t.format.is_empty() {
        parts.push(t.format.to_uppercase());
    }
    parts.join(" · ")
}

fn del_track(s: Store, t: Track) {
    s.confirm(
        "删除曲目",
        format!("确定删除《{}》？文件会按设置里的删除策略处理。", t.title),
        "删除",
        true,
        move || {
            let id = t.id.clone();
            leptos::task::spawn_local(async move {
                match crate::api::delete_track(&id, "trash").await {
                    Ok(_) => {
                        s.toast("已删除");
                        s.reload.update(|v| *v += 1);
                    }
                    Err(e) => s.toast(e),
                }
            });
        },
    );
}

#[component]
fn TrackRow(
    index: usize,
    track: Track,
    list: RwSignal<Vec<Track>>,
    #[prop(default = true)] show_album: bool,
    #[prop(default = true)] show_cover: bool,
    #[prop(default = false)] removable: bool,
    #[prop(default = false)] in_queue: bool,
    #[prop(into, default = String::new())] remove_label: String,
    #[prop(default = None)] pick: Option<PickCtl>,
) -> impl IntoView {
    let s = store();
    let id = track.id.clone();
    let id_row = id.clone();
    let id_fav = id.clone();
    let id_fav2a = id.clone();
    let id_fav2b = id.clone();
    let id_pick = id.clone();
    let id_sel = id.clone();
    // 下载入口：只有带在线身份（online_source/online_id）的曲目才有可下载的源；
    // 纯本地曲目本来就在磁盘上，给下载按钮只会误导。
    let dl = if track.online_source.is_empty() || track.online_id.is_empty() {
        None
    } else {
        Some((
            track.online_source.clone(),
            track.online_id.clone(),
            track.title.clone(),
            track.artist.clone(),
            track.album.clone(),
            track.duration,
        ))
    };
    let dl_sv = StoredValue::new(dl);
    let id_playing = id.clone();
    let cover = track_cover(&track);
    let cover_empty = cover.is_empty();
    let title = if track.title.is_empty() {
        track.path.clone()
    } else {
        track.title.clone()
    };
    let album = track.album.clone();
    let album_id = track.album_id.clone();
    let dur = fmt_dur(track.duration as f64);
    let sub = sub_line(&track);
    let t_for_del = StoredValue::new(track.clone());
    let label = if remove_label.is_empty() {
        if in_queue {
            "从队列移除".to_string()
        } else {
            "从歌单移除".to_string()
        }
    } else {
        remove_label
    };

    let playing = move || {
        let _ = s.queue.get(); // current() 是 untracked 快照，显式建立依赖
        s.qindex.get() >= 0
            && s.current()
                .map(|c| c.id == id_playing)
                .unwrap_or(false)
    };
    let faved = move || s.favs.get().contains(&id_fav);
    let faved_a = move || s.favs.get().contains(&id_fav2a);
    let faved_b = move || s.favs.get().contains(&id_fav2b);

    // 多选勾选按钮（仅曲库页注入 `pick` 时出现）。放在「序号」格里，
    // 不新增表格列 —— 表头 / 列宽 / 窄屏三处都不用连带动。
    let pick_cell: Option<AnyView> = pick.map(|p| {
        let id_a = id_sel.clone();
        let id_b = id_sel.clone();
        let id_c = id_sel.clone();
        let id_d = id_sel.clone();
        view! {
            <button
                class="icon-btn mini"
                class:hidden=move || !p.on.get()
                    type="button"
                    title="选择"
                    aria-label="选择"
                    aria-pressed=move || {
                        if p.picked.get().contains(&id_a) { "true" } else { "false" }
                    }
                    style="min-width:44px;min-height:44px"
                    on:click=move |_| {
                        let mut set = p.picked.get();
                        if !set.remove(&id_b) {
                            set.insert(id_b.clone());
                        }
                        p.picked.set(set);
                    }
                >
                    <span class="ico" class:hidden=move || !p.picked.get().contains(&id_c)>
                        <Icon name="i-check" />
                    </span>
                    <span class="ico" class:hidden=move || p.picked.get().contains(&id_d)>
                        <Icon name="i-album" />
                    </span>
            </button>
        }
        .into_any()
    });

    view! {
        <tr class="track-row" class:playing=playing data-row-id=id_row>
            <td class="idx">
                {pick_cell}
                <button
                    class="icon-btn mini"
                    type="button"
                    title="播放"
                    aria-label="播放"
                    on:click=move |_| {
                        let l = list.get_untracked();
                        s.play_list(l, index);
                    }
                >
                    {format!("{}", index + 1)}
                </button>
            </td>
            <td>
                <div class="tt tt-row">
                    <span class="row-cover" class:hidden=move || !show_cover || cover_empty>
                        <img src=cover.clone() alt="" loading="lazy" />
                    </span>
                    <span class="tt-txt">
                        {if album_id.is_empty() {
                            view! { <span class="tt-name">{title.clone()}</span> }.into_any()
                        } else {
                            view! {
                                <a class="link" href=format!("#/album/{}", enc(&album_id))>{title.clone()}</a>
                            }
                            .into_any()
                        }}
                        <small>{sub.clone()}</small>
                    </span>
                </div>
            </td>
            <td class="num" class:hidden=move || !show_album>
                <span class="hint">{album}</span>
            </td>
            <td class="num">{dur}</td>
            <td class="act">
                <button
                    class="icon-btn"
                    type="button"
                    title="收藏"
                    aria-pressed=move || if faved() { "true" } else { "false" }
                    on:click=move |_| s.toggle_fav(&id)
                >
                    <span class="ico" class:hidden=move || !faved_a()>
                        <Icon name="i-heart-fill" />
                    </span>
                    <span class="ico" class:hidden=faved_b>
                        <Icon name="i-heart" />
                    </span>
                </button>
                <button
                    class="icon-btn"
                    type="button"
                    title="加入歌单"
                    on:click=move |_| s.pl_pick.set(Some(vec![id_pick.clone()]))
                >
                    <Icon name="i-plus" />
                </button>
                <Show when=move || dl_sv.get_value().is_some() fallback=|| ()>
                    <button
                        class="icon-btn"
                        type="button"
                        title="下载"
                        aria-label="下载"
                        on:click=move |_| {
                            let Some((src, oid, name, singer, album, dur)) = dl_sv.get_value() else {
                                return;
                            };
                            leptos::task::spawn_local(async move {
                                match crate::api::download_retry(
                                    &src, &oid, &name, &singer, &album, dur,
                                )
                                .await
                                {
                                    Ok(_) => s.toast("已加入下载队列"),
                                    Err(e) => s.toast(e),
                                }
                            });
                        }
                    >
                        <Icon name="i-download" />
                    </button>
                </Show>
                <Show when=move || removable || s.admin.get()>
                    <button
                        class="icon-btn"
                        type="button"
                        title=label.clone()
                        on:click=move |_| {
                            if in_queue {
                                crate::player::remove_at(s, index);
                            } else if s.admin.get_untracked() {
                                del_track(s, t_for_del.get_value());
                            }
                        }
                    >
                        <Icon name="i-trash" />
                    </button>
                </Show>
            </td>
        </tr>
    }
}

#[component]
pub fn TrackTable(
    tracks: RwSignal<Vec<Track>>,
    #[prop(default = true)] show_album: bool,
    #[prop(default = true)] show_cover: bool,
    #[prop(default = false)] removable: bool,
    #[prop(default = false)] in_queue: bool,
    #[prop(into, default = String::new())] remove_label: String,
    #[prop(default = None)] pick: Option<PickCtl>,
) -> impl IntoView {
    let rows = move || {
        tracks
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                view! {
                    <TrackRow
                        index=i
                        track=t
                        list=tracks
                        show_album=show_album
                        show_cover=show_cover
                        removable=removable
                        in_queue=in_queue
                        remove_label=remove_label.clone()
                        pick=pick
                    />
                }
            })
            .collect_view()
    };

    view! {
        <div class="tracks-wrap">
            <table class="tracks">
                <thead>
                    <tr>
                        <th class="idx">"#"</th>
                        <th>"标题"</th>
                        <th class="num" class:hidden=move || !show_album>"专辑"</th>
                        <th class="num">"时长"</th>
                        <th class="act"></th>
                    </tr>
                </thead>
                <tbody>{rows}</tbody>
            </table>
            <div class="empty" class:hidden=move || !tracks.get().is_empty()>
                <p class="hint">"这里还没有歌。"</p>
            </div>
        </div>
    }
}
