//! 「正在播放」全屏页（t159）：大封面 / 进度 / 控制 / 同步歌词 / 返回。
//!
//! 歌词的解析、偏移与高亮**全部复用 `lyrics.rs`**（同一份 `lyric_lines` /
//! `lyric_idx` / `lyric_offset` / `ty_lyric_offset`），这里只负责排版和
//! 「把当前行滚到容器中部」；不复制第二份解析逻辑，也不另建播放状态。
//!
//! 进入时的来源页 hash 存在 sessionStorage（`ty_now_from`），返回是一次性的：
//! 取走即删，取不到就回首页。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api::{OnlineComment, OnlineItem, Track};
use crate::components::icons::Icon;
use crate::components::lyric_search::LyricSearchButton;
use crate::components::play_info::{LoadingHint, LocalInfoView, NowInfoView};
use crate::components::queue_panel::QueuePanel;
use crate::lyrics;
use crate::player;
use crate::state::{store, NowSideTab, PlayMode, Store};
use crate::util::{
    current_hash, fmt_dur, fmt_stamp, navigate, ss_del, ss_get, ss_set, track_cover,
};

/// 搜相似歌曲弹窗每页显示的候选数。
const SIM_PAGE_SIZE: usize = 8;

/// 评论区每页拉取的条数（与后端默认一致，下限 1、上限 50）。
const CMT_PAGE_SIZE: i64 = 20;

/// 一条「当前曲目播放失败 → 请换源」的提示请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapPrompt {
    /// 曲目版本身份（id + 当前音源 + 在线 id）：同一版本只提示一次。
    pub key: String,
    pub query: String,
    pub banner: String,
}

/// 「换源 / 其他版本」面板的全部状态（全站唯一一份）。
///
/// 面板挂在 App 外壳上（`app.rs` 的 `<SwapPanel/>`），底栏、全屏播放页、解析失败
/// 自动提示都操作这一份状态与同一个搜索结果；离开全屏页、切路由都不丢。
#[derive(Clone, Copy)]
struct SwapCtl {
    open: RwSignal<bool>,
    /// 当前换源页是否嵌在右侧检查器里（true 时不显示全屏浮层）。
    embedded: RwSignal<bool>,
    /// 播放器上报的失败提示请求（由面板 Effect 消费，按版本身份去重）。
    prompt: RwSignal<Option<SwapPrompt>>,
    q: RwSignal<String>,
    items: RwSignal<Vec<OnlineItem>>,
    loading: RwSignal<bool>,
    err: RwSignal<String>,
    done: RwSignal<bool>,
    /// 试听/替换触发换歌时置真，让换歌 Effect 跳过清空重搜。
    suppress: RwSignal<bool>,
    /// 上次同步到搜索框的曲目 id：只有当前曲目真的换了才覆盖输入框。
    last_id: RwSignal<String>,
    /// 搜索请求代次：迟到的旧响应一律丢弃。
    gen: RwSignal<u32>,
    /// 分页：1 基；搜索成功 / 换歌 / 打开面板时回到第 1 页。
    page: RwSignal<usize>,
    /// 解析失败提示文案；手动打开面板 / 换歌时清空。
    banner: RwSignal<String>,
    /// 已自动提示过的版本身份 key（`swap_identity`）：同一版本只自动提示一次。
    shown: RwSignal<String>,
    /// 可用在线源（面板音源 chips）；首次打开时从 lx_scripts().sources 拉一次。
    sources: RwSignal<Vec<String>>,
    sources_loaded: RwSignal<bool>,
    /// 已勾选的音源（多选；空 = 全部音源）。
    picked: RwSignal<Vec<String>>,
    /// 音质筛选（客户端本地过滤，不重新请求）。
    quality: RwSignal<SimQuality>,
}

thread_local! {
    static SWAP_CTL: std::cell::RefCell<Option<SwapCtl>> =
        const { std::cell::RefCell::new(None) };
}

fn swap_ctl() -> SwapCtl {
    SWAP_CTL.with(|slot| {
        if let Some(c) = *slot.borrow() {
            return c;
        }
        let owner = Owner::new();
        let c = owner.with(|| SwapCtl {
            open: RwSignal::new(false),
            embedded: RwSignal::new(false),
            prompt: RwSignal::new(None),
            q: RwSignal::new(String::new()),
            items: RwSignal::new(Vec::<OnlineItem>::new()),
            loading: RwSignal::new(false),
            err: RwSignal::new(String::new()),
            done: RwSignal::new(false),
            suppress: RwSignal::new(false),
            last_id: RwSignal::new(String::new()),
            gen: RwSignal::new(0u32),
            page: RwSignal::new(1usize),
            banner: RwSignal::new(String::new()),
            shown: RwSignal::new(String::new()),
            sources: RwSignal::new(Vec::<String>::new()),
            sources_loaded: RwSignal::new(false),
            picked: RwSignal::new(Vec::<String>::new()),
            quality: RwSignal::new(SimQuality::All),
        });
        std::mem::forget(owner);
        *slot.borrow_mut() = Some(c);
        c
    })
}

/// 当前曲目版本的唯一身份 key（同一首歌的不同音源版本互不相同）。
fn swap_identity(t: &Track) -> String {
    format!(
        "{}\u{1}{}\u{1}{}",
        t.id.trim(),
        t.online_source.trim(),
        t.online_id.trim()
    )
}

/// 在线曲目解析失败 / 直链不可播时调用：在当前曲目上打开「换源 / 其他版本」面板。
///
/// 两条失败路径（`online_info` 解析失败、`<audio>` error）都汇到这里；面板按
/// [`SwapPrompt::key`] 去重，同一版本只自动提示一次。提示到达时若当前曲目已经
/// 换成了别的版本，key 对不上会被忽略，不会拿旧曲的失败去弹新曲的窗。
pub fn prompt_swap_failure(t: &Track, banner: &str) {
    if !crate::util::is_online_track(t) {
        return;
    }
    let c = swap_ctl();
    let key = swap_identity(t);
    if c.shown.get_untracked() == key {
        return;
    }
    let query = format!("{} {}", t.title.trim(), t.artist.trim())
        .trim()
        .to_string();
    c.prompt.set(Some(SwapPrompt {
        key,
        query,
        banner: banner.to_string(),
    }));
}

/// 搜索结果总页数（空结果也按 1 页计，页码始终从 1 开始）。
fn sim_total_pages(len: usize) -> usize {
    ((len + SIM_PAGE_SIZE - 1) / SIM_PAGE_SIZE).max(1)
}

/// 页码按钮窗口：最多 7 个连续页码，当前页尽量居中。
fn sim_page_window(page: usize, total: usize) -> Vec<usize> {
    const MAX_BUTTONS: usize = 7;
    if total <= MAX_BUTTONS {
        return (1..=total).collect();
    }
    let current = page.clamp(1, total);
    let mut start = current.saturating_sub(MAX_BUTTONS / 2);
    let max_start = total - MAX_BUTTONS + 1;
    if start > max_start {
        start = max_start;
    }
    if start < 1 {
        start = 1;
    }
    (start..start + MAX_BUTTONS).collect()
}

fn sim_reset_filters_for(c: SwapCtl) {
    c.picked.set(Vec::new());
    c.quality.set(SimQuality::All);
}

/// 关闭换源面板并复位筛选（手动关闭、替换成功都走这里）。
fn sim_close() {
    let c = swap_ctl();
    c.open.set(false);
    c.embedded.set(false);
    sim_reset_filters_for(c);
    crate::components::inspector::notify_insp_swap_closed();
}

/// 发起一次跨平台搜索：多选音源（空选择 = 全部，传空串让服务端走默认全部源）。
fn sim_run() {
    let c = swap_ctl();
    let q = c.q.get_untracked().trim().to_string();
    if q.is_empty() {
        c.err.set("先输入歌名或歌手".to_string());
        return;
    }
    let sources = c.picked.get_untracked().join(",");
    let gen = c.gen.get_untracked().wrapping_add(1);
    c.gen.set(gen);
    c.loading.set(true);
    c.err.set(String::new());
    c.done.set(false);
    leptos::task::spawn_local(async move {
        let res = crate::api::online_search(&q, &sources, 50).await;
        if c.gen.get_untracked() != gen {
            return;
        }
        match res {
            Ok(res) => {
                c.items.set(res.items);
                c.page.set(1);
                c.loading.set(false);
                c.done.set(true);
            }
            Err(e) => {
                c.loading.set(false);
                c.err.set(e);
            }
        }
    });
}

/// 换源面板当前是否打开（底栏入口按钮的高亮状态用）。
pub fn swap_open() -> RwSignal<bool> {
    swap_ctl().open
}

/// 手动打开 / 关闭「换源 / 其他版本」面板（底栏与全屏页的入口按钮共用）。
pub fn toggle_swap_panel() {
    let c = swap_ctl();
    if c.open.get_untracked() && !c.embedded.get_untracked() {
        sim_close();
        return;
    }
    c.embedded.set(false);
    swap_manual_prepare(c);
    c.open.set(true);
}

/// 手动打开换源面板的状态初始化（不触碰 `open` / `embedded`）。
fn swap_manual_prepare(c: SwapCtl) {
    // 手动打开：不带失败提示，清掉上一次的自动提示与迟到的旧响应。
    c.banner.set(String::new());
    c.gen.set(c.gen.get_untracked().wrapping_add(1));
    c.loading.set(false);
    c.page.set(1);
    if c.q.get_untracked().trim().is_empty() {
        if let Some(t) = store().current() {
            let q = format!("{} {}", t.title.trim(), t.artist.trim())
                .trim()
                .to_string();
            c.q.set(q);
        }
    }
}

/// 在线视图播放状态条的「换源」：针对当前在线曲目打开换源面板并立即搜其他版本。
/// 不走失败提示的按版本去重（用户主动点击，每次都应响应）。
pub fn open_swap_for_current(banner: &str) {
    let s = store();
    let Some(t) = s.current() else {
        s.toast("当前没有正在播放的歌曲");
        return;
    };
    if !crate::util::is_online_track(&t) {
        s.toast("当前是本地曲目，没有在线源可换");
        return;
    }
    let c = swap_ctl();
    c.embedded.set(false);
    crate::components::inspector::notify_insp_swap_closed();
    c.last_id.set(t.id.clone());
    c.banner.set(banner.to_string());
    sim_reset_filters_for(c);
    c.q.set(
        format!("{} {}", t.title.trim(), t.artist.trim())
            .trim()
            .to_string(),
    );
    c.page.set(1);
    c.items.set(Vec::new());
    c.err.set(String::new());
    c.done.set(false);
    c.gen.set(c.gen.get_untracked().wrapping_add(1));
    c.loading.set(false);
    c.open.set(true);
    if !c.q.get_untracked().trim().is_empty() {
        sim_run();
    }
}

