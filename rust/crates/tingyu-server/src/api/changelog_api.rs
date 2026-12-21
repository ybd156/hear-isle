//! 更新记录：把仓库根目录的 `CHANGELOG.md` 内嵌进二进制，按日期分组返回。
//!
//! 前端启动时对比本地记录的已读版本；版本变化就弹窗展示最近一次更新
//! （版本号、更新日期、当天修改条数、逐条内容、项目地址）。

use axum::response::Response;
use serde_json::{json, Value};

use crate::envelope::ok;

/// 与仓库根目录 `CHANGELOG.md` 保持同步：发版时在文件顶部新增当天小节。
const CHANGELOG_MD: &str = include_str!("../../../../../CHANGELOG.md");

/// 项目地址（弹窗底部展示）。
pub const REPO_URL: &str = "https://github.com/ybd156/hear-isle";

/// 一条按日期归组的更新记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayEntry {
    pub date: String,
    pub changes: Vec<String>,
}

impl DayEntry {
    pub fn count(&self) -> usize {
        self.changes.len()
    }
}

/// 解析 `## YYYY-MM-DD` 小节与其中的 `- ` 列表项；日期倒序、忽略空小节与说明文字。
pub fn parse_changelog(text: &str) -> Vec<DayEntry> {
    let mut out: Vec<DayEntry> = Vec::new();
    let mut cur: Option<DayEntry> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("## ") {
            if let Some(entry) = cur.take() {
                if !entry.changes.is_empty() {
                    out.push(entry);
                }
            }
            let date = rest.split_whitespace().next().unwrap_or("").trim().to_string();
            cur = Some(DayEntry {
                date,
                changes: Vec::new(),
            });
            continue;
        }
        if let Some(entry) = cur.as_mut() {
            if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                let item = item.trim();
                if !item.is_empty() {
                    entry.changes.push(item.to_string());
                }
            }
        }
    }
    if let Some(entry) = cur.take() {
        if !entry.changes.is_empty() {
            out.push(entry);
        }
    }
    out.retain(|e| !e.date.is_empty());
    out.sort_by(|a, b| b.date.cmp(&a.date));
    out
}

/// `GET /api/changelog`：无需登录（登录前页面也能读取），只读内嵌文件。
pub async fn changelog() -> Response {
    let entries: Vec<Value> = parse_changelog(CHANGELOG_MD)
        .into_iter()
        .map(|e| {
            json!({
                "date": e.date,
                "count": e.count(),
                "changes": e.changes,
            })
        })
        .collect();
    ok(json!({
        "version": crate::config::VERSION,
        "repo": REPO_URL,
        "entries": entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_date_groups_and_counts_newest_first() {
        let md = "# 更新记录\n\n说明文字\n\n## 2026-12-20\n- 旧改动 A\n- 旧改动 B\n\n## 2026-12-21\n- 新改动 1\n- 新改动 2\n- 新改动 3\n\n## 2026-12-19\n";
        let got = parse_changelog(md);
        assert_eq!(got.len(), 2, "空小节应被忽略");
        assert_eq!(got[0].date, "2026-12-21");
        assert_eq!(got[0].count(), 3);
        assert_eq!(got[0].changes[0], "新改动 1");
        assert_eq!(got[1].date, "2026-12-20");
        assert_eq!(got[1].count(), 2);
    }

    #[test]
    fn embedded_changelog_has_entries_and_repo_url_is_github() {
        let got = parse_changelog(CHANGELOG_MD);
        assert!(!got.is_empty(), "内嵌 CHANGELOG.md 至少应有一条日期记录");
        assert!(REPO_URL.contains("github.com"));
    }
}
