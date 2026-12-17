//! 专辑详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, AlbumDetail};
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::{album_cover, fmt_dur, navigate};
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn AlbumPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<AlbumDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    let id_play = id.clone();
    let id_share = StoredValue::new(id_play.clone());
    let id_del = StoredValue::new(id_play.clone());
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
    let sub = move || {
        detail
            .get()
            .map(|d| {
                let a = d.album;
                let dur = fmt_dur(a.duration as f64);
                let mut parts = vec![a.artist];
                if a.year > 0 {
                    parts.push(a.year.to_string());
                }
                parts.push(format!("{} 首", a.track_count));
                parts.push(dur);
                parts.join(" · ")
            })
            .unwrap_or_default()
    };
    let cover = move || {
        detail
            .get()
            .map(|d| album_cover(&d.album))
            .unwrap_or_default()
    };
    // 放 StoredValue 里：Show 的 children 必须可重复渲染（Fn 而非 FnOnce），
    // 直接 move String 进去会被内层闭包消费掉 → E0525。
    let id_a = StoredValue::new(id_play.clone());
    let id_b = StoredValue::new(id_play.clone());
    // 404 / 数据缺失时：只渲染空态 + 返回，不渲染任何可执行按钮。
    let has_detail = move || detail.get().is_some();

    view! {
        <div class="ty-page">
            <div class="ty-hero">
                <div class="ty-hero-cover">
                    <img src=cover alt="" />
                </div>
                <div class="ty-hero-body">
                    <p class="eyebrow">"专辑"</p>
                    <h1>{title}</h1>
                    <p class="dim">{sub}</p>
                    <Show when=has_detail fallback=|| ()>
                        <div class="ty-actions">
                            <button class="ty-btn" on:click=move |_| library::play_album(s, id_a.get_value())>
                                <Icon name="i-play" />
                                "播放"
                            </button>
                            <button class="ty-btn ghost" on:click=move |_| library::play_album(s, id_b.get_value())>
                                <Icon name="i-swap" />
                                "随机播放"
                            </button>
                            <a class="ty-btn ghost" href=move || {
                                detail.get().map(|d| format!("#/artist/{}", d.album.artist)).unwrap_or_default()
                            }>
                                <Icon name="i-artist" />
                                "艺术家"
                            </a>
                            <button
                                class="ty-btn ghost"
                                disabled=move || !has_detail()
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
                                    disabled=move || !has_detail()
                                    on:click=move |_| {
                                        let aid = id_del.get_value();
                                        let nm = album_name();
                                        s.confirm(
                                            "删除专辑",
                                            &format!("确定删除专辑《{nm}》？其中的曲目和文件按「设置 → 存储」里的删除策略处理。"),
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
                    </Show>
                </div>
            </div>
            <Show
                when=move || !loading.get() && !has_detail() && !err.get().is_empty()
                fallback=move || view! { <ErrLine err=err /> }
            >
                <div class="empty">
                    <p class="hint">{move || err.get()}</p>
                    <a class="ty-btn ghost" href="#/albums">"返回专辑列表"</a>
                </div>
            </Show>
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="这张专辑没有曲目" /> }
            >
                <TrackTable tracks=tracks show_album=false />
            </Show>
        </div>
    }
}
