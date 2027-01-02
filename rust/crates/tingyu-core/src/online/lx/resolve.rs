//! 取链调度：多脚本并发、波浪推进、降级、统计。
//!
//! # 为什么是这个形状
//!
//! 一个源上可能启用十几个脚本，它们成功率差异极大，而每次取链都是外部 HTTP。
//! 旧版是「一个脚本一个脚本串行试」，最坏情况要等十几个 8s 超时。这里改成：
//!
//! * **波浪**：一波并发 [`LxConfig::wave`] 个，取「序号最小且成功」的那个
//!   （序号小 = 成功率高的），保证结果确定、又不被最慢的脚本拖住；
//! * **预算**：总预算用完就停，绝不无限试；每个脚本的超时取配置的
//!   [`super::LxConfig::attempt_timeout`]，且不超过预算剩余；
//! * **廉价模式**：只试前 [`LxConfig::cheap_top`] 个（播放器要快），
//!   失败再让调用方决定要不要全量重试；
//! * **能力缺口**：引擎报「不支持的特性」时记录并跳过该脚本；
//! * **统计**：成功/失败都记，脚本自己会沉浮（排序权用成功率）。
//!
//! 超时**不计入失败统计**：网络慢不该让脚本背锅，否则一次网络抖动就能把
//! 好脚本压到队尾；但超时会进短冷却，让后续「廉价快试」先绕开它，
//! 全量阶段仍会重新尝试（不丢脚本）。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::online::budget::Budget;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};
use crate::online::memo::Link;
use crate::online::stream::LinkMeta;

use super::fetch::mirror_url;
use super::host_api::{stage, HostRequest, HostResponse};
use super::types::{
    join_singer, music_aliases, music_id, normalize_quality, pick_quality, pick_quality_smooth,
    result_url, LxAction, MusicInfo, ScriptSource,
};
use super::{attempt_timeout, EnabledScript, LxConfig};

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 超时错误文案（与旧版一致，前端按这个文案区分「慢」和「没有」）。
pub const ERR_TIMEOUT: &str = "自定义源超时";
/// 预算用完的错误文案。
pub const ERR_NO_BUDGET: &str = "取链预算用完";
/// 预算低于这个值就不再开新一波。
pub const MIN_WAVE_BUDGET: Duration = Duration::from_millis(500);
/// 早退宽限：某个脚本成功后，最多再等这么久让序号更小的脚本返回；
/// 超过就立即采用当前最优成功结果，不再陪慢脚本等满单脚本超时（默认 8s）。
pub const EARLY_RETURN_GRACE: Duration = Duration::from_millis(250);

/// 取链所需的宿主能力。抽成 trait 是为了让调度逻辑能脱离 JS 引擎单测。
pub trait LxHost: Send + Sync {
    /// 某个源上启用中的脚本（已按成功率/排序权排好）。
    fn enabled_for(&self, source: &str) -> OnlineResult<Vec<EnabledScript>>;

    /// 某个脚本在某个源上的声明（取 qualitys 用）。
    fn source_decl(&self, script_id: &str, source: &str) -> Option<ScriptSource>;

    /// 调脚本。
    fn invoke<'a>(
        &'a self,
        script: &'a EnabledScript,
        req: HostRequest,
        timeout: Duration,
    ) -> BoxFut<'a, OnlineResult<HostResponse>>;

    /// 判直链能不能整首播。
    fn check_playable<'a>(
        &'a self,
        url: &'a str,
        duration_sec: i64,
        budget: &'a Budget,
    ) -> BoxFut<'a, OnlineResult<LinkMeta>>;

    /// 记一次成功/失败。
    fn record(&self, script_id: &str, source: &str, ok: bool);

    /// 该脚本在这个源上是否处于失败冷却期（默认不冷却，测试宿主用）。
    fn script_cooling(&self, _script_id: &str, _source: &str) -> bool {
        false
    }

    /// 记一次脚本短冷却（明确失败与超时都算；超时仍不计入失败统计）。
    fn cool_script(&self, _script_id: &str, _source: &str) {}

    /// 直链码率门槛（kbps，`0` = 不判）。
    ///
    /// 判据本身放在 `try_script` 里用 [`super::preview_verdict`] 判一次，
    /// `check_playable` 只负责探测（能不能连、多大、什么类型）。默认值与
    /// `DEFAULT_MIN_KBPS` 一致；`LxEngine` 用 `cfg.min_kbps`（`SY_PREVIEW_MIN_KBPS`）覆盖。
    fn floor_kbps(&self) -> f64 {
        super::DEFAULT_MIN_KBPS
    }
}

/// 一次取链请求。
#[derive(Debug, Clone, Default)]
pub struct LinkQuery {
    pub source: String,
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    /// 秒；0 表示未知（跳过码率判据）。
    pub duration: i64,
    /// `auto` / `flac` / `320k` / `128k`。
    pub quality: String,
    /// 廉价模式：只试前几个脚本。
    pub cheap: bool,
    /// 固定顺序：只按用户排序权（rank 升序 → id）排，忽略成功率统计。
    pub fixed_order: bool,
    /// 只用排最前的脚本：每个平台只尝试排序第 1 的脚本。
    pub top_only: bool,
    /// 流畅优先（试听/播放链路的自动音质）：选脚本声明的最低档，拿到可用链接即收，
    /// 不再为更高档位继续等全量脚本补位。
    pub smooth: bool,
    /// 音质优先：不按脚本序号早退，遍历本平台全部启用脚本，按实测档位/码率选最高。
    /// 播放取源开启；搜索试听等仍保持默认的“先到先得”。
    pub prefer_highest: bool,
}

impl LinkQuery {
    pub fn new(source: &str, id: &str, name: &str, singer: &str) -> Self {
        LinkQuery {
            source: source.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            quality: "auto".to_string(),
            ..Default::default()
        }
    }

    pub fn with_duration(mut self, sec: i64) -> Self {
        self.duration = sec;
        self
    }

    pub fn with_quality(mut self, q: &str) -> Self {
        self.quality = q.to_string();
        self
    }

    pub fn cheap(mut self) -> Self {
        self.cheap = true;
        self
    }

    pub fn with_fixed_order(mut self, on: bool) -> Self {
        self.fixed_order = on;
        self
    }

    pub fn with_top_only(mut self, on: bool) -> Self {
        self.top_only = on;
        self
    }

    pub fn with_prefer_highest(mut self, on: bool) -> Self {
        self.prefer_highest = on;
        self
    }
}

