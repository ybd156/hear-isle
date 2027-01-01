//! 根组件与布局壳：单一左栏资料库工作台。
//!
//! ```text
//! ┌──────────────┬───────────────────────────────┬───────────────┐
//! │ 228 sidebar  │ 顶栏 44px（面包屑 · 搜索 · 用户）│               │
//! │ 品牌          ├───────────────────────────────┤  inspector    │
//! │ 分组导航(带计数) │ 主区（根内容滚动）               │  360px        │
//! │ 歌单分节       │                               │  正在播放      │
//! ├──────────────┴───────────────────────────────┴───────────────┤
//! │ 播放条 64px（fixed，left = 228）                                 │
//! └───────────────────────────────────────────────────────────────┘
//! ```
//!
//! - 左侧栏合并为单列：品牌 + 分组导航（资料库 / 在线 / 管理，带计数）+ 歌单分节；
//!   管理员段仅在 `s.admin` 为真时渲染，普通用户看不到任何管理痕迹。
//! - 顶栏：面包屑（父 / 当前）+ 全局搜索 + 用户区。
//! - 检查器：`components::inspector::Inspector`。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api;
use crate::components::ambient::AmbientBackdrop;
use crate::components::dialog::DialogHost;
use crate::components::drawers::LyricsDrawer;
use crate::components::icons::{BrandDot, Icon};
use crate::components::inspector::Inspector;
use crate::components::player_bar::PlayerBar;
use crate::components::toast::Toast;
use crate::components::track_menu::TrackMenuHost;
use crate::router::{admin_only, nav_key, Route};
use crate::state::{store, Auth, Store};
use crate::theme;
use crate::util::{self, navigate};
use crate::views;

/// 资料库分组导航项：(路由, 图标, 文案, 仅管理员)
const NAV_LIB: &[(&str, &str, &str, bool)] = &[
    ("#/home", "i-home", "首页", false),
    ("#/albums", "i-album", "专辑", false),
    ("#/artists", "i-artist", "歌手", false),
    ("#/tracks", "i-music", "歌曲", false),
    ("#/favorites", "i-heart", "收藏", false),
    ("#/playlists", "i-queue", "歌单", false),
    ("#/history", "i-history", "最近播放", false),
    ("#/folders", "i-folder", "文件夹", true),
];

