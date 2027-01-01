//! 全局 store：登录态、曲库快照、播放队列、设置、toast。

use leptos::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::api::{self, Settings, Track};
use crate::router::Route;
use crate::util::{ls_del, ls_get, ls_set};

pub const TOKEN_KEY: &str = "ty_token";
pub const VOL_KEY: &str = "ty_volume";

pub type Act = Arc<dyn Fn() + Send + Sync>;
pub type ActStr = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub danger: bool,
    pub on_ok: Act,
}

#[derive(Clone)]
pub struct Prompt {
    pub title: String,
    pub body: String,
    pub value: String,
    pub placeholder: String,
    pub ok: String,
    pub on_ok: ActStr,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayMode {
    Loop,
    One,
    Shuffle,
}

/// 全屏播放页右侧栏的两个标签：评论 / 播放列表。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NowSideTab {
    Comments,
    Queue,
}

/// 登录态三态（t160）。
///
/// 以前只有 `user: Option<String>` 一个信号：`None` 既表示「还没判定」也表示
/// 「未登录」，于是刷新时首帧必然画登录表单，等 `/api/auth/me` 回来再换成主界面
/// —— 用户看到的就是「闪一下登录页」。现在把「还没判定」单独拆成 `Unknown`，
/// 它只渲染中性占位，不画登录表单也不画主界面。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Auth {
    #[default]
    Unknown,
    LoggedOut,
    LoggedIn,
}

impl PlayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayMode::Loop => "loop",
            PlayMode::One => "one",
            PlayMode::Shuffle => "shuffle",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "one" => PlayMode::One,
            "shuffle" => PlayMode::Shuffle,
            _ => PlayMode::Loop,
        }
    }
    pub fn next(self) -> Self {
        match self {
            PlayMode::Loop => PlayMode::One,
            PlayMode::One => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::Loop,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PlayMode::Loop => "列表循环",
            PlayMode::One => "单曲循环",
            PlayMode::Shuffle => "随机播放",
        }
    }
}

/// 在线曲目播放信息（`/api/online/resolve` 的结果）。
///
/// 点击播放只负责把曲目交给 `<audio>`（点击即播）；这份信息是并行解析回来
/// 之后补上的，让用户知道「到底是哪个平台 / 哪个 LX 脚本 / 什么音质 / 多大 /
/// 直链还是代理 / 能不能下载」。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowInfo {
    pub track_id: String,
    /// 实际解析成功的源 key（`item.source`）
    pub platform: String,
    /// 用户点的源 key（用于显示回退）
    pub source: String,
    /// 实际解析到的源内 id / 歌名 / 歌手（跨源兜底后与原始条目不同，
    /// 歌词等后续查询按这组值走）
    pub play_id: String,
    pub play_name: String,
    pub play_singer: String,
    /// 命中的 LX 脚本名（空 = 原生源）
    pub script: String,
    /// LX 脚本版本（从脚本列表补齐；拿不到为空）
    pub script_version: String,
    pub quality: String,
    pub ext: String,
    pub size: u64,
    /// 是否来自 LX 自定义源
    pub direct: bool,
    pub has_url: bool,
    pub note: String,
    pub url: String,
    pub downloadable: bool,
    /// 解析请求进行中
    pub pending: bool,
    /// 解析失败原因（None = 成功或进行中）
    pub error: Option<String>,
}

impl NowInfo {
    pub fn pending_for(t: &crate::api::Track) -> Self {
        NowInfo {
            track_id: t.id.clone(),
            platform: t.online_source.trim().to_string(),
            source: t.online_source.trim().to_string(),
            pending: true,
            ..Default::default()
        }
    }

    /// 平台中文名（实际解析到的源；拿不到时退回请求源）。
    pub fn platform_label(&self) -> String {
        let p = if self.platform.trim().is_empty() {
            &self.source
        } else {
            &self.platform
        };
        crate::source::label(p)
    }
}

