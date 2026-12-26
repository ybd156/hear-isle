//! 自定义源健康度：谁还能用、谁该关掉。
//!
//! LX 脚本是社区维护的，接口挂掉是常态（改域名、加签名、限流）。旧版只在
//! 日志里刷「失败」，用户看到的是「这首歌放不了」却不知道是哪个脚本的锅。
//! 这里把每个「脚本 × 源」的成败摊开成一张表，并给出可执行的建议动作。
//!
//! 判定用的都是**已有的计数**，不额外打网络：健康报告本身必须是零成本的，
//! 否则运维面板一点开就等于对每个源发起探测。

use serde::{Deserialize, Serialize};

use crate::online::error::OnlineResult;

use crate::online::lx::store::{now_secs, LxStore, ScriptEntry};
use crate::online::lx::types::{canonical_source, SOURCE_KEYS};

/// 采样少于此数不做结论（避免新脚本被一次失败打死）。
pub const MIN_SAMPLES: i64 = 5;
/// 成功率高于此值算健康。
pub const HEALTHY_RATE: f64 = 0.6;
/// 成功率低于此值算不可用。
pub const DEAD_RATE: f64 = 0.3;
/// 排序权大于此值仍很健康 → 建议提权。
pub const DEMOTE_RANK: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealthStatus {
    /// 没有采样。
    Idle,
    /// 好用。
    Healthy,
    /// 还能用但不稳。
    Degraded,
    /// 基本不能用。
    Dead,
}

impl Default for HealthStatus {
    fn default() -> Self {
        HealthStatus::Idle
    }
}

impl HealthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            HealthStatus::Idle => "idle",
            HealthStatus::Healthy => "healthy",
            HealthStatus::Degraded => "degraded",
            HealthStatus::Dead => "dead",
        }
    }
}

/// 一个「脚本 × 源」的健康度。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairHealth {
    pub source: String,
    pub ok: i64,
    pub fail: i64,
    pub total: i64,
    pub rate: f64,
    /// 最后一次成败的时间（unix 秒），0 = 从未。
    pub at: i64,
    pub enabled: bool,
    pub rank: i32,
    /// 最近一直失败、从未成功（临时跳过）。
    pub dead: bool,
    pub status: HealthStatus,
}

/// 一个脚本的汇总。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptHealth {
    pub id: String,
    pub name: String,
    pub ok: i64,
    pub fail: i64,
    pub rate: f64,
    pub enabled_count: i32,
    pub dead_count: i32,
    pub status: HealthStatus,
    pub pairs: Vec<PairHealth>,
}

/// 整库健康报告。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub scripts: Vec<ScriptHealth>,
    /// 启用中的「脚本 × 源」总数。
    pub enabled_pairs: i32,
    /// 其中判定为 dead 的。
    pub dead_pairs: i32,
    pub checked_at: i64,
}

/// 建议动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdviceAction {
    Disable,
    Demote,
    Promote,
}

impl AdviceAction {
    pub fn as_str(self) -> &'static str {
        match self {
            AdviceAction::Disable => "disable",
            AdviceAction::Demote => "demote",
            AdviceAction::Promote => "promote",
        }
    }
}

/// 一条建议。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    pub script_id: String,
    pub script_name: String,
    pub source: String,
    pub action: AdviceAction,
    pub reason: String,
}

/// 把一条统计判成状态。
pub fn classify(ok: i64, fail: i64, dead: bool) -> HealthStatus {
    let total = ok + fail;
    if total == 0 {
        return HealthStatus::Idle;
    }
    if dead {
        return HealthStatus::Dead;
    }
    let rate = (ok as f64 + 1.0) / (total as f64 + 2.0);
    if total < MIN_SAMPLES {
        // 采样不足：不判死，但「确实失败过」要如实说成 degraded——
        // 一次都没成功过的脚本，用户有理由看到告警。
        return if fail > 0 {
            HealthStatus::Degraded
        } else {
            HealthStatus::Healthy
        };
    }
    if rate >= HEALTHY_RATE {
        HealthStatus::Healthy
    } else if rate >= DEAD_RATE {
        HealthStatus::Degraded
    } else {
        HealthStatus::Dead
    }
}

