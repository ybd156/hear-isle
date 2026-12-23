//! LRC 解析 + 滚动高亮。支持 `[mm:ss.xx]` / `[mm:ss:xx]` / 一行多时间标签。

use leptos::prelude::*;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;
use wasm_bindgen::JsCast;

use crate::api;
use crate::state::Store;

/// 偏移量存这里；单位是**播放秒（wall-clock of playback）**，**正值 = 歌词提前**
/// （现场常见「歌词慢半拍」用它救）。无论自动缩放或手动倍率是多少，+0.5 都表示
/// 歌词相对音频提前 0.5 秒响起。
pub const OFFSET_KEY: &str = "ty_lyric_offset";
/// 按曲目保存的歌词偏移：JSON map `{ track_id: 秒 }`。
/// `ty_user_` 前缀让退出登录 / 换账号时 `clear_user_storage` 一并清掉。
pub const OFFSET_MAP_KEY: &str = "ty_user_lyric_offset_v1";
pub const OFFSET_CAP: usize = 500;
/// 手动选择的歌词：JSON map `{ track_id: raw_lrc }`。
pub const PICK_KEY: &str = "ty_user_lyric_pick_v1";
pub const PICK_CAP: usize = 100;
pub const OFFSET_STEP: f64 = 0.5;
/// 最多 ±10s：再大就不是「校准」而是对错歌词了。
pub const OFFSET_LIMIT: f64 = 10.0;
/// 手动歌词速度倍率（按曲目保存）：JSON map `{ track_id: 倍率 }`。
/// `ty_user_` 前缀让退出登录 / 换账号时 `clear_user_storage` 一并清掉。
pub const RATE_KEY: &str = "ty_user_lyric_rate_v1";
/// 全局歌词速度倍率（对全部歌曲生效，存 localStorage）。
pub const GLOBAL_RATE_KEY: &str = "ty_lyric_rate_global";
pub const RATE_CAP: usize = 500;
pub const RATE_DEFAULT: f64 = 1.0;
/// 倍率范围 0.5~2.0：再大就不是「校准快慢」而是另一首歌了。
pub const RATE_MIN: f64 = 0.5;
pub const RATE_MAX: f64 = 2.0;
pub const RATE_STEP: f64 = 0.01;
/// 双语歌词对齐容差：翻译行与主歌词行时间戳相差 ≤ 0.3s 视为同一句。
pub const TRANS_TOLERANCE: f64 = 0.3;
/// 自适应时间轴缩放的触发阈值：歌词末时间戳与歌曲时长偏差超过 8% 才缩放。
/// 低于此值视为正常尾奏留白，保持原时间轴（避免把正常歌曲越修越偏）。
pub const SCALE_TOLERANCE: f64 = 0.08;
/// 合理时长下限：太短的音频（提示音、试听片段）不参与缩放判断。
pub const SCALE_MIN_DURATION: f64 = 20.0;
/// 缩放系数上限：超出说明歌词根本不是这一版（错词），硬缩放只会更离谱。
pub const SCALE_LIMIT: f64 = 2.5;
/// 标题倍速标记与实测 `end/duration`（歌词轴/播放轴）的匹配容差（相对误差 ≤ 10% 才采信）。
pub const SPEED_MATCH_TOLERANCE: f64 = 0.10;
/// 歌词高亮相对播放头的提前量（秒）。
///
/// 早期高亮只靠 `<audio>` 的 `timeupdate`（约 4Hz），代码用硬编码 `+0.18s`
/// 补偿最多 ~250ms 的滞后；现在播放中由 `player` 的 rAF 循环逐帧用
/// `live_pos()`（真实 `currentTime`）驱动，再预支提前量会让歌词系统性偏早，
/// 所以归零。需要个别微调时用按曲目保存的用户偏移（正值 = 歌词提前）。
pub const LYRIC_LEAD_SECS: f64 = 0.0;

pub fn load_offset() -> f64 {
    crate::util::ls_get(OFFSET_KEY)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(-OFFSET_LIMIT, OFFSET_LIMIT)
}

// ------------------------------------------------------------ JSON map 纯函数
//
// 存储结构是 `{ 曲目 id: 值 }` 的 JSON 对象。serde_json 默认的 Map 是 BTreeMap
// （按键字典序），拿不到「插入顺序」，所以这里用自定义 Visitor 按原文顺序收集
// 键值对，并在写回时保持该顺序 —— 超容量时才能按「最早插入」淘汰。

/// 按原始 JSON 文本顺序保存的键值对列表。
struct OrderedPairs(Vec<(String, serde_json::Value)>);

impl<'de> Deserialize<'de> for OrderedPairs {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PairsVisitor;
        impl<'de> Visitor<'de> for PairsVisitor {
            type Value = OrderedPairs;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("一个 JSON 对象")
            }
            fn visit_map<A>(self, mut access: A) -> Result<OrderedPairs, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut pairs = Vec::new();
                while let Some((k, v)) = access.next_entry::<String, serde_json::Value>()? {
                    pairs.push((k, v));
                }
                Ok(OrderedPairs(pairs))
            }
        }
        d.deserialize_map(PairsVisitor)
    }
}

/// 解析 JSON 对象文本；非法 JSON、非对象、空串一律当作空 map（容错，不 panic）。
fn parse_object(src: &str) -> Vec<(String, serde_json::Value)> {
    serde_json::from_str::<OrderedPairs>(src)
        .map(|m| m.0)
        .unwrap_or_default()
}

/// 按原顺序序列化回 JSON 对象文本。
fn dump_object(pairs: &[(String, serde_json::Value)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()));
        out.push(':');
        out.push_str(&serde_json::to_string(v).unwrap_or_else(|_| "null".to_string()));
    }
    out.push('}');
    out
}

/// 写入 / 更新一个键：已有键先移除再追加到末尾（视为最近写入），
/// 超过 `cap` 时从头部丢弃最早写入的条目。空键不写入。
fn ordered_put(
    pairs: &mut Vec<(String, serde_json::Value)>,
    key: &str,
    val: serde_json::Value,
    cap: usize,
) {
    if key.is_empty() {
        return;
    }
    if cap == 0 {
        pairs.clear();
        return;
    }
    pairs.retain(|(k, _)| k != key);
    pairs.push((key.to_string(), val));
    if pairs.len() > cap {
        let drop_n = pairs.len() - cap;
        pairs.drain(0..drop_n);
    }
}

/// 从 `{ key: string }` 里取字符串；缺键 / 类型不符 / 非法 JSON 返回 `None`。
pub fn map_get_str(src: &str, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    parse_object(src)
        .into_iter()
        .rev()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_str().map(str::to_string))
}

/// 写入 `{ key: string }`，最多保留 `cap` 条（超限丢最早写入的）。
pub fn map_put_str_capped(src: &str, key: &str, val: &str, cap: usize) -> String {
    let mut pairs = parse_object(src);
    ordered_put(
        &mut pairs,
        key,
        serde_json::Value::String(val.to_string()),
        cap,
    );
    dump_object(&pairs)
}

/// 从 `{ key: number }` 里取数值；缺键 / 非数值 / 非法 JSON 返回 `None`。
pub fn map_get_f64(src: &str, key: &str) -> Option<f64> {
    if key.is_empty() {
        return None;
    }
    parse_object(src)
        .into_iter()
        .rev()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_f64())
        .filter(|v| v.is_finite())
}

/// 写入 `{ key: number }`，最多保留 `cap` 条（超限丢最早写入的）。
pub fn map_put_f64_capped(src: &str, key: &str, val: f64, cap: usize) -> String {
    let mut pairs = parse_object(src);
    if let Some(n) = serde_json::Number::from_f64(val) {
        ordered_put(&mut pairs, key, serde_json::Value::Number(n), cap);
    }
    dump_object(&pairs)
}

/// 从 `{ key: number }` 中删除指定键，保持其余键原有顺序（非法 JSON 视为空 map）。
pub fn map_remove_f64(src: &str, key: &str) -> String {
    if key.is_empty() {
        return src.to_string();
    }
    let mut pairs = parse_object(src);
    pairs.retain(|(k, _)| k != key);
    dump_object(&pairs)
}

/// 对 `{ key: number }` 里每个有限数值应用 `f`（非法/非数值条目丢弃），保持原有顺序。
/// 用于「全部」作用域的步进：每首歌已有的按曲目覆盖一起移动，而不是被当前曲目的值覆盖。
fn map_transform_f64(src: &str, f: impl Fn(f64) -> f64) -> String {
    let mut pairs = parse_object(src);
    let mut out: Vec<(String, serde_json::Value)> = Vec::with_capacity(pairs.len());
    for (k, v) in pairs.drain(..) {
        let Some(x) = v.as_f64().filter(|x| x.is_finite()) else {
            continue;
        };
        if let Some(n) = serde_json::Number::from_f64(f(x)) {
            out.push((k, serde_json::Value::Number(n)));
        }
    }
    dump_object(&out)
}

/// 偏移取值规则（纯函数便于单测）：按曲目存了有限值就用它 clamp，
/// 否则退回全局默认值（同样 clamp）。
fn offset_or_default(saved: Option<f64>, default: f64) -> f64 {
    let v = saved.filter(|v| v.is_finite()).unwrap_or(default);
    if v.is_finite() {
        v.clamp(-OFFSET_LIMIT, OFFSET_LIMIT)
    } else {
        0.0
    }
}

/// 某曲目的歌词偏移（秒）：优先用按曲目保存的值（clamp 到 ±OFFSET_LIMIT），
/// 没有记录则退回全局默认 `load_offset()`。
pub fn offset_for(id: &str) -> f64 {
    let saved = if id.trim().is_empty() {
        None
    } else {
        crate::util::ls_get(OFFSET_MAP_KEY).and_then(|raw| map_get_f64(&raw, id))
    };
    offset_or_default(saved, load_offset())
}

fn round_step(v: f64) -> f64 {
    (v / OFFSET_STEP).round() * OFFSET_STEP
}

/// 歌词偏移 / 速度的作用范围：
/// - `Track`：只改当前曲目的按曲目覆盖，不动全局默认；
/// - `All`：对全部歌曲施加同一个动作：
///   - 步进（±0.5s / ±0.01x）：全局值与所有按曲目覆盖一起移动，**保留各曲已有差异**；
///   - 直接设值 / 归零 / 重置：全局值写为目标值，并清空全部按曲目覆盖，**所有歌曲统一**为目标值。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LyricScope {
    #[default]
    Track,
    All,
}