#[derive(Clone, Copy)]
pub struct Store {
    pub user: RwSignal<Option<String>>,
    /// 飞牛统一网关免密登录态：账号由 NAS 管理，隐藏本地退出登录入口。
    pub gateway: RwSignal<bool>,
    pub admin: RwSignal<bool>,
    /// 当前账号被授予的设置分组权限（管理员恒为全权限）。
    pub perms: RwSignal<Vec<String>>,
    /// 登录态三态（t160）。`Unknown` 期间不渲染登录表单也不渲染主界面。
    /// 路由守卫也用它：判定完成前不判「非管理员越权」——否则 admin 深链
    /// `#/settings` 会在 me 返回前被当成普通用户踢回首页。
    pub auth: RwSignal<Auth>,
    pub route: RwSignal<Route>,
    pub queue: RwSignal<Vec<Track>>,
    pub qindex: RwSignal<i32>,
    pub playing: RwSignal<bool>,
    /// 当前曲目是否正在加载（`<audio>` 已挂 src/触发 play，但还不能出声）。
    /// player.rs 维护：load_current 置 true；当前出声元素的
    /// playing/canplay/ended/error/pause 或停止播放时置 false。
    pub loading: RwSignal<bool>,
    /// 当前曲目正在由浏览器端 ffmpeg.wasm 解码（ape / wma 等非原生格式）。
    pub decoding: RwSignal<bool>,
    /// 本轮加载的开始时刻（`js_sys::Date::now()` 毫秒时间戳，0 = 未在加载）。
    /// 播放页与底栏的「已等 Ns」都从这里算，多处显示保持一致。
    pub loading_since: RwSignal<f64>,
    pub pos: RwSignal<f64>,
    pub dur: RwSignal<f64>,
    pub volume: RwSignal<f64>,
    pub muted: RwSignal<bool>,
    pub mode: RwSignal<PlayMode>,
    pub favs: RwSignal<HashSet<String>>,
    pub settings: RwSignal<Settings>,
    /// 设置保存失败时，把「哪个字段 → 服务端原话」挂在这里，字段内联显示
    /// （`aria-invalid` + 文案）。成功保存后清空，所以不会长期留在界面上。
    pub settings_err: RwSignal<Option<(String, String)>>,
    /// 登录页行内错误（role=alert）：服务端 message 或本地校验文案。
    /// 以前登录失败只走 toast，登录页被壳层遮住时用户看不到任何反馈。
    pub login_err: RwSignal<Option<String>>,
    pub toast: RwSignal<Option<String>>,
    pub sidebar: RwSignal<bool>,
    pub lyrics_open: RwSignal<bool>,
    /// 全屏播放页右侧栏当前标签（评论 / 播放列表）。
    pub now_side_tab: RwSignal<NowSideTab>,
    /// 全屏播放页右侧栏是否展开；窄屏默认收起，避免一进页面就盖住歌词。
    pub now_side_open: RwSignal<bool>,
    pub lyric_lines: RwSignal<Vec<(f64, String)>>,
    /// 翻译歌词行（双语显示）：与 `lyric_lines` 同时间轴，按时间对齐后渲染在主文下方。
    pub lyric_trans: RwSignal<Vec<(f64, String)>>,
    pub lyric_idx: RwSignal<i32>,
    pub lyric_for: RwSignal<String>,
    /// 歌词偏移（秒）：正值 = 歌词提前。全局共用，存 `localStorage`。
    pub lyric_offset: RwSignal<f64>,
    /// 当前曲目的手动歌词速度倍率（0.5~2.0，默认 1.0）：最终缩放 = 自动缩放 × 倍率。
    pub lyric_rate: RwSignal<f64>,
    /// 没有时间轴时的兜底纯文本（解析失败不退化成「没有歌词」）。
    pub lyric_plain: RwSignal<String>,
    /// 当前曲目是否用了手动换词（歌词搜索面板「用这个歌词」）。
    /// 换歌时由 `lyrics::load` 清零，晚到的默认歌词请求据此避免覆盖手动选择。
    pub lyric_manual: RwSignal<bool>,
    pub autosave: RwSignal<bool>,
    pub confirm: RwSignal<Option<Confirm>>,
    pub prompt: RwSignal<Option<Prompt>>,
    /// 待加入歌单的曲目 id（非空时弹出歌单选择器）
    pub pl_pick: RwSignal<Option<Vec<String>>>,
    /// 待加入歌单的**在线**曲目（非空时弹出同一个歌单选择器，选中后走
    /// `/api/online/playlist/import` 登记成虚拟 Track 再进歌单）
    pub pl_pick_online: RwSignal<Option<Vec<api::OnlineItem>>>,
    /// 递增计数：任何需要整页重取的数据都靠它触发
    pub reload: RwSignal<u32>,
    /// 播放历史版本号：切歌上报 `/api/history` 后递增，只驱动「最近播放 / 播放历史」
    /// 这类局部视图刷新，不触发整页重取（否则切歌时列表页会闪一下骨架屏）。
    pub history_rev: RwSignal<u32>,
    /// 睡眠定时器状态。**不持久化**（理由见 `sleep.rs` 文件头：跨会话的定时器会让人
    /// 第二天打开页面莫名其妙暂停）。
    pub sleep: RwSignal<crate::sleep::Kind>,
    /// 播放条「睡眠定时」菜单是否展开
    pub sleep_open: RwSignal<bool>,
    /// 当前曲目的在线播放信息（本地曲目为 None）
    pub now_info: RwSignal<Option<NowInfo>>,
    /// 初次运行引导状态（`GET /api/setup/state`）。`None` = 还没拉到。
    pub setup: RwSignal<Option<api::SetupState>>,
    /// 曲目行「更多」操作菜单（下一首播放 / 加入播放队列 / 分享）的当前状态。
    /// `None` = 菜单关闭；由 `components::track_menu::TrackMenuHost` 全局渲染一次。
    pub track_menu: RwSignal<Option<crate::components::track_menu::TrackMenuState>>,
}