/// 单个脚本 → 健康度（纯函数，便于单测）。
pub fn script_health(entry: &ScriptEntry, now: i64) -> ScriptHealth {
    let mut pairs = Vec::new();
    let mut ok = 0i64;
    let mut fail = 0i64;
    let mut enabled_count = 0i32;
    let mut dead_count = 0i32;

    // 内置 5 源 + 汽水音乐 + 脚本声明的额外源；同平台别名优先用脚本实际声明的 key。
    for key in health_keys(entry) {
        let st = entry.stat_of(&key);
        let enabled = entry.is_enabled(&key);
        let dead = enabled && entry.dead_recent(&key, now);
        let status = classify(st.ok, st.fail, dead);
        if enabled {
            enabled_count += 1;
            if status == HealthStatus::Dead {
                dead_count += 1;
            }
        }
        ok += st.ok;
        fail += st.fail;
        pairs.push(PairHealth {
            source: key.clone(),
            ok: st.ok,
            fail: st.fail,
            total: st.total(),
            rate: st.rate(),
            at: st.at,
            enabled,
            rank: entry.rank_of(&key),
            dead,
            status,
        });
    }

    let total = ok + fail;
    let rate = (ok as f64 + 1.0) / (total as f64 + 2.0);
    // 脚本整体状态：有死源就算 degraded，全死才 dead
    let status = if enabled_count == 0 {
        HealthStatus::Idle
    } else if dead_count == enabled_count {
        HealthStatus::Dead
    } else if dead_count > 0 || rate < HEALTHY_RATE {
        HealthStatus::Degraded
    } else {
        HealthStatus::Healthy
    };

    ScriptHealth {
        id: entry.id.clone(),
        name: entry.name.clone(),
        ok,
        fail,
        rate,
        enabled_count,
        dead_count,
        status,
        pairs,
    }
}

/// 健康报告里的源 key 顺序：内置 5 源 + 汽水音乐 + 额外源。
///
/// 脚本声明了别名（如 `qishui`）时用脚本实际声明的 key 替换同平台的内置占位，
/// 这样统计/开关读到的就是真实存储 key；脚本没声明的额外开关也照样纳入。
fn health_keys(entry: &ScriptEntry) -> Vec<String> {
    let mut keys: Vec<String> = SOURCE_KEYS.iter().map(|k| k.to_string()).collect();
    keys.push("qs".to_string());
    let mut replaced: Vec<usize> = Vec::new();
    for raw in entry.sources.keys() {
        let canonical = canonical_source(raw);
        if canonical.is_empty() {
            continue;
        }
        if let Some(pos) = keys.iter().position(|k| canonical_source(k) == canonical) {
            if keys[pos] == canonical && raw != &keys[pos] && !replaced.contains(&pos) {
                keys[pos] = raw.clone();
                replaced.push(pos);
            } else if !keys.contains(raw) {
                keys.push(raw.clone());
            }
        } else if !keys.contains(raw) {
            keys.push(raw.clone());
        }
    }
    for raw in entry
        .enabled
        .keys()
        .chain(entry.stats.keys())
        .chain(entry.rank.keys())
    {
        let canonical = canonical_source(raw);
        if canonical.is_empty() {
            continue;
        }
        if !keys
            .iter()
            .any(|k| k == raw || canonical_source(k) == canonical)
        {
            keys.push(raw.clone());
        }
    }
    keys
}

/// 整库报告。
pub fn report(store: &LxStore) -> OnlineResult<Health> {
    let now = now_secs();
    let entries = store.list()?;
    let mut scripts = Vec::with_capacity(entries.len());
    let mut enabled_pairs = 0;
    let mut dead_pairs = 0;
    for entry in &entries {
        let h = script_health(entry, now);
        enabled_pairs += h.enabled_count;
        dead_pairs += h.dead_count;
        scripts.push(h);
    }
    // 最差的排前面：用户先看到坏消息
    scripts.sort_by(|a, b| {
        rank_of(b)
            .cmp(&rank_of(a))
            .then(a.name.cmp(&b.name))
            .then(a.id.cmp(&b.id))
    });
    Ok(Health {
        scripts,
        enabled_pairs,
        dead_pairs,
        checked_at: now,
    })
}

fn rank_of(h: &ScriptHealth) -> i32 {
    match h.status {
        HealthStatus::Dead => 3,
        HealthStatus::Degraded => 2,
        HealthStatus::Idle => 1,
        HealthStatus::Healthy => 0,
    }
}

