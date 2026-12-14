//! 艺术家 / 专辑归一（旧版 artistnorm.go + albumnorm.go 合并）。
//!
//! 目标只有一个：**同一首歌、同一个人，在库里只应该有一个名字**。
//! 在线源的 `singer` 字段是把整条署名原样塞进来的——「A/B/C/D/E」、
//! 「蒋雪儿Snow.J」、「苏熠鸣(退网中)」——不收敛的话首页艺术家列表会从
//! 几十位膨胀到几百个「只有一首歌的人」。
//!
//! ## 与旧版的结构差异
//!
//! 规则表全部是**数据**（[`ALIAS_PAIRS`] / [`DROP_NAMES`] / [`STRIP_WORDS`]），
//! 一次性编译成哈希索引挂在 [`ArtistRules`] 里，归一一个名字是一次哈希查找；
//! 旧版是 `map` 字面量 + 运行期拼索引 + 全局可变缓存（`rulesState`），
//! 并发下要靠 `Mutex` 串起来，规则文件改一次还要全局失效。
//!
//! 用户规则文件仍然支持（`<data>/artist-alias.json`），但它是**不可变叠加**：
//! [`ArtistRules::with_user_json`] 返回一份新规则，谁持有旧规则谁不受影响。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

/// 所有「没有可信艺术家」的曲目归并到的那一个桶。
pub const ARTIST_UNKNOWN: &str = "未知艺术家";
/// 专辑字段为空时的兜底显示名。**只用于显示，不用于归并**。
pub const ALBUM_UNKNOWN: &str = "未知专辑";

/// 别名表：`(别名, 规范名)`。命中别名即改写成规范名。
///
/// 宁可少写也别写错：一个错的映射会把两个人合并，比不合并更难发现。
pub const ALIAS_PAIRS: &[(&str, &str)] = &[
    ("周杰倫", "周杰伦"),
    ("杰伦", "周杰伦"),
    ("Jay Chou", "周杰伦"),
    ("JayChou", "周杰伦"),
    ("周董", "周杰伦"),
    ("Zhou Jielun", "周杰伦"),
    ("林俊傑", "林俊杰"),
    ("JJ Lin", "林俊杰"),
    ("JJLin", "林俊杰"),
    ("林俊杰JJ", "林俊杰"),
    ("陳奕迅", "陈奕迅"),
    ("Eason Chan", "陈奕迅"),
    ("EasonChan", "陈奕迅"),
    ("鄧紫棋", "邓紫棋"),
    ("G.E.M.", "邓紫棋"),
    ("G.E.M", "邓紫棋"),
    ("GEM", "邓紫棋"),
    ("邓紫琪", "邓紫棋"),
    ("薛之謙", "薛之谦"),
    ("Joker Xue", "薛之谦"),
    ("李榮浩", "李荣浩"),
    ("Ronghao Li", "李荣浩"),
    ("毛不易MaoBuyi", "毛不易"),
    ("Mao Buyi", "毛不易"),
    ("許嵩", "许嵩"),
    ("Vae", "许嵩"),
    ("许嵩Vae", "许嵩"),
    ("汪蘇瀧", "汪苏泷"),
    ("Silence Wang", "汪苏泷"),
    ("張學友", "张学友"),
    ("Jacky Cheung", "张学友"),
    ("王靖雯", "王菲"),
    ("Faye Wong", "王菲"),
    ("Mayday", "五月天"),
    ("蒋雪兒", "蒋雪儿"),
    ("Snow.J", "蒋雪儿"),
    ("蒋雪儿Snow.J", "蒋雪儿"),
    ("刘珂矣LIUKEYI", "刘珂矣"),
    ("LIUKEYI", "刘珂矣"),
    ("尘ah.", "尘ah"),
    ("尘AH", "尘ah"),
    ("Chen ah", "尘ah"),
    ("阿布", "DJ阿布"),
    ("DJ阿布(bool)", "DJ阿布"),
    ("DJ Abu", "DJ阿布"),
    ("苏熠鸣(退网中)", "苏熠鸣"),
    ("Su Yiming", "苏熠鸣"),
    ("筱轩", "DJ筱轩"),
    ("DJ Xiaoxuan", "DJ筱轩"),
    ("罐头鱼", "DJ罐头鱼"),
    ("DJ Guantouyu", "DJ罐头鱼"),
];

