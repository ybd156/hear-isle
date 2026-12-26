//! 哈希路由。顺序即优先级（与 `tingyu/web/js/router.js` 的 routes 表一致）。

use leptos::prelude::*;

use wasm_bindgen::JsCast;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    /// 「正在播放」全屏页（`#/now`，t159）
    Now,
    AlbumsRecent,
    Albums,
    Artists,
    Genres,
    Tracks,
    Favorites,
    History,
    Folders { root: String, path: String },
    Scrape,
    Online,
    /// 榜单独立页（`#/charts`，侧栏「在线 → 榜单」入口）
    Charts,
    /// 在线歌单/榜单详情：`#/online/pl/<id>?source=<source>`
    OnlinePlaylist { source: String, id: String },
    Settings(String),
    Downloads,
    Logs,
    Album(String),
    Artist(String),
    /// 歌单列表页（`#/playlists`，侧栏「歌单」入口）
    Playlists,
    Playlist(String),
    Search(String),
}

impl Default for Route {
    fn default() -> Self {
        Route::Home
    }
}

/// 管理类页面：非管理员即便手敲 hash 也不许进（侧栏也不给入口）。
/// 口径：凡是「改库 / 动磁盘 / 调在线源 / 看服务端日志」的页面都算管理，
/// 纯播放与浏览（首页、专辑、艺术家、曲目、收藏、歌单、最近、在线搜索）不算。
pub fn admin_only(r: &Route) -> bool {
    matches!(
        r,
        Route::Folders { .. } | Route::Scrape | Route::Downloads | Route::Logs | Route::Settings(_)
    )
}

fn rest_after<'a>(h: &'a str, prefix: &str) -> Option<&'a str> {
    h.strip_prefix(prefix)
}

/// `#/folders?root=x&path=y` 的 query 解析
fn query_pairs(q: &str) -> Vec<(String, String)> {
    q.trim_start_matches('?')
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let mut it = kv.splitn(2, '=');
            let k = it.next().unwrap_or("").to_string();
            let v = it.next().unwrap_or("");
            (k, js_sys::decode_uri_component(v).ok().and_then(|s| s.as_string()).unwrap_or_else(|| v.to_string()))
        })
        .collect()
}

