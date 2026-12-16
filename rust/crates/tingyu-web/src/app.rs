//! 根组件与布局壳：侧栏 / 顶栏 / 主区 / 播放条 / 抽屉 / 全局弹层。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::dialog::DialogHost;
use crate::components::drawers::{LyricsDrawer, QueueDrawer};
use crate::components::icons::{BrandDot, Icon};
use crate::components::player_bar::PlayerBar;
use crate::components::toast::Toast;
use crate::router::{admin_only, nav_key, Route};
use crate::state::{store, Auth, Store};
use crate::theme;
use crate::util::navigate;
use crate::views;

/// 侧栏导航项：(路由, 图标, 文案, 仅管理员)
///
/// 「仅管理员」的口径见 `router::admin_only`：改库 / 动磁盘 / 调在线源 / 看服务端
/// 日志的页面归管理，纯播放与浏览（首页…在线搜索）归所有人。普通用户的侧栏里
/// 不会出现任何管理痕迹（连分组标题都不渲染）。
const NAV: &[(&str, &str, &str, bool)] = &[
    ("#/home", "i-home", "首页", false),
    ("#/albums", "i-album", "专辑", false),
    ("#/artists", "i-artist", "艺术家", false),
    ("#/tracks", "i-music", "曲目", false),
    ("#/favorites", "i-heart", "收藏", false),
    ("#/playlists", "i-queue", "歌单", false),
    ("#/history", "i-history", "最近播放", false),
    ("#/online", "i-cloud", "在线", false),
    ("#/folders", "i-folder", "文件夹", true),
    ("#/scrape", "i-sparkle", "刮削", true),
    ("#/downloads", "i-download", "下载", true),
    ("#/logs", "i-log", "日志", true),
    ("#/settings", "i-settings", "设置", true),
];

#[component]
pub fn App() -> impl IntoView {
    let s = store();
    // t112：主题按钮要显示当前值；theme::current() 读的是 localStorage、不是信号，
    // 所以点一次就把返回的人话写进这个本地信号，按钮文案才会跟着变。
    let theme_label = RwSignal::new(theme::label());
    // t160：登录态是三态（Unknown / LoggedOut / LoggedIn）。`logged` 只看信号，
    // 不再从 `user` 是否有值推断——那会让「还没判定完」被当成「未登录」，
    // 刷新时先画登录页再切主界面（闪一下）。
    let logged = move || s.auth.get() == Auth::LoggedIn;

    // 非管理员手敲管理类 hash（`#/settings`、`#/logs` …）：踢回首页并提示一次。
    // 必须等登录态判定完成（`/api/auth/me` 已给结论）再判，否则管理员深链会在
    // me 返回前被误判成普通用户。
    Effect::new(move |_| {
        let r = s.route.get();
        if s.auth.get() == Auth::Unknown {
            return;
        }
        if admin_only(&r) && !s.admin.get() {
            s.toast("该页面仅管理员可访问".to_string());
            navigate("#/home");
        }
    });

    // 顶栏「滚动后加阴影」：监听 .ty-main 的 scroll（被动 + 100ms 节流）。
    // 用自由函数而不是在 view! 里直接 dyn_into —— 事件处理器纯净性闸门
    // (tools/verify/probe_purity_check.py) 禁止在视图宏里做 DOM 类型转换。
    let scrolled = RwSignal::new(false);
    // 必须用 Copy 的 `RwSignal` 而不是 `Rc<Cell<f64>>`：外层 `<Show>` 的 children
    // 要求 `Fn`，move 一个 Rc 进去就成了 `FnOnce`（E0525），且 Rc 不是 Send/Sync。
    let last_ms = RwSignal::new(0.0f64);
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
        <>
        // t160：判定完成前只给中性占位——既不画登录表单（否则刷新会先闪一下登录页），
        // 也不画主界面骨架（否则未登录时会露出半截壳子）。
        <Show when=move || s.auth.get() != Auth::Unknown fallback=|| view! { <BootSplash /> }>
        // 未登录：整页只有登录卡（侧栏/顶栏/播放条一律不渲染）。
        <Show
            when=logged
            fallback=|| {
                view! { <div class="ty-login-page"><views::login::Login /></div> }
            }
        >
        <div
            class="ty-shell"
            class:side-open=move || s.sidebar.get()
            class:now-open=move || matches!(s.route.get(), Route::Now)
        >
            <aside class="ty-rail">
                <a class="ty-brand" href="#/home" on:click=move |_| s.sidebar.set(false)>
                    <BrandDot />
                    <span class="ty-brand-txt">"听屿"</span>
                </a>
                <nav class="ty-nav">
                    {NAV
                        .iter()
                        .filter(|(_, _, _, admin)| !*admin)
                        .map(|(href, icon, label, _)| nav_item(*href, *icon, *label, s))
                        .collect_view()}
                    <Show when=move || s.admin.get()>
                        <div class="ty-nav-sep">"管理"</div>
                        {NAV
                            .iter()
                            .filter(|(_, _, _, admin)| *admin)
                            .map(|(href, icon, label, _)| nav_item(*href, *icon, *label, s))
                            .collect_view()}
                    </Show>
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
                on:scroll=move |ev| on_main_scroll(&ev, scrolled, last_ms)
            >
                <Show when=logged fallback=|| view! { <views::login::Login /> }>
                    <Router s=s />
                </Show>
            </main>

            <PlayerBar />
            <LyricsDrawer />
            <QueueDrawer />
            <DialogHost />
        </div>
        </Show>
        </Show>

        // Toast 必须放在 `<Show>` 外面：登录失败时要能弹「用户名或密码错误」，
        // 而这个提示恰恰发生在未登录态（Show 的 fallback 里）—— 放里面等于永远不显示，
        // 用户看到的就是「点了登录，什么都没发生」（2026-12-15 上线首日反馈）。
        <Toast />
        </>
    }
}