impl LyricScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Track => "本曲",
            Self::All => "全部",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Track => "只对当前歌曲生效",
            Self::All => "对全部歌曲生效（步进保留各曲差异；设值/重置统一生效）",
        }
    }
}

/// 调整偏移并立刻重算高亮（`-2` 是「与任何行都不相等」的哨兵，强制下一帧重算）。
/// 兼容旧调用：默认只对当前曲目生效。
pub fn set_offset(s: Store, delta: f64) {
    set_offset_scoped(s, delta, LyricScope::Track);
}

/// 偏移绝对设置的作用域纯状态转移（便于单测）：返回 (新的按曲目 map, 新的全局值)。
/// - `Track`：只写按曲目 map，全局值保持不变；
/// - `All`：全局值写成目标值，并清空全部按曲目覆盖（所有歌曲统一为目标值）。
fn offset_scoped_set_state(
    map: &str,
    id: &str,
    target: f64,
    scope: LyricScope,
    global: f64,
) -> (String, f64) {
    let v = round_step(target.clamp(-OFFSET_LIMIT, OFFSET_LIMIT));
    match scope {
        LyricScope::Track => (map_put_f64_capped(map, id, v, OFFSET_CAP), global),
        LyricScope::All => ("{}".to_string(), v),
    }
}

/// 偏移步进的作用域纯状态转移（便于单测）：返回 (新的按曲目 map, 新的全局值)。
/// 步进都是「在各自现有有效值上加 delta」，不做「当前曲目值覆盖全局」：
/// - `Track`：当前曲目的有效值 + delta，写成按曲目覆盖；全局不变；
/// - `All`：全局值与所有按曲目覆盖都 + delta（保留各曲之间的差异）。
fn offset_scoped_state(
    map: &str,
    id: &str,
    delta: f64,
    scope: LyricScope,
    global: f64,
) -> (String, f64) {
    let norm = |v: f64| round_step(v.clamp(-OFFSET_LIMIT, OFFSET_LIMIT));
    match scope {
        LyricScope::Track => {
            let cur = offset_or_default(map_get_f64(map, id), global);
            (map_put_f64_capped(map, id, norm(cur + delta), OFFSET_CAP), global)
        }
        LyricScope::All => {
            let g = norm(global + delta);
            (map_transform_f64(map, |v| norm(v + delta)), g)
        }
    }
}

/// 按作用范围调整偏移：
/// - `Track`：写当前曲目的按曲目覆盖，不改全局 `OFFSET_KEY`；
/// - `All`：全局值与所有按曲目覆盖一起加减 delta（保留各曲差异）。
pub fn set_offset_scoped(s: Store, delta: f64, scope: LyricScope) {
    let id = s.lyric_for.get_untracked();
    let cur_map = crate::util::ls_get(OFFSET_MAP_KEY).unwrap_or_default();
    let (map, global) = offset_scoped_state(&cur_map, &id, delta, scope, load_offset());
    crate::util::ls_set(OFFSET_MAP_KEY, &map);
    let global_after = if scope == LyricScope::All {
        crate::util::ls_set(OFFSET_KEY, &format!("{global:.2}"));
        global
    } else {
        load_offset()
    };
    s.lyric_offset.set(offset_or_default(map_get_f64(&map, &id), global_after));
    s.lyric_idx.set(-2);
    tick(s);
}

/// 直接设置偏移（目标值，单位播放秒）：`All` 时全部歌曲统一为目标值。
pub fn set_offset_to_scoped(s: Store, target: f64, scope: LyricScope) {
    let id = s.lyric_for.get_untracked();
    let cur_map = crate::util::ls_get(OFFSET_MAP_KEY).unwrap_or_default();
    let (map, global) = offset_scoped_set_state(&cur_map, &id, target, scope, load_offset());
    crate::util::ls_set(OFFSET_MAP_KEY, &map);
    let global_after = if scope == LyricScope::All {
        crate::util::ls_set(OFFSET_KEY, &format!("{global:.2}"));
        global
    } else {
        load_offset()
    };
    s.lyric_offset.set(offset_or_default(map_get_f64(&map, &id), global_after));
    s.lyric_idx.set(-2);
    tick(s);
}

/// 兼容旧调用：默认只重置当前曲目的偏移。
pub fn reset_offset(s: Store) {
    reset_offset_scoped(s, LyricScope::Track);
}

/// 按作用范围把偏移归零：`Track` 只归零当前曲目；`All` 清空全部按曲目覆盖并归零全局。
pub fn reset_offset_scoped(s: Store, scope: LyricScope) {
    set_offset_to_scoped(s, 0.0, scope);
}

// ------------------------------------------------------------ 歌词速度倍率

/// 把任意输入编码成可持久化 / 可直接参与计算的倍率：
/// 非有限值回落到 1.0；clamp 到 [RATE_MIN, RATE_MAX]；按 0.01 四舍五入。
pub fn encode_rate(v: f64) -> f64 {
    if !v.is_finite() {
        return RATE_DEFAULT;
    }
    let v = v.clamp(RATE_MIN, RATE_MAX);
    let rounded = (v * 100.0).round() / 100.0;
    rounded.clamp(RATE_MIN, RATE_MAX)
}

/// 从按曲目保存的值解码倍率：缺省 / 非有限值回退 1.0，其余走 `encode_rate`。
pub fn decode_rate(saved: Option<f64>) -> f64 {
    match saved {
        Some(v) if v.is_finite() => encode_rate(v),
        _ => RATE_DEFAULT,
    }
}

/// 全局歌词速度倍率（存 localStorage `GLOBAL_RATE_KEY`，缺省/非法回退 1.0）。
pub fn global_rate() -> f64 {
    decode_rate(
        crate::util::ls_get(GLOBAL_RATE_KEY)
            .and_then(|v| v.parse::<f64>().ok()),
    )
}

/// 写入全局歌词速度倍率（先按 `encode_rate` 规范化）。
pub fn set_global_rate(v: f64) {
    crate::util::ls_set(GLOBAL_RATE_KEY, &format!("{:.2}", encode_rate(v)));
}

/// 某曲目的歌词速度倍率：按曲目保存的值优先，没有记录则回退全局速度（默认 1.0）。
pub fn rate_for(id: &str) -> f64 {
    let saved = if id.trim().is_empty() {
        None
    } else {
        crate::util::ls_get(RATE_KEY).and_then(|raw| map_get_f64(&raw, id))
    };
    rate_or_default(saved, global_rate())
}

/// 倍率取值规则（纯函数便于单测）：按曲目有有限值就用它，否则用全局值，
/// 两者都走 `encode_rate` 规范到 0.5~2.0 与 0.01 精度。
pub fn rate_or_default(saved: Option<f64>, global: f64) -> f64 {
    match saved {
        Some(v) if v.is_finite() => encode_rate(v),
        _ => encode_rate(global),
    }
}

/// 实际生效的时间轴缩放（歌词轴秒 / 播放秒）= 自动缩放（`lyric_scale_for`） × 手动倍率。
/// 手动倍率是叠加在自动校准之上的修正量（1.00 = 不再额外修正），作用范围为整首
/// 歌词时间轴（从 0:00 起按比例缩放），不是「调整点之后」生效。
/// 自动缩放非法时按 1.0 处理；倍率统一走 `encode_rate` 保证范围与精度。
pub fn effective_scale(auto: f64, rate: f64) -> f64 {
    let auto = if auto.is_finite() && auto > 0.0 {
        auto
    } else {
        1.0
    };
    auto * encode_rate(rate)
}

/// 倍率绝对设置的作用域纯状态转移（便于单测）：返回 (新的按曲目 map, 新的全局值)。
/// - `Track`：只写当前曲目的按曲目覆盖，全局不变；
/// - `All`：全局写成目标值并清空全部按曲目覆盖（所有歌曲统一为目标值）。
fn rate_scoped_set_state(
    map: &str,
    id: &str,
    target: f64,
    scope: LyricScope,
    global: f64,
) -> (String, f64) {
    let v = encode_rate(target);
    match scope {
        LyricScope::Track => (map_put_f64_capped(map, id, v, RATE_CAP), global),
        LyricScope::All => ("{}".to_string(), v),
    }
}

/// 倍率步进的作用域纯状态转移（便于单测）：返回 (新的按曲目 map, 新的全局值)。
/// 步进是「在各自现有有效值上加 delta」，不会把当前曲目的值写成全局默认：
/// - `Track`：当前曲目有效值 + delta，写成按曲目覆盖；全局不变；
/// - `All`：全局值与所有按曲目覆盖都 + delta（保留各曲之间的差异）。
fn rate_scoped_state(
    map: &str,
    id: &str,
    delta: f64,
    scope: LyricScope,
    global: f64,
) -> (String, f64) {
    match scope {
        LyricScope::Track => {
            let cur = rate_or_default(map_get_f64(map, id), global);
            (map_put_f64_capped(map, id, encode_rate(cur + delta), RATE_CAP), global)
        }
        LyricScope::All => {
            let g = encode_rate(global + delta);
            (map_transform_f64(map, |v| encode_rate(v + delta)), g)
        }
    }
}

/// 调整手动倍率（步进 0.01）并立刻重算高亮与滚动位置。
/// 兼容旧调用：默认只对当前曲目生效。
pub fn set_rate(s: Store, delta: f64) {
    set_rate_scoped(s, delta, LyricScope::Track);
}

/// 按作用范围调整手动倍率：
/// - `Track`：写当前曲目的按曲目覆盖，不改全局速度；
/// - `All`：全局值与所有按曲目覆盖一起加减 delta（保留各曲差异）。
pub fn set_rate_scoped(s: Store, delta: f64, scope: LyricScope) {
    let id = s.lyric_for.get_untracked();
    let cur_map = crate::util::ls_get(RATE_KEY).unwrap_or_default();
    let (map, global) = rate_scoped_state(&cur_map, &id, delta, scope, global_rate());
    crate::util::ls_set(RATE_KEY, &map);
    let global_after = if scope == LyricScope::All {
        set_global_rate(global);
        global
    } else {
        global_rate()
    };
    s.lyric_rate.set(rate_or_default(map_get_f64(&map, &id), global_after));
    s.lyric_idx.set(-2);
    tick(s);
}