impl Store {
    fn new() -> Self {
        let vol = ls_get(VOL_KEY)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.85);
        let wide = web_sys::window()
            .and_then(|w| w.inner_width().ok())
            .and_then(|v| v.as_f64())
            .map(|w| w > 1100.0)
            .unwrap_or(true);
        Store {
            user: RwSignal::new(None),
            gateway: RwSignal::new(false),
            admin: RwSignal::new(false),
            perms: RwSignal::new(Vec::new()),
            auth: RwSignal::new(Auth::Unknown),
            route: RwSignal::new(Route::Home),
            queue: RwSignal::new(Vec::new()),
            qindex: RwSignal::new(-1),
            playing: RwSignal::new(false),
            loading: RwSignal::new(false),
            decoding: RwSignal::new(false),
            loading_since: RwSignal::new(0.0),
            pos: RwSignal::new(0.0),
            dur: RwSignal::new(0.0),
            volume: RwSignal::new(vol.clamp(0.0, 1.0)),
            muted: RwSignal::new(false),
            mode: RwSignal::new(PlayMode::Loop),
            favs: RwSignal::new(HashSet::new()),
            settings: RwSignal::new(Settings::default()),
            settings_err: RwSignal::new(None),
        login_err: RwSignal::new(None),
            toast: RwSignal::new(None),
            sidebar: RwSignal::new(false),
            lyrics_open: RwSignal::new(false),
            now_side_tab: RwSignal::new(NowSideTab::Comments),
            now_side_open: RwSignal::new(wide),
            lyric_lines: RwSignal::new(Vec::new()),
            lyric_trans: RwSignal::new(Vec::new()),
            lyric_idx: RwSignal::new(-1),
            lyric_for: RwSignal::new(String::new()),
            lyric_offset: RwSignal::new(crate::lyrics::load_offset()),
            lyric_rate: RwSignal::new(crate::lyrics::RATE_DEFAULT),
            lyric_plain: RwSignal::new(String::new()),
            lyric_manual: RwSignal::new(false),
            autosave: RwSignal::new(true),
            confirm: RwSignal::new(None),
            prompt: RwSignal::new(None),
            pl_pick: RwSignal::new(None),
            pl_pick_online: RwSignal::new(None),
            reload: RwSignal::new(0),
            history_rev: RwSignal::new(0),
            sleep: RwSignal::new(crate::sleep::Kind::Off),
            sleep_open: RwSignal::new(false),
            now_info: RwSignal::new(None),
            setup: RwSignal::new(None),
            track_menu: RwSignal::new(None),
        }
    }

    /// 开始一轮加载：记下开始时刻并点亮 `loading`。
    /// 播放页与底栏的「已等 Ns」都读 `loading_since`，两处计时一致。
    pub fn begin_loading(&self) {
        self.loading_since.set(js_sys::Date::now());
        self.loading.set(true);
    }

    /// 结束加载：熄灭 `loading` 并清掉开始时刻。
    pub fn end_loading(&self) {
        self.loading_since.set(0.0);
        self.loading.set(false);
    }

    pub fn toast(&self, msg: impl Into<String>) {        self.toast.set(Some(msg.into()));
        let t = self.toast;
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(2200).await;
            t.set(None);
        });
    }

    /// 队列里当前曲目的原始快照（不应用替换映射）。
    /// 保存/恢复替换映射时必须拿它：替换版的 online_source/id 已被改写，
    /// 用它算身份键会写到替换版头上，原曲标题也会被替换版覆盖。
    pub fn current_raw(&self) -> Option<Track> {
        // 快照读取：本方法在事件处理器/异步任务里被调用（非反应式上下文），
        // 用 get() 会触发 "read outside a reactive context" 警告。需要跟随
        // 响应式更新的消费方应显式读 queue / qindex（见 player_bar / tracklist）。
        let q = self.queue.get_untracked();
        let i = self.qindex.get_untracked();
        if i < 0 {
            return None;
        }
        q.get(i as usize).cloned()
    }

    pub fn current(&self) -> Option<Track> {
        let mut t = self.current_raw()?;
        // 原曲若记有「替换版本」映射，这里统一换成替换版字段（id 保持原值），
        // 让 load_current / restore_current / 歌词 / 在线信息 / media session 全都生效。
        crate::util::swap_apply(&mut t);
        Some(t)
    }

    pub fn is_fav(&self, id: &str) -> bool {
        self.favs.get().contains(id)
    }

    /// 播放整个列表（`start` 越界时归零）
    pub fn play_list(&self, list: Vec<Track>, start: usize) {
        if list.is_empty() {
            return;
        }
        let i = if start < list.len() { start } else { 0 };
        self.queue.set(list);
        self.qindex.set(i as i32);
        crate::player::load_current(*self);
    }

    /// 原位替换播放队列，但不重新加载当前曲目。
    /// 用于在线歌单/榜单：先以当前页立即开播，整单拉齐后把队列扩成完整歌单，
    /// 保持正在播放的曲目与进度不中断。当前曲不在新列表里时返回 false，不改队列。
    pub fn replace_queue_keep_current(&self, list: Vec<Track>, start: usize) -> bool {
        let Some(current) = self.current_raw() else {
            return false;
        };
        if list.is_empty() {
            return false;
        }
        let pos = if start < list.len() && list[start].id == current.id {
            start
        } else if let Some(pos) = list.iter().position(|t| t.id == current.id) {
            pos
        } else {
            return false;
        };
        self.queue.set(list);
        self.qindex.set(pos as i32);
        // 队列从「当前页」扩成整单后形状变了：立刻落盘，刷新不会退回半截队列
        crate::persist::save(*self);
        true
    }

    pub fn enqueue(&self, mut list: Vec<Track>, play_now: bool) {
        if list.is_empty() {
            return;
        }
        if play_now {
            let first = list.remove(0);
            let mut q = self.queue.get();
            let at = if self.qindex.get() < 0 {
                q.len()
            } else {
                (self.qindex.get() as usize + 1).min(q.len())
            };
            q.insert(at, first.clone());
            q.extend(list);
            self.queue.set(q);
            self.qindex.set(at as i32);
            crate::player::load_current(*self);
        } else {
            let mut q = self.queue.get();
            q.append(&mut list);
            self.queue.set(q);
            if self.qindex.get() < 0 {
                self.qindex.set(0);
                crate::player::load_current(*self);
            }
        }
    }

    /// 用另一首替换队列里当前这首（队列位置与其余曲目不变），并立即播放。
    /// 队列里没有当前项时返回 false（调用方自行决定怎么播）。
    pub fn replace_current(&self, t: Track) -> bool {
        let i = self.qindex.get_untracked();
        let mut q = self.queue.get_untracked();
        if i < 0 || i as usize >= q.len() {
            return false;
        }
        q[i as usize] = t;
        self.queue.set(q);
        crate::player::load_current(*self);
        true
    }

    pub fn set_volume(&self, v: f64) {
        let v = v.clamp(0.0, 1.0);
        self.volume.set(v);
        self.muted.set(false);
        ls_set(VOL_KEY, &format!("{v:.2}"));
        crate::player::apply_volume(*self);
    }

    pub fn toggle_fav(&self, id: &str) {
        let on = !self.is_fav(id);
        let id = id.to_string();
        let me = *self;
        leptos::task::spawn_local(async move {
            let body = serde_json::json!({ "track_id": id, "on": on }).to_string();
            match api::post_json::<serde_json::Value>("/api/favorite", &body).await {
                Ok(_) => {
                    // spawn_local 里没有 reactive owner，裸 .get() 会刷
                    // 「outside a reactive tracking context」警告；这里要的是快照，不是依赖追踪。
                    let mut set = me.favs.get_untracked();
                    if on {
                        set.insert(id);
                    } else {
                        set.remove(&id);
                    }
                    me.favs.set(set);
                }
                Err(e) => me.toast(e),
            }
        });
    }

    /// `Esc` 的关闭顺序：按「最上层优先」逐层收，一次只关一层。
    /// 对话框 > 输入框 > 歌单选择 > 全屏页右侧栏 > 歌词抽屉。
    /// 返回 true 表示确实关掉了东西（调用方据此 preventDefault）。
    pub fn close_sheet(&self) -> bool {
        if self.confirm.get_untracked().is_some() {
            self.confirm.set(None);
            return true;
        }
        if self.prompt.get_untracked().is_some() {
            self.prompt.set(None);
            return true;
        }
        if self.pl_pick.get_untracked().is_some() {
            self.pl_pick.set(None);
            return true;
        }
        if self.pl_pick_online.get_untracked().is_some() {
            self.pl_pick_online.set(None);
            return true;
        }
        // 「发现更新」弹窗：开着时 Esc 先关它
        if crate::components::update_modal::close_if_open() {
            return true;
        }
        // 音效面板是浮层：开着时 Esc 先关它
        if crate::audio_fx::close_panel_if_open() {
            return true;
        }
        // 窄屏检查器浮层：开着时 Esc 收起（全屏播放页的检查器本就隐藏，交给右侧栏）
        if !matches!(self.route.get_untracked(), Route::Now)
            && crate::components::inspector::close_float_if_open()
        {
            return true;
        }
        if matches!(self.route.get_untracked(), Route::Now)
            && self.now_side_open.get_untracked()
        {
            self.now_side_open.set(false);
            return true;
        }
        if self.lyrics_open.get_untracked() {
            self.lyrics_open.set(false);
            return true;
        }
        false
    }

    pub fn logout(&self, expired: bool) {
        api::set_token("");
        ls_del(TOKEN_KEY);
        crate::util::clear_user_storage();
        crate::util::ss_del(crate::util::LOGIN_TARGET_KEY);
        self.user.set(None);
        self.admin.set(false);
        self.perms.set(Vec::new());
        self.auth.set(Auth::LoggedOut);
        // 换个人登录不该看到上一个人的队列
        crate::persist::clear();
        self.queue.set(Vec::new());
        self.qindex.set(-1);
        self.playing.set(false);
        self.end_loading();
        crate::player::discard_prefetch();
        if let Some(a) = crate::player::audio() {
            a.pause().ok();
        }
        self.toast(if expired { "登录已过期，请重新登录" } else { "已退出登录" });
        // 整页重载：清掉模块级 thread_local 缓存（歌单详情/榜单/在线搜索等）。
        crate::util::reload_to("#/login");
    }

    pub fn confirm(
        &self,
        title: impl Into<String>,
        body: impl Into<String>,
        ok: impl Into<String>,
        danger: bool,
        on_ok: impl Fn() + Send + Sync + 'static,
    ) {
        self.confirm.set(Some(Confirm {
            title: title.into(),
            body: body.into(),
            ok: ok.into(),
            danger,
            on_ok: Arc::new(on_ok),
        }));
    }

    pub fn prompt(
        &self,
        title: impl Into<String>,
        body: impl Into<String>,
        value: impl Into<String>,
        placeholder: impl Into<String>,
        ok: impl Into<String>,
        on_ok: impl Fn(String) + Send + Sync + 'static,
    ) {
        self.prompt.set(Some(Prompt {
            title: title.into(),
            body: body.into(),
            value: value.into(),
            placeholder: placeholder.into(),
            ok: ok.into(),
            on_ok: Arc::new(on_ok),
        }));
    }
}

