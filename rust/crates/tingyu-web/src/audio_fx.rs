//! 播放器音效：10 段均衡器 + 低音增强 + 混响 + 空间/全景声（Web Audio API）。
//!
//! 设计要点：
//! - **零开销直通**：音效关闭时（默认）根本不创建 `AudioContext`，`<audio>` 走浏览器原生管线；
//!   只有用户打开开关后才懒建引擎，把 `<audio>` 接到效果链。关闭开关时把输入直接接回
//!   `destination`（输入源节点 → 输出，中间不经过任何处理节点），链上其余节点无人拉取、不做 DSP。
//! - **同一 `<audio>` 只 `createMediaElementSource` 一次**：播放器有「主元素 + 预取元素」两个
//!   `<audio>` 且会在切歌时互换角色（见 `player.rs::swap_slots`）。引擎按元素对象身份缓存
//!   `MediaElementAudioSourceNode`（`Object.is` 比较），两个元素的源节点都接到同一个输入 Gain，
//!   互换后无需重新创建、也不会抛 `InvalidStateError`。
//! - **跨域/CORS 静音防护**：`createMediaElementSource` 对跨域且无 CORS 头的媒体会输出静音，
//!   且元素一旦被接进图就无法恢复。因此：① 启用前与每次换源时校验 `src` 是否同源
//!   （站内代理 `/api/stream/*`、`/api/online/preview*`、`blob:` 都算同源），不同源就拒绝接入并提示；
//!   ② 接入后若 `AnalyserNode` 连续约 2 秒在「正在播放、上下文运行中」时测不到任何波形，
//!   判定为音效链无输出（疑似被浏览器静音），自动关闭音效回退直通、重建 `<audio>` 元素摆脱污染并提示。
//! - 设置持久化在 `localStorage`（键 `ty_audio_fx`），切歌/刷新保持；解析走纯函数便于单测。

use std::cell::{Cell, RefCell};

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use web_sys::{
    AnalyserNode, AudioBuffer, AudioContext, AudioContextState, AudioNode, AudioParam, BiquadFilterNode,
    BiquadFilterType, ChannelMergerNode, ChannelSplitterNode, ConvolverNode, DistanceModelType, GainNode,
    HtmlAudioElement, MediaElementAudioSourceNode, OscillatorNode, OscillatorType, PannerNode,
    PanningModelType, StereoPannerNode,
};

use crate::util::{ls_get, ls_set};

pub const FX_KEY: &str = "ty_audio_fx";
pub const EQ_BANDS: usize = 10;
pub const EQ_FREQS: [f32; EQ_BANDS] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const EQ_LABELS: [&str; EQ_BANDS] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
pub const EQ_MIN: f32 = -12.0;
pub const EQ_MAX: f32 = 12.0;

// ───────────────────────── 预设（纯数据，可单测） ─────────────────────────

pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// 10 段增益（dB），顺序同 `EQ_FREQS`
    pub gains: [f32; EQ_BANDS],
    /// 低音增强 0..100
    pub bass: f32,
    /// 混响干湿比 0..100（只设湿量，不动空间参数）
    pub reverb: f32,
}

pub const PRESETS: [Preset; 6] = [
    Preset {
        id: "default",
        label: "默认",
        gains: [0.0; EQ_BANDS],
        bass: 0.0,
        reverb: 0.0,
    },
    Preset {
        id: "pop",
        label: "流行",
        gains: [1.0, 2.0, 3.0, 2.5, 0.5, 0.0, 1.0, 2.5, 3.0, 2.0],
        bass: 15.0,
        reverb: 0.0,
    },
    Preset {
        id: "rock",
        label: "摇滚",
        gains: [4.0, 3.0, 2.0, 0.5, -1.0, 0.0, 2.0, 4.0, 4.0, 3.0],
        bass: 25.0,
        reverb: 0.0,
    },
    Preset {
        id: "classical",
        label: "古典",
        gains: [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.5, 2.5, 3.0],
        bass: 0.0,
        reverb: 20.0,
    },
    Preset {
        id: "vocal",
        label: "人声",
        gains: [-2.0, -1.5, 0.0, 1.5, 3.0, 4.0, 4.0, 2.5, 1.0, 0.0],
        bass: 0.0,
        reverb: 0.0,
    },
    Preset {
        id: "bass",
        label: "重低音",
        gains: [6.0, 5.0, 4.0, 2.0, 0.0, -1.0, 0.0, 1.0, 1.0, 1.0],
        bass: 55.0,
        reverb: 0.0,
    },
];

// ───────────────────────── 配置（纯数据 + 解析/收敛，可单测） ─────────────────────────

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct FxConfig {
    /// 总开关：false = 直通（默认，不创建 AudioContext）
    pub enabled: bool,
    /// 当前预设 id；手动改滑杆后为 "custom"
    pub preset: String,
    /// 10 段均衡器增益（dB，-12..12）
    pub eq: [f32; EQ_BANDS],
    /// 低音增强（0..100）
    pub bass: f32,
    /// 混响干湿比（0..100，湿量）
    pub reverb: f32,
    /// 声场宽度（%，0..200，100 = 原样）
    pub width: f32,
    /// 环绕强度（0..100）
    pub surround: f32,
    /// 是否用 HRTF（头相关传输函数）做 3D 环绕
    pub hrtf: bool,
}

impl Default for FxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: "default".into(),
            eq: [0.0; EQ_BANDS],
            bass: 0.0,
            reverb: 0.0,
            width: 100.0,
            surround: 0.0,
            hrtf: false,
        }
    }
}

fn clamp_or(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

impl FxConfig {
    /// 收敛所有字段到合法范围（坏值/NaN 回默认），保证引擎拿到的参数永远安全。
    pub fn normalized(mut self) -> Self {
        for g in self.eq.iter_mut() {
            *g = clamp_or(*g, EQ_MIN, EQ_MAX, 0.0);
        }
        self.bass = clamp_or(self.bass, 0.0, 100.0, 0.0);
        self.reverb = clamp_or(self.reverb, 0.0, 100.0, 0.0);
        self.width = clamp_or(self.width, 0.0, 200.0, 100.0);
        self.surround = clamp_or(self.surround, 0.0, 100.0, 0.0);
        let known = PRESETS.iter().any(|p| p.id == self.preset);
        if !known && self.preset != "custom" {
            self.preset = "custom".into();
        }
        self
    }

    /// 套用预设：只改均衡器 / 低音增强 / 混响湿量，保留用户的宽度、环绕、HRTF 设置。
    pub fn apply_preset(&mut self, id: &str) -> bool {
        let Some(p) = PRESETS.iter().find(|p| p.id == id) else {
            return false;
        };
        self.preset = p.id.into();
        self.eq = p.gains;
        self.bass = p.bass;
        self.reverb = p.reverb;
        true
    }

    pub fn preset_label(&self) -> &'static str {
        if self.preset == "custom" {
            return "自定义";
        }
        PRESETS
            .iter()
            .find(|p| p.id == self.preset)
            .map(|p| p.label)
            .unwrap_or("自定义")
    }
}

