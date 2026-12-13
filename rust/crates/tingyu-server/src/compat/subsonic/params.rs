//! 查询参数解析（保留重复键）。
//!
//! 为什么不用 `axum::extract::Query<HashMap<String,String>>`：Subsonic 里
//! **重复参数是常态**——`star?id=a&id=b&id=c`、`updatePlaylist?songIdToAdd=…&…`、
//! `createPlaylist?songId=…&songId=…`。HashMap 会把同名字段折成一个（留哪个还
//! 取决于 serde 的实现），结果就是「批量加 20 首，只进去 1 首」这种无声的错。
//!
//! 所以这里自己解析成有序键值对，同时提供 `get`（取第一个，等价 Go 的
//! `r.URL.Query().Get`）与 `all`（取全部）。

/// 解析后的参数表（保持原始顺序）。
#[derive(Debug, Clone, Default)]
pub struct Params {
    pairs: Vec<(String, String)>,
}

impl Params {
    /// 从 `a=1&b=2&a=3` 这样的原始 query 解析。不 panic：非法百分号编码原样保留。
    pub fn parse(raw: &str) -> Self {
        let raw = raw.trim_start_matches('?');
        let mut pairs = Vec::new();
        if raw.is_empty() {
            return Self { pairs };
        }
        for seg in raw.split('&') {
            if seg.is_empty() {
                continue;
            }
            let (k, v) = match seg.split_once('=') {
                Some((k, v)) => (k, v),
                None => (seg, ""),
            };
            pairs.push((decode(k), decode(v)));
        }
        Self { pairs }
    }

    /// 第一个值（Go `Query().Get`）。
    pub fn get(&self, key: &str) -> &str {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }

    /// 去空白后的第一个值。
    pub fn trimmed(&self, key: &str) -> String {
        self.get(key).trim().to_string()
    }

    /// 全部值（保持顺序，跳过空串）。
    pub fn all(&self, key: &str) -> Vec<String> {
        self.pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    }

    /// 任一名字的第一个非空值（`u` / `username` 这类别名用）。
    pub fn first_of(&self, keys: &[&str]) -> String {
        for k in keys {
            let v = self.trimmed(k);
            if !v.is_empty() {
                return v;
            }
        }
        String::new()
    }

    /// 参数是否出现过（值为空也算）。当前只有单测用。
    #[allow(dead_code)]
    pub fn has(&self, key: &str) -> bool {
        self.pairs.iter().any(|(k, _)| k == key)
    }

    pub fn int(&self, key: &str, def: i32) -> i32 {
        self.get(key).trim().parse::<i32>().unwrap_or(def)
    }

    /// `1` / `true` / `yes` / `on` 都算真（各客户端写法不一致）。
    pub fn flag(&self, key: &str) -> bool {
        let v = self.get(key).trim();
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
            || v.eq_ignore_ascii_case("on")
    }

    /// 是否要 JSON 响应。
    ///
    /// 旧版认 `f=json`（Subsonic 官方写法），OpenSubsonic 客户端会用
    /// `format=json`（`format` 同时也是「转码目标格式」参数，但那只在
    /// stream/download 里有意义，两者不冲突）。两个都认。
    pub fn wants_json(&self) -> bool {
        let f = self.get("f").trim();
        if f.eq_ignore_ascii_case("json") {
            return true;
        }
        self.get("format").trim().eq_ignore_ascii_case("json")
            || self.get("format").trim().eq_ignore_ascii_case("jsonp")
    }
}

/// 百分号解码：`+` → 空格，`%XX` → 字节，非法序列原样保留。
fn decode(s: &str) -> String {
    if !s.contains('%') && !s.contains('+') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                match (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push(h * 16 + l);
                        i += 3;
                    }
                    _ => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_duplicate_keys_in_order() {
        let p = Params::parse("id=a&id=b&id=c");
        assert_eq!(p.get("id"), "a");
        assert_eq!(p.all("id"), vec!["a", "b", "c"]);
    }

    #[test]
    fn decodes_percent_and_plus() {
        let p = Params::parse("query=%E5%91%A8%E6%9D%B0%E4%BC%A6&title=a+b");
        assert_eq!(p.get("query"), "周杰伦");
        assert_eq!(p.get("title"), "a b");
    }

    #[test]
    fn invalid_escape_is_kept_verbatim() {
        let p = Params::parse("p=enc%3Azz&bad=%zz");
        assert_eq!(p.get("p"), "enc:zz");
        assert_eq!(p.get("bad"), "%zz");
    }

    #[test]
    fn bare_key_has_empty_value() {
        let p = Params::parse("flag&x=1");
        assert!(p.has("flag"));
        assert_eq!(p.get("flag"), "");
    }

    #[test]
    fn json_negotiation() {
        assert!(Params::parse("f=json").wants_json());
        assert!(Params::parse("format=JSON").wants_json());
        assert!(!Params::parse("f=xml").wants_json());
        assert!(!Params::parse("format=mp3").wants_json());
    }

    #[test]
    fn flags_accept_client_spellings() {
        assert!(Params::parse("starred=1").flag("starred"));
        assert!(Params::parse("starred=true").flag("starred"));
        assert!(Params::parse("starred=TRUE").flag("starred"));
        assert!(!Params::parse("starred=0").flag("starred"));
    }

    #[test]
    fn first_of_returns_alias_value() {
        let p = Params::parse("username=admin");
        assert_eq!(p.first_of(&["u", "username"]), "admin");
        let p = Params::parse("u=bob&username=admin");
        assert_eq!(p.first_of(&["u", "username"]), "bob");
    }
}