thread_local! {
    static CTX: RefCell<Option<Store>> = const { RefCell::new(None) };
}

fn set_store(s: Store) {
    CTX.with(|c| *c.borrow_mut() = Some(s));
}

pub fn store() -> Store {
    CTX.with(|c| c.borrow().expect("store 未初始化"))
}

pub fn try_store() -> Option<Store> {
    CTX.with(|c| *c.borrow())
}

pub fn toast(msg: &str) {
    if let Some(s) = try_store() {
        s.toast(msg);
    }
}

pub fn toast_err(e: &str) {
    if let Some(s) = try_store() {
        s.toast(e);
    }
}

/// 401 时由 api 层调用：清 token、回登录页，不弹二次提示
pub fn force_logout() {
    api::set_token("");
    ls_del(TOKEN_KEY);
    // 已在登录页（例如输错密码触发 401）：只清登录态，不重载页面，
    // 保住输入框里的用户名与错误提示，也不动深链回跳目标。
    let on_login = crate::util::current_hash().starts_with("#/login");
    // 先清用户级本地缓存（队列/历史/搜索词），再清内存里的播放上下文，
    // 防止页面隐藏/重载时 persist::save 把上一个人的队列又写回 localStorage。
    crate::util::clear_user_storage();
    crate::persist::clear();
    if let Some(s) = try_store() {
        s.user.set(None);
        s.admin.set(false);
        s.perms.set(Vec::new());
        s.auth.set(Auth::LoggedOut);
        s.queue.set(Vec::new());
        s.qindex.set(-1);
        s.playing.set(false);
        s.end_loading();
        crate::player::discard_prefetch();
        if let Some(a) = crate::player::audio() {
            a.pause().ok();
        }
    }
    if !on_login {
        crate::util::ss_del(crate::util::LOGIN_TARGET_KEY);
        crate::util::reload_to("#/login");
    }
}