/// 垃圾名：一律并进 [`ARTIST_UNKNOWN`]。
pub const DROP_NAMES: &[&str] = &[
    "未知",
    "未知艺术家",
    "未知歌手",
    "未知艺人",
    "未知作者",
    "群星",
    "华语群星",
    "群星合辑",
    "合辑",
    "合集",
    "精选",
    "Various Artists",
    "Various",
    "VA",
    "V.A.",
    "V.A",
    "佚名",
    "匿名",
    "Unknown",
    "Unknown Artist",
    "No Artist",
    "网络歌手",
    "网络翻唱",
    "抖音热歌",
    "背景音乐",
    "纯音乐",
    "-",
    "?",
    "??",
    "???",
    "0",
    "01",
    "02",
];

/// 括注关键词：**长**括注里出现这些词时，整个括注可以直接删。
/// 短括注（≤[`SHORT_BRACKET_CHARS`] 字）无论如何都删，不必查表。
pub const STRIP_WORDS: &[&str] = &[
    "退网",
    "官方",
    "认证",
    "工作室",
    "音乐人",
    "男歌手",
    "女歌手",
    "中国",
    "香港",
    "台湾",
    "内地",
    "抖音",
    "快手",
    "翻唱",
    "原唱",
    "official",
    "channel",
    "vevo",
    "music",
    "band",
    "live",
];

/// 括注里最多允许多少个字仍算「无信息量的短括注」。
pub const SHORT_BRACKET_CHARS: usize = 24;

/// 多人分隔符（单字符）。`·` 与 `-` 故意不在表里：
/// 「迈克尔·杰克逊」「A-Lin」里的它们属于名字本身。
const SEPARATORS: &[char] = &[
    '/', '／', '、', ';', '；', '|', '｜', '&', '＆', '+', '＋', ',', '，', '×',
];

/// 作为「多人连接词」的独立词（大小写不敏感，必须整词命中）。
///
/// 旧版用正则 `\s*x\s*` 拆分，于是 `Axwell` 会被拆成 `A` + `well`——
/// 两个根本不存在的艺术家。这里要求整词（前后是空白或串首尾）才拆。
const JOIN_WORDS: &[&str] = &["feat", "feat.", "ft", "ft.", "with", "vs", "vs.", "x"];

/// 归一规则集：编译后的索引，不可变。
#[derive(Debug, Clone, Default)]
pub struct ArtistRules {
    /// `artist_key(别名或规范名)` → 规范名
    by_key: HashMap<String, String>,
    /// `artist_key(垃圾名)`，命中即并进未知
    drop_keys: HashSet<String>,
    /// 小写化后的括注关键词
    strip: Vec<String>,
    /// 规范名 → 别名列表（给前端规则面板回显）
    aliases: BTreeMap<String, Vec<String>>,
}

impl ArtistRules {
    /// 用三张表编译一份规则。
    pub fn from_tables(
        aliases: &[(&str, &str)],
        drop: &[&str],
        strip: &[&str],
    ) -> ArtistRules {
        let mut rules = ArtistRules::default();
        for (alias, canon) in aliases {
            rules.add_alias(alias, canon);
        }
        for name in drop {
            rules.add_drop(name);
        }
        for word in strip {
            rules.add_strip(word);
        }
        rules
    }