/// 解析 localStorage 里的配置文本：非法 JSON 回默认，合法 JSON 做一次收敛。
pub fn parse_config(txt: &str) -> FxConfig {
    serde_json::from_str::<FxConfig>(txt)
        .map(|c| c.normalized())
        .unwrap_or_default()
}

pub fn serialize_config(cfg: &FxConfig) -> String {
    serde_json::to_string(cfg).unwrap_or_default()
}

pub fn load_config() -> FxConfig {
    ls_get(FX_KEY)
        .map(|t| parse_config(&t))
        .unwrap_or_default()
}

pub fn save_config(cfg: &FxConfig) {
    ls_set(FX_KEY, &serialize_config(cfg));
}

// ───────────────────────── 同源判断（纯函数，可单测） ─────────────────────────

fn normalize_origin(o: &str) -> String {
    let o = o.trim().trim_end_matches('/').to_ascii_lowercase();
    if let Some(h) = o.strip_prefix("https://") {
        if let Some(h2) = h.strip_suffix(":443") {
            return format!("https://{h2}");
        }
    }
    if let Some(h) = o.strip_prefix("http://") {
        if let Some(h2) = h.strip_suffix(":80") {
            return format!("http://{h2}");
        }
    }
    o
}

/// 这个 `src` 接进 `createMediaElementSource` 是否安全（不会被浏览器判定为跨域而静音）。
///
/// - 空串、相对路径、站内绝对路径 `/api/...`、`blob:`、`data:` → 同源安全
/// - 绝对 http(s) / 协议相对 `//host/...` → 与 `origin` 比对（忽略默认端口与大小写）
/// - 其它带协议的（ftp: 等）→ 视为不安全
pub fn is_same_origin_src(src: &str, origin: &str) -> bool {
    let s = src.trim();
    if s.is_empty() || s.starts_with("blob:") || s.starts_with("data:") {
        return true;
    }
    if s.starts_with('/') && !s.starts_with("//") {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = lower.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        ("http", r)
    } else if let Some(r) = lower.strip_prefix("//") {
        ("", r)
    } else if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("filesystem:") {
        return false;
    } else {
        // 相对路径（如 "audio/x.mp3"、"./a.mp3"）
        return true;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if host.is_empty() {
        return false;
    }
    let o = normalize_origin(origin);
    if scheme.is_empty() {
        let o_host = o.split("://").nth(1).unwrap_or(o.as_str());
        return host == o_host;
    }
    normalize_origin(&format!("{scheme}://{host}")) == o
}

// ───────────────────────── 程序生成混响脉冲响应（纯函数，可单测） ─────────────────────────

/// 生成一段双声道混响脉冲响应（指数衰减 + 一阶低通 + 左右去相关），峰值归一到 0.9。
/// 纯确定性（xorshift，不依赖随机源），同一 seed 输出完全一致，方便测试与复现。
pub fn make_ir_samples(sample_rate: f32, seconds: f32, seed: u32) -> (Vec<f32>, Vec<f32>) {
    let sr = if sample_rate.is_finite() && sample_rate >= 8000.0 {
        sample_rate
    } else {
        44100.0
    };
    let secs = seconds.clamp(0.2, 4.0);
    let len = (sr * secs).max(16.0) as usize;
    let mut l = Vec::with_capacity(len);
    let mut r = Vec::with_capacity(len);
    let mut s1 = seed.max(1) | 1;
    let mut s2 = s1.wrapping_mul(2_654_435_761).max(3) | 1;
    let mut lp1 = 0.0f32;
    let mut lp2 = 0.0f32;
    let decay = 3.6f32;
    for i in 0..len {
        let t = i as f32 / sr;
        // 4ms 淡入（等效预延迟），之后指数衰减
        let env = (-t * decay / secs).exp() * (t / 0.004).min(1.0);
        s1 ^= s1 << 13;
        s1 ^= s1 >> 17;
        s1 ^= s1 << 5;
        s2 ^= s2 << 13;
        s2 ^= s2 >> 17;
        s2 ^= s2 << 5;
        let n1 = (s1 as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let n2 = (s2 as f32 / u32::MAX as f32) * 2.0 - 1.0;
        lp1 += 0.35 * (n1 - lp1);
        lp2 += 0.35 * (n2 - lp2);
        l.push(lp1 * env);
        r.push(lp2 * env);
    }
    let peak = l
        .iter()
        .chain(r.iter())
        .fold(0.0f32, |m, v| m.max(v.abs()))
        .max(1e-6);
    let k = 0.9 / peak;
    for v in l.iter_mut() {
        *v *= k;
    }
    for v in r.iter_mut() {
        *v *= k;
    }
    (l, r)
}

/// 采样缓冲的峰值（静音检测用，纯函数）。
pub fn peak_of(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

// ───────────────────────── 响应式状态 ─────────────────────────

thread_local! {
    static CFG: RefCell<Option<RwSignal<FxConfig>>> = const { RefCell::new(None) };
    static OPEN: RefCell<Option<RwSignal<bool>>> = const { RefCell::new(None) };
    static STATUS: RefCell<Option<RwSignal<String>>> = const { RefCell::new(None) };
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static SILENCE_GEN: Cell<u32> = const { Cell::new(0) };
}

/// 在 App 根部预先创建全局音效信号。
///
/// 音效面板会在检查器里反复挂载/卸载；若 `cfg_sig()/status_sig()` 首次调用发生在
/// 子组件的 `<Show>` 里，切走时信号会被随 owner dispose，再次打开就 panic。
/// 由 App（整页生命周期）先初始化，信号便始终有效。
pub fn init_signals() {
    let _ = cfg_sig();
    let _ = open_sig();
    let _ = status_sig();
}

pub fn cfg_sig() -> RwSignal<FxConfig> {
    CFG.with(|c| {
        let mut b = c.borrow_mut();
        if b.is_none() {
            *b = Some(RwSignal::new(load_config()));
        }
        b.unwrap()
    })
}

pub fn open_sig() -> RwSignal<bool> {
    OPEN.with(|c| {
        let mut b = c.borrow_mut();
        if b.is_none() {
            *b = Some(RwSignal::new(false));
        }
        b.unwrap()
    })
}

pub fn status_sig() -> RwSignal<String> {
    STATUS.with(|c| {
        let mut b = c.borrow_mut();
        if b.is_none() {
            *b = Some(RwSignal::new(String::new()));
        }
        b.unwrap()
    })
}

pub fn toggle_open() {
    let o = open_sig();
    o.update(|v| *v = !*v);
}

pub fn close_panel() {
    open_sig().set(false);
}

/// Esc 关闭：面板开着就关掉并返回 true（给 `Store::close_sheet` 的分层关闭用）。
pub fn close_panel_if_open() -> bool {
    let o = open_sig();
    if o.get_untracked() {
        o.set(false);
        true
    } else {
        false
    }
}

fn toast(msg: &str) {
    if let Some(s) = crate::state::try_store() {
        s.toast(msg.to_string());
    }
}

fn origin() -> String {
    web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default()
}

fn web_audio_available() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("AudioContext"))
        .map(|v| !v.is_undefined() && !v.is_null())
        .unwrap_or(false)
}

/// 更新配置 → 写 localStorage → 应用到引擎。
pub fn commit(cfg: FxConfig) {
    let cfg = cfg.normalized();
    cfg_sig().set(cfg.clone());
    save_config(&cfg);
    apply(&cfg);
}

pub fn update_cfg(f: impl FnOnce(&mut FxConfig)) {
    let sig = cfg_sig();
    let mut cfg = sig.get_untracked();
    f(&mut cfg);
    commit(cfg);
}

// ───────────────────────── 对外入口（player.rs 调用） ─────────────────────────

/// 页面启动时：若上次开着音效，懒建引擎并接上当前 `<audio>`。
/// 创建出的 AudioContext 在首次用户手势前可能处于 suspended，播放/点击时 `resume_if_enabled` 会恢复。
pub fn init_from_prefs() {
    let sig = cfg_sig();
    let cfg = sig.get_untracked();
    if !cfg.enabled {
        return;
    }
    if !web_audio_available() {
        let mut c = cfg;
        c.enabled = false;
        sig.set(c.clone());
        save_config(&c);
        return;
    }
    if any_cross_origin_audio() {
        auto_bypass_cross_origin();
        return;
    }
    apply(&cfg);
}

/// 把某个 `<audio>` 接进效果图（引擎尚未建立时什么都不做，保持原生直通）。
/// 同一个元素只会 `createMediaElementSource` 一次；跨域 src 的元素拒绝接入（避免被静音）。
pub fn attach_element(a: &HtmlAudioElement) {
    let src = a.current_src();
    if !src.trim().is_empty() && !is_same_origin_src(&src, &origin()) {
        return;
    }
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow_mut().as_mut() {
            eng.attach(a);
        }
    });
}

