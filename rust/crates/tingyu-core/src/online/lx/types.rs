//! LX 脚本生态的数据类型与协议常量。
//!
//! 这一层是**外部协议**，不是旧版内部格式：脚本由 LX 社区发布，字段名
//! （`qualitys`、`albumName`、`EVENT_NAMES`）都是生态约定，拼错脚本就报错。
//! 所以这里的命名照抄协议，不做「更合理」的重命名。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 支持的源 key（顺序即 LX 的声明顺序）。
pub const SOURCE_KEYS: [&str; 5] = ["kw", "kg", "tx", "wy", "mg"];

/// 质量档位，从低到高。
pub const QUALITIES: [&str; 4] = ["128k", "320k", "flac", "flac24bit"];

/// 宿主版本号，脚本会读 `lx.version` 做兼容判断。
pub const HOST_VERSION: &str = "2.0.0";

/// 模拟的 LX 客户端版本，与社区主流脚本对齐。
pub const LX_VERSION: &str = "2.0.0";

/// 源 key 归一化：兼容中文名与常见别名。
pub fn source_key(raw: &str) -> Option<&'static str> {
    let s = raw.trim().to_lowercase();
    Some(match s.as_str() {
        "kw" | "kuwo" | "酷我" => "kw",
        "kg" | "kugou" | "酷狗" => "kg",
        "tx" | "qq" | "qqmusic" | "qq音乐" => "tx",
        "wy" | "netease" | "163" | "网易" | "网易云" => "wy",
        "mg" | "migu" | "咪咕" => "mg",
        _ => return None,
    })
}

/// 任意源 key 的平台归一化：内置 5 源、汽水音乐、脚本常见的额外平台
/// （哔哩哔哩/喜马拉雅/快手/YouTube/全民K歌）都归到同一个平台 key。
/// 未知 key 只做去空白 + 小写，保留脚本自己的声明。
pub fn canonical_source(raw: &str) -> String {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return s;
    }
    let compact: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect();
    let hit = match compact.as_str() {
        "kw" | "kuwo" | "酷我" => "kw",
        "kg" | "kugou" | "酷狗" => "kg",
        "tx" | "qq" | "qqmusic" | "qq音乐" | "tencent" => "tx",
        "wy" | "netease" | "163" | "网易" | "网易云" | "网易云音乐" => "wy",
        "mg" | "migu" | "咪咕" => "mg",
        "qs" | "qishui" | "soda" | "sodamusic" | "douyin" | "抖音" | "汽水" | "汽水音乐" => "qs",
        "bili" | "bilibili" | "b站" | "哔哩哔哩" => "bili",
        "xmly" | "ximalaya" | "喜马拉雅" => "xmly",
        "kuaishou" | "ks" | "快手" => "kuaishou",
        "youtube" | "yt" | "油管" => "youtube",
        "qmkg" | "quanminkge" | "全民k歌" => "qmkg",
        _ => return s,
    };
    hit.to_string()
}

/// 平台 key → 友好的展示名。未知 key 原样返回，宁可露出 key 也不隐藏。
pub fn source_label(key: &str) -> String {
    match canonical_source(key).as_str() {
        "wy" => "网易云音乐".to_string(),
        "tx" => "QQ音乐".to_string(),
        "kw" => "酷我".to_string(),
        "kg" => "酷狗".to_string(),
        "mg" => "咪咕".to_string(),
        "qs" => "汽水音乐".to_string(),
        "bili" => "哔哩哔哩".to_string(),
        "xmly" => "喜马拉雅".to_string(),
        "kuaishou" => "快手".to_string(),
        "youtube" => "YouTube".to_string(),
        "qmkg" => "全民K歌".to_string(),
        _ => key.trim().to_string(),
    }
}

/// 不依赖脚本声明、始终展示/可启用的平台：内置 5 源 + 汽水音乐。
pub fn is_builtin_source(key: &str) -> bool {
    matches!(canonical_source(key).as_str(), "kw" | "kg" | "tx" | "wy" | "mg" | "qs")
}

