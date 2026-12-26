use leptos::prelude::*;

use crate::api::{Album, Artist, Playlist};
use crate::components::icons::{BrandDot, Icon};
use crate::state::store;
use crate::util::{album_cover, artist_cover, enc, img_src};

/// 卡片多选态（t151）：`on` 为真时卡片不再跳转，而是切换勾选。
/// 与曲目表的 `PickCtl` 同一套语义，只是卡片只关心自己的 id。
#[derive(Clone, Copy)]
pub struct CardPick {
    pub on: RwSignal<bool>,
    pub picked: RwSignal<std::collections::HashSet<String>>,
}

/// 首页横滑卡片：方形封面 + 播放按钮（workbench.css 已接管 .rail-card 外观）
#[component]
pub fn RailCard(album: Album) -> impl IntoView {
    let s = store();
    let cover = album_cover(&album);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/album/{}", enc(&album.id));
    let name = album.name.clone();
    let name_title = name.clone();
    let name_aria = name.clone();
    let sub = if album.artist.is_empty() {
        "未知歌手".to_string()
    } else {
        album.artist.clone()
    };
    let sub_title = sub.clone();
    let aid = album.id.clone();
    let aid2 = album.id.clone();
    let ari = name_aria.clone();

    view! {
        <article class="rail-card">
            <a class="rail-cover" href=href.clone() aria-label=format!("查看专辑《{ari}》")>
                <Show
                    when=move || has_cover
                    fallback=move || view! { <span class="rail-ph" aria-hidden="true"><BrandDot /></span> }
                >
                    <img src=cover_img.clone() alt="" loading="lazy" decoding="async" />
                </Show>
            </a>
            <button
                class="play-fab"
                type="button"
                title="播放专辑"
                aria-label="播放专辑"
                on:click=move |ev| {
                    ev.stop_propagation();
                    let id = aid2.clone();
                    leptos::task::spawn_local(async move {
                        match crate::logic::library::album(&id).await {
                            Ok(d) => s.play_list(d.tracks, 0),
                            Err(e) => s.toast(e),
                        }
                    });
                }
            >
                <Icon name="i-play" />
            </button>
            <a class="t" href=format!("#/album/{}", enc(&aid)) title=name_title.clone()>{name}</a>
            <div class="s" title=sub_title.clone()>{sub}</div>
        </article>
    }
}

/// 紧凑封面卡：方形圆角 4、1px 边、hover 浮出播放遮罩（只动 opacity/transform）。
#[component]
pub fn AlbumCard(album: Album, #[prop(optional)] pick: Option<CardPick>) -> impl IntoView {
    let s = store();
    let cover = album_cover(&album);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/album/{}", enc(&album.id));
    let name = album.name.clone();
    let name_title = name.clone();
    let name_aria = name.clone();
    let name_aria_link = name.clone();
    let name_aria_play = name.clone();
    let artist = if album.artist.is_empty() {
        "未知歌手".to_string()
    } else {
        album.artist.clone()
    };
    let artist_title = artist.clone();
    let meta = if album.year > 0 {
        format!("{} 首 · {}", album.track_count, album.year)
    } else {
        format!("{} 首", album.track_count)
    };
    let aid_play = StoredValue::new(album.id.clone());

    // t151：多选态。选中时封面描边 + 出现勾选框；点击卡片任意处切换勾选，
    // 不再跳转专辑详情（避免误触离开多选）。
    let id_flag = album.id.clone();
    let id_toggle = album.id.clone();
    let picking = Signal::derive(move || pick.map(|p| p.on.get()).unwrap_or(false));
    let checked = Signal::derive(move || {
        pick.map(|p| p.picked.get().contains(&id_flag))
            .unwrap_or(false)
    });
    let toggle = Callback::new(move |_: ()| {
        if let Some(p) = pick {
            let mut set = p.picked.get();
            if !set.remove(&id_toggle) {
                set.insert(id_toggle.clone());
            }
            p.picked.set(set);
        }
    });
    let on_card_click = move |ev: leptos::ev::MouseEvent| {
        if !picking.get() {
            return;
        }
        ev.prevent_default();
        // 点在勾选框本身时由 input 的 change 处理，避免切换两次
        let on_input = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok())
            .is_some();
        if !on_input {
            toggle.run(());
        }
    };
    let pick_aria = format!("选择专辑《{name_aria}》");

    view! {
        <div
            class="card album-card wb-l-card"
            class:picking=picking
            class:on=checked
            on:click=on_card_click
        >
            <div class="wb-l-cover-wrap">
                <Show when=move || picking.get()>
                    <input
                        type="checkbox"
                        class="pick-cb wb-l-pick"
                        aria-label=pick_aria.clone()
                        prop:checked=move || checked.get()
                        on:change=move |_| toggle.run(())
                    />
                </Show>
                <a
                    class="rail-cover"
                    href=href.clone()
                    aria-label=format!("查看专辑《{name_aria_link}》")
                    aria-pressed=move || if picking.get() { Some(checked.get().to_string()) } else { None }
                >
                    <Show
                        when=move || has_cover
                        fallback=move || view! { <span class="rail-ph" aria-hidden="true"><BrandDot /></span> }
                    >
                        <img src=cover_img.clone() alt="" loading="lazy" decoding="async" />
                    </Show>
                </a>
                <Show when=move || !picking.get() fallback=|| ()>
                    <button
                        class="wb-l-play"
                        type="button"
                        title="播放专辑"
                        aria-label=format!("播放专辑《{name_aria_play}》")
                        on:click=move |ev| {
                            ev.prevent_default();
                            ev.stop_propagation();
                            crate::logic::library::play_album(s, aid_play.get_value());
                        }
                    >
                        <Icon name="i-play" />
                    </button>
                </Show>
            </div>
            <a class="t" href=href title=name_title.clone()>{name.clone()}</a>
            <div class="s" title=artist_title.clone()>{artist}</div>
            <div class="s">{meta}</div>
        </div>
    }
}

