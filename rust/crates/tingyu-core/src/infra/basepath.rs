//! 反向代理子路径前缀（对应 Go 的 basepath.go）。
//!
//! 部署在 `https://host/music/` 时，外部请求带 `/music` 前缀，而内部路由表
//! 是不带前缀的。这个模块负责两件事：
//! - 剥前缀（并且 `/music` 要 307 到 `/music/`，否则页面里的相对路径会算错一层）；
//! - 重写 HTML/CSS/JS 里的**根相对**路径（`"/api/…"` → `"/music/api/…"`），
//!   只认带引号的字面量，避免误改正文文字。

use crate::infra::InfraError;

/// 需要重写的根相对路径片段（带引号的字面量才处理）。
const REWRITE_RESTS: [&str; 8] = [
    "/api/",
    "/s/",
    "/style.css",
    "/app.js",
    "/assets/",
    "/favicon",
    "/music/",
    "/trimcon",
];

const REWRITABLE_TYPES: [&str; 5] = [
    "text/html",
    "text/css",
    "application/javascript",
    "text/javascript",
    "application/json",
];

/// 归一化前缀：去空白、去首尾 `/`。空串表示不启用。
pub fn normalize_prefix(p: &str) -> String {
    p.trim().trim_matches('/').to_string()
}

/// 路由判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// 不归本前缀管，原样交给下游。
    Pass,
    /// 需要 307 到带尾斜杠的地址（`Location` 已含 query）。
    Redirect(String),
    /// 剥掉前缀后的内部路径。
    Strip { path: String, raw_path: Option<String> },
}

/// 子路径处理器。`prefix` 归一化后的形式（如 `music`），`mount` 是带前导斜杠的
/// 外部挂载点（如 `/music`）。
#[derive(Debug, Clone, Default)]
pub struct BasePathHandler {
    prefix: String,
    mount: String,
}

impl BasePathHandler {
    pub fn new(prefix: &str) -> Self {
        let prefix = normalize_prefix(prefix);
        let mount = if prefix.is_empty() {
            String::new()
        } else {
            format!("/{prefix}")
        };
        Self { prefix, mount }
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn mount(&self) -> &str {
        &self.mount
    }

    pub fn is_active(&self) -> bool {
        !self.prefix.is_empty()
    }

    /// 判定请求路径该怎么走。
    pub fn route(&self, path: &str, query: &str) -> Route {
        if !self.is_active() {
            return Route::Pass;
        }
        if path == self.mount {
            let qs = if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            };
            return Route::Redirect(format!("{}/{qs}", self.mount));
        }
        let with_slash = format!("{}/", self.mount);
        match path.strip_prefix(&with_slash) {
            Some(rest) => Route::Strip {
                path: format!("/{rest}"),
                raw_path: None,
            },
            None => Route::Pass,
        }
    }

    /// `RawPath`（保留原始转义形态）的同类处理；不归本前缀管时返回 `None`。
    pub fn strip_raw_path(&self, raw_path: &str) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let with_slash = format!("{}/", self.mount);
        let rest = raw_path.strip_prefix(&with_slash)?;
        Some(format!("/{rest}"))
    }

    /// 校验前缀本身是否合法（只允许字母数字与 `-_`）。
    pub fn validate(&self) -> Result<(), InfraError> {
        if self.prefix.is_empty() {
            return Ok(());
        }
        if self
            .prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            Ok(())
        } else {
            Err(InfraError::msg(format!(
                "子路径前缀只能包含字母、数字、- 和 _：{}",
                self.prefix
            )))
        }
    }
}

/// 把正文里的根相对路径改写成带前缀的形式。
///
/// 幂等：已经带过前缀（`"/<prefix>/…"`）的片段原样保留，重复调用不会叠加。
pub fn add_base_path(body: &str, prefix: &str) -> String {
    let p = normalize_prefix(prefix);
    if p.is_empty() {
        return body.to_string();
    }
    let mounted = format!("/{p}");
    // 已经挂载过的形态（`/music/…`），用于幂等判断
    let mounted_slash = format!("{mounted}/");
    let mut out = String::with_capacity(body.len() + 64);
    let mut i = 0usize;
    while i < body.len() {
        let rest = &body[i..];
        let first = match rest.chars().next() {
            Some(c) => c,
            None => break,
        };
        if first == '"' || first == '\'' || first == '`' {
            let after = &rest[1..];
            if after.starts_with(&mounted_slash) {
                // 已经是挂载后的形态，原样抄过去（只抄前缀，后面的部分交给下一轮逐字符处理）
                out.push(first);
                out.push_str(&mounted);
                i += 1 + mounted.len();
                continue;
            }
            if let Some(marker) = REWRITE_RESTS.iter().find(|m| after.starts_with(**m)) {
                out.push(first);
                out.push_str(&mounted);
                out.push_str(marker);
                i += 1 + marker.len();
                continue;
            }
        }
        out.push(first);
        i += first.len_utf8();
    }
    out
}

