//! 在线视图：聚合搜索 / 歌单导入 / 试听 / 下载。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, OnlineItem};
use crate::components::icons::Icon;
use crate::components::pager::{clamp_page, page_count, Pager};
use crate::logic::online;
use crate::state::store;
use crate::util::{enc, fmt_dur, img_src};
use crate::components::state_view::{self, StateView, ViewState};
use crate::views::{Empty, ErrLine, PageHead, Spinner};
use crate::online_info;
use crate::play_status;
use crate::source;

/// 在线搜索上下文（sessionStorage）：记录上次搜索关键词。
/// 歌单详情页返回已改为 `#/online`（不带 `?q=`），避免自动回填旧关键词。
const SEARCH_Q_KEY: &str = "ty_online_q";
/// 搜索历史（localStorage，最多 8 条）。
const SEARCH_HIST_KEY: &str = "ty_online_hist";
/// 歌单搜索历史（localStorage，最多 8 条）：和曲目搜索分开记，互不污染。
const PL_HIST_KEY: &str = "ty_online_pl_hist";
/// 用户搜索历史（localStorage，最多 8 条）。
const USER_HIST_KEY: &str = "ty_online_user_hist";
/// 歌单链接解析历史（localStorage，最多 8 条）。
const LINK_HIST_KEY: &str = "ty_online_link_hist";
const SEARCH_HIST_MAX: usize = 8;
/// 搜索结果每页条数。
const SEARCH_PAGE_SIZE: usize = 30;
/// 搜索请求条数：服务端 `/api/online/search` 与流式接口都把 limit clamp 到 1..200。
const SEARCH_LIMIT: i64 = 200;
/// 歌单卡片「收藏 / 保存」的兜底超时：超时复位按钮并允许重试，避免一直卡在「保存中…」。
/// 千首歌单的拉取 + 批量入库可能超过 30s，给足 180s；真正完成后计时器会立即取消。
const CARD_OP_TIMEOUT_MS: u32 = 180_000;
/// 在线歌单/榜单详情页的每页条数由用户偏好决定（`crate::prefs::page_size()`，10/20/30/50/100）。
/// 详情页走服务端分页（`/api/online/playlist/tracks`）：每页只拉一页，
/// 不再一次把整张歌单拉下来（源站单次上限 1000 首，超长歌单会被截断）。
/// 「下载全部 / 保存为歌单 / 收藏」批量拉取整单时每批条数：
/// 与展示页大小解耦，保持 100 条/批，避免整单被拆成过多小请求。
const PL_BULK_PAGE_SIZE: usize = 100;
/// 在线用户搜索每页条数（服务端默认 20，上限 50）。
const USER_PAGE_SIZE: usize = 20;
/// 用户歌单列表每页条数（服务端默认 30，上限 100）。
const USER_PL_PAGE_SIZE: usize = 30;
/// 用户搜索前端超时兜底（毫秒）：超时后作废本次请求并复位 busy，允许重试。
const USER_SEARCH_TIMEOUT_MS: u32 = 20_000;
/// 歌单搜索前端超时兜底（毫秒）。
const PL_SEARCH_TIMEOUT_MS: u32 = 20_000;
/// 流式曲目搜索超时兜底（毫秒）：发起搜索后最长 25s 强制结束 loading。
const SEARCH_STREAM_TIMEOUT_MS: u32 = 25_000;

thread_local! {
    /// 当前在线页的「执行搜索」动作。`do_search` 是 `Rc<dyn Fn()>`（带取消句柄的流状态），
    /// 不是 Send，进不了响应式 children 闭包；放线程本地后，搜索历史胶囊的
    /// `on:click` 只调 `run_search()`，不捕获它。
    static SEARCH_ACTION: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
    /// 在线页最近一次曲目搜索结果快照：从歌单详情返回时直接恢复，不重新发一遍搜索。
    static LAST_SEARCH: std::cell::RefCell<Option<SearchCache>> =
        const { std::cell::RefCell::new(None) };
    /// 在线页最近一次「搜歌单」结果快照：从歌单详情返回（`?tab=pls&q=…`）时恢复
    /// 结果与滚动位置，不重新搜索。
    static LAST_PL_SEARCH: std::cell::RefCell<Option<PlSearchCache>> =
        const { std::cell::RefCell::new(None) };
    /// 榜单/歌单详情前端缓存：key = `source:id`。进入详情页先渲染缓存，
    /// 再后台静默刷新；点「刷新」才带 `fresh=1` 强制回源。
    static CHART_CACHE: std::cell::RefCell<std::collections::HashMap<String, api::OnlineChart>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// 歌单首屏预热首数：由 `/api/online/metrics` 的 `effectiveAhead` 自适应，
    /// 默认 4（当前首 + 后 3 首）。放在线程本地，跨路由保留最近一次观测值。
    static WARM_PREFETCH: RwSignal<usize> = RwSignal::new(4);
    /// 歌单曲目分页缓存：key = `source:id:offset`。进入详情页/翻页先用它即时渲染，
    /// 再后台静默刷新（内容相同不 set）。
    static TRACKS_CACHE: std::cell::RefCell<
        std::collections::HashMap<String, api::OnlinePlaylistTracksPage>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// 正在路上的分页请求 key（`source:id:limit:offset`）：预取与翻页命中同一页时
    /// 复用已在路上的请求，不再重复打服务端。
    static TRACKS_INFLIGHT: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

/// 曲目搜索的最后结果（进歌单详情再返回时复用，避免「返回又刷新一遍」）。
#[derive(Clone, Default)]
struct SearchCache {
    term: String,
    items: Vec<OnlineItem>,
    blocks: Vec<api::SourceBlock>,
    stream_errs: Vec<(String, String, String)>,
    done: Option<(usize, i64, bool)>,
    errors: Vec<String>,
    page: usize,
}

/// 歌单搜索的最后结果（进歌单详情再返回时复用）。
#[derive(Clone, Default)]
struct PlSearchCache {
    term: String,
    hits: Vec<(String, api::OnlineItem)>,
    searched: bool,
    err: String,
    scroll: f64,
}

fn run_search() {
    let f = SEARCH_ACTION.with(|c| c.borrow().clone());
    if let Some(f) = f {
        f();
    }
}

fn chart_cache_key(source: &str, id: &str) -> String {
    format!("{source}:{id}")
}

/// 比较两份榜单/歌单详情是否「内容相同」：相同就不 set 信号，避免重绘和滚动跳动。
fn same_chart(a: &api::OnlineChart, b: &api::OnlineChart) -> bool {
    a.name == b.name
        && a.cover == b.cover
        && a.items.len() == b.items.len()
        && a.items.iter().zip(b.items.iter()).all(|(x, y)| {
            x.source == y.source
                && x.id == y.id
                && x.name == y.name
                && x.singer == y.singer
                && x.album == y.album
                && x.cover == y.cover
                && x.duration == y.duration
                && x.quality == y.quality
                && x.ext == y.ext
                && local_marker(x) == local_marker(y)
        })
}

/// 分页缓存 key 带上每页条数：同一歌单在 10/30/50 条每页之间切换互不串页。
fn page_cache_key(source: &str, id: &str, limit: usize, offset: usize) -> String {
    format!("{source}:{id}:{limit}:{offset}")
}

fn page_cache_get(
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
) -> Option<api::OnlinePlaylistTracksPage> {
    TRACKS_CACHE.with(|c| {
        c.borrow()
            .get(&page_cache_key(source, id, limit, offset))
            .cloned()
    })
}

fn page_cache_put(
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
    p: api::OnlinePlaylistTracksPage,
) {
    TRACKS_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        // 简单容量上限：避免长时间逛不同歌单时页缓存无限增长。
        if m.len() >= 240 {
            m.clear();
        }
        m.insert(page_cache_key(source, id, limit, offset), p);
    });
}

fn inflight_has(key: &str) -> bool {
    TRACKS_INFLIGHT.with(|s| s.borrow().contains(key))
}

/// 标记 key 在途；已在途返回 false（调用方不再重复请求）。
fn inflight_insert(key: &str) -> bool {
    TRACKS_INFLIGHT.with(|s| s.borrow_mut().insert(key.to_string()))
}

fn inflight_remove(key: &str) {
    TRACKS_INFLIGHT.with(|s| {
        s.borrow_mut().remove(key);
    });
}

/// 在途标记的 RAII 守卫：请求结束（含提前 return / 被取消）时自动移除标记。
struct InflightGuard {
    key: String,
    active: bool,
}

impl InflightGuard {
    fn new(key: String, active: bool) -> Self {
        Self { key, active }
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if self.active {
            inflight_remove(&self.key);
        }
    }
}

/// 条目上的本地下载标识（服务端 annotate_local_items 补的字段）。
/// 下载完成后同一首在线曲目会从无到有，刷新页时必须感知到它变化。
fn local_marker(it: &OnlineItem) -> (bool, String, String) {
    let flag = it
        .rest
        .get("local")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let path = it
        .rest
        .get("localPath")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let lid = it
        .rest
        .get("localId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    (flag, path, lid)
}

/// 歌单行 `<For>` key：把本地标识编进去，下载完成后这一行才会重建出徽标。
fn playlist_row_key(it: &OnlineItem, idx: usize) -> String {
    let (local, path, lid) = local_marker(it);
    format!(
        "{}:{}:{idx}:{}:{lid}:{path}",
        it.source,
        it.id,
        if local { 1 } else { 0 }
    )
}

/// 当前已渲染的一页与刚拿到的页是否一致（一致就不 set，避免重绘/滚动跳动）。
fn same_page(
    name: &str,
    cover: &str,
    total: usize,
    items: &[OnlineItem],
    p: &api::OnlinePlaylistTracksPage,
) -> bool {
    // 源站没给总数时（total=0）按本页条数归一，避免每次刷新都判成「变了」
    let p_total = if p.total > 0 {
        p.total as usize
    } else {
        p.items.len()
    };
    (p.name.is_empty() || name == p.name)
        && (p.cover.is_empty() || cover == p.cover)
        && total == p_total
        && items.len() == p.items.len()
        && items.iter().zip(p.items.iter()).all(|(x, y)| {
            x.source == y.source
                && x.id == y.id
                && x.name == y.name
                && x.singer == y.singer
                && x.album == y.album
                && x.cover == y.cover
                && x.duration_s == y.duration_s
                && x.quality == y.quality
                && x.ext == y.ext
                && local_marker(x) == local_marker(y)
        })
}

/// 详情页「下载全部 / 保存为歌单 / 收藏」需要整单曲目：分页接口可用时把剩余页拉齐；
/// 旧服务端没有分页接口（或榜单 id 不能分页）时回退到整单 `chart`。
async fn fetch_all_tracks(source: &str, id: &str) -> Result<Vec<OnlineItem>, String> {
    let first = match api::online_playlist_tracks(source, id, PL_BULK_PAGE_SIZE, 0).await {
        Ok(p) => p,
        Err(_) => {
            let c = online::chart(source, id).await?;
            return Ok(c.items);
        }
    };
    // 收敛上限：总耗时不超过 25s，且源站原地踏步（反复返回同一页）时收手。
    const BULK_FETCH_MAX_MS: f64 = 25_000.0;
    let started_at = js_sys::Date::now();
    let total = first.total;
    let mut more = first.has_more;
    let mut prev_first = first.items.first().map(|it| it.id.clone());
    let mut out = first.items;
    let mut offset = out.len();
    // 安全上限：防止源站 has_more 恒为 true 时无限翻页
    while more
        && offset > 0
        && offset < 5000
        && js_sys::Date::now() - started_at < BULK_FETCH_MAX_MS
    {
        let p = api::online_playlist_tracks(source, id, PL_BULK_PAGE_SIZE, offset).await?;
        let n = p.items.len();
        let page_first = p.items.first().map(|it| it.id.clone());
        if n > 0 && page_first.is_some() && page_first == prev_first {
            break;
        }
        if page_first.is_some() {
            prev_first = page_first;
        }
        out.extend(p.items);
        offset += n;
        more = p.has_more && n > 0 && (total <= 0 || (offset as i64) < total);
    }
    if out.is_empty() {
        let c = online::chart(source, id).await?;
        out = c.items;
    }
    Ok(out)
}

/// 取在线歌单整单曲目（供「下载全部」等批量操作复用，T5 资料库歌单可直接调用）。
pub async fn fetch_online_playlist_all(source: &str, id: &str) -> Result<Vec<OnlineItem>, String> {
    fetch_all_tracks(source, id).await
}

/// 在线歌单「下载全部」：拉齐整单曲目后一次性加入下载队列。
/// 新添加到资料库的在线歌单（只有 source/id 时）也走这一个入口即可全部下载。
pub fn download_online_playlist_all(source: String, id: String, format: String, quality: String) {
    let s = store();
    spawn_local(async move {
        match fetch_online_playlist_all(&source, &id).await {
            Ok(list) if !list.is_empty() => online::download_batch(s, list, &format, &quality),
            Ok(_) => s.toast("这个在线歌单没有可下载的曲目"),
            Err(e) => crate::state::toast_err(&format!("拉取在线歌单失败：{e}")),
        }
    });
}

/// 歌单卡片「收藏 / 保存为歌单」取整单曲目：循环调用分页接口
/// `online_playlist_tracks(source, id, 500, offset)` 直到 `has_more=false` 或达到总数；
/// 分页接口不可用（源不支持 / 旧服务端）时回退整单接口。
async fn fetch_playlist_all(source: &str, id: &str) -> Result<Vec<OnlineItem>, String> {
    const CARD_FETCH_LIMIT: usize = 500;
    // 收敛上限：最多 10 页（5000 首）且总耗时不超过 120s；超限才带着已取到的曲目收手。
    // 千首歌单要翻 3 页（每页 500 首，源站补齐详情需多次请求），25s 会半途截断。
    const CARD_FETCH_MAX_PAGES: usize = 10;
    const CARD_FETCH_MAX_MS: f64 = 120_000.0;
    let started_at = js_sys::Date::now();
    let mut out: Vec<OnlineItem> = Vec::new();
    let mut offset = 0usize;
    let mut first_err: Option<String> = None;
    // 源站忽略 offset 时会反复返回同一页：记住上一页首曲 id，原地踏步就收手。
    let mut prev_first: Option<String> = None;
    for _ in 0..CARD_FETCH_MAX_PAGES {
        if js_sys::Date::now() - started_at > CARD_FETCH_MAX_MS {
            break;
        }
        match api::online_playlist_tracks(source, id, CARD_FETCH_LIMIT, offset).await {
            Ok(p) => {
                let n = p.items.len();
                let total = p.total;
                let page_first = p.items.first().map(|it| it.id.clone());
                if n > 0 && page_first.is_some() && page_first == prev_first {
                    break;
                }
                if page_first.is_some() {
                    prev_first = page_first;
                }
                out.extend(p.items);
                offset += n;
                if !p.has_more
                    || n == 0
                    || (total > 0 && (offset as i64) >= total)
                    || js_sys::Date::now() - started_at > CARD_FETCH_MAX_MS
                {
                    break;
                }
            }
            Err(e) => {
                if offset == 0 {
                    first_err = Some(e);
                }
                break;
            }
        }
    }
    if !out.is_empty() {
        return Ok(out);
    }
    // 分页接口不可用：回退整单接口
    if let Ok(pl) = api::online_playlist(source, id).await {
        let list = pl.track_list().clone();
        if !list.is_empty() {
            return Ok(list);
        }
    }
    if let Ok(c) = online::chart(source, id).await {
        if !c.items.is_empty() {
            return Ok(c.items);
        }
    }
    Err(first_err.unwrap_or_else(|| "歌单里没有曲目".to_string()))
}

/// 把链接解析出的站点名归一成内部源 key（`netease`→`wy`、`qq`→`tx`…），
/// 让详情页 URL 与其它页面一致；未知值原样保留。
fn canonical_link_source(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "netease" | "wy" | "163" => "wy".to_string(),
        "kugou" | "kg" => "kg".to_string(),
        "kuwo" | "kw" => "kw".to_string(),
        "qq" | "tx" | "tencent" => "tx".to_string(),
        "migu" | "mg" => "mg".to_string(),
        "qs" | "soda" | "qishui" => "qs".to_string(),
        "bilibili" | "bili" => "bili".to_string(),
        other => other.to_string(),
    }
}

/// 歌单链接/裸 ID → `(source, id)`，纯前端解析、不拉整单曲目：
/// 解析成功后直接跳服务端分页的详情页 `#/online/pl/{id}?source={source}`。
fn parse_playlist_link_target(
    input: &str,
    fallback_source: &str,
) -> Result<(String, String), String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("请输入歌单链接或 ID".to_string());
    }
    if let Some((source, id)) = online::parse_playlist_link(raw) {
        return Ok((canonical_link_source(&source), id));
    }
    let fb = fallback_source.trim();
    if !fb.is_empty() && raw.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok((canonical_link_source(fb), raw.to_string()));
    }
    Err("认不出这个歌单链接：请粘贴完整链接，或先在上方「来源」里只勾选一个源再填歌单 ID"
        .to_string())
}

/// 把按源分组的搜索结果按全局序号切出当前页，保留源分组；
/// 返回 `(本块第一条的全局下标, 切片后的块)`。
fn page_of_blocks(
    blocks: Vec<api::SourceBlock>,
    page: usize,
    page_size: usize,
) -> Vec<(usize, api::SourceBlock)> {
    let total: usize = blocks.iter().map(|b| b.items.len()).sum();
    let cur = clamp_page(page, total, page_size);
    let start = (cur - 1) * page_size;
    let end = (start + page_size).min(total);
    let mut out = Vec::new();
    let mut offset = 0usize;
    for b in blocks {
        let len = b.items.len();
        let b_start = offset;
        let b_end = offset + len;
        offset = b_end;
        if b_end <= start || b_start >= end {
            continue;
        }
        let lo = start.saturating_sub(b_start);
        let hi = (end - b_start).min(len);
        if lo >= hi {
            continue;
        }
        let items: Vec<OnlineItem> = b.items[lo..hi].to_vec();
        out.push((
            b_start + lo,
            api::SourceBlock {
                source: b.source,
                items,
                count: b.count,
                ms: b.ms,
            },
        ));
    }
    out
}

/// 来源标签的完整列表：先按已配置来源的顺序列出全部来源（没结果/失败的记 0），
/// 再把结果里出现但配置列表没有的源补在末尾。标签栏因此常驻，不会因为某源 0 条就消失。
fn source_tabs_all(sources: &[String], blocks: &[api::SourceBlock]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for src in sources {
        if out.iter().any(|(s, _)| s == src) {
            continue;
        }
        let n: usize = blocks
            .iter()
            .filter(|b| &b.source == src)
            .map(|b| b.items.len())
            .sum();
        out.push((src.clone(), n));
    }
    for b in blocks {
        if out.iter().any(|(s, _)| s == &b.source) {
            continue;
        }
        out.push((b.source.clone(), b.items.len()));
    }
    out
}

/// 当前生效的来源标签：空串 = 全部。选中的源只要仍在可选来源里就保持选中
/// （哪怕它这次是 0 条，也要能看到该源的空结果）；真正不存在时才回落「全部」。
fn effective_tab(
    selected: &str,
    blocks: &[api::SourceBlock],
    sources: &[String],
) -> String {
    if selected.is_empty() {
        return String::new();
    }
    if sources.iter().any(|s| s == selected)
        || blocks.iter().any(|b| b.source == selected)
    {
        selected.to_string()
    } else {
        String::new()
    }
}

/// 按来源标签筛出参与分页的块：空标签 = 全部（保持原行为）；否则只留该源。
fn blocks_for_tab(blocks: Vec<api::SourceBlock>, tab: &str) -> Vec<api::SourceBlock> {
    if tab.is_empty() {
        blocks
    } else {
        blocks.into_iter().filter(|b| b.source == tab).collect()
    }
}

/// 非流式回退路径：把平铺的 `items` 按 `source` 首次出现顺序分组，
/// 让来源标签栏在回退路径下同样可用（没有服务端计时，ms 记 0）。
fn group_items_by_source(items: &[OnlineItem]) -> Vec<api::SourceBlock> {
    let mut out: Vec<api::SourceBlock> = Vec::new();
    for it in items {
        match out.iter_mut().find(|b| b.source == it.source) {
            Some(b) => {
                b.items.push(it.clone());
                b.count = b.items.len();
            }
            None => out.push(api::SourceBlock {
                source: it.source.clone(),
                items: vec![it.clone()],
                count: 1,
                ms: 0,
            }),
        }
    }
    out
}


/// 按当前登录用户隔离搜索历史 key（localStorage）：同一浏览器换账号不再串历史。
/// `store().user` 是登录用户名；未登录用 `guest` 段。
fn history_key(base: &str) -> String {
    let s = store();
    let who = s
        .user
        .get_untracked()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "guest".to_string());
    format!("{base}:{who}")
}

fn hist_load_key(key: &str) -> Vec<String> {
    crate::util::ls_get(key)
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
}

fn hist_record_key(key: &str, term: &str) {
    let mut list = hist_load_key(key);
    list.retain(|x| x != term);
    list.insert(0, term.to_string());
    list.truncate(SEARCH_HIST_MAX);
    if let Ok(s) = serde_json::to_string(&list) {
        crate::util::ls_set(key, &s);
    }
}

fn hist_load() -> Vec<String> {
    hist_load_key(&history_key(SEARCH_HIST_KEY))
}

fn hist_record(term: &str) {
    hist_record_key(&history_key(SEARCH_HIST_KEY), term);
}