/// 在线分组导航项
const NAV_ONLINE: &[(&str, &str, &str, bool)] = &[
    ("#/online", "i-cloud", "在线", false),
    ("#/charts", "i-sparkle", "榜单", false),
];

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
    // 音效全局信号必须在 App 根部先创建，避免首次在检查器/浮层的 Show 子 owner 中创建后随卸载被 dispose。
    crate::audio_fx::init_signals();
    // t160：登录态是三态（Unknown / LoggedOut / LoggedIn）。`logged` 只看信号，
    // 不再从 `user` 是否有值推断——那会让「还没判定完」被当成「未登录」，
    // 刷新时先画登录页再切主界面（闪一下）。
    let logged = move || s.auth.get() == Auth::LoggedIn;
    // 初次运行引导：全新安装第一次打开时，登录页的位置先展示设置向导。
    let need_setup = move || s.setup.get().map(|x| x.pending).unwrap_or(false);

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

    // 下载完成 → 自动刷新侧栏计数与曲库列表（反馈第 13 项）。
    // 下载入库发生在服务端后台线程，前端没有回调；这里全局盯住下载队列：
    // 有活动任务（排队 + 下载中 + 被全局暂停挂起）时 2s 探一次 `/api/downloads?limit=1`，
    // 空闲时 5s 探一次。看到「空闲 → 有活动」或「有活动 → 归零」都 bump `s.reload`；
    // 归零后再对比 `/api/stats` 的曲目数基线，入库稍晚落地时补一次刷新；
    // 空闲期基线变化同样刷新并 `sync_local_queue`（覆盖两次空闲轮询之间完成的下载）。
    // 不依赖用户停留在哪个页面，也不依赖各下载入口是否记得 bump。
    Effect::new(move |_| {
        if s.auth.get() != Auth::LoggedIn {
            return;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_cleanup = std::sync::Arc::clone(&stop);
        on_cleanup(move || {
            stop_cleanup.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        leptos::task::spawn_local(async move {
            // 基线：当前曲目数。下载入库后 /api/stats.tracks 会 +1。
            let mut baseline: Option<i64> = api::stats().await.ok().map(|st| st.tracks);
            let mut was_active = false;
            // 队列归零后还要观察几拍（入库比任务结束略晚）。
            let mut settle_ticks: u8 = 0;
            let mut idle_ticks: u32 = 0;
            let mut failures: u32 = 0;
            // 之前（含上次会话）已经下载好的在线曲目：队列里还是虚拟在线曲目就换成本地。
            crate::logic::online::sync_local_queue(s);
            loop {
                let wait = if was_active || settle_ticks > 0 {
                    2_000
                } else {
                    5_000
                };
                gloo_timers::future::TimeoutFuture::new(wait).await;
                if stop.load(std::sync::atomic::Ordering::Relaxed)
                    || s.auth.get_untracked() != Auth::LoggedIn
                {
                    return;
                }
                match api::downloads(1).await {
                    Ok(v) => {
                        failures = 0;
                        let c = &v.counts;
                        let active = c.pending + c.running + c.paused > 0;
                        if active {
                            if !was_active {
                                // 新任务入队：让下载页 / 曲库立即反映（不依赖入口是否 bump）。
                                s.reload.update(|n| *n += 1);
                            }
                            was_active = true;
                            settle_ticks = 0;
                            idle_ticks = 0;
                        } else if was_active {
                            // 队列刚归零：任务结束 → 刷新侧栏计数与当前列表。
                            was_active = false;
                            idle_ticks = 0;
                            s.reload.update(|n| *n += 1);
                            // 下载完成：同一首在线曲目若还在队列里，换成本地曲目（反馈 2）。
                            crate::logic::online::sync_local_queue(s);
                            let changed = match api::stats().await {
                                Ok(st) => {
                                    let ch = baseline.map(|b| b != st.tracks).unwrap_or(true);
                                    baseline = Some(st.tracks);
                                    ch
                                }
                                Err(_) => false,
                            };
                            // 曲目数还没变（入库可能稍晚）：接下来几拍继续对比基线。
                            settle_ticks = if changed { 0 } else { 6 };
                        } else if settle_ticks > 0 {
                            settle_ticks -= 1;
                            // 入库可能比任务终态晚一拍：观察期每拍都再看一遍队列。
                            crate::logic::online::sync_local_queue(s);
                            if let Ok(st) = api::stats().await {
                                let changed = baseline.map(|b| b != st.tracks).unwrap_or(true);
                                baseline = Some(st.tracks);
                                if changed {
                                    settle_ticks = 0;
                                    s.reload.update(|n| *n += 1);
                                }
                            }
                        } else {
                            // 空闲：每 2 拍（约 10s）校准一次曲目数基线。若有变化——极快的
                            // 下载在两拍之间就跑完、其它客户端下载入库、扫描 / 删歌——也顺手
                            // bump 一次让侧栏与列表保持同步，并把队列里的虚拟在线曲目换成本地
                            // （极快下载时 was_active 从未翻转为 true，归零分支不会执行）。
                            idle_ticks = idle_ticks.wrapping_add(1);
                            if idle_ticks % 2 == 0 {
                                if let Ok(st) = api::stats().await {
                                    if baseline.is_none() {
                                        // 启动首拍 stats() 失败时基线缺失：首次成功取到
                                        // 基线也补一次队列本地化，别让已下载曲目一直停在
                                        // 虚拟在线形态。
                                        baseline = Some(st.tracks);
                                        crate::logic::online::sync_local_queue(s);
                                    } else if crate::logic::online::idle_tracks_changed(
                                        &mut baseline,
                                        st.tracks,
                                    ) {
                                        s.reload.update(|n| *n += 1);
                                        crate::logic::online::sync_local_queue(s);
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => {
                        failures = failures.saturating_add(1);
                        // 连续失败就放慢到 10s 一拍，别一直打；下一拍自动恢复。
                        if failures >= 2 {
                            gloo_timers::future::TimeoutFuture::new(10_000).await;
                            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                                return;
                            }
                        }
                    }
                }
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
        // 设置页所有登录用户都能进：至少可以自助改密与看「关于」，
        // 其余分组在页面内按 perms 逐个把关。
        let settings_ok = matches!(r, Route::Settings(_));
        if admin_only(&r) && !s.admin.get() && !settings_ok {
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
            fallback=move || {
                view! {
                    <div class="ty-login-page">
                        {move || {
                            if need_setup() {
                                view! { <views::setup::SetupWizard /> }.into_any()
                            } else {
                                view! { <views::login::Login /> }.into_any()
                            }
                        }}
                    </div>
                }
            }
        >
        <div
            class="ty-shell"
            class:side-open=move || s.sidebar.get()
            class:now-open=move || matches!(s.route.get(), Route::Now)
            class:insp-open=move || crate::components::inspector::insp_open().get()
        >
            <AmbientBackdrop s=s />

            // ---- 1. 单一左侧栏：品牌 + 分组导航（带计数）+ 专辑分节 ---------
            <Browse s=s counts=counts />
            <div
                class="ty-side-scrim"
                aria-hidden="true"
                on:click=move |_| s.sidebar.set(false)
            ></div>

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
                    <a
                        class="icon-btn ty-m-search"
                        href="#/search/"
                        title="搜索"
                        aria-label="搜索曲库"
                    >
                        <Icon name="i-search" />
                    </a>
                    <crate::components::top_tools::TopTools />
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

            // ---- 5. inspector：360px 固定宽度正在播放检查器 -----------------
            <Inspector />

            <PlayerBar />
            <MobileTabBar s=s counts=counts />
            <Show when=move || crate::components::inspector::insp_open().get() fallback=|| ()>
                <button
                    type="button"
                    class="insp-backdrop"
                    aria-label="关闭检查器"
                    tabindex="-1"
                    on:click=move |_| crate::components::inspector::close_inspector()
                ></button>
            </Show>
            <LyricsDrawer />
            <views::now::SwapPanel />
            <crate::audio_fx::FxPanel />
            <crate::components::update_modal::UpdateModalHost />
            <DialogHost />
            <TrackMenuHost />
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
        Route::Artists => ("资料库", "歌手".into()),
        Route::Genres => ("资料库", "风格".into()),
        Route::Tracks => ("资料库", "歌曲".into()),
        Route::Favorites => ("资料库", "收藏".into()),
        Route::History => ("资料库", "最近播放".into()),
        Route::Folders { .. } => ("资料库", "文件夹".into()),
        Route::Scrape => ("管理", "刮削".into()),
        Route::Online => ("在线", "搜索".into()),
        Route::Charts => ("在线", "榜单".into()),
        Route::OnlinePlaylist { .. } => ("在线", "歌单".into()),
        Route::Settings(_) => ("管理", "设置".into()),
        Route::Downloads => ("管理", "下载".into()),
        Route::Logs => ("管理", "日志".into()),
        Route::Album(_) => ("资料库", "专辑".into()),
        Route::Artist(_) => ("资料库", "歌手".into()),
        Route::Playlists => ("资料库", "歌单".into()),
        Route::Playlist(_) => ("资料库", "歌单".into()),
        Route::Search(_) => ("资料库", "搜索".into()),
    }
}

/// browse 栏：资料库导航（带计数）+ 歌单分节（可筛选，前 60 个）+ 底部统计。
#[component]
fn Browse(s: Store, counts: NavCounts) -> impl IntoView {
    let filter = RwSignal::new(String::new());
    let theme_label = RwSignal::new(theme::label());
    // None = 加载中；Some(Ok(list)) = 已排序的全量歌单；Some(Err(())) = 加载失败。
    let playlists: RwSignal<Option<Result<Vec<api::Playlist>, ()>>> = RwSignal::new(None);
    Effect::new(move |_| {
        let _ = s.reload.get();
        if s.auth.get() != Auth::LoggedIn {
            playlists.set(None);
            return;
        }
        leptos::task::spawn_local(async move {
            let r = api::playlists().await.map(|l| {
                let mut items = l.items;
                items.sort_by(|a, b| {
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
                items
            });
            playlists.set(Some(r.map_err(|_| ())));
        });
    });

    let rows = move || {
        match playlists.get() {
            None => view! { <div class="ty-browse-empty">"正在加载歌单…"</div> }.into_any(),
            Some(Err(())) => {
                view! { <div class="ty-browse-empty">"歌单列表加载失败"</div> }.into_any()
            }
            Some(Ok(list)) => {
                let f = filter.get().trim().to_lowercase();
                let mut shown: Vec<api::Playlist> = list
                    .iter()
                    .filter(|p| f.is_empty() || p.name.to_lowercase().contains(&f))
                    .cloned()
                    .collect();
                if shown.is_empty() {
                    let msg = if list.is_empty() {
                        "还没有歌单，点右上角 + 新建"
                    } else {
                        "没有匹配的歌单"
                    };
                    return view! { <div class="ty-browse-empty">{msg}</div> }.into_any();
                }
                shown.truncate(60);
                shown
                    .into_iter()
                    .map(|p| browse_playlist_row(p, s))
                    .collect_view()
                    .into_any()
            }
        }
    };

    let playlist_count = move || match playlists.get() {
        Some(Ok(list)) => list.len().to_string(),
        _ => "—".to_string(),
    };
    let foot = move || match counts.get() {
        Some(c) => {
            let n = match playlists.get() {
                Some(Ok(list)) => list.len().to_string(),
                _ => "—".to_string(),
            };
            format!("{} 首 · {} 个歌单", c.0, n)
        }
        None => String::new(),
    };

    view! {
        <aside class="ty-browse" aria-label="主导航与资料库">
            <div class="ty-browse-head">
                <a
                    class="ty-brand"
                    href="#/home"
                    title="听屿 · 音乐库"
                    aria-label="听屿 · 音乐库"
                    on:click=move |_| s.sidebar.set(false)
                >
                    <BrandDot />
                    <span class="ty-brand-txt">
                        <span class="ty-brand-name">"听屿"</span>
                        <span class="ty-brand-sub">"音乐库"</span>
                    </span>
                </a>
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
            <nav class="ty-nav" aria-label="主导航">
                <div class="ty-nav-group">
                    <div class="ty-nav-title">"资料库"</div>
                    {NAV_LIB
                        .iter()
                        .filter(|(_, _, _, admin)| !*admin)
                        .map(|(href, icon, label, _)| match *href {
                            "#/albums" => {
                                nav_item_count(*href, *icon, *label, s, counts, |c| c.1)
                                    .into_any()
                            }
                            "#/artists" => {
                                nav_item_count(*href, *icon, *label, s, counts, |c| c.2)
                                    .into_any()
                            }
                            "#/tracks" => {
                                nav_item_count(*href, *icon, *label, s, counts, |c| c.0)
                                    .into_any()
                            }
                            _ => nav_item(*href, *icon, *label, s).into_any(),
                        })
                        .collect_view()}
                </div>
                <div class="ty-nav-group">
                    <div class="ty-nav-title">"在线"</div>
                    {NAV_ONLINE
                        .iter()
                        .map(|(href, icon, label, _)| nav_item(*href, *icon, *label, s))
                        .collect_view()}
                </div>
                <div class="ty-nav-group">
                    <div class="ty-nav-title">"管理"</div>
                    {move || {
                        let admin = s.admin.get();
                        let mut out = Vec::new();
                        if admin {
                            for (href, icon, label, a) in NAV_LIB {
                                if *a {
                                    out.push(nav_item(*href, *icon, *label, s).into_any());
                                }
                            }
                        }
                        for (href, icon, label, _) in NAV_ADMIN {
                            if admin || *href == "#/settings" {
                                out.push(nav_item(*href, *icon, *label, s).into_any());
                            }
                        }
                        out
                    }
                    .collect_view()}
                </div>
            </nav>
            <div class="ty-browse-filter">
                <Icon name="i-search" />
                <input
                    type="search"
                    placeholder="筛选…"
                    aria-label="筛选歌单"
                    prop:value=move || filter.get()
                    on:input=move |ev| filter.set(event_target_value(&ev))
                />
            </div>
            <div class="ty-browse-sec">
                <span class="ty-browse-sec-t">
                    {move || {
                        let f = filter.get();
                        let f = f.trim();
                        if f.is_empty() {
                            "歌单".to_string()
                        } else {
                            format!("歌单 · {}", f)
                        }
                    }}
                </span>
                <span class="ty-browse-sec-n">{playlist_count}</span>
            </div>
            <div class="ty-browse-albums">{rows}</div>
            <div class="ty-browse-foot">
                <span class="ty-browse-foot-txt">{foot}</span>
                <button
                    class="ty-browse-theme"
                    on:click=move |_| {
                        theme_label.set(theme::cycle());
                    }
                    title=move || format!("{}（点击切换）", theme_label.get())
                    aria-label=move || format!("切换主题，当前：{}", theme_label.get())
                >
                    {move || {
                        let name = theme_icon(theme_label.get());
                        view! { <Icon name=name /> }
                    }}
                </button>
            </div>
        </aside>
    }
}

/// browse 歌单行：14px 封面 + 名称 + 右侧曲目数，点击跳 `#/playlist/{id}` 并收起窄屏抽屉。
fn browse_playlist_row(p: api::Playlist, s: Store) -> impl IntoView {
    let href = format!("#/playlist/{}", util::enc(&p.id));
    let name = p.name.clone();
    let title = if p.name.trim().is_empty() {
        "未命名歌单".to_string()
    } else {
        p.name.clone()
    };
    let n = p.count() as i64;
    let has_cover = !p.cover.trim().is_empty();
    let cov = util::img_src(&p.cover);
    let on_id = p.id.clone();
    view! {
        <a
            class="ty-browse-album"
            class:on=move || matches!(s.route.get(), Route::Playlist(ref x) if *x == on_id)
            href=href
            title=title
            on:click=move |_| s.sidebar.set(false)
        >
            <span class="ty-browse-cov">
                {has_cover
                    .then(|| view! { <img src=cov.clone() alt="" loading="lazy" /> })}
                {(!has_cover)
                    .then(|| view! { <Icon name="i-queue" /> })}
            </span>
            <span class="ty-browse-name">{name}</span>
            <span class="ty-browse-n">{n}</span>
        </a>
    }
}

/// 导航项（图标 + 文案）。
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

/// 手机端底部标签栏：只在窄屏显示，按 Mobile Template 01 收口为
/// 首页 / 曲库 / 在线 / 我的 四个入口；下载管理收进「我的」。
/// 桌面端有完整侧栏，这一栏 display:none，不占布局。
#[component]
fn MobileTabBar(s: Store, counts: NavCounts) -> impl IntoView {
    let active = move |href: &'static str| {
        let r = s.route.get();
        match href {
            "#/home" => matches!(r, Route::Home),
            "#/tracks" => matches!(
                r,
                Route::Albums
                    | Route::AlbumsRecent
                    | Route::Artists
                    | Route::Genres
                    | Route::Tracks
                    | Route::Favorites
                    | Route::History
                    | Route::Playlists
                    | Route::Playlist(_)
                    | Route::Album(_)
                    | Route::Artist(_)
                    | Route::Folders { .. }
                    | Route::Search(_)
            ),
            "#/online" => matches!(
                r,
                Route::Online | Route::Charts | Route::OnlinePlaylist { .. }
            ),
            "#/settings" => matches!(r, Route::Settings(_) | Route::Downloads),
            _ => nav_key(&r) == href,
        }
    };
    let item = move |href: &'static str, icon: &'static str, label: &'static str| {
        view! {
            <a
                class="ty-tab"
                class:on=move || active(href)
                href=href
                on:click=move |_| s.sidebar.set(false)
            >
                <Icon name=icon />
                <span class="ty-tab-txt">{label}</span>
            </a>
        }
    };
    let _ = counts;
    view! {
        <nav class="ty-tabbar" aria-label="底部导航">
            {item("#/home", "i-home", "首页")}
            {item("#/tracks", "i-library", "曲库")}
            {item("#/online", "i-cloud", "在线")}
            {item("#/settings", "i-artist", "我的")}
        </nav>
    }
}

/// 带右侧数量徽标的导航项（专辑 / 艺术家 / 曲目）。
fn nav_item_count(
    href: &'static str,
    icon: &'static str,
    label: &'static str,
    s: Store,
    counts: NavCounts,
    pick: fn((i64, i64, i64)) -> i64,
) -> impl IntoView {
    view! {
        <a
            class="ty-nav-item"
            class:on=move || nav_key(&s.route.get()) == href
            href=href
            on:click=move |_| s.sidebar.set(false)
        >
            <Icon name=icon />
            <span class="ty-nav-txt">{label}</span>
            <span class="ty-nav-count">
                {move || counts.get().map(|c| fmt_count(pick(c))).unwrap_or_default()}
            </span>
        </a>
    }
}

/// 计数缩写：≥1_000_000 → 1.2M，≥1_000 → 3.4k。
fn fmt_count(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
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
        <div class="ty-search has-hist" role="search">
            <Icon name="i-search" />
            <input
                type="search"
                placeholder="搜索歌曲 / 专辑 / 歌手"
                aria-label="搜索歌曲、专辑或歌手"
                enterkeyhint="search"
                autocomplete="off"
                autocapitalize="off"
                spellcheck="false"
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
    // 窄屏隐藏了用户名和文字「退出」按钮，头像本身就是账号菜单的入口。
    let menu = RwSignal::new(false);
    // 判定中（乐观 LoggedIn、me 还没回来）先给一个占位名，避免右上角
    // 在「登录」链接与用户名之间跳一下。
    let name = move || s.user.get().unwrap_or_else(|| "…".to_string());
    view! {
        <Show
            when=move || s.auth.get() == Auth::LoggedIn
            fallback=|| view! { <a class="ty-btn ghost" href="#/login">"登录"</a> }
        >
            <div class="ty-user" class:menu-open=move || menu.get()>
                <button
                    class="ty-avatar ty-avatar-btn"
                    type="button"
                    title="账号"
                    aria-label="账号菜单"
                    aria-haspopup="menu"
                    aria-expanded=move || if menu.get() { "true" } else { "false" }
                    on:click=move |_| menu.update(|v| *v = !*v)
                >
                    {move || first_char(&name())}
                </button>
                <span class="ty-user-name">{name}</span>
                <Show when=move || !s.gateway.get() fallback=|| ()>
                    <button
                        class="ty-btn ghost ty-user-logout"
                        on:click=move |_| {
                            s.confirm("退出登录", "确定要退出当前账号吗？", "退出", false, move || {
                                crate::logic::account::logout(s);
                            });
                        }
                    >
                        "退出"
                    </button>
                </Show>
                <Show when=move || menu.get() fallback=|| ()>
                    <div class="ty-user-pop" role="menu" aria-label="账号">
                        <div class="ty-user-pop-head">
                            <span class="ty-avatar">{move || first_char(&name())}</span>
                            <span class="ty-user-pop-name">{name}</span>
                        </div>
                        <Show when=move || !s.gateway.get() fallback=|| view! {
                            <div class="ty-user-pop-note">"账号由飞牛 NAS 统一管理"</div>
                        }>
                            <button
                                class="ty-btn ghost ty-user-pop-logout"
                                role="menuitem"
                                on:click=move |_| {
                                    menu.set(false);
                                    s.confirm("退出登录", "确定要退出当前账号吗？", "退出", false, move || {
                                        crate::logic::account::logout(s);
                                    });
                                }
                            >
                                "退出登录"
                            </button>
                        </Show>
                    </div>
                </Show>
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
            Route::Charts => view! { <views::charts::ChartsPage /> }.into_any(),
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