/// 元素被丢弃（重建回退）时摘掉它的源节点引用。
pub fn forget_element(a: &HtmlAudioElement) {
    let j: JsValue = a.clone().into();
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow_mut().as_mut() {
            if let Some(pos) = eng.sources.iter().position(|s| js_sys::Object::is(&s.el, &j)) {
                let entry = eng.sources.remove(pos);
                let _ = entry.node.disconnect();
            }
        }
    });
}

/// 当前出声元素换人（预取交接）或换源后调用：校验同源、接入新元素、恢复上下文、重启静音检测。
pub fn on_track_loaded(src: &str) {
    let cfg = cfg_sig().get_untracked();
    if !cfg.enabled {
        return;
    }
    if !src.trim().is_empty() && !is_same_origin_src(src, &origin()) {
        auto_bypass_cross_origin();
        return;
    }
    attach_all_audio();
    resume_ctx();
    spawn_silence_watch();
}

/// 播放开始时调用：若音效开着，恢复被浏览器策略挂起的 AudioContext。
pub fn resume_if_enabled() {
    let cfg = cfg_sig().get_untracked();
    if !cfg.enabled {
        return;
    }
    if let Some(a) = crate::player::audio() {
        attach_element(&a);
    }
    resume_ctx();
    spawn_silence_watch();
}

fn any_cross_origin_audio() -> bool {
    let o = origin();
    let Ok(list) = crate::util::doc().query_selector_all("audio") else {
        return false;
    };
    for i in 0..list.length() {
        if let Some(node) = list.item(i) {
            if let Ok(a) = node.dyn_into::<HtmlAudioElement>() {
                let src = a.current_src();
                if !src.trim().is_empty() && !is_same_origin_src(&src, &o) {
                    return true;
                }
            }
        }
    }
    false
}

fn attach_all_audio() {
    let o = origin();
    let Ok(list) = crate::util::doc().query_selector_all("audio") else {
        return;
    };
    for i in 0..list.length() {
        if let Some(node) = list.item(i) {
            if let Ok(a) = node.dyn_into::<HtmlAudioElement>() {
                let src = a.current_src();
                if !src.trim().is_empty() && !is_same_origin_src(&src, &o) {
                    continue;
                }
                attach_element(&a);
            }
        }
    }
}

fn auto_bypass_cross_origin() {
    let sig = cfg_sig();
    let mut cfg = sig.get_untracked();
    if !cfg.enabled {
        return;
    }
    cfg.enabled = false;
    sig.set(cfg.clone());
    save_config(&cfg);
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow_mut().as_mut() {
            eng.set_bypass();
        }
    });
    status_sig().set("检测到跨域音源，已自动关闭音效并回退直通（避免被浏览器静音）。".into());
    toast("跨域音源：已自动关闭音效保持有声");
}

/// 打开 / 关闭总开关。打开前做能力检测与同源检测；任何一步失败都保持直通并给出提示。
pub fn set_enabled(on: bool) {
    status_sig().set(String::new());
    let sig = cfg_sig();
    let mut cfg = sig.get_untracked();
    if on {
        if !web_audio_available() {
            status_sig().set("当前浏览器不支持 Web Audio，音效保持直通。".into());
            return;
        }
        if let Some(a) = crate::player::audio() {
            let src = a.current_src();
            if !src.trim().is_empty() && !is_same_origin_src(&src, &origin()) {
                status_sig().set("当前音频来自跨域地址，启用音效会被浏览器静音，已保持直通。".into());
                return;
            }
        }
        if ensure_engine().is_err() {
            status_sig().set("音效引擎初始化失败，已保持直通。".into());
            return;
        }
    }
    cfg.enabled = on;
    commit(cfg);
    let now_on = sig.get_untracked().enabled;
    if on && now_on {
        attach_all_audio();
        resume_ctx();
        spawn_silence_watch();
    }
}