/// 直接设置手动倍率（目标值，0.5~2.0）：`All` 时全部歌曲统一为目标倍率。
pub fn set_rate_to_scoped(s: Store, target: f64, scope: LyricScope) {
    let id = s.lyric_for.get_untracked();
    let cur_map = crate::util::ls_get(RATE_KEY).unwrap_or_default();
    let (map, global) = rate_scoped_set_state(&cur_map, &id, target, scope, global_rate());
    crate::util::ls_set(RATE_KEY, &map);
    let global_after = if scope == LyricScope::All {
        set_global_rate(global);
        global
    } else {
        global_rate()
    };
    s.lyric_rate.set(rate_or_default(map_get_f64(&map, &id), global_after));
    s.lyric_idx.set(-2);
    tick(s);
}

/// 把当前曲目的手动倍率重置为 1.00x（兼容旧调用：只重置当前曲目）。
pub fn reset_rate(s: Store) {
    reset_rate_scoped(s, LyricScope::Track);
}

/// 按作用范围把倍率重置为 1.00x：`Track` 只重置当前曲目；`All` 清空全部覆盖并重置全局。
pub fn reset_rate_scoped(s: Store, scope: LyricScope) {
    set_rate_to_scoped(s, RATE_DEFAULT, scope);
}

/// 歌词时间轴跨度（最后一条有效时间戳，秒）。
///
/// 只统计「文本非空且时间戳有限」的行：空文本行（或残留的异常尾时间戳）往往
/// 来自 LRC 末尾的空标签/脏数据，不能当作歌词真正的结束点，否则会把整首的
/// 自动缩放系数拉偏，出现「开头能对上、越播越不同步」。
pub fn timeline_end(lines: &[(f64, String)]) -> f64 {
    lines
        .iter()
        .filter(|(t, text)| t.is_finite() && !text.trim().is_empty())
        .map(|(t, _)| *t)
        .fold(0.0, f64::max)
}

/// 在文本里找第一个「数字 + x/X/×/倍」形式（如 `0.8x`、`0.8X`、`1.2×`、`0.8 倍`）。
/// 返回 `(字节位置, 倍速)`。
fn find_numeric_speed(text: &str) -> Option<(usize, f64)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1].is_ascii_digit() {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
        }
        let num = &text[start..j];
        let mut k = j;
        while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
            k += 1;
        }
        let rest = &text[k..];
        let unit = rest.starts_with('x')
            || rest.starts_with('X')
            || rest.starts_with('×')
            || rest.starts_with('倍');
        if unit {
            if let Ok(f) = num.parse::<f64>() {
                return Some((start, f));
            }
        }
        i = j.max(i + 1);
    }
    None
}

/// 文字倍速提示：慢速/降速/slowed ≈ 0.8，加速 ≈ 1.2，sped up/nightcore ≈ 1.25。
/// 返回 `(字节位置, 倍速)`。
fn find_text_speed(lower: &str) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64)> = None;
    let mut consider = |pos: Option<usize>, f: f64| {
        if let Some(p) = pos {
            if best.map(|(bp, _)| p < bp).unwrap_or(true) {
                best = Some((p, f));
            }
        }
    };
    consider(lower.find("slow"), 0.8);
    consider(lower.find("sped"), 1.25);
    consider(lower.find("speed up"), 1.25);
    consider(lower.find("nightcore"), 1.25);
    consider(lower.find("慢速"), 0.8);
    consider(lower.find("降速"), 0.8);
    consider(lower.find("加速"), 1.2);
    best
}

/// 从标题（可拼上歌手/专辑）解析倍速标记，返回相对原版的播放倍速 `f`（如 0.8x → 0.8）。
/// 取文本里最先出现的倍速标记；`f` 不在 `[0.5, 2.0]` 或 `f≈1` 视为没有标记。
pub fn parse_speed_hint(text: &str) -> Option<f64> {
    if text.trim().is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    let num = find_numeric_speed(&lower);
    let txt = find_text_speed(&lower);
    let speed = match (num, txt) {
        (Some((np, nf)), Some((tp, tf))) => {
            if np <= tp {
                nf
            } else {
                tf
            }
        }
        (Some((_, f)), None) | (None, Some((_, f))) => f,
        (None, None) => return None,
    };
    if speed.is_finite() && (0.5..=2.0).contains(&speed) && (speed - 1.0).abs() > 0.01 {
        Some(speed)
    } else {
        None
    }
}

/// 当前歌曲的歌词时间轴缩放系数（无倍速证据时的保守版本，等价于 `lyric_scale_for("", ..)`）。
///
/// 0.8x / 1.2x 变速版、DJ 版常直接复用原版 LRC（时间轴按 1.0x 写），
/// 表现就是「歌词整体比播放快/慢且越到后面偏得越多」。
pub fn lyric_scale(duration: f64, lines: &[(f64, String)]) -> f64 {
    lyric_scale_for("", duration, lines)
}

/// 带倍速证据的歌词时间轴缩放系数：`title` 传当前曲目标题（可拼上歌手/专辑）。
///
/// 缩放系数是「歌词轴秒 → 播放秒」：`scale = end / duration`（0.8x 慢放版
/// 约 0.78，播放 11s 时歌词轴走到 8.58s）。因为同一句歌词在慢放版里更晚到达，
/// 所以歌词轴必须按小于 1 的比例压缩。**旧实现写成 `duration / end` 是把方向
/// 弄反了**，导致 0.8x 被放大成 1.28x、越放越对不上。
///
/// - 歌词轴比音频长（`end > duration` 且偏差 > 8%）：音轨被剪短/压到原版更快，
///   `scale = end / duration` 可信，直接采用；
/// - 歌词轴比音频短（`end < duration` 且偏差 > 8%）：可能只是正常的长尾奏，
///   **只有标题里有倍速标记**且 `end/duration` 与标题倍速 `f` 相对误差 ≤ 10%
///   时才缩放（用实测值 `end/duration`，更贴合真实 LRC）；否则保持 1.0；
/// - 偏差 ≤ 8%、时长不可信、缩放超界：一律 1.0。
pub fn lyric_scale_for(title: &str, duration: f64, lines: &[(f64, String)]) -> f64 {
    let end = timeline_end(lines);
    if !duration.is_finite() || !end.is_finite() || duration < SCALE_MIN_DURATION || end <= 0.0 {
        return 1.0;
    }
    let diff = (end - duration).abs();
    if diff / duration <= SCALE_TOLERANCE {
        return 1.0;
    }
    let scale = end / duration;
    if !scale.is_finite() || !(1.0 / SCALE_LIMIT..=SCALE_LIMIT).contains(&scale) {
        return 1.0;
    }
    if end > duration {
        // 歌词轴比音频长：音频更短 → 加速/截短，按实测压缩歌词时间轴
        return scale;
    }
    // 歌词轴比音频短：可能是长尾奏，必须有倍速证据才缩放
    let Some(f) = parse_speed_hint(title) else {
        return 1.0;
    };
    // 慢放 0.8x → end/duration ≈ 0.8；加速 1.25x → end/duration ≈ 1.25。
    let expect = f;
    if ((scale - expect) / expect).abs() <= SPEED_MATCH_TOLERANCE {
        scale
    } else {
        1.0
    }
}

/// 把曲目的标题/歌手/专辑拼成倍速线索文本（纯函数便于单测）。
fn speed_text(title: &str, artist: &str, album: &str) -> String {
    format!("{title} {artist} {album}")
}

/// 当前曲目的倍速线索文本（标题 + 歌手 + 专辑）；untracked 读取，不引入响应式依赖。
///
/// 必须走 `s.current()`：它会应用「替换版本」映射，被替换成 0.8x DJ 版之后
/// 倍速线索要跟着替换版的标题走；直接读队列原始快照会拿错标题、缩放失效。
fn current_speed_text(s: Store) -> String {
    s.current()
        .map(|t| speed_text(&t.title, &t.artist, &t.album))
        .unwrap_or_default()
}

/// 播放头（秒）→ 歌词时间轴上的位置（秒）：`(playhead + offset) * scale`。
///
/// - `offset` 单位是**播放秒**：正值 = 歌词提前（同一句更早播到），整首线性平移；
///   先加偏移再乘缩放，因此无论自动/手动倍速是多少，偏移 0.5s 永远恰好提前 0.5 播放秒；
/// - `scale` = 自动缩放 × 手动倍率，作用于**整首**歌词时间轴（从 0:00 起），
///   不存在「从调整点之后才生效」的分段逻辑。
pub fn lyric_pos(playhead: f64, scale: f64, offset: f64) -> f64 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (playhead + offset) * scale
}

/// 当前曲目生效的缩放拆成 `(自动缩放, 手动倍率)`，供 UI 明确展示
/// 「实际总系数 = 自动 × 手动」以及「恢复自动（手动 1.00）」。
pub fn current_scale_parts(s: Store) -> (f64, f64) {
    let lines = s.lyric_lines.get_untracked();
    let auto = lyric_scale_for(
        &current_speed_text(s),
        s.dur.get_untracked(),
        &lines,
    );
    let manual = encode_rate(s.lyric_rate.get_untracked());
    (auto, manual)
}

/// 点某一行 = 把播放头挪到这一行**真正响起**的时刻（与 `tick` 互逆）。
///
/// `tick` 用 `pos = (playhead + LEAD + offset) * scale` 求高亮，因此反解：
/// `playhead = t / scale - offset - LEAD`。
pub fn seek_line(s: Store, t: f64) {
    let lines = s.lyric_lines.get_untracked();
    let scale = effective_scale(
        lyric_scale_for(&current_speed_text(s), s.dur.get_untracked(), &lines),
        s.lyric_rate.get_untracked(),
    );
    // 与 tick 的 `lyric_pos(playhead + LYRIC_LEAD_SECS, scale, offset)` 互逆。
    let at = (t / scale - s.lyric_offset.get_untracked() - LYRIC_LEAD_SECS).max(0.0);
    crate::player::seek(s, at);
}

/// 歌词时间轴位置（秒）→ 当前应高亮行下标；早于第一行返回 -1。
/// 跳过非有限时间戳；纯函数，便于单测边界。
pub fn active_line_index(lines: &[(f64, String)], pos: f64) -> i32 {
    if !pos.is_finite() {
        return -1;
    }
    let mut idx: i32 = -1;
    for (i, (t, _)) in lines.iter().enumerate() {
        if t.is_finite() && *t <= pos {
            idx = i as i32;
        }
    }
    idx
}

#[derive(Deserialize, Default)]
struct LyricResp {
    #[serde(default)]
    lyric: String,
    #[serde(default)]
    lrc: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    translated: String,
    #[serde(default)]
    tlyric: String,
    #[serde(default)]
    trans: String,
}