/// 从报告生成建议。只对**启用中**的源给建议，没启用的不用管。
pub fn advice(h: &Health) -> Vec<Advice> {
    let mut out = Vec::new();
    for s in &h.scripts {
        for p in &s.pairs {
            if !p.enabled {
                continue;
            }
            let reason = match p.status {
                HealthStatus::Dead if p.total >= MIN_SAMPLES => Some((
                    AdviceAction::Disable,
                    format!(
                        "{} 上 {} 次里只成功 {} 次，先关掉它",
                        p.source, p.total, p.ok
                    ),
                )),
                HealthStatus::Dead => Some((
                    AdviceAction::Demote,
                    format!("{} 上连续失败且从未成功，降到最后再试", p.source),
                )),
                HealthStatus::Degraded => Some((
                    AdviceAction::Demote,
                    format!(
                        "{} 上成功率 {:.0}%，降权让更稳的脚本先上",
                        p.source,
                        p.rate * 100.0
                    ),
                )),
                HealthStatus::Healthy
                    if p.total >= MIN_SAMPLES && p.rate >= 0.8 && p.rank > 1 =>
                {
                    Some((
                        AdviceAction::Promote,
                        format!(
                            "{} 上成功率 {:.0}% 但排序权是 {}，可以提前",
                            p.source,
                            p.rate * 100.0,
                            p.rank
                        ),
                    ))
                }
                _ => None,
            };
            if let Some((action, reason)) = reason {
                out.push(Advice {
                    script_id: s.id.clone(),
                    script_name: s.name.clone(),
                    source: p.source.clone(),
                    action,
                    reason,
                });
            }
        }
    }
    out
}

/// 一个源上「还能用」的脚本数（>0 才有希望放出来）。
pub fn usable_scripts(h: &Health, source: &str) -> i32 {
    h.scripts
        .iter()
        .filter(|s| {
            s.pairs
                .iter()
                .any(|p| p.source == source && p.enabled && p.status != HealthStatus::Dead)
        })
        .count() as i32
}