fn ensure_engine() -> Result<(), JsValue> {
    let has = ENGINE.with(|e| e.borrow().is_some());
    if has {
        return Ok(());
    }
    let eng = build_engine()?;
    ENGINE.with(|e| *e.borrow_mut() = Some(eng));
    Ok(())
}

fn resume_ctx() {
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow().as_ref() {
            if eng.ctx.state() != AudioContextState::Running {
                let _ = eng.ctx.resume();
            }
        }
    });
}

fn apply(cfg: &FxConfig) {
    if !cfg.enabled {
        ENGINE.with(|e| {
            if let Some(eng) = e.borrow_mut().as_mut() {
                eng.set_bypass();
            }
        });
        return;
    }
    if ensure_engine().is_err() {
        let sig = cfg_sig();
        let mut c = cfg.clone();
        c.enabled = false;
        sig.set(c.clone());
        save_config(&c);
        status_sig().set("音效引擎初始化失败，已保持直通。".into());
        return;
    }
    attach_all_audio();
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow_mut().as_mut() {
            eng.apply(cfg);
        }
    });
    resume_ctx();
}

/// 接入后静音看门狗：连续约 2.1 秒「在播 + 上下文运行 + 波形峰值≈0」→ 判为 CORS 静音/无输出，
/// 自动关闭音效、回退直通、重建 `<audio>` 元素（摆脱已被污染的媒体源节点）并提示。
fn spawn_silence_watch() {
    let gen = SILENCE_GEN.with(|g| {
        let n = g.get().wrapping_add(1);
        g.set(n);
        n
    });
    leptos::task::spawn_local(async move {
        let mut played_ms: u32 = 0;
        let mut last_t = f64::NAN;
        let mut buf = [0f32; 512];
        for _ in 0..15 {
            gloo_timers::future::TimeoutFuture::new(300).await;
            if SILENCE_GEN.with(|g| g.get()) != gen {
                return;
            }
            let probe: Option<(AnalyserNode, bool)> = ENGINE.with(|e| {
                let b = e.borrow();
                b.as_ref().map(|eng| {
                    (
                        eng.analyser.clone(),
                        eng.routed && eng.ctx.state() == AudioContextState::Running,
                    )
                })
            });
            let Some((analyser, ok)) = probe else {
                return;
            };
            if !ok {
                // 上下文还没跑起来（等用户手势）：不累计，也不退出太早
                continue;
            }
            let Some(a) = crate::player::audio() else {
                return;
            };
            if a.paused() {
                last_t = f64::NAN;
                continue;
            }
            let ct = a.current_time();
            if !ct.is_finite() {
                continue;
            }
            if !last_t.is_nan() && ct > last_t + 0.02 {
                played_ms += 300;
            }
            last_t = ct;
            analyser.get_float_time_domain_data(&mut buf);
            let pk = peak_of(&buf);
            if pk > 1e-4 {
                // 有输出，音效链工作正常
                return;
            }
            if played_ms >= 2100 {
                silence_fallback();
                return;
            }
        }
    });
}

fn silence_fallback() {
    let sig = cfg_sig();
    let mut cfg = sig.get_untracked();
    if !cfg.enabled {
        return;
    }
    cfg.enabled = false;
    sig.set(cfg.clone());
    save_config(&cfg);
    ENGINE.with(|e| {
        if let Some(eng) = e.borrow_mut().as_mut() {
            eng.set_bypass();
        }
    });
    status_sig().set("检测到音效链没有输出（可能被浏览器判定为跨域静音），已自动回退直通。".into());
    crate::player::rebuild_audio_element();
    toast("音效已自动关闭：检测到无输出，已回退直通");
}

// ───────────────────────── Web Audio 引擎 ─────────────────────────

struct SourceEntry {
    el: JsValue,
    node: MediaElementAudioSourceNode,
}

#[allow(dead_code)] // 节点字段用于持有音频图引用，避免被 GC / 提前断开
struct Engine {
    ctx: AudioContext,
    sources: Vec<SourceEntry>,
    input: GainNode,
    preamp: GainNode,
    eq: Vec<BiquadFilterNode>,
    bass: BiquadFilterNode,
    dry: GainNode,
    wet: GainNode,
    convolver: ConvolverNode,
    reverb_on: bool,
    mix: GainNode,
    // 声场宽度（M/S 矩阵）
    w_split: ChannelSplitterNode,
    w_mid: GainNode,
    w_side_a: GainNode,
    w_r_inv: GainNode,
    w_side_l: GainNode,
    w_side_r: GainNode,
    w_inv_s: GainNode,
    w_out_l: GainNode,
    w_out_r: GainNode,
    w_merge: ChannelMergerNode,
    // 空间 / 全景声
    s_dry: GainNode,
    panner: PannerNode,
    s_wet: GainNode,
    panner_on: bool,
    lfo: OscillatorNode,
    lfo_depth: GainNode,
    pan: StereoPannerNode,
    pan_lfo: OscillatorNode,
    pan_depth: GainNode,
    master: GainNode,
    analyser: AnalyserNode,
    /// true = 音频正在走效果链；false = 输入直接接 destination（直通）
    routed: bool,
}

fn connect(a: &AudioNode, b: &AudioNode) -> Result<(), JsValue> {
    a.connect_with_audio_node(b).map(|_| ())
}

fn connect_out(a: &AudioNode, b: &AudioNode, out: u32) -> Result<(), JsValue> {
    a.connect_with_audio_node_and_output(b, out).map(|_| ())
}

/// 连到目标节点的指定输入端口（ChannelMergerNode 的左右声道要用 input 0/1）。
fn connect_in(a: &AudioNode, b: &AudioNode, input: u32) -> Result<(), JsValue> {
    a.connect_with_audio_node_and_output_and_input(b, 0, input).map(|_| ())
}

fn connect_param(a: &AudioNode, p: &AudioParam) -> Result<(), JsValue> {
    a.connect_with_audio_param(p)
}