fn parse_ts(tag: &str) -> Option<f64> {
    // 用 split_once 而不是 split(':')：`[mm:ss:xx]` 的第三段（百分秒）也要保留，
    // 旧写法 `it.next()` 只拿到 `ss`，`[00:03:25]` 会被误解析成 3.00s。
    let (m_part, rest) = tag.trim().split_once(':')?;
    let m: f64 = m_part.trim().parse().ok()?;
    let rest = rest.trim();
    let s: f64 = if let Some((ss, frac)) = rest.split_once(['.', ':']) {
        let base: f64 = ss.trim().parse().ok()?;
        let frac = frac.trim();
        let f: f64 = frac.parse().ok()?;
        base + f / 10f64.powi(frac.len() as i32)
    } else {
        rest.parse().ok()?
    };
    Some(m * 60.0 + s)
}

/// 返回按时间升序的 `(秒, 文本)`；纯元数据行（`[ti:]` 等）被丢弃。
pub fn parse_lrc(raw: &str) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        let mut times: Vec<f64> = Vec::new();
        let mut rest = line;
        loop {
            let t = rest.trim_start();
            if !t.starts_with('[') {
                rest = t;
                break;
            }
            let Some(end) = t.find(']') else { break };
            let inner = &t[1..end];
            match parse_ts(inner) {
                Some(v) => times.push(v),
                None => break, // [ti:xxx] / [ar:xxx] 之类
            }
            rest = &t[end + 1..];
        }
        let text = rest.trim().to_string();
        if times.is_empty() || text.is_empty() {
            continue;
        }
        for t in times {
            out.push((t, text.clone()));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// 从 `/api/online/lyric` 的响应（`{lyric, trans, source, has_lyric}`）里挑出歌词文本。
pub(crate) fn pick_online_lyric(v: &serde_json::Value) -> String {
    let pick = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let lyric = pick("lyric");
    if !lyric.is_empty() {
        return lyric;
    }
    let trans = pick("trans");
    if !trans.is_empty() {
        return trans;
    }
    // 个别服务端版本用 `lrc` 键
    pick("lrc")
}

/// 从 `/api/online/lyric` 的响应里挑出翻译歌词文本（`trans` 优先，兼容其它键名）。
pub(crate) fn pick_online_trans(v: &serde_json::Value) -> String {
    ["trans", "tlyric", "translated"]
        .into_iter()
        .map(|k| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .trim()
                .to_string()
        })
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// 翻译歌词原文 → 按时间升序的 `(秒, 翻译)`；空文本直接返回空表。
fn parse_trans(raw: &str) -> Vec<(f64, String)> {
    if raw.trim().is_empty() {
        Vec::new()
    } else {
        parse_lrc(raw)
    }
}

/// 双语对齐（纯函数）：给主歌词时间戳 `t` 找最近的翻译行，
/// 要求同一时间戳或相差 ≤ `TRANS_TOLERANCE`；没有命中返回 `None`。
pub fn trans_at(trans: &[(f64, String)], t: f64) -> Option<String> {
    if !t.is_finite() || trans.is_empty() {
        return None;
    }
    let mut best: Option<(f64, &str)> = None;
    for (tt, text) in trans {
        if !tt.is_finite() || text.trim().is_empty() {
            continue;
        }
        let d = (tt - t).abs();
        if d <= TRANS_TOLERANCE && best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, text.as_str()));
        }
    }
    best.map(|(_, s)| s.to_string())
}

/// 在线曲目歌词地址（纯函数便于单测）：有 token 就带上，Cookie 丢了也能取。
/// `id` 是曲目在源内的歌曲 id：带上它服务端就能按 id 精确取这一版的歌词
/// （例如「燕无歇 (DJ版)」不会拿到原版歌词导致时间轴对不上）。
pub(crate) fn online_lyric_path(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    token: Option<&str>,
) -> String {
    let mut base = format!(
        "/api/online/lyric?source={}&name={}&singer={}",
        crate::util::enc(source.trim()),
        crate::util::enc(name.trim()),
        crate::util::enc(singer.trim())
    );
    let id = id.trim();
    if !id.is_empty() {
        base.push_str(&format!("&id={}", crate::util::enc(id)));
    }
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}&token={}", crate::util::enc(t)),
        None => base,
    }
}

/// 加载当前曲目的歌词。
/// - 在线曲目走 `GET /api/online/lyric?source=&name=&singer=`（服务端按平台抓 LRC）；
/// - 本地曲目走 `GET /api/lyric/{id}`。
/// 两条路都走现有 LRC 解析/渲染；切歌后旧请求的结果按 `lyric_for`（曲目 id）丢弃。
pub fn load(s: Store, track: &crate::api::Track) {
    let id = track.id.clone();
    // 先恢复该曲目自己的偏移；没有记录则用全局默认。
    s.lyric_offset.set(offset_for(&id));
    // 再恢复该曲目自己的手动速度倍率（没有记录为 1.00x）。
    s.lyric_rate.set(rate_for(&id));
    // 上一首的翻译歌词不应跟着新歌词显示。
    s.lyric_trans.set(Vec::new());
    // 优先使用该曲目保存的手动歌词：同步直接落地，不再发网络请求。
    if !id.trim().is_empty() {
        if let Some(raw) = crate::util::ls_get(PICK_KEY).and_then(|m| map_get_str(&m, &id)) {
            if !raw.trim().is_empty() {
                let lines = parse_lrc(&raw);
                let plain = if lines.is_empty() {
                    raw.trim().to_string()
                } else {
                    String::new()
                };
                s.lyric_manual.set(true);
                s.lyric_plain.set(plain);
                s.lyric_lines.set(lines);
                s.lyric_idx.set(-2);
                tick(s);
                return;
            }
        }
    }
    let online = crate::util::is_online_track(track);
    let src = track.online_source.trim().to_string();
    let oid = track.online_id.trim().to_string();
    // 下载到本地的歌：优先用服务端回填的原始来源；老库没有时按歌名+歌手走网易云兜底。
    let mut fallback_src = track.origin_source.trim().to_string();
    let mut fallback_oid = track.origin_id.trim().to_string();
    let name = track.title.trim().to_string();
    let singer = track.artist.trim().to_string();
    if !online && fallback_src.is_empty() && !name.is_empty() {
        fallback_src = "wy".to_string();
        fallback_oid.clear();
    }
    // 切歌即清掉上一首的手动换词标记，回到默认歌词流程。
    s.lyric_manual.set(false);
    // 立刻清掉上一首的歌词与纯文本：新歌请求返回前（或失败时）不能继续显示旧歌词，
    // 否则换歌瞬间会出现「新歌配旧词」且时间轴完全对不上。
    s.lyric_plain.set(String::new());
    s.lyric_lines.set(Vec::new());
    s.lyric_idx.set(-1);
    leptos::task::spawn_local(async move {
        let mut raw = String::new();
        let mut trans_raw = String::new();
        if online {
            let token = api::token();
            let path = online_lyric_path(&src, &oid, &name, &singer, token.as_deref());
            if let Ok(v) = api::get::<serde_json::Value>(&path).await {
                raw = pick_online_lyric(&v);
                trans_raw = pick_online_trans(&v);
            }
        } else {
            let path = format!("/api/lyric/{}", crate::util::enc(&id));
            if let Ok(r) = api::get_json::<LyricResp>(&path).await {
                trans_raw = [r.trans, r.tlyric.clone(), r.translated.clone()]
                    .into_iter()
                    .find(|x| !x.trim().is_empty())
                    .unwrap_or_default();
                raw = [r.lyric, r.lrc, r.text]
                    .into_iter()
                    .find(|x| !x.trim().is_empty())
                    .unwrap_or_default();
                if raw.trim().is_empty() {
                    raw = [r.translated, r.tlyric]
                        .into_iter()
                        .find(|x| !x.trim().is_empty())
                    .unwrap_or_default();
                }
            }
            if raw.trim().is_empty() && !fallback_src.is_empty() {
                let token = api::token();
                let path = online_lyric_path(
                    &fallback_src,
                    &fallback_oid,
                    &name,
                    &singer,
                    token.as_deref(),
                );
                if let Ok(v) = api::get::<serde_json::Value>(&path).await {
                    raw = pick_online_lyric(&v);
                    trans_raw = pick_online_trans(&v);
                }
            }
        }
        if s.lyric_for.get_untracked() != id || s.lyric_manual.get_untracked() {
            return; // 已经切歌 / 用户已手动换词
        }
        let lines = parse_lrc(&raw);
        // 有 `[mm:ss]` 时间轴就按行渲染；没有（纯文本 / 解析失败 / 空）就走纯文本兜底。
        let plain = if lines.is_empty() {
            raw.trim().to_string()
        } else {
            String::new()
        };
        s.lyric_plain.set(plain);
        s.lyric_lines.set(lines);
        s.lyric_trans.set(parse_trans(&trans_raw));
        // 新歌词到达时播放早已在进行：强制重算高亮，不要停在空的未开始态。
        s.lyric_idx.set(-2);
        tick(s);
    });
}

/// 换源后按「实际解析到的源 + 源内 id + 歌名 + 歌手」重新取词。
/// 只在该曲目仍是当前曲目时落地（`lyric_for` 校验）；取不到词则保留原歌词。
pub fn reload_online(
    s: Store,
    track_id: &str,
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
) {
    if s.lyric_for.get_untracked() != track_id {
        return;
    }
    // 手动选择的歌词优先：已经手动换词就不再用换源结果覆盖。
    if s.lyric_manual.get_untracked() {
        return;
    }
    let tid = track_id.to_string();
    let src = source.trim().to_string();
    let oid = id.trim().to_string();
    let nm = name.trim().to_string();
    let sg = singer.trim().to_string();
    let manual_was = s.lyric_manual.get_untracked();
    leptos::task::spawn_local(async move {
        let token = api::token();
        let path = online_lyric_path(&src, &oid, &nm, &sg, token.as_deref());
        let mut raw = String::new();
        let mut trans_raw = String::new();
        if let Ok(v) = api::get::<serde_json::Value>(&path).await {
            raw = pick_online_lyric(&v);
            trans_raw = pick_online_trans(&v);
        }
        if raw.trim().is_empty()
            || s.lyric_for.get_untracked() != tid
            || s.lyric_manual.get_untracked() != manual_was
        {
            return;
        }
        let lines = parse_lrc(&raw);
        let plain = if lines.is_empty() {
            raw.trim().to_string()
        } else {
            String::new()
        };
        s.lyric_plain.set(plain);
        s.lyric_lines.set(lines);
        s.lyric_trans.set(parse_trans(&trans_raw));
        // 换源后歌词换了版本（时间轴可能不同），按当前播放头立即重算高亮。
        s.lyric_idx.set(-2);
        tick(s);
        s.lyric_manual.set(false);
    });
}