thread_local! {
    /// 最近一次在线试听请求序号：异步查本地副本回来时若已被更新的点击取代就放弃，
    /// 避免连点两行时先点的响应后到、把后点的播放顶掉。
    static PLAY_ONLINE_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 在线曲目试听：**点击立即开播**，本地副本查询放到后台。
///
/// 以前先 `await api::online_local` 再入队：服务端对「有在线 ref 但尚未入库」的曲目
/// 会阻塞等索引（最长约 4.5 秒），表现为点了没反应/卡很久。现在先以虚拟在线曲目
/// 立即入队（`/api/online/preview` 服务端本地优先，已入库时自动出本地文件），
/// 后台查到本地 Track 后只原位替换当前队列项，不重新加载音频、不打断播放。
fn play_online(it: &OnlineItem) {
    let source = it.source.trim().to_string();
    let oid = it.id.trim().to_string();
    if source.is_empty() || oid.is_empty() {
        crate::state::toast_err("在线曲目缺少来源或 ID");
        return;
    }
    let virtual_track = online_item_to_track(it);
    let seq = PLAY_ONLINE_SEQ.with(|c| {
        let n = c.get() + 1;
        c.set(n);
        n
    });
    let vtrack = virtual_track.clone();
    store().play_list(vec![virtual_track], 0);
    spawn_local(async move {
        let local = api::online_local(&source, &oid).await.ok().flatten();
        if PLAY_ONLINE_SEQ.with(|c| c.get()) != seq {
            return;
        }
        let Some(track) = local.filter(|t| crate::util::is_local_track(t)) else {
            return;
        };
        let s = store();
        let i = s.qindex.get_untracked();
        if i < 0 {
            return;
        }
        let mut q = s.queue.get_untracked();
        let same = q
            .get(i as usize)
            .map(|c| c.id == vtrack.id)
            .unwrap_or(false);
        if !same {
            return;
        }
        q[i as usize] = track.clone();
        s.queue.set(q);
        // 声音仍在放 preview 流（服务端本地优先），这里只刷新展示状态，不调 load_current。
        play_status::begin_track(&track);
        online_info::load(s, &track);
        crate::persist::save(s);
    });
}

/// 把在线条目转成播放队列里的虚拟曲目（`path` 为空，走 `/api/online/preview`）。
fn online_item_to_track(it: &OnlineItem) -> api::Track {
    let source = it.source.trim().to_string();
    let oid = it.id.trim().to_string();
    let duration = if it.duration > 0 {
        it.duration
    } else {
        it.duration_s.round() as i64
    };
    api::Track {
        id: format!("online:{source}:{oid}"),
        path: String::new(),
        title: it.name.clone(),
        artist: it.singer.clone(),
        album: it.album.clone(),
        duration,
        format: it.ext.trim().trim_start_matches('.').to_string(),
        online_source: source.clone(),
        online_id: oid.clone(),
        online_cover: it.cover.clone(),
        ..Default::default()
    }
}

/// 两个在线条目是否是同一首（来源 + 条目 ID；空白差异忽略）。
#[cfg(test)]
fn same_online_identity(a: &OnlineItem, b: &OnlineItem) -> bool {
    a.source.trim() == b.source.trim() && a.id.trim() == b.id.trim()
}

/// 预热在线曲目直链：不阻塞点击，不弹错误；与 `play_src` 用同一个试听音质档位，
/// 保证服务端 play_memo 的 key 一致，点击时 `/api/online/preview` 能直接命中。
fn warm_online(it: &OnlineItem) {
    let source = it.source.trim().to_string();
    let oid = it.id.trim().to_string();
    if source.is_empty() || oid.is_empty() {
        return;
    }
    let duration = if it.duration > 0 {
        it.duration
    } else {
        it.duration_s.round() as i64
    };
    let quality = crate::state::try_store()
        .map(|s| s.settings.get_untracked().preview_quality.trim().to_string())
        .unwrap_or_default();
    let token = api::token().unwrap_or_default();
    let (name, singer, album) = (it.name.clone(), it.singer.clone(), it.album.clone());
    play_status::warm_start(&source, &oid);
    spawn_local(async move {
        let started = js_sys::Date::now();
        let ok = api::online_warm(
            &source, &oid, &name, &singer, &album, duration, &quality, &token,
        )
        .await
        .is_ok();
        let elapsed = (js_sys::Date::now() - started).max(0.0);
        play_status::warm_finish(&source, &oid, elapsed, ok);
    });
}

/// 搜索结果行上那枚「实际音质」小字。
///
/// 服务端在搜索结果里就带回了 `quality`（`320k` / `flac` / `999k`…）与 `ext`
/// （`mp3` / `flac`…），所以**搜索前不需要用户先选音质**：能不能给、给多大，
/// 搜出来就知道。两个字段都空时返回空串 —— 不写「未知」占位，宁可不显示。
pub(crate) fn quality_label(it: &OnlineItem) -> String {
    let q = it.quality.trim();
    let ext = it.ext.trim().trim_start_matches('.').to_ascii_uppercase();
    let q_low = q.to_ascii_lowercase();
    let q_is_container = matches!(
        q_low.as_str(),
        "flac" | "mp3" | "m4a" | "opus" | "aac" | "wav" | "ape"
    );
    match (q.is_empty(), ext.is_empty()) {
        (true, true) => String::new(),
        (false, true) => q.to_string(),
        (true, false) => ext,
        (false, false) => {
            if q_is_container || q_low == ext.to_ascii_lowercase() {
                ext
            } else {
                format!("{ext} · {q}")
            }
        }
    }
}

/// 歌单卡片：整卡可点进详情页，卡片底部带「收藏 / 保存为歌单」快捷操作。
/// 收藏/保存需要整单曲目：循环调用分页接口 `online_playlist_tracks(source, id, 500, offset)` 拉齐。
#[component]
fn OnlinePlCard(
    href: String,
    cover: String,
    name: String,
    meta: String,
    #[prop(default = 0)] no: usize,
    #[prop(default = String::new())] description: String,
    source: String,
    id: String,
) -> impl IntoView {
    let s = store();
    let fav_busy = RwSignal::new(false);
    let save_busy = RwSignal::new(false);
    // 每次点击递增：超时兜底与迟到的完成回调用它判断自己是否还是「当前这一次」。
    let fav_gen = RwSignal::new(0u32);
    let save_gen = RwSignal::new(0u32);
    let tip = {
        let d = description.trim();
        if d.is_empty() {
            meta.clone()
        } else {
            d.to_string()
        }
    };
    let cover_view = cover.clone();
    let name_view = name.clone();
    let meta_view = meta.clone();
    let cover_fav = cover.clone();
    let name_fav = name.clone();
    let src_fav = source.clone();
    let id_fav = id.clone();
    let cover_save = cover.clone();
    let name_save = name.clone();
    let src_save = source;
    let id_save = id;

    view! {
        <div class="oas-card oas-plcard" title=tip>
            <a class="oas-card-link" href=href>
                <div class="oas-card-cover">
                    <img src=img_src(&cover_view) alt="" loading="lazy" />
                    <Show when=move || no != 0 fallback=|| ()>
                        <span class="oas-card-no">{format!("{:02}", no)}</span>
                    </Show>
                </div>
                <div class="oas-card-body">
                    <span class="oas-card-name">{name_view}</span>
                    <span class="oas-card-meta">{meta_view}</span>
                </div>
            </a>
            <div class="oas-plcard-acts">
                <button
                    type="button"
                    class="oas-mini-act"
                    disabled=move || fav_busy.get()
                    title="收藏这张歌单的全部曲目"
                    on:click=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        if fav_busy.get_untracked() {
                            return;
                        }
                        let src = src_fav.clone();
                        let id = id_fav.clone();
                        let nm = name_fav.clone();
                        let cv = cover_fav.clone();
                        let my = fav_gen.get_untracked().wrapping_add(1);
                        fav_gen.set(my);
                        fav_busy.set(true);
                        crate::state::toast(&format!("正在收藏《{nm}》…"));
                        // 兜底超时：超时复位按钮允许重试；迟到的结果按代次丢弃。
                        let nm_to = nm.clone();
                        spawn_local(async move {
                            gloo_timers::future::TimeoutFuture::new(CARD_OP_TIMEOUT_MS).await;
                            if fav_gen.get_untracked() != my || !fav_busy.get_untracked() {
                                return;
                            }
                            fav_gen.set(my.wrapping_add(1));
                            fav_busy.set(false);
                            crate::state::toast_err(&format!(
                                "收藏《{nm_to}》超时，请稍后重试"
                            ));
                        });
                        spawn_local(async move {
                            let res: Result<String, String> =
                                match fetch_playlist_all(&src, &id).await {
                                    Ok(list) => {
                                        match api::online_playlist_favorite(&nm, &cv, &src, &list)
                                            .await
                                        {
                                            Ok(v) => {
                                                let added = v
                                                    .get("added")
                                                    .and_then(|x| x.as_i64())
                                                    .unwrap_or(0);
                                                if added > 0 {
                                                    Ok(format!("已收藏《{nm}》（{added} 首）"))
                                                } else {
                                                    Ok(format!("《{nm}》已在收藏里"))
                                                }
                                            }
                                            Err(e) => Err(format!("收藏失败：{e}")),
                                        }
                                    }
                                    Err(e) => Err(format!("获取歌单曲目失败：{e}")),
                                };
                            // 已超时（或已重试）：迟到结果不再改状态/弹提示。
                            if fav_gen.get_untracked() != my {
                                return;
                            }
                            match res {
                                Ok(m) => crate::state::toast(&m),
                                Err(e) => crate::state::toast_err(&e),
                            }
                            fav_busy.set(false);
                        });
                    }
                >
                    {move || if fav_busy.get() { "收藏中…" } else { "收藏" }}
                </button>
                <button
                    type="button"
                    class="oas-mini-act"
                    disabled=move || save_busy.get()
                    title="把这张歌单保存为本地歌单"
                    on:click=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        if save_busy.get_untracked() {
                            return;
                        }
                        let src = src_save.clone();
                        let id = id_save.clone();
                        let nm = name_save.clone();
                        let cv = cover_save.clone();
                        let my = save_gen.get_untracked().wrapping_add(1);
                        save_gen.set(my);
                        save_busy.set(true);
                        crate::state::toast(&format!("正在保存歌单《{nm}》…"));
                        // 兜底超时：超时复位按钮允许重试；迟到的结果按代次丢弃。
                        let nm_to = nm.clone();
                        spawn_local(async move {
                            gloo_timers::future::TimeoutFuture::new(CARD_OP_TIMEOUT_MS).await;
                            if save_gen.get_untracked() != my || !save_busy.get_untracked() {
                                return;
                            }
                            save_gen.set(my.wrapping_add(1));
                            save_busy.set(false);
                            crate::state::toast_err(&format!(
                                "保存歌单《{nm_to}》超时，请稍后重试"
                            ));
                        });
                        spawn_local(async move {
                            let res: Result<String, String> =
                                match fetch_playlist_all(&src, &id).await {
                                    Ok(list) => {
                                        match api::online_add_to_playlist("", &nm, &cv, &list)
                                            .await
                                        {
                                            Ok(job) => {
                                                let n = if job.done > 0 {
                                                    job.done
                                                } else {
                                                    list.len() as i64
                                                };
                                                let mut msg =
                                                    format!("已保存歌单《{nm}》（{n} 首");
                                                if job.failed > 0 {
                                                    msg.push_str(&format!(
                                                        "，{} 首失败",
                                                        job.failed
                                                    ));
                                                }
                                                msg.push('）');
                                                Ok(msg)
                                            }
                                            Err(e) => Err(format!("保存歌单失败：{e}")),
                                        }
                                    }
                                    Err(e) => Err(format!("获取歌单曲目失败：{e}")),
                                };
                            if save_gen.get_untracked() != my {
                                return;
                            }
                            match res {
                                Ok(m) => {
                                    crate::state::toast(&m);
                                    s.reload.update(|x| *x = x.wrapping_add(1));
                                }
                                Err(e) => crate::state::toast_err(&e),
                            }
                            save_busy.set(false);
                        });
                    }
                >
                    {move || if save_busy.get() { "保存中…" } else { "保存为歌单" }}
                </button>
            </div>
        </div>
    }
}