/// 在脚本声明的源表里找到 `raw` 对应的「脚本实际声明的 key」。
///
/// 匹配顺序：原样 → 忽略大小写 → 平台归一后精确命中 → 平台归一后首个命中。
/// 调用脚本时必须传这个实际 key（脚本声明的是 `qishui` 就传 `qishui`）。
pub fn declared_key_for(
    sources: &std::collections::BTreeMap<String, ScriptSource>,
    raw: &str,
) -> Option<String> {
    let want = raw.trim();
    if want.is_empty() {
        return None;
    }
    if let Some((k, _)) = sources.get_key_value(want) {
        return Some(k.clone());
    }
    if let Some((k, _)) = sources
        .iter()
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(want))
    {
        return Some(k.clone());
    }
    let canonical = canonical_source(want);
    if let Some((k, _)) = sources.get_key_value(&canonical) {
        return Some(k.clone());
    }
    sources
        .keys()
        .find(|k| canonical_source(k) == canonical)
        .cloned()
}

/// 质量归一化：脚本里的写法五花八门，统一到四档。
pub fn normalize_quality(raw: &str) -> Option<&'static str> {
    let s = raw.trim().to_lowercase().replace([' ', '-', '_'], "");
    Some(match s.as_str() {
        "128k" | "128" | "128kbps" => "128k",
        "320k" | "320" | "320kbps" | "hq" | "high" => "320k",
        "flac" | "lossless" | "无损" => "flac",
        "flac24bit" | "24bit" | "hires" | "hi-res" | "192k" => "flac24bit",
        _ => return None,
    })
}

/// 从脚本声明的档位里挑一个实际要的。
///
/// 规则（照 LX 生态的实际行为）：想要的那档声明了就照要；没声明就按
/// flac24bit → flac → 320k → 128k 降级；一个都没声明就把「想要」原样传下去，
/// 让脚本自己决定（有些脚本不填 qualitys，但确实能返回 flac）。
///
/// `auto`（含空串）表示「按音源可用」：有声明时优先选脚本声明的最高档
/// （flac24bit → flac → 320k → 128k），不再固定压到 320k；没有声明时仍按
/// 320k 下发，避免让不认识高档位的脚本直接报错。
pub fn pick_quality(declared: &[String], want: &str) -> String {
    let explicit = normalize_quality(want);
    let want = explicit.unwrap_or("320k");
    let norm: Vec<&str> = declared.iter().filter_map(|q| normalize_quality(q)).collect();
    if explicit.is_none() && !norm.is_empty() {
        for cand in ["flac24bit", "flac", "320k", "128k"] {
            if norm.contains(&cand) {
                return cand.to_string();
            }
        }
    }
    if norm.contains(&want) {
        return want.to_string();
    }
    for cand in ["flac24bit", "flac", "320k", "128k"] {
        if norm.contains(&cand) {
            return cand.to_string();
        }
    }
    want.to_string()
}

/// 流畅优先的档位选择：试听/播放链路的「自动」音质用。
/// 有声明时选脚本声明的最低档（128k → 320k → flac → flac24bit），
/// 只声明无损档时才取无损；一个都没声明的脚本按 128k 下发。
pub fn pick_quality_smooth(declared: &[String]) -> String {
    let norm: Vec<&str> = declared.iter().filter_map(|q| normalize_quality(q)).collect();
    for cand in ["128k", "320k", "flac", "flac24bit"] {
        if norm.contains(&cand) {
            return cand.to_string();
        }
    }
    "128k".to_string()
}

/// 多歌手拼接：LX 生态统一用「、」。
pub fn join_singer(names: &[String]) -> String {
    let mut out = String::new();
    for raw in names {
        let mut piece = raw.trim().to_string();
        if piece.is_empty() {
            continue;
        }
        for sep in [" / ", "/", ", ", ",", "&", ";", "；", "、"] {
            piece = piece.replace(sep, "、");
        }
        while piece.contains("、、") {
            piece = piece.replace("、、", "、");
        }
        let piece = piece.trim_matches('、').trim();
        if piece.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('、');
        }
        out.push_str(piece);
    }
    out
}

/// 请求动作。`musicUrl` 是取链，`lyric`/`pic` 是附属资源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LxAction {
    MusicUrl,
    Lyric,
    Pic,
}