/// 走完整条链：没有记忆就并发试脚本。
pub async fn link_for(
    host: &dyn LxHost,
    cfg: &LxConfig,
    q: &LinkQuery,
    budget: &Budget,
) -> OnlineResult<Link> {
    let mut scripts = host.enabled_for(&q.source)?;
    let total = scripts.len();
    if total == 0 {
        return Err(OnlineError::not_found(format!(
            "{} 上没有启用的自定义源脚本",
            q.source
        )));
    }
    // 固定顺序：忽略成功率统计，只按用户排序权（rank<=0 排最后）→ id 排。
    // 这样脚本顺序不会因取链成败自己跳动（「各平台优先匹配顺序」面板也随之稳定）。
    if q.fixed_order {
        scripts.sort_by(|a, b| {
            let ra = if a.rank <= 0 { i32::MAX / 2 } else { a.rank };
            let rb = if b.rank <= 0 { i32::MAX / 2 } else { b.rank };
            ra.cmp(&rb).then_with(|| a.id.cmp(&b.id))
        });
    }
    // 只用排最前的脚本：在过滤冷却之前截断，选的就是用户看到的第 1 个脚本；
    // 它若在失败冷却中，下面会直接报「刚失败过」，不会悄悄换成第 2 个。
    if q.top_only {
        scripts.truncate(1);
    }
    // 声明里没写 musicUrl 的脚本：不调用、不计失败统计、不进冷却，直接从池里
    // 剔除并把原因记进错误明细（用户核对「为什么没试某个脚本」时能看到）。
    let mut skipped: Vec<String> = Vec::new();
    scripts.retain(|s| match host.source_decl(&s.id, &s.source) {
        Some(decl) if !decl.supports(LxAction::MusicUrl) => {
            skipped.push(format!(
                "{}（{}）未声明 musicUrl，未尝试",
                s.name, s.id
            ));
            false
        }
        _ => true,
    });
    if scripts.is_empty() {
        let detail = if skipped.is_empty() {
            "所有自定义源脚本都没能给出直链".to_string()
        } else {
            skipped.join("；")
        };
        return Err(OnlineError::not_found(format!(
            "{} 取链失败：{}",
            q.name, detail
        )));
    }
    // 健康度熔断：冷却中的脚本（持久统计熔断或 20 秒短冷却）排到最后，
    // 让健康脚本先占并发波次和预算；**不丢弃**，全量阶段仍会兜底重试，
    // 避免死脚本每个都吃满 8 秒把预算拖光。top_only 保持「用户指定的第 1 个」语义。
    if !q.top_only {
        let mut healthy = Vec::with_capacity(scripts.len());
        let mut cooling = Vec::new();
        for s in scripts.drain(..) {
            if s.cooling || host.script_cooling(&s.id, &s.source) {
                cooling.push(s);
            } else {
                healthy.push(s);
            }
        }
        healthy.extend(cooling);
        scripts = healthy;
    }
    // 失败短冷却只用于「廉价快试」阶段：连续播放时先跳过刚失败的脚本，快速出结果。
    // 全量阶段与 top_only 永远不跳过冷却中的脚本 —— 用户点重试、以及廉价阶段失败后
    // 的全量补位，都必须把每个脚本真正试一遍（廉价阶段失败的脚本在全量阶段要重试）。
    let cheap_mode = q.cheap && !q.top_only && !q.prefer_highest;
    if cheap_mode {
        scripts.retain(|s| !s.cooling && !host.script_cooling(&s.id, &s.source));
        if scripts.is_empty() {
            return Err(OnlineError::network(format!(
                "{} 的自定义源脚本刚失败过，稍后再试（{} 秒内不重复尝试）",
                q.source,
                super::SCRIPT_COOLDOWN_TTL.as_secs()
            )));
        }
    }
    let limit = if q.top_only {
        scripts.len().min(1)
    } else if q.cheap && !q.prefer_highest {
        cfg.cheap_top.min(scripts.len())
    } else {
        scripts.len()
    };
    let pool = &scripts[..limit];

    let want = if q.smooth { 0 } else { wanted_tier(&q.quality) };
    let prefer_highest = q.prefer_highest && !q.smooth;
    let mut errors: Vec<String> = skipped;
    // 实测不达标（例如要无损却只拿到 128k mp3）的结果先记着：继续在剩余预算里
    // 找达标的直链；全都没达标时再拿它兜底，避免「宁缺毋滥」变成「干脆播不了」。
    let mut best_degraded: Option<Link> = None;
    // 音质优先模式下的全局最优（跨波保留）：不按序号早退，遍历全部启用脚本。
    let mut overall_best: Option<Link> = None;
    let mut idx = 0usize;
    // 整个 link 阶段的墙钟截止：内嵌引擎首次装载脚本需要宽限期（host 外层
    // `timeout + 9s`），只靠 `attempt_timeout` 会让 20s 的 link_budget 实际拖到
    // 30s 左右，外层再叠跨源/多端点就变成用户干等一两分钟。这里用预算截止时间
    // 与各波结果做 select，到点即收口并如实报告未返回/未尝试的脚本数。
    let deadline = tokio::time::Instant::now() + budget.remaining();
    let mut budget_hit = false;
    while idx < pool.len() {
        if budget.expired() {
            errors.push(format!(
                "{ERR_NO_BUDGET}，预算耗尽未尝试 {} 个脚本",
                pool.len() - idx
            ));
            break;
        }
        if !budget.has(MIN_WAVE_BUDGET) {
            errors.push(format!(
                "{ERR_NO_BUDGET}，预算耗尽未尝试 {} 个脚本",
                pool.len() - idx
            ));
            break;
        }
        let end = (idx + cfg.wave.max(1)).min(pool.len());
        let wave = &pool[idx..end];

        // 一波内并发；用序号标注，好取「最小成功」。
        // 早退：序号更小的候选都已落定（失败）时，当前最小成功就是最终答案，
        // 不再等后面排队的脚本 —— 内嵌引擎单线程派发，等满一波会被慢脚本拖到 60s。
        use futures::stream::{FuturesUnordered, StreamExt};
        let mut futs = FuturesUnordered::new();
        for (offset, script) in wave.iter().enumerate() {
            let timeout = attempt_timeout(cfg, budget);
            futs.push(async move {
                let got = try_script(host, script, q, timeout, budget).await;
                (offset, script, got)
            });
        }

        let mut best: Option<(usize, Link)> = None;
        let mut resolved = vec![false; wave.len()];
        let mut lowest_pending = 0usize;
        let mut cut_by_budget = false;
        let mut settle_degraded = false;
        // 早退宽限的截止时间：第一次拿到成功结果时设置，之后最多再等
        // EARLY_RETURN_GRACE，让序号更小（优先）的 pending 脚本有机会返回。
        let mut grace_deadline: Option<tokio::time::Instant> = None;
        loop {
            let grace = async {
                match grace_deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let mut grace_hit = false;
            let next = tokio::select! {
                biased;
                got = futs.next() => got,
                _ = tokio::time::sleep_until(deadline) => {
                    cut_by_budget = true;
                    None
                }
                _ = grace => {
                    grace_hit = true;
                    None
                }
            };
            if grace_hit {
                // 宽限内没有更靠前的成功返回：采用当前最优成功，直接收口。
                break;
            }
            let Some((offset, script, got)) = next else {
                if cut_by_budget {
                    let pending = resolved.iter().filter(|done| !**done).count();
                    if pending > 0 {
                        errors.push(format!(
                            "{ERR_NO_BUDGET}，预算耗尽：当前波 {pending} 个脚本未返回"
                        ));
                    }
                    if end < pool.len() {
                        errors.push(format!(
                            "{ERR_NO_BUDGET}，预算耗尽未尝试 {} 个脚本",
                            pool.len() - end
                        ));
                    }
                    budget_hit = true;
                }
                break;
            };
            resolved[offset] = true;
            while lowest_pending < resolved.len() && resolved[lowest_pending] {
                lowest_pending += 1;
            }
            match got {
                Ok(link) => {
                    host.record(&script.id, &script.source, true);
                    if prefer_highest {
                        if better_link(&link, overall_best.as_ref()) {
                            overall_best = Some(link);
                        }
                        continue;
                    }
                    let meets = actual_tier(&link.ext, link.kbps as f64)
                        .map(|t| t >= want)
                        .unwrap_or(true);
                    if meets {
                        if best.as_ref().map(|(o, _)| offset < *o).unwrap_or(true) {
                            best = Some((offset, link));
                        }
                    } else if better_link(&link, best_degraded.as_ref()) {
                        best_degraded = Some(link);
                    }
                }
                Err(fail) => {
                    if fail.count {
                        host.record(&script.id, &script.source, false);
                    }
                    if fail.cool {
                        host.cool_script(&script.id, &script.source);
                    }
                    errors.push(fail.msg);
                }
            }
            if prefer_highest {
                // 最高音质优先：不因“已有成功”早退，继续等同波/后续波的全部渠道。
                continue;
            }
            if let Some((bo, _)) = best.as_ref() {
                if lowest_pending > *bo {
                    break;
                }
                if grace_deadline.is_none() {
                    grace_deadline = Some(tokio::time::Instant::now() + EARLY_RETURN_GRACE);
                }
            } else if let Some(deg) = best_degraded.as_ref() {
                // 自动/无损请求拿不到无损时：若当前波剩余脚本与后续脚本都不可能
                // 声明更高档位，就不必等满整链预算，直接用现有最好降级候选。
                let deg_tier = actual_tier(&deg.ext, deg.kbps as f64).unwrap_or(0);
                let pending_better = (0..wave.len())
                    .any(|i| !resolved[i] && declared_tier(host, &wave[i]) > deg_tier)
                    || pool[end..]
                        .iter()
                        .any(|s| declared_tier(host, s) > deg_tier);
                if !pending_better {
                    settle_degraded = true;
                    break;
                }
            }
        }
        if prefer_highest {
            if budget_hit {
                if let Some(link) = overall_best {
                    return Ok(link);
                }
                break;
            }
            idx = end;
            if idx >= pool.len() {
                if let Some(link) = overall_best {
                    return Ok(link);
                }
                break;
            }
            continue;
        }
        if let Some((_, link)) = best {
            return Ok(link);
        }
        if settle_degraded {
            if let Some(link) = best_degraded {
                return Ok(link);
            }
        }
        if budget_hit {
            break;
        }
        idx = end;
    }
    if let Some(link) = best_degraded {
        return Ok(link);
    }

    if errors.is_empty() {
        errors.push("所有自定义源脚本都没能给出直链".to_string());
    }
    Err(OnlineError::not_found(format!(
        "{} 取链失败：{}",
        q.name,
        errors.join("；")
    )))
}

/// 探测到的长度按时长折算出的码率（kbps；无法判断为 0）。
fn kbps_of(meta: &crate::online::stream::LinkMeta, dur: i64) -> i64 {
    let v = meta.bitrate_kbps(dur);
    if v.is_finite() && v > 0.0 {
        v.round() as i64
    } else {
        0
    }
}

/// 实测音质档位：3 无损 / 2 ≥256kbps / 1 ≥150kbps / 0 更低。
/// 码率未知（时长未知）时返回 `None`：无法判断就不拦。
pub fn actual_tier(ext: &str, kbps: f64) -> Option<u8> {
    let e = ext.trim().to_ascii_lowercase();
    if matches!(
        e.as_str(),
        "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf"
    ) {
        // 无损容器本身已足够判定档位；时长未知导致码率探测不到也不影响。
        return Some(3);
    }
    if !(kbps > 0.0) {
        return None;
    }
    if kbps >= 500.0 {
        Some(3)
    } else if kbps >= 256.0 {
        Some(2)
    } else if kbps >= 150.0 {
        Some(1)
    } else {
        Some(0)
    }
}

/// 请求音质对应的目标档位。
/// `flac`/`lossless` 等要求无损；`320k` 要求 ≥256k；`auto` 取 2（先收下高码率有损，
/// 能拿到无损再升级）——对应「音源要取最好的」这条通用规则。
pub fn wanted_tier(quality: &str) -> u8 {
    match quality.trim().to_ascii_lowercase().as_str() {
        "flac" | "flac24bit" | "lossless" | "hires" | "hi-res" | "24bit" | "无损" => 3,
        "320k" => 2,
        "192k" => 1,
        "128k" => 0,
        // auto / 空：优先最高可用音质（无损优先，降级由 best_degraded 兜底）。
        _ => 3,
    }
}

/// 两个「不达标」候选谁更好：先看实测档位，再看码率。
fn link_quality_rank(l: &Link) -> (u8, i64) {
    let tier = actual_tier(&l.ext, l.kbps as f64).unwrap_or_else(|| {
        // 码率未知时退而参考脚本声明的 quality（脚本可能只给标签、不给可探时长）。
        match l.quality.trim().to_ascii_lowercase().as_str() {
            "flac24bit" | "flac" | "lossless" | "hires" | "hi-res" | "24bit" | "无损" => 3,
            "320k" | "320" | "hq" | "high" => 2,
            "192k" => 1,
            _ => 0,
        }
    });
    (tier, l.kbps)
}

fn better_link(cand: &Link, cur: Option<&Link>) -> bool {
    let rank = link_quality_rank;
    match cur {
        None => true,
        Some(c) => rank(cand) > rank(c),
    }
}

/// 脚本声明的最高档位（3 无损 / 2 320k / 1 192k / 0 128k）。
/// 没声明时返回 3（未知，不能假定它给不出无损），用于提前收口降级候选。
fn declared_tier(host: &dyn LxHost, script: &EnabledScript) -> u8 {
    let declared = host
        .source_decl(&script.id, script.source.as_str())
        .map(|d| d.qualitys)
        .unwrap_or_default();
    if declared.is_empty() {
        return 3;
    }
    declared
        .iter()
        .filter_map(|q| normalize_quality(q))
        .map(|q| match q {
            "flac24bit" | "flac" => 3,
            "320k" => 2,
            "192k" => 1,
            "128k" => 0,
            _ => 3,
        })
        .max()
        .unwrap_or(3)
}

/// 一次脚本尝试的失败信息。
#[derive(Debug)]
struct ScriptFailure {
    msg: String,
    /// 是否计入失败统计（超时/取消不计入，避免网络慢把好脚本压到队尾）。
    count: bool,
    /// 是否进短冷却（明确失败与超时都进；取消不进）。
    cool: bool,
}

impl ScriptFailure {
    fn failed(msg: String) -> Self {
        ScriptFailure {
            msg,
            count: true,
            cool: true,
        }
    }
}

/// 试一个脚本。
async fn try_script(
    host: &dyn LxHost,
    script: &EnabledScript,
    q: &LinkQuery,
    timeout: Duration,
    budget: &Budget,
) -> Result<Link, ScriptFailure> {
    let label = format!("{}（{}）", script.name, script.id);

    // 声明里没写 musicUrl 的源：正常情况下已在 link_for 里剔出池子；这里兜底
    // 防止别处直接调用时误算成脚本失败（不计失败统计、不进冷却）。
    let script_source = script.source.as_str();
    if let Some(decl) = host.source_decl(&script.id, script_source) {
        if !decl.supports(LxAction::MusicUrl) {
            return Err(ScriptFailure {
                msg: format!("{label} 未声明 musicUrl"),
                count: false,
                cool: false,
            });
        }
    }

    let quality = {
        let declared = host
            .source_decl(&script.id, script_source)
            .map(|d| d.qualitys)
            .unwrap_or_default();
        if q.smooth {
            pick_quality_smooth(&declared)
        } else {
            pick_quality(&declared, &q.quality)
        }
    };

    let aliases = music_aliases(script_source, &q.id);
    let info = MusicInfo {
        source: script_source.to_string(),
        name: q.name.clone(),
        album_name: q.album.clone(),
        interval: q.duration,
        singer: join_singer(&[q.singer.clone()]),
        id: music_id(script_source, &[q.id.as_str()]),
        // 各源脚本读的字段名不同（kg 读 hash、tx/wy/kw/mg 读 songmid），
        // 同一个源内 id 要摆到脚本期望的名字下，见 `music_aliases` 的说明。
        // 值只来自 search/source 层已有的 `Song.id`，这里不发新请求、不补造字段。
        hash: aliases.hash,
        songmid: aliases.songmid,
        rid: aliases.rid,
        copyright_id: aliases.copyright_id,
        content_id: aliases.content_id,
        album_id: aliases.album_id,
        meta: None,
    };
    let req = HostRequest {
        script: Some(script.path.clone()),
        code: None,
        source: script_source.to_string(),
        action: LxAction::MusicUrl.as_str().to_string(),
        quality: quality.clone(),
        // LX 协议里脚本的 musicUrl 处理器收到的是 `{ type, musicInfo }`，
        // 不是裸的歌曲对象：真脚本一律写 `info.musicInfo.hash` / `info.type`
        // （4a30、5dac 都是）。之前这里直接序列化 `MusicInfo`，脚本侧
        // `info.musicInfo` 永远是 undefined —— 这才是「真直链取不到」的根因，
        // 补再多的 songmid/hash 字段也到不了脚本手上。
        info: Some(serde_json::json!({
            "type": quality,
            "musicInfo": serde_json::to_value(&info).unwrap_or(serde_json::Value::Null),
        })),
        timeout: Some(timeout.as_millis().min(u64::MAX as u128) as u64),
        name: Some(script.name.clone()),
    };

    let resp = host.invoke(script, req, timeout).await.map_err(|e| {
        let count = !matches!(e.kind(), ErrKind::Budget | ErrKind::Cancelled);
        // 超时（Budget）是脚本不可用信号：进短冷却，让后续廉价快试先绕开；
        // 但仍不计入失败统计。取消不是脚本的错，不冷却。
        let cool = matches!(e.kind(), ErrKind::Budget);
        let msg = if matches!(e.kind(), ErrKind::Budget) {
            format!("{label} {ERR_TIMEOUT}")
        } else {
            format!("{label} {}", e.message())
        };
        ScriptFailure { msg, count, cool }
    })?;

    if !resp.ok {
        let stage_name = if resp.stage.is_empty() {
            stage::REQUEST
        } else {
            resp.stage.as_str()
        };
        return Err(ScriptFailure::failed(format!(
            "{label} [{stage_name}] {}",
            empty_hint(&resp.error)
        )));
    }

    let url = resp
        .result
        .as_ref()
        .and_then(result_url)
        .ok_or_else(|| ScriptFailure::failed(format!("{label} 没有返回可用的直链")))?;

    // 带上来源（`kw`/`tx`…）：拒绝原因要能直接告诉用户是哪家给的直链，
    // 否则「码率 < 门槛」这类判据在 30 个源里无从定位（t117）。
    let src = q.source.trim();
    let origin = if src.is_empty() {
        String::new()
    } else {
        format!("[{src}] ")
    };

    // 码率门槛（t117，对齐 Go 的 `lxPreviewFloorKbps`）：判据只在这里判一次。
    // `check_playable` 只做探测（能不能连、多大、什么类型）—— `LxEngine` 把
    // stream 侧的门槛设成 0，阈值唯一来源是 `cfg.min_kbps`，避免两套数各拦一半。
    let floor = host.floor_kbps();
    let verdict = |meta: &crate::online::stream::LinkMeta| {
        super::preview_verdict(meta.bitrate_kbps(q.duration), q.duration, floor)
    };

    // 直链可用性：不行就试一次镜像
    match host.check_playable(&url, q.duration, budget).await {
        Ok(meta) => {
            if let Some(reason) = verdict(&meta) {
                return Err(ScriptFailure::failed(format!("{label} {origin}{reason}")));
            }
            Ok(Link {
                url,
                quality,
                script: script.name.clone(),
                script_id: script.id.clone(),
                size: meta.size,
                ext: meta.ext.clone(),
                kbps: kbps_of(&meta, q.duration),
            })
        }
        Err(first) => {
            if let Some(mirrored) = mirror_url(&url) {
                if let Ok(meta) = host.check_playable(&mirrored, q.duration, budget).await {
                    if let Some(reason) = verdict(&meta) {
                        return Err(ScriptFailure::failed(format!("{label} {origin}{reason}")));
                    }
                    return Ok(Link {
                        url: mirrored,
                        quality,
                        script: script.name.clone(),
                        script_id: script.id.clone(),
                        size: meta.size,
                        ext: meta.ext.clone(),
                        kbps: kbps_of(&meta, q.duration),
                    });
                }
            }
            Err(ScriptFailure::failed(format!(
                "{label} {origin}{}",
                first.message()
            )))
        }
    }
}

fn empty_hint(err: &str) -> &str {
    if err.trim().is_empty() {
        "脚本未给出原因"
    } else {
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    fn script(id: &str, name: &str, path: &str) -> EnabledScript {
        EnabledScript {
            id: id.to_string(),
            name: name.to_string(),
            path: path.to_string(),
            source: "wy".to_string(),
            rank: 1,
            rate: 0.5,
            cooling: false,
        }
    }

    #[test]
    fn wanted_tier_auto_prefers_lossless() {
        assert_eq!(wanted_tier("auto"), 3, "自动音质优先无损");
        assert_eq!(wanted_tier(""), 3, "空音质等同自动");
        assert_eq!(wanted_tier("320k"), 2);
        assert_eq!(wanted_tier("flac"), 3);
        assert_eq!(wanted_tier("128k"), 0);
    }

    struct FakeHost {
        scripts: Vec<EnabledScript>,
        /// script_id → 返回值（Ok=直链，Err=(stage, error)）
        replies: BTreeMap<String, Result<String, (String, String)>>,
        decls: BTreeMap<String, ScriptSource>,
        playable: BTreeMap<String, bool>,
        /// url → 探测元信息（不配置时返回默认 1KiB mp3，维持旧用例行为）。
        metas: BTreeMap<String, LinkMeta>,
        records: Mutex<Vec<(String, bool)>>,
        invokes: Mutex<Vec<String>>,
        /// 失败冷却表（`source\0script_id`），与 LxEngine 的短冷却同构。
        cooling: Mutex<Vec<String>>,
        /// 模拟超时/预算耗尽的脚本 id（invoke 直接返回 ErrKind::Budget）。
        timeouts: Mutex<Vec<String>>,
        /// 模拟慢脚本：script_id → invoke 返回前的等待时间（可被早退取消）。
        delays: Mutex<BTreeMap<String, Duration>>,
        /// 所有 invoke 都挂起不返回（由外层 tokio::time::timeout 判超时）。
        hang: bool,
        /// 每次 invoke 收到的 `info` 原文（验协议形状用）
        infos: Mutex<Vec<serde_json::Value>>,
        /// 码率门槛（kbps，`0` = 不判）。默认不判：这些用例验的是调度与降级，
        /// 码率判据由 `low_bitrate_link_is_rejected_with_source` 单独验。
        floor: f64,
    }

    impl FakeHost {
        fn new(scripts: Vec<EnabledScript>) -> Self {
            FakeHost {
                scripts,
                replies: BTreeMap::new(),
                decls: BTreeMap::new(),
                playable: BTreeMap::new(),
                metas: BTreeMap::new(),
                records: Mutex::new(Vec::new()),
                invokes: Mutex::new(Vec::new()),
                cooling: Mutex::new(Vec::new()),
                timeouts: Mutex::new(Vec::new()),
                delays: Mutex::new(BTreeMap::new()),
                hang: false,
                infos: Mutex::new(Vec::new()),
                floor: 0.0,
            }
        }
        fn reply(mut self, id: &str, url: &str) -> Self {
            self.replies.insert(id.to_string(), Ok(url.to_string()));
            self
        }
        fn fail(mut self, id: &str, stage_name: &str, err: &str) -> Self {
            self.replies.insert(
                id.to_string(),
                Err((stage_name.to_string(), err.to_string())),
            );
            self
        }
        fn playable(mut self, url: &str, ok: bool) -> Self {
            self.playable.insert(url.to_string(), ok);
            self
        }
        fn meta(mut self, url: &str, ext: &str, size: i64) -> Self {
            self.metas.insert(
                url.to_string(),
                LinkMeta {
                    size,
                    ext: ext.to_string(),
                    ..Default::default()
                },
            );
            self
        }
        fn floor(mut self, kbps: f64) -> Self {
            self.floor = kbps;
            self
        }
        fn timeout(self, id: &str) -> Self {
            if let Ok(mut v) = self.timeouts.lock() {
                v.push(id.to_string());
            }
            self
        }
        fn delay(self, id: &str, d: Duration) -> Self {
            if let Ok(mut v) = self.delays.lock() {
                v.insert(id.to_string(), d);
            }
            self
        }
        fn hang(mut self) -> Self {
            self.hang = true;
            self
        }
        fn records(&self) -> Vec<(String, bool)> {
            self.records.lock().map(|v| v.clone()).unwrap_or_default()
        }
        fn invokes(&self) -> Vec<String> {
            self.invokes.lock().map(|v| v.clone()).unwrap_or_default()
        }
        fn infos(&self) -> Vec<serde_json::Value> {
            self.infos.lock().map(|v| v.clone()).unwrap_or_default()
        }
    }

    impl LxHost for FakeHost {
        fn enabled_for(&self, _source: &str) -> OnlineResult<Vec<EnabledScript>> {
            Ok(self.scripts.clone())
        }
        fn floor_kbps(&self) -> f64 {
            self.floor
        }
        fn source_decl(&self, script_id: &str, _source: &str) -> Option<ScriptSource> {
            self.decls.get(script_id).cloned()
        }
        fn invoke<'a>(
            &'a self,
            script: &'a EnabledScript,
            req: HostRequest,
            timeout: Duration,
        ) -> BoxFut<'a, OnlineResult<HostResponse>> {
            Box::pin(async move {
                if let Ok(mut v) = self.invokes.lock() {
                    v.push(format!("{}:{}", script.id, req.quality));
                }
                if let Ok(mut v) = self.infos.lock() {
                    v.push(req.info.clone().unwrap_or(serde_json::Value::Null));
                }
                let delay = self
                    .delays
                    .lock()
                    .ok()
                    .and_then(|v| v.get(&script.id).copied());
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                if self.hang {
                    // 与真实 LxEngine 同构：挂到单脚本超时后返回 Budget 超时错误。
                    tokio::time::sleep(timeout + Duration::from_millis(5)).await;
                    return Err(OnlineError::budget(format!(
                        "自定义源超时（{}ms）",
                        req.timeout.unwrap_or(0)
                    )));
                }
                if self
                    .timeouts
                    .lock()
                    .map(|v| v.iter().any(|id| id == &script.id))
                    .unwrap_or(false)
                {
                    return Err(OnlineError::budget(format!(
                        "自定义源超时（{}ms）",
                        req.timeout.unwrap_or(0)
                    )));
                }
                match self.replies.get(&script.id) {
                    Some(Ok(url)) => Ok(HostResponse::ok(
                        stage::REQUEST,
                        serde_json::Value::String(url.clone()),
                    )),
                    Some(Err((st, err))) => Ok(HostResponse::err(st, err.clone())),
                    None => Ok(HostResponse::err(stage::REQUEST, "no reply configured")),
                }
            })
        }
        fn check_playable<'a>(
            &'a self,
            url: &'a str,
            _duration: i64,
            _budget: &'a Budget,
        ) -> BoxFut<'a, OnlineResult<LinkMeta>> {
            Box::pin(async move {
                if let Some(meta) = self.metas.get(url) {
                    return Ok(meta.clone());
                }
                if self.playable.get(url).copied().unwrap_or(true) {
                    Ok(LinkMeta {
                        size: 1024,
                        ext: "mp3".into(),
                        ..Default::default()
                    })
                } else {
                    Err(OnlineError::validation("直链只有 3kbps，多半是试听片段"))
                }
            })
        }
        fn record(&self, script_id: &str, _source: &str, ok: bool) {
            if let Ok(mut v) = self.records.lock() {
                v.push((script_id.to_string(), ok));
            }
        }
        fn script_cooling(&self, script_id: &str, source: &str) -> bool {
            let key = format!("{source}\u{0}{script_id}");
            self.cooling
                .lock()
                .map(|v| v.iter().any(|k| k == &key))
                .unwrap_or(false)
        }
        fn cool_script(&self, script_id: &str, source: &str) {
            let key = format!("{source}\u{0}{script_id}");
            if let Ok(mut v) = self.cooling.lock() {
                if !v.iter().any(|k| k == &key) {
                    v.push(key);
                }
            }
        }
    }

    fn q() -> LinkQuery {
        LinkQuery::new("wy", "123", "同花顺", "某某").with_duration(200)
    }

    /// t117：码率门槛在取链层判（与 Go 的 `lxPreviewFloorKbps` 同构），
    /// 且拒绝原因必须带来源 —— 30 个源里不写来源就无从定位。
    #[tokio::test]
    async fn low_bitrate_link_is_rejected_with_source() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://a.test/1.flac")
            .floor(64.0);
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::NotFound);
        let msg = err.message();
        assert!(msg.contains("[wy]"), "原因要带来源：{msg}");
        assert!(msg.contains("门槛 64kbps"), "原因要带门槛：{msg}");
        assert!(msg.contains("SY_PREVIEW_MIN_KBPS"), "原因要给出改法：{msg}");
    }

    #[tokio::test]
    async fn first_script_wins_and_records_success() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .reply("s1", "https://a.test/1.flac")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.url, "https://a.test/1.flac");
        assert_eq!(link.script, "甲");
        // 早退语义：序号 0 的脚本成功后，后面的脚本不再调用、也不记样本
        // （内嵌引擎单线程派发，等满一波会被慢脚本拖到 60s）。
        assert_eq!(host.records(), vec![("s1".to_string(), true)]);
    }

    #[tokio::test]
    async fn prefer_highest_tries_every_script_and_picks_best_measured_quality() {
        // 200 秒曲目：3.2MB mp3 ≈ 128kbps；20MB flac 必为无损。
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .reply("s1", "https://a.test/1.mp3")
            .meta("https://a.test/1.mp3", "mp3", 3_200_000)
            .reply("s2", "https://a.test/2.flac")
            .meta("https://a.test/2.flac", "flac", 20_000_000);
        // 每波 1 个脚本：强制跨两波，验证音质优先不会在第一波成功后提前收口。
        let mut cfg = LxConfig::default();
        cfg.wave = 1;
        let budget = Budget::new(Duration::from_secs(10));
        let query = q().with_quality("auto").with_prefer_highest(true);
        let link = link_for(&host, &cfg, &query, &budget).await.unwrap();
        assert_eq!(link.script_id, "s2", "应选实测无损，而不是序号更小的 128k");
        assert_eq!(link.ext, "flac");
        assert!(link.kbps >= 500, "实测码率应保留：{}", link.kbps);
        let invoked = host.invokes();
        assert!(
            invoked.iter().any(|i| i.starts_with("s1:"))
                && invoked.iter().any(|i| i.starts_with("s2:")),
            "音质优先必须遍历全部渠道：{invoked:?}"
        );
        assert_eq!(host.records().len(), 2, "两个渠道的成功都应记样本");
    }

    #[test]
    fn better_link_prefers_measured_tier_then_bitrate() {
        let mut low = Link::new("https://a.test/low.mp3");
        low.ext = "mp3".into();
        low.kbps = 128;
        let mut high = Link::new("https://a.test/high.mp3");
        high.ext = "mp3".into();
        high.kbps = 320;
        let mut lossless = Link::new("https://a.test/best.flac");
        lossless.ext = "flac".into();
        lossless.kbps = 0; // 时长未知也应凭无损容器判为最高档
        assert!(better_link(&high, Some(&low)));
        assert!(!better_link(&low, Some(&high)));
        assert!(better_link(&lossless, Some(&high)));
        assert!(!better_link(&high, Some(&lossless)));
    }

    #[tokio::test]
    async fn cooling_scripts_are_tried_after_healthy_ones() {
        let mut cold = script("s1", "甲", "/a.js");
        cold.cooling = true;
        let host = FakeHost::new(vec![cold, script("s2", "乙", "/b.js")])
            .reply("s1", "https://a.test/1.flac")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script_id, "s2", "健康脚本应先于熔断脚本尝试");
        assert!(
            host.invokes().iter().all(|i| i.starts_with("s2:")),
            "健康脚本成功时不该再打熔断脚本：{:?}",
            host.invokes()
        );
    }

    #[tokio::test]
    async fn full_stage_falls_back_to_cooling_script_when_healthy_fail() {
        let mut cold = script("s1", "甲", "/a.js");
        cold.cooling = true;
        let host = FakeHost::new(vec![cold, script("s2", "乙", "/b.js")])
            .reply("s1", "https://a.test/1.flac")
            .fail("s2", "request", "接口 403");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script_id, "s1", "健康脚本全失败后仍要兜底重试熔断脚本");
    }

    #[tokio::test]
    async fn falls_through_to_next_script() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .fail("s1", "request", "接口 403")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.url, "https://a.test/2.flac");
        let rec = host.records();
        assert!(rec.contains(&("s1".to_string(), false)));
        assert!(rec.contains(&("s2".to_string(), true)));
    }

    #[tokio::test]
    async fn all_fail_reports_joined_reasons() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .fail("s1", "request", "接口 403")
            .fail("s2", "args", "source 不支持");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::NotFound);
        assert!(err.message().contains("接口 403"), "{err}");
        assert!(err.message().contains("source 不支持"), "{err}");
        assert!(err.message().contains('；'), "多条原因应该用；连接");
    }

    #[tokio::test]
    async fn no_enabled_script_is_not_found() {
        let host = FakeHost::new(vec![]);
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(5));
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::NotFound);
        assert!(err.message().contains("没有启用的自定义源脚本"));
    }

    #[tokio::test]
    async fn unplayable_link_rescued_by_mirror() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://yinyue.haitangw.net/wy/x.mp3")
            .playable("https://yinyue.haitangw.net/wy/x.mp3", false);
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        // 只有试听片段时不该直接放弃：先换官方镜像再判一次
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert!(link.url.contains("musicapi.haitangw.net"), "{}", link.url);
        assert_eq!(host.records(), vec![("s1".to_string(), true)]);
    }

    #[tokio::test]
    async fn mirror_that_plays_is_used() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://yinyue.haitangw.net/wy/x.mp3")
            .playable("https://yinyue.haitangw.net/wy/x.mp3", false)
            .playable("https://musicapi.haitangw.net/music/wy.php?type=mp3", true);
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert!(link.url.contains("musicapi.haitangw.net"));
    }

    #[tokio::test]
    async fn cheap_mode_only_tries_top_n() {
        let host = FakeHost::new(vec![
            script("s1", "甲", "/a.js"),
            script("s2", "乙", "/b.js"),
            script("s3", "丙", "/c.js"),
        ])
        .reply("s3", "https://a.test/3.flac");
        let cfg = LxConfig {
            cheap_top: 2,
            ..Default::default()
        };
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q().cheap(), &budget).await.unwrap_err();
        assert!(err.message().contains("取链失败"), "{err}");
        assert!(
            host.invokes().iter().all(|i| !i.starts_with("s3")),
            "廉价模式不该试第三个脚本：{:?}",
            host.invokes()
        );
    }

    #[tokio::test]
    async fn quality_is_picked_from_declaration() {
        let mut host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://a.test/1.flac");
        host.decls.insert(
            "s1".to_string(),
            ScriptSource {
                name: "网易".into(),
                actions: vec!["musicUrl".into()],
                qualitys: vec!["128k".into(), "320k".into()],
            },
        );
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let q = q().with_quality("flac");
        link_for(&host, &cfg, &q, &budget).await.unwrap();
        assert_eq!(host.invokes(), vec!["s1:320k"], "没 flac 就降到 320k");
    }

    #[tokio::test]
    async fn smooth_mode_picks_low_quality_and_accepts_cheap_result() {
        let mut host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://a.test/1.mp3");
        host.decls.insert(
            "s1".to_string(),
            ScriptSource {
                name: "网易".into(),
                actions: vec!["musicUrl".into()],
                qualitys: vec!["320k".into(), "flac".into()],
            },
        );
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let mut q = q().with_quality("auto");
        q.smooth = true;
        q.cheap = true;
        let link = link_for(&host, &cfg, &q, &budget).await.unwrap();
        assert_eq!(link.url, "https://a.test/1.mp3");
        assert_eq!(
            host.invokes(),
            vec!["s1:320k"],
            "流畅模式应对 320k/flac 声明选 320k"
        );
    }

    #[tokio::test]
    async fn script_without_music_url_is_skipped() {
        let mut host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .reply("s2", "https://a.test/2.flac");
        host.decls.insert(
            "s1".to_string(),
            ScriptSource {
                name: "x".into(),
                actions: vec!["lyric".into()],
                qualitys: vec![],
            },
        );
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.url, "https://a.test/2.flac");
        assert!(
            host.invokes().iter().all(|i| !i.starts_with("s1")),
            "没声明 musicUrl 不该被调用：{:?}",
            host.invokes()
        );
    }

    #[tokio::test]
    async fn expired_budget_stops_immediately() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .reply("s1", "https://a.test/1.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_millis(1));
        tokio::time::sleep(Duration::from_millis(5)).await;
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        assert!(err.message().contains(ERR_NO_BUDGET), "{err}");
        assert!(host.invokes().is_empty());
    }

    /// 失败脚本进短冷却：下一次「廉价快试」先跳过它；全量阶段仍会重试它。
    #[tokio::test]
    async fn failed_script_is_cooled_and_skipped_next_time() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .fail("s1", "request", "接口 403")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let first = link_for(&host, &cfg, &q().cheap(), &budget)
            .await
            .expect("s2 应接管");
        assert_eq!(first.script_id, "s2");
        assert!(host.script_cooling("s1", "wy"), "失败脚本应被冷却");
        assert!(!host.script_cooling("s2", "wy"), "成功脚本不冷却");

        // 换一首（不同 id）的廉价快试：s1 在冷却中被跳过，只有 s2 被调用。
        let q2 = LinkQuery::new("wy", "456", "另一首", "某人").with_duration(200);
        let budget = Budget::new(Duration::from_secs(10));
        link_for(&host, &cfg, &q2.clone().cheap(), &budget).await.unwrap();
        let s1_calls = host.invokes().iter().filter(|i| i.starts_with("s1:")).count();
        assert_eq!(s1_calls, 1, "冷却中的 s1 不该被重打：{:?}", host.invokes());

        // 全量阶段：健康脚本 s2 已经给出直链时，冷却中的 s1 排后不再浪费一次尝试。
        let budget = Budget::new(Duration::from_secs(10));
        link_for(&host, &cfg, &q2, &budget).await.unwrap();
        let s1_calls = host.invokes().iter().filter(|i| i.starts_with("s1:")).count();
        assert_eq!(
            s1_calls,
            1,
            "健康脚本成功时不该再重打冷却中的脚本：{:?}",
            host.invokes()
        );
    }

    /// 廉价快试时所有脚本都在冷却里：直接给中文原因，不打网络；全量阶段照常全试。
    #[tokio::test]
    async fn all_scripts_cooled_reports_short_cooldown() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")])
            .fail("s1", "request", "网络错误");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q().cheap(), &budget)
            .await
            .unwrap_err();
        assert!(err.message().contains("网络错误"), "{err}");
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q().cheap(), &budget)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Network);
        assert!(err.message().contains("刚失败过"), "{err}");
        assert_eq!(host.invokes().len(), 1, "冷却期内不该再次调用脚本");

        // 全量阶段不受冷却限制：s1 再被调用一次。
        let budget = Budget::new(Duration::from_secs(10));
        let _ = link_for(&host, &cfg, &q(), &budget).await;
        assert_eq!(host.invokes().len(), 2, "全量阶段应重试冷却中的脚本");
    }

    #[tokio::test]
    async fn empty_script_error_text_is_replaced() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js")]).fail("s1", "request", "  ");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        assert!(err.message().contains("脚本未给出原因"), "{err}");
    }

    /// 脚本的 musicUrl 处理器收到的是 `{ type, musicInfo }` —— 真脚本一律读
    /// `info.musicInfo.hash` / `info.type`（4a30、5dac 都是）。这条测试锁死形状：
    /// 退回「裸 MusicInfo」时脚本侧 `info.musicInfo` 会是 undefined，直链永远取不到。
    #[tokio::test]
    async fn music_url_request_uses_protocol_info_shape() {
        let mut kg_script = script("s1", "甲", "/a.js");
        kg_script.source = "kg".to_string();
        let host =
            FakeHost::new(vec![kg_script]).reply("s1", "https://a.test/1.mp3");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));

        // kg：源内 id 是 hash，脚本读 musicInfo.hash
        let kg = LinkQuery::new("kg", "CBFA7DDE592B23322E21E4BDAA9BE9F9", "晴天", "周杰伦");
        link_for(&host, &cfg, &kg, &budget).await.unwrap();
        let infos = host.infos();
        let info = infos.last().expect("应有一次 invoke");
        assert!(
            info.get("type").and_then(|v| v.as_str()).is_some(),
            "脚本读 info.type 当音质：{info}"
        );
        let mi = info.get("musicInfo").unwrap_or(&serde_json::Value::Null);
        assert!(!mi.is_null(), "脚本读 info.musicInfo（不是裸对象）：{info}");
        assert_eq!(
            mi.get("hash").and_then(|v| v.as_str()),
            Some("CBFA7DDE592B23322E21E4BDAA9BE9F9"),
            "kg 的 hash 必须到位：{info}"
        );
        assert!(
            mi.get("songmid").is_none(),
            "kg 不该凭空多出 songmid：{info}"
        );

        // kw：源内 id 是 rid，脚本读 musicInfo.songmid
        let mut kw_script = script("s1", "甲", "/a.js");
        kw_script.source = "kw".to_string();
        let host = FakeHost::new(vec![kw_script]).reply("s1", "https://a.test/1.mp3");
        let kw = LinkQuery::new("kw", "228908", "晴天", "周杰伦");
        link_for(&host, &cfg, &kw, &budget).await.unwrap();
        let infos = host.infos();
        let mi = infos
            .last()
            .and_then(|i| i.get("musicInfo"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            mi.get("songmid").and_then(|v| v.as_str()),
            Some("228908"),
            "kw 的 songmid 必须到位：{mi}"
        );
        assert_eq!(mi.get("rid").and_then(|v| v.as_str()), Some("228908"));
    }

    /// 固定顺序开关：忽略成功率（甚至忽略宿主给出的顺序），只按 rank 升序选脚本。
    #[tokio::test]
    async fn fixed_order_picks_lowest_rank_ignoring_rate() {
        let mut a = script("s1", "甲", "/a.js");
        a.rank = 2;
        a.rate = 0.9;
        let mut b = script("s2", "乙", "/b.js");
        b.rank = 1;
        b.rate = 0.5;
        let host = FakeHost::new(vec![a, b])
            .reply("s1", "https://a.test/1.flac")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));

        // 默认（按成功率排）：宿主把 s1 排前面 → s1 胜
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script, "甲");

        // 固定顺序：按 rank 排，s2（rank 1）应胜出
        let fixed = q().with_fixed_order(true);
        let link = link_for(&host, &cfg, &fixed, &Budget::new(Duration::from_secs(10)))
            .await
            .unwrap();
        assert_eq!(link.script, "乙");
        assert_eq!(link.url, "https://a.test/2.flac");
    }

    /// 「只用排最前的脚本」：第 1 个失败时不换第 2 个，且只调用第 1 个。
    #[tokio::test]
    async fn top_only_never_falls_back_to_second_script() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .fail("s1", "request", "接口 403")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let top = q().with_top_only(true);
        let err = link_for(&host, &cfg, &top, &budget).await.unwrap_err();
        assert!(err.message().contains("接口 403"), "{err}");
        assert_eq!(host.invokes().len(), 1, "只该调用第 1 个脚本");
        assert!(host.invokes()[0].starts_with("s1:"));
    }

    /// 「只用排最前的脚本」+ 第 1 个在失败冷却里：用户重试仍要真正调用第 1 个，
    /// 不能被冷却挡成「刚失败过」，也不能悄悄换成第 2 个。
    #[tokio::test]
    async fn top_only_ignores_cooldown_so_retry_still_tries_top_script() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .reply("s1", "https://a.test/1.flac")
            .reply("s2", "https://a.test/2.flac");
        host.cool_script("s1", "wy");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let top = q().with_top_only(true);
        let link = link_for(&host, &cfg, &top, &budget)
            .await
            .expect("top_only 不该被冷却挡住");
        assert_eq!(link.script_id, "s1");
        let invokes = host.invokes();
        assert_eq!(invokes.len(), 1, "只该调用第 1 个脚本：{invokes:?}");
        assert!(invokes[0].starts_with("s1:"), "{invokes:?}");
    }

    /// 56 个脚本（wave=32、单脚本 8s、link_budget=20s）：两波 32+24，
    /// 全部脚本都必须被真正 invoke 过，不能因预算/冷却静默消失。
    #[tokio::test]
    async fn all_56_scripts_are_invoked_across_two_waves() {
        let scripts: Vec<EnabledScript> = (0..56)
            .map(|i| script(&format!("s{i}"), &format!("脚本{i}"), &format!("/s{i}.js")))
            .collect();
        let host = FakeHost::new(scripts);
        let cfg = LxConfig::default();
        assert_eq!(cfg.wave, 32);
        assert_eq!(cfg.attempt_timeout, Duration::from_secs(8));
        let budget = Budget::new(crate::online::lx::DEFAULT_LINK_BUDGET);
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        let invokes = host.invokes();
        assert_eq!(invokes.len(), 56, "56 个脚本必须全部被调用：{}", invokes.len());
        let unique: std::collections::BTreeSet<&str> =
            invokes.iter().map(|s| s.split(':').next().unwrap_or("")).collect();
        assert_eq!(unique.len(), 56, "每个脚本各调用一次：{unique:?}");
        for i in 0..56 {
            assert!(
                invokes.iter().any(|s| s.starts_with(&format!("s{i}:"))),
                "缺少 s{i} 的调用记录"
            );
        }
        assert_eq!(host.records().len(), 56, "每个失败都记入统计");
        let msg = err.message();
        assert!(!msg.contains("未尝试"), "预算足够时不该有脚本未尝试：{msg}");
        assert!(msg.contains("脚本0（s0）"), "{msg}");
        assert!(msg.contains("脚本55（s55）"), "{msg}");
    }

    /// 真实超时场景：56 个脚本每个都挂到单脚本超时（1.5s 下限）才失败，
    /// 两波 32+24 共约 3s，4s 预算内必须把第二波 24 个也真正 invoke 完，
    /// 且超时不计失败统计（但进短冷却，供后续廉价阶段跳过）。
    #[tokio::test]
    async fn all_56_scripts_survive_real_timeouts_across_two_waves() {
        let scripts: Vec<EnabledScript> = (0..56)
            .map(|i| script(&format!("s{i}"), &format!("脚本{i}"), &format!("/s{i}.js")))
            .collect();
        let host = FakeHost::new(scripts).hang();
        // 单脚本超时取 1.5s 下限（attempt_timeout 不再被预算腰斩），
        // 两波 32+24 共约 3s，4s 预算内必须全部试完。
        let cfg = LxConfig {
            attempt_timeout: Duration::from_millis(1500),
            ..LxConfig::default()
        };
        assert_eq!(cfg.wave, 32);
        let budget = Budget::new(Duration::from_secs(4));
        let started = std::time::Instant::now();
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        let elapsed = started.elapsed();
        let invokes = host.invokes();
        assert_eq!(invokes.len(), 56, "两波 56 个脚本都要被 invoke：{}", invokes.len());
        assert!(
            invokes.iter().any(|s| s.starts_with("s32:")),
            "第二波第一个脚本 s32 必须被尝试：{invokes:?}"
        );
        assert!(
            invokes.iter().any(|s| s.starts_with("s55:")),
            "第二波最后一个脚本 s55 必须被尝试：{invokes:?}"
        );
        assert!(host.records().is_empty(), "超时不记失败统计：{:?}", host.records());
        assert_eq!(
            host.cooling.lock().unwrap().len(),
            56,
            "超时脚本应全部进短冷却（全量阶段仍已重试完所有脚本）"
        );
        let msg = err.message();
        assert!(!msg.contains("未尝试"), "预算足够时不该有未尝试：{msg}");
        assert!(msg.contains("超时"), "{msg}");
        assert!(
            elapsed >= Duration::from_secs(3) && elapsed < Duration::from_secs(4),
            "两波各 1.5s 超时应在 4s 预算内完成：{elapsed:?}"
        );
    }

    /// 预算耗尽时明确写出「预算耗尽未尝试 N 个脚本」，不静默吞掉剩余脚本。
    #[tokio::test]
    async fn budget_exhaustion_reports_untried_script_count() {
        let host = FakeHost::new(vec![
            script("s1", "甲", "/a.js"),
            script("s2", "乙", "/b.js"),
            script("s3", "丙", "/c.js"),
        ]);
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_millis(1));
        tokio::time::sleep(Duration::from_millis(5)).await;
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        let msg = err.message();
        assert!(msg.contains("预算耗尽未尝试 3 个脚本"), "{msg}");
        assert!(host.invokes().is_empty());
    }

    /// 超时不计入失败统计，但进短冷却；脚本明确报错既计统计也冷却。
    #[tokio::test]
    async fn timeout_cools_but_does_not_record_failure_statistics() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .timeout("s1")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script_id, "s2");
        assert!(host.script_cooling("s1", "wy"), "超时应让脚本进短冷却");
        assert!(
            !host.records().contains(&("s1".to_string(), false)),
            "超时不该记失败统计：{:?}",
            host.records()
        );
        assert!(host.records().contains(&("s2".to_string(), true)));
    }

    /// 未声明 musicUrl 的脚本：不调用、不记失败、不进冷却（直接从池里剔除）。
    #[tokio::test]
    async fn script_without_music_url_is_not_cooled_or_recorded() {
        let mut host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .reply("s2", "https://a.test/2.flac");
        host.decls.insert(
            "s1".to_string(),
            ScriptSource {
                name: "x".into(),
                actions: vec!["lyric".into()],
                qualitys: vec![],
            },
        );
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert!(!host.script_cooling("s1", "wy"), "未声明 musicUrl 不该冷却");
        assert!(
            host.records().iter().all(|(id, _)| id != "s1"),
            "未声明 musicUrl 不该记失败统计：{:?}",
            host.records()
        );
        assert!(host.invokes().iter().all(|i| !i.starts_with("s1:")));
    }

    /// link 阶段的墙钟预算必须真正约束整条链：宿主挂到单脚本超时（1.5s）时，
    /// 800ms 的 link_budget 到点就收口，不能多等内嵌装载宽限期（+9s）。
    #[tokio::test]
    async fn link_for_enforces_wall_budget_when_hosts_hang() {
        let host = FakeHost::new(vec![
            script("s1", "甲", "/a.js"),
            script("s2", "乙", "/b.js"),
            script("s3", "丙", "/c.js"),
        ])
        .hang();
        let cfg = LxConfig {
            attempt_timeout: Duration::from_millis(1500),
            ..LxConfig::default()
        };
        let budget = Budget::new(Duration::from_millis(800));
        let started = std::time::Instant::now();
        let err = link_for(&host, &cfg, &q(), &budget).await.unwrap_err();
        let elapsed = started.elapsed();
        assert_eq!(host.invokes().len(), 3, "波内 3 个脚本都已发起 invoke");
        assert!(host.records().is_empty(), "预算超时不记失败统计");
        assert!(host.cooling.lock().unwrap().is_empty(), "预算超时不进冷却");
        let msg = err.message();
        assert!(msg.contains("预算耗尽"), "{msg}");
        assert!(msg.contains("当前波 3 个脚本未返回"), "{msg}");
        assert!(
            elapsed >= Duration::from_millis(700) && elapsed < Duration::from_millis(1300),
            "应在 800ms 预算附近收口，而不是等满单脚本超时：{elapsed:?}"
        );
    }

    /// 超时脚本进短冷却：后续廉价快试跳过它；全量阶段把它排到健康脚本之后。
    #[tokio::test]
    async fn timeout_script_is_cooled_cheap_skips_but_full_retries() {
        let host = FakeHost::new(vec![script("s1", "甲", "/a.js"), script("s2", "乙", "/b.js")])
            .timeout("s1")
            .reply("s2", "https://a.test/2.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let first = link_for(&host, &cfg, &q().cheap(), &budget)
            .await
            .expect("s2 应接管");
        assert_eq!(first.script_id, "s2");
        assert!(host.script_cooling("s1", "wy"), "超时脚本应进短冷却");
        assert!(
            !host.records().contains(&("s1".to_string(), false)),
            "超时不记失败统计：{:?}",
            host.records()
        );
        assert_eq!(
            host.invokes().iter().filter(|i| i.starts_with("s1:")).count(),
            1
        );

        // 换一首的廉价快试：冷却中的 s1 被跳过，只调用 s2。
        let q2 = LinkQuery::new("wy", "456", "另一首", "某人").with_duration(200);
        let budget = Budget::new(Duration::from_secs(10));
        link_for(&host, &cfg, &q2.clone().cheap(), &budget).await.unwrap();
        assert_eq!(
            host.invokes().iter().filter(|i| i.starts_with("s1:")).count(),
            1,
            "冷却中的超时脚本不该在廉价阶段被重打：{:?}",
            host.invokes()
        );

        // 全量阶段：健康脚本 s2 成功即收口，冷却中的 s1 排在后面不再浪费尝试。
        let budget = Budget::new(Duration::from_secs(10));
        link_for(&host, &cfg, &q2, &budget).await.unwrap();
        assert_eq!(
            host.invokes().iter().filter(|i| i.starts_with("s1:")).count(),
            1,
            "健康脚本成功时不该再重打冷却中的脚本：{:?}",
            host.invokes()
        );
    }

    /// 早退：序号 1 的脚本成功、序号 0 的脚本很慢时，只等 EARLY_RETURN_GRACE
    /// 就采用成功结果，不陪慢脚本等满单脚本超时。
    #[tokio::test]
    async fn early_exit_returns_best_success_without_waiting_slow_lower_script() {
        assert!(EARLY_RETURN_GRACE >= Duration::from_millis(150));
        assert!(EARLY_RETURN_GRACE <= Duration::from_millis(300));
        let host = FakeHost::new(vec![script("s0", "甲", "/a.js"), script("s1", "乙", "/b.js")])
            .delay("s0", Duration::from_secs(5))
            .reply("s0", "https://a.test/0.flac")
            .reply("s1", "https://a.test/1.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let started = std::time::Instant::now();
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        let elapsed = started.elapsed();
        assert_eq!(link.script_id, "s1", "应采用已成功的 s1");
        assert_eq!(link.url, "https://a.test/1.flac");
        assert!(
            elapsed >= EARLY_RETURN_GRACE - Duration::from_millis(30),
            "至少应等一个短宽限：{elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "不该等慢脚本满 5s/8s：{elapsed:?}"
        );
    }

    /// 宽限内序号更小的脚本返回成功：仍按「序号小的优先」采用它。
    #[tokio::test]
    async fn earlier_script_returning_within_grace_still_wins() {
        let host = FakeHost::new(vec![script("s0", "甲", "/a.js"), script("s1", "乙", "/b.js")])
            .delay("s0", Duration::from_millis(20))
            .reply("s0", "https://a.test/0.flac")
            .reply("s1", "https://a.test/1.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script_id, "s0", "宽限内更靠前的成功结果应胜出");
        assert_eq!(link.url, "https://a.test/0.flac");
    }

    /// 已成功的 s1 不会被随后返回的 s0 慢失败覆盖。
    #[tokio::test]
    async fn slow_failure_after_success_does_not_overwrite_result() {
        let host = FakeHost::new(vec![script("s0", "甲", "/a.js"), script("s1", "乙", "/b.js")])
            .delay("s0", Duration::from_millis(60))
            .fail("s0", "request", "接口 403")
            .reply("s1", "https://a.test/1.flac");
        let cfg = LxConfig::default();
        let budget = Budget::new(Duration::from_secs(10));
        let link = link_for(&host, &cfg, &q(), &budget).await.unwrap();
        assert_eq!(link.script_id, "s1");
        assert_eq!(link.url, "https://a.test/1.flac");
        assert!(host.records().contains(&("s0".to_string(), false)));
        assert!(host.records().contains(&("s1".to_string(), true)));
    }
}
