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
pub fn pick_quality(declared: &[String], want: &str) -> String {
    let want = normalize_quality(want).unwrap_or("320k");
    let norm: Vec<&str> = declared.iter().filter_map(|q| normalize_quality(q)).collect();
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
}

fn is_zero(v: &i64) -> bool {
    *v == 0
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
        let only128 = vec!["128k".to_string()];
        assert_eq!(pick_quality(&only128, "flac"), "128k");
        assert_eq!(pick_quality(&[], "flac"), "flac", "脚本没声明就原样传下去");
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
}