/// 在右侧检查器里打开换源页：复用同一份状态与初始化逻辑，避免嵌进去是空面板。
pub fn open_swap_embedded() {
    let c = swap_ctl();
    if c.open.get_untracked() && c.embedded.get_untracked() {
        return;
    }
    c.embedded.set(true);
    swap_manual_prepare(c);
    c.open.set(true);
    // 首次打开且已有歌名关键词时立刻搜一次，面板不会是空的。
    if c.items.get_untracked().is_empty()
        && !c.q.get_untracked().trim().is_empty()
        && !c.loading.get_untracked()
    {
        sim_run();
    }
}

/// 关闭检查器里的换源会话。
pub fn close_swap_embedded() {
    let c = swap_ctl();
    if c.embedded.get_untracked() {
        sim_close();
    }
}

/// 音质筛选档位（搜相似弹窗）：结果由客户端按 `quality` / `ext` 本地过滤。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SimQuality {
    All,
    Lossless,
    K320,
    K192,
    K128,
}

impl SimQuality {
    const ALL: [SimQuality; 5] = [
        Self::All,
        Self::Lossless,
        Self::K320,
        Self::K192,
        Self::K128,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Lossless => "无损",
            Self::K320 => "320k",
            Self::K192 => "192k",
            Self::K128 => "128k",
        }
    }

    fn matches(self, it: &OnlineItem) -> bool {
        match self {
            Self::All => true,
            _ => sim_quality_class(&it.quality, &it.ext) == Some(self),
        }
    }
}

/// 取字符串里的码率数字（`320k` → 320、`999k` → 999、`192kbps` → 192）。
/// 格式名里的数字不算码率：`mp3` 的 `3` 前面是字母且后面不是 `k`，直接跳过。
fn sim_first_number(s: &str) -> Option<u32> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let prev_alpha = start > 0 && chars[start - 1].is_ascii_alphabetic();
        let next_k = i < chars.len() && (chars[i] == 'k' || chars[i] == 'K');
        if prev_alpha && !next_k {
            continue;
        }
        let digits: String = chars[start..i].iter().collect();
        if let Ok(n) = digits.parse::<u32>() {
            return Some(n);
        }
    }
    None
}

/// 音质分类纯函数：
/// - 无损：quality/ext 含 flac/ape/wav/alac/aiff/dsf/dff，或 quality 含「无损」；
/// - 320k：quality 含 320，或码率数字 ≥ 256（无损优先，如 flac+320k 仍算无损）；
/// - 192k：码率数字 160..256；
/// - 128k：码率数字 < 160；
/// - 字段为空（或无法判断码率）返回 `None`，只在「全部」下出现。
fn sim_quality_class(quality: &str, ext: &str) -> Option<SimQuality> {
    let q = quality.trim().to_ascii_lowercase();
    let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if q.is_empty() && ext.is_empty() {
        return None;
    }
    const LOSSLESS_KEYS: [&str; 8] = ["flac", "ape", "wav", "alac", "aiff", "dsf", "dff", "无损"];
    if LOSSLESS_KEYS.iter().any(|k| q.contains(k) || ext.contains(k)) {
        return Some(SimQuality::Lossless);
    }
    let bitrate = sim_first_number(&q);
    if q.contains("320") || bitrate.map(|b| b >= 256).unwrap_or(false) {
        return Some(SimQuality::K320);
    }
    match bitrate {
        Some(b) if b >= 160 => Some(SimQuality::K192),
        Some(_) => Some(SimQuality::K128),
        None => None,
    }
}

/// `lx_scripts().sources` 清洗：去空、去重、保持原顺序；失败/为空时兜底常用在线源。
fn sim_normalize_sources(list: Vec<String>) -> Vec<String> {
    const FALLBACK: [&str; 5] = ["wy", "tx", "kg", "kw", "mg"];
    let mut out: Vec<String> = Vec::new();
    for raw in list {
        let key = raw.trim().to_string();
        if !key.is_empty() && !out.iter().any(|x| x == &key) {
            out.push(key);
        }
    }
    if out.is_empty() {
        out = FALLBACK.iter().map(|s| s.to_string()).collect();
    }
    out
}

/// 解析失败原因可能很长（含 URL/换行），压成弹窗里一行可读的短句。
fn short_sim_error(err: &str) -> String {
    let flat = err.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX_CHARS: usize = 80;
    if flat.chars().count() <= MAX_CHARS {
        return flat;
    }
    let mut out: String = flat.chars().take(MAX_CHARS).collect();
    out.push('…');
    out
}

/// 把当前在线曲目还原成 `OnlineItem`，供下载队列复用现有入队接口。
fn track_as_online_item(t: &Track) -> OnlineItem {
    OnlineItem {
        source: t.online_source.trim().to_string(),
        id: t.online_id.trim().to_string(),
        name: t.title.clone(),
        singer: t.artist.clone(),
        album: t.album.clone(),
        cover: t.online_cover.clone(),
        ext: t.format.trim().trim_start_matches('.').to_string(),
        duration: t.duration,
        duration_s: t.duration as f64,
        ..Default::default()
    }
}

/// 候选行的稳定标识（与 `<For>` 的 key 一致）。
fn sim_key(it: &OnlineItem) -> String {
    format!("{}:{}", it.source.trim(), it.id.trim())
}

/// 复制当前在线曲目的可播放链接：优先解析出的直链，解析未完成时退回复制
/// 带 token 的试听地址（绝对地址，便于直接发给别人/浏览器打开）。
fn copy_current_link(s: crate::state::Store) {
    let Some(t) = s.current() else { return };
    if !crate::util::is_online_track(&t) {
        let link = crate::util::play_src(&t);
        crate::util::copy_text(&link);
        return;
    }
    let resolved = {
        let _ = (s.queue.get(), s.qindex.get());
        s.now_info
            .get_untracked()
            .filter(|ni| ni.track_id == t.id)
            .map(|ni| ni.url)
            .unwrap_or_default()
    };
    if !resolved.trim().is_empty() {
        crate::util::copy_text(resolved.trim());
        return;
    }
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    let url = format!("{origin}{}", crate::util::play_src(&t));
    crate::util::copy_text(&url);
}

/// 进入前所在页的 hash（sessionStorage）。
pub const FROM_KEY: &str = "ty_now_from";

/// 点播放条进全屏页之前调用：记住来源页。
/// 已经在 `#/now` 上时不覆盖 —— 否则返回目标会被改成自己。
pub fn remember_from() {
    let h = current_hash();
    if h.is_empty() || h == "#" || h == "#/" || h == "#/now" {
        return;
    }
    ss_set(FROM_KEY, &h);
}

/// 返回来源页：来源是一次性的（取走即删）；没有或非法就回首页。
pub fn leave() {
    let target = ss_get(FROM_KEY)
        .filter(|h| !h.is_empty() && h != "#" && h != "#/" && h != "#/now")
        .unwrap_or_else(|| "#/home".to_string());
    ss_del(FROM_KEY);
    navigate(&target);
}

/// 全屏播放页右侧栏的「播放列表」标签是否正在显示。
/// 评论定位：在线曲用自身 source/id；下载到本地的曲用服务端回填的
/// origin_source/origin_id；两者皆无时留空，让后端按歌名+歌手搜网易云。
fn comment_target(t: &crate::api::Track) -> (String, String) {
    if !t.online_source.trim().is_empty() {
        return (
            t.online_source.trim().to_string(),
            t.online_id.trim().to_string(),
        );
    }
    (
        t.origin_source.trim().to_string(),
        t.origin_id.trim().to_string(),
    )
}

pub fn queue_panel_active(s: Store) -> bool {
    matches!(s.route.get(), crate::router::Route::Now)
        && s.now_side_open.get()
        && s.now_side_tab.get() == NowSideTab::Queue
}

/// 底栏 / 快捷键 / 全屏页共用的「播放列表」入口。
///
/// 在全屏播放页里切换右侧栏的「播放列表」标签；在其它页面则进入全屏页并
/// 直接把右侧栏切到播放列表（不再弹出覆盖式抽屉）。
pub fn toggle_queue_panel(s: Store) {
    if matches!(s.route.get_untracked(), crate::router::Route::Now) {
        let active = s.now_side_open.get_untracked()
            && s.now_side_tab.get_untracked() == NowSideTab::Queue;
        if active {
            s.now_side_open.set(false);
        } else {
            s.now_side_tab.set(NowSideTab::Queue);
            s.now_side_open.set(true);
        }
        return;
    }
    remember_from();
    s.now_side_tab.set(NowSideTab::Queue);
    s.now_side_open.set(true);
    navigate("#/now");
}

/// 评论区失败提示压成一行短文案（过长截断，避免撑破侧栏）。
fn short_cmt_err(e: &str) -> String {
    let t = e.trim();
    if t.is_empty() {
        return "请稍后再试".to_string();
    }
    if t.chars().count() > 60 {
        let cut: String = t.chars().take(60).collect();
        format!("{cut}…")
    } else {
        t.to_string()
    }
}

