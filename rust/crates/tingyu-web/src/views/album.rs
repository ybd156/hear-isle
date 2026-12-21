//! 专辑详情页：紧凑头部（168px 封面 + 元数据行 + 操作）+ 曲目表。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, AlbumDetail};
use crate::components::icons::{BrandDot, Icon};
use crate::components::state_view::{self, SkeletonKind, StateView};
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::{album_cover, enc, fmt_dur, navigate};
use crate::views::Empty;

#[component]
pub fn AlbumPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<AlbumDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    let id_share = StoredValue::new(id.clone());
    let id_del = StoredValue::new(id.clone());
    let album_name = move || {
        detail
            .get()
            .map(|d| d.album.name)
            .unwrap_or_else(|| "这张专辑".into())
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        let id = id_sv.get_value();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match library::album(&id).await {
                Ok(v) => {
                    tracks.set(v.tracks.clone());
                    detail.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let title = move || {
        detail
            .get()
            .map(|d| d.album.name)
            .unwrap_or_else(|| "专辑".into())
    };
    let meta = move || match detail.get() {
        Some(d) => {
            let a = d.album;
            let mut parts: Vec<AnyView> = Vec::new();
            if a.artist.is_empty() {
                parts.push(view! { <span>"未知歌手"</span> }.into_any());
            } else {
                let artist_tip = a.artist.clone();
                let artist_show = a.artist.clone();
                parts.push(
                    view! {
                        <a
                            class="wb-l-meta-link"
                            href=format!("#/artist/{}", enc(&a.artist))
                            title=artist_tip
                        >
                            {artist_show}
                        </a>
                    }
                    .into_any(),
                );
            }
            if a.year > 0 {
                parts.push(view! { <span>{a.year.to_string()}</span> }.into_any());
            }
            parts.push(view! { <span>{format!("{} 首", a.track_count)}</span> }.into_any());
            parts.push(
                view! { <span class="wb-l-num">{fmt_dur(a.duration as f64)}</span> }.into_any(),
            );
            parts.into_iter().collect_view().into_any()
        }
        None => ().into_any(),
    };
    let cover = move || {
        detail
            .get()
            .map(|d| album_cover(&d.album))
            .unwrap_or_default()
    };
    let has_detail = move || detail.get().is_some();

    // 五态：详情是否拿到（0/1）。错误态可重试，顶部「返回专辑」始终可用。
    let has_detail_sig = Signal::derive(move || if has_detail() { 1 } else { 0 });
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, has_detail_sig, "没有找到这张专辑", retry);

    // 随机播放：Fisher–Yates 打乱已加载的曲目后从第一首开始播。
    let shuffle_play = move |_| {
        let mut list = tracks.get_untracked();
        if list.is_empty() {
            s.toast("列表是空的");
            return;
        }
        let len = list.len();
        for i in (1..len).rev() {
            let j = (js_sys::Math::random() * (i + 1) as f64).floor() as usize;
            list.swap(i, j.min(i));
        }
        s.play_list(list, 0);
    };

    view! {
        <div class="ty-page">
            <div class="wb-l-crumbs">
                <a class="wb-l-back" href="#/albums">
                    <Icon name="i-arrow-left" />
                    <span>"专辑"</span>
                </a>
            </div>
            <StateView state=vs rows=8 skeleton=SkeletonKind::Detail />
            <Show when=move || has_detail() fallback=|| ()>
                <header class="wb-l-hero">
                    <div class="wb-l-hero-cover">
                        <Show
                            when=move || !cover().is_empty()
                            fallback=move || view! { <BrandDot /> }
                        >
                            <img src=cover alt="" />
                        </Show>
                    </div>
                    <div class="wb-l-hero-body">
                        <p class="wb-l-eyebrow">"专辑"</p>
                        <h1>{title}</h1>
                        <p class="wb-l-meta">{meta}</p>
                        <div class="wb-l-hero-actions">
                            <button
                                class="ty-btn primary"
                                on:click=move |_| {
                                    let list = tracks.get_untracked();
                                    library::play(s, list, 0);
                                }
                            >
                                <Icon name="i-play" />
                                "播放"
                            </button>
                            <button class="ty-btn ghost" on:click=shuffle_play>
                                <Icon name="i-swap" />
                                "随机播放"
                            </button>
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    let aid = id_share.get_value();
                                    crate::components::tracklist::share_and_copy("album", &aid);
                                }
                            >
                                <Icon name="i-share" />
                                "分享"
                            </button>
                            <Show when=move || s.admin.get() fallback=|| ()>
                                <button
                                    class="ty-btn ghost"
                                    on:click=move |_| {
                                        let aid = id_del.get_value();
                                        let nm = album_name();
                                        s.confirm(
                                            "删除专辑",
                                            &format!("确定删除专辑《{nm}》？其中的歌曲和文件按「设置 → 存储」里的删除策略处理。"),
                                            "删除",
                                            true,
                                            move || {
                                                let id = aid.clone();
                                                spawn_local(async move {
                                                    match api::delete_album(&id, "").await {
                                                        Ok(v) => {
                                                            let removed = v
                                                                .get("removed")
                                                                .and_then(|x| x.as_i64())
                                                                .unwrap_or(0);
                                                            let failed = v
                                                                .get("failed")
                                                                .and_then(|x| x.as_i64())
                                                                .unwrap_or(0);
                                                            let msg = v
                                                                .get("error")
                                                                .and_then(|x| x.as_str())
                                                                .unwrap_or("")
                                                                .to_string();
                                                            if failed > 0 {
                                                                crate::state::toast_err(&format!(
                                                                    "已删除 {removed} 首，{failed} 首失败：{msg}"
                                                                ));
                                                                s.reload.update(|n| *n += 1);
                                                            } else {
                                                                s.toast(&format!(
                                                                    "已删除专辑（{removed} 首）"
                                                                ));
                                                                navigate("#/albums");
                                                                s.reload.update(|n| *n += 1);
                                                            }
                                                        }
                                                        Err(e) => crate::state::toast_err(&e),
                                                    }
                                                });
                                            },
                                        );
                                    }
                                >
                                    <Icon name="i-trash" />
                                    "删除"
                                </button>
                            </Show>
                        </div>
                    </div>
                </header>
                <Show
                    when=move || !tracks.get().is_empty()
                    fallback=|| view! { <Empty text="这张专辑没有歌曲" /> }
                >
                    <TrackTable tracks=tracks show_album=false />
                </Show>
            </Show>
        </div>
    }
}