fn build_engine() -> Result<Engine, JsValue> {
    let ctx = AudioContext::new()?;
    let input = ctx.create_gain()?;
    let preamp = ctx.create_gain()?;

    // 10 段均衡器：首尾搁架、中间峰值
    let mut eq: Vec<BiquadFilterNode> = Vec::with_capacity(EQ_BANDS);
    for i in 0..EQ_BANDS {
        let f = ctx.create_biquad_filter()?;
        f.set_type(match i {
            0 => BiquadFilterType::Lowshelf,
            n if n == EQ_BANDS - 1 => BiquadFilterType::Highshelf,
            _ => BiquadFilterType::Peaking,
        });
        f.frequency().set_value(EQ_FREQS[i]);
        if i > 0 && i < EQ_BANDS - 1 {
            f.q().set_value(1.1);
        }
        f.gain().set_value(0.0);
        eq.push(f);
    }

    // 低音增强（低搁架 90Hz）
    let bass = ctx.create_biquad_filter()?;
    bass.set_type(BiquadFilterType::Lowshelf);
    bass.frequency().set_value(90.0);
    bass.gain().set_value(0.0);

    // 混响：程序生成脉冲响应
    let dry = ctx.create_gain()?;
    dry.gain().set_value(1.0);
    let wet = ctx.create_gain()?;
    wet.gain().set_value(0.0);
    let convolver = ctx.create_convolver()?;
    convolver.set_normalize(true);
    let sr = ctx.sample_rate();
    let (ir_l, ir_r) = make_ir_samples(sr, 2.2, 0x9E37_79B9);
    let ir_buf: AudioBuffer = ctx.create_buffer(2, ir_l.len() as u32, sr)?;
    ir_buf.copy_to_channel_with_f32_array_and_start_in_channel(&js_sys::Float32Array::from(ir_l.as_slice()), 0, 0)?;
    ir_buf.copy_to_channel_with_f32_array_and_start_in_channel(&js_sys::Float32Array::from(ir_r.as_slice()), 1, 0)?;
    convolver.set_buffer(Some(&ir_buf));

    let mix = ctx.create_gain()?;

    // 声场宽度：M/S 矩阵。M = 0.5(L+R)，S = 0.5(L-R)；L' = M + w·S，R' = M − w·S。
    // w=1 时数学上恒等（原样通过）；w=0 合并为单声道；w=2 加宽。
    let w_split = ctx.create_channel_splitter_with_number_of_outputs(2)?;
    let w_mid = ctx.create_gain()?;
    w_mid.gain().set_value(0.5);
    let w_side_a = ctx.create_gain()?;
    w_side_a.gain().set_value(0.5);
    let w_r_inv = ctx.create_gain()?;
    w_r_inv.gain().set_value(-1.0);
    let w_inv_s = ctx.create_gain()?;
    w_inv_s.gain().set_value(-1.0);
    let w_side_l = ctx.create_gain()?;
    w_side_l.gain().set_value(1.0);
    let w_side_r = ctx.create_gain()?;
    w_side_r.gain().set_value(1.0);
    let w_out_l = ctx.create_gain()?;
    let w_out_r = ctx.create_gain()?;
    let w_merge = ctx.create_channel_merger_with_number_of_inputs(2)?;

    // 空间 / 全景声：并行「干声 + PannerNode 空间支路」；Panner 位置由慢速 LFO 驱动绕前场左右移动。
    let s_dry = ctx.create_gain()?;
    s_dry.gain().set_value(1.0);
    let panner = ctx.create_panner()?;
    panner.set_panning_model(PanningModelType::Equalpower);
    panner.set_distance_model(DistanceModelType::Inverse);
    panner.set_ref_distance(2.0);
    panner.set_rolloff_factor(0.4);
    panner.set_position(0.0, 0.0, -1.5);
    let s_wet = ctx.create_gain()?;
    s_wet.gain().set_value(0.0);
    let lfo = ctx.create_oscillator()?;
    lfo.set_type(OscillatorType::Sine);
    lfo.frequency().set_value(0.11);
    let lfo_depth = ctx.create_gain()?;
    lfo_depth.gain().set_value(0.0);
    connect(&lfo, &lfo_depth)?;
    connect_param(&lfo_depth, &panner.position_x())?;

    // 主输出上的 StereoPannerNode：由另一路慢速 LFO 做轻微自动声像（环绕强度=0 时 pan 恒为 0，恒等直通）
    let pan = ctx.create_stereo_panner()?;
    pan.pan().set_value(0.0);
    let pan_lfo = ctx.create_oscillator()?;
    pan_lfo.set_type(OscillatorType::Sine);
    pan_lfo.frequency().set_value(0.07);
    let pan_depth = ctx.create_gain()?;
    pan_depth.gain().set_value(0.0);
    connect(&pan_lfo, &pan_depth)?;
    connect_param(&pan_depth, &pan.pan())?;

    let master = ctx.create_gain()?;
    let analyser = ctx.create_analyser()?;
    analyser.set_fft_size(512);

    // ── 连线 ──
    connect(&preamp, &eq[0])?;
    for i in 0..EQ_BANDS - 1 {
        connect(&eq[i], &eq[i + 1])?;
    }
    connect(&eq[EQ_BANDS - 1], &bass)?;
    // 混响干湿并联
    connect(&bass, &dry)?;
    connect(&dry, &mix)?;
    connect(&bass, &convolver)?;
    connect(&convolver, &wet)?;
    connect(&wet, &mix)?;
    // 宽度矩阵
    connect(&mix, &w_split)?;
    connect_out(&w_split, &w_mid, 0)?;
    connect_out(&w_split, &w_mid, 1)?;
    connect_out(&w_split, &w_side_a, 0)?;
    connect_out(&w_split, &w_r_inv, 1)?;
    connect(&w_r_inv, &w_side_a)?;
    connect(&w_side_a, &w_side_l)?;
    connect(&w_side_l, &w_out_l)?;
    connect(&w_mid, &w_out_l)?;
    connect(&w_side_a, &w_inv_s)?;
    connect(&w_inv_s, &w_side_r)?;
    connect(&w_side_r, &w_out_r)?;
    connect(&w_mid, &w_out_r)?;
    connect_in(&w_out_l, &w_merge, 0)?;
    connect_in(&w_out_r, &w_merge, 1)?;
    // 空间支路（panner 先不接，surround > 0 时再接上省 CPU）
    connect(&w_merge, &s_dry)?;
    connect(&s_dry, &master)?;
    connect(&panner, &s_wet)?;
    connect(&s_wet, &master)?;
    // 总线
    connect(&master, &pan)?;
    connect(&pan, &analyser)?;
    connect(&analyser, &ctx.destination())?;

    let _ = lfo.start();
    let _ = pan_lfo.start();

    let mut eng = Engine {
        ctx,
        sources: Vec::new(),
        input,
        preamp,
        eq,
        bass,
        dry,
        wet,
        convolver,
        reverb_on: true,
        mix,
        w_split,
        w_mid,
        w_side_a,
        w_r_inv,
        w_side_l,
        w_side_r,
        w_inv_s,
        w_out_l,
        w_out_r,
        w_merge,
        s_dry,
        panner,
        s_wet,
        panner_on: false,
        lfo,
        lfo_depth,
        pan,
        pan_lfo,
        pan_depth,
        master,
        analyser,
        routed: false,
    };
    eng.set_bypass();
    Ok(eng)
}

