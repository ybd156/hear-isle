use leptos::prelude::*;

use crate::api::Track;
use crate::components::icons::Icon;
use crate::state::{store, Store};
use crate::util::{fmt_dur, track_artist, track_cover_size, track_title, COVER_SMALL};

/// 多选态控制（由曲库页注入；`None` = 这个列表不支持多选）。
///
/// 勾选框塞进「序号」格而不是新增表格列，避免表头/列宽/窄屏三处连锁改动。
#[derive(Clone, Copy)]
pub struct PickCtl {
    pub on: RwSignal<bool>,
    pub picked: RwSignal<std::collections::HashSet<String>>,
}

fn del_track(s: Store, t: Track) {
    s.confirm(
        "删除歌曲",
        format!("确定删除《{}》？文件会按「设置 → 存储」里的删除策略处理。", t.title),
        "删除",
        true,
        move || {
            let id = t.id.clone();
            leptos::task::spawn_local(async move {
                // 不传 mode，让服务端按设置里的删除策略走（只出库 / 删文件 / 回收站）。
                match crate::api::delete_track(&id, "").await {
                    Ok(v) => {
                        let removed = v.get("removed").and_then(|x| x.as_i64()).unwrap_or(0);
                        let failed = v.get("failed").and_then(|x| x.as_i64()).unwrap_or(0);
                        let msg = v
                            .get("error")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        if failed > 0 || removed == 0 {
                            crate::state::toast_err(&if msg.is_empty() {
                                format!("删除失败（{failed} 首未删除）")
                            } else {
                                format!("删除失败：{msg}")
                            });
                        } else {
                            s.toast("已删除");
                        }
                        s.reload.update(|v| *v += 1);
                    }
                    Err(e) => s.toast(e),
                }
            });
        },
    );
}

/// 调用服务端分享接口创建链接并复制到剪贴板。
///
/// `kind` 为 `track` / `album` / `playlist`；服务端返回 `Share`（含 token），
/// 前端拼出公开分享页 `/s/{token}`。`ttl_hours = 0` 表示永久。
pub fn share_and_copy(kind: &str, id: &str) {
    let id = id.trim().to_string();
    if id.is_empty() {
        crate::state::toast_err("缺少分享目标");
        return;
    }
    let kind = kind.to_string();
    leptos::task::spawn_local(async move {
        match crate::api::share_create(&kind, &id, "", 0, "public", "").await {
            Ok(it) => {
                let url = if !it.url.is_empty() {
                    it.url
                } else {
                    let origin = crate::util::win()
                        .location()
                        .origin()
                        .unwrap_or_default();
                    format!("{origin}/s/{}", it.token)
                };
                crate::util::copy_text(&url);
            }
            Err(e) => crate::state::toast_err(&e),
        }
    });
}