pub fn parse(hash: &str) -> Route {
    let h = hash.trim_start_matches('#');
    if h.is_empty() || h == "/" {
        return Route::Home;
    }
    // `#/now` 精确匹配（别让 `/nowhere` 之类被吃掉）
    if h == "/now" || h.starts_with("/now?") {
        return Route::Now;
    }
    // 前缀匹配，长前缀优先（与 JS routes 表顺序等价）
    if h.starts_with("/albums?sort=recent") {
        return Route::AlbumsRecent;
    }
    if h.starts_with("/albums") {
        return Route::Albums;
    }
    if h.starts_with("/artists") {
        return Route::Artists;
    }
    if h.starts_with("/genres") {
        return Route::Genres;
    }
    if h.starts_with("/tracks") {
        return Route::Tracks;
    }
    if h.starts_with("/favorites") {
        return Route::Favorites;
    }
    if h.starts_with("/history") {
        return Route::History;
    }
    if let Some(rest) = rest_after(h, "/folders") {
        let q = query_pairs(rest);
        let get = |k: &str| {
            q.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        return Route::Folders { root: get("root"), path: get("path") };
    }
    if h.starts_with("/scrape") {
        return Route::Scrape;
    }
    // 榜单独立入口（先于 `/online` 的判断，避免被前缀吞掉）
    if h == "/charts" || h.starts_with("/charts?") || h.starts_with("/charts/") {
        return Route::Charts;
    }
    if let Some(rest) = rest_after(h, "/online/pl/") {
        let (idpart, q) = match rest.split_once('?') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        let source = q
            .map(query_pairs)
            .unwrap_or_default()
            .into_iter()
            .find(|(k, _)| k == "source")
            .map(|(_, v)| v)
            .unwrap_or_default();
        return Route::OnlinePlaylist { source, id: decode(idpart) };
    }
    // 旧链接 `#/online/playlist?source=&id=`（t167 的卡片 href）
    if let Some(rest) = rest_after(h, "/online/playlist") {
        let q = query_pairs(rest);
        let get = |k: &str| {
            q.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let id = get("id");
        if !id.is_empty() {
            return Route::OnlinePlaylist { source: get("source"), id };
        }
    }
    if h.starts_with("/online") {
        return Route::Online;
    }
    if let Some(rest) = rest_after(h, "/settings") {
        let g = rest.trim_start_matches('/');
        let g = g.split('?').next().unwrap_or("");
        // 空分组交给 SettingsPage 按当前账号权限选默认页（管理员 → 通用，
        // 普通用户 → 账号）。这里不能再写死旧分组 "server"，否则普通用户
        // 点侧栏「设置」会直接看到「没有权限」。
        return Route::Settings(g.to_string());
    }
    if h.starts_with("/downloads") {
        return Route::Downloads;
    }
    if h.starts_with("/logs") {
        return Route::Logs;
    }
    if let Some(rest) = rest_after(h, "/album/") {
        return Route::Album(decode(rest));
    }
    if let Some(rest) = rest_after(h, "/artist/") {
        return Route::Artist(decode(rest));
    }
    if h.starts_with("/playlists") {
        return Route::Playlists;
    }
    if let Some(rest) = rest_after(h, "/playlist/") {
        return Route::Playlist(decode(rest));
    }
    if let Some(rest) = rest_after(h, "/search/") {
        return Route::Search(decode(rest));
    }
    Route::Home
}

fn decode(s: &str) -> String {
    let s = s.split('?').next().unwrap_or("");
    js_sys::decode_uri_component(s)
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| s.to_string())
}

pub fn hash_of(r: &Route) -> String {
    match r {
        Route::Home => "#/home".into(),
        Route::Now => "#/now".into(),
        Route::AlbumsRecent => "#/albums?sort=recent".into(),
        Route::Albums => "#/albums".into(),
        Route::Artists => "#/artists".into(),
        Route::Genres => "#/genres".into(),
        Route::Tracks => "#/tracks".into(),
        Route::Favorites => "#/favorites".into(),
        Route::History => "#/history".into(),
        Route::Folders { root, path } => {
            if root.is_empty() && path.is_empty() {
                "#/folders".into()
            } else {
                format!(
                    "#/folders?root={}&path={}",
                    crate::util::enc(root),
                    crate::util::enc(path)
                )
            }
        }
        Route::Scrape => "#/scrape".into(),
        Route::Online => "#/online".into(),
        Route::Charts => "#/charts".into(),
        Route::OnlinePlaylist { source, id } => {
            if source.is_empty() {
                format!("#/online/pl/{}", crate::util::enc(id))
            } else {
                format!(
                    "#/online/pl/{}?source={}",
                    crate::util::enc(id),
                    crate::util::enc(source)
                )
            }
        }
        Route::Settings(g) => format!("#/settings/{g}"),
        Route::Downloads => "#/downloads".into(),
        Route::Logs => "#/logs".into(),
        Route::Album(id) => format!("#/album/{}", crate::util::enc(id)),
        Route::Artist(id) => format!("#/artist/{}", crate::util::enc(id)),
        Route::Playlists => "#/playlists".into(),
        Route::Playlist(id) => format!("#/playlist/{}", crate::util::enc(id)),
        Route::Search(q) => format!("#/search/{}", crate::util::enc(q)),
    }
}

/// 侧栏高亮的「归属路由前缀」
pub fn nav_key(r: &Route) -> &'static str {
    match r {
        Route::Home => "#/home",
        Route::Now => "#/now",
        Route::Favorites => "#/favorites",
        Route::History => "#/history",
        Route::Albums | Route::AlbumsRecent | Route::Album(_) => "#/albums",
        Route::Artists | Route::Artist(_) => "#/artists",
        Route::Genres => "#/genres",
        Route::Tracks => "#/tracks",
        Route::Folders { .. } => "#/folders",
        Route::Charts => "#/charts",
        Route::Online | Route::OnlinePlaylist { .. } => "#/online",
        Route::Downloads => "#/downloads",
        Route::Logs => "#/logs",
        Route::Scrape => "#/scrape",
        Route::Settings(_) => "#/settings",
        Route::Playlists | Route::Playlist(_) => "#/playlists",
        Route::Search(_) => "#/search",
    }
}

/// 路由变化前把主滚动容器 `.ty-main` 归零。
///
/// `route.set` 会同步重渲染新页面，而 app.rs 里那个 `Effect` 要到微任务才跑：
/// 新页面先按旧滚动位置挂载（内容短时视口里只剩一片空白 / 半截内容），下一拍才被
/// 拉回顶部 —— 正是反馈里的「先空白像被拉下来，然后又拉上去」。先归零再切路由，
/// 新页面第一帧就落在顶部。app.rs 的 Effect 保留作初始挂载与其它入口的兜底。
fn reset_main_scroll() {
    if let Some(el) = crate::util::doc().query_selector(".ty-main").ok().flatten() {
        el.set_scroll_top(0);
    }
}

/// 监听 `hashchange`，把新路由写进 store。
pub fn install(route: RwSignal<Route>) {
    let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
        let h = crate::util::current_hash();
        let r = parse(&h);
        if route.get_untracked() != r {
            // 先归零再切路由（见 reset_main_scroll 的注释）：新页面别先在旧滚动位置挂一帧。
            reset_main_scroll();
            route.set(r);
        }
    });
    let _ = crate::util::win()
        .add_event_listener_with_callback("hashchange", cb.as_ref().unchecked_ref());
    // 首次同步
    route.set(parse(&crate::util::current_hash()));
    cb.forget();
}
