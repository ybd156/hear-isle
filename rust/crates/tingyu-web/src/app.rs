//! 根组件与布局壳：侧栏 / 顶栏 / 主区 / 播放条 / 抽屉 / 全局弹层。

use leptos::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::JsCast;

use crate::components::dialog::DialogHost;
use crate::components::drawers::{LyricsDrawer, QueueDrawer};
use crate::components::icons::{BrandDot, Icon};
use crate::components::player_bar::PlayerBar;
use crate::components::toast::Toast;
use crate::router::{nav_key, Route};
use crate::state::{store, Store};
use crate::theme;
use crate::util::navigate;
use crate::views;

/// 侧栏导航项：(路由, 图标, 文案)
const NAV: &[(&str, &str, &str)] = &[
    ("#/home", "i-home", "首页"),
    ("#/albums", "i-album", "专辑"),
    ("#/artists", "i-artist", "艺术家"),
    ("#/tracks", "i-music", "曲目"),
    ("#/favorites", "i-heart", "收藏"),
    ("#/playlists", "i-queue", "歌单"),
    ("#/history", "i-history", "最近播放"),
    ("#/folders", "i-folder", "文件夹"),
    ("#/online", "i-cloud", "在线"),
    ("#/scrape", "i-sparkle", "刮削"),
    ("#/downloads", "i-download", "下载"),
    ("#/logs", "i-log", "日志"),
    ("#/settings", "i-settings", "设置"),
];

#[component]
pub fn App() -> impl IntoView {
    let s = store();
    // t112：主题按钮要显示当前值；theme::current() 读的是 localStorage、不是信号，
    // 所以点一次就把返回的人话写进这个本地信号，按钮文案才会跟着变。
    let theme_label = RwSignal::new(theme::label());
    let key = move || nav_key(&s.route.get()).to_string();
    let logged = move || s.user.get().is_some();

    // 顶栏「滚动后加阴影」：监听 .ty-main 的 scroll（被动 + 100ms 节流）。
    // 用自由函数而不是在 view! 里直接 dyn_into —— 事件处理器纯净性闸门
    // (tools/verify/probe_purity_check.py) 禁止在视图宏里做 DOM 类型转换。
    let scrolled = RwSignal::new(false);
    let last_ms: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));
    // 路由变化回到内容区顶部：.ty-main 是滚动容器，不 reset 会让新页面停在半腰
    let main_ref = NodeRef::<leptos::html::Main>::new();
    Effect::new(move |_| {
        let _ = s.route.get();
        if let Some(el) = main_ref.get() {
            el.set_scroll_top(0);
            scrolled.set(false);
        }
    });

    view! {
        <div class="ty-shell" class:side-open=move || s.sidebar.get()>
            <aside class="ty-rail">
                <a class="ty-brand" href="#/home" on:click=move |_| s.sidebar.set(false)>
                    <BrandDot />
                    <span class="ty-brand-txt">"听屿"</span>
                </a>
                <nav class="ty-nav">
                    {NAV
                        .iter()
                        .map(|(href, icon, label)| {
                            let href = *href;
                            let icon = *icon;
                            let label = *label;
                            view! {
                                <a
                                    class="ty-nav-item"
                                    class:on=move || key() == href
                                    href=href
                                    on:click=move |_| s.sidebar.set(false)
                                >
                                    <Icon name=icon />
                                    <span>{label}</span>
                                </a>
                            }
                        })
                        .collect_view()}
                </nav>
                <div class="ty-rail-foot">
                    <button
                        class="ty-nav-item as-btn"
                        on:click=move |_| {
                            theme_label.set(theme::cycle());
                        }
                        title=move || format!("{}（点击切换）", theme_label.get())
                        aria-label=move || theme_label.get()
                    >
                        <Icon name="i-theme-auto" />
                        <span>{move || theme_label.get()}</span>
                    </button>
                </div>
            </aside>

            <header class="ty-top" class:scrolled=move || scrolled.get()>
                <button
                    class="icon-btn ty-burger"
                    title="菜单"
                    on:click=move |_| s.sidebar.update(|v| *v = !*v)
                >
                    <Icon name="i-menu" />
                </button>
                <SearchBox />
                <div class="ty-top-right">
                    <UserMenu />
                </div>
            </header>

            <main
                class="ty-main"
                node_ref=main_ref
                on:scroll=move |ev| on_main_scroll(&ev, scrolled, &last_ms)
            >
                <Show when=logged fallback=|| view! { <views::login::Login /> }>
                    <Router s=s />
                </Show>
            </main>

            <PlayerBar />
            <LyricsDrawer />
            <QueueDrawer />
            <DialogHost />
            <Toast />
        </div>
    }
}