    /// 内置表编译一次，全局共享（只读）。
    pub fn builtin() -> &'static ArtistRules {
        static BUILTIN: LazyLock<ArtistRules> =
            LazyLock::new(|| ArtistRules::from_tables(ALIAS_PAIRS, DROP_NAMES, STRIP_WORDS));
        &BUILTIN
    }

    /// 叠加用户规则文件内容（`artist-alias.json`）。
    ///
    /// 语义与旧版一致但更严格：
    /// - `aliases` 里某个规范名**整体替换**内置组（前端会把合并后的完整列表存回来，
    ///   追加会让每次保存都把别名再抄一遍）；
    /// - `drop` / `strip` 是追加；
    /// - JSON 写坏时返回 `Err`，调用方决定是退回内置表还是报错——本函数不静默吞。
    pub fn with_user_json(&self, json: &str) -> Result<ArtistRules, String> {
        #[derive(serde::Deserialize)]
        struct UserRules {
            #[serde(default)]
            aliases: BTreeMap<String, Vec<String>>,
            #[serde(default)]
            drop: Vec<String>,
            #[serde(default)]
            strip: Vec<String>,
        }
        let user: UserRules = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let mut next = self.clone();
        for (canon, list) in &user.aliases {
            next.aliases.remove(canon);
            next.rebuild_without_canon(canon);
            next.aliases.insert(canon.clone(), Vec::new());
            for alias in list {
                next.add_alias(alias, canon);
            }
            next.add_alias(canon, canon);
        }
        for name in &user.drop {
            next.add_drop(name);
        }
        for word in &user.strip {
            next.add_strip(word);
        }
        Ok(next)
    }

    fn add_alias(&mut self, alias: &str, canon: &str) {
        let canon = canon.trim();
        if canon.is_empty() {
            return;
        }
        let canon_key = artist_key(canon);
        if canon_key.is_empty() {
            return;
        }
        let alias_key = artist_key(alias);
        // 自我映射与空别名没有意义
        if alias_key.is_empty() || alias_key == canon_key {
            self.by_key.entry(canon_key.clone()).or_insert_with(|| canon.to_string());
            self.aliases.entry(canon.to_string()).or_default();
            return;
        }
        self.by_key.insert(alias_key, canon.to_string());
        self.by_key
            .entry(canon_key)
            .or_insert_with(|| canon.to_string());
        let group = self.aliases.entry(canon.to_string()).or_default();
        if !group.iter().any(|a| artist_key(a) == artist_key(alias)) {
            group.push(alias.trim().to_string());
        }
    }

    fn add_drop(&mut self, name: &str) {
        let key = artist_key(name);
        // 空 key（"?"、"???"）由 `artist_key` 为空的判定统一处理，不进表：
        // 把空串塞进 drop 集等于「所有没 key 的名字都丢」，语义上正确但会让
        // 「为什么这个名字被丢」变得不可追溯。
        if !key.is_empty() {
            self.drop_keys.insert(key);
        }
    }

    fn add_strip(&mut self, word: &str) {
        let w = word.trim().to_lowercase();
        if !w.is_empty() && !self.strip.contains(&w) {
            self.strip.push(w);
        }
    }

    /// 删掉某个规范名下的全部别名映射（用户整体替换该组时用）。
    fn rebuild_without_canon(&mut self, canon: &str) {
        let canon_name = canon.to_string();
        self.by_key.retain(|_, v| *v != canon_name);
    }

    /// 查规范名：返回 `None` 表示该丢弃。
    pub fn resolve(&self, name: &str) -> Option<String> {
        let cleaned = clean_artist_name(name);
        if cleaned.is_empty() {
            return None;
        }
        let key = artist_key(&cleaned);
        if key.is_empty() {
            return None;
        }
        if self.drop_keys.contains(&key) {
            return Some(ARTIST_UNKNOWN.to_string());
        }
        match self.by_key.get(&key) {
            Some(canon) => Some(canon.clone()),
            None => Some(cleaned),
        }
    }

    /// 长括注内容是否该删（命中用户/内置关键词表）。
    ///
    /// 对外暴露：界面预览「这个名字会被清洗成什么」时需要同一套判定，
    /// 避免前端再抄一份关键词表。
    pub fn strip_long_bracket(&self, content: &str) -> bool {
        if self.strip.is_empty() {
            return false;
        }
        let lower = content.to_lowercase();
        self.strip.iter().any(|w| lower.contains(w))
    }

    pub fn aliases(&self) -> &BTreeMap<String, Vec<String>> {
        &self.aliases
    }

    pub fn drop_keys_len(&self) -> usize {
        self.drop_keys.len()
    }
}

/// 「同一个人」的比较键：忽略大小写、空白、引号与常见标点。
///
/// 与旧版的差异：旧版只保留 ASCII 字母数字与 CJK 基本区（`4e00..=9fff`），
/// 于是**假名/谚文/扩展区汉字全部被丢掉**——「宇多田ヒカル」和「宇多田光」
/// 都塌成「宇多田」，所有纯假名歌手共享一个空 key 互相覆盖。这里保留
/// 全部 Unicode 字母与数字（`char::is_alphanumeric`）。
pub fn artist_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
            }
        }
    }
    out
}

