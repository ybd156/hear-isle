//! 搜索历史（`localStorage`，最近 10 条）。
//!
//! 明确取舍：**只存本地**，不做服务端同步（多设备不同步，见 t123 报告）。
//! 拼音首字母（`zl` → 周杰伦）需要服务端建索引，前端不塞汉字→拼音映射表。

use crate::util::{ls_del, ls_get, ls_set};

pub const KEY: &str = "ty_search_hist";
pub const MAX: usize = 10;

/// 归一化搜索词：全角空格 → 半角、折叠连续空白、去首尾空白。
///
/// 输入法无关的大小写不做改造（SQLite 的 LIKE 对 ASCII 本来就不区分大小写）。
pub fn norm(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    let mut pending_space = false;
    for ch in q.chars() {
        let c = if ch == '\u{3000}' { ' ' } else { ch };
        if c.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    out
}

/// 去重键：`Jay` 与 `jay` 算同一条。
fn key_of(q: &str) -> String {
    q.to_lowercase()
}

pub fn list() -> Vec<String> {
    match ls_get(KEY) {
        Some(raw) => serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_default()
            .into_iter()
            .take(MAX)
            .collect(),
        None => Vec::new(),
    }
}

fn save(v: &[String]) {
    match serde_json::to_string(v) {
        Ok(raw) => ls_set(KEY, &raw),
        Err(_) => ls_del(KEY),
    }
}

/// 记一条：去重后置顶，最多 `MAX` 条。
pub fn push(q: &str) {
    let term = norm(q);
    if term.is_empty() {
        return;
    }
    let k = key_of(&term);
    let mut v = list();
    v.retain(|x| key_of(x) != k);
    v.insert(0, term);
    v.truncate(MAX);
    save(&v);
}

pub fn remove(q: &str) {
    let k = key_of(q);
    let mut v = list();
    v.retain(|x| key_of(x) != k);
    save(&v);
}

pub fn clear() {
    ls_del(KEY);
}