impl Engine {
    fn attach(&mut self, a: &HtmlAudioElement) {
        let j: JsValue = a.clone().into();
        if self.sources.iter().any(|s| js_sys::Object::is(&s.el, &j)) {
            return;
        }
        if let Ok(node) = self.ctx.create_media_element_source(a) {
            let _ = connect(&node, &self.input);
            self.sources.push(SourceEntry { el: j, node });
        }
    }

    /// 直通：输入源直接接 destination，效果链断开、无人拉取（零 DSP 开销）。
    fn set_bypass(&mut self) {
        let _ = self.input.disconnect();
        let _ = connect(&self.input, &self.ctx.destination());
        self.routed = false;
    }

    /// 走效果链：输入接到 preamp（效果链尾端始终连着 destination）。
    fn set_routed(&mut self) {
        let _ = self.input.disconnect();
        let _ = connect(&self.input, &self.preamp);
        self.routed = true;
    }

    fn apply(&mut self, cfg: &FxConfig) {
        if !self.routed {
            self.set_routed();
        }
        // 均衡器
        for (i, node) in self.eq.iter().enumerate() {
            node.frequency().set_value(EQ_FREQS[i]);
            node.gain().set_value(cfg.eq[i]);
        }
        // 低音增强 0..100 → 0..12 dB
        self.bass.gain().set_value(cfg.bass / 100.0 * 12.0);
        // 混响干湿
        let wet = (cfg.reverb / 100.0).clamp(0.0, 1.0);
        self.wet.gain().set_value(wet);
        self.dry.gain().set_value(1.0 - wet * 0.5);
        if wet > 0.001 {
            if !self.reverb_on {
                let _ = connect(&self.bass, &self.convolver);
                self.reverb_on = true;
            }
        } else if self.reverb_on {
            // 湿量为 0 时摘掉卷积支路，省掉卷积运算
            let _ = self.bass.disconnect_with_audio_node(&self.convolver);
            self.reverb_on = false;
        }
        // 声场宽度 0..200% → side 增益 0..2
        let w = (cfg.width / 100.0).clamp(0.0, 2.0);
        self.w_side_l.gain().set_value(w);
        self.w_side_r.gain().set_value(w);
        // 环绕强度 0..100 → 0..1
        let s = (cfg.surround / 100.0).clamp(0.0, 1.0);
        self.s_wet.gain().set_value(s * 0.9);
        self.s_dry.gain().set_value(1.0 - s * 0.25);
        if s > 0.001 {
            if !self.panner_on {
                let _ = connect(&self.w_merge, &self.panner);
                self.panner_on = true;
            }
            self.panner.set_panning_model(if cfg.hrtf {
                PanningModelType::Hrtf
            } else {
                PanningModelType::Equalpower
            });
            self.lfo_depth.gain().set_value(0.8 + s * 1.6);
            self.pan_depth.gain().set_value(s * 0.45);
        } else {
            if self.panner_on {
                let _ = self.w_merge.disconnect_with_audio_node(&self.panner);
                self.panner_on = false;
            }
            self.lfo_depth.gain().set_value(0.0);
            self.pan_depth.gain().set_value(0.0);
        }
        // 预放大：增益推得高时略降，降低削波概率
        let max_boost = cfg
            .eq
            .iter()
            .cloned()
            .fold(0.0f32, f32::max)
            .max(cfg.bass / 100.0 * 12.0)
            .max(0.0);
        self.preamp.gain().set_value((1.0 - max_boost / 12.0 * 0.25).clamp(0.7, 1.0));
    }
}

// ───────────────────────── 音效面板（全站唯一实例，挂在 App 外壳） ─────────────────────────

#[allow(clippy::too_many_arguments)]
fn fx_slider(
    label: &'static str,
    hint: &'static str,
    unit: &'static str,
    min: f32,
    max: f32,
    step: f32,
    cfg: RwSignal<FxConfig>,
    status: RwSignal<String>,
    get: fn(&FxConfig) -> f32,
    set: fn(&mut FxConfig, f32),
) -> impl IntoView {
    let min_s = format!("{min}");
    let max_s = format!("{max}");
    let step_s = format!("{step}");
    let fill = move || {
        let v = get(&cfg.get());
        let p = ((v - min) / (max - min)).clamp(0.0, 1.0);
        format!("--fill:{p:.4}")
    };
    view! {
        <label class="afx-row">
            <span class="afx-row-l">
                <span class="afx-row-t">{label}</span>
                <span class="afx-row-h">{hint}</span>
            </span>
            <input
                class="range afx-range"
                type="range"
                min=min_s
                max=max_s
                step=step_s
                aria-label=label
                prop:value=move || format!("{:.0}", get(&cfg.get()))
                style=fill
                on:input=move |ev| {
                    let v = event_target_value(&ev).parse::<f32>().unwrap_or(0.0);
                    status.set(String::new());
                    update_cfg(|c| set(c, v));
                }
            />
            <span class="afx-row-v">{move || format!("{:.0}{}", get(&cfg.get()), unit)}</span>
        </label>
    }
}

/// 均衡器增益显示：整数不带小数，半格显示一位小数。
fn fmt_db(g: f32) -> String {
    if (g.fract()).abs() < 0.01 {
        format!("{:+.0}", g)
    } else {
        format!("{:+.1}", g)
    }
}