/// 只有可读文本类响应才值得重写；压缩过的（`Content-Encoding` 非 identity）跳过。
pub fn is_rewritable_content_type(content_type: &str, content_encoding: &str) -> bool {
    let ce = content_encoding.trim().to_lowercase();
    if !ce.is_empty() && ce != "identity" {
        return false;
    }
    let ct = content_type.trim().to_lowercase();
    REWRITABLE_TYPES.iter().any(|p| ct.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_normalization() {
        assert_eq!(normalize_prefix(""), "");
        assert_eq!(normalize_prefix("   "), "");
        assert_eq!(normalize_prefix("music"), "music");
        assert_eq!(normalize_prefix("/music/"), "music");
        assert_eq!(normalize_prefix(" /music "), "music");
        assert_eq!(normalize_prefix("a/b/"), "a/b");
    }

    #[test]
    fn inactive_handler_passes_everything() {
        let h = BasePathHandler::new("");
        assert!(!h.is_active());
        assert_eq!(h.route("/api/x", "a=1"), Route::Pass);
        assert_eq!(h.strip_raw_path("/api/x"), None);
        assert_eq!(add_base_path(r#"fetch("/api/x")"#, ""), r#"fetch("/api/x")"#);
    }

    #[test]
    fn redirects_bare_mount_to_slash() {
        let h = BasePathHandler::new("/music/");
        assert_eq!(h.mount(), "/music");
        assert_eq!(h.route("/music", ""), Route::Redirect("/music/".into()));
        assert_eq!(
            h.route("/music", "a=1&b=2"),
            Route::Redirect("/music/?a=1&b=2".into())
        );
    }

    #[test]
    fn strips_prefix_and_keeps_root_slash() {
        let h = BasePathHandler::new("music");
        assert_eq!(
            h.route("/music/", ""),
            Route::Strip {
                path: "/".into(),
                raw_path: None
            }
        );
        assert_eq!(
            h.route("/music/api/song", "id=1"),
            Route::Strip {
                path: "/api/song".into(),
                raw_path: None
            }
        );
        assert_eq!(h.route("/musical/api", ""), Route::Pass);
        assert_eq!(h.route("/", ""), Route::Pass);
        assert_eq!(h.route("/api/song", ""), Route::Pass);
    }

    #[test]
    fn raw_path_stripping() {
        let h = BasePathHandler::new("music");
        assert_eq!(
            h.strip_raw_path("/music/a%20b").as_deref(),
            Some("/a%20b")
        );
        assert_eq!(h.strip_raw_path("/music"), None);
        assert_eq!(h.strip_raw_path("/other"), None);
    }

    #[test]
    fn rewrites_quoted_root_paths() {
        let body = r#"<script>fetch("/api/songs");var a='/s/x';var b=`/assets/app.js`;</script>"#;
        let got = add_base_path(body, "music");
        assert!(got.contains(r#""/music/api/songs""#), "{got}");
        assert!(got.contains(r#"'/music/s/x'"#), "{got}");
        assert!(got.contains("`/music/assets/app.js`"), "{got}");
    }

    #[test]
    fn rewrite_is_idempotent() {
        let body = r#"<link href="/style.css"><script src="/app.js"></script>"#;
        let once = add_base_path(body, "music");
        let twice = add_base_path(&once, "music");
        assert_eq!(once, twice);
        assert!(once.contains(r#""/music/style.css""#));
        assert!(once.contains(r#""/music/app.js""#));
    }

    #[test]
    fn does_not_touch_unquoted_text() {
        let body = "访问 /api/songs 获取列表";
        assert_eq!(add_base_path(body, "music"), body);
    }

    #[test]
    fn content_type_gate() {
        assert!(is_rewritable_content_type("text/html; charset=utf-8", ""));
        assert!(is_rewritable_content_type("application/javascript", "identity"));
        assert!(is_rewritable_content_type("application/json", ""));
        assert!(!is_rewritable_content_type("text/html", "gzip"));
        assert!(!is_rewritable_content_type("image/png", ""));
        assert!(!is_rewritable_content_type("audio/mpeg", ""));
    }

    #[test]
    fn prefix_validation() {
        assert!(BasePathHandler::new("music").validate().is_ok());
        assert!(BasePathHandler::new("my-app_2").validate().is_ok());
        assert!(BasePathHandler::new("").validate().is_ok());
        assert!(BasePathHandler::new("a/b").validate().is_err());
        assert!(BasePathHandler::new("音").validate().is_err());
    }
}
