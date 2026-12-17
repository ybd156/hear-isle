//! 命中高亮：把关键词在文本里出现的片段包进 `<mark>`。
//!
//! 服务端只回原文，不做高亮 —— 所以搜索页与歌单页共用这一份实现，
//! 免得两处各写一套「切词 + 包标签」，切法不一致时还会一个高亮一个不高亮。

use leptos::prelude::*;

/// 把 `text` 里与 `kw` 大小写不敏感匹配的片段包进 `<mark>`。
///
/// 边界处理：
/// - `kw` 为空 → 原样返回纯文本（搜索框清空时不该有残留高亮框）；
/// - `to_lowercase()` 改变了字节长度（土耳其语 `İ`、`ẞ` 这类）时直接放弃高亮，
///   按纯文本渲染 —— 高亮是锦上添花，切错码点会把中文切坏。
pub fn highlight(text: &str, kw: &str) -> AnyView {
    let needle = kw.trim().to_lowercase();
    let plain = || view! { <span>{text.to_string()}</span> }.into_any();

    if needle.is_empty() || text.is_empty() {
        return plain();
    }
    let hay = text.to_lowercase();
    if hay.len() != text.len() {
        return plain();
    }

    let mut parts: Vec<AnyView> = Vec::new();
    let mut start = 0usize;
    while let Some(rel) = hay[start..].find(&needle) {
        let abs = start + rel;
        let end = abs + needle.len();
        if abs > start {
            parts.push(
                view! { <span>{text[start..abs].to_string()}</span> }.into_any(),
            );
        }
        parts.push(view! { <mark class="wb-l-mark">{text[abs..end].to_string()}</mark> }.into_any());
        start = end;
    }
    if parts.is_empty() {
        return plain();
    }
    if start < text.len() {
        parts.push(view! { <span>{text[start..].to_string()}</span> }.into_any());
    }
    parts.into_iter().collect_view().into_any()
}