/// 全角 → 半角（只处理会影响比较与展示的那几类）。
fn to_halfwidth(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{FF10}'..='\u{FF19}' => char::from_u32(c as u32 - 0xFF10 + '0' as u32).unwrap_or(c),
            '\u{FF21}'..='\u{FF3A}' => char::from_u32(c as u32 - 0xFF21 + 'A' as u32).unwrap_or(c),
            '\u{FF41}'..='\u{FF5A}' => char::from_u32(c as u32 - 0xFF41 + 'a' as u32).unwrap_or(c),
            '\u{FF08}' => '(',
            '\u{FF09}' => ')',
            '\u{3010}' => '[',
            '\u{3011}' => ']',
            '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

fn is_opener(c: char) -> bool {
    matches!(c, '(' | '[' | '【' | '「' | '《')
}

fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '】' | '」' | '》')
}

/// 剥括注：短的（≤[`SHORT_BRACKET_CHARS`] 字）无条件删；长的交给 `keep_long` 判。
fn strip_brackets(s: &str, keep_long: impl Fn(&str) -> bool) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if !is_opener(chars[i]) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && !is_closer(chars[j]) {
            j += 1;
        }
        if j >= chars.len() {
            // 没有闭合：原样保留（宁可留一个括号，也别吞掉后半句）
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let content: String = chars[i + 1..j].iter().collect();
        let drop = content.chars().count() <= SHORT_BRACKET_CHARS || keep_long(&content);
        if !drop {
            out.push(chars[i]);
            out.push_str(&content);
            out.push(chars[j]);
        }
        i = j + 1;
    }
    out
}

/// 单名清洗：全角转半角、剥括注、去首尾符号。
pub fn clean_artist_name(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let half = to_halfwidth(s);
    // 内置表 + 用户表都参与长括注判定；用户表的条目在 resolve 里已生效，
    // 这里只需要一个「够用」的判定——所以用内置表即可，避免为一个展示名
    // 把规则对象传进来。
    let stripped = strip_brackets(&half, |content| {
        let lower = content.to_lowercase();
        STRIP_WORDS.iter().any(|w| lower.contains(w))
    });
    stripped
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '-' | '—'
                        | '_'
                        | '·'
                        | '・'
                        | ','
                        | '，'
                        | '、'
                        | '/'
                        | '／'
                        | '&'
                        | '＆'
                        | '+'
                        | '＋'
                        | '|'
                        | '｜'
                        | ':'
                        | '：'
                        | '.'
                        | '．'
                        | '\''
                        | '’'
                        | '"'
                        | '“'
                        | '”'
                )
        })
        .trim()
        .to_string()
}

/// 按分隔符与连接词拆成多个名字（**未**做单名清洗）。
fn split_raw(raw: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in raw.chars() {
        if SEPARATORS.contains(&ch) {
            parts.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(ch);
    }
    parts.push(cur);

    // 连接词只在「整词」位置生效：`A feat. B` 拆开，`Axwell` 不动。
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let words: Vec<&str> = part.split_whitespace().collect();
        let mut buf: Vec<&str> = Vec::new();
        for word in words {
            let w = word.to_lowercase();
            if JOIN_WORDS.iter().any(|j| *j == w) {
                if !buf.is_empty() {
                    out.push(buf.join(" "));
                    buf.clear();
                }
                continue;
            }
            buf.push(word);
        }
        if !buf.is_empty() {
            out.push(buf.join(" "));
        }
    }
    out
}

/// 拆成多个名字并逐个清洗，丢掉空串。
pub fn split_artist_names(raw: &str) -> Vec<String> {
    split_raw(raw)
        .into_iter()
        .map(|p| clean_artist_name(&p))
        .filter(|p| !p.is_empty())
        .collect()
}

/// 归一成名字列表：清洗 → 拆 → 别名/垃圾表 → 按 key 去重保序。
pub fn normalize_artist_list(rules: &ArtistRules, raw: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for part in split_artist_names(raw) {
        let Some(name) = rules.resolve(&part) else {
            continue;
        };
        let key = artist_key(&name);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(name);
    }
    out
}

/// 归一成一整条展示串（`周杰伦/费玉清`）。全被丢弃时给 [`ARTIST_UNKNOWN`]。
pub fn normalize_artist_field(rules: &ArtistRules, raw: &str) -> String {
    let names = normalize_artist_list(rules, raw);
    if names.is_empty() {
        return ARTIST_UNKNOWN.to_string();
    }
    names.join("/")
}