/// 建 store（泄漏 owner，保证信号生命周期与页面一致）
pub fn init() -> Store {
    let owner = Owner::new();
    let s = owner.with(Store::new);
    std::mem::forget(owner);
    set_store(s);
    s
}

/// 启动引导：恢复 token → 拉 me / settings / favorites
pub fn bootstrap(s: Store) {
    api::set_token(&ls_get(TOKEN_KEY).unwrap_or_default());
    let has_token = api::token().map(|t| !t.is_empty()).unwrap_or(false);
    // 初次运行引导状态（公开接口，不需要登录）：先拿到它再判定未登录，
    // 否则全新安装首次打开会先闪一下登录页（登录页没有 token 时还会触发 401）。
    leptos::task::spawn_local(async move {
        let st = api::setup_state().await.unwrap_or_default();
        s.setup.set(Some(st));
    });
    leptos::task::spawn_local(async move {
        // 始终探测 me：本地模式靠 token；飞牛网关模式由网关头免密注入身份。
        // 用 get_any 避免本地无 token 时的 401 触发 force_logout 干扰引导。
        match api::get_any::<api::Me>("/api/auth/me").await {
            Ok(me) => {
                if me.gateway {
                    api::clear_token();
                    ls_del(TOKEN_KEY);
                }
                s.user.set(Some(me.user));
                s.gateway.set(me.gateway);
                s.admin.set(me.admin);
                s.perms.set(me.perms);
                s.auth.set(Auth::LoggedIn);
                // 登录态有效 → 把上次的队列/进度复位（不自动播放）
                crate::persist::restore(s);
                leptos::task::spawn_local(async move {
                    if let Ok(r) = api::get_json::<api::SettingsResp>("/api/settings").await {
                        s.autosave.set(r.settings.autosave_preview);
                        s.settings.set(r.settings);
                    }
                });
                leptos::task::spawn_local(async move {
                    if let Ok(f) = api::get_json::<api::FavoritesResp>("/api/favorites").await {
                        let set: HashSet<String> = f.list().into_iter().map(|t| t.id).collect();
                        s.favs.set(set);
                    }
                });
            }
            Err(_) => {
                // token 过期 / 未登录：乐观态收回，回登录页。
                if has_token {
                    api::clear_token();
                    ls_del(TOKEN_KEY);
                }
                s.user.set(None);
                s.gateway.set(false);
                s.admin.set(false);
                s.perms.set(Vec::new());
                s.auth.set(Auth::LoggedOut);
            }
        }
        if let Some(a) = crate::player::audio() {
            a.set_volume(s.volume.get_untracked());
        }
        crate::player::install_media_session(s);
    });
}