#[component]
pub fn NowPage() -> impl IntoView {
    let s = store();
    // `current()` 内部是 untracked 快照；显式读两个底层 signal 建立响应式依赖。
    let cur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    };
    let has = move || cur().is_some();
    // 当前队列原始曲目（未应用替换映射）；保存/恢复替换映射时用于拿原曲身份与原名。
    let cur_raw = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current_raw()
    };
    // 当前曲目命中替换映射时：原始曲目 + 映射条目（含原曲名/歌手）。
    let swap_info = move || {
        let raw = cur_raw()?;
        if !crate::util::is_online_track(&raw) {
            return None;
        }
        let sw = crate::util::swap_lookup_track(&raw)?;
        Some((raw, sw))
    };
    let swap_text = move || {
        let Some((raw, sw)) = swap_info() else {
            return String::new();
        };
        let title = if !sw.orig_title.trim().is_empty() {
            sw.orig_title.trim().to_string()
        } else if !raw.title.trim().is_empty() {
            raw.title.trim().to_string()
        } else {
            "未知歌曲".to_string()
        };
        let artist = if !sw.orig_artist.trim().is_empty() {
            sw.orig_artist.trim().to_string()
        } else {
            raw.artist.trim().to_string()
        };
        if artist.is_empty() {
            format!("已从《{title}》替换")
        } else {
            format!("已从《{title} - {artist}》替换")
        }
    };
    // 恢复原曲：删掉映射 → 重载当前曲目（原曲身份重新解析音源、歌词与在线信息）。
    let restore_original = move |_| {
        let Some(raw) = s.current_raw() else { return };
        crate::util::swap_forget_track(&raw);
        // 重置 queue 信号以触发依赖 queue/qindex 的视图（标题、提示、底栏）重算；
        // `set` 无条件通知订阅者，即使 Vec 内容相同。
        let q = s.queue.get_untracked();
        s.queue.set(q);
        crate::player::load_current(s);
        s.toast("已恢复原曲");
    };

    let cover = move || cur().map(|t| track_cover(&t)).unwrap_or_default();
    // 封面可能为空串（没封面）或 404（在线源挂了）：两种都回落占位图，
    // 不能让 `<img src="">` 变破图。判定沿用播放条那套「看 naturalWidth」——
    // `error` 不冒泡，Leptos 的委托接不到。
    let cover_fail = RwSignal::new(false);
    let cover_img = NodeRef::<leptos::html::Img>::new();
    // 组件卸载（返回上一页）后，还在 sleep 的封面探测任务必须立刻收手：
    // 去读已释放的 NodeRef / 写已释放的 `cover_fail` 会让 reactive_graph panic
    // （实测 Esc 返回时报 "Tried to access a reactive value that has already been disposed"）。
    // 用一个普通 Arc<AtomicBool> 标记存活（on_cleanup 要求 Send + Sync），on_cleanup 置 false。
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_drop = alive.clone();
    on_cleanup(move || alive_drop.store(false, std::sync::atomic::Ordering::Relaxed));
    Effect::new(move |_| {
        let src = cover();
        cover_fail.set(false);
        if src.is_empty() {
            return;
        }
        let alive = alive.clone();
        leptos::task::spawn_local(async move {
            for _ in 0..2 {
                gloo_timers::future::TimeoutFuture::new(900).await;
                if !alive.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                // 只有「已载完（complete）且 naturalWidth=0」才算坏图：新换 src 还在加载时
                // complete=false，不能误判成 404，否则点歌后大封面会先闪成占位图。
                let bad = match cover_img.get() {
                    Some(el) => crate::util::img_broken(&el),
                    None => false,
                };
                if bad {
                    cover_fail.set(true);
                    return;
                }
            }
        });
    });
    let show_cover = move || !cover().is_empty() && !cover_fail.get();

    let title = move || {
        cur()
            .map(|t| if t.title.is_empty() { "未命名歌曲".to_string() } else { t.title })
            .unwrap_or_else(|| "未在播放".to_string())
    };
    let sub = move || {
        cur()
            .map(|t| match (t.artist.is_empty(), t.album.is_empty()) {
                (false, false) => format!("{} · {}", t.artist, t.album),
                (false, true) => t.artist,
                (true, false) => t.album,
                (true, true) => "未知歌手".to_string(),
            })
            .unwrap_or_default()
    };

    let pct = move || {
        let d = s.dur.get();
        if d > 0.0 {
            (s.pos.get() / d * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    };
    let vol_pct = move || (s.volume.get() * 100.0).clamp(0.0, 100.0);
    let muted = move || s.muted.get() || s.volume.get() <= 0.001;
    let is_online = move || cur().map(|t| crate::util::is_online_track(&t)).unwrap_or(false);
    // 下载按钮：在线曲目解析中或明确不可下载时置灰（本地曲目不显示这一行）。
    let dl_blocked = move || {
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return true };
        if !crate::util::is_online_track(&t) {
            return true;
        }
        match s.now_info.get() {
            Some(ni) if ni.track_id == t.id => ni.pending || !ni.downloadable,
            _ => false,
        }
    };

    // 换源面板与失败提示：面板本体挂在 App 外壳（`<SwapPanel/>`），这里只负责
    // 全屏页上的入口按钮与音质选择。
    let swap_open = swap_ctl().open;
    let toggle_sim = move |_| toggle_swap_panel();
    let quality = move || {
        let q = s.settings.get().preview_quality;
        if q.trim().is_empty() {
            "auto".to_string()
        } else {
            q
        }
    };
    let set_quality = move |ev: web_sys::Event| {
        let q = event_target_value(&ev);
        player::set_preview_quality(s, &q);
    };
    // 自动档解析完成后显示当前实际音质，避免只看到「自动」不知道拿到的档位。
    let actual_quality = move || {
        if quality() != "auto" {
            return String::new();
        }
        let Some(t) = s.current() else {
            return String::new();
        };
        if !crate::util::is_online_track(&t) {
            return String::new();
        }
        s.now_info
            .get()
            .filter(|ni| ni.track_id == t.id)
            .map(|ni| crate::online_info::quality_badge_text(&ni))
            .unwrap_or_default()
    };
    let seek = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        let d = s.dur.get_untracked();
        player::seek(s, d * v / 100.0);
    };
    let vol = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        s.set_volume(v / 100.0);
    };

    // ---------------------------------------------------------------- 歌词
    // 暂停时没有 timeupdate，高亮不会跟着 pos 走；这里显式跟随
    // 歌词/偏移/进度重算一次（`tick` 内部是 untracked 读取，不会成环）。
    Effect::new(move |_| {
        let _ = s.lyric_lines.get();
        let _ = s.lyric_offset.get();
        let _ = s.lyric_rate.get();
        let _ = s.pos.get();
        // 时长元数据晚到时，歌词时间轴缩放（0.8x/1.2x 变速版）要跟着重算。
        let _ = s.dur.get();
        lyrics::tick(s);
    });

    // 当前行滚到容器中部（抽屉那套 `el("ty-lyrics")` 在开关页里不存在，
    // 这里用自己的容器 NodeRef 做同样的几何计算）。
    // 用户手动触摸/滚轮浏览歌词时暂停自动跟随；点某一句跳转或切歌后恢复。
    let lines_ref = NodeRef::<leptos::html::Div>::new();
    let manual_hold = RwSignal::new(false);
    Effect::new(move |_| {
        // 切歌后恢复自动跟随。
        let _ = s.current().map(|t| t.id);
        manual_hold.set(false);
    });
    Effect::new(move |_| {
        if manual_hold.get() || s.lyric_idx.get() < 0 {
            return;
        }
        let Some(box_el) = lines_ref.get() else {
            return;
        };
        let Ok(Some(active)) = box_el.query_selector(".wb-m-now-line.on") else {
            return;
        };
        let Ok(el) = active.dyn_into::<web_sys::HtmlElement>() else {
            return;
        };
        let box_h = box_el.client_height() as f64;
        let target = (el.offset_top() as f64 - box_h / 2.0 + el.offset_height() as f64 / 2.0).max(0.0);
        box_el.set_scroll_top(target as i32);
    });

    let lines = move || {
        // 双语：翻译行按时间戳与主歌词对齐（同时间戳或最近 ±0.3s），无翻译不渲染。
        let trans = s.lyric_trans.get();
        s.lyric_lines
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (t, text))| {
                let idx = i as i32;
                let tr = lyrics::trans_at(&trans, t);
                view! {
                    <p
                        class="wb-m-now-line"
                        class:on=move || s.lyric_idx.get() == idx
                        class:next=move || s.lyric_idx.get() + 1 == idx
                        title="点击跳到这一句"
                        on:click=move |_| {
                            manual_hold.set(false);
                            lyrics::seek_line(s, t);
                        }
                    >
                        <span class="wb-m-now-line-main">{text}</span>
                        {tr.map(|tr| view! { <span class="wb-m-now-line-trans">{tr}</span> })}
                    </p>
                }
            })
            .collect_view()
    };
    let plain = move || s.lyric_plain.get();
    // 有时间轴 → 双行歌词；只有纯文本 → 整段展示；两者都没有 → 明确的空态（不留空白）。
    let plain_show = move || s.lyric_lines.get().is_empty() && !s.lyric_plain.get().trim().is_empty();
    let no_lyric = move || s.lyric_lines.get().is_empty() && s.lyric_plain.get().trim().is_empty();

    // 歌词偏移 / 速度的作用范围：默认「本曲」，可切到「全部」。
    let off_scope = RwSignal::new(lyrics::LyricScope::Track);
    let rate_scope = RwSignal::new(lyrics::LyricScope::Track);
    let off_label = move || format!("偏移 {:+.1}s", s.lyric_offset.get());
    let off_aria = move || {
        format!(
            "歌词偏移 {:.1} 播放秒（正数表示歌词提前，负数表示歌词延后；整首线性生效）",
            s.lyric_offset.get()
        )
    };
    let off_reset_title = move || {
        if off_scope.get() == lyrics::LyricScope::All {
            "把全部歌曲的偏移都归零（清除各曲单独偏移）"
        } else {
            "只把本曲偏移归零"
        }
    };
    let rate_label = move || format!("{:.2}x", s.lyric_rate.get());
    let rate_aria = move || {
        format!(
            "手动歌词速度 {:.2} 倍（1.00 为不额外修正，在自动检测的整首缩放上叠加）",
            s.lyric_rate.get()
        )
    };
    // 实际生效的整首缩放拆成「自动 × 手动」展示：用户看到示例「0.8xDJ版」
    // 已自动压到 0.78 时就不会再手动填 0.80 造成双重缩放。
    let scale_parts = move || {
        let _ = s.lyric_lines.get();
        let _ = s.dur.get();
        let _ = s.queue.get();
        let _ = s.qindex.get();
        let _ = s.lyric_rate.get();
        lyrics::current_scale_parts(s)
    };
    // 歌词速度倍率支持点开直接输入：点击中间的 1.00x 胶囊切换为输入框。
    let rate_edit = RwSignal::new(false);
    let rate_draft = RwSignal::new(String::new());
    let rate_input_ref = NodeRef::<leptos::html::Input>::new();
    let rate_begin_edit = move || {
        rate_draft.set(format!("{:.2}", s.lyric_rate.get_untracked()));
        rate_edit.set(true);
    };
    // 生效并退出编辑：解析数值 → 按当前作用域直接设为目标倍率
    // （由 set_rate_to_scoped 负责 0.01 取整、持久化与重算歌词高亮）；非法输入保留原速率。
    let rate_commit = move || {
        if !rate_edit.get_untracked() {
            return;
        }
        if let Ok(v) = rate_draft.get_untracked().trim().parse::<f64>() {
            if v.is_finite() {
                let target = v.clamp(lyrics::RATE_MIN, lyrics::RATE_MAX);
                lyrics::set_rate_to_scoped(s, target, rate_scope.get_untracked());
            }
        }
        rate_edit.set(false);
    };
    let rate_cancel = move || {
        rate_edit.set(false);
    };
    // 输入框挂载后自动聚焦并全选，便于直接键入覆盖。
    Effect::new(move |_| {
        if rate_edit.get() {
            if let Some(input) = rate_input_ref.get() {
                let _ = input.focus();
                let _ = input.select();
            }
        }
    });

    // ---------------------------------------------------------------- 评论区（只读）
    // 监听当前曲目：在线曲目带实际 source/id 取评论（网易云 / 酷我 / 酷狗 / QQ 音乐
    // 各有原生评论，咪咕为空态）；本地曲目传空 source/id，由后端按「歌名 + 歌手」
    // 去网易云搜。请求代次 token 丢弃过期响应；刷新按钮只重拉 offset=0，不动播放状态。
    let cmt_items = RwSignal::new(Vec::<OnlineComment>::new());
    let cmt_loading = RwSignal::new(false);
    let cmt_err = RwSignal::new(String::new());
    let cmt_key = RwSignal::new(String::new());
    let cmt_gen = RwSignal::new(0u32);
    let cmt_has_more = RwSignal::new(false);
    let cmt_more_loading = RwSignal::new(false);
    let cmt_more_err = RwSignal::new(String::new());
    // 刷新触发器：值变化即强制重拉当前曲目 offset=0 的评论。
    let cmt_reload = RwSignal::new(0u32);
    let cmt_seen_reload = RwSignal::new(0u32);
    Effect::new(move |_| {
        let _ = (s.queue.get(), s.qindex.get());
        let reload_tick = cmt_reload.get();
        let force = reload_tick != cmt_seen_reload.get_untracked();
        cmt_seen_reload.set(reload_tick);
        let Some(t) = s.current() else {
            cmt_key.set(String::new());
            cmt_gen.set(cmt_gen.get_untracked().wrapping_add(1));
            cmt_items.set(Vec::new());
            cmt_err.set(String::new());
            cmt_loading.set(false);
            cmt_has_more.set(false);
            cmt_more_loading.set(false);
            cmt_more_err.set(String::new());
            return;
        };
        let (source, id) = comment_target(&t);
        let name = t.title.trim().to_string();
        let singer = t.artist.trim().to_string();
        let key = format!("{source}\u{1}{id}\u{1}{name}\u{1}{singer}");
        if !force && cmt_key.get_untracked() == key {
            return;
        }
        cmt_key.set(key);
        let gen = cmt_gen.get_untracked().wrapping_add(1);
        cmt_gen.set(gen);
        cmt_items.set(Vec::new());
        cmt_err.set(String::new());
        cmt_has_more.set(false);
        cmt_more_loading.set(false);
        cmt_more_err.set(String::new());
        if name.is_empty() && id.is_empty() {
            cmt_loading.set(false);
            return;
        }
        cmt_loading.set(true);
        leptos::task::spawn_local(async move {
            let res =
                crate::api::online_comments(&source, &id, &name, &singer, CMT_PAGE_SIZE, 0).await;
            if cmt_gen.get_untracked() != gen {
                return;
            }
            cmt_loading.set(false);
            match res {
                Ok(r) => {
                    cmt_has_more.set(r.has_more);
                    cmt_items.set(r.items);
                }
                Err(e) => cmt_err.set(e),
            }
        });
    });
    // 刷新：不重置播放状态，只让 Effect 重新拉当前曲目第一页。
    let cmt_refresh = move |_| {
        cmt_reload.update(|n| *n = n.wrapping_add(1));
    };
    // 加载更多：按当前已加载条数作 offset 追加下一页，代次不一致（已切歌/刷新）丢弃。
    let cmt_load_more = move |_| {
        if cmt_loading.get_untracked() || cmt_more_loading.get_untracked() {
            return;
        }
        if !cmt_has_more.get_untracked() {
            return;
        }
        let Some(t) = s.current() else {
            return;
        };
        let offset = cmt_items.get_untracked().len() as i64;
        let (source, id) = comment_target(&t);
        let name = t.title.trim().to_string();
        let singer = t.artist.trim().to_string();
        let gen = cmt_gen.get_untracked();
        cmt_more_loading.set(true);
        cmt_more_err.set(String::new());
        leptos::task::spawn_local(async move {
            let res =
                crate::api::online_comments(&source, &id, &name, &singer, CMT_PAGE_SIZE, offset)
                    .await;
            if cmt_gen.get_untracked() != gen {
                return;
            }
            cmt_more_loading.set(false);
            match res {
                Ok(r) => {
                    if r.items.is_empty() {
                        cmt_has_more.set(false);
                    } else {
                        cmt_items.update(|v| v.extend(r.items));
                        cmt_has_more.set(r.has_more);
                    }
                }
                Err(e) => cmt_more_err.set(e),
            }
        });
    };
    // 评论区平台标注：本地曲目走后端「按歌名搜网易云」，在线曲目显示实际平台名。
    let cmt_platform = move || {
        let _ = (s.queue.get(), s.qindex.get());
        match s.current() {
            Some(t) if !t.online_source.trim().is_empty() => {
                crate::source::label(t.online_source.trim())
            }
            Some(t) if !t.origin_source.trim().is_empty() => {
                crate::source::label(t.origin_source.trim())
            }
            _ => "网易云".to_string(),
        }
    };
    // 咪咕没有公开评论能力：后端返回空结果，这里给明确空态文案而不是笼统的「暂无评论」。
    let cmt_empty_text = move || {
        let _ = (s.queue.get(), s.qindex.get());
        match s.current() {
            Some(t) if crate::source::canonical_key(&t.online_source) == "mg" => {
                "该平台暂不提供评论".to_string()
            }
            _ => "暂无评论".to_string(),
        }
    };

    view! {
        <div class="ty-page wb-m-now" class:playing=move || s.playing.get()>
            // 氛围背景：封面模糊放大 + 渐变遮罩（纯装饰，不参与交互）
            <div class="wb-m-now-bg" aria-hidden="true">
                <img
                    class="wb-m-now-bgimg"
                    src=cover
                    alt=""
                    class:hidden=move || !show_cover()
                />
            </div>
            <div class="wb-m-now-top">
                <button
                    class="ty-btn ghost wb-m-now-back"
                    title="返回（Esc）"
                    aria-label="返回"
                    on:click=move |_| leave()
                >
                    <Icon name="i-arrow-left" />
                    <span>"返回"</span>
                </button>
                <span class="wb-m-now-crumb">"正在播放"</span>
            </div>

            <Show
                when=has
                fallback=|| {
                    view! {
                        <div class="wb-m-now-empty">
                            <div class="empty small">"还没有在播放的歌曲"</div>
                            <p class="hint">"到曲库里挑一首，或在上面的搜索框里找点新东西。"</p>
                        </div>
                    }
                }
            >
                <div class="wb-m-now-body">
                    <section class="wb-m-now-left">
                        <div class="wb-m-now-cover">
                            <div
                                class="pl-cover-ph"
                                class:hidden=move || show_cover()
                                aria-hidden="true"
                            >
                                <span>"♪"</span>
                            </div>
                            <img
                                node_ref=cover_img
                                src=cover
                                alt=""
                                class:hidden=move || !show_cover()
                            />
                        </div>

                        <div class="wb-m-now-meta">
                            <h1 class="wb-m-now-title" title=title>
                                {title}
                            </h1>
                            <p class="wb-m-now-sub" title=sub>
                                {sub}
                            </p>
                            // 本地曲目标识：下载入库 / 扫描入库的本地文件统一显示「本地歌曲」。
                            <Show
                                when=move || cur().map(|t| crate::util::is_local_track(&t)).unwrap_or(false)
                                fallback=|| ()
                            >
                                <div class="wb-m-now-local-row">
                                    <span class="tag src local wb-m-now-local" title="本地文件（已下载到磁盘）">
                                        {crate::util::LOCAL_BADGE}
                                    </span>
                                </div>
                            </Show>
                        </div>
                        // 当前曲目用了替换版本：说明是从哪首原曲替换来的，并可一键恢复原曲
                        <Show when=move || swap_info().is_some() fallback=|| ()>
                            <div class="wb-m-now-swap" role="status">
                                <span class="wb-m-now-swap-text" title=swap_text>
                                    {swap_text}
                                </span>
                                <button
                                    class="btn ghost small wb-m-now-swap-restore"
                                    title="不再使用替换版本，恢复播放原曲"
                                    on:click=restore_original
                                >
                                    <span>"恢复原曲"</span>
                                </button>
                            </div>
                        </Show>

                        // 加载反馈：正在解析音源时显示计时 + 当前平台/曲名，不让人干等
                        <LoadingHint
                            active=Signal::derive(move || s.loading.get())
                            detail=Signal::derive(move || {
                                let _ = (s.queue.get(), s.qindex.get());
                                crate::components::play_info::loading_detail(s)
                            })
                        />
                        // 在线播放信息：平台 / LX 脚本与版本 / 音质 / 大小 / 链接形态 / 可下载
                        <NowInfoView />
                        // 本地播放信息：本地文件参数（格式 / 码率 / 采样率 / 大小 / 路径…）
                        <LocalInfoView />
                        <Show when=is_online fallback=|| ()>
                            <div class="wb-m-now-actions">
                                <button
                                    class="btn ghost small"
                                    title="复制可播放链接"
                                    on:click=move |_| copy_current_link(s)
                                >
                                    <span class="ico"><Icon name="i-share" /></span>
                                    <span>"复制链接"</span>
                                </button>
                                <button
                                    class="btn ghost small"
                                    title=move || if dl_blocked() { "解析中或该歌曲不可下载" } else { "加入下载队列" }
                                    disabled=move || dl_blocked()
                                    on:click=move |_| {
                                        if let Some(t) = s.current() {
                                            if !crate::util::is_online_track(&t) {
                                                return;
                                            }
                                            let it = track_as_online_item(&t);
                                            let st = s.settings.get_untracked();
                                            let f = st.prefer_format;
                                            let q = st.preview_quality;
                                            crate::logic::online::download(s, &it, &f, &q);
                                        }
                                    }
                                >
                                    <span class="ico"><Icon name="i-download" /></span>
                                    <span>"下载"</span>
                                </button>
                            </div>
                        </Show>

                    </section>

                    <section
                        class="wb-m-now-lyr"
                        class:side-closed=move || !s.now_side_open.get()
                        aria-label="歌词、评论与播放列表"
                    >
                        <div class="wb-m-now-lyr-main">
                        <div class="wb-m-now-lyr-head">
                            <h2>"歌词"</h2>
                            <p class="hint">"点某一句直接跳到那里；速度按整首歌词时间轴缩放，偏移按播放秒线性平移（正数让歌词提前）。"</p>
                            <LyricSearchButton track_id=Signal::derive(move || s.lyric_for.get()) />
                        </div>
                        <div
                            class="wb-m-now-lines"
                            class:hidden=move || s.lyric_lines.get().is_empty()
                            node_ref=lines_ref
                            on:touchstart=move |_| manual_hold.set(true)
                            on:pointerdown=move |_| manual_hold.set(true)
                            on:wheel=move |_| manual_hold.set(true)
                        >
                            {lines}
                        </div>
                        <div class="wb-m-now-plain" class:hidden=move || !plain_show()>
                            {plain}
                        </div>
                        <div class="empty small wb-m-now-nolyr" class:hidden=move || !no_lyric()>
                            "这首歌没有歌词"
                        </div>
                        <footer class="wb-m-now-lxfoot">
                            <div class="wb-m-now-lxrow">
                                <span class="wb-m-now-offset-label" aria-hidden="true">
                                    "歌词偏移"
                                </span>
                                <div class="wb-m-now-scope" role="group" aria-label="歌词偏移作用范围">
                                    <button
                                        type="button"
                                        class="wb-m-now-scope-btn"
                                        class:on=move || off_scope.get() == lyrics::LyricScope::Track
                                        title="只对当前歌曲生效"
                                        aria-pressed=move || off_scope.get() == lyrics::LyricScope::Track
                                        on:click=move |_| off_scope.set(lyrics::LyricScope::Track)
                                    >
                                        "本曲"
                                    </button>
                                    <button
                                        type="button"
                                        class="wb-m-now-scope-btn"
                                        class:on=move || off_scope.get() == lyrics::LyricScope::All
                                        title="全部歌曲：步进整体平移并保留各曲差异；直接设值/归零则统一生效"
                                        aria-pressed=move || off_scope.get() == lyrics::LyricScope::All
                                        on:click=move |_| off_scope.set(lyrics::LyricScope::All)
                                    >
                                        "全部"
                                    </button>
                                </div>
                                <div class="wb-m-now-offset-ctl">
                                    <button
                                        class="btn ghost small"
                                        title="歌词延后 0.5 秒"
                                        aria-label="歌词延后 0.5 秒"
                                        on:click=move |_| {
                                            lyrics::set_offset_scoped(
                                                s,
                                                -lyrics::OFFSET_STEP,
                                                off_scope.get_untracked(),
                                            )
                                        }
                                    >
                                        "−0.5s"
                                    </button>
                                    <button
                                        class="wb-m-now-off"
                                        title=off_reset_title
                                        aria-label=off_aria
                                        on:click=move |_| {
                                            lyrics::reset_offset_scoped(s, off_scope.get_untracked())
                                        }
                                    >
                                        {off_label}
                                    </button>
                                    <button
                                        class="btn ghost small"
                                        title="歌词提前 0.5 秒"
                                        aria-label="歌词提前 0.5 秒"
                                        on:click=move |_| {
                                            lyrics::set_offset_scoped(
                                                s,
                                                lyrics::OFFSET_STEP,
                                                off_scope.get_untracked(),
                                            )
                                        }
                                    >
                                        "+0.5s"
                                    </button>
                                </div>
                            </div>
                            <div class="wb-m-now-lxrow">
                                <span class="wb-m-now-offset-label" aria-hidden="true">
                                    "歌词速度"
                                </span>
                                <div class="wb-m-now-scope" role="group" aria-label="歌词速度作用范围">
                                    <button
                                        type="button"
                                        class="wb-m-now-scope-btn"
                                        class:on=move || rate_scope.get() == lyrics::LyricScope::Track
                                        title="只对当前歌曲生效"
                                        aria-pressed=move || rate_scope.get() == lyrics::LyricScope::Track
                                        on:click=move |_| rate_scope.set(lyrics::LyricScope::Track)
                                    >
                                        "本曲"
                                    </button>
                                    <button
                                        type="button"
                                        class="wb-m-now-scope-btn"
                                        class:on=move || rate_scope.get() == lyrics::LyricScope::All
                                        title="全部歌曲：步进整体平移并保留各曲差异；直接设值/重置则统一生效"
                                        aria-pressed=move || rate_scope.get() == lyrics::LyricScope::All
                                        on:click=move |_| rate_scope.set(lyrics::LyricScope::All)
                                    >
                                        "全部"
                                    </button>
                                </div>
                                <div class="wb-m-now-offset-ctl wb-m-now-rate-ctl">
                                    <button
                                        class="btn ghost small"
                                        title="歌词变慢 0.01x"
                                        aria-label="歌词变慢 0.01 倍"
                                        on:click=move |_| {
                                            lyrics::set_rate_scoped(
                                                s,
                                                -lyrics::RATE_STEP,
                                                rate_scope.get_untracked(),
                                            )
                                        }
                                    >
                                        "慢"
                                    </button>
                                    <Show
                                        when=move || rate_edit.get()
                                        fallback=move || {
                                            view! {
                                                <button
                                                    class="wb-m-now-off"
                                                    title="点击直接输入手动速度倍率（0.5x ~ 2.0x；1.00 为不额外修正，实际整首缩放见下方）"
                                                    aria-label=rate_aria
                                                    on:click=move |_| rate_begin_edit()
                                                >
                                                    {rate_label}
                                                </button>
                                            }
                                        }
                                    >
                                        <input
                                            node_ref=rate_input_ref
                                            class="wb-m-now-off wb-m-now-rate-input"
                                            type="number"
                                            min="0.5"
                                            max="2.0"
                                            step="0.05"
                                            autocomplete="off"
                                            aria-label="歌词速度倍率"
                                            title="输入 0.5 ~ 2.0 之间的倍率，回车或失焦生效，Esc 取消"
                                            prop:value=move || rate_draft.get()
                                            on:input=move |ev| rate_draft.set(event_target_value(&ev))
                                            on:blur=move |_| rate_commit()
                                            on:keydown:capture=move |ev: web_sys::KeyboardEvent| {
                                                if ev.key() == "Escape" {
                                                    ev.prevent_default();
                                                    ev.stop_propagation();
                                                    rate_cancel();
                                                } else if ev.key() == "Enter" {
                                                    ev.prevent_default();
                                                    ev.stop_propagation();
                                                    rate_commit();
                                                }
                                            }
                                        />
                                    </Show>
                                    <button
                                        class="btn ghost small"
                                        title="歌词变快 0.01x"
                                        aria-label="歌词变快 0.01 倍"
                                        on:click=move |_| {
                                            lyrics::set_rate_scoped(
                                                s,
                                                lyrics::RATE_STEP,
                                                rate_scope.get_untracked(),
                                            )
                                        }
                                    >
                                        "快"
                                    </button>
                                    <button
                                        class="btn ghost small"
                                        type="button"
                                        title="恢复自动：把手动倍率重置为 1.00x（自动检测的整首缩放仍生效）"
                                        aria-label="恢复自动歌词缩放"
                                        on:click=move |_| {
                                            lyrics::reset_rate_scoped(s, rate_scope.get_untracked())
                                        }
                                    >
                                        "恢复自动"
                                    </button>
                                </div>
                            </div>
                            <p class="hint wb-m-now-lxcalc" role="status">
                                {move || {
                                    let (auto, manual) = scale_parts();
                                    let total = lyrics::effective_scale(auto, manual);
                                    format!(
                                        "整首缩放：自动 {:.2} × 手动 {:.2} = 实际 {:.2}",
                                        auto, manual, total
                                    )
                                }}
                            </p>
                        </footer>
                        </div>
                        <aside class="wb-m-now-side" aria-label="评论与播放列表">
                            <div class="wb-m-now-side-head">
                                <div class="wb-m-now-side-tabs" role="tablist" aria-label="右侧栏内容">
                                    <button
                                        class="wb-m-now-side-tab"
                                        class:on=move || {
                                            s.now_side_tab.get() == NowSideTab::Comments
                                        }
                                        type="button"
                                        role="tab"
                                        aria-selected=move || {
                                            s.now_side_tab.get() == NowSideTab::Comments
                                        }
                                        on:click=move |_| {
                                            s.now_side_tab.set(NowSideTab::Comments)
                                        }
                                    >
                                        <span>"评论"</span>
                                    </button>
                                    <button
                                        class="wb-m-now-side-tab"
                                        class:on=move || s.now_side_tab.get() == NowSideTab::Queue
                                        type="button"
                                        role="tab"
                                        aria-selected=move || {
                                            s.now_side_tab.get() == NowSideTab::Queue
                                        }
                                        on:click=move |_| {
                                            s.now_side_tab.set(NowSideTab::Queue)
                                        }
                                    >
                                        <Icon name="i-queue" />
                                        <span>"播放列表"</span>
                                        <span
                                            class="wb-m-now-side-badge"
                                            class:hidden=move || s.queue.get().is_empty()
                                        >
                                            {move || s.queue.get().len()}
                                        </span>
                                    </button>
                                </div>
                                <button
                                    class="icon-btn wb-m-now-side-collapse"
                                    type="button"
                                    title="收起右侧栏"
                                    aria-label="收起右侧栏"
                                    on:click=move |_| s.now_side_open.set(false)
                                >
                                    <Icon name="i-chevron-right" />
                                </button>
                            </div>
                            <div class="wb-m-now-side-body">
                            <div
                                class="wb-m-now-panel wb-m-now-cmt"
                                class:on=move || {
                                    s.now_side_tab.get() == NowSideTab::Comments
                                }
                                role="tabpanel"
                                aria-label="评论区（只读）"
                            >
                            <div class="wb-m-now-cmt-head">
                                <h2>"评论"</h2>
                                <span
                                    class="wb-m-now-cmt-platform"
                                    title=move || format!("评论来源平台：{}", cmt_platform())
                                >
                                    {move || cmt_platform()}
                                </span>
                                <span class="wb-m-now-cmt-count">
                                    {move || {
                                        if cmt_loading.get() {
                                            "加载中…".to_string()
                                        } else {
                                            let n = cmt_items.get().len();
                                            if n > 0 {
                                                if cmt_has_more.get() {
                                                    format!("{n}+ 条")
                                                } else {
                                                    format!("{n} 条")
                                                }
                                            } else {
                                                String::new()
                                            }
                                        }
                                    }}
                                </span>
                                <span
                                    class="wb-m-now-cmt-ro"
                                    title=move || {
                                        format!(
                                            "只读：展示{}评论，不支持发言或点赞",
                                            cmt_platform()
                                        )
                                    }
                                >
                                    "只读"
                                </span>
                                <button
                                    class="btn ghost small wb-m-now-cmt-refresh"
                                    type="button"
                                    title=move || format!("刷新{}评论", cmt_platform())
                                    aria-label="刷新评论"
                                    disabled=move || cmt_loading.get()
                                    on:click=cmt_refresh
                                >
                                    <span class="ico" aria-hidden="true">"↻"</span>
                                    <span>
                                        {move || if cmt_loading.get() { "刷新中…" } else { "刷新" }}
                                    </span>
                                </button>
                            </div>
                            <div class="wb-m-now-cmt-list" role="list">
                                <Show when=move || cmt_loading.get()>
                                    <div class="wb-m-now-cmt-state">"评论加载中…"</div>
                                </Show>
                                <Show when=move || !cmt_err.get().is_empty()>
                                    <div class="wb-m-now-cmt-state wb-m-now-cmt-err">
                                        {move || format!("评论加载失败：{}", short_cmt_err(&cmt_err.get()))}
                                        <div class="wb-m-now-cmt-retry">
                                            <button
                                                class="btn ghost small"
                                                type="button"
                                                disabled=move || cmt_loading.get()
                                                on:click=cmt_refresh
                                            >
                                                "重试"
                                            </button>
                                        </div>
                                    </div>
                                </Show>
                                <Show when=move || {
                                    !cmt_loading.get()
                                        && cmt_err.get().is_empty()
                                        && cmt_items.get().is_empty()
                                }>
                                    <div class="wb-m-now-cmt-state">{cmt_empty_text}</div>
                                </Show>
                                {move || {
                                    cmt_items
                                        .get()
                                        .into_iter()
                                        .map(|c| {
                                            let user = if c.user.trim().is_empty() {
                                                "匿名用户".to_string()
                                            } else {
                                                c.user.trim().to_string()
                                            };
                                            let initial = user
                                                .chars()
                                                .next()
                                                .and_then(|ch| ch.to_uppercase().next())
                                                .unwrap_or('♪')
                                                .to_string();
                                            let avatar = c.avatar.trim().to_string();
                                            let has_avatar = !avatar.is_empty();
                                            let user_title = user.clone();
                                            let time = if c.time > 0 {
                                                fmt_stamp(c.time)
                                            } else {
                                                String::new()
                                            };
                                            let liked = c.liked.max(0);
                                            view! {
                                                <div class="wb-m-now-cmt-item" role="listitem">
                                                    <span class="wb-m-now-cmt-ava" aria-hidden="true">
                                                        <span class="wb-m-now-cmt-initial">{initial}</span>
                                                        <Show when=move || has_avatar>
                                                            <img
                                                                class="wb-m-now-cmt-img"
                                                                src=avatar.clone()
                                                                alt=""
                                                                loading="lazy"
                                                                referrerpolicy="no-referrer"
                                                                on:error=move |ev: web_sys::ErrorEvent| {
                                                                    if let Some(el) = ev
                                                                        .target()
                                                                        .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                                                                    {
                                                                        let _ = el.style().set_property("display", "none");
                                                                    }
                                                                }
                                                            />
                                                        </Show>
                                                    </span>
                                                    <div class="wb-m-now-cmt-body">
                                                        <div class="wb-m-now-cmt-meta">
                                                            <span class="wb-m-now-cmt-user" title=user_title>
                                                                {user}
                                                            </span>
                                                            <span class="wb-m-now-cmt-time">{time}</span>
                                                            <span
                                                                class="wb-m-now-cmt-platform wb-m-now-cmt-item-src"
                                                                title=move || {
                                                                    format!("评论来源平台：{}", cmt_platform())
                                                                }
                                                            >
                                                                {move || cmt_platform()}
                                                            </span>
                                                        </div>
                                                        <p class="wb-m-now-cmt-text">{c.content}</p>
                                                        <div class="wb-m-now-cmt-foot">
                                                            <span class="wb-m-now-cmt-like" title="点赞数">
                                                                {format!("♡ {liked}")}
                                                            </span>
                                                        </div>
                                                    </div>
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                }}
                                <Show when=move || {
                                    !cmt_loading.get()
                                        && cmt_err.get().is_empty()
                                        && !cmt_items.get().is_empty()
                                        && (cmt_has_more.get()
                                            || cmt_more_loading.get()
                                            || !cmt_more_err.get().is_empty())
                                }>
                                    <div class="wb-m-now-cmt-more">
                                        <Show when=move || !cmt_more_err.get().is_empty()>
                                            <div class="wb-m-now-cmt-state wb-m-now-cmt-err">
                                                {move || {
                                                    format!(
                                                        "加载更多失败：{}",
                                                        short_cmt_err(&cmt_more_err.get())
                                                    )
                                                }}
                                            </div>
                                        </Show>
                                        <button
                                            class="btn ghost small wb-m-now-cmt-morebtn"
                                            type="button"
                                            disabled=move || cmt_more_loading.get()
                                            on:click=cmt_load_more
                                        >
                                            {move || {
                                                if cmt_more_loading.get() {
                                                    "加载更多…".to_string()
                                                } else if !cmt_more_err.get().is_empty() {
                                                    "重试加载更多".to_string()
                                                } else {
                                                    "加载更多".to_string()
                                                }
                                            }}
                                        </button>
                                    </div>
                                </Show>
                            </div>
                            </div>
                            <div
                                class="wb-m-now-panel wb-m-now-queue-panel"
                                class:on=move || s.now_side_tab.get() == NowSideTab::Queue
                                role="tabpanel"
                                aria-label="播放列表"
                            >
                                <QueuePanel />
                            </div>
                            </div>
                        </aside>
                        <div
                            class="wb-m-now-side-fab"
                            class:hidden=move || s.now_side_open.get()
                        >
                            <button
                                class="btn ghost small"
                                type="button"
                                title="展开评论区"
                                on:click=move |_| {
                                    s.now_side_tab.set(NowSideTab::Comments);
                                    s.now_side_open.set(true);
                                }
                            >
                                "评论"
                            </button>
                            <button
                                class="btn ghost small"
                                type="button"
                                title="展开播放列表"
                                on:click=move |_| {
                                    s.now_side_tab.set(NowSideTab::Queue);
                                    s.now_side_open.set(true);
                                }
                            >
                                <Icon name="i-queue" />
                                <span>"播放列表"</span>
                            </button>
                        </div>
                    </section>

                    <div class="wb-m-now-ctl">
                        <div class="wb-m-now-seek">
                            <span class="t num">{move || fmt_dur(s.pos.get())}</span>
                            <input
                                class="range"
                                type="range"
                                min="0"
                                max="100"
                                step="0.1"
                                aria-label="播放进度"
                                prop:value=move || format!("{:.2}", pct())
                                style=move || format!("--fill:{:.4}", pct() / 100.0)
                                on:input=seek
                            />
                            <span class="t num">{move || fmt_dur(s.dur.get())}</span>
                        </div>

                        <div class="wb-m-now-btns">
                            <button
                                class="icon-btn"
                                title=move || s.mode.get().label()
                                aria-label=move || s.mode.get().label()
                                on:click=move |_| player::cycle_mode(s)
                            >
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::Loop>
                                    <Icon name="i-mode-loop" />
                                </span>
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::One>
                                    <Icon name="i-mode-one" />
                                </span>
                                <span
                                    class="ico"
                                    class:hidden=move || s.mode.get() != PlayMode::Shuffle
                                >
                                    <Icon name="i-mode-shuffle" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="上一首"
                                aria-label="上一首"
                                on:click=move |_| player::back(s)
                            >
                                <Icon name="i-prev" />
                            </button>
                            <button
                                class="wb-m-now-play"
                                title="播放/暂停"
                                aria-label="播放/暂停"
                                on:click=move |_| player::toggle(s)
                            >
                                <span class="ico" class:hidden=move || s.playing.get()>
                                    <Icon name="i-play" />
                                </span>
                                <span class="ico" class:hidden=move || !s.playing.get()>
                                    <Icon name="i-pause" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="下一首"
                                aria-label="下一首"
                                on:click=move |_| player::advance(s, false)
                            >
                                <Icon name="i-next" />
                            </button>
                            <div class="wb-m-now-tail">
                                <div class="wb-m-now-vol">
                                    <button
                                        class="icon-btn"
                                        title=move || if muted() { "取消静音" } else { "静音" }
                                        aria-label=move || if muted() { "取消静音" } else { "静音" }
                                        on:click=move |_| player::toggle_mute(s)
                                    >
                                        <span class="ico" class:hidden=muted>
                                            <Icon name="i-volume" />
                                        </span>
                                        <span class="ico" class:hidden=move || !muted()>
                                            <Icon name="i-volume-off" />
                                        </span>
                                    </button>
                                    <input
                                        class="range"
                                        type="range"
                                        min="0"
                                        max="100"
                                        step="1"
                                        aria-label="音量"
                                        prop:value=move || format!("{:.0}", vol_pct())
                                        style=move || format!("--fill:{:.4}", vol_pct() / 100.0)
                                        on:input=vol
                                    />
                                </div>
                                <span class="wb-m-now-ctl-sep" aria-hidden="true"></span>
                                <label
                                    class="wb-m-now-quality"
                                    title="在线音质（切换后立即按新音质重新解析当前在线曲目）"
                                >
                                    <span class="wb-m-now-q-label">"音质"</span>
                                    <select
                                        class="wb-m-now-q-sel"
                                        aria-label="在线音质"
                                        on:change=set_quality
                                    >
                                        <For
                                            each=|| {
                                                player::PREVIEW_QUALITIES
                                                    .iter()
                                                    .copied()
                                                    .collect::<Vec<_>>()
                                            }
                                            key=|(v, _)| *v
                                            children=move |(value, label)| {
                                                view! {
                                                    <option
                                                        value=value
                                                        selected=move || quality() == value
                                                    >
                                                        {label}
                                                    </option>
                                                }
                                            }
                                        />
                                    </select>
                                    <span
                                        class="wb-m-now-q-now"
                                        class:hidden=move || actual_quality().is_empty()
                                        title="当前实际音质"
                                    >
                                        {move || actual_quality()}
                                    </span>
                                </label>
                                <button
                                    type="button"
                                    class="btn ghost small wb-m-now-fxbtn"
                                    class:on=move || crate::audio_fx::open_sig().get() || crate::audio_fx::cfg_sig().get().enabled
                                    title="音效 / 均衡器 / 全景声"
                                    aria-label="音效与均衡器"
                                    on:click=move |_| crate::audio_fx::toggle_open()
                                >
                                    <Icon name="i-sparkle" />
                                    <span>"音效"</span>
                                </button>
                                <button
                                    type="button"
                                    class="btn ghost small wb-m-now-srcbtn"
                                    class:on=move || swap_open.get()
                                    title="换源 / 其他版本（按平台/音质搜索其他版本）"
                                    aria-label="换源 / 其他版本"
                                    on:click=toggle_sim
                                >
                                    <Icon name="i-search" />
                                    <span>"换源"</span>
                                </button>
                                <button
                                    type="button"
                                    class="btn ghost small wb-m-now-queuebtn"
                                    class:on=move || queue_panel_active(s)
                                    title="播放列表"
                                    aria-label="打开播放列表"
                                    on:click=move |_| toggle_queue_panel(s)
                                >
                                    <Icon name="i-queue" />
                                    <span>"播放列表"</span>
                                </button>
                            </div>
                        </div>
                    </div>

                </div>
            </Show>
        </div>
    }
}

/// 「换源 / 其他版本」面板（全站唯一实例，挂在 App 外壳上）。
///
/// 底栏按钮、全屏播放页按钮与「当前曲目真实解析失败」自动提示共用同一份状态：
/// 面板开着时换歌会自动跟随重搜；试听/替换直接作用于主播放器当前曲目。
///
/// 这里只负责常驻的副作用（音源加载、换歌跟随、失败提示）与全屏浮层外壳；
/// 面板正文由 [`SwapPanelBody`] 渲染，右侧检查器嵌入的也是同一份正文。
#[component]
pub fn SwapPanel() -> impl IntoView {
    let s = store();
    let c = swap_ctl();
    let sim_open = c.open;
    let sim_embedded = c.embedded;
    let sim_prompt = c.prompt;
    let sim_q = c.q;
    let sim_items = c.items;
    let sim_loading = c.loading;
    let sim_err = c.err;
    let sim_done = c.done;
    let sim_suppress = c.suppress;
    let sim_last_id = c.last_id;
    let sim_gen = c.gen;
    let sim_page = c.page;
    let sim_banner = c.banner;
    let sim_shown = c.shown;
    let sim_sources = c.sources;
    let sim_sources_loaded = c.sources_loaded;

    // 首次打开面板时拉一次可用在线源；失败/为空兜底内置常用源。
    Effect::new(move |_| {
        if !sim_open.get() || sim_sources_loaded.get_untracked() {
            return;
        }
        sim_sources_loaded.set(true);
        leptos::task::spawn_local(async move {
            let list = match crate::api::lx_scripts().await {
                Ok(sc) => sim_normalize_sources(sc.sources),
                Err(_) => sim_normalize_sources(Vec::new()),
            };
            sim_sources.set(list);
        });
    });

    // 换歌后：搜索框跟随当前歌曲（歌名 歌手），清掉旧结果/错误；
    // 面板开着时自动按新歌名重搜。只有当前曲目 id 变化才覆盖，手动输入不受影响。
    Effect::new(move |_| {
        let _ = (s.queue.get(), s.qindex.get());
        let cur_t = s.current();
        // 面板里的试听/替换会切歌：不当作「用户换了歌」，保留面板与搜索结果。
        if sim_suppress.get_untracked() {
            sim_suppress.set(false);
            if let Some(t) = cur_t {
                if sim_last_id.get_untracked() != t.id {
                    sim_banner.set(String::new());
                    sim_page.set(1);
                }
                sim_last_id.set(t.id);
            }
            return;
        }
        let Some(t) = cur_t else { return };
        let id = t.id.clone();
        if sim_last_id.get_untracked() == id {
            return;
        }
        sim_last_id.set(id);
        // 新曲一到就带着它的失败提示：交给失败提示 Effect 接管，不在这里冲掉。
        match sim_prompt.get_untracked() {
            Some(p) if p.key == swap_identity(&t) => return,
            Some(_) => {
                // 旧曲残留的提示：清掉，别拿旧曲的失败去弹新曲的窗。
                sim_prompt.set(None);
            }
            None => {}
        }
        sim_banner.set(String::new());
        sim_page.set(1);
        sim_reset_filters_for(c);
        let q = format!("{} {}", t.title.trim(), t.artist.trim())
            .trim()
            .to_string();
        sim_q.set(q.clone());
        sim_items.set(Vec::new());
        sim_err.set(String::new());
        sim_done.set(false);
        sim_loading.set(false);
        sim_gen.set(sim_gen.get_untracked().wrapping_add(1));
        if sim_open.get_untracked() && !q.is_empty() {
            sim_run();
        }
    });

    // 当前在线曲目真实解析失败 / 直链不可播：播放器上报提示请求，这里在当前曲目上
    // 自动打开换源面板并重搜；同一版本只提示一次，提示与当前曲目对不上就忽略。
    Effect::new(move |_| {
        let Some(p) = sim_prompt.get() else { return };
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return };
        if swap_identity(&t) != p.key {
            return;
        }
        if sim_shown.get_untracked() == p.key {
            return;
        }
        sim_shown.set(p.key.clone());
        sim_banner.set(p.banner.clone());
        sim_reset_filters_for(c);
        sim_q.set(p.query.clone());
        sim_page.set(1);
        sim_items.set(Vec::new());
        sim_err.set(String::new());
        sim_done.set(false);
        // 失败提示始终走全屏浮层：检查器里若正嵌着换源页，先收回参数页。
        sim_embedded.set(false);
        crate::components::inspector::notify_insp_swap_closed();
        sim_open.set(true);
        if !p.query.trim().is_empty() {
            sim_run();
        }
    });

    let overlay_open = move || sim_open.get() && !sim_embedded.get();
    let close_overlay = move |_: web_sys::MouseEvent| sim_close();
    view! {
        // 沿用 `.wb-m-now` 前缀让 wb-misc.css 里的弹窗样式继续命中；
        // 外壳本身 `display:contents`（app.css），不参与 `.ty-shell` 的网格布局。
        <div class="wb-m-now wb-swap-host">
            <Show when=overlay_open>
                <div
                    class="wb-ls-mask"
                    role="presentation"
                    on:click=close_overlay
                >
                    <SwapPanelBody />
                </div>
            </Show>
        </div>
    }
}

/// 「换源 / 其他版本」面板正文（不含全屏遮罩层）：全屏浮层与右侧检查器共用。
#[component]
pub fn SwapPanelBody(#[prop(optional)] embedded: bool) -> impl IntoView {
    let s = store();
    let c = swap_ctl();
    let sim_q = c.q;
    let sim_items = c.items;
    let sim_loading = c.loading;
    let sim_err = c.err;
    let sim_done = c.done;
    let sim_suppress = c.suppress;
    let sim_page = c.page;
    let sim_banner = c.banner;
    let sim_sources = c.sources;
    let sim_picked = c.picked;
    let sim_quality = c.quality;

    // 当前曲目在候选列表里的 key（`source:id`），用于行高亮与试听按钮文案。
    let cur_sim_key = move || {
        s.current()
            .map(|t| format!("{}:{}", t.online_source.trim(), t.online_id.trim()))
            .unwrap_or_default()
    };

    // 音质过滤后的结果：分页 / 页信息 / 空态都基于它。
    let sim_filtered = move || {
        let qf = sim_quality.get();
        sim_items
            .get()
            .into_iter()
            .filter(|it| qf.matches(it))
            .collect::<Vec<_>>()
    };
    let sim_total = move || sim_total_pages(sim_filtered().len());
    let sim_cur_page = move || sim_page.get().clamp(1, sim_total());
    let sim_page_items = move || {
        let all = sim_filtered();
        let total = sim_total_pages(all.len());
        let page = sim_page.get().clamp(1, total);
        all.into_iter()
            .skip((page - 1) * SIM_PAGE_SIZE)
            .take(SIM_PAGE_SIZE)
            .collect::<Vec<_>>()
    };
    let sim_pg_info = move || {
        format!(
            "第 {} / {} 页 · 共 {} 条",
            sim_cur_page(),
            sim_total(),
            sim_filtered().len()
        )
    };
    let sim_page_nums = move || sim_page_window(sim_cur_page(), sim_total());
    let sim_status_err = move || !sim_err.get().trim().is_empty();
    let sim_status_msg = move || {
        let err = sim_err.get();
        if !err.trim().is_empty() {
            return short_sim_error(&err);
        }
        if sim_loading.get() && sim_items.get().is_empty() {
            return "正在各平台搜索…".to_string();
        }
        if sim_done.get() {
            if sim_items.get().is_empty() {
                return "没有搜到同名歌曲，换个关键词试试。".to_string();
            }
            if sim_filtered().is_empty() {
                return "当前筛选下没有结果，换个音源/音质试试。".to_string();
            }
        }
        String::new()
    };

    let close_sim = move || sim_close();
    let run_sim = move || sim_run();

    let replace_with = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            return;
        }
        // 替换前先记下原曲原始快照（不是已应用替换的 current()），
        // 按在线身份写入「原曲 → 替换版本」映射。
        let orig = s.current_raw();
        // 替换即换歌：关面板（并重置筛选），避免换歌 Effect 在面板仍开着时白搜一次。
        sim_close();
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        if let Some(o) = orig.as_ref() {
            crate::util::swap_save_track(o, &t);
        }
        sim_suppress.set(true);
        if !s.replace_current(t.clone()) {
            s.play_list(vec![t], 0);
        }
        s.toast(format!(
            "已替换为 {} — {}（{}），下次播放原曲自动使用",
            it.name,
            it.singer,
            crate::source::label(&source)
        ));
    };

    // 试听一行候选：走主播放器（同一时刻只有一路音频）。当前正是该候选时切换
    // 暂停/继续；否则用它替换下方正在播放的曲目并立刻播放。
    let toggle_preview = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            s.toast("这条结果缺少音源信息，换一条试试");
            return;
        }
        if let Some(cur_t) = s.current() {
            if cur_t.online_source.trim() == source && cur_t.online_id.trim() == oid {
                crate::player::toggle(s);
                return;
            }
        }
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        sim_suppress.set(true);
        if !s.replace_current(t.clone()) {
            s.play_list(vec![t], 0);
        }
    };

    view! {
        <div
            class="wb-ls-panel"
            class:wb-ls-embed=embedded
            role=if embedded { "region" } else { "dialog" }
            aria-modal=if embedded { "false" } else { "true" }
            aria-label="搜索相似歌曲"
            on:click=|ev| ev.stop_propagation()
        >
                                <div class="wb-ls-head">
                                    <strong class="wb-ls-title">"搜索相似歌曲"</strong>
                                    <button
                                        type="button"
                                        class="wb-ls-close"
                                        aria-label="关闭"
                                        on:click=move |_| close_sim()
                                    >
                                        "×"
                                    </button>
                                </div>
                                <Show when=move || !sim_banner.get().trim().is_empty()>
                                    <p class="wb-ls-status err" role="alert">
                                        {move || sim_banner.get()}
                                    </p>
                                </Show>
                                <div class="wb-ls-form">
                                    <input
                                        class="wb-ls-input"
                                        type="search"
                                        aria-label="歌曲搜索关键词"
                                        placeholder="歌名 歌手"
                                        prop:value=sim_q
                                        on:input=move |ev| sim_q.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Enter" {
                                                run_sim();
                                            }
                                        }
                                    />
                                    <button
                                        type="button"
                                        class="btn primary wb-ls-go"
                                        disabled=move || sim_loading.get()
                                        on:click=move |_| run_sim()
                                    >
                                        {move || if sim_loading.get() { "搜索中…" } else { "搜索" }}
                                    </button>
                                </div>
                                <div class="wb-ls-filters">
                                    <div class="wb-ls-flt-row">
                                        <span class="wb-ls-flt-label">"音源"</span>
                                        <div class="wb-ls-chips" role="group" aria-label="按音源筛选">
                                            <button
                                                type="button"
                                                class="wb-ls-chip"
                                                class:on=move || sim_picked.get().is_empty()
                                                title="全部音源"
                                                on:click=move |_| {
                                                    sim_picked.set(Vec::new());
                                                    sim_page.set(1);
                                                    run_sim();
                                                }
                                            >
                                                "全部"
                                            </button>
                                            <For
                                                each=move || sim_sources.get()
                                                key=|s: &String| s.clone()
                                                let:src
                                            >
                                                {
                                                    let lbl = crate::source::label(&src);
                                                    let title = format!("只搜索 {lbl}（可多选）");
                                                    let src_on = src.clone();
                                                    let src_aria = src.clone();
                                                    let src_click = src;
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="wb-ls-chip"
                                                            class:on=move || {
                                                                sim_picked.get().iter().any(|x| x == &src_on)
                                                            }
                                                            title=title
                                                            aria-pressed=move || {
                                                                sim_picked.get().iter().any(|x| x == &src_aria)
                                                            }
                                                            on:click=move |_| {
                                                                let k = src_click.clone();
                                                                sim_picked.update(|picked| {
                                                                    if let Some(pos) =
                                                                        picked.iter().position(|x| x == &k)
                                                                    {
                                                                        picked.remove(pos);
                                                                    } else {
                                                                        picked.push(k);
                                                                    }
                                                                });
                                                                sim_page.set(1);
                                                                run_sim();
                                                            }
                                                        >
                                                            {lbl}
                                                        </button>
                                                    }
                                                }
                                            </For>
                                        </div>
                                    </div>
                                    <div class="wb-ls-flt-row">
                                        <span class="wb-ls-flt-label">"音质"</span>
                                        <div class="wb-ls-chips" role="group" aria-label="按音质筛选">
                                            <For
                                                each=|| SimQuality::ALL
                                                key=|q: &SimQuality| q.label()
                                                let:q
                                            >
                                                <button
                                                    type="button"
                                                    class="wb-ls-chip"
                                                    class:on=move || sim_quality.get() == q
                                                    aria-pressed=move || sim_quality.get() == q
                                                    on:click=move |_| {
                                                        sim_quality.set(q);
                                                        sim_page.set(1);
                                                    }
                                                >
                                                    {q.label()}
                                                </button>
                                            </For>
                                        </div>
                                    </div>
                                </div>
                                <p class="wb-ls-status" class:err=move || sim_status_err()>
                                    {move || sim_status_msg()}
                                </p>
                                <div class="wb-ls-list">
                                    <For
                                        each=move || sim_page_items()
                                        key=|it: &OnlineItem| sim_key(it)
                                        let:item
                                    >
                                        {
                                            let row_key = sim_key(&item);
                                            let row_key_on = row_key.clone();
                                            let row_key_btn = row_key.clone();
                                            let row_key_txt = row_key;
                                            let name_tip = item.name.clone();
                                            let sub_tip = format!("{} · {}", item.singer, item.album);
                                            view! {
                                                <div
                                                    class="wb-m-sim-row"
                                                    class:on=move || cur_sim_key() == row_key_on
                                                >
                                                    <div class="wb-m-sim-main">
                                                        <span class="wb-m-sim-name" title=name_tip>
                                                            {item.name.clone()}
                                                        </span>
                                                        <span class="wb-m-sim-sub" title=sub_tip>
                                                            {format!("{} · {}", item.singer, item.album)}
                                                        </span>
                                                    </div>
                                                    <div class="wb-m-sim-meta">
                                                        <span class="wb-m-sim-src">
                                                            {crate::source::label(&item.source)}
                                                        </span>
                                                        <span class="wb-m-sim-q">
                                                            {crate::views::online::quality_label(&item)}
                                                        </span>
                                                    </div>
                                                    <div class="wb-m-sim-acts">
                                                        <button
                                                            class="btn ghost small wb-m-sim-try"
                                                            class:on=move || cur_sim_key() == row_key_btn
                                                            title="用主播放器播放这条候选（替换当前正在播放的曲目）"
                                                            on:click={
                                                                let it = item.clone();
                                                                move |_| toggle_preview(it.clone())
                                                            }
                                                        >
                                                            {move || {
                                                                if cur_sim_key() == row_key_txt {
                                                                    "暂停"
                                                                } else {
                                                                    "试听"
                                                                }
                                                            }}
                                                        </button>
                                                        <button
                                                            class="btn small"
                                                            on:click={
                                                                let it = item.clone();
                                                                move |_| replace_with(it.clone())
                                                            }
                                                        >
                                                            "替换"
                                                        </button>
                                                    </div>
                                                </div>
                                            }
                                        }
                                    </For>
                                </div>
                                <Show when=move || !sim_items.get().is_empty()>
                                    <nav class="wb-sim-pager" aria-label="搜索结果分页">
                                        <span class="wb-sim-pg-info">
                                            {move || sim_pg_info()}
                                        </span>
                                        <div class="wb-sim-pg-btns">
                                            <button
                                                type="button"
                                                class="wb-sim-pg-btn"
                                                disabled=move || { sim_cur_page() <= 1 }
                                                on:click=move |_| {
                                                    sim_page.update(|p| {
                                                        *p = p.saturating_sub(1).max(1);
                                                    });
                                                }
                                            >
                                                "上一页"
                                            </button>
                                            <For
                                                each=move || sim_page_nums()
                                                key=|p: &usize| *p
                                                let:page
                                            >
                                                <button
                                                    type="button"
                                                    class="wb-sim-pg-btn"
                                                    class:on=move || sim_cur_page() == page
                                                    aria-current=move || {
                                                        if sim_cur_page() == page {
                                                            "page"
                                                        } else {
                                                            "false"
                                                        }
                                                    }
                                                    on:click=move |_| sim_page.set(page)
                                                >
                                                    {page}
                                                </button>
                                            </For>
                                            <button
                                                type="button"
                                                class="wb-sim-pg-btn"
                                                disabled=move || { sim_cur_page() >= sim_total() }
                                                on:click=move |_| {
                                                    let total =
                                                        sim_total_pages(sim_items.get_untracked().len());
                                                    sim_page.update(|p| {
                                                        *p = (*p + 1).min(total);
                                                    });
                                                }
                                            >
                                                "下一页"
                                            </button>
                                        </div>
                                    </nav>
                                </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{sim_normalize_sources, sim_quality_class, SimQuality};

    #[test]
    fn quality_lossless_detected_from_quality_or_ext() {
        assert_eq!(sim_quality_class("flac", ""), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("", "FLAC"), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("无损", "mp3"), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class(".ape", ""), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("", ".wav"), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("alac", "m4a"), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("aiff", ""), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("dsf", ""), Some(SimQuality::Lossless));
        assert_eq!(sim_quality_class("dff", ""), Some(SimQuality::Lossless));
        // 无损优先：flac 文件即便 quality 写 320k 也归无损。
        assert_eq!(sim_quality_class("320k", "flac"), Some(SimQuality::Lossless));
    }

    #[test]
    fn quality_bitrate_buckets() {
        assert_eq!(sim_quality_class("320k", "mp3"), Some(SimQuality::K320));
        assert_eq!(sim_quality_class("HQ 320", ""), Some(SimQuality::K320));
        assert_eq!(sim_quality_class("999k", ""), Some(SimQuality::K320));
        assert_eq!(sim_quality_class("256k", "mp3"), Some(SimQuality::K320));
        assert_eq!(sim_quality_class("192k", "mp3"), Some(SimQuality::K192));
        assert_eq!(sim_quality_class("192kbps", ""), Some(SimQuality::K192));
        assert_eq!(sim_quality_class("160k", ""), Some(SimQuality::K192));
        assert_eq!(sim_quality_class("128k", "mp3"), Some(SimQuality::K128));
        // 格式名里的数字不干扰码率解析
        assert_eq!(sim_quality_class("mp3 320k", "mp3"), Some(SimQuality::K320));
        assert_eq!(sim_quality_class("mp3 128k", "mp3"), Some(SimQuality::K128));
        assert_eq!(sim_quality_class("96k", ""), Some(SimQuality::K128));
        assert_eq!(sim_quality_class("64kbps", ""), Some(SimQuality::K128));
    }

    #[test]
    fn quality_empty_or_unknown_only_in_all() {
        assert_eq!(sim_quality_class("", ""), None);
        assert_eq!(sim_quality_class("  ", " . "), None);
        // 只有格式没有码率：不猜档位，只落在「全部」。
        assert_eq!(sim_quality_class("mp3", "mp3"), None);
        for q in [
            SimQuality::Lossless,
            SimQuality::K320,
            SimQuality::K192,
            SimQuality::K128,
        ] {
            assert_ne!(sim_quality_class("", ""), Some(q));
            assert_ne!(sim_quality_class("mp3", "mp3"), Some(q));
        }
    }

    #[test]
    fn quality_filter_matches_uses_item_fields() {
        let mut it = crate::api::OnlineItem::default();
        it.quality = "320k".to_string();
        it.ext = "mp3".to_string();
        assert!(SimQuality::All.matches(&it));
        assert!(SimQuality::K320.matches(&it));
        assert!(!SimQuality::Lossless.matches(&it));
        assert!(!SimQuality::K192.matches(&it));
        it.quality = "flac".to_string();
        it.ext = "flac".to_string();
        assert!(SimQuality::Lossless.matches(&it));
        assert!(!SimQuality::K320.matches(&it));
    }

    #[test]
    fn sources_normalized_dedup_and_fallback() {
        let got = sim_normalize_sources(vec![
            " wy ".into(),
            "tx".into(),
            "".into(),
            "wy".into(),
            "kg".into(),
        ]);
        assert_eq!(got, vec!["wy", "tx", "kg"]);
        let fb = sim_normalize_sources(Vec::new());
        assert_eq!(fb, vec!["wy", "tx", "kg", "kw", "mg"]);
        let fb2 = sim_normalize_sources(vec!["  ".into()]);
        assert_eq!(fb2, vec!["wy", "tx", "kg", "kw", "mg"]);
    }
}