/// 手动换词（歌词搜索面板「用这个歌词」）：仅当当前曲目仍是 `track_id` 时生效。
/// 记为手动覆盖后，默认歌词请求即使晚到也不会把它盖掉；换歌时 `load` 重置标记。
/// 返回是否已应用。
pub fn apply_online_lyric(s: Store, track_id: &str, raw: &str) -> bool {
    if track_id.is_empty() || s.lyric_for.get_untracked() != track_id {
        return false;
    }
    let lines = parse_lrc(raw);
    let plain = if lines.is_empty() {
        raw.trim().to_string()
    } else {
        String::new()
    };
    if lines.is_empty() && plain.is_empty() {
        return false;
    }
    s.lyric_manual.set(true);
    s.lyric_plain.set(plain);
    s.lyric_lines.set(lines);
    // 手动换词整体替换歌词，手上没有对应的翻译文本，清掉旧翻译避免错配。
    s.lyric_trans.set(Vec::new());
    s.lyric_idx.set(-2);
    // 记住这次手动选择：下次播放同一首时 load 直接用它。
    let cur = crate::util::ls_get(PICK_KEY).unwrap_or_default();
    crate::util::ls_set(PICK_KEY, &map_put_str_capped(&cur, track_id, raw, PICK_CAP));
    tick(s);
    true
}

/// 每帧调用（播放中由 rAF 驱动，暂停/后台时由 timeupdate 兜底）：更新当前行并滚动居中。
pub fn tick(s: Store) {
    // 播放中用主 `<audio>` 的实时位置（逐帧、无 timeupdate 的 ~250ms 滞后）；
    // 暂停 / 无有效位置时退回 timeupdate 写入的 s.pos。
    let playhead = crate::player::live_pos().unwrap_or_else(|| s.pos.get_untracked());
    let idx = s.lyric_lines.with_untracked(|lines| {
        if lines.is_empty() {
            return -1;
        }
        let scale = effective_scale(
            lyric_scale_for(&current_speed_text(s), s.dur.get_untracked(), lines),
            s.lyric_rate.get_untracked(),
        );
        let pos = lyric_pos(
            playhead + LYRIC_LEAD_SECS,
            scale,
            s.lyric_offset.get_untracked(),
        );
        active_line_index(lines, pos)
    });
    if idx == s.lyric_idx.get_untracked() {
        return;
    }
    s.lyric_idx.set(idx);
    scroll_to_active(idx);
}