/// 音效面板正文（不含遮罩 / 对话框外壳）：全屏浮层与右侧检查器共用。
///
/// `embedded = true` 时关闭按钮收回检查器音效页，不去切换全屏浮层开关。
#[component]
pub fn FxPanelBody(#[prop(optional)] embedded: bool) -> impl IntoView {
    let cfg = cfg_sig();
    let status = status_sig();
    let close = move |_: web_sys::MouseEvent| {
        if embedded {
            crate::components::inspector::close_fx_inspector();
        } else {
            open_sig().set(false);
        }
    };

    view! {
        <div class="afx-content" class:afx-embed=embedded>
                    <div class="afx-head">
                        <div class="afx-title-wrap">
                            <span class="afx-title">"音效与均衡器"</span>
                            <span class="afx-sub">
                                {move || if cfg.get().enabled {
                                    format!("音效已开启 · {}", cfg.get().preset_label())
                                } else {
                                    "直通模式（不经过任何处理）".to_string()
                                }}
                            </span>
                        </div>
                        <button
                            type="button"
                            class="afx-switch"
                            class:on=move || cfg.get().enabled
                            role="switch"
                            aria-label="启用音效"
                            aria-checked=move || if cfg.get().enabled { "true" } else { "false" }
                            on:click=move |_| set_enabled(!cfg.get_untracked().enabled)
                        >
                            <span class="afx-switch-knob"></span>
                        </button>
                        <button
                            type="button"
                            class="afx-close"
                            title="关闭"
                            aria-label="关闭音效面板"
                            on:click=close
                        >
                            <crate::components::icons::Icon name="i-close" />
                        </button>
                    </div>

                    <Show when=move || !status.get().is_empty() fallback=|| ()>
                        <div class="afx-status" role="status">{move || status.get()}</div>
                    </Show>

                    <div class="afx-sec">
                        <div class="afx-sec-h">
                            <span>"均衡器预设"</span>
                            <span class="afx-sec-note">{move || cfg.get().preset_label()}</span>
                        </div>
                        <div class="afx-presets" role="group" aria-label="均衡器预设">
                            {PRESETS
                                .iter()
                                .map(|p| {
                                    let id = p.id;
                                    view! {
                                        <button
                                            type="button"
                                            class="afx-preset"
                                            class:on=move || cfg.get().preset == id
                                            aria-pressed=move || if cfg.get().preset == id { "true" } else { "false" }
                                            on:click=move |_| {
                                                status.set(String::new());
                                                update_cfg(|c| {
                                                    c.apply_preset(id);
                                                });
                                            }
                                        >
                                            {p.label}
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </div>

                    <div class="afx-sec">
                        <div class="afx-sec-h">
                            <span>"均衡器 · 10 段"</span>
                            <span class="afx-sec-note">"-12 ~ +12 dB"</span>
                        </div>
                        <div class="afx-eq" role="group" aria-label="10 段均衡器">
                            {(0..EQ_BANDS)
                                .map(|i| {
                                    view! {
                                        <label class="afx-band" title=format!("{} Hz", EQ_LABELS[i])>
                                            <span class="afx-band-val">
                                                {move || fmt_db(cfg.get().eq[i])}
                                            </span>
                                            <input
                                                class="afx-band-slider"
                                                type="range"
                                                min="-12"
                                                max="12"
                                                step="0.5"
                                                aria-label=format!("{} Hz 增益", EQ_LABELS[i])
                                                prop:value=move || format!("{:.1}", cfg.get().eq[i])
                                                on:input=move |ev| {
                                                    let v = event_target_value(&ev).parse::<f32>().unwrap_or(0.0);
                                                    status.set(String::new());
                                                    update_cfg(|c| {
                                                        c.eq[i] = v;
                                                        c.preset = "custom".into();
                                                    });
                                                }
                                            />
                                            <span class="afx-band-lbl">{EQ_LABELS[i]}</span>
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </div>

                    <div class="afx-sec">
                        <div class="afx-sec-h">
                            <span>"增强与空间"</span>
                        </div>
                        {fx_slider(
                            "低音增强",
                            "低搁架 90Hz",
                            "%",
                            0.0,
                            100.0,
                            1.0,
                            cfg,
                            status,
                            |c| c.bass,
                            |c, v| c.bass = v,
                        )}
                        {fx_slider(
                            "混响",
                            "干湿比（程序生成脉冲响应）",
                            "%",
                            0.0,
                            100.0,
                            1.0,
                            cfg,
                            status,
                            |c| c.reverb,
                            |c, v| c.reverb = v,
                        )}
                        {fx_slider(
                            "声场宽度",
                            "100% 原样 · 0% 单声道 · 200% 加宽",
                            "%",
                            0.0,
                            200.0,
                            1.0,
                            cfg,
                            status,
                            |c| c.width,
                            |c, v| c.width = v,
                        )}
                        {fx_slider(
                            "环绕强度",
                            "PannerNode 环绕声 + 自动声像",
                            "%",
                            0.0,
                            100.0,
                            1.0,
                            cfg,
                            status,
                            |c| c.surround,
                            |c, v| c.surround = v,
                        )}
                        <label class="afx-check">
                            <input
                                type="checkbox"
                                prop:checked=move || cfg.get().hrtf
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    status.set(String::new());
                                    update_cfg(|c| {
                                        c.hrtf = v;
                                        // 勾选 HRTF 但环绕强度还是 0 时，给一个默认强度，否则听不出变化
                                        if v && c.surround < 1.0 {
                                            c.surround = 35.0;
                                        }
                                    });
                                }
                            />
                            <span>"HRTF 头相关传输函数（耳机 3D 环绕）"</span>
                        </label>
                    </div>

                    <div class="afx-foot">
                        <button
                            type="button"
                            class="btn ghost small afx-reset"
                            on:click=move |_| {
                                status.set(String::new());
                                update_cfg(|c| {
                                    let enabled = c.enabled;
                                    let hrtf = c.hrtf;
                                    let mut d = FxConfig::default();
                                    d.enabled = enabled;
                                    d.hrtf = hrtf;
                                    *c = d;
                                });
                            }
                        >
                            "重置音效"
                        </button>
                        <span class="afx-note">"关闭开关即直通；设置自动保存，切歌保持。"</span>
                    </div>
        </div>
    }
}

#[component]
pub fn FxPanel() -> impl IntoView {
    let open = open_sig();
    let close = move |_| open.set(false);

    view! {
        <Show when=move || open.get() fallback=|| ()>
            <div class="afx-layer">
                <div class="afx-mask" on:click=close></div>
                <section class="afx-panel" role="dialog" aria-label="音效与均衡器">
                    <FxPanelBody />
                </section>
            </div>
        </Show>
    }
}

// ───────────────────────── 单测（纯函数） ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_bypass_and_flat() {
        let c = FxConfig::default();
        assert!(!c.enabled);
        assert_eq!(c.preset, "default");
        assert_eq!(c.eq, [0.0; EQ_BANDS]);
        assert_eq!(c.bass, 0.0);
        assert_eq!(c.reverb, 0.0);
        assert_eq!(c.width, 100.0);
        assert_eq!(c.surround, 0.0);
        assert!(!c.hrtf);
    }

    #[test]
    fn presets_cover_required_names_and_are_in_range() {
        let labels: Vec<&str> = PRESETS.iter().map(|p| p.label).collect();
        for want in ["默认", "流行", "摇滚", "古典", "人声", "重低音"] {
            assert!(labels.contains(&want), "缺少预设 {want}");
        }
        assert_eq!(PRESETS.len(), 6);
        for p in PRESETS.iter() {
            for g in p.gains {
                assert!((EQ_MIN..=EQ_MAX).contains(&g), "预设 {} 增益越界 {g}", p.id);
            }
            assert!((0.0..=100.0).contains(&p.bass));
            assert!((0.0..=100.0).contains(&p.reverb));
        }
        // 预设之间要有区分度：不能全部都是 0
        assert!(PRESETS.iter().filter(|p| p.id != "default").all(|p| p.gains.iter().any(|g| g.abs() > 0.0)));
    }

    #[test]
    fn apply_preset_sets_eq_bass_reverb_but_keeps_spatial() {
        let mut c = FxConfig::default();
        c.width = 160.0;
        c.surround = 40.0;
        c.hrtf = true;
        assert!(c.apply_preset("rock"));
        assert_eq!(c.preset, "rock");
        assert_eq!(c.eq, PRESETS[2].gains);
        assert_eq!(c.bass, 25.0);
        // 空间参数不被预设覆盖
        assert_eq!(c.width, 160.0);
        assert_eq!(c.surround, 40.0);
        assert!(c.hrtf);
        assert!(!c.apply_preset("nope"));
        assert_eq!(c.preset, "rock");
        assert_eq!(c.preset_label(), "摇滚");
        c.preset = "custom".into();
        assert_eq!(c.preset_label(), "自定义");
    }

    #[test]
    fn parse_config_handles_garbage_and_partial_json() {
        assert_eq!(parse_config("not json"), FxConfig::default());
        assert_eq!(parse_config(""), FxConfig::default());
        // 缺字段用默认值补齐
        let c = parse_config(r#"{"enabled":true,"preset":"vocal"}"#);
        assert!(c.enabled);
        assert_eq!(c.preset, "vocal");
        assert_eq!(c.eq, [0.0; EQ_BANDS]);
        assert_eq!(c.width, 100.0);
    }

    #[test]
    fn parse_config_clamps_out_of_range_values() {
        let txt = r#"{
            "enabled": true,
            "preset": "mystery",
            "eq": [-99, 99, 3, 0, 0, 0, 0, 0, 0, 12.5],
            "bass": 500,
            "reverb": -10,
            "width": 999,
            "surround": -5,
            "hrtf": true
        }"#;
        let c = parse_config(txt);
        assert!(c.enabled);
        assert_eq!(c.preset, "custom");
        assert_eq!(c.eq[0], EQ_MIN);
        assert_eq!(c.eq[1], EQ_MAX);
        assert_eq!(c.eq[2], 3.0);
        assert_eq!(c.eq[9], EQ_MAX);
        assert_eq!(c.bass, 100.0);
        assert_eq!(c.reverb, 0.0);
        assert_eq!(c.width, 200.0);
        assert_eq!(c.surround, 0.0);
        assert!(c.hrtf);
    }

    #[test]
    fn serialize_parse_roundtrip() {
        let mut c = FxConfig::default();
        c.enabled = true;
        c.apply_preset("classical");
        c.width = 140.0;
        c.surround = 30.0;
        c.hrtf = true;
        let txt = serialize_config(&c);
        let back = parse_config(&txt);
        assert_eq!(back, c);
    }

    #[test]
    fn same_origin_check() {
        let origin = "https://music.example.com";
        // 同源与站内代理都安全
        assert!(is_same_origin_src("/api/stream/abc", origin));
        assert!(is_same_origin_src("/api/online/preview?source=x&id=1", origin));
        assert!(is_same_origin_src("blob:https://music.example.com/1234", origin));
        assert!(is_same_origin_src("https://music.example.com/api/stream/a", origin));
        assert!(is_same_origin_src("HTTPS://MUSIC.EXAMPLE.COM:443/x", origin));
        assert!(is_same_origin_src("//music.example.com/x", origin));
        assert!(is_same_origin_src("", origin));
        // 跨域不安全
        assert!(!is_same_origin_src("https://cdn.other.com/song.mp3", origin));
        assert!(!is_same_origin_src("http://music.example.com/song.mp3", origin));
        assert!(!is_same_origin_src("//cdn.other.com/song.mp3", origin));
        assert!(!is_same_origin_src("https://music.example.com:8443/song.mp3", origin));
        assert!(!is_same_origin_src("ftp://music.example.com/a.mp3", origin));
        // http 默认端口归一
        assert!(is_same_origin_src("http://a.test:80/x", "http://a.test"));
        assert!(!is_same_origin_src("https://a.test/x", "http://a.test"));
    }

    #[test]
    fn ir_generation_is_deterministic_decaying_and_bounded() {
        let (l1, r1) = make_ir_samples(48000.0, 1.0, 42);
        let (l2, r2) = make_ir_samples(48000.0, 1.0, 42);
        assert_eq!(l1, l2);
        assert_eq!(r1, r2);
        assert_eq!(l1.len(), 48000);
        assert_eq!(r1.len(), 48000);
        assert!(l1.iter().all(|v| v.is_finite()) && r1.iter().all(|v| v.is_finite()));
        let peak = l1.iter().chain(r1.iter()).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.9).abs() < 1e-3, "峰值应归一到 0.9，实际 {peak}");
        // 能量应随时间衰减：后 10% 的 RMS 远小于前 10%
        let n = l1.len();
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        let head = rms(&l1[..n / 10]);
        let tail = rms(&l1[n * 9 / 10..]);
        assert!(tail < head * 0.2, "尾音应明显衰减：head={head} tail={tail}");
        // 左右声道去相关（不是同一份噪声）
        assert!(l1 != r1);
    }

    #[test]
    fn peak_of_works() {
        assert_eq!(peak_of(&[]), 0.0);
        assert_eq!(peak_of(&[0.0, -0.5, 0.25]), 0.5);
    }
}
