//! 根组件与布局壳：四栏工作台（DESIGN.md §7）。
//!
//! ```text
//! ┌────┬──────────┬───────────────────────────────┬───────────────┐
//! │ 48 │ 216      │ 顶栏 44px（面包屑 · 搜索 · 用户）│               │
//! │rail│ browse   ├───────────────────────────────┤  inspector    │
//! │图标│ 资料库导航 │ 主区（根内容滚动）               │  284px        │
//! │    │ + 专辑列表 │                               │  正在播放      │
//! ├────┴──────────┴───────────────────────────────┴───────────────┤
//! │ 播放条 64px（fixed，left = 48 + 216）                             │
//! └───────────────────────────────────────────────────────────────┘
//! ```
//!
//! - 侧栏只放图标（32×32，title + aria-label 作提示），资料库导航与其计数移到
//!   browse 栏；管理员段仅在 `s.admin` 为真时渲染，普通用户看不到任何管理痕迹。
//! - 顶栏：面包屑（父 / 当前）+ 全局搜索 + 用户区。
//! - 检查器：`components::inspector::Inspector`。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api;
use crate::components::dialog::DialogHost;
use crate::components::drawers::{LyricsDrawer, QueueDrawer};
use crate::components::icons::{BrandDot, Icon};
use crate::components::inspector::Inspector;
use crate::components::player_bar::PlayerBar;
use crate::components::toast::Toast;
use crate::router::{admin_only, nav_key, Route};
use crate::state::{store, Auth, Store};
use crate::theme;
use crate::util::{self, navigate};
use crate::views;

/// 资料库分组导航项：(路由, 图标, 文案, 仅管理员)
const NAV_LIB: &[(&str, &str, &str, bool)] = &[
    ("#/home", "i-home", "首页", false),
    ("#/albums", "i-album", "专辑", false),
    ("#/artists", "i-artist", "艺术家", false),
    ("#/tracks", "i-music", "曲目", false),
    ("#/favorites", "i-heart", "收藏", false),
    ("#/playlists", "i-queue", "歌单", false),
    ("#/history", "i-history", "最近播放", false),
    ("#/folders", "i-folder", "文件夹", true),
];

/// 在线分组导航项
const NAV_ONLINE: &[(&str, &str, &str, bool)] = &[("#/online", "i-cloud", "在线", false)];

/// 管理分组导航项（仅管理员段可见）
const NAV_ADMIN: &[(&str, &str, &str, bool)] = &[
    ("#/scrape", "i-sparkle", "刮削", true),
    ("#/downloads", "i-download", "下载", true),
    ("#/logs", "i-log", "日志", true),
    ("#/settings", "i-settings", "设置", true),
];