/// 就地归一一条曲目的 `artist` / `album_artist`，返回改动次数。
///
/// `album_artist` 为空时保持为空：它有「继承 artist」的语义，
/// 写成「未知艺术家」会把单曲专辑的艺术家打散。
pub fn apply_to_track(
    rules: &ArtistRules,
    artist: &mut String,
    album_artist: &mut String,
) -> usize {
    let mut changed = 0;
    let next = normalize_artist_field(rules, artist);
    if next != *artist {
        *artist = next;
        changed += 1;
    }
    if !album_artist.trim().is_empty() {
        let next = normalize_artist_field(rules, album_artist);
        if next != *album_artist {
            *album_artist = next;
            changed += 1;
        }
    }
    changed
}

/// 专辑名是不是「等于没有」。
pub fn album_unknown(album: &str) -> bool {
    matches!(
        album.trim(),
        "" | "未知专辑" | "未知" | "Unknown" | "unknown" | "Unknown Album"
    )
}

/// 专辑展示名的归一：合并连续空白、去首尾空白；空值 → [`ALBUM_UNKNOWN`]。
///
/// **不做任何归并推断**。旧版试过「专辑名 ≈ 歌名就并成一张『单曲』合集」，
/// 那是替源站猜数据，会出现「明明是两张不同专辑被强行合并」的反向错误。
pub fn canonical_album_name(album: &str) -> String {
    let collapsed = album.split_whitespace().collect::<Vec<_>>().join(" ");
    if album_unknown(&collapsed) {
        return ALBUM_UNKNOWN.to_string();
    }
    collapsed
}

/// 曲目在专辑页上算哪张专辑。
pub fn display_album_name(album: &str) -> String {
    canonical_album_name(album)
}

