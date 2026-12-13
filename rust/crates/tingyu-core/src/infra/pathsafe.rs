//! 路径边界判定（对应 Go 的 pathsafe.go）。
//!
//! 这个模块存在的唯一理由：**绝不静默改指**。Go 版历史 bug 是 compat 层把
//! 根外的绝对路径静默改指 `roots[0]`，客户端拿返回的 path 去删除，删掉的是
//! 另一个目录里的同名文件。所以这里任何越界都返回 `InfraError::PathOutside`。
//!
//! 语义要点（逐条对齐 Go）：
//! - `canon_path` = Abs + Clean（词法归一，不碰磁盘）；
//! - `trim_sep` 保留根（`C:\`、`/`），其余去掉尾部分隔符；
//! - `path_equal` / `path_within` 大小写不敏感（Windows 语义）；
//! - `sanitize_sub` 拒绝绝对路径、盘符、任何 `..` 段；
//! - `join_under` 在词法检查之后再做一次符号链接实测，防止 root 内的
//!   symlink 把写入/删除引到 root 外。

use std::path::{Path, PathBuf};

use crate::infra::InfraError;

const SEP: char = std::path::MAIN_SEPARATOR;

fn is_sep(b: u8) -> bool {
    b == b'/' || (SEP == '\\' && b == b'\\')
}

fn split_segs(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in s.split('/') {
        if SEP == '\\' {
            for sub in part.split('\\') {
                out.push(sub.to_string());
            }
        } else {
            out.push(part.to_string());
        }
    }
    out
}

/// 拆出「根」（盘符 / 前导分隔符 / UNC 的 server+share），其余按段返回。
fn split_root(s: &str) -> (String, Vec<String>) {
    let bytes = s.as_bytes();
    let mut idx = 0usize;
    let mut root = String::new();
    if bytes.len() >= 2 && bytes[1] == b':' && (bytes[0] as char).is_ascii_alphabetic() {
        root.push_str(&s[..2]);
        idx = 2;
    }
    let mut k = idx;
    while k < bytes.len() && is_sep(bytes[k]) {
        k += 1;
    }
    let seps = k - idx;
    if seps > 0 {
        if seps >= 2 && root.is_empty() {
            // UNC：`\\server\share\...`
            let mut segs = split_segs(&s[k..]);
            if segs.len() >= 2 {
                let server = segs.remove(0);
                let share = segs.remove(0);
                root.push(SEP);
                root.push(SEP);
                root.push_str(&server);
                root.push(SEP);
                root.push_str(&share);
                root.push(SEP);
                return (root, segs);
            }
            root.push(SEP);
            root.push(SEP);
        } else {
            root.push(SEP);
        }
        idx = k;
    }
    (root, split_segs(&s[idx..]))
}

/// 词法归一，等价于 Go 的 `filepath.Clean`（不解析符号链接）。
pub fn clean_path(p: &str) -> String {
    let (root, segs) = split_root(p);
    let mut out: Vec<String> = Vec::new();
    for seg in segs {
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                if matches!(out.last(), Some(last) if last != "..") {
                    out.pop();
                } else if root.is_empty() {
                    out.push("..".to_string());
                }
            }
            other => out.push(other.to_string()),
        }
    }
    if root.is_empty() && out.is_empty() {
        return ".".to_string();
    }
    let mut s = root;
    for (i, seg) in out.iter().enumerate() {
        if i > 0 {
            s.push(SEP);
        }
        s.push_str(seg);
    }
    s
}

/// 绝对化 + 归一。空串保持空串（调用方用空串表示「未配置」）。
pub fn canon_path(p: &str) -> String {
    if p.trim().is_empty() {
        return String::new();
    }
    let raw = Path::new(p);
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(dir) => dir.join(raw),
            Err(_) => raw.to_path_buf(),
        }
    };
    clean_path(&abs.to_string_lossy())
}