impl LxAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LxAction::MusicUrl => "musicUrl",
            LxAction::Lyric => "lyric",
            LxAction::Pic => "pic",
        }
    }

    pub fn parse(raw: &str) -> Option<LxAction> {
        Some(match raw.trim() {
            "musicUrl" => LxAction::MusicUrl,
            "lyric" => LxAction::Lyric,
            "pic" => LxAction::Pic,
            _ => return None,
        })
    }
}

/// 脚本声明的一个源。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSource {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub actions: Vec<String>,
    /// 注意是 `qualitys`（生态里就这么拼），不是 `qualities`。
    #[serde(default)]
    pub qualitys: Vec<String>,
}

impl ScriptSource {
    pub fn supports(&self, action: LxAction) -> bool {
        self.actions.iter().any(|a| a == action.as_str())
    }
}

/// 脚本自报的元信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
}

/// 宿主 `/list` 的结果：脚本声明了哪些源、自报什么版本。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptDecl {
    #[serde(default)]
    pub sources: std::collections::BTreeMap<String, ScriptSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<ScriptMeta>,
}

impl ScriptDecl {
    pub fn source(&self, key: &str) -> Option<&ScriptSource> {
        self.sources.get(key)
    }

    /// 声明了 musicUrl 的源 key。
    pub fn music_url_sources(&self) -> Vec<&str> {
        self.sources
            .iter()
            .filter(|(_, s)| s.supports(LxAction::MusicUrl))
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

/// 传给脚本的歌曲信息（`lx.request` 的 `info`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicInfo {
    pub source: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album_name: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub interval: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub singer: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// 源内 id 在脚本里的别名，全部按需出现（`None` 不序列化）。
    ///
    /// 真脚本读的是**协议字段**而不是 `id`：4a30 的 `kg` 读 `musicInfo.hash`，
    /// `tx/wy/kw/mg` 读 `musicInfo.songmid`；5dac 的 `getSongId` 依次取
    /// `hash || songmid || id || rid || songId`。
    /// 所以要按源把同一个源内 id 摆到脚本期望的名字下，而不是全塞进扁平结构：
    /// 塞错位置（或塞空串）脚本会走另一条分支——`'songmid' in musicInfo` 这类
    /// 判断在生态里很常见。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub songmid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyright_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    /// 脚本自用的附加结构（`meta.qq.mid`、`meta.wy.url_id` 等）。
    /// 宿主不解释、不补造，只在调用方确实拿到源站原始结构时透传。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// 某个源内 id 在各脚本里读的名字。
///
/// 只有 `songmid` / `hash` / `rid` 是「同一个源内 id 的别名」；
/// `copyright_id` / `content_id` / `album_id` 是**源站另外给的字段**，
/// 拿不到就留 `None`（别用空串或拿 id 顶替——脚本对空串和 undefined 反应不同）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MusicAliases {
    pub hash: Option<String>,
    pub songmid: Option<String>,
    pub rid: Option<String>,
    pub copyright_id: Option<String>,
    pub content_id: Option<String>,
    pub album_id: Option<String>,
}

/// 按源把源内 id 摆到脚本期望的字段名下。
///
/// 依据（真脚本 + `tingyu-sources` 的 `Song.id` 语义）：
///
/// - kg：`Song.id` 是酷狗 `hash`，4a30 的 kg 读 `musicInfo.hash` → `hash = id`
/// - kw：`Song.id` 是酷我 `rid`，4a30 的 kw 读 `musicInfo.songmid`（5dac 的
///   `getSongId` 也认 `rid`）→ `songmid = id`、`rid = id`
/// - wy：`Song.id` 是网易云数字 id，4a30 的 wy 读 `musicInfo.songmid` → `songmid = id`
/// - mg：`Song.id` 是咪咕 id，4a30 的 mg 读 `musicInfo.songmid` → `songmid = id`
/// - tx：QQ 的 `songmid` 就是源内 id → `songmid = id`
///
/// 其它源（含本地）不猜：只留 `id`。
pub fn music_aliases(source: &str, id: &str) -> MusicAliases {
    let id = id.trim();
    if id.is_empty() {
        return MusicAliases::default();
    }
    let same = || Some(id.to_string());
    match source_key(source) {
        Some("kg") => MusicAliases {
            hash: same(),
            ..Default::default()
        },
        Some("kw") => MusicAliases {
            songmid: same(),
            rid: same(),
            ..Default::default()
        },
        Some("wy") | Some("mg") | Some("tx") => MusicAliases {
            songmid: same(),
            ..Default::default()
        },
        _ => MusicAliases::default(),
    }
}

/// 按源拼 `id`：各源要的字段不同，拼错脚本就查不到歌。
///
/// * kw：`songmid + rid`
/// * kg：`hash + songmid`
/// * tx：`songmid + songId`
/// * wy：`songmid`
/// * mg：`copyrightId + songmid`
pub fn music_id(source: &str, parts: &[&str]) -> String {
    let joined: String = parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let _ = source;
    joined
}

/// 从脚本返回的 `result` 里取直链：可能是字符串，也可能是 `{url}` / `{data}`。
pub fn result_url(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => valid_url(s),
        Value::Object(map) => {
            for key in ["url", "data"] {
                if let Some(Value::String(s)) = map.get(key) {
                    if let Some(u) = valid_url(s) {
                        return Some(u);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// 直链必须是 http(s) 且带 host。
pub fn valid_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 4096 {
        return None;
    }
    let lower = s.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let rest = &s[s.find("://").map(|i| i + 3)?..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.trim().is_empty() {
        return None;
    }
    Some(s.to_string())
}

/// 大小写不敏感地找字符串（脚本里 action 大小写常写错）。
pub fn has_string_fold(list: &[String], want: &str) -> bool {
    let want = want.to_lowercase();
    list.iter().any(|s| s.to_lowercase() == want)
}

/// 取链结果：最终要交给播放器的那条信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LxItem {
    pub source: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
    pub url: String,
    /// 恒为 true：这条直链由源站直接给出，不走本地转码。
    #[serde(default)]
    pub direct: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lx_script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lx_script_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quality: String,
    /// 失败时给前端的可读原因（成功时不出现）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lx_error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_key_accepts_aliases_and_chinese() {
        assert_eq!(source_key("wy"), Some("wy"));
        assert_eq!(source_key(" NetEase "), Some("wy"));
        assert_eq!(source_key("网易云"), Some("wy"));
        assert_eq!(source_key("qq音乐"), Some("tx"));
        assert_eq!(source_key("kugou"), Some("kg"));
        assert_eq!(source_key("spotify"), None);
    }

    #[test]
    fn canonical_source_covers_extra_platforms_and_aliases() {
        assert_eq!(canonical_source("qq音乐"), "tx");
        assert_eq!(canonical_source("qs"), "qs");
        assert_eq!(canonical_source("qishui"), "qs");
        assert_eq!(canonical_source("soda"), "qs");
        assert_eq!(canonical_source("汽水音乐"), "qs");
        assert_eq!(canonical_source("bilibili"), "bili");
        assert_eq!(canonical_source("哔哩哔哩"), "bili");
        assert_eq!(canonical_source("ximalaya"), "xmly");
        assert_eq!(canonical_source("ks"), "kuaishou");
        assert_eq!(canonical_source("yt"), "youtube");
        assert_eq!(canonical_source("quanminkge"), "qmkg");
        assert_eq!(canonical_source("  BiliBili "), "bili");
        assert_eq!(canonical_source("spotify"), "spotify");
        assert_eq!(canonical_source("   "), "");
        assert_eq!(source_label("bili"), "哔哩哔哩");
        assert_eq!(source_label("qs"), "汽水音乐");
        assert_eq!(source_label("youtube"), "YouTube");
        assert_eq!(source_label("qmkg"), "全民K歌");
        assert_eq!(source_label("spotify"), "spotify");
        assert!(is_builtin_source("qs"));
        assert!(!is_builtin_source("bili"));
    }

    #[test]
    fn declared_key_for_prefers_script_actual_key() {
        let mut sources = std::collections::BTreeMap::new();
        for k in ["qishui", "bilibili", "wy"] {
            sources.insert(k.to_string(), ScriptSource::default());
        }
        assert_eq!(declared_key_for(&sources, "qs").as_deref(), Some("qishui"));
        assert_eq!(declared_key_for(&sources, "soda").as_deref(), Some("qishui"));
        assert_eq!(declared_key_for(&sources, "bili").as_deref(), Some("bilibili"));
        assert_eq!(declared_key_for(&sources, "wy").as_deref(), Some("wy"));
        assert_eq!(declared_key_for(&sources, "spotify"), None);
    }

    #[test]
    fn quality_normalizes_variants() {
        assert_eq!(normalize_quality("FLAC"), Some("flac"));
        assert_eq!(normalize_quality("无损"), Some("flac"));
        assert_eq!(normalize_quality("320"), Some("320k"));
        assert_eq!(normalize_quality("hi-res"), Some("flac24bit"));
        assert_eq!(normalize_quality("ape"), None);
    }

    #[test]
    fn pick_quality_prefers_wanted_then_degrades() {
        let declared = vec!["128k".to_string(), "320k".to_string(), "flac".to_string()];
        assert_eq!(pick_quality(&declared, "320k"), "320k");
        assert_eq!(pick_quality(&declared, "flac24bit"), "flac", "没 24bit 就降到 flac");
        assert_eq!(pick_quality(&declared, "auto"), "flac", "auto 选脚本声明的最高档");
        assert_eq!(pick_quality(&declared, ""), "flac", "空音质等同 auto");
        let hires = vec!["128k".to_string(), "flac".to_string(), "flac24bit".to_string()];
        assert_eq!(pick_quality(&hires, "auto"), "flac24bit");
        let only128 = vec!["128k".to_string()];
        assert_eq!(pick_quality(&only128, "flac"), "128k");
        assert_eq!(pick_quality(&only128, "auto"), "128k");
        assert_eq!(pick_quality(&[], "flac"), "flac", "脚本没声明就原样传下去");
        assert_eq!(pick_quality(&[], "auto"), "320k", "没声明时 auto 仍按 320k 下发");
    }

    #[test]
    fn pick_quality_smooth_prefers_lowest_declared() {
        let declared = vec!["320k".to_string(), "flac".to_string()];
        assert_eq!(
            pick_quality_smooth(&declared),
            "320k",
            "只声明 320k/flac 时流畅模式应选 320k，不能回退到 flac"
        );
        let all = vec![
            "128k".to_string(),
            "320k".to_string(),
            "flac".to_string(),
            "flac24bit".to_string(),
        ];
        assert_eq!(pick_quality_smooth(&all), "128k");
        let only_lossless = vec!["flac".to_string()];
        assert_eq!(
            pick_quality_smooth(&only_lossless),
            "flac",
            "没低档只能取最低可用档"
        );
        assert_eq!(pick_quality_smooth(&[]), "128k", "没声明时按 128k 下发");
    }

    #[test]
    fn join_singer_unifies_separators() {
        assert_eq!(
            join_singer(&["周杰伦 / 方文山".into(), "  ".into(), "费玉清".into()]),
            "周杰伦、方文山、费玉清"
        );
        assert_eq!(join_singer(&["A,B".into()]), "A、B");
        assert_eq!(join_singer(&["A&&B".into()]), "A、B");
        assert_eq!(join_singer(&[]), "");
    }

    #[test]
    fn music_id_drops_empty_parts() {
        assert_eq!(music_id("wy", &["0039MnYb0qxYhV", ""]), "0039MnYb0qxYhV");
        assert_eq!(music_id("kg", &["HASH", "MID"]), "HASH_MID");
        assert_eq!(music_id("kw", &["", " "]), "");
    }

    #[test]
    fn result_url_accepts_string_and_object() {
        let s = serde_json::json!("https://a.test/x.flac");
        assert_eq!(result_url(&s).as_deref(), Some("https://a.test/x.flac"));
        let o = serde_json::json!({"url": "https://a.test/y.mp3"});
        assert_eq!(result_url(&o).as_deref(), Some("https://a.test/y.mp3"));
        let d = serde_json::json!({"data": "https://a.test/z.mp3"});
        assert_eq!(result_url(&d).as_deref(), Some("https://a.test/z.mp3"));
        let bad = serde_json::json!({"url": "ftp://a.test/z.mp3"});
        assert!(result_url(&bad).is_none());
        let n = serde_json::json!({"url": "http://"});
        assert!(result_url(&n).is_none(), "空 host 不算直链");
    }

    #[test]
    fn script_decl_lists_music_url_sources() {
        let decl: ScriptDecl = serde_json::from_str(
            r#"{"sources":{"wy":{"name":"网易","actions":["musicUrl","lyric"],"qualitys":["320k","flac"]},
                          "tx":{"name":"QQ","actions":["lyric"],"qualitys":["320k"]}}}"#,
        )
        .unwrap();
        assert_eq!(decl.music_url_sources(), vec!["wy"]);
        assert!(decl.source("wy").unwrap().supports(LxAction::MusicUrl));
        assert!(!decl.source("tx").unwrap().supports(LxAction::MusicUrl));
    }

    #[test]
    fn music_info_serializes_camel_case_without_empty_fields() {
        let info = MusicInfo {
            source: "wy".into(),
            name: "同花顺".into(),
            album_name: "专辑".into(),
            interval: 200,
            singer: "某某".into(),
            id: "123".into(),
            ..Default::default()
        };
        let j = serde_json::to_string(&info).unwrap();
        assert!(j.contains("\"albumName\":\"专辑\""), "{j}");
        assert!(j.contains("\"interval\":200"), "{j}");
        let bare = MusicInfo {
            source: "wy".into(),
            name: "x".into(),
            ..Default::default()
        };
        let j = serde_json::to_string(&bare).unwrap();
        assert_eq!(j, r#"{"source":"wy","name":"x"}"#);
    }

    #[test]
    fn has_string_fold_is_case_insensitive() {
        let list = vec!["MusicUrl".to_string()];
        assert!(has_string_fold(&list, "musicurl"));
        assert!(!has_string_fold(&list, "lyric"));
    }

    #[test]
    fn music_aliases_follow_source_conventions() {
        // 酷狗：源内 id 就是 hash，脚本（4a30 kg）读 musicInfo.hash。
        let kg = music_aliases("kugou", " CBFA7DDE592B23322E21E4BDAA9BE9F9 ");
        assert_eq!(kg.hash.as_deref(), Some("CBFA7DDE592B23322E21E4BDAA9BE9F9"));
        assert_eq!(kg.songmid, None, "kg 不该凭空多出 songmid");
        assert_eq!(kg.rid, None);

        // 酷我：源内 id 是 rid，脚本读 songmid（5dac 的 getSongId 也认 rid）。
        let kw = music_aliases("kw", "228908");
        assert_eq!(kw.songmid.as_deref(), Some("228908"));
        assert_eq!(kw.rid.as_deref(), Some("228908"));
        assert_eq!(kw.hash, None);

        // 网易云 / 咪咕 / QQ：脚本一律读 songmid。
        for src in ["netease", "wy", "migu", "mg", "qq", "tx"] {
            let a = music_aliases(src, "2668397359");
            assert_eq!(a.songmid.as_deref(), Some("2668397359"), "{src}");
            assert_eq!(a.hash, None, "{src}");
        }

        // 别名收敛：大写/空格/长名都算同一源。
        assert_eq!(music_aliases(" KuGou ", "abc").hash.as_deref(), Some("abc"));

        // 未知源与空 id 都不猜。
        let local = music_aliases("local", "abc");
        assert_eq!(local, MusicAliases::default());
        assert_eq!(music_aliases("kg", "  "), MusicAliases::default());
    }

    #[test]
    fn alias_fields_appear_only_when_set() {
        // 没设就别出现：node 路径与既有脚本靠 `'songmid' in info` 分支。
        let bare = MusicInfo {
            source: "wy".into(),
            name: "x".into(),
            ..Default::default()
        };
        let j = serde_json::to_string(&bare).unwrap();
        for key in ["hash", "songmid", "rid", "copyrightId", "contentId", "albumId", "meta"] {
            assert!(!j.contains(key), "未设置的 {key} 不该被序列化：{j}");
        }

        // 设了就按协议名出现（camelCase）。
        let a = music_aliases("kg", "deadbeef");
        let info = MusicInfo {
            source: "kg".into(),
            name: "晴天".into(),
            singer: "周杰伦".into(),
            id: "deadbeef".into(),
            hash: a.hash,
            songmid: a.songmid,
            rid: a.rid,
            ..Default::default()
        };
        let j = serde_json::to_string(&info).unwrap();
        assert!(j.contains("\"hash\":\"deadbeef\""), "{j}");
        assert!(!j.contains("songmid"), "{j}");
    }
}