fn scroll_to_active(idx: i32) {
    let Some(box_el) = crate::util::el("ty-lyrics") else { return };
    let Ok(Some(active)) = box_el.query_selector(".lyric-line.active") else {
        return;
    };
    let active: web_sys::HtmlElement = match active.dyn_into() {
        Ok(e) => e,
        Err(_) => return,
    };
    let box_h = box_el.client_height() as f64;
    let top = active.offset_top() as f64;
    let h = active.offset_height() as f64;
    let target = (top - box_h / 2.0 + h / 2.0).max(0.0);
    box_el.set_scroll_top(target as i32);
    let _ = idx;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_lyric_or_trans() {
        let v = json!({"lyric": "[00:01.00]晴天", "trans": "", "has_lyric": true});
        assert_eq!(pick_online_lyric(&v), "[00:01.00]晴天");
        let v2 = json!({"lyric": "", "trans": "[00:01.00]sunny"});
        assert_eq!(pick_online_lyric(&v2), "[00:01.00]sunny");
        let v3 = json!({"lyric": "", "trans": "", "has_lyric": false});
        assert_eq!(pick_online_lyric(&v3), "");
    }

    #[test]
    fn online_lyric_path_encodes_and_adds_token() {
        let p = online_lyric_path("kuwo", "", "晴天 A&B", "周杰伦", None);
        assert_eq!(
            p,
            "/api/online/lyric?source=kuwo&name=%E6%99%B4%E5%A4%A9%20A%26B&singer=%E5%91%A8%E6%9D%B0%E4%BC%A6"
        );
        let p = online_lyric_path("wy", "2068153216", "燕无歇 (DJ版)", "蒋雪儿Snow.J", None);
        assert!(p.contains("&id=2068153216"));
        assert!(p.find("&id=").unwrap() < p.find("&token=").unwrap_or(usize::MAX));
        let t = online_lyric_path("kuwo", "", "晴天", "周杰伦", Some("tok"));
        assert!(t.ends_with("&token=tok"));
        assert!(!online_lyric_path("kuwo", "", "x", "y", Some("  ")).contains("token="));
    }

    #[test]
    fn parses_multiple_tags_and_colon_centiseconds() {
        let raw = "[ti:x]\n[00:01.50][00:03:25]副歌\n[00:02.00]主歌\n";
        let v = parse_lrc(raw);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], (1.5, "副歌".to_string()));
        assert_eq!(v[1], (2.0, "主歌".to_string()));
        assert_eq!(v[2], (3.25, "副歌".to_string()));
    }

    #[test]
    fn scales_stretched_timeline_for_slowed_version() {
        // 线上真实样本：0.8xDJ 版时长 234s，LRC 末时间戳 182.51s（未随 0.8x 拉长）
        // 歌词轴秒 → 播放秒：scale = end / duration = 182.51 / 234 ≈ 0.78（不是倒数 1.28）。
        let lines = vec![
            (4.78, "我醉提酒游寒山".to_string()),
            (182.51, "我画美观带你出".to_string()),
        ];
        let scale = lyric_scale_for("游山恋 (0.8xDJ版) DJ筱轩", 234.0, &lines);
        assert!((scale - 182.51 / 234.0).abs() < 1e-9);
        assert!((scale - 0.8).abs() < 0.05, "0.8x 版实测缩放应贴近 0.8，而不是 1.25");
        // 11s 播放头 → 歌词轴约 8.72s（0.18s 延迟补偿另算）；0.8x 歌词应比播放头更靠前
        assert!((lyric_pos(11.0 + 0.18, scale, 0.0) - 11.18 * scale).abs() < 1e-9);
        assert!(lyric_pos(11.0, scale, 0.0) < 11.0);
        // 偏移按播放秒线性生效：+0.5s 偏移等价于播放头 +0.5s（先加偏移再乘缩放）
        assert!((lyric_pos(11.0, scale, 0.5) - lyric_pos(11.5, scale, 0.0)).abs() < 1e-9);
        assert!((lyric_pos(11.0, scale, -6.0) - (11.0 - 6.0) * scale).abs() < 1e-9);
        // 点行 seek 是 tick 的逆运算：playhead = t / scale - offset，再乘回 scale 得 t
        let t = 60.0;
        let off = -1.5;
        let playhead = t / scale - off;
        assert!((lyric_pos(playhead, scale, off) - t).abs() < 1e-9);
        // 手动 0.80x 会叠在自动 0.78 上 → 总 0.62；正常情况下手动应为 1.00（不额外修正）
        assert!((effective_scale(scale, 1.0) - scale).abs() < 1e-9);
        assert!((effective_scale(scale, 0.8) - scale * 0.8).abs() < 1e-9);
        assert!(effective_scale(scale, 0.8) < 0.65);
        // 标题没有倍速标记时不缩放（哪怕偏差一样大）
        assert_eq!(lyric_scale_for("游山恋 DJ筱轩", 234.0, &lines), 1.0);
        assert_eq!(lyric_scale(234.0, &lines), 1.0);
    }

    #[test]
    fn normal_long_outro_keeps_scale_one() {
        // 普通歌 240s、LRC 末时间戳 200s（40s 尾奏）、标题无倍速 → 1.0
        let lines = vec![(10.0, "a".to_string()), (200.0, "b".to_string())];
        assert_eq!(lyric_scale_for("晴天 周杰伦", 240.0, &lines), 1.0);
        assert_eq!(lyric_scale(240.0, &lines), 1.0);
    }

    #[test]
    fn longer_lyric_than_audio_uses_end_over_duration() {
        // 标题 1.2x、duration 200s、end 240s → 音频比歌词轴短，scale = 240/200 = 1.2
        let lines = vec![(10.0, "a".to_string()), (240.0, "b".to_string())];
        let s = lyric_scale_for("某某 (1.2x版)", 200.0, &lines);
        assert!((s - 240.0 / 200.0).abs() < 1e-9);
        // 标题无倍速，但 end > duration*1.08 → 仍按 end/duration（截短版/加速版）
        let s2 = lyric_scale_for("某某", 200.0, &lines);
        assert!((s2 - 240.0 / 200.0).abs() < 1e-9);
    }

    #[test]
    fn speed_hint_must_match_measured_ratio() {
        // 标题 0.8x（期望 end/duration = 0.8），但实测 end/duration = 0.5，不匹配 → 1.0
        let lines = vec![(10.0, "a".to_string()), (100.0, "b".to_string())];
        assert_eq!(lyric_scale_for("某某 (0.8x)", 200.0, &lines), 1.0);
        // 匹配（0.7799 vs 0.8，相对误差 2.5%）→ 采用实测值
        let lines2 = vec![(10.0, "a".to_string()), (182.51, "b".to_string())];
        assert!((lyric_scale_for("游山恋 (0.8xDJ版)", 234.0, &lines2) - 182.51 / 234.0).abs() < 1e-9);
        // 1.2x 加速版：end/duration ≈ 1.2 也通过
        let faster = vec![(10.0, "a".to_string()), (240.0, "b".to_string())];
        assert!((lyric_scale_for("某某 (1.2x版)", 200.0, &faster) - 1.2).abs() < 1e-9);
    }

    #[test]
    fn timeline_end_ignores_blank_lines_and_non_finite_timestamps() {
        let lines = vec![
            (10.0, "a".to_string()),
            (205.0, "b".to_string()),
            (260.0, "   ".to_string()), // 空文本的异常尾时间戳
            (400.0, "".to_string()),
            (f64::NAN, "nan".to_string()),
            (f64::INFINITY, "inf".to_string()),
        ];
        assert_eq!(timeline_end(&lines), 205.0);
        // 有效 end 205 与时长 200 偏差 2.5% ≤ 8%：不因空行 260 被误缩放成 200/260
        assert_eq!(lyric_scale_for("某某", 200.0, &lines), 1.0);
        // 清洗后 end 仍明显超过时长（>8%）时照常缩放
        let long = vec![(10.0, "a".to_string()), (240.0, "b".to_string())];
        let with_blank_tail = vec![
            (10.0, "a".to_string()),
            (240.0, "b".to_string()),
            (999.0, "  ".to_string()),
        ];
        assert!((lyric_scale_for("某某", 200.0, &long) - 240.0 / 200.0).abs() < 1e-9);
        assert!(
            (lyric_scale_for("某某", 200.0, &with_blank_tail) - 240.0 / 200.0).abs() < 1e-9
        );
    }

    #[test]
    fn replaced_track_title_drives_speed_scale() {
        use crate::api::Track;
        let orig = Track {
            id: "online:wy:100".to_string(),
            title: "游山恋".to_string(),
            artist: "海伦".to_string(),
            online_source: "wy".to_string(),
            online_id: "100".to_string(),
            ..Default::default()
        };
        let repl = Track {
            id: "online:kw:200".to_string(),
            title: "游山恋 (0.8xDJ版)".to_string(),
            artist: "DJ筱轩".to_string(),
            online_source: "kw".to_string(),
            online_id: "200".to_string(),
            duration: 234,
            ..Default::default()
        };
        let raw = crate::util::swap_save_track_in("", &orig, &repl, 10)
            .expect("替换映射应保存成功");
        let sw = crate::util::swap_lookup_track_in(&raw, &orig).expect("应命中替换映射");
        // 模拟 Store::current()：替换版覆盖 title/artist/album，id 仍为原曲 id
        let text = speed_text(&sw.title, &sw.artist, &sw.album);
        assert_eq!(parse_speed_hint(&text), Some(0.8));
        let lines = vec![(4.78, "a".to_string()), (182.51, "b".to_string())];
        let scale = lyric_scale_for(&text, 234.0, &lines);
        assert!((scale - 182.51 / 234.0).abs() < 1e-9);
        // 对照：原始标题没有倍速线索，end < duration 时缩放为 1.0 → 会越播越偏
        let orig_text = speed_text(&orig.title, &orig.artist, &orig.album);
        assert_eq!(parse_speed_hint(&orig_text), None);
        assert_eq!(lyric_scale_for(&orig_text, 234.0, &lines), 1.0);
    }

    #[test]
    fn active_line_index_handles_boundaries() {
        let lines = vec![
            (1.0, "a".to_string()),
            (2.0, "b".to_string()),
            (3.0, "c".to_string()),
        ];
        assert_eq!(active_line_index(&lines, 0.99), -1);
        assert_eq!(active_line_index(&lines, 1.0), 0);
        assert_eq!(active_line_index(&lines, 1.999), 0);
        assert_eq!(active_line_index(&lines, 2.0), 1);
        assert_eq!(active_line_index(&lines, 2.999), 1);
        assert_eq!(active_line_index(&lines, 3.0), 2);
        assert_eq!(active_line_index(&lines, 99.0), 2);
        assert_eq!(active_line_index(&[], 1.0), -1);
        assert_eq!(active_line_index(&lines, f64::NAN), -1);
        assert_eq!(active_line_index(&lines, f64::NEG_INFINITY), -1);
        // 非有限时间戳不参与高亮
        let dirty = vec![
            (f64::NAN, "x".to_string()),
            (1.0, "a".to_string()),
            (f64::INFINITY, "y".to_string()),
        ];
        assert_eq!(active_line_index(&dirty, 0.5), -1);
        assert_eq!(active_line_index(&dirty, 1.0), 1);
        assert_eq!(active_line_index(&dirty, 50.0), 1);
    }

    #[test]
    fn seek_line_is_inverse_of_tick_with_lead_constant() {
        let scale = 0.8;
        let off = 6.0;
        let t = 42.0;
        let playhead = (t / scale - off - LYRIC_LEAD_SECS).max(0.0);
        let pos = lyric_pos(playhead + LYRIC_LEAD_SECS, scale, off);
        assert!((pos - t).abs() < 1e-9);
        // 旧的 `(t - off) / scale - LEAD` 只在 scale=1 时才碰巧成立，scale≠1 会错位。
        let old = ((t - off) / scale - LYRIC_LEAD_SECS).max(0.0);
        assert!((lyric_pos(old + LYRIC_LEAD_SECS, scale, off) - t).abs() > 1.0);
    }

    #[test]
    fn parses_speed_hints() {
        assert_eq!(parse_speed_hint("游山恋 (0.8xDJ版)"), Some(0.8));
        assert_eq!(parse_speed_hint("Song (1.2X)"), Some(1.2));
        assert_eq!(parse_speed_hint("某某 0.8 倍"), Some(0.8));
        assert_eq!(parse_speed_hint("某某（慢速版）"), Some(0.8));
        assert_eq!(parse_speed_hint("某某 降速"), Some(0.8));
        assert_eq!(parse_speed_hint("Song (Slowed + Reverb)"), Some(0.8));
        assert_eq!(parse_speed_hint("Song (Sped Up)"), Some(1.25));
        assert_eq!(parse_speed_hint("Song (Nightcore)"), Some(1.25));
        assert_eq!(parse_speed_hint("某某 加速版"), Some(1.2));
        assert_eq!(parse_speed_hint("晴天 周杰伦"), None);
        assert_eq!(parse_speed_hint("某某 1.0x"), None);
        assert_eq!(parse_speed_hint("某某 0.3x"), None);
        assert_eq!(parse_speed_hint("某某 3x"), None);
        assert_eq!(parse_speed_hint(""), None);
        // 数字倍速优先于文本提示：标题里同时出现两者时取先出现的
        assert_eq!(parse_speed_hint("0.8x 慢速版"), Some(0.8));
        assert_eq!(parse_speed_hint("慢速 0.9x"), Some(0.8));
    }

    #[test]
    fn keeps_scale_one_when_timeline_is_close_or_untrusted() {
        let close = vec![(10.0, "a".to_string()), (100.0, "b".to_string())];
        assert_eq!(lyric_scale_for("0.8x", 105.0, &close), 1.0); // 偏差 4.8% < 8%
        assert_eq!(lyric_scale_for("0.8x", 0.0, &close), 1.0); // 时长未知
        assert_eq!(lyric_scale_for("0.8x", 10.0, &close), 1.0); // 时长太短不可信
        let wrong_song = vec![(10.0, "a".to_string()), (20.0, "b".to_string())];
        assert_eq!(lyric_scale_for("0.8x", 234.0, &wrong_song), 1.0); // 系数 11.7 超上限 = 错词
        assert_eq!(lyric_scale_for("0.8x", 234.0, &[]), 1.0);
    }

    // ------------------------------------------------ 歌词选择 / 偏移持久化

    #[test]
    fn user_lyric_keys_are_user_scoped() {
        // 退出登录 / 换账号时 clear_user_storage 会按 `ty_user_` 前缀清掉
        assert!(PICK_KEY.starts_with("ty_user_"));
        assert!(OFFSET_MAP_KEY.starts_with("ty_user_"));
        assert!(crate::util::is_user_scoped_ls_key(PICK_KEY));
        assert!(crate::util::is_user_scoped_ls_key(OFFSET_MAP_KEY));
        assert_ne!(PICK_KEY, OFFSET_MAP_KEY);
    }

    #[test]
    fn str_map_roundtrip_and_missing_key() {
        let raw = "[00:01.00]晴天\n[00:05.00]故事的小黄花";
        let m = map_put_str_capped("", "t1", raw, PICK_CAP);
        assert_eq!(map_get_str(&m, "t1").as_deref(), Some(raw));
        // 缺键 → None
        assert_eq!(map_get_str(&m, "t2"), None);
        assert_eq!(map_get_str("{}", "t1"), None);
        assert_eq!(map_get_str(&m, ""), None);
        // 再写一条不影响已有键
        let m = map_put_str_capped(&m, "t2", "[00:02.00]七里香", PICK_CAP);
        assert_eq!(map_get_str(&m, "t1").as_deref(), Some(raw));
        assert_eq!(map_get_str(&m, "t2").as_deref(), Some("[00:02.00]七里香"));
        // 覆盖同一键只留一条
        let m = map_put_str_capped(&m, "t1", "[00:03.00]新词", PICK_CAP);
        assert_eq!(map_get_str(&m, "t1").as_deref(), Some("[00:03.00]新词"));
        assert_eq!(map_get_str(&m, "t2").as_deref(), Some("[00:02.00]七里香"));
        // 值里的引号 / 反斜杠 / 换行 / 中文都能往返
        let tricky = "第一行 \"引号\" \\ 反斜杠\n第二行 🎵";
        let m = map_put_str_capped(&m, "t3", tricky, PICK_CAP);
        assert_eq!(map_get_str(&m, "t3").as_deref(), Some(tricky));
        // 序列化结果是合法 JSON 对象
        let v: serde_json::Value = serde_json::from_str(&m).expect("必须是合法 JSON");
        assert!(v.is_object());
    }

    #[test]
    fn str_map_tolerates_invalid_json_and_wrong_types() {
        for bad in ["", "not json", "{", "[]", "\"x\"", "null", "123"] {
            assert_eq!(map_get_str(bad, "t1"), None, "非法输入应返回 None: {bad:?}");
            let m = map_put_str_capped(bad, "t1", "lrc", 10);
            assert_eq!(map_get_str(&m, "t1").as_deref(), Some("lrc"));
        }
        // 值是数字 / null / 对象时不当作字符串
        assert_eq!(map_get_str(r#"{"t1":123,"t2":null,"t3":{}}"#, "t1"), None);
        assert_eq!(map_get_str(r#"{"t1":123,"t2":null,"t3":{}}"#, "t2"), None);
        assert_eq!(map_get_str(r#"{"t1":123,"t2":null,"t3":{}}"#, "t3"), None);
        // 空键不写入
        assert_eq!(map_put_str_capped("", "", "x", 10), "{}");
    }

    #[test]
    fn str_map_cap_evicts_earliest_inserted() {
        let mut m = String::new();
        for (i, k) in ["a", "b", "c"].iter().enumerate() {
            m = map_put_str_capped(&m, k, &format!("v{i}"), 3);
        }
        assert_eq!(m, r#"{"a":"v0","b":"v1","c":"v2"}"#);
        // 第 4 条挤掉最早插入的 a
        m = map_put_str_capped(&m, "d", "v3", 3);
        assert_eq!(map_get_str(&m, "a"), None);
        assert_eq!(map_get_str(&m, "b").as_deref(), Some("v1"));
        assert_eq!(map_get_str(&m, "c").as_deref(), Some("v2"));
        assert_eq!(map_get_str(&m, "d").as_deref(), Some("v3"));
        assert_eq!(m, r#"{"b":"v1","c":"v2","d":"v3"}"#);
        // 更新已有键会刷新其顺序：更新 b 后再塞 e，淘汰的是 c 而不是 b
        m = map_put_str_capped(&m, "b", "v1b", 3);
        m = map_put_str_capped(&m, "e", "v4", 3);
        assert_eq!(map_get_str(&m, "b").as_deref(), Some("v1b"));
        assert_eq!(map_get_str(&m, "c"), None);
        assert_eq!(map_get_str(&m, "d").as_deref(), Some("v3"));
        assert_eq!(map_get_str(&m, "e").as_deref(), Some("v4"));
        // 容量 0 → 空对象
        assert_eq!(map_put_str_capped(r#"{"a":"1"}"#, "b", "2", 0), "{}");
    }

    #[test]
    fn f64_map_roundtrip_missing_and_invalid() {
        let m = map_put_f64_capped("", "t1", 1.5, OFFSET_CAP);
        assert_eq!(map_get_f64(&m, "t1"), Some(1.5));
        let m = map_put_f64_capped(&m, "t1", -2.5, OFFSET_CAP);
        assert_eq!(map_get_f64(&m, "t1"), Some(-2.5));
        let m = map_put_f64_capped(&m, "t2", 0.0, OFFSET_CAP);
        assert_eq!(map_get_f64(&m, "t2"), Some(0.0));
        assert_eq!(map_get_f64(&m, "missing"), None);
        assert_eq!(map_get_f64(&m, ""), None);
        // 非法 JSON / 非对象 / 类型不符 → 容错
        for bad in ["", "oops", "[1,2]", "null"] {
            assert_eq!(map_get_f64(bad, "t1"), None);
            let m = map_put_f64_capped(bad, "t1", 1.0, 10);
            assert_eq!(map_get_f64(&m, "t1"), Some(1.0));
        }
        assert_eq!(map_get_f64(r#"{"t1":"1.5","t2":null,"t3":[1]}"#, "t1"), None);
        assert_eq!(map_get_f64(r#"{"t1":"1.5","t2":null,"t3":[1]}"#, "t2"), None);
        assert_eq!(map_get_f64(r#"{"t1":"1.5","t2":null,"t3":[1]}"#, "t3"), None);
        // 非有限数不写入
        let m = map_put_f64_capped(r#"{"a":1}"#, "b", f64::NAN, 10);
        assert_eq!(map_get_f64(&m, "b"), None);
        assert_eq!(map_get_f64(&m, "a"), Some(1.0));
        assert_eq!(map_put_f64_capped("", "", 1.0, 10), "{}");
    }

    #[test]
    fn f64_map_cap_evicts_earliest_inserted() {
        let mut m = String::new();
        for i in 0..4 {
            m = map_put_f64_capped(&m, &format!("k{i}"), i as f64, 3);
        }
        assert_eq!(map_get_f64(&m, "k0"), None);
        assert_eq!(map_get_f64(&m, "k1"), Some(1.0));
        assert_eq!(map_get_f64(&m, "k2"), Some(2.0));
        assert_eq!(map_get_f64(&m, "k3"), Some(3.0));
        assert_eq!(m, r#"{"k1":1.0,"k2":2.0,"k3":3.0}"#);
        // 更新旧键刷新顺序后，再插入淘汰下一个最早键
        m = map_put_f64_capped(&m, "k1", 10.0, 3);
        m = map_put_f64_capped(&m, "k4", 4.0, 3);
        assert_eq!(map_get_f64(&m, "k1"), Some(10.0));
        assert_eq!(map_get_f64(&m, "k2"), None);
        assert_eq!(map_get_f64(&m, "k3"), Some(3.0));
        assert_eq!(map_get_f64(&m, "k4"), Some(4.0));
        assert_eq!(map_put_f64_capped(r#"{"a":1}"#, "b", 2.0, 0), "{}");
    }

    #[test]
    fn offset_choice_uses_track_value_clamped_or_global_default() {
        // 有曲目值 → 用它，并 clamp 到 ±OFFSET_LIMIT
        assert_eq!(offset_or_default(Some(3.0), 8.0), 3.0);
        assert_eq!(offset_or_default(Some(99.0), 0.0), OFFSET_LIMIT);
        assert_eq!(offset_or_default(Some(-99.0), 0.0), -OFFSET_LIMIT);
        // 无曲目值 → 全局默认（同样 clamp）
        assert_eq!(offset_or_default(None, 4.5), 4.5);
        assert_eq!(offset_or_default(None, -50.0), -OFFSET_LIMIT);
        assert_eq!(offset_or_default(Some(f64::NAN), 2.0), 2.0);
        assert_eq!(offset_or_default(None, f64::INFINITY), 0.0);
    }

    // ------------------------------------------------ 歌词速度倍率（快慢速）

    #[test]
    fn rate_key_is_user_scoped() {
        assert_eq!(RATE_KEY, "ty_user_lyric_rate_v1");
        assert!(RATE_KEY.starts_with("ty_user_"));
        assert!(crate::util::is_user_scoped_ls_key(RATE_KEY));
        assert_ne!(RATE_KEY, PICK_KEY);
        assert_ne!(RATE_KEY, OFFSET_MAP_KEY);
    }

    #[test]
    fn rate_encode_decode_clamps_and_rounds() {
        // 原速与正常范围
        assert_eq!(encode_rate(RATE_DEFAULT), 1.0);
        assert_eq!(encode_rate(0.8), 0.8);
        assert_eq!(encode_rate(1.25), 1.25);
        // 范围 clamp 到 0.5~2.0
        assert_eq!(encode_rate(0.1), RATE_MIN);
        assert_eq!(encode_rate(RATE_MIN - 0.01), RATE_MIN);
        assert_eq!(encode_rate(9.0), RATE_MAX);
        assert_eq!(encode_rate(RATE_MAX + 0.01), RATE_MAX);
        // 步进 0.01 四舍五入
        assert_eq!(encode_rate(1.004), 1.0);
        assert_eq!(encode_rate(1.006), 1.01);
        assert_eq!(encode_rate(0.994), 0.99);
        // 非有限值回落 1.0
        assert_eq!(encode_rate(f64::NAN), 1.0);
        assert_eq!(encode_rate(f64::INFINITY), 1.0);
        assert_eq!(encode_rate(f64::NEG_INFINITY), 1.0);
        // decode：None / 非法 → 1.0，有值 → 同 encode
        assert_eq!(decode_rate(None), 1.0);
        assert_eq!(decode_rate(Some(f64::NAN)), 1.0);
        assert_eq!(decode_rate(Some(0.75)), 0.75);
        assert_eq!(decode_rate(Some(5.0)), RATE_MAX);
        assert_eq!(decode_rate(Some(-1.0)), RATE_MIN);
        assert_eq!(RATE_STEP, 0.01);
    }

    #[test]
    fn effective_scale_multiplies_auto_by_rate() {
        assert_eq!(effective_scale(1.0, 1.0), 1.0);
        assert!((effective_scale(0.78, 0.8) - 0.78 * 0.8).abs() < 1e-9);
        // 0.8x 慢放版自动压到 0.78 后，若手动再填 0.80 会叠成 0.624（双重缩放）
        assert!((effective_scale(0.78, 0.8) - 0.624).abs() < 1e-9);
        assert!((effective_scale(1.0, 1.25) - 1.25).abs() < 1e-9);
        // 自动缩放非法按 1.0；倍率一律走 encode_rate
        assert_eq!(effective_scale(f64::NAN, 1.0), 1.0);
        assert_eq!(effective_scale(0.0, 1.25), 1.25);
        assert_eq!(effective_scale(-2.0, 0.75), 0.75);
        assert_eq!(effective_scale(1.0, 99.0), RATE_MAX);
        assert_eq!(effective_scale(1.0, f64::NAN), 1.0);
    }

    #[test]
    fn rate_map_roundtrip_missing_invalid_and_cap() {
        let mut m = map_put_f64_capped("", "t1", 0.8, RATE_CAP);
        assert_eq!(map_get_f64(&m, "t1"), Some(0.8));
        m = map_put_f64_capped(&m, "t1", 1.25, RATE_CAP);
        assert_eq!(map_get_f64(&m, "t1"), Some(1.25));
        assert_eq!(map_get_f64(&m, "missing"), None);
        // 非法 JSON 容错：读取 None，写入重建合法 map
        for bad in ["", "oops", "{", "[]", "null"] {
            assert_eq!(map_get_f64(bad, "t1"), None);
            let rebuilt = map_put_f64_capped(bad, "t1", 1.5, RATE_CAP);
            assert_eq!(map_get_f64(&rebuilt, "t1"), Some(1.5));
        }
        // 非数值类型不误读
        assert_eq!(map_get_f64(r#"{"t1":"0.8","t2":true}"#, "t1"), None);
        assert_eq!(map_get_f64(r#"{"t1":"0.8","t2":true}"#, "t2"), None);
        // 超过容量淘汰最早插入
        let mut capped = String::new();
        for i in 0..RATE_CAP + 2 {
            capped = map_put_f64_capped(&capped, &format!("k{i}"), 1.0, RATE_CAP);
        }
        assert_eq!(map_get_f64(&capped, "k0"), None);
        assert_eq!(map_get_f64(&capped, "k1"), None);
        assert_eq!(map_get_f64(&capped, "k2"), Some(1.0));
        assert_eq!(map_get_f64(&capped, &format!("k{}", RATE_CAP + 1)), Some(1.0));
    }

    #[test]
    fn rate_scales_position_and_seek_inverse() {
        // 最终缩放 = 自动缩放 × 手动倍率；点行 seek 是 tick 的逆运算
        let scale = effective_scale(0.8, 0.8);
        assert!((scale - 0.64).abs() < 1e-9);
        let off = 1.5;
        let t = 42.0;
        // 逆运算：t = (playhead + offset) * scale → playhead = t / scale - offset
        let playhead = t / scale - off;
        assert!((lyric_pos(playhead, scale, off) - t).abs() < 1e-9);
        // 偏移是播放秒：同一 offset 下，任何缩放的总平移量保持一致
        assert!((lyric_pos(10.0, scale, off) - lyric_pos(10.0 + off, scale, 0.0)).abs() < 1e-9);
        // 倍率 > 1 时歌词更快：相同播放头映射到更靠后的歌词位置
        let fast = lyric_pos(10.0, effective_scale(1.0, 1.5), 0.0);
        let slow = lyric_pos(10.0, effective_scale(1.0, 0.5), 0.0);
        assert!((fast - 15.0).abs() < 1e-9);
        assert!((slow - 5.0).abs() < 1e-9);
    }

    // ------------------------------------------------ 双语歌词

    #[test]
    fn picks_online_trans_from_supported_keys() {
        let v = json!({"lyric": "[00:01.00]晴天", "trans": "[00:01.00]Sunny"});
        assert_eq!(pick_online_trans(&v), "[00:01.00]Sunny");
        // trans 为空时兼容 tlyric / translated
        let v = json!({"trans": "", "tlyric": "[00:01.00]T", "translated": "[00:01.00]X"});
        assert_eq!(pick_online_trans(&v), "[00:01.00]T");
        let v = json!({"translated": "[00:01.00]X"});
        assert_eq!(pick_online_trans(&v), "[00:01.00]X");
        assert_eq!(pick_online_trans(&json!({"lyric": "x"})), "");
        assert_eq!(pick_online_trans(&json!({"trans": "   "})), "");
        // 翻译不抢占主歌词：主歌词为空时旧逻辑仍兜底 trans（保持兼容）
        let v = json!({"lyric": "", "trans": "[00:01.00]Sunny"});
        assert_eq!(pick_online_lyric(&v), "[00:01.00]Sunny");
    }

    #[test]
    fn parses_trans_lrc_and_aligns_within_tolerance() {
        let trans = parse_trans("[00:01.00]Sunny\n[00:05.00]Little yellow flower\n");
        assert_eq!(trans.len(), 2);
        assert_eq!(trans[0], (1.0, "Sunny".to_string()));
        // 同一时间戳
        assert_eq!(trans_at(&trans, 1.0).as_deref(), Some("Sunny"));
        // 最近且在 ±0.3s 内
        assert_eq!(trans_at(&trans, 1.25).as_deref(), Some("Sunny"));
        assert_eq!(trans_at(&trans, 4.75).as_deref(), Some("Little yellow flower"));
        assert_eq!(trans_at(&trans, 5.3).as_deref(), Some("Little yellow flower"));
        // 超出 ±0.3s → 不显示
        assert_eq!(trans_at(&trans, 1.31), None);
        assert_eq!(trans_at(&trans, 5.31), None);
        assert_eq!(trans_at(&trans, 3.0), None);
        // 多条都在容差内时取最近的一条
        let dense = vec![
            (1.0, "near".to_string()),
            (1.2, "nearer".to_string()),
            (1.3, "" .to_string()),
        ];
        assert_eq!(trans_at(&dense, 1.19).as_deref(), Some("nearer"));
        // 空翻译 / 空文本 / 非有限时间不 panic、不命中
        assert_eq!(trans_at(&[], 1.0), None);
        assert_eq!(trans_at(&trans, f64::NAN), None);
        let blank = vec![(1.0, "   ".to_string()), (f64::NAN, "x".to_string())];
        assert_eq!(trans_at(&blank, 1.0), None);
        // 空文本解析为空表
        assert!(parse_trans("").is_empty());
        assert!(parse_trans("   \n ").is_empty());
    }

    // ------------------------------------------------ 作用范围（本曲 / 全部）

    #[test]
    fn global_rate_key_and_scope_defaults() {
        assert_eq!(GLOBAL_RATE_KEY, "ty_lyric_rate_global");
        assert_ne!(GLOBAL_RATE_KEY, RATE_KEY);
        assert_ne!(GLOBAL_RATE_KEY, OFFSET_KEY);
        // 全局速度与全局偏移一样属于设备级偏好，不随换账号清理
        assert!(!crate::util::is_user_scoped_ls_key(GLOBAL_RATE_KEY));
        assert_eq!(LyricScope::default(), LyricScope::Track);
        assert_eq!(LyricScope::Track.label(), "本曲");
        assert_eq!(LyricScope::All.label(), "全部");
        assert_ne!(LyricScope::Track.hint(), LyricScope::All.hint());
    }

    #[test]
    fn global_rate_fallback_and_track_override_priority() {
        // 无按曲目记录 → 回退全局速度（并 clamp 到合法范围）
        assert_eq!(rate_or_default(None, 0.8), 0.8);
        assert_eq!(rate_or_default(None, 9.0), RATE_MAX);
        assert_eq!(rate_or_default(None, f64::NAN), RATE_DEFAULT);
        // 按曲目有记录 → 优先按曲目值
        assert_eq!(rate_or_default(Some(1.25), 0.8), 1.25);
        // 非有限按曲目值视为无记录 → 回退全局
        assert_eq!(rate_or_default(Some(f64::NAN), 0.8), 0.8);
    }

    #[test]
    fn rate_scope_all_applies_to_other_tracks_and_track_scope_keeps_global() {
        // t1 先有按曲目覆盖 1.25，全局 0.80
        let map = map_put_f64_capped("", "t1", 1.25, RATE_CAP);
        assert_eq!(rate_or_default(map_get_f64(&map, "t1"), 0.8), 1.25);
        // scope=Track 步进 t2 +0.10：t2 有效值 0.80 → 0.90，只写 map；t1 与全局不变
        let (map_t, global_t) = rate_scoped_state(&map, "t2", 0.10, LyricScope::Track, 0.8);
        assert_eq!(global_t, 0.8);
        assert_eq!(rate_or_default(map_get_f64(&map_t, "t1"), global_t), 1.25);
        assert_eq!(rate_or_default(map_get_f64(&map_t, "t2"), global_t), 0.9);
        // scope=All 步进 +0.05：全局 0.80→0.85，t1 覆盖 1.25→1.30，各曲差异（0.45）保留
        let (map_a, global_a) = rate_scoped_state(&map, "t1", 0.05, LyricScope::All, 0.8);
        assert_eq!(global_a, 0.85);
        assert_eq!(map_get_f64(&map_a, "t1"), Some(1.3));
        assert_eq!(rate_or_default(map_get_f64(&map_a, "t1"), global_a), 1.3);
        // 没有覆盖的 t2 回退到新全局值
        assert_eq!(rate_or_default(map_get_f64(&map_a, "t2"), global_a), 0.85);
        // 直接设值 scope=All：全部统一为目标值并清空所有按曲目覆盖
        let (map_s, global_s) =
            rate_scoped_set_state(&map, "t1", 0.75, LyricScope::All, 0.8);
        assert_eq!(global_s, 0.75);
        assert_eq!(map_s, "{}");
        assert_eq!(rate_or_default(map_get_f64(&map_s, "t1"), global_s), 0.75);
        assert_eq!(rate_or_default(map_get_f64(&map_s, "t2"), global_s), 0.75);
        // 步进 scope=All 时超界的覆盖也 clamp 到 RATE_MAX
        let high = map_put_f64_capped("", "t1", RATE_MAX, RATE_CAP);
        let (map_c, global_c) = rate_scoped_state(&high, "t1", 0.5, LyricScope::All, 1.99);
        assert_eq!(global_c, RATE_MAX);
        assert_eq!(map_get_f64(&map_c, "t1"), Some(RATE_MAX));
    }

    #[test]
    fn offset_scope_all_applies_to_other_tracks_and_track_scope_keeps_global() {
        let mut map = map_put_f64_capped("", "t1", 1.5, OFFSET_CAP);
        map = map_put_f64_capped(&map, "t4", 0.5, OFFSET_CAP);
        // scope=Track 步进 t2 +0.5：t2 有效值 = 全局 2.0 → 2.5，只写按曲目覆盖
        let (map_t, global_t) = offset_scoped_state(&map, "t2", 0.5, LyricScope::Track, 2.0);
        assert_eq!(global_t, 2.0);
        assert_eq!(offset_or_default(map_get_f64(&map_t, "t1"), global_t), 1.5);
        assert_eq!(offset_or_default(map_get_f64(&map_t, "t4"), global_t), 0.5);
        assert_eq!(offset_or_default(map_get_f64(&map_t, "t2"), global_t), 2.5);
        // scope=All 步进 +1.0：全局 2.0→3.0；t1 1.5→2.5、t4 0.5→1.5（各曲差异保留）
        let (map_a, global_a) = offset_scoped_state(&map, "t1", 1.0, LyricScope::All, 2.0);
        assert_eq!(global_a, 3.0);
        assert_eq!(map_get_f64(&map_a, "t1"), Some(2.5));
        assert_eq!(map_get_f64(&map_a, "t4"), Some(1.5));
        // 没有覆盖的 t2 回退到新全局值
        assert_eq!(offset_or_default(map_get_f64(&map_a, "t2"), global_a), 3.0);
        // 直接设值 scope=All：全部统一为目标值并清空所有按曲目覆盖
        let (map_s, global_s) =
            offset_scoped_set_state(&map, "t1", 3.0, LyricScope::All, 2.0);
        assert_eq!(global_s, 3.0);
        assert_eq!(map_s, "{}");
        assert_eq!(offset_or_default(map_get_f64(&map_s, "t1"), global_s), 3.0);
        assert_eq!(offset_or_default(map_get_f64(&map_s, "t2"), global_s), 3.0);
        // 归零（直接设值 0.0）同样统一所有歌曲
        let (_, g0) = offset_scoped_set_state(&map, "t1", 0.0, LyricScope::All, 2.0);
        assert_eq!(g0, 0.0);
        // 超限值 clamp：全局与已有覆盖分别夹到 ±OFFSET_LIMIT
        let (map_c, g) = offset_scoped_state(&map, "t1", 99.0, LyricScope::All, 0.0);
        assert_eq!(g, OFFSET_LIMIT);
        assert_eq!(map_get_f64(&map_c, "t1"), Some(OFFSET_LIMIT));
        assert_eq!(map_get_f64(&map_c, "t4"), Some(OFFSET_LIMIT));
    }

    #[test]
    fn map_remove_f64_removes_only_target_and_keeps_order() {
        let m = r#"{"a":1.0,"b":2.0,"c":3.0}"#;
        assert_eq!(map_remove_f64(m, "b"), r#"{"a":1.0,"c":3.0}"#);
        assert_eq!(map_remove_f64(m, "missing"), m);
        assert_eq!(map_remove_f64("oops", "a"), "{}");
        assert_eq!(map_remove_f64(m, ""), m);
    }
}