/// 去掉尾部分隔符，但保留根。
pub fn trim_sep(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let bytes = p.as_bytes();
    // `C:\` / `/` / `\\server\share\`
    if p.len() == 1 && is_sep(bytes[0]) {
        return p.to_string();
    }
    if p.len() == 3 && bytes[1] == b':' && is_sep(bytes[2]) {
        return p.to_string();
    }
    let mut end = p.len();
    while end > 0 && is_sep(bytes[end - 1]) {
        end -= 1;
    }
    // 不要把一个只有根前缀的字符串裁成 `C:` 或空
    if end == 2 && bytes[1] == b':' {
        return p[..3.min(p.len())].to_string();
    }
    if end == 0 {
        return if root_only(p) { p.to_string() } else { String::new() };
    }
    p[..end].to_string()
}

fn root_only(p: &str) -> bool {
    let (root, segs) = split_root(p);
    !root.is_empty() && segs.iter().all(|s| s.is_empty())
}

fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// 路径相等（大小写不敏感）。
pub fn path_equal(a: &str, b: &str) -> bool {
    fold(&trim_sep(&canon_path(a))) == fold(&trim_sep(&canon_path(b)))
}

/// `target` 是否落在 `base` 之内（含 base 自身）。
pub fn path_within(base: &str, target: &str) -> bool {
    let b = trim_sep(&canon_path(base));
    let t = trim_sep(&canon_path(target));
    if b.is_empty() || t.is_empty() {
        return false;
    }
    let bl = fold(&b);
    let tl = fold(&t);
    if bl == tl {
        return true;
    }
    let prefix = if bl.ends_with(SEP) || bl.ends_with('/') {
        bl.clone()
    } else {
        format!("{bl}{SEP}")
    };
    tl.starts_with(&prefix)
}

/// 只要落在任意一个 root 内就算通过；空 root 跳过。
pub fn within_any_root(target: &str, roots: &[String]) -> bool {
    roots
        .iter()
        .any(|root| !root.trim().is_empty() && path_within(root, target))
}