/// 报告里最需要用户注意的一句话。
pub fn summary(h: &Health) -> String {
    if h.scripts.is_empty() {
        return "还没有添加自定义源脚本".to_string();
    }
    if h.enabled_pairs == 0 {
        return format!("{} 个脚本都没在任何一个源上启用", h.scripts.len());
    }
    if h.dead_pairs == 0 {
        return format!("{} 个脚本在 {} 个源上工作正常", h.scripts.len(), h.enabled_pairs);
    }
    format!(
        "{} 个脚本在 {} 个源上启用，其中 {} 个已失效，建议按提示关掉或换源",
        h.scripts.len(),
        h.enabled_pairs,
        h.dead_pairs
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn entry(id: &str, name: &str) -> ScriptEntry {
        let mut e = ScriptEntry {
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        };
        e.normalize();
        e
    }

    fn with_stat(mut e: ScriptEntry, source: &str, ok: i64, fail: i64, at: i64) -> ScriptEntry {
        e.enabled.insert(source.to_string(), true);
        e.stats.insert(
            source.to_string(),
            crate::online::lx::store::LxStat {
                ok,
                fail,
                at,
                ..Default::default()
            },
        );
        e
    }

    #[test]
    fn extra_source_and_alias_use_declared_key() {
        let now = 100_000;
        let mut e = entry("a", "甲");
        e.sources.insert("bilibili".into(), Default::default());
        e.sources.insert("qishui".into(), Default::default());
        let e = with_stat(e, "qishui", 5, 0, now - 10);
        let h = script_health(&e, now);
        let qs = h.pairs.iter().find(|p| p.source == "qishui").expect("qishui 声明 key");
        assert!(qs.enabled);
        assert_eq!(qs.ok, 5);
        assert!(h.pairs.iter().all(|p| p.source != "qs"), "别名占位被声明 key 替换");
        let bili = h.pairs.iter().find(|p| p.source == "bilibili").expect("额外源要进健康报告");
        assert!(!bili.enabled);
        assert_eq!(h.pairs.len(), SOURCE_KEYS.len() + 1 + 1, "5 内置 + 汽水 + bilibili");
        assert_eq!(h.enabled_count, 1);
    }

    #[test]
    fn idle_when_no_samples() {
        let e = entry("a", "甲");
        let h = script_health(&e, 1000);
        assert_eq!(h.status, HealthStatus::Idle);
        assert_eq!(h.enabled_count, 0);
        assert_eq!(
            h.pairs.len(),
            SOURCE_KEYS.len() + 1,
            "5 个内置源 + 汽水音乐都要出现"
        );
        assert!(h.pairs.iter().all(|p| p.status == HealthStatus::Idle));
    }

    #[test]
    fn healthy_and_dead_by_rate() {
        assert_eq!(classify(10, 1, false), HealthStatus::Healthy);
        assert_eq!(classify(1, 10, false), HealthStatus::Dead);
        assert_eq!(classify(5, 5, false), HealthStatus::Degraded);
        assert_eq!(classify(0, 0, false), HealthStatus::Idle);
        assert_eq!(classify(10, 0, true), HealthStatus::Dead, "dead 覆盖 rate");
    }

    #[test]
    fn small_sample_is_not_condemned() {
        // 1 次失败：采样不足，只是 degraded，不该直接判死
        assert_eq!(classify(0, 1, false), HealthStatus::Degraded);
        assert_eq!(classify(1, 0, false), HealthStatus::Healthy);
    }

    #[test]
    fn dead_recent_marks_pair_dead() {
        let now = 100_000;
        let e = with_stat(entry("a", "甲"), "wy", 0, 25, now - 60);
        let h = script_health(&e, now);
        let p = h.pairs.iter().find(|p| p.source == "wy").unwrap();
        assert!(p.dead);
        assert_eq!(p.status, HealthStatus::Dead);
        assert_eq!(h.status, HealthStatus::Dead);
        assert_eq!(h.dead_count, 1);
    }

    #[test]
    fn script_degraded_when_one_source_dies() {
        let now = 100_000;
        let mut e = with_stat(entry("a", "甲"), "wy", 0, 25, now - 60);
        e = with_stat(e, "kw", 30, 1, now - 60);
        let h = script_health(&e, now);
        assert_eq!(h.status, HealthStatus::Degraded, "有死源就是 degraded");
        assert_eq!(h.enabled_count, 2);
        assert_eq!(h.dead_count, 1);
    }

    #[test]
    fn advice_disable_dead_and_demote_degraded() {
        let now = 100_000;
        let dead = with_stat(entry("a", "甲"), "wy", 0, 30, now - 60);
        let shaky = with_stat(entry("b", "乙"), "kw", 5, 5, now - 60);
        let h = Health {
            scripts: vec![script_health(&dead, now), script_health(&shaky, now)],
            enabled_pairs: 2,
            dead_pairs: 1,
            checked_at: now,
        };
        let adv = advice(&h);
        assert_eq!(adv.len(), 2);
        assert_eq!(adv[0].action, AdviceAction::Disable);
        assert!(adv[0].reason.contains("只成功 0 次"), "{}", adv[0].reason);
        assert_eq!(adv[1].action, AdviceAction::Demote);
    }

    #[test]
    fn advice_promotes_strong_but_late_script() {
        let now = 100_000;
        let mut e = with_stat(entry("a", "甲"), "wy", 20, 1, now - 60);
        e.rank.insert("wy".to_string(), 5);
        let h = Health {
            scripts: vec![script_health(&e, now)],
            enabled_pairs: 1,
            dead_pairs: 0,
            checked_at: now,
        };
        let adv = advice(&h);
        assert_eq!(adv.len(), 1);
        assert_eq!(adv[0].action, AdviceAction::Promote);
    }

    #[test]
    fn advice_ignores_disabled_sources() {
        let now = 100_000;
        let mut e = entry("a", "甲");
        e.stats.insert(
            "wy".to_string(),
            crate::online::lx::store::LxStat {
                ok: 0,
                fail: 50,
                at: now,
                ..Default::default()
            },
        );
        let h = Health {
            scripts: vec![script_health(&e, now)],
            enabled_pairs: 0,
            dead_pairs: 0,
            checked_at: now,
        };
        assert!(advice(&h).is_empty(), "没启用的源不该给建议");
    }

    #[test]
    fn report_on_real_store_sorts_worst_first() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-lx-health-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = LxStore::open(&dir).expect("open");
        let good = store
            .add("lx.on('inited',()=>{})", Some("好脚本"), None)
            .expect("add");
        let bad = store
            .add("lx.on('inited',()=>{})", Some("坏脚本"), None)
            .expect("add");
        store.set_enabled(&good.id, "wy", true).expect("on");
        store.set_enabled(&bad.id, "wy", true).expect("on");
        for _ in 0..30 {
            store.record_result(&good.id, "wy", true);
            store.record_result(&bad.id, "wy", false);
        }
        let h = report(&store).expect("report");
        assert_eq!(h.scripts.len(), 2);
        assert_eq!(h.scripts[0].id, bad.id, "最差的排前面");
        assert_eq!(h.enabled_pairs, 2);
        assert_eq!(h.dead_pairs, 1);
        assert!(summary(&h).contains("已失效"));
        assert_eq!(usable_scripts(&h, "wy"), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn summary_variants() {
        let mut h = Health::default();
        assert!(summary(&h).contains("还没有添加"));
        h.scripts.push(ScriptHealth::default());
        assert!(summary(&h).contains("都没在任何一个源上启用"));
        let _ = BTreeMap::<String, bool>::new();
    }
}