#[component]
pub fn ArtistCard(artist: Artist) -> impl IntoView {
    let s = store();
    let cover = artist_cover(&artist);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/artist/{}", enc(&artist.id));
    let name = artist.name.clone();
    let name_title = name.clone();
    let name_aria_link = name.clone();
    let name_aria_play = name.clone();
    let meta = format!("{} 张专辑 · {} 首", artist.album_count, artist.track_count);
    let aid_play = artist.id.clone();

    view! {
        <div class="artist-card card wb-l-card">
            <div class="wb-l-cover-wrap">
                <a
                    class="rail-cover"
                    href=href.clone()
                    aria-label=format!("查看歌手 {name_aria_link}")
                >
                    <Show
                        when=move || has_cover
                        fallback=move || {
                            view! { <span class="rail-ph" aria-hidden="true"><Icon name="i-artist" /></span> }
                        }
                    >
                        <img src=cover_img.clone() alt="" loading="lazy" decoding="async" />
                    </Show>
                </a>
                <button
                    class="wb-l-play"
                    type="button"
                    title="播放歌手"
                    aria-label=format!("播放歌手 {name_aria_play}")
                    on:click=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        crate::logic::library::play_artist(s, aid_play.clone());
                    }
                >
                    <Icon name="i-play" />
                </button>
            </div>
            <a class="t" href=href title=name_title.clone()>{name.clone()}</a>
            <div class="s">{meta}</div>
        </div>
    }
}

#[component]
pub fn PlaylistCard(pl: Playlist) -> impl IntoView {
    let s = store();
    let cover = img_src(&pl.cover);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/playlist/{}", enc(&pl.id));
    let name = pl.name.clone();
    let name_title = name.clone();
    let name_aria_link = name.clone();
    let name_aria_play = name.clone();
    let meta = format!("{} 首", pl.count());
    // 标签直接来自歌单备注里的 hashtag（`#流行`、`#女声` 这样写）。
    // 服务端还没有独立的 tags 字段，备注是最省事、也不改协议的位置。
    let tags = tags_of(&pl.comment);
    // `Vec` 不是 Copy：`when` 闭包会把它整个 move 走，后面的渲染就用不了了，
    // 所以副本放进 StoredValue，`when` 只读，渲染时再取一次。
    let tags_sv = StoredValue::new(tags);
    let pid_play = pl.id.clone();

    view! {
        <div class="card playlist-card wb-l-card">
            <div class="wb-l-cover-wrap">
                <a
                    class="rail-cover"
                    href=href.clone()
                    aria-label=format!("查看歌单《{name_aria_link}》")
                >
                    <Show
                        when=move || has_cover
                        fallback=move || view! { <span class="rail-ph" aria-hidden="true"><Icon name="i-queue" /></span> }
                    >
                        <img src=cover_img.clone() alt="" loading="lazy" decoding="async" />
                    </Show>
                </a>
                <button
                    class="wb-l-play"
                    type="button"
                    title="播放歌单"
                    aria-label=format!("播放歌单《{name_aria_play}》")
                    on:click=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        crate::logic::library::play_playlist(s, pid_play.clone());
                    }
                >
                    <Icon name="i-play" />
                </button>
            </div>
            <a class="t" href=href title=name_title.clone()>{name.clone()}</a>
            <div class="s">{meta}</div>
            <Show when=move || !tags_sv.get_value().is_empty() fallback=|| ()>
                <div class="pl-tags wb-l-tags">
                    {tags_sv.get_value()
                        .iter()
                        .map(|t| view! { <span class="tag">{t.clone()}</span> })
                        .collect_view()}
                </div>
            </Show>
        </div>
    }
}

/// 从备注里抠 hashtag（最多 3 个）。逗号、空白、中文逗号、分号都当分隔符，
/// 这样「#流行 #女声, #通勤」三种写法都能认。
pub fn tags_of(comment: &str) -> Vec<String> {
    comment
        .split(|c: char| c.is_whitespace() || c == ',' || c == '，' || c == ';' || c == '；')
        .filter_map(|w| {
            let w = w.trim();
            let rest = w.strip_prefix('#')?;
            if rest.is_empty() || rest.len() > 12 {
                None
            } else {
                Some(rest.to_string())
            }
        })
        .take(3)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::tags_of;

    #[test]
    fn tags_basic() {
        assert_eq!(tags_of("#流行 #女声"), vec!["流行", "女声"]);
    }

    #[test]
    fn tags_separators() {
        assert_eq!(tags_of("#流行, #女声，#通勤; #夜跑"), vec!["流行", "女声", "通勤"]);
    }

    #[test]
    fn tags_ignore_noise() {
        assert!(tags_of("没有标签的空备注").is_empty());
        assert!(tags_of("# ").is_empty());
        assert!(tags_of("").is_empty());
    }

    #[test]
    fn tags_cap_three() {
        assert_eq!(tags_of("#a #b #c #d #e").len(), 3);
    }
}