/// `.ty-main` 滚动回调：离顶超过 4px 就给顶栏加 `.scrolled`（阴影），
/// 100ms 节流避免每帧写信号。放在视图宏外，闸门允许。
fn on_main_scroll(ev: &web_sys::Event, out: RwSignal<bool>, last: &Rc<Cell<f64>>) {
    let now = js_sys::Date::now();
    if now - last.get() < 100.0 {
        return;
    }
    last.set(now);
    if let Some(t) = ev.current_target() {
        if let Ok(el) = t.dyn_into::<web_sys::Element>() {
            out.set(el.scroll_top() > 4);
        }
    }
}

#[component]
fn SearchBox() -> impl IntoView {
    let q = RwSignal::new(String::new());
    let go = move || {
        let v = q.get_untracked().trim().to_string();
        if v.is_empty() {
            return;
        }
        navigate(&format!("#/search/{}", crate::util::enc(&v)));
        q.set(String::new());
    };
    view! {
        <div class="ty-search">
            <Icon name="i-search" />
            <input
                type="search"
                placeholder="搜索曲目 / 专辑 / 艺术家"
                prop:value=move || q.get()
                on:input=move |ev| q.set(event_target_value(&ev))
                on:keydown=move |ev| {
                    if ev.key() == "Enter" {
                        go();
                    }
                }
            />
        </div>
    }
}

#[component]
fn UserMenu() -> impl IntoView {
    let s = store();
    let name = move || s.user.get().unwrap_or_default();
    view! {
        <Show
            when=move || s.user.get().is_some()
            fallback=|| view! { <a class="ty-btn ghost" href="#/login">"登录"</a> }
        >
            <div class="ty-user">
                <span class="ty-avatar">{move || first_char(&name())}</span>
                <span class="ty-user-name">{name}</span>
                <button
                    class="ty-btn ghost"
                    on:click=move |_| {
                        s.confirm("退出登录", "确定要退出当前账号吗？", "退出", false, move || {
                            crate::logic::account::logout(s);
                        });
                    }
                >
                    "退出"
                </button>
            </div>
        </Show>
    }
}

fn first_char(s: &str) -> String {
    s.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into())
}

#[component]
fn Router(s: Store) -> impl IntoView {
    view! {
        {move || match s.route.get() {
            Route::Home => view! { <views::home::Home /> }.into_any(),
            Route::Albums => view! { <views::library::Albums recent=false /> }.into_any(),
            Route::AlbumsRecent => view! { <views::library::Albums recent=true /> }.into_any(),
            Route::Artists => view! { <views::library::Artists /> }.into_any(),
            Route::Genres => view! { <views::library::Genres /> }.into_any(),
            Route::Tracks => view! { <views::library::Tracks /> }.into_any(),
            Route::Favorites => view! { <views::library::Favorites /> }.into_any(),
            Route::History => view! { <views::library::History /> }.into_any(),
            Route::Folders { root, path } => {
                view! { <views::library::Folders root=root path=path /> }.into_any()
            }
            Route::Album(id) => view! { <views::album::AlbumPage id=id /> }.into_any(),
            Route::Artist(id) => view! { <views::artist::ArtistPage id=id /> }.into_any(),
            Route::Playlists => view! { <views::playlists::Playlists /> }.into_any(),
            Route::Playlist(id) => view! { <views::playlist::PlaylistPage id=id /> }.into_any(),
            Route::Search(q) => view! { <views::search::SearchPage q=q /> }.into_any(),
            Route::Online => view! { <views::online::Online /> }.into_any(),
            Route::OnlinePlaylist(id) => {
                view! { <views::online::OnlinePlaylistPage id=id /> }.into_any()
            }
            Route::Scrape => view! { <views::scrape::Scrape /> }.into_any(),
            Route::Downloads => view! { <views::downloads::Downloads /> }.into_any(),
            Route::Logs => view! { <views::logs::Logs /> }.into_any(),
            Route::Settings(g) => view! { <views::settings::SettingsPage group=g /> }.into_any(),
        }}
    }
}