/// 校验相对子路径：拒绝绝对路径、盘符与任何 `..` 段，返回 `/` 分隔的相对路径。
pub fn sanitize_sub(sub: &str) -> Result<String, InfraError> {
    let trimmed = sub.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let s = trimmed.replace('\\', "/");
    let bytes = s.as_bytes();
    if s.starts_with('/') {
        return Err(InfraError::PathOutside);
    }
    if bytes.len() >= 2 && bytes[1] == b':' && (bytes[0] as char).is_ascii_alphabetic() {
        return Err(InfraError::PathOutside);
    }
    for seg in s.split('/') {
        if seg == ".." {
            return Err(InfraError::PathOutside);
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// 系统目录黑名单：这些目录做音乐库根没有任何意义，还容易把清理逻辑引到系统文件上。
fn root_blacklist() -> &'static [&'static str] {
    &[
        "c:/windows",
        "c:/program files",
        "c:/program files (x86)",
        "c:/programdata",
        "/etc",
        "/proc",
        "/sys",
        "/dev",
        "/boot",
        "/bin",
        "/sbin",
        "/usr",
        "/lib",
        "/var/lib",
    ]
}

/// 目录能否当作音乐库根：必须存在且是目录、不能是盘符根 / 文件系统根、不在黑名单里。
pub fn plausible_library_root(p: &str) -> bool {
    if p.trim().is_empty() {
        return false;
    }
    let canon = canon_path(p);
    if canon.is_empty() {
        return false;
    }
    match std::fs::metadata(&canon) {
        Ok(m) => {
            if !m.is_dir() {
                return false;
            }
        }
        Err(_) => return false,
    }
    let t = trim_sep(&canon).replace('\\', "/").to_lowercase();
    if t == "/" {
        return false;
    }
    if t.len() == 2 && t.ends_with(':') {
        return false;
    }
    if t.len() == 3 && t.as_bytes()[1] == b':' && t.ends_with('/') {
        return false;
    }
    for bad in root_blacklist() {
        if t == *bad || t.starts_with(&format!("{bad}/")) {
            return false;
        }
    }
    Path::new(&canon)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

/// 符号链接二次校验：找到 target 最长的「已存在」祖先，canonicalize 之后必须仍在 root 内。
fn verify_no_symlink_escape(root: &str, target: &str) -> Result<(), InfraError> {
    let real_root = match std::fs::canonicalize(root) {
        Ok(p) => p,
        Err(_) => return Ok(()), // root 还不存在时词法检查已经是上限
    };
    let mut probe = PathBuf::from(target);
    loop {
        match std::fs::canonicalize(&probe) {
            Ok(real) => {
                let rr = real_root.to_string_lossy().to_string();
                let rs = real.to_string_lossy().to_string();
                if !path_within(&rr, &rs) {
                    return Err(InfraError::PathOutside);
                }
                return Ok(());
            }
            Err(_) => {
                if !probe.pop() || probe.as_os_str().is_empty() {
                    return Ok(());
                }
            }
        }
    }
}

/// 把相对子路径拼到 root 下，并做词法 + 符号链接两道校验。
pub fn join_under(root: &str, sub: &str) -> Result<String, InfraError> {
    if root.trim().is_empty() {
        return Err(InfraError::PathOutside);
    }
    let s = sanitize_sub(sub)?;
    let base = canon_path(root);
    let joined = if s.is_empty() {
        base.clone()
    } else {
        canon_path(&format!("{base}{SEP}{s}"))
    };
    if !path_within(&base, &joined) {
        return Err(InfraError::PathOutside);
    }
    verify_no_symlink_escape(&base, &joined)?;
    Ok(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-infra-pathsafe-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn clean_resolves_dots_lexically() {
        assert_eq!(clean_path(""), ".");
        assert_eq!(clean_path("."), ".");
        // 归一后的分隔符跟随平台（Go 的 filepath.Clean 同样把 `/` 换成 `\`）
        assert_eq!(clean_path("a/./b/../c"), format!("a{SEP}c"));
        // Windows 下 `/` 归一成 `\`（Go 的 filepath.Clean 同样如此）
        assert_eq!(clean_path("/"), SEP.to_string());
        assert_eq!(clean_path(".."), "..");
        assert_eq!(clean_path("/../a"), format!("{SEP}a"));
        if SEP == '\\' {
            assert_eq!(clean_path("C:\\a\\..\\b"), "C:\\b");
            assert_eq!(clean_path("C:\\"), "C:\\");
        }
    }

    #[test]
    fn canon_is_absolute_and_clean() {
        let c = canon_path("a/./b");
        assert!(Path::new(&c).is_absolute(), "canon 必须是绝对路径: {c}");
        assert!(c.ends_with(&format!("a{SEP}b")), "{c}");
        assert!(!c.contains(".."), "{c}");
        assert_eq!(canon_path("   "), "");
    }

    #[test]
    fn trim_sep_keeps_roots() {
        assert_eq!(trim_sep(""), "");
        assert_eq!(trim_sep("/"), "/");
        if SEP == '\\' {
            assert_eq!(trim_sep("C:\\"), "C:\\");
            assert_eq!(trim_sep("D:\\Music\\"), "D:\\Music");
            assert_eq!(trim_sep("D:\\Music"), "D:\\Music");
        }
        assert_eq!(trim_sep("a/b/"), "a/b");
    }

    #[test]
    fn path_equal_is_case_insensitive() {
        let a = tmpdir("eq");
        let b = a.to_string_lossy().to_string();
        assert!(path_equal(&b, &b));
        assert!(path_equal(&b, &format!("{b}{SEP}")));
        assert!(path_equal(&b.to_uppercase(), &b.to_lowercase()));
        assert!(!path_equal(&b, &format!("{b}-other")));
    }

    #[test]
    fn path_within_rejects_sibling_prefix() {
        let root = tmpdir("within");
        let base = root.to_string_lossy().to_string();
        let inside = format!("{base}{SEP}a{SEP}b");
        let sibling = format!("{base}-sibling");
        assert!(path_within(&base, &base));
        assert!(path_within(&base, &inside));
        assert!(!path_within(&base, &sibling));
        // 用 `..` 绕出去也要被看穿（词法归一之后不在 root 内）
        assert!(!path_within(&base, &format!("{base}{SEP}..{SEP}elsewhere")));
        assert!(!path_within("", &inside));
        assert!(!path_within(&base, ""));
    }

    #[test]
    fn within_any_root_skips_empty_roots() {
        let root = tmpdir("anyroot");
        let base = root.to_string_lossy().to_string();
        let inside = format!("{base}{SEP}x");
        let roots = vec![String::new(), base.clone()];
        assert!(within_any_root(&inside, &roots));
        assert!(!within_any_root(&inside, &[String::new()]));
        assert!(!within_any_root(&inside, &[]));
    }

    #[test]
    fn sanitize_sub_rejects_escapes() {
        assert_eq!(sanitize_sub("").unwrap(), "");
        assert_eq!(sanitize_sub("a/b").unwrap(), "a/b");
        assert_eq!(sanitize_sub("a//b/./c").unwrap(), "a/b/c");
        assert_eq!(sanitize_sub("a\\b").unwrap(), "a/b");
        assert_eq!(sanitize_sub(" trailing/ ").unwrap(), "trailing");
        assert!(sanitize_sub("..").unwrap_err().is_path_outside());
        assert!(sanitize_sub("a/../../b").unwrap_err().is_path_outside());
        assert!(sanitize_sub("/abs").unwrap_err().is_path_outside());
        if SEP == '\\' {
            assert!(sanitize_sub("C:\\Windows").unwrap_err().is_path_outside());
        }
    }

    #[test]
    fn join_under_keeps_everything_inside_root() {
        let root = tmpdir("join");
        let base = root.to_string_lossy().to_string();
        let joined = join_under(&base, "a/b.mp3").unwrap();
        assert!(path_within(&base, &joined));
        assert!(joined.ends_with("a") || joined.contains("a"));
        assert_eq!(join_under(&base, "").unwrap(), canon_path(&base));
        assert!(join_under("", "a").unwrap_err().is_path_outside());
        assert!(join_under(&base, "../escape").unwrap_err().is_path_outside());
    }

    #[test]
    #[cfg(windows)]
    fn join_under_catches_symlink_escape() {
        let root = tmpdir("symlink-root");
        let outside = tmpdir("symlink-outside");
        let link = root.join("link");
        if std::os::windows::fs::symlink_dir(&outside, &link).is_err() {
            return; // 无权限建符号链接时跳过（Windows 需要开发者模式）
        }
        let base = root.to_string_lossy().to_string();
        let err = join_under(&base, "link/x.mp3").unwrap_err();
        assert!(err.is_path_outside());
    }

    #[test]
    #[cfg(unix)]
    fn join_under_catches_symlink_escape() {
        let root = tmpdir("symlink-root");
        let outside = tmpdir("symlink-outside");
        let link = root.join("link");
        if std::os::unix::fs::symlink(&outside, &link).is_err() {
            return;
        }
        let base = root.to_string_lossy().to_string();
        let err = join_under(&base, "link/x.mp3").unwrap_err();
        assert!(err.is_path_outside());
    }

    #[test]
    fn plausible_library_root_rules() {
        assert!(!plausible_library_root(""));
        assert!(!plausible_library_root("   "));
        assert!(!plausible_library_root(&format!(
            "{}{SEP}tingyu-not-exist-xyz",
            std::env::temp_dir().to_string_lossy()
        )));
        let dir = tmpdir("libroot");
        assert!(plausible_library_root(&dir.to_string_lossy()));
        if SEP == '\\' {
            assert!(!plausible_library_root("C:\\"));
            assert!(!plausible_library_root("C:\\Windows"));
            assert!(!plausible_library_root("C:\\Program Files"));
        } else {
            assert!(!plausible_library_root("/"));
            assert!(!plausible_library_root("/etc"));
        }
    }
}