/// 侧栏数量信号：(曲目数, 专辑数, 艺术家数)；未加载 / 失败时为 None。
type NavCounts = RwSignal<Option<(i64, i64, i64)>>;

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

    // 侧栏计数：登录后拉一次 /api/stats，s.reload 变化（入库 / 删除 / 刮削等）后刷新。
    // 失败静默——计数只是辅助信息，不弹 toast、不写任何错误态。
    let counts: NavCounts = RwSignal::new(None);
    Effect::new(move |_| {
        let _ = s.reload.get();
        if s.auth.get() != Auth::LoggedIn {
            counts.set(None);
            return;
        }
        leptos::task::spawn_local(async move {
            if let Ok(st) = api::stats().await {
                counts.set(Some((st.tracks, st.albums, st.artists)));
            }
        });
    });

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
    let scrolled = RwSignal::new(false);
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
            // ---- 1. rail：48px 图标栏 ------------------------------------
            <nav class="ty-rail" aria-label="主导航">
                <div class="ty-rail-head">
                    <a
                        class="ty-brand"
                        href="#/home"
                        title="听屿 · 音乐库"
                        aria-label="听屿 · 音乐库"
                        on:click=move |_| s.sidebar.set(false)
                    >
                        <BrandDot />
                    </a>
                </div>
                <div class="ty-rail-nav">
                    // 图标轨：资料库 + 在线 的全部入口（线框图标 + title 提示），
                    // 管理员项收在分隔线下。
                    {NAV_LIB
                        .iter()
                        .filter(|(_, _, _, admin)| !*admin)
                        .map(|(href, icon, label, _)| rail_item(*href, *icon, *label, s))
                        .collect_view()}
                    {NAV_ONLINE
                        .iter()
                        .map(|(href, icon, label, _)| rail_item(*href, *icon, *label, s))
                        .collect_view()}
                    <Show when=move || s.admin.get()>
                        <div class="ty-rail-sep" aria-hidden="true"></div>
                        {NAV_LIB
                            .iter()
                            .filter(|(_, _, _, admin)| *admin)
                            .map(|(href, icon, label, _)| rail_item(*href, *icon, *label, s))
                            .collect_view()}
                        {NAV_ADMIN
                            .iter()
                            .map(|(href, icon, label, _)| rail_item(*href, *icon, *label, s))
                            .collect_view()}
                    </Show>
                </div>
                <div class="ty-rail-foot">
                    <button
                        class="ty-rail-item as-btn"
                        on:click=move |_| {
                            theme_label.set(theme::cycle());
                        }
                        title=move || format!("{}（点击切换）", theme_label.get())
                        aria-label=move || theme_label.get()
                    >
                        {move || {
                            let name = theme_icon(theme_label.get());
                            view! { <Icon name=name /> }
                        }}
                    </button>
                </div>
            </nav>

            // ---- 2. browse：216px 资料库导航 + 专辑列表 -------------------
            <Browse s=s counts=counts />

            // ---- 3. top：44px 面包屑 + 搜索 + 用户区 -----------------------
            <header class="ty-top" class:scrolled=move || scrolled.get()>
                <button
                    class="icon-btn ty-burger"
                    title="菜单"
                    aria-label="打开资料库导航"
                    on:click=move |_| s.sidebar.update(|v| *v = !*v)
                >
                    <Icon name="i-menu" />
                </button>
                <div class="ty-crumbs" aria-label="当前位置">
                    <span class="ty-crumb-parent">{move || crumb(&s.route.get()).0}</span>
                    <span class="ty-crumb-sep" aria-hidden="true">"/"</span>
                    <span class="ty-crumb-cur">{move || crumb(&s.route.get()).1}</span>
                </div>
                <SearchBox />
                <div class="ty-top-right">
                    <UserMenu />
                </div>
            </header>

            // ---- 4. main：主区 ---------------------------------------------
            <main
                class="ty-main"
                node_ref=main_ref
                on:scroll=move |ev| on_main_scroll(&ev, scrolled, last_ms)
            >
                <Show when=logged fallback=|| view! { <views::login::Login /> }>
                    <Router s=s />
                </Show>
            </main>

            // ---- 5. inspector：284px 正在播放检查器 -------------------------
            <Inspector />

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

/// 主题按钮图标：按 `theme::label()` 当前人话选图标。
fn theme_icon(label: &str) -> &'static str {
    if label.contains("深色") {
        "i-theme-dark"
    } else if label.contains("浅色") {
        "i-theme-light"
    } else {
        "i-theme-auto"
    }
}

/// 顶栏面包屑：`(父级, 当前页标题)`。
fn crumb(r: &Route) -> (&'static str, String) {
    match r {
        Route::Home => ("资料库", "首页".into()),
        Route::Now => ("播放", "正在播放".into()),
        Route::Albums => ("资料库", "专辑".into()),
        Route::AlbumsRecent => ("资料库", "最近添加".into()),
        Route::Artists => ("资料库", "艺术家".into()),
        Route::Genres => ("资料库", "风格".into()),
        Route::Tracks => ("资料库", "曲目".into()),
        Route::Favorites => ("资料库", "收藏".into()),
        Route::History => ("资料库", "最近播放".into()),
        Route::Folders { .. } => ("资料库", "文件夹".into()),
        Route::Scrape => ("管理", "刮削".into()),
        Route::Online => ("在线", "搜索".into()),
        Route::OnlinePlaylist { .. } => ("在线", "歌单".into()),
        Route::Settings(_) => ("管理", "设置".into()),
        Route::Downloads => ("管理", "下载".into()),
        Route::Logs => ("管理", "日志".into()),
        Route::Album(_) => ("资料库", "专辑".into()),
        Route::Artist(_) => ("资料库", "艺术家".into()),
        Route::Playlists => ("资料库", "歌单".into()),
        Route::Playlist(_) => ("资料库", "歌单".into()),
        Route::Search(_) => ("资料库", "搜索".into()),
    }
}