/// 歌单行封面地址：走 `/api/online/cover` 代理并带尺寸提示（96 = 2x 显示尺寸）。
fn row_cover_url(raw: &str) -> String {
    let u = raw.trim();
    if u.is_empty() {
        String::new()
    } else if u.starts_with("/api/") || u.starts_with("data:") || u.starts_with("blob:") {
        crate::util::img_src(u)
    } else {
        crate::util::img_src(&format!("/api/online/cover?id={}&size=96", enc(u)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DockPhase {
    Resolving,
    Buffering,
    Playing,
    Paused,
    Failed,
}

fn dock_phase_label(p: DockPhase) -> &'static str {
    match p {
        DockPhase::Resolving => "解析中",
        DockPhase::Buffering => "缓冲中",
        DockPhase::Playing => "播放中",
        DockPhase::Paused => "已暂停",
        DockPhase::Failed => "播放失败",
    }
}

/// 在线播放状态条：把「点了没反应 / 卡很久」变成可解释、可恢复。
///
/// 数据来源全部是现有接口与前端可观测事实：
/// - `NowInfo`（`/api/online/resolve`）：实际来源、脚本、音质、直链与解析失败原因；
/// - `play_status`：前端计时的取链往返耗时、预热请求状态、播放阶段失败原因；
/// - 播放器信号：`loading`（解析/缓冲中）、`playing` 与是否已真正出声。
///
/// 后端未暴露取链耗时与缓存命中字段，所以这里只展示前端计时与「预热已返回」，
/// 不会宣称服务端缓存命中。
fn health_status_label(status: &str) -> &'static str {
    match status {
        "healthy" => "健康",
        "degraded" => "不稳",
        "dead" => "不可用",
        "idle" => "待验证",
        _ => "未知",
    }
}

fn advice_action_label(action: &str) -> &'static str {
    match action {
        "disable" => "停用",
        "demote" => "降权",
        "promote" => "提权",
        _ => "调整",
    }
}

/// 在线页顶部的音源健康与预热指标面板。
///
/// 只读后端零网络统计，不发探测请求；`effectiveAhead` 是后端按命中率
/// 自适应后的前瞻距离。默认折叠，点开才看明细，不占首屏空间。
#[component]
fn OnlineHealthPanel() -> impl IntoView {
    let data = RwSignal::new(None::<serde_json::Value>);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(false);
    let load = move || {
        if loading.get_untracked() {
            return;
        }
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match api::online_metrics().await {
                Ok(v) => {
                    if let Some(eff) = v
                        .get("warm")
                        .and_then(|w| w.get("effectiveAhead"))
                        .and_then(|x| x.as_i64())
                    {
                        let rows = if eff <= 0 { 0 } else { (eff + 1).clamp(2, 7) as usize };
                        WARM_PREFETCH.with(|s| s.set(rows));
                    }
                    data.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };
    load();

    let health_line = move || {
        let Some(v) = data.get() else {
            return "正在读取音源健康与预热指标…".to_string();
        };
        let Some(h) = v.get("health").filter(|h| !h.is_null()) else {
            if let Some(e) = v.get("healthError").and_then(|e| e.as_str()) {
                return format!("健康报告暂不可用：{e}");
            }
            return "还没有自定义源调用统计；启用并播放自定义源后这里会出现健康数据。"
                .to_string();
        };
        let enabled = h.get("enabledPairs").and_then(|x| x.as_i64()).unwrap_or(0);
        let dead = h.get("deadPairs").and_then(|x| x.as_i64()).unwrap_or(0);
        let scripts = h
            .get("scripts")
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        format!("启用 {enabled} 个脚本×源组合 · 判死 {dead} 个 · 共 {scripts} 个脚本有统计")
    };
    let warm_line = move || {
        let Some(w) = data.get().and_then(|v| v.get("warm").cloned()) else {
            return String::new();
        };
        let warmed = w.get("warmed").and_then(|x| x.as_i64()).unwrap_or(0);
        let failed = w.get("failed").and_then(|x| x.as_i64()).unwrap_or(0);
        let hit = w.get("hit").and_then(|x| x.as_i64()).unwrap_or(0);
        let rate = w.get("hitRate").and_then(|x| x.as_f64()).unwrap_or(0.0) * 100.0;
        let ahead = w.get("ahead").and_then(|x| x.as_i64()).unwrap_or(0);
        let eff = w
            .get("effectiveAhead")
            .and_then(|x| x.as_i64())
            .unwrap_or(ahead);
        format!(
            "预热成功 {warmed} · 失败 {failed} · 命中 {hit}（{rate:.0}%）· 前瞻 {eff}/{ahead} 首"
        )
    };
    let script_rows = move || {
        let rows = data
            .get()
            .and_then(|v| v.get("health").cloned())
            .filter(|h| !h.is_null())
            .and_then(|h| h.get("scripts").cloned())
            .and_then(|s| s.as_array().cloned())
            .unwrap_or_default();
        rows.into_iter()
            .take(8)
            .map(|s| {
                let name = s
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("未命名脚本")
                    .to_string();
                let status = s
                    .get("status")
                    .and_then(|x| x.as_str())
                    .unwrap_or("idle")
                    .to_string();
                let ok = s.get("ok").and_then(|x| x.as_i64()).unwrap_or(0);
                let fail = s.get("fail").and_then(|x| x.as_i64()).unwrap_or(0);
                let dead_count = s.get("deadCount").and_then(|x| x.as_i64()).unwrap_or(0);
                view! {
                    <li>
                        <span class="oas-health-name">{name}</span>
                        <span class=format!("oas-health-tag is-{status}")>
                            {health_status_label(&status)}
                        </span>
                        <span class="oas-health-num">
                            {format!("成功 {ok} · 失败 {fail} · 判死源 {dead_count}")}
                        </span>
                    </li>
                }
            })
            .collect_view()
    };
    let has_scripts = move || {
        data.get()
            .and_then(|v| v.get("health").cloned())
            .filter(|h| !h.is_null())
            .and_then(|h| h.get("scripts").cloned())
            .and_then(|s| s.as_array().cloned())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    };
    let advice_rows = move || {
        let rows = data
            .get()
            .and_then(|v| v.get("advice").cloned())
            .and_then(|a| a.as_array().cloned())
            .unwrap_or_default();
        if rows.is_empty() {
            return view! { <li class="oas-health-empty">"暂无需要处理的调权建议"</li> }
                .into_any();
        }
        rows.into_iter()
            .take(4)
            .map(|a| {
                let action = a
                    .get("action")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let script = a
                    .get("scriptName")
                    .and_then(|x| x.as_str())
                    .unwrap_or("脚本")
                    .to_string();
                let source = a
                    .get("source")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let reason = a
                    .get("reason")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                view! {
                    <li>
                        <span class=format!("oas-health-tag is-advice-{action}")>
                            {advice_action_label(&action)}
                        </span>
                        <span class="oas-health-name">{format!("{script} · {source}")}</span>
                        <span class="oas-health-num">{reason}</span>
                    </li>
                }
            })
            .collect_view()
            .into_any()
    };

    view! {
        <details class="oas-health">
            <summary>
                <span class="oas-health-title">"音源健康与预热指标"</span>
                <span class="oas-health-warm">{warm_line}</span>
                <button
                    type="button"
                    class="oas-health-refresh"
                    disabled=move || loading.get()
                    on:click=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        load();
                    }
                >
                    {move || if loading.get() { "读取中…" } else { "刷新" }}
                </button>
            </summary>
            <div class="oas-health-body">
                <div class="oas-health-summary">{health_line}</div>
                <ErrLine err=err />
                <Show when=has_scripts fallback=|| ()>
                    <div class="oas-health-sub">"脚本健康"</div>
                    <ul class="oas-health-list">{script_rows}</ul>
                </Show>
                <div class="oas-health-sub">"调权建议"</div>
                <ul class="oas-health-list">{advice_rows}</ul>
            </div>
        </details>
    }
}

#[component]
fn OnlinePlayDock() -> impl IntoView {
    let s = store();
    // `Store::current()` 内部是快照读取；先显式订阅 queue / qindex，切歌时才会重算。
    let cur = Memo::new(move |_| {
        let _ = s.queue.get();
        let _ = s.qindex.get();
        s.current()
    });
    view! {
        <Show
            when=move || {
                cur.get()
                    .map(|t| crate::util::is_online_track(&t))
                    .unwrap_or(false)
            }
            fallback=|| ()
        >
            {move || {
                cur.get()
                    .map(|t| view! { <OnlinePlayDockBody track=t /> })
            }}
        </Show>
    }
}

#[component]
fn OnlinePlayDockBody(track: api::Track) -> impl IntoView {
    let s = store();
    let ps = play_status::status();
    let now = RwSignal::new(js_sys::Date::now());
    let handle = leptos::leptos_dom::helpers::set_interval_with_handle(
        move || now.set(js_sys::Date::now()),
        std::time::Duration::from_millis(250),
    );
    on_cleanup(move || {
        if let Ok(h) = handle {
            h.clear();
        }
    });

    let req_source = track.online_source.clone();
    let duration_sec = track.duration;
    let title_line = format!("{} — {}", track.title.trim(), track.artist.trim());
    let title_tip = title_line.clone();

    let requested_quality = move || {
        let q = s.settings.get().preview_quality.trim().to_string();
        if q.is_empty() || q.eq_ignore_ascii_case("auto") {
            "自动".to_string()
        } else {
            q
        }
    };

    let phase = move || {
        let inf = s.now_info.get();
        let st = ps.get();
        let resolve_err = inf.as_ref().map(|i| i.error.is_some()).unwrap_or(false);
        if resolve_err || st.play_error.is_some() {
            return DockPhase::Failed;
        }
        let pending = inf.as_ref().map(|i| i.pending).unwrap_or(true);
        let resolving =
            st.resolve_ms.is_none() && st.resolve_started_ms > 0.0 && pending;
        if resolving {
            return DockPhase::Resolving;
        }
        let loading = s.loading.get();
        let playing = s.playing.get();
        if loading || (playing && !st.started) {
            DockPhase::Buffering
        } else if playing {
            DockPhase::Playing
        } else {
            DockPhase::Paused
        }
    };

    let wait_since_resolve = move || {
        let st = ps.get();
        let start = if st.resolve_started_ms > 0.0 {
            st.resolve_started_ms
        } else {
            s.loading_since.get()
        };
        if start > 0.0 {
            (now.get() - start).max(0.0)
        } else {
            0.0
        }
    };
    let wait_since_load = move || {
        let since = s.loading_since.get();
        if since > 0.0 {
            (now.get() - since).max(0.0)
        } else {
            0.0
        }
    };

    let source_badge = move || {
        let req_label = source::label(&req_source);
        match s.now_info.get() {
            Some(i) if i.pending => format!("来源 {req_label}（解析中）"),
            Some(i) if i.error.is_some() => format!("来源 {req_label}（解析失败）"),
            Some(i) => {
                let actual = i.platform_label();
                let p = i.platform.trim();
                if !p.is_empty() && p != i.source.trim() {
                    format!("来源 {actual}（换源兜底，请求的是 {req_label}）")
                } else {
                    format!("来源 {actual}")
                }
            }
            None => format!("来源 {req_label}"),
        }
    };
    let script_badge = move || match s.now_info.get() {
        Some(i) if i.pending => "脚本 待解析".to_string(),
        Some(i) if i.error.is_some() && i.script.trim().is_empty() => "脚本 未命中".to_string(),
        Some(i) => format!("脚本 {}", online_info::script_text(&i)),
        None => "脚本 待解析".to_string(),
    };
    let quality_badge = move || {
        let req = requested_quality();
        match s.now_info.get() {
            Some(i) if i.pending => format!("音质 请求 {req} · 待解析"),
            Some(i) if i.error.is_some() && !i.has_url => format!("音质 请求 {req} · 未取到"),
            Some(i) => {
                let actual = online_info::quality_badge_text(&i);
                if actual.is_empty() {
                    format!("音质 请求 {req} · 实际未标注")
                } else {
                    format!("音质 实际 {actual}（请求 {req}）")
                }
            }
            None => format!("音质 请求 {req} · 待解析"),
        }
    };
    let detail_tip = move || {
        let Some(i) = s.now_info.get() else {
            return "正在等待解析结果".to_string();
        };
        let mut parts: Vec<String> = Vec::new();
        let qt = online_info::quality_text(&i);
        if !qt.is_empty() {
            parts.push(format!("音质 {qt}"));
        }
        let sz = online_info::size_text(&i);
        if !sz.is_empty() {
            parts.push(sz);
        }
        let br = online_info::bitrate_text(&i, duration_sec);
        if !br.is_empty() {
            parts.push(br);
        }
        if i.has_url {
            parts.push(online_info::link_kind_text(&i).to_string());
        }
        if parts.is_empty() {
            "暂无解析详情".to_string()
        } else {
            parts.join(" · ")
        }
    };
    let time_badge = move || {
        let st = ps.get();
        match phase() {
            DockPhase::Resolving => {
                format!("取链中 · 已等 {}", play_status::fmt_ms(wait_since_resolve()))
            }
            DockPhase::Buffering => {
                let mut out = if s.loading_since.get() > 0.0 {
                    format!("缓冲中 · 已等 {}", play_status::fmt_ms(wait_since_load()))
                } else {
                    "缓冲中…".to_string()
                };
                if let Some(ms) = st.resolve_ms {
                    out.push_str(&format!(" · 取链 {}", play_status::fmt_ms(ms)));
                }
                out
            }
            _ => match st.resolve_ms {
                Some(ms) => format!("取链 {}", play_status::fmt_ms(ms)),
                None => String::new(),
            },
        }
    };
    let warm_badge = move || {
        let st = ps.get();
        if st.warm_done {
            let ms = st
                .warm_ms
                .map(play_status::fmt_ms)
                .unwrap_or_else(|| "—".to_string());
            if st.warm_before_load {
                format!("预热已返回 {ms}（点击前）")
            } else {
                format!("预热已返回 {ms}")
            }
        } else if st.warm_requested {
            "预热请求中…".to_string()
        } else {
            "未预热".to_string()
        }
    };
    // 用 Signal 持有提示：`when` 与 children 两处都要读取，普通闭包会被第一处
    // `move` 捕获后无法再按值使用（E0525）。Signal 是 Copy 且会自动订阅时钟/阶段。
    let slow_hint = Signal::derive(move || match phase() {
        DockPhase::Resolving if wait_since_resolve() >= 3000.0 => {
            Some("取链已超过 3 秒：服务端可能正在依次尝试多个源/脚本，可换源、换脚本或重试。")
        }
        DockPhase::Buffering if wait_since_load() >= 5000.0 => {
            Some("缓冲已超过 5 秒：直链可能较慢或不可用，可换源或重试。")
        }
        _ => None,
    });
    let fail_reason = move || {
        if let Some(i) = s.now_info.get() {
            if let Some(e) = i.error {
                if !e.trim().is_empty() {
                    return e;
                }
            }
        }
        if let Some(e) = ps.get().play_error {
            if !e.trim().is_empty() {
                return e;
            }
        }
        "未知原因".to_string()
    };

    let retry = move |_| {
        play_status::clear_play_error();
        crate::player::load_current(s);
    };
    let swap = move |_| {
        crate::views::now::open_swap_for_current("当前版本播放失败，请选择其他来源或版本");
    };
    let scripts = move |_| {
        if s.admin.get_untracked() {
            crate::util::navigate("#/settings/sources");
        } else {
            s.toast("在线脚本的启停/顺序需管理员在「设置 → 在线源」调整");
        }
    };
    // StoredValue 句柄是 Copy：让 `download` 闭包保持 Copy，才能被 `<Show>` 的
    // 多次调用 children 闭包按值捕获（直接捕获 Track 会退化成 FnOnce）。
    let track_dl = StoredValue::new(track.clone());
    let download = move |_| {
        let track_dl = track_dl.get_value();
        let inf = s.now_info.get();
        let pick = |v: String, fallback: String| {
            if v.trim().is_empty() {
                fallback
            } else {
                v
            }
        };
        let item = OnlineItem {
            source: pick(
                inf.as_ref().map(|i| i.platform.clone()).unwrap_or_default(),
                track_dl.online_source.clone(),
            ),
            id: pick(
                inf.as_ref().map(|i| i.play_id.clone()).unwrap_or_default(),
                track_dl.online_id.clone(),
            ),
            token: String::new(),
            name: pick(
                inf.as_ref().map(|i| i.play_name.clone()).unwrap_or_default(),
                track_dl.title.clone(),
            ),
            singer: pick(
                inf.as_ref().map(|i| i.play_singer.clone()).unwrap_or_default(),
                track_dl.artist.clone(),
            ),
            album: track_dl.album.clone(),
            cover: track_dl.online_cover.clone(),
            ext: pick(
                inf.as_ref().map(|i| i.ext.clone()).unwrap_or_default(),
                track_dl.format.clone(),
            ),
            duration: track_dl.duration,
            duration_s: track_dl.duration as f64,
            quality: inf.as_ref().map(|i| i.quality.clone()).unwrap_or_default(),
            songmid: String::new(),
            rest: Default::default(),
        };
        let q = s.settings.get_untracked().preview_quality;
        online::download(s, &item, "", &q);
    };

    view! {
        <section
            class="oas-dock"
            role="status"
            aria-live="polite"
            aria-label="在线播放状态"
        >
            <div class="oas-dock-head">
                <span
                    class="oas-dock-phase"
                    class:is-busy=move || {
                        matches!(phase(), DockPhase::Resolving | DockPhase::Buffering)
                    }
                    class:is-err=move || phase() == DockPhase::Failed
                    data-phase=move || match phase() {
                        DockPhase::Resolving => "resolving",
                        DockPhase::Buffering => "buffering",
                        DockPhase::Playing => "playing",
                        DockPhase::Paused => "paused",
                        DockPhase::Failed => "failed",
                    }
                >
                    <span class="oas-dock-dot" aria-hidden="true"></span>
                    {move || dock_phase_label(phase())}
                </span>
                <span class="oas-dock-track" title=title_tip>
                    {title_line}
                </span>
            </div>
            <div class="oas-dock-meta">
                <span class="oas-dock-chip oas-dock-src">{source_badge}</span>
                <span class="oas-dock-chip oas-dock-script">{script_badge}</span>
                <span class="oas-dock-chip oas-dock-quality" title=detail_tip>
                    {quality_badge}
                </span>
                <Show when=move || !time_badge().is_empty() fallback=|| ()>
                    <span class="oas-dock-chip oas-dock-time">{time_badge}</span>
                </Show>
                <span
                    class="oas-dock-chip oas-dock-warm"
                    title="预热只表示前端已发出 /api/online/warm 并收到返回；后端未暴露缓存命中字段，无法确认服务端是否命中。"
                >
                    {warm_badge}
                </span>
            </div>
            <Show when=move || slow_hint.get().is_some() fallback=|| ()>
                <p class="oas-dock-warn" role="status">
                    {move || slow_hint.get().unwrap_or("")}
                </p>
            </Show>
            <Show when=move || phase() == DockPhase::Failed fallback=|| ()>
                <div class="oas-dock-fail" role="alert">
                    <p class="oas-dock-err">
                        <strong>"失败原因："</strong>
                        <span>{fail_reason}</span>
                    </p>
                    <div class="oas-dock-acts">
                        <button
                            type="button"
                            class="ty-btn small oas-dock-btn"
                            on:click=swap
                        >
                            "换源"
                        </button>
                        <button
                            type="button"
                            class="ty-btn ghost small oas-dock-btn"
                            on:click=scripts
                        >
                            "换脚本"
                        </button>
                        <button
                            type="button"
                            class="ty-btn ghost small oas-dock-btn"
                            on:click=retry
                        >
                            "重试"
                        </button>
                        <button
                            type="button"
                            class="ty-btn ghost small oas-dock-btn"
                            on:click=download
                        >
                            "下载"
                        </button>
                    </div>
                </div>
            </Show>
        </section>
    }
}

/// 一行在线曲目
#[component]
fn OnlineRow(
    item: OnlineItem,
    /// 所在结果表内的行序号（从 1 开始；0 表示不显示序号）
    #[prop(default = 0)] idx: usize,
    /// 下载偏好（空串 = 自动：源给什么下什么）
    #[prop(default = String::new())] format: String,
    /// 试听/解析偏好（空串 = 自动：服务端按源默认挑）
    #[prop(default = String::new())] quality: String,
    /// 可选响应式下载偏好（歌单详情页切换偏好时不重建行）。
    #[prop(default = None)] format_sig: Option<Signal<String>>,
    /// 可选响应式音质偏好。
    #[prop(default = None)] quality_sig: Option<Signal<String>>,
    /// 可选：由页面接管点击播放（例如在线歌单整单入队）；缺省只播当前一首。
    #[prop(default = None)] on_play: Option<Callback<OnlineItem>>,
) -> impl IntoView {
    let s = store();
    // 整行只保留一份 `StoredValue<OnlineItem>`：各按钮点击时再取出克隆，
    // 不再每个按钮各复制一整份 item（省掉每行 3 份全字段 clone）。
    let it = StoredValue::new(item.clone());
    let fmt = StoredValue::new(format);
    let qul = StoredValue::new(quality);
    // 鼠标移入 / 键盘聚焦 / 触屏按下时提前预热直链，真正点击时服务端已命中 play_memo。
    // 每行只预热一次；失败静默忽略，点击后的正常取链不受影响。
    let warmed = RwSignal::new(false);
    let warm_now = move || {
        if warmed.get_untracked() {
            return;
        }
        warmed.set(true);
        warm_online(&it.get_value());
    };
    // 点击即入队播放后，解析交给 `/api/online/preview` 在后台完成；
    // `quality` 参数留给调用方（下载/偏好）保持一致，这里不再前置 await。
    // 封面：直接给地址 + `loading="lazy"` + `decoding="async"`，并发交给浏览器连接池；
    // 不再用全局排队闸门——旧闸门翻页时不会取消旧页排队的回调，旧页行销毁后回调
    // 仍排在队首、要等 8s 兜底超时才归还槽位，翻到后面几页封面会被堵住迟迟不加载。
    // 封面统一走 `row_cover_url`（/api/online/cover?id=<直链>&size=96，本地路径原样透传）：
    // 搜索结果与歌单详情不再各用一套（以前搜索走 /api/proxy/image、歌单走 /api/online/cover），
    // 空封面直接给占位图，加载失败再回退占位图；都带 loading="lazy" decoding="async"。
    let raw = item.cover.trim().to_string();
    let failed = RwSignal::new(false);
    let cover_url = row_cover_url(&raw);
    let cover_view = view! {
        <Show
            when=move || !failed.get() && !raw.is_empty()
            fallback=move || view! {
                <img
                    class="oas-row-cover-ph"
                    src=crate::util::COVER_PLACEHOLDER
                    alt=""
                    aria-hidden="true"
                />
            }
        >
            <img
                src=cover_url.clone()
                alt=""
                loading="lazy"
                decoding="async"
                on:error=move |_: web_sys::ErrorEvent| failed.set(true)
            />
        </Show>
    }
    .into_any();
    let dur = fmt_dur(item.duration_s);
    let qtext = quality_label(&item);
    // 服务端给已下载的在线曲目条目补了 `local: true`（`/api/online/search` 与
    // `core_backend::annotate_local_items`），列表里直接打「本地歌曲」徽标。
    let local_flag = item
        .rest
        .get("local")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let album = item.album.clone();
    let album_tip = album.clone();
    let seq = if idx > 0 {
        format!("{idx:02}")
    } else {
        String::new()
    };
    let row_id = format!(
        "online:{}:{}",
        item.source.trim(),
        item.id.trim()
    );

    view! {
        <div
            class="oas-row"
            class:is-current=move || {
                let _ = s.queue.get();
                let _ = s.qindex.get();
                s.current().map(|t| t.id == row_id).unwrap_or(false)
            }
            role="row"
            title="点击播放"
            on:pointerenter=move |_| warm_now()
            on:pointerdown=move |_| warm_now()
            on:focusin=move |_| warm_now()
            on:click=move |_| {
                let it = it.get_value();
                match on_play {
                    Some(cb) => cb.run(it),
                    None => play_online(&it),
                }
            }
        >
            <span class="oas-row-no">{seq}</span>
            <div class="oas-row-cover">
                <button
                    class="oas-row-play"
                    type="button"
                    title="播放"
                    aria-label=format!("播放 {}", item.name)
                    on:click=move |ev| {
                        ev.stop_propagation();
                        let it = it.get_value();
                        match on_play {
                            Some(cb) => cb.run(it),
                            None => play_online(&it),
                        }
                    }
                >
                    {cover_view}
                    <span class="oas-row-play-ico" aria-hidden="true">
                        <Icon name="i-play" />
                    </span>
                </button>
            </div>
            <div
                class="oas-row-main"
                on:click=move |ev| {
                    ev.stop_propagation();
                    let it = it.get_value();
                    match on_play {
                        Some(cb) => cb.run(it),
                        None => play_online(&it),
                    }
                }
            >
                <button
                    class="oas-row-title"
                    type="button"
                    title="点击播放"
                >
                    {item.name.clone()}
                </button>
                <div class="oas-row-sub">
                    <span class="oas-row-artist">{item.singer.clone()}</span>
                    {local_flag.then(|| view! {
                        <span
                            class="oas-local"
                            title="已下载到本地，播放优先使用本地文件"
                        >
                            {crate::util::LOCAL_BADGE}
                        </span>
                    })}
                </div>
            </div>
            <div class="oas-row-album" title=album_tip>{album}</div>
            <div class="oas-row-dur">
                {(!dur.is_empty())
                    .then(|| view! { <span class="oas-row-durv">{dur.clone()}</span> })}
                {(!qtext.is_empty())
                    .then(|| view! { <span class="oas-q" title="搜索结果给出的音质">{qtext.clone()}</span> })}
            </div>
            <div class="oas-row-src">
                <span class="ty-badge" title=item.source.clone()>
                    {crate::source::label(&item.source)}
                </span>
            </div>
            <div class="oas-row-acts">
                <button
                    class="oas-act oas-act--play"
                    type="button"
                    title="试听"
                    aria-label="试听"
                    on:click=move |ev| {
                        ev.stop_propagation();
                        let it = it.get_value();
                        match on_play {
                            Some(cb) => cb.run(it),
                            None => play_online(&it),
                        }
                    }
                >
                    <Icon name="i-play" />
                </button>
                <button
                    class="oas-act oas-act--fav"
                    type="button"
                    title="收藏"
                    aria-label="收藏"
                    on:click=move |ev| {
                        ev.stop_propagation();
                        let it = it.get_value();
                        spawn_local(async move {
                            let src = it.source.clone();
                            match api::online_playlist_favorite("", "", &src, &[it]).await {
                                Ok(v) => {
                                    let n = v.get("added").and_then(|x| x.as_i64()).unwrap_or(0);
                                    if n > 0 {
                                        crate::state::toast("已收藏");
                                    } else {
                                        crate::state::toast("已在收藏里");
                                    }
                                }
                                Err(e) => crate::state::toast_err(&e),
                            }
                        });
                    }
                >
                    <Icon name="i-heart" />
                </button>
                <button
                    class="oas-act oas-act--add"
                    type="button"
                    title="加入歌单"
                    aria-label="加入歌单"
                    on:click=move |ev| {
                        ev.stop_propagation();
                        s.pl_pick.set(None);
                        s.pl_pick_online.set(Some(vec![it.get_value()]));
                    }
                >
                    <Icon name="i-plus" />
                </button>
                <button
                    class="oas-act oas-act--dl"
                    type="button"
                    title="下载"
                    aria-label="下载"
                    on:click=move |ev| {
                        ev.stop_propagation();
                        let f = format_sig
                            .map(|s| s.get_untracked())
                            .unwrap_or_else(|| fmt.get_value());
                        let q = quality_sig
                            .map(|s| s.get_untracked())
                            .unwrap_or_else(|| qul.get_value());
                        online::download(s, &it.get_value(), &f, &q);
                    }
                >
                    <Icon name="i-download" />
                </button>
            </div>
        </div>
    }
}

#[component]
pub fn Online() -> impl IntoView {
    let s = store();
    let kw = RwSignal::new(String::new());
    // 搜索历史（localStorage，最多 8 条；点「搜索」/回车成功发起搜索时记入）。
    let hist = RwSignal::new(hist_load());
    let sources = RwSignal::new(Vec::<String>::new());
    let picked = RwSignal::new(std::collections::HashSet::<String>::new());
    let items = RwSignal::new(Vec::<OnlineItem>::new());
    let errors = RwSignal::new(Vec::<String>::new());
    let pl_url = RwSignal::new(String::new());
    // t167：在线「歌单搜索」——之前只有「粘贴链接解析」，没有按关键词搜歌单的入口，
    // 用户报「无法搜索歌单」。服务端 `/api/online/playlist/search` 早就有了。
    // 输入框与曲目搜索共用 `kw`：切换 tab 时不清空输入，也避免出现「搜完曲目切到
    // 搜歌单，输入框看着被清空」的错觉。
    let pl_hits = RwSignal::new(Vec::<(String, api::OnlineItem)>::new());
    let pl_busy = RwSignal::new(false);
    let pl_searched = RwSignal::new(false);
    let pl_err = RwSignal::new(String::new());
    let pl_hist = RwSignal::new(hist_load_key(&history_key(PL_HIST_KEY)));
    let link_hist = RwSignal::new(hist_load_key(&history_key(LINK_HIST_KEY)));
    // 在线「搜用户」：搜网易云用户 → 点进用户看他的歌单 → 点歌单进详情页。
    let user_hits = RwSignal::new(Vec::<api::OnlineUserProfile>::new());
    let user_total = RwSignal::new(0i64);
    let user_more = RwSignal::new(false);
    let user_off = RwSignal::new(0usize);
    let user_busy = RwSignal::new(false);
    let user_searched = RwSignal::new(false);
    let user_err = RwSignal::new(String::new());
    let user_hist = RwSignal::new(hist_load_key(&history_key(USER_HIST_KEY)));
    // 当前选中的用户（None = 正在看用户搜索结果）
    let user_picked = RwSignal::new(Option::<api::OnlineUserProfile>::None);
    let user_pls = RwSignal::new(Vec::<api::OnlineUserPlaylist>::new());
    let user_pl_busy = RwSignal::new(false);
    let user_pl_more = RwSignal::new(false);
    let user_pl_page = RwSignal::new(1usize);
    // 用户歌单列表每页条数：默认 30，分页条内可切 10/30/50。
    let user_pl_size = RwSignal::new(USER_PL_PAGE_SIZE);
    // 最近一次已发起的（用户, 页码, 每页条数），避免用户/页码/容量多个信号同时变化时重复请求。
    let user_pl_req = RwSignal::new(Option::<(String, usize, usize)>::None);
    let user_pl_err = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(false);
    let tab = RwSignal::new("search");
    // 搜索结果当前页（换关键词/换源/重新搜索时回到第 1 页）
    let page = RwSignal::new(1usize);
    // 搜索结果的来源标签：空串 = 「全部」；否则是源代号（kg / wy / …）。
    // 只做前端筛选，不触发请求：切标签不丢搜索词，也不丢已加载的各源结果。
    // 新一轮搜索（generation +1）时归零到「全部」；选中的源不在结果里时由
    // `effective_tab` 回落到「全部」。
    let src_tab = RwSignal::new(String::new());
    // 搜索结果每页条数：默认 30，分页条内可切 10/30/50。
    let search_size = RwSignal::new(SEARCH_PAGE_SIZE);
    // 空串 = 自动：搜索阶段不需要用户先定格式/音质，下载时才按偏好走。
    let format = RwSignal::new(String::new());
    let quality = RwSignal::new(String::new());
    // 「下载偏好」面板（默认收起，避免搜索前就被要求做选择）
    let dl_open = RwSignal::new(false);
    // 流式搜索：逐源结果块 / 单源报错 / 收尾信息 / 还没回来的源数
    let blocks = RwSignal::new(Vec::<api::SourceBlock>::new());
    let stream_errs = RwSignal::new(Vec::<(String, String, String)>::new());
    let done = RwSignal::new(Option::<(usize, i64, bool)>::None);
    let pending = RwSignal::new(0usize);
    let live = RwSignal::new(false);
    let generation = RwSignal::new(0u32);
    // 歌单搜索 / 用户搜索 / 用户歌单加载的请求代号：切 tab、超时兜底时 +1，迟到响应一律丢弃
    let pl_gen = RwSignal::new(0u32);
    let user_gen = RwSignal::new(0u32);
    let user_pl_gen = RwSignal::new(0u32);
    // 只重试失败源：`retry_mode` 让 do_search 保留已成功源的块（不清空整页），
    // `retrying` 是「正在重试的源」，用于在原位显示「重试中…」。
    let retry_mode = RwSignal::new(false);
    let retrying = RwSignal::new(Vec::<String>::new());
    let stream = std::rc::Rc::new(std::cell::RefCell::new(None::<api::SearchStream>));

    Effect::new(move |_| {
        let _ = s.reload.get();
        spawn_local(async move {
            match api::lx_scripts().await {
                Ok(v) => sources.set(v.sources),
                Err(_) => sources.set(Vec::new()),
            }
        });
    });

    // 搜索改走 NDJSON 流：哪个源先回就先渲染哪个源，首行到达即撤骨架屏。
    // 换关键词/再次回车会 abort 掉上一条流；流式不可用时回退到非流式接口。
    let do_search: std::rc::Rc<dyn Fn()> = {
        let stream = stream.clone();
        std::rc::Rc::new(move || {
            let term = kw.get_untracked().trim().to_string();
            if term.is_empty() {
                return;
            }
            // 把当前搜索词写回地址栏（replaceState，不新增历史）：这样从歌单详情
            // 返回 / 浏览器后退时仍带着 `?q=`，挂载时能从 LAST_SEARCH 快照恢复；
            // 侧栏重新点「在线」进入的是不带 q 的 `#/online`，不会自动回填旧词。
            if let Ok(history) = crate::util::win().history() {
                let _ = history.replace_state_with_url(
                    &wasm_bindgen::JsValue::NULL,
                    "",
                    Some(&format!("#/online?q={}", enc(&term))),
                );
            }
            // 记下上次搜索关键词（详情页「返回」已不再用它拼 `?q=`，避免自动回填旧词）。
            crate::util::ss_set(SEARCH_Q_KEY, &term);
            hist_record(&term);
            hist.set(hist_load());
            // 旧流先掐掉：迟到的行不能覆盖新搜索的结果
            if let Some(h) = stream.borrow_mut().take() {
                h.abort();
            }
            let my = generation.get_untracked().wrapping_add(1);
            generation.set(my);
            let picked_now: Vec<String> = picked.get_untracked().into_iter().collect();
            let expect_n = picked_now.len();
            let src = picked_now.join(",");
            let only_failed = retry_mode.get_untracked();
            retry_mode.set(false);
            if only_failed {
                // 「重试失败源」：只换失败的那几组，已成功源的结果保持可见。
                // 之前这里无条件清空 blocks/items，弱网下看起来就是「整页被刷白了」。
                stream_errs.update(|v| v.retain(|(src, _, _)| !picked_now.contains(src)));
                retrying.set(picked_now.clone());
                done.set(None);
                pending.set(expect_n);
                live.set(true);
            } else {
                retrying.set(Vec::new());
                loading.set(true);
                live.set(false);
                page.set(1);
                // 新一轮搜索：来源标签回到「全部」（上一轮的标签对新结果无意义）
                src_tab.set(String::new());
                err.set(String::new());
                errors.set(Vec::new());
                stream_errs.set(Vec::new());
                blocks.set(Vec::new());
                done.set(None);
                pending.set(expect_n);
                items.set(Vec::new());
            }

            let slot = stream.clone();
            // 回调是 Fn，闭包内只能借用：先把要用的字符串另存一份
            let term_ev = term.clone();
            let src_ev = src.clone();
            let on_event = move |ev: api::SearchEvent| {
                // 只认当前这一代：旧流的迟到事件直接丢弃
                if generation.get_untracked() != my {
                    return;
                }
                // 已经收尾（Done 或超时兜底）后，迟到事件一律丢弃
                if done.get_untracked().is_some() {
                    return;
                }
                match ev {
                    api::SearchEvent::Source(b) => {
                        pending.update(|n| *n = n.saturating_sub(1));
                        // 首批结果落地 —— 这正是流式的意义：立刻撤骨架屏
                        loading.set(false);
                        live.set(true);
                        let name = b.source.clone();
                        retrying.update(|v| v.retain(|s| s != &name));
                        blocks.update(|bs| match bs.iter_mut().find(|x| x.source == name) {
                            Some(old) => *old = b,
                            None => bs.push(b),
                        });
                        items.set(
                            blocks
                                .get_untracked()
                                .iter()
                                .flat_map(|x| x.items.clone())
                                .collect(),
                        );
                    }
                    api::SearchEvent::Error {
                        source,
                        error,
                        kind,
                    } => {
                        pending.update(|n| *n = n.saturating_sub(1));
                        loading.set(false);
                        let name = source.clone();
                        retrying.update(|v| v.retain(|s| s != &name));
                        stream_errs.update(|v| v.push((source, error, kind)));
                    }
                    api::SearchEvent::Done { ms, cancelled, .. } => {
                        done.set(Some((items.get_untracked().len(), ms, cancelled)));
                        loading.set(false);
                        live.set(false);
                        pending.set(0);
                        retrying.set(Vec::new());
                        LAST_SEARCH.with(|c| {
                            *c.borrow_mut() = Some(SearchCache {
                                term: term_ev.clone(),
                                items: items.get_untracked(),
                                blocks: blocks.get_untracked(),
                                stream_errs: stream_errs.get_untracked(),
                                done: done.get_untracked(),
                                errors: errors.get_untracked(),
                                page: page.get_untracked(),
                            });
                        });
                    }
                    api::SearchEvent::Fallback => {
                        // 流式不可用：回退到非流式接口，行为与改造前一致
                        live.set(false);
                        let t = term_ev.clone();
                        let s = src_ev.clone();
                        spawn_local(async move {
                            match api::online_search(&t, &s, SEARCH_LIMIT).await {
                                Ok(v) => {
                                    if generation.get_untracked() != my {
                                        return;
                                    }
                                    if !err.get_untracked().is_empty() {
                                        err.set(String::new());
                                    }
                                    errors.set(
                                        v.errors
                                            .iter()
                                            .map(|e| {
                                                format!(
                                                    "{}：{}",
                                                    crate::source::label(&e.source),
                                                    e.error
                                                )
                                            })
                                            .collect(),
                                    );
                                    items.set(v.items);
                                    done.set(Some((items.get_untracked().len(), 0, false)));
                                    LAST_SEARCH.with(|c| {
                                        let its = items.get_untracked();
                                        *c.borrow_mut() = Some(SearchCache {
                                            term: t.clone(),
                                            items: its.clone(),
                                            blocks: Vec::new(),
                                            stream_errs: Vec::new(),
                                            done: Some((its.len(), 0, false)),
                                            errors: errors.get_untracked(),
                                            page: page.get_untracked(),
                                        });
                                    });
                                }
                                Err(e) => {
                                    if generation.get_untracked() == my {
                                        err.set(e);
                                    }
                                }
                            }
                            if generation.get_untracked() == my {
                                loading.set(false);
                            }
                        });
                    }
                }
            };
            let handle = api::search_stream(&term, &src, SEARCH_LIMIT, on_event);
            *slot.borrow_mut() = Some(handle);
            // 超时兜底：流式接口卡住时（服务端不回 Done / 网络半开），最长
            // `SEARCH_STREAM_TIMEOUT_MS` 后强制结束 loading/live、abort 流并允许重试。
            let wd_slot = stream.clone();
            spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(SEARCH_STREAM_TIMEOUT_MS).await;
                if generation.get_untracked() != my {
                    return;
                }
                if loading.get_untracked() || live.get_untracked() || pending.get_untracked() > 0 {
                    if let Some(h) = wd_slot.borrow_mut().take() {
                        h.abort();
                    }
                    loading.set(false);
                    live.set(false);
                    pending.set(0);
                    retrying.set(Vec::new());
                    let n = items.get_untracked().len();
                    if done.get_untracked().is_none() {
                        done.set(Some((n, SEARCH_STREAM_TIMEOUT_MS as i64, true)));
                    }
                    if n == 0 && err.get_untracked().is_empty() {
                        err.set("搜索超时：来源响应过慢，已结束等待，可重试".to_string());
                    }
                }
            });
        })
    };
    // 离开页面无需手动清理：视图卸载 → 事件处理闭包（持有 Rc）释放 →
    // `SearchStream` 的 Drop 自动 abort，仍在读的流会立刻断掉。

    let source_chips = move || {
        sources
            .get()
            .into_iter()
            .map(|name| {
                let n = name.clone();
                let active = picked.get().contains(&name);
                view! {
                    <button
                        type="button"
                        class="ty-chip oas-src"
                        class:active=active
                        title=name.clone()
                        on:click=move |_| {
                            let mut set = picked.get();
                            if !set.remove(&n) {
                                set.insert(n.clone());
                            }
                            picked.set(set);
                            // 换源后结果会变，分页回到第 1 页
                            page.set(1);
                        }
                    >
                        // 芯片显示中文源名（用户看到 `wy`/`kg` 就是这里漏了 label）
                        {crate::source::label(&name)}
                    </button>
                }
            })
            .collect_view()
    };

    SEARCH_ACTION.with(|c| *c.borrow_mut() = Some(do_search.clone()));

    // `do_search` 现在带 Rc（取消句柄），不是 Copy：每个用点各留一份
    let ds_enter = do_search.clone();
    let ds_btn = do_search.clone();

    // 深链带入关键词：`#/online?q=…`（搜索页「没有匹配」的空态用这个跳过来）。
    // `Route::Online` 不解析 query，所以这里自己从 hash 取；只在挂载时跑一次。
    {
        let ds = do_search.clone();
        Effect::new(move |_| {
            let h = crate::util::current_hash();
            // 歌单搜索返回（`tab=pls`）由下方专门的 Effect 处理，这里不抢关键词。
            if hash_query_value(&h, "tab") == Some("pls") {
                return;
            }
            let hash_q = h.split_once("?q=").map(|(_, tail)| {
                let raw = tail.split('&').next().unwrap_or("");
                crate::util::dec(raw).trim().to_string()
            });
            // 从歌单详情返回：先用上一轮结果快照恢复，避免整页重新请求一遍。
            let restore = |term: &str| -> bool {
                if items.get_untracked().is_empty() {
                    let hit = LAST_SEARCH.with(|c| {
                        c.borrow()
                            .as_ref()
                            .filter(|x| x.term == term && !x.items.is_empty())
                            .cloned()
                    });
                    if let Some(c) = hit {
                        items.set(c.items);
                        blocks.set(c.blocks);
                        stream_errs.set(c.stream_errs);
                        done.set(c.done);
                        errors.set(c.errors);
                        page.set(c.page.max(1));
                        src_tab.set(String::new());
                        return true;
                    }
                }
                false
            };
            match hash_q {
                Some(term) if !term.is_empty() => {
                    // 深链消费完立刻把地址栏还原成 `#/online`：否则 `?q=` 一直留在 hash 里，
                    // 刷新 / 再次进入 / 切走再回来都会重新自动填入同一个词并自动搜索
                    // （用户反馈「老是会自动填入同花顺」）。hash 路由下 replaceState 不触发
                    // hashchange，也不影响下面 kw/tab 的已设置状态。
                    if let Ok(history) = crate::util::win().history() {
                        let _ = history.replace_state_with_url(
                            &wasm_bindgen::JsValue::NULL,
                            "",
                            Some("#/online"),
                        );
                    }
                    if kw.get_untracked() == term {
                        return;
                    }
                    kw.set(term.clone());
                    tab.set("search");
                    if !restore(&term) {
                        ds();
                    }
                }
                // 没有深链关键词：保持搜索框空白，不再自动回填上次搜索词
                // （歌单详情「返回」现在回到不带 `?q=` 的 `#/online`）。
                _ => {}
            }
        });
    }

    // 来源标签栏的数据源：流式用已到达的 blocks；非流式回退（blocks 为空）时把平铺的
    // items 按 source 分组，两条路径共用同一套标签 / 筛选 / 分页逻辑。
    let tab_list = move || -> Vec<api::SourceBlock> {
        let bs = blocks.get();
        if bs.is_empty() {
            group_items_by_source(&items.get())
        } else {
            bs
        }
    };

    // 当前标签下实际展示的结果（「全部下载」也跟着当前标签走，
    // 避免「显示酷狗 7 条、点全部下载却下 107 条」）。
    let shown_items = move || -> Vec<OnlineItem> {
        let bs = tab_list();
        let all_srcs = sources.get_untracked();
        let tab = effective_tab(&src_tab.get(), &bs, &all_srcs);
        blocks_for_tab(bs, &tab)
            .into_iter()
            .flat_map(|b| b.items)
            .collect()
    };

    // 结果头条数 / 分页条总数：跟随当前标签
    let shown_total = Signal::derive(move || shown_items().len());

    // 来源标签栏：全部 + 全部已配置来源（带条数，0 条也显示），常驻。
    // 点击只切前端筛选、页码回 1，不动搜索词与已加载结果。
    let src_tab_bar = move || {
        let bs = tab_list();
        let all_srcs = sources.get();
        let tabs = source_tabs_all(&all_srcs, &bs);
        let total: usize = bs.iter().map(|b| b.items.len()).sum();
        let cur = effective_tab(&src_tab.get(), &bs, &all_srcs);
        let all_on = cur.is_empty();
        view! {
            <div class="oas-src-tabs" role="tablist" aria-label="按来源筛选搜索结果">
                <button
                    type="button"
                    role="tab"
                    class="oas-src-tab"
                    class:active=all_on
                    aria-selected=if all_on { "true" } else { "false" }
                    on:click=move |_| {
                        src_tab.set(String::new());
                        page.set(1);
                    }
                >
                    <span class="oas-src-tab-name">"全部"</span>
                    <span class="oas-src-tab-n">{total}</span>
                </button>
                {tabs
                    .into_iter()
                    .map(|(src, n)| {
                        let on = cur == src;
                        let label = crate::source::label(&src);
                        let title = src.clone();
                        let key = src.clone();
                        view! {
                            <button
                                type="button"
                                role="tab"
                                class="oas-src-tab"
                                class:active=on
                                aria-selected=if on { "true" } else { "false" }
                                title=title
                                on:click=move |_| {
                                    src_tab.set(key.clone());
                                    page.set(1);
                                }
                            >
                                <span class="oas-src-tab-name">{label}</span>
                                <span class="oas-src-tab-n">{n}</span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        }
            .into_any()
    };

    // 非流式路径（回退时）用平铺列表：按当前来源标签筛完再分页，序号保持全局序号
    let flat_rows = move || {
        let f = format.get();
        let q = quality.get();
        let all = items.get();
        let bs = group_items_by_source(&all);
        let all_srcs = sources.get_untracked();
        let tab = effective_tab(&src_tab.get(), &bs, &all_srcs);
        let all: Vec<OnlineItem> = if tab.is_empty() {
            all
        } else {
            all.into_iter().filter(|i| i.source == tab).collect()
        };
        let ps = search_size.get().max(1);
        let cur = clamp_page(page.get(), all.len(), ps);
        let start = (cur - 1) * ps;
        all
            .into_iter()
            .skip(start)
            .take(ps)
            .enumerate()
            .map(|(i, it)| {
                view! { <OnlineRow item=it idx=start + i + 1 format=f.clone() quality=q.clone() /> }
            })
            .collect_view()
    };

    // 流式路径：按源分组，看得出是哪个源、多少条、用时多久；先按来源标签筛，再按全局序号分页
    let grouped_rows = move || {
        let f = format.get();
        let q = quality.get();
        let pg = page.get();
        let ps = search_size.get().max(1);
        let bs = tab_list();
        let all_srcs = sources.get_untracked();
        let tab = effective_tab(&src_tab.get(), &bs, &all_srcs);
        page_of_blocks(blocks_for_tab(bs, &tab), pg, ps)
            .into_iter()
            .map(|(start, b)| {
                let meta = format!("{} 条 · {}ms", b.count, b.ms);
                view! {
                    <div class="oas-block">
                        <div class="oas-block-head">
                            <span class="oas-plat" title=b.source.clone()>
                                {crate::source::label(&b.source)}
                            </span>
                            <span class="oas-block-meta">{meta}</span>
                        </div>
                        <div class="oas-list">
                            {b
                                .items
                                .into_iter()
                                .enumerate()
                                .map(|(i, it)| {
                                    view! { <OnlineRow item=it idx=start + i + 1 format=f.clone() quality=q.clone() /> }
                                })
                                .collect_view()}
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    // 单源失败只占一行小字，不打断整条流
    let stream_err_rows = move || {
        stream_errs
            .get()
            .into_iter()
            .map(|(src, msg, _kind)| {
                let label = crate::source::label(&src);
                view! { <p class="oas-err">{format!("{label}：{msg}")}</p> }
            })
            .collect_view()
    };

    // done 之前的轻提示：「仍在搜索 n 个源…」
    let still = move || -> String {
        if done.get().is_some() || !live.get() {
            return String::new();
        }
        let n = pending.get();
        if n > 0 {
            format!("仍在搜索 {n} 个源…")
        } else {
            "仍在搜索…".to_string()
        }
    };

    // t167：在线搜歌单（按关键词）。选中的源里逐个搜，结果带 source 以便点进详情。
    let do_pl_search = move || {
        if pl_busy.get_untracked() {
            return;
        }
        let term = kw.get_untracked().trim().to_string();
        if term.is_empty() {
            return;
        }
        let hkey = history_key(PL_HIST_KEY);
        hist_record_key(&hkey, &term);
        pl_hist.set(hist_load_key(&hkey));
        let mut srcs: Vec<String> = picked.get_untracked().into_iter().collect();
        if srcs.is_empty() {
            srcs = sources.get_untracked();
        }
        srcs.sort();
        let my = pl_gen.get_untracked().wrapping_add(1);
        pl_gen.set(my);
        pl_busy.set(true);
        pl_err.set(String::new());
        pl_searched.set(false);
        pl_hits.set(Vec::new());
        // 前端超时兜底：20s 未返回就作废本次请求并复位 busy，允许重试
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(PL_SEARCH_TIMEOUT_MS).await;
            if pl_gen.get_untracked() != my || !pl_busy.get_untracked() {
                return;
            }
            pl_gen.set(my.wrapping_add(1));
            pl_busy.set(false);
            pl_err.set("搜索歌单超时，请检查网络后重试".to_string());
            pl_searched.set(true);
        });
        spawn_local(async move {
            let mut out: Vec<(String, api::OnlineItem)> = Vec::new();
            let mut errs: Vec<String> = Vec::new();
            for s in srcs {
                // 已切走 tab / 超时 / 有新搜索：停止后续源请求，迟到结果丢弃
                if pl_gen.get_untracked() != my {
                    return;
                }
                match api::online_playlist_search(&term, &s).await {
                    Ok(r) => {
                        for it in r.playlists {
                            out.push((s.clone(), it));
                        }
                    }
                    Err(e) => {
                        // tx / mg 没有歌单搜索能力（服务端回 unsupported / not implemented），
                        // 不算错误，别把「源不支持」当成失败糊在结果页上。
                        let low = e.to_lowercase();
                        if !(low.contains("unsupported")
                            || low.contains("not supported")
                            || low.contains("not implemented"))
                        {
                            errs.push(format!("{}：{}", crate::source::label(&s), e));
                        }
                    }
                }
            }
            if pl_gen.get_untracked() != my {
                return;
            }
            let err_text = errs.join("；");
            pl_hits.set(out.clone());
            if !err_text.is_empty() {
                pl_err.set(err_text.clone());
            }
            // 记下快照：从歌单详情返回时按词恢复结果（滚动位置在离开页面时补写）。
            LAST_PL_SEARCH.with(|c| {
                *c.borrow_mut() = Some(PlSearchCache {
                    term: term.clone(),
                    hits: out,
                    searched: true,
                    err: err_text,
                    scroll: 0.0,
                });
            });
            pl_busy.set(false);
            pl_searched.set(true);
        });
    };

    // 从歌单详情返回（`#/online?tab=pls&q=…`）：先用上一轮歌单搜索快照恢复结果与
    // 滚动位置，没有快照才重新搜。挂载时消费一次 query 并还原地址栏。
    {
        Effect::new(move |_| {
            let h = crate::util::current_hash();
            if hash_query_value(&h, "tab") != Some("pls") {
                return;
            }
            let term = hash_query_value(&h, "q")
                .map(crate::util::dec)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if term.is_empty() {
                return;
            }
            if let Ok(history) = crate::util::win().history() {
                let _ = history.replace_state_with_url(
                    &wasm_bindgen::JsValue::NULL,
                    "",
                    Some("#/online"),
                );
            }
            kw.set(term.clone());
            tab.set("pls");
            let hit = LAST_PL_SEARCH.with(|c| {
                c.borrow()
                    .as_ref()
                    .filter(|x| x.term == term)
                    .cloned()
            });
            if let Some(c) = hit {
                pl_hits.set(c.hits);
                pl_searched.set(c.searched);
                pl_err.set(c.err);
                let target = c.scroll;
                if target > 1.0 {
                    spawn_local(async move {
                        for _ in 0..16 {
                            gloo_timers::future::TimeoutFuture::new(100).await;
                            let Some(main) =
                                crate::util::doc().query_selector(".ty-main").ok().flatten()
                            else {
                                continue;
                            };
                            let max =
                                (main.scroll_height() - main.client_height()).max(0) as f64;
                            if max <= 0.0 {
                                continue;
                            }
                            let target = target.min(max);
                            main.set_scroll_top(target as i32);
                            if (main.scroll_top() as f64) >= target - 2.0 {
                                break;
                            }
                        }
                    });
                }
            } else {
                do_pl_search();
            }
        });
    }

    // 离开在线页时记下歌单搜索状态与滚动位置（`.ty-main` 是滚动容器），供详情返回恢复。
    on_cleanup(move || {
        if tab.get_untracked() != "pls" {
            return;
        }
        let term = kw.get_untracked().trim().to_string();
        if term.is_empty() {
            return;
        }
        let scroll = crate::util::doc()
            .query_selector(".ty-main")
            .ok()
            .flatten()
            .map(|m| m.scroll_top() as f64)
            .unwrap_or(0.0);
        LAST_PL_SEARCH.with(|c| {
            *c.borrow_mut() = Some(PlSearchCache {
                term,
                hits: pl_hits.get_untracked(),
                searched: pl_searched.get_untracked(),
                err: pl_err.get_untracked(),
                scroll,
            });
        });
    });

    let pl_hit_cards = move || {
        pl_hits
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (src, it))| {
                let term = kw.get_untracked().trim().to_string();
                let href = if term.is_empty() {
                    format!("#/online/pl/{}?source={}", enc(&it.id), enc(&src))
                } else {
                    format!(
                        "#/online/pl/{}?source={}&from=online&q={}&tab=pls",
                        enc(&it.id),
                        enc(&src),
                        enc(&term)
                    )
                };
                let creator = it
                    .rest
                    .get("creator")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let tc = it
                    .rest
                    .get("track_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let meta = if creator.is_empty() {
                    format!("{} 首 · {}", tc, crate::source::label(&src))
                } else {
                    format!("{} 首 · {} · {}", tc, creator, crate::source::label(&src))
                };
                let desc = it
                    .rest
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                view! {
                    <OnlinePlCard
                        href=href
                        cover=it.cover.clone()
                        name=it.name.clone()
                        meta=meta
                        no=i + 1
                        description=desc
                        source=src.clone()
                        id=it.id.clone()
                    />
                }
            })
            .collect_view()
    };

    // t10：在线搜用户（服务端目前只有网易云支持）。`append=false` 重新搜，`append=true` 加载更多。
    let do_user_search = move |append: bool| {
        if user_busy.get_untracked() {
            return;
        }
        let term = kw.get_untracked().trim().to_string();
        if term.is_empty() {
            return;
        }
        let off = if append { user_off.get_untracked() } else { 0 };
        if !append {
            let hkey = history_key(USER_HIST_KEY);
            hist_record_key(&hkey, &term);
            user_hist.set(hist_load_key(&hkey));
        }
        let my = user_gen.get_untracked().wrapping_add(1);
        user_gen.set(my);
        user_busy.set(true);
        user_err.set(String::new());
        if !append {
            user_searched.set(false);
            user_hits.set(Vec::new());
            user_total.set(0);
            user_more.set(false);
            user_off.set(0);
            // 重新搜用户：收起上一个用户的空间
            user_picked.set(None);
            user_pls.set(Vec::new());
            user_pl_more.set(false);
            user_pl_req.set(None);
            user_pl_page.set(1);
            user_pl_err.set(String::new());
            user_pl_gen.update(|n| *n = n.wrapping_add(1));
            user_pl_busy.set(false);
        }
        // 前端超时兜底：20s 未返回就作废本次请求并复位 busy，允许重试
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(USER_SEARCH_TIMEOUT_MS).await;
            if user_gen.get_untracked() != my || !user_busy.get_untracked() {
                return;
            }
            user_gen.set(my.wrapping_add(1));
            user_busy.set(false);
            user_err.set(
                if append {
                    "加载更多用户超时，请重试"
                } else {
                    "搜索用户超时，请检查网络后重试"
                }
                .to_string(),
            );
            user_searched.set(true);
        });
        spawn_local(async move {
            let res = api::online_user_search(&term, USER_PAGE_SIZE, off).await;
            // 已切走 tab / 超时 / 有新搜索：迟到结果丢弃，不碰 busy
            if user_gen.get_untracked() != my {
                return;
            }
            match res {
                Ok(r) => {
                    user_total.set(r.total);
                    user_more.set(r.has_more);
                    user_off.set(off + r.items.len());
                    if append {
                        user_hits.update(|v| v.extend(r.items));
                    } else {
                        user_hits.set(r.items);
                    }
                }
                Err(e) => {
                    if append {
                        crate::state::toast_err(&format!("加载更多用户失败：{e}"));
                    } else {
                        user_err.set(e);
                    }
                }
            }
            user_busy.set(false);
            user_searched.set(true);
        });
    };

    // 点用户 / 翻页：加载他空间里的歌单（每页 USER_PL_PAGE_SIZE=30 条）。
    // 用 StoredValue<Rc<dyn Fn(usize)>> 存一份可复用 loader（Copy，多处按钮可调）。
    let load_pl_page_fn: std::rc::Rc<dyn Fn(usize)> = std::rc::Rc::new(move |page: usize| {
            let Some(u) = user_picked.get_untracked() else {
                return;
            };
            let uid = u.uid.clone();
            let page = page.max(1);
            let ps = user_pl_size.get_untracked().max(1);
            let req_key = (uid.clone(), page, ps);
            if user_pl_req.get_untracked().as_ref() == Some(&req_key) {
                return;
            }
            user_pl_req.set(Some(req_key));
            let off = (page - 1) * ps;
            let my = user_pl_gen.get_untracked().wrapping_add(1);
            user_pl_gen.set(my);
            user_pl_page.set(page);
            user_pl_busy.set(true);
            user_pl_err.set(String::new());
            // 前端超时兜底
            spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(USER_SEARCH_TIMEOUT_MS).await;
                if user_pl_gen.get_untracked() != my || !user_pl_busy.get_untracked() {
                    return;
                }
                user_pl_gen.set(my.wrapping_add(1));
                user_pl_busy.set(false);
                user_pl_err.set("加载用户歌单超时，请重试".to_string());
            });
            spawn_local(async move {
                let res = api::online_user_playlists(&uid, ps, off).await;
                if user_pl_gen.get_untracked() != my {
                    return;
                }
                match res {
                    Ok(r) => {
                        user_pl_more.set(r.more);
                        user_pls.set(r.items);
                    }
                    Err(e) => {
                        user_pl_err.set(e);
                        user_pls.set(Vec::new());
                        user_pl_more.set(false);
                    }
                }
                user_pl_busy.set(false);
            });
    });
    let load_pl_page = StoredValue::new_local(load_pl_page_fn);
    // 分页条只改 `user_pl_page` / `user_pl_size`；由这里统一触发加载（loader 内部已去重）。
    Effect::new(move |_| {
        if user_picked.get().is_none() {
            return;
        }
        let _ = user_pl_page.get();
        let _ = user_pl_size.get();
        let load = load_pl_page.get_value();
        load(user_pl_page.get_untracked());
    });

    // 点用户：重置到第 1 页并加载他空间里的歌单
    let pick_user = move |u: api::OnlineUserProfile| {
        user_picked.set(Some(u));
        user_pls.set(Vec::new());
        user_pl_more.set(false);
        user_pl_page.set(1);
        user_pl_err.set(String::new());
        user_pl_gen.update(|n| *n = n.wrapping_add(1));
        let load = load_pl_page.get_value();
        load(1);
    };

    // 深链进入在线用户空间：`#/online?tab=user&uid=…&source=…&nick=…&avatar=…`
    // （在线歌单详情页的创建者头像/昵称点进来）。没带 uid 只带 `q=` / `nick=` 时
    // 退化为按昵称搜用户。与 `?q=` 一样挂载时消费一次并还原地址栏，避免刷新反复跳转。
    {
        Effect::new(move |_| {
            let h = crate::util::current_hash();
            if hash_query_value(&h, "tab") != Some("user") {
                return;
            }
            let dec_opt = |k: &str| {
                hash_query_value(&h, k)
                    .map(crate::util::dec)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            let uid = dec_opt("uid");
            let nick = dec_opt("nick");
            let q = dec_opt("q");
            if uid.is_empty() && q.is_empty() && nick.is_empty() {
                return;
            }
            if let Ok(history) = crate::util::win().history() {
                let _ = history.replace_state_with_url(
                    &wasm_bindgen::JsValue::NULL,
                    "",
                    Some("#/online"),
                );
            }
            tab.set("user");
            if !uid.is_empty() {
                let source = dec_opt("source");
                let avatar = dec_opt("avatar");
                pick_user(api::OnlineUserProfile {
                    source: if source.is_empty() {
                        "wy".to_string()
                    } else {
                        source
                    },
                    uid,
                    nickname: nick,
                    avatar,
                    signature: String::new(),
                    playlist_count: 0,
                });
            } else {
                kw.set(if q.is_empty() { nick } else { q });
                do_user_search(false);
            }
        });
    }

    let user_cards = move || {
        user_hits
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, u)| {
                let avatar = u.avatar.clone();
                let sig = u.signature.trim().to_string();
                let meta = if sig.is_empty() {
                    format!(
                        "{} 个歌单 · {}",
                        u.playlist_count,
                        crate::source::label(&u.source)
                    )
                } else {
                    format!("{} 个歌单 · {sig}", u.playlist_count)
                };
                let uu = u.clone();
                view! {
                    <button
                        type="button"
                        class="oas-card oas-user-card"
                        title=meta.clone()
                        on:click=move |_| pick_user(uu.clone())
                    >
                        <div class="oas-card-cover oas-user-cover">
                            <img src=img_src(&avatar) alt="" loading="lazy" />
                            <span class="oas-card-no">{format!("{:02}", i + 1)}</span>
                        </div>
                        <div class="oas-card-body">
                            <span class="oas-card-name">{u.nickname.clone()}</span>
                            <span class="oas-card-meta">{meta.clone()}</span>
                        </div>
                    </button>
                }
            })
            .collect_view()
    };

    let user_pl_cards = move || {
        let src = user_picked
            .get()
            .map(|u| u.source)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "wy".to_string());
        let page_no = user_pl_page.get().max(1).saturating_sub(1) * user_pl_size.get().max(1);
        user_pls
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let term = kw.get_untracked().trim().to_string();
                let href = if term.is_empty() {
                    format!("#/online/pl/{}?source={}", enc(&p.id), enc(&src))
                } else {
                    format!(
                        "#/online/pl/{}?source={}&from=online&q={}",
                        enc(&p.id),
                        enc(&src),
                        enc(&term)
                    )
                };
                let creator = p.creator.clone();
                let meta = if creator.trim().is_empty() {
                    format!("{} 首", p.track_count)
                } else {
                    format!("{} 首 · {}", p.track_count, creator)
                };
                view! {
                    <OnlinePlCard
                        href=href
                        cover=p.cover.clone()
                        name=p.name.clone()
                        meta=meta
                        no=page_no + i + 1
                        description=p.description.clone()
                        source=src.clone()
                        id=p.id.clone()
                    />
                }
            })
            .collect_view()
    };
    // 用户歌单总数：优先用用户资料里的 playlist_count；若还有下一页/已加载更多，保证总页数不缩水。
    let user_pl_total = Signal::derive(move || {
        let cnt = user_picked
            .get()
            .map(|u| u.playlist_count.max(0) as usize)
            .unwrap_or(0);
        let ps = user_pl_size.get().max(1);
        let loaded = user_pl_page.get().saturating_sub(1) * ps + user_pls.get().len();
        if user_pl_more.get() {
            cnt.max(loaded + 1)
        } else {
            cnt.max(loaded)
        }
    });

    // t109：搜索结果也走互斥五态 ——「出错」与「没有内容」不可能同屏。
    //
    // 重试不能用 `Callback` 直接装 `do_search`：它是 `Rc<dyn Fn()>`（!Send），
    // 而 `Callback`/`Signal` 都要求 Send + Sync。这里改走「信号打点 + Effect 触发」，
    // 回调里只捕获 Copy 的 RwSignal，`do_search` 留在闭包里不出现在信号中。
    let retry_tick = RwSignal::new(0u32);
    let retry_srcs = RwSignal::new(Option::<Vec<String>>::None);
    let retry_search = Callback::new(move |_| {
        retry_srcs.set(None);
        retry_tick.update(|n| *n += 1);
    });
    // 「重试失败源」：do_search 是同步读 picked 生成 src 快照，这里临时收窄再还原，
    // 用户的源勾选不会被改掉。
    let retry_failed = Callback::new(move |_| {
        let list: Vec<String> = stream_errs
            .get_untracked()
            .into_iter()
            .map(|(s, _, _)| s)
            .collect();
        if list.is_empty() {
            return;
        }
        retry_srcs.set(Some(list));
        // 标记「只补失败源」：do_search 见到它就保留已成功源的结果
        retry_mode.set(true);
        retry_tick.update(|n| *n += 1);
    });
    {
        let ds = do_search.clone();
        Effect::new(move |_| {
            if retry_tick.get() == 0 {
                return;
            }
            match retry_srcs.get_untracked() {
                Some(list) if !list.is_empty() => {
                    let prev = picked.get_untracked();
                    picked.set(list.into_iter().collect());
                    ds();
                    picked.set(prev);
                }
                _ => ds(),
            }
        });
    }
    let search_vs = {
        let retry = retry_search;
        Signal::derive(move || {
            if loading.get() && blocks.get().is_empty() {
                return ViewState::Loading;
            }
            if items.get().is_empty() {
                // 整条链路失败（流式与非流式都挂）时 api 层把错误塞进 `err`：
                // 这里必须先消化它，否则页面会「上面一条红字 + 下面『输入关键词』」自相矛盾。
                let hard = err.get();
                if !hard.is_empty() {
                    return state_view::from_error(hard, retry);
                }
                let legacy = errors.get();
                if !legacy.is_empty() {
                    let msg = legacy.join("；");
                    return state_view::from_error(msg, retry);
                }
                if done.get().is_some() && !stream_errs.get().is_empty() {
                    let msg = stream_errs
                        .get()
                        .into_iter()
                        .map(|(s, e, _k)| format!("{}：{e}", crate::source::label(&s)))
                        .collect::<Vec<_>>()
                        .join("；");
                    return state_view::from_error(msg, retry);
                }
                if done.get().is_some() {
                    return ViewState::Empty {
                        text: "没有搜到结果".to_string(),
                        hint: Some("换个关键词，或在「源」里添加更多源".to_string()),
                    };
                }
                return ViewState::Empty {
                    text: "输入关键词后回车搜索".to_string(),
                    hint: None,
                };
            }
            ViewState::Ready
        })
    };
    let partial = move || -> Option<String> {
        if items.get().is_empty() || stream_errs.get().is_empty() {
            return None;
        }
        let errs = stream_errs.get();
        let names: Vec<String> = errs
            .iter()
            .map(|(s, _, _)| crate::source::label(s))
            .collect();
        Some(format!(
            "{} 个源失败（{}），已显示 {} 个源的结果",
            names.len(),
            names.join("、"),
            blocks.get().len()
        ))
    };

    let live_text = move || {
        // 状态读数严格按当前 tab 计算：搜用户/搜歌单时，曲目搜索的 loading/live 不能串台。
        match tab.get() {
            "pls" => {
                if pl_busy.get() {
                    "搜索歌单中…".to_string()
                } else if pl_searched.get() {
                    format!("{} 个歌单", pl_hits.get().len())
                } else {
                    "多源待命".to_string()
                }
            }
            "user" => {
                if user_busy.get() {
                    "搜索用户中…".to_string()
                } else if user_pl_busy.get() {
                    "加载用户歌单中…".to_string()
                } else if let Some(u) = user_picked.get() {
                    let pg = user_pl_page.get();
                    if pg > 1 {
                        format!("{} 的歌单 · 第 {} 页", u.nickname, pg)
                    } else {
                        format!("{} 的歌单", u.nickname)
                    }
                } else if user_searched.get() {
                    let n = user_hits.get().len();
                    let total = user_total.get();
                    if total > n as i64 {
                        format!("{n} / {total} 个用户")
                    } else {
                        format!("{n} 个用户")
                    }
                } else {
                    "用户搜索（网易云）".to_string()
                }
            }
            "link" => "粘贴歌单链接直达详情".to_string(),
            _ => {
                if loading.get() || live.get() {
                    let n = pending.get();
                    if n > 0 {
                        format!("{n} 个源搜索中")
                    } else {
                        "搜索中…".to_string()
                    }
                } else {
                    "多源待命".to_string()
                }
            }
        }
    };
    // 切换 tab：离开「搜歌单 / 搜用户」时作废各自在途请求并复位 busy 与提示态，
    // 防止在别的 tab 里继续显示「搜索中…」或卡死的 loading。
    let switch_tab = move |next: &'static str| {
        let cur = tab.get_untracked();
        if cur == next {
            return;
        }
        tab.set(next);
        if cur == "pls" {
            pl_gen.update(|n| *n = n.wrapping_add(1));
            pl_busy.set(false);
            pl_err.set(String::new());
            pl_searched.set(false);
        }
        if cur == "user" {
            user_gen.update(|n| *n = n.wrapping_add(1));
            user_busy.set(false);
            user_err.set(String::new());
            user_searched.set(false);
            // 收起用户空间并作废在途歌单加载，回到用户 tab 时从列表重新点
            user_picked.set(None);
            user_pls.set(Vec::new());
            user_pl_more.set(false);
            user_pl_req.set(None);
            user_pl_page.set(1);
            user_pl_gen.update(|n| *n = n.wrapping_add(1));
            user_pl_busy.set(false);
            user_pl_err.set(String::new());
        }
    };
    // 歌单链接：纯前端解析出 (source, id) 后直接跳服务端分页的详情页，不在这里拉整单曲目。
    let go_link = move || {
        let input = pl_url.get_untracked();
        let pick: Vec<String> = picked.get_untracked().into_iter().collect();
        let fallback = if pick.len() == 1 {
            pick[0].clone()
        } else {
            String::new()
        };
        match parse_playlist_link_target(&input, &fallback) {
            Ok((src, id)) => {
                let raw = input.trim().to_string();
                if !raw.is_empty() {
                    let hkey = history_key(LINK_HIST_KEY);
                    hist_record_key(&hkey, &raw);
                    link_hist.set(hist_load_key(&hkey));
                }
                err.set(String::new());
                crate::util::navigate(&format!("#/online/pl/{}?source={}", enc(&id), enc(&src)));
            }
            Err(e) => err.set(e),
        }
    };
    // 待机态：还没有任何搜索动作、也没有结果/错误 —— 此时展示「试搜」面板而非空态文字。
    let idle = move || {
        !loading.get()
            && items.get().is_empty()
            && blocks.get().is_empty()
            && err.get().is_empty()
            && errors.get().is_empty()
            && done.get().is_none()
            && stream_errs.get().is_empty()
    };

    view! {
        <div class="ty-page oas">
            <PageHead
                title="在线音乐"
                sub="多平台同时搜索，哪个源先回来先显示；搜到即可试听、收藏、加入歌单或下载。"
            />
            <OnlineHealthPanel />
            <OnlinePlayDock />

            // 一行搜索：输入 + 开搜 + 当前状态读数
            <div class="oas-search">
                <div class="oas-inputwrap">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        autocomplete="off"
                        autocapitalize="off"
                        spellcheck="false"
                        aria-label=move || match tab.get() {
                            "pls" => "搜索在线歌单",
                            "user" => "搜索在线用户",
                            _ => "搜索在线曲目",
                        }
                        placeholder=move || match tab.get() {
                            "pls" => "搜索在线歌单（如：周杰伦、摇滚）…",
                            "user" => "搜索用户昵称（如：周杰伦）…",
                            _ => "曲目 / 艺术家 / 专辑…",
                        }
                        prop:value=move || kw.get()
                        on:input=move |ev| {
                            let v = event_target_value(&ev);
                            kw.set(v);
                            page.set(1);
                        }
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" {
                                match tab.get_untracked() {
                                    "pls" => do_pl_search(),
                                    "user" => do_user_search(false),
                                    _ => {
                                        tab.set("search");
                                        ds_enter();
                                    }
                                }
                            }
                        }
                    />
                </div>
                <button
                    type="button"
                    class="ty-btn primary oas-go"
                    id="online-go"
                    disabled=move || {
                        (tab.get() == "pls" && pl_busy.get())
                            || (tab.get() == "user" && user_busy.get())
                    }
                    on:click=move |_| {
                        match tab.get_untracked() {
                            "pls" => do_pl_search(),
                            "user" => do_user_search(false),
                            _ => {
                                tab.set("search");
                                ds_btn();
                            }
                        }
                    }
                >
                    <Icon name="i-search" />
                    {move || match tab.get() {
                        "pls" => if pl_busy.get() { "搜索中…" } else { "搜歌单" }.to_string(),
                        "user" => if user_busy.get() { "搜索中…" } else { "搜用户" }.to_string(),
                        _ => "开搜".to_string(),
                    }}
                </button>
                <span
                    class="oas-live"
                    class:oas-live--on=move || match tab.get() {
                        "pls" => pl_busy.get(),
                        "user" => user_busy.get() || user_pl_busy.get(),
                        "link" => false,
                        _ => loading.get() || live.get(),
                    }
                >
                    <span class="oas-live-dot"></span>
                    {live_text}
                </span>
            </div>

            // 下划线模式 tab + 下载偏好开关
            <div class="oas-tabbar">
                <div class="ty-tabs oas-tabs" role="tablist" aria-label="在线模式">
                    <button
                        type="button"
                        role="tab"
                        class="ty-tab"
                        class:active=move || tab.get() == "search"
                        aria-selected=move || if tab.get() == "search" { "true" } else { "false" }
                        on:click=move |_| switch_tab("search")
                    >
                        "搜索"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="ty-tab"
                        class:active=move || tab.get() == "pls"
                        aria-selected=move || if tab.get() == "pls" { "true" } else { "false" }
                        on:click=move |_| switch_tab("pls")
                    >
                        "搜歌单"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="ty-tab"
                        class:active=move || tab.get() == "user"
                        aria-selected=move || if tab.get() == "user" { "true" } else { "false" }
                        on:click=move |_| switch_tab("user")
                    >
                        "搜用户"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        class="ty-tab"
                        class:active=move || tab.get() == "link"
                        aria-selected=move || if tab.get() == "link" { "true" } else { "false" }
                        on:click=move |_| switch_tab("link")
                    >
                        "歌单链接"
                    </button>
                </div>
                <Show when=move || tab.get() != "pls" && tab.get() != "user" fallback=|| ()>
                    <button
                        type="button"
                        class="ty-btn ghost oas-pref"
                        aria-expanded=move || if dl_open.get() { "true" } else { "false" }
                        on:click=move |_| dl_open.update(|v| *v = !*v)
                    >
                        <Icon name="i-download" />
                        {move || if dl_open.get() { "收起下载偏好" } else { "下载偏好" }}
                    </button>
                </Show>
            </div>

            <Show
                when=move || dl_open.get() && tab.get() != "pls" && tab.get() != "user"
                fallback=|| ()
            >
                <div class="oas-dl ty-card">
                    <label class="oas-dl-f">
                        <span>"下载格式"</span>
                        <select
                            class="ty-select"
                            prop:value=move || format.get()
                            on:change=move |ev| format.set(event_target_value(&ev))
                        >
                            <option value="">"自动（源给什么下什么）"</option>
                            <option value="mp3">"MP3"</option>
                            <option value="flac">"FLAC"</option>
                            <option value="m4a">"M4A"</option>
                            <option value="opus">"Opus"</option>
                        </select>
                    </label>
                    <label class="oas-dl-f">
                        <span>"下载音质"</span>
                        <select
                            class="ty-select"
                            prop:value=move || quality.get()
                            on:change=move |ev| quality.set(event_target_value(&ev))
                        >
                            <option value="">"自动（最优可用）"</option>
                            <option value="128k">"128k"</option>
                            <option value="320k">"320k"</option>
                            <option value="flac">"无损"</option>
                        </select>
                    </label>
                    <span class="oas-dl-hint">
                        "只影响下载与试听；每条结果后面显示的是该曲目实际提供的音质。"
                    </span>
                </div>
            </Show>

            // 搜索历史：曲目与歌单各记一份存储，但统一合并展示（切换 tab 依然在，
            // 不再出现「切到歌单就看不到最近搜索」）；点一条按当前 tab 直接重搜。
            {move || {
                let cur_tab = tab.get();
                if cur_tab == "user" || cur_tab == "link" {
                    return ().into_any();
                }
                let in_pls = cur_tab == "pls";
                if !loading.get() && !(in_pls && pl_busy.get()) {
                    let mut list: Vec<String> = Vec::new();
                    let (first, second) = if in_pls {
                        (pl_hist.get(), hist.get())
                    } else {
                        (hist.get(), pl_hist.get())
                    };
                    for h in first.into_iter().chain(second.into_iter()) {
                        if !h.trim().is_empty() && !list.contains(&h) {
                            list.push(h);
                        }
                    }
                    list.truncate(SEARCH_HIST_MAX);
                    if !list.is_empty() {
                        return view! {
                            <div class="oas-strip">
                                <span class="oas-strip-label">
                                    "最近搜索"</span>
                                <div class="ty-chips oas-hchips">
                                    {list
                                        .into_iter()
                                        .map(|h| {
                                            let term = h.clone();
                                            let hint = h.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="ty-chip oas-hchip"
                                                    title=hint
                                                    on:click=move |_| {
                                                        kw.set(term.clone());
                                                        if tab.get_untracked() == "pls" {
                                                            do_pl_search();
                                                        } else if tab.get_untracked() == "user" {
                                                            do_user_search(false);
                                                        } else {
                                                            switch_tab("search");
                                                            run_search();
                                                        }
                                                    }
                                                >
                                                    {h}
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <button
                                    type="button"
                                    class="ty-link-btn oas-clear"
                                    on:click=move |_| {
                                        crate::util::ls_del(&history_key(SEARCH_HIST_KEY));
                                        crate::util::ls_del(&history_key(PL_HIST_KEY));
                                        hist.set(Vec::new());
                                        pl_hist.set(Vec::new());
                                    }
                                >
                                    "清空"
                                </button>
                            </div>
                        }
                            .into_any();
                    }
                }
                ().into_any()
            }}

            // 来源筛选条：无论哪个模式都可用（歌单链接的裸 ID 也会用唯一勾选的源兜底）。
            <div class="oas-strip">
                <span class="oas-strip-label">"来源"</span>
                <div class="ty-chips oas-srcs">{source_chips}</div>
                <span class="oas-strip-hint">
                    {move || {
                        let n = picked.get().len();
                        if n == 0 {
                            "不选＝搜索全部来源；点选后只搜所选来源（可多选）".to_string()
                        } else {
                            format!("已选 {n} 个：只搜索所选来源；不选＝全部")
                        }
                    }}
                </span>
            </div>

            <Show when=move || tab.get() != "search" fallback=|| ()>
                <ErrLine err=err />
            </Show>

            <Show when=move || tab.get() == "search" fallback=|| ()>
                <div class="oas-stage">
                    // 切 tab 不丢结果：歌单结果仍在内存里，给一条可见提示，避免以为被清空。
                    <Show
                        when=move || items.get().is_empty()
                            && !loading.get()
                            && !pl_hits.get().is_empty()
                        fallback=|| ()
                    >
                        <p class="oas-kept">
                            {move || {
                                format!(
                                    "「搜歌单」里还保留着 {} 个上次的歌单结果，切到「搜歌单」即可查看。",
                                    pl_hits.get().len()
                                )
                            }}
                        </p>
                    </Show>
                    <Show when=move || idle() fallback=move || view! { <StateView state=search_vs rows=6 /> }>
                        <div class="oas-idle">
                            <p class="oas-idle-tt">"还没想好搜什么？点一个词，马上开搜"</p>
                            <div class="ty-chips oas-hot-chips">
                                {["周杰伦", "晴天", "陈奕迅", "七里香", "林俊杰", "纯音乐"]
                                    .into_iter()
                                    .map(|t| {
                                        let label = t.to_string();
                                        let term = t.to_string();
                                        view! {
                                            <button
                                                type="button"
                                                class="ty-chip oas-hot"
                                                on:click=move |_| {
                                                    kw.set(term.clone());
                                                    switch_tab("search");
                                                    run_search();
                                                }
                                            >
                                                {label}
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        </div>
                    </Show>
                    <Show when=move || !still().is_empty() fallback=|| ()>
                        <p class="oas-still">{still}</p>
                    </Show>
                    // 部分失败：结果照常给，但顶部一行说清「哪个源挂了」，并给重试
                    <Show
                        when=move || !items.get().is_empty() && !stream_errs.get().is_empty()
                        fallback=|| ()
                    >
                        <div class="oas-notes">
                            <div class="oas-partial">
                                <span>{partial}</span>
                                <button
                                    type="button"
                                    class="ty-btn small oas-btn"
                                    disabled=move || !retrying.get().is_empty()
                                    on:click=move |_| retry_failed.run(())
                                >
                                    {move || if retrying.get().is_empty() { "重试失败源" } else { "重试中…" }}
                                </button>
                            </div>
                            {stream_err_rows}
                        </div>
                    </Show>
                    // 重试进行中：在原位逐源显示「重试中…」，成功源的结果留在上面不动
                    <Show when=move || !retrying.get().is_empty() fallback=|| ()>
                        <div class="oas-notes">
                            <p class="oas-partial">
                                {move || {
                                    let n = retrying.get().len();
                                    format!("正在重试 {n} 个失败源，其它源的结果仍然可用")
                                }}
                            </p>
                            {move || {
                                retrying
                                    .get()
                                    .into_iter()
                                    .map(|src| {
                                        view! {
                                            <p class="oas-err">
                                                {format!("{}：重试中…", crate::source::label(&src))}
                                            </p>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </div>
                    </Show>
                    <Show when=move || search_vs.get().is_ready() fallback=|| ()>
                        <div class="oas-rhead">
                            <div class="oas-rcount">
                                <b>{move || shown_total.get()}</b>
                                <span>"条结果"</span>
                            </div>
                            <div class="oas-rhead-r">
                                <Show when=move || done.get().is_some() fallback=|| ()>
                                    <span class="oas-rtime">
                                        {move || {
                                            done
                                                .get()
                                                .map(|(_, ms, cancelled)| {
                                                    if cancelled {
                                                        format!("提前结束 · {ms}ms")
                                                    } else {
                                                        format!("全部源完成 · {ms}ms")
                                                    }
                                                })
                                                .unwrap_or_default()
                                        }}
                                    </span>
                                </Show>
                                <button
                                    type="button"
                                    class="ty-btn oas-btn"
                                    title="下载当前标签页的全部结果"
                                    on:click=move |_| {
                                        let f = format.get();
                                        let q = quality.get();
                                        online::download_batch(s, shown_items(), &f, &q);
                                    }
                                >
                                    <Icon name="i-download" />
                                    "全部下载"
                                </button>
                            </div>
                        </div>
                    </Show>
                    // 来源标签栏常驻：全部来源都在（没有结果的显示 0），方便随时切换筛选。
                    {src_tab_bar}
                    <Show when=move || search_vs.get().is_ready() fallback=|| ()>
                        // 流式：按源分块；回退（非流式）时退回平铺列表
                        <Show
                            when=move || !blocks.get().is_empty()
                            fallback=move || view! {
                                <div class="oas-table">
                                    <div class="oas-thead" role="row">
                                        <span class="oas-th-no">"#"</span>
                                        <span class="oas-th-cover"></span>
                                        <span>"曲目"</span>
                                        <span>"专辑"</span>
                                        <span class="oas-th-dur">"时长"</span>
                                        <span>"来源"</span>
                                        <span class="oas-th-acts">"操作"</span>
                                    </div>
                                    <div class="oas-list" role="rowgroup">{flat_rows}</div>
                                </div>
                            }
                        >
                            <div class="oas-groups">{grouped_rows}</div>
                        </Show>
                        <Pager
                            page=page
                            total=shown_total
                            per=search_size
                        />
                    </Show>
                </div>
            </Show>

            <Show when=move || tab.get() == "pls" fallback=|| ()>
                <div class="oas-stage">
                    // 不再单独放第二个搜索框：统一用页面顶部的搜索框（按当前 tab 分发到 do_pl_search）。
                    <ErrLine err=pl_err />
                    <Show
                        when=move || pl_hits.get().is_empty()
                            && !pl_busy.get()
                            && !items.get().is_empty()
                        fallback=|| ()
                    >
                        <p class="oas-kept">
                            {move || {
                                format!(
                                    "曲目搜索里还保留着 {} 条上次的结果，切回「搜索」即可查看。",
                                    items.get().len()
                                )
                            }}
                        </p>
                    </Show>
                    <Show when=move || pl_busy.get() fallback=|| ()>
                        <Spinner />
                    </Show>
                    <Show
                        when=move || !pl_hits.get().is_empty()
                        fallback=move || view! {
                            <Show
                                when=move || pl_searched.get() && !pl_busy.get() && pl_err.get().is_empty()
                                fallback=move || view! {
                                    <Show when=move || !pl_busy.get() && pl_err.get().is_empty() fallback=|| ()>
                                        <div class="oas-idle">
                                            <p class="oas-idle-tt">
                                                "还没搜歌单？在上面的搜索框输入关键词回车，或点一个词马上搜"
                                            </p>
                                            <div class="ty-chips oas-hot-chips">
                                                {["周杰伦", "华语流行", "摇滚", "纯音乐", "粤语", "民谣"]
                                                    .into_iter()
                                                    .map(|t| {
                                                        let label = t.to_string();
                                                        let term = t.to_string();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="ty-chip oas-hot"
                                                on:click=move |_| {
                                                                    kw.set(term.clone());
                                                                    switch_tab("pls");
                                                                    do_pl_search();
                                                                }
                                                            >
                                                                {label}
                                                            </button>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </div>
                                        </div>
                                    </Show>
                                }
                            >
                                <Empty text="没有搜到歌单（换个关键词或勾选更多源试试）" />
                            </Show>
                        }
                    >
                        <div class="oas-cards">{pl_hit_cards}</div>
                    </Show>
                </div>
            </Show>

            <Show when=move || tab.get() == "user" fallback=|| ()>
                <div class="oas-stage">
                    {move || {
                        let list = user_hist.get();
                        if list.is_empty() || user_busy.get() {
                            return ().into_any();
                        }
                        view! {
                            <div class="oas-strip">
                                <span class="oas-strip-label">"最近搜索"</span>
                                <div class="ty-chips oas-hchips">
                                    {list
                                        .into_iter()
                                        .map(|h| {
                                            let term = h.clone();
                                            let hint = h.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="ty-chip oas-hchip"
                                                    title=hint
                                                    on:click=move |_| {
                                                        kw.set(term.clone());
                                                        do_user_search(false);
                                                    }
                                                >
                                                    {h}
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <button
                                    type="button"
                                    class="ty-link-btn oas-clear"
                                    on:click=move |_| {
                                        crate::util::ls_del(&history_key(USER_HIST_KEY));
                                        user_hist.set(Vec::new());
                                    }
                                >
                                    "清空"
                                </button>
                            </div>
                        }
                            .into_any()
                    }}
                    <ErrLine err=user_err />
                    <Show when=move || user_busy.get() fallback=|| ()>
                        <Spinner />
                    </Show>
                    {move || {
                        if let Some(u) = user_picked.get() {
                            let nick = u.nickname.clone();
                            let src_label = crate::source::label(&u.source);
                            let avatar = u.avatar.clone();
                            let sig = u.signature.trim().to_string();
                            let sig_show = sig.clone();
                            let show_pager = move || {
                                !user_pls.get().is_empty() || user_pl_page.get() > 1
                            };
                            view! {
                                <div class="oas-user-space">
                                    <div class="oas-user-head">
                                        <button
                                            type="button"
                                            class="ty-btn small"
                                            on:click=move |_| {
                                                user_picked.set(None);
                                                user_pls.set(Vec::new());
                                                user_pl_more.set(false);
                                                user_pl_req.set(None);
                                                user_pl_page.set(1);
                                                user_pl_gen.update(|n| *n = n.wrapping_add(1));
                                                user_pl_busy.set(false);
                                                user_pl_err.set(String::new());
                                            }
                                        >
                                            <Icon name="i-arrow-left" />
                                            "返回用户列表"
                                        </button>
                                        <div class="oas-user-avatar">
                                            <img src=img_src(&avatar) alt="" loading="lazy" />
                                        </div>
                                        <div class="oas-user-info">
                                            <div class="oas-user-name-row">
                                                <span class="oas-user-name">{nick}</span>
                                                <span class="ty-badge">{src_label}</span>
                                            </div>
                                            <Show when=move || !sig_show.is_empty() fallback=|| ()>
                                                <p class="oas-user-sign">{sig.clone()}</p>
                                            </Show>
                                            <p class="oas-user-meta">
                                                {move || {
                                                    let cnt =
                                                        user_picked.get().map(|x| x.playlist_count).unwrap_or(0);
                                                    if cnt > 0 {
                                                        format!("{cnt} 个歌单")
                                                    } else {
                                                        format!("{} 个歌单", user_pls.get().len())
                                                    }
                                                }}
                                            </p>
                                        </div>
                                    </div>
                                    <ErrLine err=user_pl_err />
                                    <Show when=move || user_pl_busy.get() fallback=|| ()>
                                        <Spinner />
                                    </Show>
                                    <Show when=move || !user_pls.get().is_empty() fallback=|| ()>
                                        <div class="oas-cards">{user_pl_cards}</div>
                                    </Show>
                                    <Show
                                        when=move || user_pls.get().is_empty()
                                            && !user_pl_busy.get()
                                            && user_pl_err.get().is_empty()
                                        fallback=|| ()
                                    >
                                        <Empty text="这个用户没有公开歌单" />
                                    </Show>
                                    <Show when=show_pager fallback=|| ()>
                                        <Pager
                                            page=user_pl_page
                                            total=user_pl_total
                                            per=user_pl_size
                                            unit="个歌单"
                                        />
                                    </Show>
                                </div>
                            }
                                .into_any()
                        } else if user_hits.get().is_empty() {
                            view! {
                                <Show
                                    when=move || {
                                        user_searched.get()
                                            && !user_busy.get()
                                            && user_err.get().is_empty()
                                    }
                                    fallback=move || view! {
                                        <Show
                                            when=move || {
                                                !user_busy.get() && user_err.get().is_empty()
                                            }
                                            fallback=|| ()
                                        >
                                            <div class="oas-idle">
                                                <p class="oas-idle-tt">
                                                    "在上面的搜索框输入昵称，找用户并浏览 TA 的歌单"
                                                </p>
                                            </div>
                                        </Show>
                                    }
                                >
                                    <Empty text="没有搜到用户（换个昵称或勾选更多源试试）" />
                                </Show>
                            }
                                .into_any()
                        } else {
                            view! {
                                <div class="oas-cards">{user_cards}</div>
                                <Show when=move || user_more.get() fallback=|| ()>
                                    <div class="oas-more">
                                        <button
                                            type="button"
                                            class="ty-btn"
                                            disabled=move || user_busy.get()
                                            on:click=move |_| do_user_search(true)
                                        >
                                            {move || if user_busy.get() { "加载中…" } else { "加载更多用户" }}
                                        </button>
                                    </div>
                                </Show>
                            }
                                .into_any()
                        }
                    }}
                </div>
            </Show>

            <Show when=move || tab.get() == "link" fallback=|| ()>
                <div class="oas-stage">
                    {move || {
                        let list = link_hist.get();
                        if list.is_empty() {
                            return ().into_any();
                        }
                        view! {
                            <div class="oas-strip">
                                <span class="oas-strip-label">"最近解析"</span>
                                <div class="ty-chips oas-hchips">
                                    {list
                                        .into_iter()
                                        .map(|h| {
                                            let raw = h.clone();
                                            let hint = h.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="ty-chip oas-hchip"
                                                    title=hint
                                                    on:click=move |_| {
                                                        pl_url.set(raw.clone());
                                                        go_link();
                                                    }
                                                >
                                                    {h}
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <button
                                    type="button"
                                    class="ty-link-btn oas-clear"
                                    on:click=move |_| {
                                        crate::util::ls_del(&history_key(LINK_HIST_KEY));
                                        link_hist.set(Vec::new());
                                    }
                                >
                                    "清空"
                                </button>
                            </div>
                        }
                            .into_any()
                    }}
                    <div class="oas-linkpanel ty-card">
                        <div class="oas-linkrow">
                            <div class="oas-linkinput">
                                <Icon name="i-share" />
                                <input
                                    type="text"
                                    aria-label="歌单链接或 ID"
                                    placeholder="粘贴歌单链接或 ID…"
                                    prop:value=move || pl_url.get()
                                    on:input=move |ev| pl_url.set(event_target_value(&ev))
                                    on:keydown=move |ev| {
                                        if ev.key() == "Enter" {
                                            go_link();
                                        }
                                    }
                                />
                            </div>
                            <button
                                type="button"
                                class="ty-btn primary oas-btn"
                                on:click=move |_| go_link()
                            >
                                <Icon name="i-search" />
                                "解析"
                            </button>
                        </div>
                        <p class="oas-linkhint">
                            "支持粘贴网易云 / QQ 音乐 / 酷狗 / 酷我 / 咪咕歌单链接，或直接输入歌单 ID（只勾选了一个源时用该源兜底）；解析后直接打开带分页的歌单详情页。"
                        </p>
                    </div>
                </div>
            </Show>
        </div>
    }
}

/// 从 hash 的 query 里取某个参数的原始值（`#/path?a=b&c=d`）。
fn hash_query_value<'a>(hash: &'a str, key: &str) -> Option<&'a str> {
    let (_, q) = hash.split_once('?')?;
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// 是否从榜单页进入详情（榜单卡片 href 带 `from=charts`）。
fn is_from_charts(hash: &str) -> bool {
    hash_query_value(hash, "from") == Some("charts")
}

/// 详情页创建者信息缺失时的 best-effort 回填：`creator_tried` 保证整页只补拉一次。
/// 服务端分页成功但接口未带创建者（榜单类歌单）、或回退整单接口时都会走这里。
fn backfill_creator_once(
    source: String,
    id: String,
    tried: std::rc::Rc<std::cell::Cell<bool>>,
    creator_name: RwSignal<String>,
    creator_avatar: RwSignal<String>,
    creator_uid: RwSignal<String>,
) {
    if tried.get() {
        return;
    }
    let has_name = !creator_name.get_untracked().trim().is_empty();
    let has_avatar = !creator_avatar.get_untracked().trim().is_empty();
    let has_uid = !creator_uid.get_untracked().trim().is_empty();
    if has_name && has_avatar && has_uid {
        return;
    }
    tried.set(true);
    spawn_local(async move {
        if let Ok(pl) = api::online_playlist(&source, &id).await {
            if !pl.creator_nickname.trim().is_empty()
                && creator_name.get_untracked() != pl.creator_nickname
            {
                creator_name.set(pl.creator_nickname.clone());
            }
            if !pl.creator_avatar.trim().is_empty()
                && creator_avatar.get_untracked() != pl.creator_avatar
            {
                creator_avatar.set(pl.creator_avatar.clone());
            }
            if !pl.creator_id.trim().is_empty()
                && creator_uid.get_untracked() != pl.creator_id
            {
                creator_uid.set(pl.creator_id.clone());
            }
        }
    });
}

/// 在线歌单/榜单详情页（`#/online/pl/<id>?source=<source>[&from=charts]`）
/// 在线歌单详情页的「返回记忆」：离开页面（进全屏播放页 / 切到别的页再回来）时记住
/// 当前页码、每页条数与滚动位置，重新挂载时恢复。只活在本次会话内存里。
#[derive(Clone, Copy)]
struct PlReturnMem {
    page: usize,
    per: usize,
    scroll: f64,
}

thread_local! {
    static PL_RETURN_MEM: std::cell::RefCell<std::collections::HashMap<String, PlReturnMem>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn pl_mem_key(source: &str, id: &str) -> String {
    format!("{}:{}", source.trim(), id.trim())
}

fn pl_mem_get(key: &str) -> Option<PlReturnMem> {
    PL_RETURN_MEM.with(|m| m.borrow().get(key).copied())
}

fn pl_mem_set_page(key: &str, page: usize, per: usize) {
    PL_RETURN_MEM.with(|m| {
        let mut map = m.borrow_mut();
        let e = map.entry(key.to_string()).or_insert(PlReturnMem {
            page: 1,
            per: 30,
            scroll: 0.0,
        });
        e.page = page.max(1);
        e.per = per.max(1);
    });
}

fn pl_mem_set_scroll(key: &str, scroll: f64) {
    PL_RETURN_MEM.with(|m| {
        if let Some(e) = m.borrow_mut().get_mut(key) {
            e.scroll = if scroll.is_finite() && scroll > 0.0 {
                scroll
            } else {
                0.0
            };
        }
    });
}

/// 歌单详情页列表行数据：`<For>` 只按 key + 序号判等，行内容变化不影响其它行复用。
#[derive(Clone)]
struct PlaylistRow {
    key: String,
    idx: usize,
    item: OnlineItem,
}

impl PartialEq for PlaylistRow {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.idx == other.idx
    }
}

#[component]
pub fn OnlinePlaylistPage(
    #[prop(into, default = String::new())] source: String,
    #[prop(into, default = String::new())] id: String,
) -> impl IntoView {
    let s = store();
    let cache_key = chart_cache_key(&source, &id);
    // 返回记忆：同一歌单离开再回来时沿用上次的页码 / 每页条数（进全屏播放页再返回不丢进度）。
    let mem_key = pl_mem_key(&source, &id);
    let mem = pl_mem_get(&mem_key);
    // 每页条数初始值：有返回记忆用记忆，否则跟随偏好（10/20/30/50/100）：首屏页缓存查询 /
    // 旧整单缓存切片 / 信号初值必须用同一个容量，否则容量不同会查错缓存键、退回空白或错位。
    let initial_page_size = mem
        .map(|m| m.per)
        .filter(|p| *p > 0)
        .unwrap_or_else(|| crate::prefs::page_size().max(1));
    let initial_page = mem.map(|m| m.page.max(1)).unwrap_or(1);
    // 进入详情页：优先用当前目标页的页缓存渲染，其次用旧的整单缓存（上一版留下的）。
    let cached_page = page_cache_get(
        &source,
        &id,
        initial_page_size,
        (initial_page - 1) * initial_page_size,
    );
    let cached_chart = CHART_CACHE.with(|c| c.borrow().get(&cache_key).cloned());
    let first_name = cached_page
        .as_ref()
        .map(|p| p.name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| cached_chart.as_ref().map(|c| c.name.clone()))
        .unwrap_or_default();
    let first_cover = cached_page
        .as_ref()
        .map(|p| p.cover.clone())
        .filter(|c| !c.is_empty())
        .or_else(|| cached_chart.as_ref().map(|c| c.cover.clone()))
        .unwrap_or_default();
    let first_items = if let Some(p) = &cached_page {
        p.items.clone()
    } else if let Some(c) = &cached_chart {
        // 旧缓存是整单的：只取第一页占位，分页接口回来后再对齐
        c.items.iter().take(initial_page_size).cloned().collect()
    } else {
        Vec::new()
    };
    let first_total = cached_page
        .as_ref()
        .map(|p| if p.total > 0 { p.total as usize } else { p.items.len() })
        .or_else(|| cached_chart.as_ref().map(|c| c.items.len()))
        .unwrap_or(0);
    // 歌单创建者（来自 T1 的 creator_nickname / creator_avatar）：缺失时显示占位，
    // 不用歌单封面或首曲封面顶替。
    let first_creator_name = cached_page
        .as_ref()
        .map(|p| p.creator_nickname.clone())
        .unwrap_or_default();
    let first_creator_avatar = cached_page
        .as_ref()
        .map(|p| p.creator_avatar.clone())
        .unwrap_or_default();
    let first_creator_uid = cached_page
        .as_ref()
        .map(|p| p.creator_id.clone())
        .unwrap_or_default();
    let items = RwSignal::new(first_items);
    let name = RwSignal::new(first_name);
    let cover = RwSignal::new(first_cover);
    let total = RwSignal::new(first_total);
    let creator_name = RwSignal::new(first_creator_name);
    let creator_avatar = RwSignal::new(first_creator_avatar);
    // 创建者 uid（`creator_id`）：有值时创建者头像/昵称可点进在线用户空间。
    let creator_uid = RwSignal::new(first_creator_uid);
    let err = RwSignal::new(String::new());
    // 有前端缓存：进入即渲染缓存，不再 loading 空白
    let loading = RwSignal::new(cached_page.is_none() && cached_chart.is_none());
    let refreshing = RwSignal::new(false);
    let pl_page = RwSignal::new(initial_page);
    // 每页条数（10/20/30/50/100，初值读偏好）：切页容量时重置到第 1 页并重新请求。
    let pl_page_size = RwSignal::new(initial_page_size);
    // 当前列表实际展示的是第几页（行序号按它算）：翻页过渡期间旧页仍可见，序号不提前跳页。
    let shown_page = RwSignal::new(initial_page);
    // 当前列表实际展示的是按多少条一页切的（过渡期间与 shown_page 配套，序号不乱）。
    let shown_size = RwSignal::new(initial_page_size);
    // 翻页过渡态：保留旧页内容，表格轻变淡 + 顶部细进度条，不用整块「加载中…」替换。
    let page_busy = RwSignal::new(false);
    // 返回记忆：页码 / 每页条数变化即写入；卸载时记下滚动位置（`.ty-main` 是滚动容器）。
    {
        let mem_key = mem_key.clone();
        Effect::new(move |_| {
            pl_mem_set_page(&mem_key, pl_page.get(), pl_page_size.get());
        });
    }
    {
        let mem_key = mem_key.clone();
        on_cleanup(move || {
            if let Some(main) = crate::util::doc().query_selector(".ty-main").ok().flatten() {
                pl_mem_set_scroll(&mem_key, main.scroll_top() as f64);
            }
        });
    }
    // 回到本页时恢复上次的滚动位置：等列表渲染出可滚动高度后（最多 ~1.6s）把滚动条设回去。
    let restore_scroll = mem.map(|m| m.scroll).unwrap_or(0.0);
    if restore_scroll > 1.0 {
        spawn_local(async move {
            for _ in 0..16 {
                gloo_timers::future::TimeoutFuture::new(100).await;
                let Some(main) = crate::util::doc().query_selector(".ty-main").ok().flatten()
                else {
                    continue;
                };
                let max = (main.scroll_height() - main.client_height()).max(0) as f64;
                if max <= 0.0 {
                    continue;
                }
                let target = restore_scroll.min(max);
                main.set_scroll_top(target as i32);
                if (main.scroll_top() as f64) >= target - 2.0 {
                    break;
                }
            }
        });
    }
    // 回退模式：旧服务端没有 `/api/online/playlist/tracks`（或榜单 id 不能分页）时，
    // 回退到整单 `chart`，在本地分页；分页条始终只有 `Pager` 这一套。
    let legacy = RwSignal::new(Option::<api::OnlineChart>::None);
    // 空串 = 自动：详情页同样不预设格式/音质，下载偏好收进面板。
    let format = RwSignal::new(String::new());
    let quality = RwSignal::new(String::new());
    let dl_open = RwSignal::new(false);
    let src_sv = StoredValue::new(source.clone());
    let id_sv = StoredValue::new(id.clone());
    let key_sv = StoredValue::new(cache_key);
    // 请求序号：翻页/刷新时递增；旧请求回来发现序号已变就丢弃，
    // 避免快速翻页时上一页的响应覆盖当前页。
    let req_token = std::rc::Rc::new(std::cell::Cell::new(0u64));
    // 上一次 Effect 触发时的 (页码, 每页条数, reload 计数)，用来区分「普通翻页」「换页容量」和「全局刷新」。
    let last_trigger =
        std::rc::Rc::new(std::cell::Cell::new(None::<(usize, usize, u32)>));
    // 补拉创建者信息的尝试标记：服务端分页缺创建者、回退整单 chart 都共用，只试一次。
    let creator_tried = std::rc::Rc::new(std::cell::Cell::new(false));

    // 把一页曲目写进信号：与当前渲染内容相同就不 set（避免重绘/滚动跳动）。
    let apply_page = move |page: usize, page_size: usize, p: &api::OnlinePlaylistTracksPage| {
        if !p.creator_nickname.trim().is_empty()
            && creator_name.get_untracked() != p.creator_nickname
        {
            creator_name.set(p.creator_nickname.clone());
        }
        if !p.creator_avatar.trim().is_empty()
            && creator_avatar.get_untracked() != p.creator_avatar
        {
            creator_avatar.set(p.creator_avatar.clone());
        }
        if !p.creator_id.trim().is_empty() && creator_uid.get_untracked() != p.creator_id {
            creator_uid.set(p.creator_id.clone());
        }
        if !same_page(
            &name.get_untracked(),
            &cover.get_untracked(),
            total.get_untracked(),
            &items.get_untracked(),
            p,
        ) {
            if !p.name.is_empty() {
                name.set(p.name.clone());
            }
            if !p.cover.is_empty() {
                cover.set(p.cover.clone());
            }
            total.set(if p.total > 0 { p.total as usize } else { p.items.len() });
            items.set(p.items.clone());
        }
        shown_page.set(page);
        shown_size.set(page_size.max(1));
    };
    // 回退模式：整单 chart 写进 `legacy`，页码超出范围时收回来。
    let apply_chart = move |c: &api::OnlineChart| {
        if !c.name.is_empty() {
            name.set(c.name.clone());
        }
        if !c.cover.is_empty() {
            cover.set(c.cover.clone());
        }
        let len = c.items.len();
        total.set(len);
        let max_page = page_count(len, pl_page_size.get_untracked().max(1));
        if pl_page.get_untracked() > max_page {
            pl_page.set(max_page);
        }
    };

    // 预取下一页：当前页就绪后后台请求下一页写入 TRACKS_CACHE，翻页即中缓存。
    let prefetch_page = std::rc::Rc::new(move |page: usize| {
        if page < 2 || legacy.get_untracked().is_some() {
            return;
        }
        let ps = pl_page_size.get_untracked().max(1);
        let offset = (page - 1) * ps;
        let t = total.get_untracked();
        if t > 0 && offset >= t {
            return;
        }
        let source = src_sv.get_value();
        let id = id_sv.get_value();
        if page_cache_get(&source, &id, ps, offset).is_some() {
            return;
        }
        // 在途去重：同一页已有请求（预取或翻页）在等结果时不再重复打服务端。
        let key = page_cache_key(&source, &id, ps, offset);
        if !inflight_insert(&key) {
            return;
        }
        spawn_local(async move {
            let res = api::online_playlist_tracks(&source, &id, ps, offset).await;
            if let Ok(p) = res {
                if !p.items.is_empty() {
                    page_cache_put(&source, &id, ps, offset, p);
                }
            }
            inflight_remove(&key);
        });
    });
    let prefetch_for_load = prefetch_page.clone();
    let token_for_load = req_token.clone();
    let creator_tried_for_load = creator_tried.clone();

    // 曲目走服务端分页：每页 `pl_page_size` 首（`/api/online/playlist/tracks`），
    // 不再整单拉全量；该接口失败时回退旧服务端/榜单的整单 `chart` 接口。
    // `fresh=false`：先用页缓存立即渲染，再后台静默请求刷新（内容相同不 set）；
    // `fresh=true`：用户点「刷新」时才传 `fresh=1` 跳过服务端缓存并回填。
    let load_page = std::rc::Rc::new(move |fresh: bool| {
        // 两个 Rc 克隆成本地值再移入各自的 async 块，保证闭包本身是 Fn 可重复调用
        let token_ctl = token_for_load.clone();
        let prefetch_ctl = prefetch_for_load.clone();
        let creator_ctl = creator_tried_for_load.clone();
        let source = src_sv.get_value();
        let id = id_sv.get_value();
        let key = key_sv.get_value();
        let source_meta = source.clone();
        let id_meta = id.clone();
        let page = pl_page.get_untracked().max(1);
        let ps = pl_page_size.get_untracked().max(1);
        let offset = (page - 1) * ps;
        // 回退模式：整单已在内存里，本地翻页不再请求；只有手动刷新才重新拉整单
        if let Some(cur) = legacy.get_untracked() {
            if !fresh {
                return;
            }
            let token = token_ctl.get().wrapping_add(1);
            token_ctl.set(token);
            refreshing.set(true);
            err.set(String::new());
            spawn_local(async move {
                let res = online::chart_fresh(&source, &id).await;
                if token_ctl.get() != token {
                    return;
                }
                match res {
                    Ok(nc) => {
                        CHART_CACHE.with(|cache| {
                            cache.borrow_mut().insert(key.clone(), nc.clone());
                        });
                        if !same_chart(&cur, &nc) {
                            apply_chart(&nc);
                            legacy.set(Some(nc));
                        }
                        if !err.get_untracked().is_empty() {
                            err.set(String::new());
                        }
                    }
                    Err(e) => err.set(e),
                }
                refreshing.set(false);
            });
            return;
        }
        // 每次真正发请求都换一个序号：快速翻页时旧响应一律丢弃
        let token = token_ctl.get().wrapping_add(1);
        token_ctl.set(token);
        let had_data = !items.get_untracked().is_empty() || !name.get_untracked().is_empty();
        if !had_data {
            loading.set(true);
        }
        if fresh {
            refreshing.set(true);
            err.set(String::new());
        }
        // 服务端分页请求去重：若同一页已有预取在途（非强制刷新），等它落缓存后直接复用，
        // 不再重复发一次请求；预取失败/超时则回退为自行请求。
        let cache_key = page_cache_key(&source, &id, ps, offset);
        let someone_else = !fresh && !inflight_insert(&cache_key);
        let marked = !fresh && !someone_else;
        spawn_local(async move {
            let _guard = InflightGuard::new(cache_key.clone(), marked);
            if someone_else {
                let mut waited = false;
                for _ in 0..60 {
                    if !inflight_has(&cache_key) {
                        break;
                    }
                    waited = true;
                    gloo_timers::future::TimeoutFuture::new(50).await;
                    if token_ctl.get() != token {
                        return;
                    }
                }
                if waited {
                    let done = page_cache_get(&source, &id, ps, offset)
                        .filter(|p| !(p.has_more && p.items.len() < ps));
                    if let Some(p) = done {
                        if token_ctl.get() != token {
                            return;
                        }
                        apply_page(page, ps, &p);
                        // 复用的是页缓存（可能来自预取）：缺创建者时同样补拉一次。
                        backfill_creator_once(
                            source.clone(),
                            id.clone(),
                            creator_ctl.clone(),
                            creator_name,
                            creator_avatar,
                            creator_uid,
                        );
                        let pages = page_count(total.get_untracked(), ps);
                        if pl_page.get_untracked() > pages {
                            pl_page.set(pages);
                        }
                        if !err.get_untracked().is_empty() {
                            err.set(String::new());
                        }
                        if p.has_more {
                            prefetch_ctl(page + 1);
                        }
                        if loading.get_untracked() {
                            loading.set(false);
                        }
                        if page_busy.get_untracked() {
                            page_busy.set(false);
                        }
                        if fresh {
                            refreshing.set(false);
                        }
                        return;
                    }
                }
            }
            let res = if fresh {
                api::online_playlist_tracks_fresh(&source, &id, ps, offset).await
            } else {
                api::online_playlist_tracks(&source, &id, ps, offset).await
            };
            // 响应回来时页面已经变了（或又发起了新请求）：丢弃这份过期结果
            if token_ctl.get() != token {
                return;
            }
            match res {
                Ok(p) => {
                    page_cache_put(&source, &id, ps, offset, p.clone());
                    apply_page(page, ps, &p);
                    // 服务端分页接口可能不带创建者（榜单类歌单）：缺失时 best-effort 补拉详情。
                    backfill_creator_once(
                        source.clone(),
                        id.clone(),
                        creator_ctl.clone(),
                        creator_name,
                        creator_avatar,
                        creator_uid,
                    );
                    let pages = page_count(total.get_untracked(), ps);
                    if pl_page.get_untracked() > pages {
                        pl_page.set(pages);
                    }
                    if !err.get_untracked().is_empty() {
                        err.set(String::new());
                    }
                    // 当前页就绪后后台预取下一页（有下一页时）
                    if p.has_more {
                        prefetch_ctl(page + 1);
                    }
                }
                Err(e) => {
                    // 分页接口不可用（旧服务端 404 / 非 JSON 回退页 / 榜单 id 不能分页）：回退整单 chart
                    let chart_res = if fresh {
                        online::chart_fresh(&source, &id).await
                    } else {
                        online::chart(&source, &id).await
                    };
                    if token_ctl.get() != token {
                        return;
                    }
                    match chart_res {
                        Ok(c) => {
                            CHART_CACHE.with(|cache| {
                                cache.borrow_mut().insert(key.clone(), c.clone());
                            });
                            apply_chart(&c);
                            legacy.set(Some(c));
                            // 回退整单接口时不带创建者字段：best-effort 补拉一次歌单详情。
                            backfill_creator_once(
                                source_meta.clone(),
                                id_meta.clone(),
                                creator_ctl.clone(),
                                creator_name,
                                creator_avatar,
                                creator_uid,
                            );
                            if !err.get_untracked().is_empty() {
                                err.set(String::new());
                            }
                        }
                        Err(e2) => {
                            // 两个接口都失败：有缓存时的后台静默刷新不打断页面；无缓存或手动刷新才报错
                            let has_data = !items.get_untracked().is_empty()
                                || !name.get_untracked().is_empty();
                            let msg = if e2.trim().is_empty() { e } else { e2 };
                            if !has_data || fresh {
                                err.set(msg);
                            } else {
                                // 翻页目标加载失败：退回仍在展示的那一页，避免页码/序号与列表错位
                                if pl_page.get_untracked() == page
                                    && shown_page.get_untracked() != page
                                {
                                    pl_page.set(shown_page.get_untracked());
                                }
                                crate::state::toast_err(&format!("加载第 {page} 页失败：{msg}"));
                            }
                        }
                    }
                }
            }
            if loading.get_untracked() {
                loading.set(false);
            }
            if page_busy.get_untracked() {
                page_busy.set(false);
            }
            if fresh {
                refreshing.set(false);
            }
        });
    });
    // 进页 / 切页 / 全局刷新：
    // - 目标页有前端缓存（上次浏览或后台预取）→ 直接切换，不等待网络；
    // - 没有缓存 → 保留旧页内容，只置轻量过渡态（表格变淡 + 顶部细进度条），
    //   等新页数据到了再一次性替换（序号按实际展示页 shown_page 计算，过渡期间不跳号）。
    {
        let load = load_page.clone();
        let prefetch = prefetch_page.clone();
        let token = req_token.clone();
        Effect::new(move |_| {
            let reload = s.reload.get();
            let page = pl_page.get().max(1);
            let ps = pl_page_size.get().max(1);
            let offset = (page - 1) * ps;
            let prev = last_trigger.get();
            last_trigger.set(Some((page, ps, reload)));
            let is_first = prev.is_none();
            let page_changed = prev.map(|(p, s, _)| p != page || s != ps).unwrap_or(false);
            let reload_changed = prev.map(|(_, _, r)| r != reload).unwrap_or(false);
            if (page_changed || reload_changed) && refreshing.get_untracked() {
                // 刷新还没回来页面就切走/触发了新的全局刷新：放弃这次刷新态，旧请求响应会被序号丢弃
                refreshing.set(false);
            }
            if legacy.get_untracked().is_some() {
                // 回退整单模式下缓存整单在内存里；普通进出页不重拉，但全局刷新
                // （下载完成等触发的 reload 变化）必须允许 fresh 重拉，再由
                // same_chart（已纳入本地标识）决定是否替换整单。
                load(reload_changed);
                return;
            }
            // 缓存页不完整（例如服务端单页上限小于当前页容量，has_more 仍为真）时按未命中处理，
            // 交给 load 走分页合并加载。
            let cached = page_cache_get(&src_sv.get_value(), &id_sv.get_value(), ps, offset)
                .filter(|p| !(p.has_more && p.items.len() < ps));
            if let Some(p) = cached {
                // 缓存命中：先让还在路上的上一页请求失效，再直接切到缓存页
                token.set(token.get().wrapping_add(1));
                apply_page(page, ps, &p);
                if page_busy.get_untracked() {
                    page_busy.set(false);
                }
                if loading.get_untracked() {
                    loading.set(false);
                }
                if is_first || reload_changed {
                    // 首次进入 / 全局刷新：后台静默更新当前页（内容相同不 set）
                    load(false);
                } else if p.has_more {
                    // 普通翻页命中缓存：不重复请求当前页，继续预取下一页
                    prefetch(page + 1);
                }
            } else {
                // 目标页没缓存：不清空旧列表，只进入轻量过渡态
                if !items.get_untracked().is_empty() || !name.get_untracked().is_empty() {
                    page_busy.set(true);
                }
                load(false);
            }
        });
    }
    let load_refresh = load_page.clone();

    // 分页模式：直接渲染服务端给的本页曲目，序号按页偏移接续；
    // 回退模式（整单 chart）：本地按页切片（分页条仍是同一个 Pager）。
    // 每一行用稳定 key（来源:id:全局序号）交给 `<For>` 复用 DOM：切页只重建当前这一页
    // （最多 50 行），不再把整页行重新创建；1000+ 首大歌单也只渲染当前页。
    let row_list = Memo::new(move |_| -> Vec<PlaylistRow> {
        if let Some(c) = legacy.get() {
            let ps = pl_page_size.get().max(1);
            let cur = clamp_page(pl_page.get(), c.items.len(), ps);
            let start = (cur - 1) * ps;
            return c
                .items
                .into_iter()
                .skip(start)
                .take(ps)
                .enumerate()
                .map(|(i, it)| {
                    let idx = start + i + 1;
                    let key = playlist_row_key(&it, idx);
                    PlaylistRow { key, idx, item: it }
                })
                .collect();
        }
        // 序号按「实际展示的那一页」算：翻页过渡期间旧页仍可见，不提前跳到新页起始序号
        let ps = shown_size.get().max(1);
        let cur = shown_page.get().max(1);
        let start = (cur - 1) * ps;
        items
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, it)| {
                let idx = start + i + 1;
                let key = playlist_row_key(&it, idx);
                PlaylistRow { key, idx, item: it }
            })
            .collect()
    });
    // 当前页一出现就先预热前几首直链；真正点击时服务端已经解析完，首播不必等取链。
    Effect::new(move |_| {
        let n = WARM_PREFETCH.with(|s| s.get());
        for r in row_list.get().into_iter().take(n) {
            warm_online(&r.item);
        }
    });
    // 歌单总曲目数（分页接口给的 total；回退模式 = 整单条数）。
    let total_sig = Signal::derive(move || {
        if let Some(c) = legacy.get() {
            c.items.len()
        } else if total.get() > 0 {
            total.get()
        } else {
            items.get().len()
        }
    });
    let has_total = Signal::derive(move || total_sig.get() > 0);
    // 取整单曲目（下载全部 / 保存为歌单 / 收藏用）：回退模式或已全部加载时直接用内存里的；
    // 分页模式下把剩余页拉齐，避免批量操作只作用到当前这一页。
    let gather_all = move |then: std::rc::Rc<dyn Fn(Result<Vec<OnlineItem>, String>)>| {
        if let Some(c) = legacy.get_untracked() {
            then(Ok(c.items));
            return;
        }
        let cur = items.get_untracked();
        let t = total.get_untracked();
        if !cur.is_empty() && t <= cur.len() {
            then(Ok(cur));
            return;
        }
        let src = src_sv.get_value();
        let pid = id_sv.get_value();
        spawn_local(async move {
            let res = fetch_all_tracks(&src, &pid).await;
            then(res);
        });
    };
    // 点击榜单/歌单里任意一首：整单进入待播放列表并立即播放被点的那首。
    // 分页接口只给了当前页时先以当前页开播，后台拉齐整单后原位扩充队列（不打断当前播放）。
    let on_play = Callback::new(move |clicked: OnlineItem| {
        let clicked_id = online_item_to_track(&clicked).id;
        let legacy_items = legacy.get_untracked().map(|c| c.items);
        let cur = items.get_untracked();
        let total_now = total.get_untracked();
        let mut need_full = false;
        let base: Vec<OnlineItem> = if let Some(list) = legacy_items {
            list
        } else {
            need_full = total_now == 0 || total_now > cur.len();
            cur
        };
        let tracks: Vec<crate::api::Track> = base
            .iter()
            .filter(|it| !it.source.trim().is_empty() && !it.id.trim().is_empty())
            .map(online_item_to_track)
            .collect();
        let Some(start) = tracks.iter().position(|t| t.id == clicked_id) else {
            play_online(&clicked);
            return;
        };
        store().play_list(tracks, start);
        if need_full {
            let src = src_sv.get_value();
            let pid = id_sv.get_value();
            spawn_local(async move {
                match fetch_all_tracks(&src, &pid).await {
                    Ok(all) => {
                        let list: Vec<crate::api::Track> = all
                            .iter()
                            .filter(|it| !it.source.trim().is_empty() && !it.id.trim().is_empty())
                            .map(online_item_to_track)
                            .collect();
                        if !list.is_empty() {
                            let _ = store().replace_queue_keep_current(list, 0);
                        }
                    }
                    Err(e) => crate::state::toast_err(&format!(
                        "完整歌单加载失败，待播放列表仅包含当前页：{e}"
                    )),
                }
            });
        }
    });
    let rows = move || {
        view! {
            <For
                each=move || row_list.get()
                key=|r: &PlaylistRow| r.key.clone()
                children=move |r: PlaylistRow| {
                    view! {
                        <OnlineRow
                            item=r.item
                            idx=r.idx
                            format_sig=Some(Signal::derive(move || format.get()))
                            quality_sig=Some(Signal::derive(move || quality.get()))
                            on_play=Some(on_play)
                        />
                    }
                }
            />
        }
    };
    // 返回去向按来源判定：榜单卡片带 `from=charts` 进来就回榜单；
    // 从在线搜索结果带 `from=online&q=<词>` 进来，返回时带回关键词让在线页
    // 从 LAST_SEARCH 快照恢复结果；直接打开则回不带 q 的在线页。
    let detail_hash = crate::util::current_hash();
    let from_charts = is_from_charts(&detail_hash);
    let from_online = hash_query_value(&detail_hash, "from") == Some("online");
    let from_pls = hash_query_value(&detail_hash, "tab") == Some("pls");
    let back_q = hash_query_value(&detail_hash, "q").unwrap_or("").to_string();
    let back_href: String = if from_charts {
        "#/charts".to_string()
    } else if from_online && from_pls && !back_q.trim().is_empty() {
        format!("#/online?tab=pls&q={}", back_q.trim())
    } else if from_online && !back_q.trim().is_empty() {
        format!("#/online?q={}", back_q.trim())
    } else {
        "#/online".to_string()
    };
    let back_title = if from_charts { "返回榜单" } else { "返回在线搜索" };
    // 创建者头像加载失败标记：头像地址变化时重置，失败回退占位图标。
    let creator_ava_failed = RwSignal::new(false);
    Effect::new(move |_| {
        let _ = creator_avatar.get();
        creator_ava_failed.set(false);
    });
    // 创建者主页链接：有 uid 直达在线用户空间；只有昵称时退化为按昵称搜用户；
    // 两者都没有就停在原地（click 时 prevent_default）。
    let creator_href = move || -> String {
        let uid = creator_uid.get();
        let uid = uid.trim();
        let nick = creator_name.get();
        let nick = nick.trim();
        if !uid.is_empty() {
            format!(
                "#/online?tab=user&uid={}&source={}&nick={}&avatar={}",
                enc(uid),
                enc(&src_sv.get_value()),
                enc(nick),
                enc(&creator_avatar.get())
            )
        } else if !nick.is_empty() {
            format!("#/online?tab=user&q={}", enc(nick))
        } else {
            "#/online".to_string()
        }
    };

    view! {
        <div class="ty-page oas online-pl-page">
            <header class="oas-plhead">
                <div class="oas-plhead-cover">
                    <img src=move || img_src(&cover.get()) alt="" />
                </div>
                <div class="oas-plhead-body">
                    <div class="oas-plhead-top">
                        <a
                            class="ty-btn ghost small oas-back"
                            href=back_href
                            title=back_title
                            aria-label=back_title
                        >
                            <Icon name="i-arrow-left" />
                            <span>"返回"</span>
                        </a>
                        <span class="ty-badge" title=move || src_sv.get_value()>
                            {move || crate::source::label(&src_sv.get_value())}
                        </span>
                    </div>
                    <h1 class="oas-plhead-name">
                        {move || if name.get().is_empty() && loading.get() { "加载中…".to_string() } else { name.get() }}
                    </h1>
                    <p class="oas-plhead-meta">
                        {move || if loading.get() && items.get().is_empty() { String::new() } else { format!("共 {} 首", total_sig.get()) }}
                    </p>
                    <a
                        class="oas-plcreator oas-plcreator--link"
                        href=creator_href
                        title=move || {
                            if creator_uid.get().trim().is_empty() {
                                if creator_name.get().trim().is_empty() {
                                    "歌单创建者".to_string()
                                } else {
                                    "按昵称查找这位创建者".to_string()
                                }
                            } else {
                                "进入创建者主页".to_string()
                            }
                        }
                        on:click=move |ev| {
                            if creator_uid.get_untracked().trim().is_empty()
                                && creator_name.get_untracked().trim().is_empty()
                            {
                                ev.prevent_default();
                            }
                        }
                    >
                        <span class="oas-plcreator-ava">
                            <Show
                                when=move || {
                                    !creator_avatar.get().trim().is_empty()
                                        && !creator_ava_failed.get()
                                }
                                fallback=move || view! {
                                    <span class="oas-plcreator-ph" aria-hidden="true">
                                        <Icon name="i-artist" />
                                    </span>
                                }
                            >
                                <img
                                    src=move || img_src(&creator_avatar.get())
                                    alt=""
                                    loading="lazy"
                                    decoding="async"
                                    on:error=move |_: web_sys::ErrorEvent| creator_ava_failed.set(true)
                                />
                            </Show>
                        </span>
                        <span class="oas-plcreator-nick">
                            {move || {
                                let n = creator_name.get();
                                if n.trim().is_empty() {
                                    "创建者未知".to_string()
                                } else {
                                    n
                                }
                            }}
                        </span>
                    </a>
                    <div class="oas-plhead-acts">
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || refreshing.get()
                            on:click=move |_| load_refresh(true)
                        >
                            <Icon name="i-swap" />
                            {move || if refreshing.get() { "刷新中…" } else { "刷新" }}
                        </button>
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || total_sig.get() == 0
                            on:click=move |_| {
                                let f = format.get_untracked();
                                let q = quality.get_untracked();
                                gather_all(std::rc::Rc::new(move |res| match res {
                                    Ok(list) => online::download_batch(s, list, &f, &q),
                                    Err(e) => {
                                        crate::state::toast_err(&format!("获取歌单曲目失败：{e}"))
                                    }
                                }));
                            }
                        >
                            <Icon name="i-download" />
                            "下载全部"
                        </button>
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || total_sig.get() == 0
                            on:click=move |_| {
                                let nm = {
                                    let n = name.get_untracked();
                                    if n.trim().is_empty() { "在线歌单".to_string() } else { n }
                                };
                                let cv = cover.get_untracked();
                                gather_all(std::rc::Rc::new(move |res| match res {
                                    Ok(list) => {
                                        let n = list.len();
                                        let nm = nm.clone();
                                        let cv = cv.clone();
                                        crate::state::toast(&format!(
                                            "正在保存歌单《{nm}》（{n} 首）…"
                                        ));
                                        spawn_local(async move {
                                            match api::online_add_to_playlist("", &nm, &cv, &list)
                                                .await
                                            {
                                                Ok(_) => {
                                                    crate::state::toast(&format!(
                                                        "已保存歌单《{nm}》（{n} 首）"
                                                    ));
                                                    s.reload.update(|x| *x = x.wrapping_add(1));
                                                }
                                                Err(e) => crate::state::toast_err(&format!(
                                                    "保存歌单失败：{e}"
                                                )),
                                            }
                                        });
                                    }
                                    Err(e) => {
                                        crate::state::toast_err(&format!("获取歌单曲目失败：{e}"))
                                    }
                                }));
                            }
                        >
                            <Icon name="i-plus" />
                            "保存为歌单"
                        </button>
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || total_sig.get() == 0
                            on:click=move |_| {
                                let src = src_sv.get_value();
                                let nm = name.get_untracked();
                                let cv = cover.get_untracked();
                                gather_all(std::rc::Rc::new(move |res| match res {
                                    Ok(list) => {
                                        let src = src.clone();
                                        let nm = nm.clone();
                                        let cv = cv.clone();
                                        spawn_local(async move {
                                            match api::online_playlist_favorite(&nm, &cv, &src, &list)
                                                .await
                                            {
                                                Ok(v) => {
                                                    let added = v
                                                        .get("added")
                                                        .and_then(|x| x.as_i64())
                                                        .unwrap_or(0);
                                                    crate::state::toast(&format!(
                                                        "已收藏 {added} 首"
                                                    ));
                                                }
                                                Err(e) => crate::state::toast_err(&e),
                                            }
                                        });
                                    }
                                    Err(e) => {
                                        crate::state::toast_err(&format!("获取歌单曲目失败：{e}"))
                                    }
                                }));
                            }
                        >
                            <Icon name="i-heart" />
                            "收藏"
                        </button>
                        <button
                            type="button"
                            class="ty-btn ghost small"
                            aria-expanded=move || if dl_open.get() { "true" } else { "false" }
                            on:click=move |_| dl_open.update(|v| *v = !*v)
                        >
                            {move || if dl_open.get() { "收起下载偏好" } else { "下载偏好" }}
                        </button>
                    </div>
                    <Show when=move || dl_open.get() fallback=|| ()>
                        <div class="oas-dl oas-dl--pl">
                            <label class="oas-dl-f">
                                <span>"格式"</span>
                                <select
                                    class="ty-select"
                                    prop:value=move || format.get()
                                    on:change=move |ev| format.set(event_target_value(&ev))
                                >
                                    <option value="">"自动"</option>
                                    <option value="mp3">"MP3"</option>
                                    <option value="flac">"FLAC"</option>
                                    <option value="m4a">"M4A"</option>
                                    <option value="opus">"Opus"</option>
                                </select>
                            </label>
                            <label class="oas-dl-f">
                                <span>"音质"</span>
                                <select
                                    class="ty-select"
                                    prop:value=move || quality.get()
                                    on:change=move |ev| quality.set(event_target_value(&ev))
                                >
                                    <option value="">"自动（最优可用）"</option>
                                    <option value="128k">"128k"</option>
                                    <option value="320k">"320k"</option>
                                    <option value="flac">"无损"</option>
                                </select>
                            </label>
                        </div>
                    </Show>
                </div>
            </header>
            <OnlinePlayDock />
            <ErrLine err=err />
            <Show when=move || page_busy.get() fallback=|| ()>
                <div class="oas-pl-progress" role="status" aria-label="正在加载这一页">
                    <span class="oas-pl-progress-bar"></span>
                </div>
            </Show>
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show when=move || !loading.get() && err.get().is_empty() fallback=|| ()>
                <Show
                    when=move || !items.get().is_empty()
                    fallback=|| view! { <Empty text="这个歌单没有曲目" /> }
                >
                    <div class="oas-table" class:is-page-busy=move || page_busy.get()>
                        <div class="oas-thead" role="row">
                            <span class="oas-th-no">"#"</span>
                            <span class="oas-th-cover"></span>
                            <span>"曲目"</span>
                            <span>"专辑"</span>
                            <span class="oas-th-dur">"时长"</span>
                            <span>"来源"</span>
                            <span class="oas-th-acts">"操作"</span>
                        </div>
                        <div class="oas-list" role="rowgroup">{rows}</div>
                    </div>
                </Show>
            </Show>
            <Show when=move || !loading.get() && !err.get().is_empty() && !items.get().is_empty() fallback=|| ()>
                <div class="oas-table" class:is-page-busy=move || page_busy.get()>
                    <div class="oas-thead" role="row">
                        <span class="oas-th-no">"#"</span>
                        <span class="oas-th-cover"></span>
                        <span>"曲目"</span>
                        <span>"专辑"</span>
                        <span class="oas-th-dur">"时长"</span>
                        <span>"来源"</span>
                        <span class="oas-th-acts">"操作"</span>
                    </div>
                    <div class="oas-list" role="rowgroup">{rows}</div>
                </div>
            </Show>
            <Show when=move || has_total.get() fallback=|| ()>
                <Pager
                    page=pl_page
                    total=total_sig
                    per=pl_page_size
                    unit="首"
                />
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pager_page_count_and_clamp() {
        assert_eq!(page_count(0, 30), 1);
        assert_eq!(page_count(1, 30), 1);
        assert_eq!(page_count(30, 30), 1);
        assert_eq!(page_count(31, 30), 2);
        assert_eq!(clamp_page(0, 31, 30), 1);
        assert_eq!(clamp_page(9, 31, 30), 2);
        assert_eq!(clamp_page(2, 0, 30), 1);
    }

    #[test]
    fn pager_sizes_ten_and_fifty_and_cache_key() {
        assert_eq!(page_count(1000, 10), 100);
        assert_eq!(page_count(1001, 50), 21);
        assert_eq!(clamp_page(100, 1000, 10), 100);
        assert_eq!(clamp_page(21, 1001, 50), 21);
        assert_eq!(clamp_page(0, 1001, 50), 1);
        assert_ne!(
            page_cache_key("wy", "42", 10, 0),
            page_cache_key("wy", "42", 30, 0)
        );
        assert_ne!(
            page_cache_key("wy", "42", 30, 0),
            page_cache_key("wy", "42", 30, 30)
        );
    }

    #[test]
    fn online_item_maps_to_virtual_track_and_identity() {
        let it = OnlineItem {
            source: " wy ".into(),
            id: " 2163210456 ".into(),
            name: "两 难".into(),
            singer: "加木".into(),
            album: "两难".into(),
            duration: 0,
            duration_s: 214.6,
            cover: "https://example.invalid/c.jpg".into(),
            ..Default::default()
        };
        let t = online_item_to_track(&it);
        assert_eq!(t.id, "online:wy:2163210456");
        assert_eq!(t.title, "两 难");
        assert_eq!(t.artist, "加木");
        assert_eq!(t.album, "两难");
        assert_eq!(t.duration, 215);
        assert_eq!(t.online_source, "wy");
        assert_eq!(t.online_id, "2163210456");
        assert!(t.path.is_empty(), "在线曲目应走 /api/online/preview，不伪装成本地文件");

        let same = OnlineItem {
            source: "wy".into(),
            id: "2163210456".into(),
            ..Default::default()
        };
        let other = OnlineItem {
            source: "wy".into(),
            id: "999".into(),
            ..Default::default()
        };
        assert!(same_online_identity(&it, &same));
        assert!(!same_online_identity(&it, &other));
    }

    #[test]
    fn row_cover_url_uses_sized_proxy_and_passes_local_through() {
        assert_eq!(row_cover_url("  "), "");
        assert_eq!(row_cover_url("/api/online/cover?id=x"), "/api/online/cover?id=x");
        assert_eq!(row_cover_url("data:image/png;base64,AA"), "data:image/png;base64,AA");
        let u = row_cover_url("https://p1.music.126.net/a.jpg");
        assert!(u.starts_with("/api/online/cover?id="), "{u}");
        assert!(u.ends_with("&size=96"), "{u}");
    }

    #[test]
    fn local_marker_refresh_and_row_key_react_to_download() {
        use serde_json::json;
        let mut a = OnlineItem {
            source: "wy".into(),
            id: "1".into(),
            name: "歌".into(),
            ..Default::default()
        };
        let mut b = a.clone();
        b.rest.insert("local".into(), json!(true));
        b.rest.insert("localId".into(), json!("t1"));
        b.rest.insert("localPath".into(), json!("/music/a.flac"));
        assert_ne!(local_marker(&a), local_marker(&b));
        assert_ne!(playlist_row_key(&a, 1), playlist_row_key(&b, 1));
        assert_eq!(playlist_row_key(&b, 1), playlist_row_key(&b.clone(), 1));

        let chart_plain = api::OnlineChart {
            name: "p".into(),
            cover: "c".into(),
            items: vec![a.clone()],
            ..Default::default()
        };
        let chart_local = api::OnlineChart {
            items: vec![b.clone()],
            ..chart_plain.clone()
        };
        assert!(
            !same_chart(&chart_plain, &chart_local),
            "榜单/歌单详情比对必须纳入本地标识，否则下载后不会刷新本地歌曲徽标"
        );

        let mut page = api::OnlinePlaylistTracksPage {
            name: "p".into(),
            cover: "c".into(),
            items: vec![b.clone()],
            total: 1,
            ..Default::default()
        };
        assert!(!same_page("p", "c", 1, &[a.clone()], &page));
        a.rest = b.rest.clone();
        assert!(same_page("p", "c", 1, &[a], &page));
        page.items[0].rest.clear();
        assert!(!same_page("p", "c", 1, &[b], &page));
    }

    #[test]
    fn page_of_blocks_keeps_source_grouping_and_global_index() {
        let mk = |n: usize| -> Vec<OnlineItem> {
            (0..n)
                .map(|i| OnlineItem {
                    id: i.to_string(),
                    ..Default::default()
                })
                .collect()
        };
        let blocks = vec![
            api::SourceBlock {
                source: "wy".to_string(),
                items: mk(25),
                count: 25,
                ms: 10,
            },
            api::SourceBlock {
                source: "tx".to_string(),
                items: mk(25),
                count: 25,
                ms: 20,
            },
        ];
        let p1 = page_of_blocks(blocks.clone(), 1, 30);
        assert_eq!(p1.len(), 2);
        assert_eq!(p1[0].0, 0);
        assert_eq!(p1[0].1.items.len(), 25);
        assert_eq!(p1[1].0, 25);
        assert_eq!(p1[1].1.items.len(), 5);

        let p2 = page_of_blocks(blocks, 2, 30);
        assert_eq!(p2.len(), 1);
        assert_eq!(p2[0].0, 30);
        assert_eq!(p2[0].1.source, "tx");
        assert_eq!(p2[0].1.items.len(), 20);
    }

    fn item_of(source: &str, id: &str) -> OnlineItem {
        OnlineItem {
            source: source.to_string(),
            id: id.to_string(),
            ..Default::default()
        }
    }

    fn block_of(source: &str, n: usize) -> api::SourceBlock {
        api::SourceBlock {
            source: source.to_string(),
            items: (0..n).map(|i| item_of(source, &i.to_string())).collect(),
            count: n,
            ms: 10,
        }
    }

    /// 来源标签：列出全部已配置来源（0 条也保留），结果里多出来的源补在末尾。
    #[test]
    fn source_tabs_all_lists_every_configured_source_with_zero_counts() {
        let blocks = vec![block_of("wy", 2), block_of("kg", 0), block_of("tx", 3)];
        let sources = vec!["wy".to_string(), "kw".to_string(), "kg".to_string()];
        assert_eq!(
            source_tabs_all(&sources, &blocks),
            vec![
                ("wy".to_string(), 2),
                ("kw".to_string(), 0),
                ("kg".to_string(), 0),
                ("tx".to_string(), 3),
            ]
        );
    }

    /// 选中的源仍在来源列表里时，即使 0 条也保持选中；真正不存在才回落「全部」。
    #[test]
    fn effective_tab_falls_back_when_source_missing() {
        let blocks = vec![block_of("wy", 2), block_of("kg", 0), block_of("tx", 3)];
        let sources = vec!["wy".to_string(), "kg".to_string(), "tx".to_string()];
        assert_eq!(effective_tab("", &blocks, &sources), "");
        assert_eq!(effective_tab("wy", &blocks, &sources), "wy");
        assert_eq!(effective_tab("tx", &blocks, &sources), "tx");
        // 存在但 0 条：仍保持选中，能看到该源的空结果
        assert_eq!(effective_tab("kg", &blocks, &sources), "kg");
        // 不在来源列表里：回落「全部」
        assert_eq!(effective_tab("qq", &blocks, &sources), "");
    }

    /// 切到单源标签：只留该源的块，分页按该源条数重新计算，序号从 0 起。
    #[test]
    fn blocks_for_tab_filters_and_repaginates() {
        let blocks = vec![block_of("wy", 25), block_of("tx", 40)];
        // 全部：原行为
        let all = blocks_for_tab(blocks.clone(), "");
        assert_eq!(all.len(), 2);
        assert_eq!(page_of_blocks(all, 1, 30).len(), 2);

        // 只看 tx：40 条 → 第 1 页 30 条、第 2 页 10 条
        let tx = blocks_for_tab(blocks.clone(), "tx");
        assert_eq!(tx.len(), 1);
        let p1 = page_of_blocks(tx.clone(), 1, 30);
        assert_eq!(p1.len(), 1);
        assert_eq!(p1[0].1.source, "tx");
        assert_eq!(p1[0].1.items.len(), 30);
        assert_eq!(p1[0].0, 0);
        let p2 = page_of_blocks(tx, 2, 30);
        assert_eq!(p2[0].1.items.len(), 10);
        assert_eq!(p2[0].0, 30);

        // 只看 wy：25 条一页装下
        let wy = blocks_for_tab(blocks, "wy");
        let p1 = page_of_blocks(wy, 1, 30);
        assert_eq!(p1.len(), 1);
        assert_eq!(p1[0].1.items.len(), 25);
    }

    /// 非流式回退：平铺结果按 source 首次出现顺序分组，条数等于各源条目数。
    #[test]
    fn group_items_by_source_groups_flat_fallback() {
        let items = vec![
            item_of("wy", "1"),
            item_of("kg", "2"),
            item_of("wy", "3"),
            item_of("tx", "4"),
            item_of("kg", "5"),
        ];
        let grouped = group_items_by_source(&items);
        let shape: Vec<(String, usize, usize)> = grouped
            .iter()
            .map(|b| (b.source.clone(), b.items.len(), b.count))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("wy".to_string(), 2, 2),
                ("kg".to_string(), 2, 2),
                ("tx".to_string(), 1, 1),
            ]
        );
        assert_eq!(
            source_tabs_all(&["wy".to_string(), "kg".to_string(), "tx".to_string()], &grouped),
            vec![
                ("wy".to_string(), 2),
                ("kg".to_string(), 2),
                ("tx".to_string(), 1),
            ]
        );
        assert!(group_items_by_source(&[]).is_empty());
    }

    /// 来源标签栏样式：移动端可横向滚动、标签不被压缩/换行、有选中态。
    #[test]
    fn source_tab_styles_scroll_horizontally_without_wrapping() {
        let css = include_str!("../../assets/css/online-page.css");
        let start = css.find(".oas .oas-src-tabs {").expect("缺少 .oas-src-tabs 样式");
        let end = css[start..].find('}').map(|i| start + i).unwrap_or(css.len());
        let bar = &css[start..end];
        assert!(bar.contains("overflow-x: auto"), "标签栏需要横向滚动");
        assert!(bar.contains("max-width: 100%"), "标签栏不应撑破页面宽度");
        assert!(bar.contains("min-width: 0"), "flex 容器里要允许收缩");

        let tab_start = css.find(".oas .oas-src-tab {").expect("缺少 .oas-src-tab 样式");
        let tab_end = css[tab_start..]
            .find('}')
            .map(|i| tab_start + i)
            .unwrap_or(css.len());
        let tab = &css[tab_start..tab_end];
        assert!(tab.contains("flex: 0 0 auto"), "标签不可被压缩");
        assert!(tab.contains("white-space: nowrap"), "标签文字不换行");
        assert!(css.contains(".oas .oas-src-tab.active"), "缺少选中态样式");
    }

    #[test]
    fn playlist_link_target_parses_and_canonicalizes() {
        assert!(parse_playlist_link_target("   ", "netease").is_err());
        assert_eq!(
            parse_playlist_link_target("https://music.163.com/playlist?id=123456", "").unwrap(),
            ("wy".to_string(), "123456".to_string())
        );
        assert_eq!(
            parse_playlist_link_target("https://y.qq.com/n/ryqq/playlist/987654", "").unwrap(),
            ("tx".to_string(), "987654".to_string())
        );
        assert_eq!(
            parse_playlist_link_target(
                "https://www.kugou.com/yy/special/single/123456.html",
                "qq"
            )
            .unwrap()
            .0,
            "kg"
        );
        // 裸 ID：只勾了一个源时用该源兜底，否则报错
        assert_eq!(
            parse_playlist_link_target("123456", "netease").unwrap(),
            ("wy".to_string(), "123456".to_string())
        );
        assert!(parse_playlist_link_target("123456", "").is_err());
        assert!(parse_playlist_link_target("https://example.com/abc", "netease").is_err());
    }

    #[test]
    fn hash_from_charts_detects_origin() {
        assert!(is_from_charts("#/online/pl/123?source=kg&from=charts"));
        assert!(is_from_charts("#/online/pl/123?from=charts&source=kg"));
        assert!(!is_from_charts("#/online/pl/123?source=kg"));
        assert!(!is_from_charts("#/online/pl/123?source=kg&from=online"));
        assert!(!is_from_charts("#/online"));
        assert!(!is_from_charts(""));
        assert_eq!(hash_query_value("#/x?a=1&b=2", "b"), Some("2"));
        assert_eq!(hash_query_value("#/x", "b"), None);
    }
}
