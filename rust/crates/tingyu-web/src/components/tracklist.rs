use leptos::prelude::*;

use crate::api::Track;
use crate::components::icons::Icon;
use crate::state::{store, Store};
use crate::util::{enc, fmt_dur, track_cover};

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
) -> impl IntoView {
    let s = store();
    let id = track.id.clone();
    let id_row = id.clone();
    let id_fav = id.clone();
    let id_fav2a = id.clone();
    let id_fav2b = id.clone();
    let id_pick = id.clone();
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

    view! {
        <tr class="track-row" class:playing=playing data-row-id=id_row>
            <td class="idx">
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
