//! 极小的 XML 拼装器。
//!
//! 为什么不用 xml crate：这一层的**对外契约就是字节形状**（属性名、元素顺序、
//! 空元素写法）。`encoding/xml` 在 Go 侧的输出是可预期的，用通用序列化库反而
//! 会在属性顺序、自闭合写法、空文本处理上产生差异，客户端解析器再严格一点就炸。
//! 所以这里只提供四个原语（开标签 / 关标签 / 空元素 / 文本），形状由 `model.rs`
//! 显式写死。
//!
//! 转义规则照 Go `encoding/xml`：
//! - 属性值：`& < > " '` 与 `\n \r \t` 转义（Go 会写成 `&#xA;` 这类数字引用）；
//! - 文本节点：`& < >` 转义，`\r` 转成 `&#13;`，其余原样（中文不进 CDATA）。

use std::fmt::Write as _;

/// 元素属性表。构造时用链式写法，`opt` / `opt_num` 在值为空时跳过该属性
/// （对应 Go 的 `,omitempty`）。
#[derive(Debug, Clone, Default)]
pub struct Attrs {
    items: Vec<(String, String)>,
}

impl Attrs {
    pub fn new() -> Self {
        Self::default()
    }

    /// 无条件写入。
    pub fn s(mut self, key: &str, value: &str) -> Self {
        self.items.push((key.to_string(), value.to_string()));
        self
    }

    /// 空字符串时跳过（Go `,omitempty`）。
    pub fn opt(mut self, key: &str, value: &str) -> Self {
        if !value.is_empty() {
            self.items
                .push((key.to_string(), value.to_string()));
        }
        self
    }

    pub fn num(mut self, key: &str, value: i64) -> Self {
        self.items.push((key.to_string(), value.to_string()));
        self
    }

    /// 0 时跳过（Go `,omitempty`）。
    pub fn opt_num(mut self, key: &str, value: i64) -> Self {
        if value != 0 {
            self.items.push((key.to_string(), value.to_string()));
        }
        self
    }

    pub fn boolean(mut self, key: &str, value: bool) -> Self {
        self.items
            .push((key.to_string(), if value { "true" } else { "false" }.to_string()));
        self
    }

    /// 追加另一组属性（nowPlaying 的 entry 要把 song 属性与 username 合并）。
    pub fn append(mut self, other: Attrs) -> Self {
        self.items.extend(other.items);
        self
    }
}

/// XML 输出缓冲。
#[derive(Debug, Default)]
pub struct Xml {
    buf: String,
}

impl Xml {
    pub fn new() -> Self {
        Self {
            buf: String::with_capacity(512),
        }
    }

    pub fn into_string(self) -> String {
        self.buf
    }

    pub fn raw(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    pub fn open(&mut self, name: &str, attrs: &Attrs) {
        self.buf.push('<');
        self.buf.push_str(name);
        write_attrs(&mut self.buf, attrs);
        self.buf.push('>');
    }

    pub fn close(&mut self, name: &str) {
        let _ = write!(self.buf, "</{name}>");
    }

    /// 只有属性的元素。
    ///
    /// 刻意写成 `<x a="1"></x>` 而不是 `<x a="1"/>`：Go 的 `encoding/xml` 对
    /// struct 输出就是前一种，保持字节形状一致，方便和旧实现做 diff 验收。
    pub fn empty(&mut self, name: &str, attrs: &Attrs) {
        self.open(name, attrs);
        self.close(name);
    }

    /// 文本节点（转义）。
    pub fn text(&mut self, s: &str) {
        escape_into(&mut self.buf, s, false);
    }

    /// 带文本的元素。
    pub fn text_elem(&mut self, name: &str, text: &str, attrs: &Attrs) {
        self.open(name, attrs);
        self.text(text);
        self.close(name);
    }
}

fn write_attrs(out: &mut String, attrs: &Attrs) {
    for (k, v) in attrs.items.iter() {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        escape_into(out, v, true);
        out.push('"');
    }
}

/// 转义。`attr == true` 时按属性值规则（含引号与空白）。
pub fn escape_into(out: &mut String, s: &str, attr: bool) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\'' if attr => out.push_str("&#39;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' if attr => out.push_str("&#13;"),
            '\t' if attr => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

/// 属性值转义（供 JSON 侧不需要、但测试要用的场景）。
#[cfg(test)]
pub fn escape_attr(s: &str) -> String {
    let mut out = String::new();
    escape_into(&mut out, s, true);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_element_keeps_go_shape() {
        let mut x = Xml::new();
        x.empty("song", &Attrs::new().s("id", "abc").boolean("isDir", false));
        assert_eq!(x.into_string(), r#"<song id="abc" isDir="false"></song>"#);
    }

    #[test]
    fn opt_attrs_are_skipped_when_empty() {
        let mut x = Xml::new();
        x.empty(
            "album",
            &Attrs::new()
                .s("id", "1")
                .opt("genre", "")
                .opt("artist", "A")
                .opt_num("year", 0),
        );
        assert_eq!(x.into_string(), r#"<album id="1" artist="A"></album>"#);
    }

    #[test]
    fn text_and_attr_escaping() {
        let mut x = Xml::new();
        x.text_elem("lyrics", "a<b>c & \"d\"", &Attrs::new().opt("artist", "A&B"));
        assert_eq!(
            x.into_string(),
            r#"<lyrics artist="A&amp;B">a&lt;b&gt;c &amp; "d"</lyrics>"#
        );
    }

    #[test]
    fn newline_in_attr_becomes_char_ref() {
        assert_eq!(escape_attr("a\nb"), "a&#10;b");
    }

    #[test]
    fn attrs_append_preserves_order() {
        let base = Attrs::new().s("id", "x");
        let merged = base.append(Attrs::new().s("username", "admin"));
        let mut x = Xml::new();
        x.empty("entry", &merged);
        assert_eq!(x.into_string(), r#"<entry id="x" username="admin"></entry>"#);
    }
}