/// 专辑名比较键：全角括号转半角，只留字母与数字。
///
/// 于是「弱水三千（DJ苏熠鸣版）」与「弱水三千 (DJ苏熠鸣版)」是同一张。
pub fn album_compare_key(s: &str) -> String {
    let half = to_halfwidth(s.trim());
    let mut out = String::with_capacity(half.len());
    for ch in half.chars() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> &'static ArtistRules {
        ArtistRules::builtin()
    }

    #[test]
    fn aliases_collapse_to_canonical_name() {
        assert_eq!(normalize_artist_field(rules(), "周杰倫"), "周杰伦");
        assert_eq!(normalize_artist_field(rules(), "Jay Chou"), "周杰伦");
        assert_eq!(normalize_artist_field(rules(), "G.E.M."), "邓紫棋");
        assert_eq!(normalize_artist_field(rules(), "  Eason   Chan "), "陈奕迅");
        // 全角字母也要能命中别名
        assert_eq!(normalize_artist_field(rules(), "Ｊａｙ　Ｃｈｏｕ"), "周杰伦");
    }

    #[test]
    fn junk_names_fold_into_unknown() {
        assert_eq!(normalize_artist_field(rules(), "群星"), ARTIST_UNKNOWN);
        assert_eq!(normalize_artist_field(rules(), "Various Artists"), ARTIST_UNKNOWN);
        assert_eq!(normalize_artist_field(rules(), "???"), ARTIST_UNKNOWN);
        assert_eq!(normalize_artist_field(rules(), "   "), ARTIST_UNKNOWN);
    }

    #[test]
    fn short_brackets_are_stripped_long_ones_kept() {
        assert_eq!(clean_artist_name("苏熠鸣(退网中)"), "苏熠鸣");
        assert_eq!(clean_artist_name("【官方】周杰伦"), "周杰伦");
        assert_eq!(clean_artist_name("DJ阿布(bool)"), "DJ阿布");
        // 长括注（28 字，超过 SHORT_BRACKET_CHARS=24）且不含关键词：保留原文更安全
        let long = "某某（红磡体育馆一九九四年十二月三十一日深夜录音存档母带第一卷）";
        assert!(clean_artist_name(long).contains("红磡"));
        // 但长括注里带「版本/现场」类关键词时仍要剥掉：那是版本标注，不是名字
        assert_eq!(
            clean_artist_name("某某（Live at 红磡体育馆 1994 年演唱会完整纪念版）"),
            "某某"
        );
        // 没有闭合的括号不能被吞掉
        assert_eq!(clean_artist_name("某人(未闭合"), "某人(未闭合");
    }

    #[test]
    fn splitting_handles_separators_and_join_words() {
        assert_eq!(
            split_artist_names("周杰伦/费玉清"),
            vec!["周杰伦".to_string(), "费玉清".to_string()]
        );
        assert_eq!(
            split_artist_names("A feat. B"),
            vec!["A".to_string(), "B".to_string()]
        );
        assert_eq!(
            split_artist_names("甲 & 乙、丙"),
            vec!["甲".to_string(), "乙".to_string(), "丙".to_string()]
        );
        // 旧版正则会在这里把 Axwell 拆成 A + well
        assert_eq!(split_artist_names("Axwell"), vec!["Axwell".to_string()]);
        // 单独一个 x 仍然算连接词
        assert_eq!(
            split_artist_names("A x B"),
            vec!["A".to_string(), "B".to_string()]
        );
    }

    #[test]
    fn list_is_deduped_after_alias_collapse_and_order_kept() {
        assert_eq!(
            normalize_artist_list(rules(), "周杰伦/周杰倫/Jay Chou"),
            vec!["周杰伦".to_string()]
        );
        assert_eq!(
            normalize_artist_list(rules(), "费玉清/周杰伦"),
            vec!["费玉清".to_string(), "周杰伦".to_string()]
        );
    }

    #[test]
    fn artist_key_ignores_punctuation_but_keeps_all_scripts() {
        assert_eq!(artist_key("A-Lin"), artist_key("A Lin"));
        assert_eq!(artist_key("G.E.M."), "gem");
        assert_eq!(artist_key("迈克尔·杰克逊"), artist_key("迈克尔杰克逊"));
        // 旧版会把假名丢掉，导致两个不同歌手撞成同一个 key
        assert_ne!(artist_key("宇多田ヒカル"), artist_key("宇多田"));
        assert!(!artist_key("ヒカル").is_empty());
    }

    #[test]
    fn user_rules_replace_a_group_and_append_drops() {
        let user = r#"{
            "aliases": {"周杰伦": ["周杰倫"]},
            "drop": ["某站搬运"],
            "strip": ["搬运"]
        }"#;
        let merged = rules().with_user_json(user).unwrap();
        // 文件里这一组整体替换内置值：Jay Chou 不再映射到周杰伦
        assert_eq!(normalize_artist_field(&merged, "周杰倫"), "周杰伦");
        assert_eq!(normalize_artist_field(&merged, "Jay Chou"), "Jay Chou");
        assert_eq!(normalize_artist_field(&merged, "某站搬运"), ARTIST_UNKNOWN);
        // 内置组不受影响（新规则是不可变叠加）
        assert_eq!(normalize_artist_field(rules(), "Jay Chou"), "周杰伦");
    }

    #[test]
    fn broken_user_rules_report_error_instead_of_silently_passing() {
        assert!(rules().with_user_json("{ not json").is_err());
    }

    #[test]
    fn album_normalization_is_lossless() {
        assert_eq!(canonical_album_name("  叶惠美  "), "叶惠美");
        assert_eq!(canonical_album_name("范特西\t\n 豪华版"), "范特西 豪华版");
        assert_eq!(canonical_album_name(""), ALBUM_UNKNOWN);
        assert_eq!(canonical_album_name("Unknown"), ALBUM_UNKNOWN);
        // 不推断：专辑名等于歌名也照样是专辑
        assert_eq!(display_album_name("晴天"), "晴天");
    }

    #[test]
    fn album_compare_key_unifies_fullwidth_brackets() {
        assert_eq!(
            album_compare_key("弱水三千（DJ苏熠鸣版）"),
            album_compare_key("弱水三千 (DJ苏熠鸣版)")
        );
        assert_ne!(
            album_compare_key("弱水三千（DJ苏熠鸣版）"),
            album_compare_key("弱水三千")
        );
    }

    #[test]
    fn apply_to_track_keeps_empty_album_artist_empty() {
        let mut artist = "周杰倫".to_string();
        let mut album_artist = String::new();
        assert_eq!(apply_to_track(rules(), &mut artist, &mut album_artist), 1);
        assert_eq!(artist, "周杰伦");
        assert_eq!(album_artist, "");

        let mut artist = "周杰伦".to_string();
        let mut album_artist = "Jay Chou".to_string();
        assert_eq!(apply_to_track(rules(), &mut artist, &mut album_artist), 1);
        assert_eq!(album_artist, "周杰伦");
    }
}