/// `.ty-main` 滚动回调：离顶超过 4px 就给顶栏加 `.scrolled`（阴影），
fn nav_item(href: &'static str, icon: &'static str, label: &'static str, s: Store) -> impl IntoView {
    view! {
        <a
            class="ty-nav-item"
            class:on=move || nav_key(&s.route.get()) == href
            href=href
            on:click=move |_| s.sidebar.set(false)
        >
            <Icon name=icon />
            <span>{label}</span>
        </a>
    }
}

/// `.ty-main` 滚动回调：离顶超过 4px 就给顶栏加 `.scrolled`（阴影），
/// 100ms 节流避免每帧写信号。放在视图宏外，闸门允许。
fn on_main_scroll(ev: &web_sys::Event, out: RwSignal<bool>, last: RwSignal<f64>) {
    let now = js_sys::Date::now();
    if now - last.get_untracked() < 100.0 {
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
    let hist = RwSignal::new(crate::search_hist::list());
    let open = RwSignal::new(false);
    // `Callback` 是 Copy：三个用点（回车 / 点历史 / 点历史后回车）各拿一份，不用手工克隆
    let go = Callback::new(move |_: ()| {
        let v = crate::search_hist::norm(&q.get_untracked());
        if v.is_empty() {
            return;
        }
        crate::search_hist::push(&v);
        hist.set(crate::search_hist::list());
        open.set(false);
        navigate(&format!("#/search/{}", crate::util::enc(&v)));
        q.set(String::new());
    });
    let rows = move || {
        hist.get()
            .into_iter()
            .map(|term| {
                let pick = term.clone();
                let del_click = term.clone();
                let del_aria = term.clone();
                view! {
                    <div class="hx-row">
                        <button
                            class="hx-term"
                            on:mousedown=move |ev| ev.prevent_default()
                            on:click=move |_| {
                                q.set(pick.clone());
                                go.run(());
                            }
                        >
                            <Icon name="i-history" />
                            <span class="hx-txt">{term.clone()}</span>
                        </button>
                        <button
                            class="hx-del"
                            title="删除这条历史"
                            aria-label=move || format!("删除搜索历史「{}」", del_aria)
                            on:mousedown=move |ev| ev.prevent_default()
                            on:click=move |_| {
                                crate::search_hist::remove(&del_click);
                                hist.set(crate::search_hist::list());
                            }
                        >
                            "×"
                        </button>
                    </div>
                }
            })
            .collect_view()
    };
    let has_hist = move || !hist.get().is_empty();
    let show = move || open.get() && has_hist();
    view! {
        <div class="ty-search has-hist">
            <Icon name="i-search" />
            <input
                type="search"
                placeholder="搜索曲目 / 专辑 / 艺术家"
                prop:value=move || q.get()
                on:input=move |ev| q.set(event_target_value(&ev))
                on:focus=move |_| {
                    hist.set(crate::search_hist::list());
                    open.set(true);
                }
                on:blur=move |_| open.set(false)
                on:keydown=move |ev| {
                    if ev.key() == "Enter" {
                        go.run(());
                    } else if ev.key() == "Escape" {
                        open.set(false);
                    }
                }
            />
            <Show when=show fallback=|| ()>
                <div class="hx-pop" role="listbox" aria-label="搜索历史">
                    <div class="hx-head">
                        <span class="dim small">"搜索历史"</span>
                        <button
                            class="hx-clear"
                            on:mousedown=move |ev| ev.prevent_default()
                            on:click=move |_| {
                                crate::search_hist::clear();
                                hist.set(Vec::new());
                                open.set(false);
                            }
                        >
                            "清空"
                        </button>
                    </div>
                    {rows}
                </div>
            </Show>
        </div>
    }
}

#[component]
fn UserMenu() -> impl IntoView {
    let s = store();
    // 判定中（乐观 LoggedIn、me 还没回来）先给一个占位名，避免右上角
    // 在「登录」链接与用户名之间跳一下。
    let name = move || s.user.get().unwrap_or_else(|| "…".to_string());
    view! {
        <Show
            when=move || s.auth.get() == Auth::LoggedIn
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

/// 登录态判定中的中性占位（t160）。
///
/// 复用 `.ty-login-page`：`index.html` 的首屏占位脚本一旦看到它就撤掉 `#ty-boot`，
/// 且整块背景/居中与登录页一致，所以「占位 → 登录页」或「占位 → 主界面」都不会闪白。
#[component]
fn BootSplash() -> impl IntoView {
    view! {
        <div class="ty-login-page ty-auth-boot" role="status" aria-live="polite">
            <p class="ty-auth-boot-txt">"正在恢复登录状态…"</p>
        </div>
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
            Route::Now => view! { <views::now::NowPage /> }.into_any(),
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
            Route::OnlinePlaylist { source, id } => {
                view! { <views::online::OnlinePlaylistPage source=source id=id /> }.into_any()
            }
            Route::Scrape => view! { <views::scrape::Scrape /> }.into_any(),
            Route::Downloads => view! { <views::downloads::Downloads /> }.into_any(),
            Route::Logs => view! { <views::logs::Logs /> }.into_any(),
            Route::Settings(g) => view! { <views::settings::SettingsPage group=g /> }.into_any(),
        }}
    }
}