/// 列模板（`grid-template-columns` 的值）。
///
/// N2 四栏工作台下内容列宽只有 ~892px（1440 屏）/ ~732px（1280 屏），所以：
/// - 弹性列全用 `minmax(0, fr)`，固定列合计压在 ~380px 以内；
/// - 序号列不参与多选时 28px，多选时 52px（勾选 + 播放序号两个按钮并排）；
/// - 专辑列在 ≤1500px 收起、源列在 ≤1360px 收起，模板同步收窄 ——
///   三套模板由 Rust 算好写成 CSS 变量，隐藏列后网格轨道不会错位。
fn cols_template(show_album: bool, show_src: bool, pickable: bool) -> String {
    let idx = if pickable { "52px" } else { "28px" };
    let mut cols: Vec<&str> = vec![idx, "minmax(0,2.2fr)", "minmax(0,1.2fr)"];
    if show_album {
        cols.push("minmax(0,1.4fr)");
    }
    cols.push("52px");
    if show_src {
        cols.push("64px");
    }
    cols.push("112px");
    cols.join(" ")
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
    /// 歌单详情页传入：`removable=true` 时移除按钮走 `playlists::remove_track`，
    /// 只把曲目移出歌单（管理员也一样），不会删库里的曲目文件。
    #[prop(into, default = String::new())] playlist_id: String,
    #[prop(into, default = String::new())] remove_label: String,
    #[prop(default = None)] pick: Option<PickCtl>,
) -> impl IntoView {
    let s = store();
    let id = track.id.clone();
    let id_row = id.clone();
    let id_rem = StoredValue::new(id.clone());
    let pid_rem = StoredValue::new(playlist_id);
    let id_fav = id.clone();
    let id_fav2a = id.clone();
    let id_fav2b = id.clone();
    let id_share = id.clone();
    let id_pick = id.clone();
    let id_sel = id.clone();
    let shareable = !track.is_virtual();
    // 下载入口：只有带在线身份（online_source/online_id）的曲目才有可下载的源；
    // 纯本地曲目本来就在磁盘上，给下载按钮只会误导。
    let dl = if crate::util::is_local_track(&track)
        || track.online_source.is_empty()
        || track.online_id.is_empty()
    {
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
    let cover = track_cover_size(&track, COVER_SMALL);
    let cover_empty = cover.is_empty();
    let title = track_title(&track);
    let album = track.album.clone();
    let artist = track_artist(&track);
    let dur = fmt_dur(track.duration as f64);
    // 源那一列：本地曲目统一显示「本地歌曲」徽标（下载入库与扫描入库一致，
    // 即使回填了 onlineSource 做来源追溯也仍以磁盘文件为准）；在线曲目显示中文源名。
    let src_local = crate::util::is_local_track(&track);
    let src_text = if src_local {
        crate::util::LOCAL_BADGE.to_string()
    } else if track.online_source.is_empty() {
        String::new()
    } else {
        crate::source::label(&track.online_source)
    };
    let src_raw = if src_local {
        "本地文件（已下载到磁盘）".to_string()
    } else {
        track.online_source.clone()
    };
    let src_class = if src_local { "tag src local" } else { "tag src" };
    // view! 里同一变量既做属性又做子节点时，宏会先消费子节点那次；
    // 所以显示用的字符串单独留一份，避免 `borrow of moved value`。
    let artist_show = artist.clone();
    let album_show = album.clone();
    let src_show = src_text.clone();
    let src_hidden = src_text.is_empty();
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
                    style="min-width:24px;min-height:24px"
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
        <tr
            class="track-row"
            class:playing=playing
            data-row-id=id_row
        >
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
            <td class="col-title">
                <div class="tt tt-row">
                    <span class="row-cover" class:hidden=move || !show_cover || cover_empty>
                        <img src=cover.clone() alt="" loading="lazy" decoding="async" />
                    </span>
                    <span class="tt-txt">
                        <button
                            class="link tt-name tt-play"
                            type="button"
                            title=title.clone()
                            on:click=move |_| {
                                let l = list.get_untracked();
                                s.play_list(l, index);
                            }
                        >
                            {title.clone()}
                        </button>
                    </span>
                </div>
            </td>
            <td class="col-artist">
                <span class="dim-2" title=artist>{artist_show}</span>
            </td>
            <td class="col-album" class:hidden=move || !show_album>
                <span class="dim-2" title=album>{album_show}</span>
            </td>
            <td class="num col-dur">{dur}</td>
            <td class="col-src">
                <span class=src_class title=src_raw class:hidden=src_hidden>
                    {src_show}
                </span>
            </td>
            <td class="act">
                <button
                    class="icon-btn"
                    type="button"
                    title="分享"
                    aria-label="分享"
                    class:hidden=move || !shareable
                    on:click=move |_| share_and_copy("track", &id_share)
                >
                    <Icon name="i-share" />
                </button>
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
                            s.toast("正在解析并加入下载…");
                            leptos::task::spawn_local(async move {
                                match crate::api::download_retry(
                                    &src, &oid, &name, &singer, &album, dur,
                                )
                                .await
                                {
                                    Ok(_) => s.toast("已加入下载队列"),
                                    Err(e) => crate::state::toast_err(&format!("下载失败：{e}")),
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
                            } else if removable && !pid_rem.get_value().is_empty() {
                                crate::logic::playlists::remove_track(
                                    s,
                                    pid_rem.get_value(),
                                    id_rem.get_value(),
                                );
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
    #[prop(into, default = String::new())] playlist_id: String,
    #[prop(into, default = String::new())] remove_label: String,
    #[prop(default = None)] pick: Option<PickCtl>,
    /// 空列表时的指路文案（曲库页传「去设置里添加曲库目录」，其他地方留空）
    #[prop(into, default = String::new())] empty_hint: String,
) -> impl IntoView {
    let hint = empty_hint.clone();
    let pickable = pick.is_some();
    // 三套列模板：全量 / 收起专辑列（≤1500px）/ 再收起源列（≤1360px）。
    // show_album=false 的页面（专辑/歌单详情）本身就没有专辑列，全量模板即等于中档模板。
    let tc_full = cols_template(show_album, true, pickable);
    let tc_mid = cols_template(false, true, pickable);
    let tc_narrow = cols_template(false, false, pickable);
    // 不把 `--track-cols` 写进行内样式：行内样式优先级高于媒体查询，
    // 会把 wb-library.css 里「≤1500 收专辑列 / ≤1360 收源列」的列模板切换压死。
    // 这里只提供三套候选模板，由 wb-library.css 在 `.tracks` 上按视口选择。
    let table_style = format!(
        "--wb-tc:{};--wb-tc-mid:{};--wb-tc-narrow:{}",
        tc_full, tc_mid, tc_narrow
    );
    let table_style_head = table_style.clone();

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
                        playlist_id=playlist_id.clone()
                        remove_label=remove_label.clone()
                        pick=pick
                    />
                }
            })
            .collect_view()
    };

    view! {
        <div class="tracks-wrap wb-l-tracks">
            <table class="tracks" style=table_style_head>
                <thead>
                    <tr>
                        <th class="idx">"#"</th>
                        <th class="col-title">"标题"</th>
                        <th class="col-artist">"歌手"</th>
                        <th class="col-album" class:hidden=move || !show_album>
                            "专辑"
                        </th>
                        <th class="num col-dur">"时长"</th>
                        <th class="col-src">"源"</th>
                        <th class="act"></th>
                    </tr>
                </thead>
                <tbody>{rows}</tbody>
            </table>
            <div class="empty" class:hidden=move || !tracks.get().is_empty()>
                <p class="hint">"这里还没有歌曲。"</p>
                <Show when=move || !empty_hint.is_empty() fallback=|| ()>
                    <p class="dim small">{hint.clone()}</p>
                </Show>
            </div>
        </div>
    }
}