/// browse 栏：资料库导航（带计数）+ 专辑分节（可筛选，前 60 张）+ 底部统计。
#[component]
fn Browse(s: Store, counts: NavCounts) -> impl IntoView {
    let filter = RwSignal::new(String::new());
    // None = 加载中 / 失败；Some(Ok(list)) = 已排序的全量列表。
    let albums: RwSignal<Option<Result<Vec<api::Album>, ()>>> = RwSignal::new(None);
    Effect::new(move |_| {
        let _ = s.reload.get();
        if s.auth.get() != Auth::LoggedIn {
            albums.set(None);
            return;
        }
        leptos::task::spawn_local(async move {
            let r = api::albums("").await.map(|l| {
                let mut items = l.items;
                items.sort_by(|a, b| {
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
                items
            });
            albums.set(Some(r.map_err(|_| ())));
        });
    });

    let rows = move || {
        match albums.get() {
            None => view! { <div class="ty-browse-empty">"正在加载专辑…"</div> }.into_any(),
            Some(Err(())) => {
                view! { <div class="ty-browse-empty">"专辑列表加载失败"</div> }.into_any()
            }
            Some(Ok(list)) => {
                let f = filter.get().trim().to_lowercase();
                let mut shown: Vec<api::Album> = list
                    .iter()
                    .filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f))
                    .cloned()
                    .collect();
                if shown.is_empty() {
                    let msg = if list.is_empty() {
                        "曲库还没有专辑"
                    } else {
                        "没有匹配的专辑"
                    };
                    return view! { <div class="ty-browse-empty">{msg}</div> }.into_any();
                }
                shown.truncate(60);
                shown
                    .into_iter()
                    .map(|a| browse_album_row(a, s))
                    .collect_view()
                    .into_any()
            }
        }
    };

    let album_count = move || match albums.get() {
        Some(Ok(list)) => list.len().to_string(),
        _ => "—".to_string(),
    };
    let foot = move || match counts.get() {
        Some(c) => format!("{} 首 · {} 张专辑", c.0, c.1),
        None => String::new(),
    };

    view! {
        <aside class="ty-browse" aria-label="资料库浏览器">
            <div class="ty-browse-head">
                <span class="ty-browse-title">"资料库"</span>
                <button
                    class="ty-browse-add"
                    title="新建歌单"
                    aria-label="新建歌单"
                    on:click=move |_| {
                        s.prompt(
                            "新建歌单",
                            "给新歌单起个名字",
                            "",
                            "歌单名称",
                            "创建",
                            move |name| {
                                let name = name.trim().to_string();
                                if name.is_empty() {
                                    crate::state::toast_err("歌单名称不能为空");
                                    return;
                                }
                                leptos::task::spawn_local(async move {
                                    match api::create_playlist(&name, &[]).await {
                                        Ok(_) => {
                                            crate::state::toast("歌单已创建");
                                            s.reload.update(|n| *n += 1);
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                });
                            },
                        );
                    }
                >
                    <Icon name="i-plus" />
                </button>
            </div>
            <div class="ty-browse-filter">
                <Icon name="i-search" />
                <input
                    type="search"
                    placeholder="筛选…"
                    aria-label="筛选专辑"
                    prop:value=move || filter.get()
                    on:input=move |ev| filter.set(event_target_value(&ev))
                />
            </div>
            <nav class="ty-nav ty-browse-nav" aria-label="资料库导航">
                <div class="ty-nav-group">
                    <div class="ty-nav-title">"浏览"</div>
                    {nav_item("#/home", "i-home", "首页", s)}
                    {nav_item_count("#/tracks", "i-music", "曲目", s, counts, |c| c.0)}
                    {nav_item("#/favorites", "i-heart", "收藏", s)}
                    {nav_item("#/history", "i-history", "最近播放", s)}
                    <Show when=move || s.admin.get()>
                        {nav_item("#/folders", "i-folder", "文件夹", s)}
                    </Show>
                    {nav_item("#/online", "i-cloud", "在线音乐", s)}
                </div>
                <Show when=move || s.admin.get()>
                    <div class="ty-nav-group">
                        <div class="ty-nav-title">"管理"</div>
                        {NAV_ADMIN
                            .iter()
                            .map(|(href, icon, label, _)| nav_item(*href, *icon, *label, s))
                            .collect_view()}
                    </div>
                </Show>
            </nav>
            <div class="ty-browse-sec">
                <span class="ty-browse-sec-t">
                    {move || {
                        let f = filter.get();
                        let f = f.trim();
                        if f.is_empty() {
                            "专辑".to_string()
                        } else {
                            format!("专辑 · {}", f)
                        }
                    }}
                </span>
                <span class="ty-browse-sec-n">{album_count}</span>
            </div>
            <div class="ty-browse-albums">{rows}</div>
            <div class="ty-browse-foot">{foot}</div>
        </aside>
    }
}

/// browse 专辑行：14px 封面 + 名称 + 右侧曲目数，点击跳 `#/album/{id}` 并收起窄屏抽屉。
fn browse_album_row(a: api::Album, s: Store) -> impl IntoView {
    let href = format!("#/album/{}", util::enc(&a.id));
    let name = a.name.clone();
    let title = if a.name.trim().is_empty() {
        "未命名专辑".to_string()
    } else {
        a.name.clone()
    };
    let cov = util::album_cover(&a);
    let n = a.track_count;
    let on_id = a.id.clone();
    let has_cover = !cov.is_empty();
    view! {
        <a
            class="ty-browse-album"
            class:on=move || matches!(s.route.get(), Route::Album(ref x) if *x == on_id)
            href=href
            title=title
            on:click=move |_| s.sidebar.set(false)
        >
            <span class="ty-browse-cov">
                {has_cover
                    .then(|| view! { <img src=cov.clone() alt="" loading="lazy" /> })}
                {(!has_cover)
                    .then(|| view! { <Icon name="i-album" /> })}
            </span>
            <span class="ty-browse-name">{name}</span>
            <span class="ty-browse-n">{n}</span>
        </a>
    }
}

/// 普通导航项。
fn nav_item(href: &'static str, icon: &'static str, label: &'static str, s: Store) -> impl IntoView {
    view! {
        <a
            class="ty-nav-item"
            class:on=move || nav_key(&s.route.get()) == href
            href=href
            on:click=move |_| s.sidebar.set(false)
        >
            <Icon name=icon />
            <span class="ty-nav-txt">{label}</span>
        </a>
    }
}

/// 图标轨导航项：只画图标，名称走 title / aria-label。
fn rail_item(href: &'static str, icon: &'static str, label: &'static str, s: Store) -> impl IntoView {
    view! {
        <a
            class="ty-rail-item"
            class:on=move || nav_key(&s.route.get()) == href
            href=href
            title=label
            aria-label=label
            on:click=move |_| s.sidebar.set(false)
        >
            <Icon name=icon />
        </a>
    }
}

/// 带右侧计数的导航项（曲目 / 专辑 / 艺术家）。
fn nav_item_count(
    href: &'static str,
    icon: &'static str,
    label: &'static str,
    s: Store,
    counts: NavCounts,
    pick: fn((i64, i64, i64)) -> i64,
) -> impl IntoView {
    let num = move || counts.get().map(|c| fmt_count(pick(c)));
    view! {
        <a
            class="ty-nav-item"
            class:on=move || nav_key(&s.route.get()) == href
            href=href
            on:click=move |_| s.sidebar.set(false)
        >
            <Icon name=icon />
            <span class="ty-nav-txt">{label}</span>
            <Show when=move || num().is_some() fallback=|| ()>
                <span class="ty-nav-count">{move || num().unwrap_or_default()}</span>
            </Show>
        </a>
    }
}

/// 计数显示：四位数起压成 `1.2k` / `12.3k`，百万起 `1.2M`，保持侧栏一行不溢出。
fn fmt_count(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// `.ty-main` 滚动回调：离顶超过 4px 就给顶栏加 `.scrolled`，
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
                aria-label="搜索曲目、专辑或艺术家"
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
