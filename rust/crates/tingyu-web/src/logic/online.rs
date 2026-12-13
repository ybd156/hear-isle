use leptos::prelude::*;

use crate::api::{self, OnlineItem, OnlineSearch};
use crate::state::Store;

pub async fn search(q: &str, sources: &str, limit: usize) -> Result<OnlineSearch, String> {
    api::online_search(q, sources, limit as i64).await
}

pub async fn charts() -> Result<Vec<api::OnlineChartEntry>, String> {
    Ok(api::online_charts().await?.items)
}

pub async fn chart(source: &str, id: &str) -> Result<api::OnlineChart, String> {
    api::online_chart(source, id).await
}

pub async fn playlist(source: &str, id: &str) -> Result<api::OnlinePlaylist, String> {
    api::online_playlist(source, id).await
}

/// 下载一首在线曲目；`format` 是首选格式（flac/mp3/320/128 …）
pub fn download(s: Store, it: &OnlineItem, format: &str) {
    let it = it.clone();
    let format = format.to_string();
    leptos::task::spawn_local(async move {
        match api::online_download(&it, &format, &it.source).await {
            Ok(_) => {
                s.toast(format!("已加入下载队列：{}", it.name));
                s.reload.update(|v| *v += 1);
            }
            Err(e) => s.toast(e),
        }
    });
}

pub fn download_batch(s: Store, items: Vec<OnlineItem>, format: &str) {
    if items.is_empty() {
        return;
    }
    let n = items.len();
    let format = format.to_string();
    let source = items.first().map(|i| i.source.clone()).unwrap_or_default();
    leptos::task::spawn_local(async move {
        match api::online_download_batch(&items, &format, &source).await {
            Ok(_) => {
                s.toast(format!("已提交 {n} 首下载"));
                s.reload.update(|v| *v += 1);
            }
            Err(e) => s.toast(e),
        }
    });
}

/// 一次解析的完整结果：直链之外，把「实际是哪个源」「有没有回退」「为什么回退」也带回来。
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub url: String,
    /// 实际解析成功的源（服务端 `item.source`）
    pub source: String,
    /// 请求时的源（用户点的那个）
    pub requested: String,
    /// 服务端标记跨源兜底，或实际源与请求源不一致
    pub fallback: bool,
    /// 服务端给的回退原因（`item.note`）
    pub note: String,
    /// LX 自定义脚本的报错（`item.lx_error`）
    pub lx_error: String,
}

impl Resolved {
    /// 需要提示用户时返回一句话；正常命中首选源则返回 None。
    pub fn notice(&self) -> Option<String> {
        let changed = !self.source.trim().is_empty() && self.source != self.requested;
        if !changed && !self.fallback && self.note.trim().is_empty() {
            return None;
        }
        let from = crate::source::label(&self.requested);
        let to = if self.source.trim().is_empty() {
            from.clone()
        } else {
            crate::source::label(&self.source)
        };
        let head = if changed {
            format!("{from}不可用，已切换到{to}")
        } else if self.fallback {
            format!("{from}首选解析失败，已换源（{to}）")
        } else {
            format!("{from}：已回退解析")
        };
        let note = self.note.trim();
        let mut out = head;
        if !note.is_empty() {
            out.push_str(&format!("（{note}）"));
        }
        if !self.lx_error.trim().is_empty() {
            out.push_str(&format!("；自定义源报错：{}", self.lx_error.trim()));
        }
        Some(out)
    }
}

/// 解析临时播放直链，并保留源信息。
///
/// 失败时会用 `source::unavailable_message` 拼一句可解释的话：
/// 「该曲目在当前网络环境下不可用（已尝试：网易云 → 酷狗 → QQ 音乐）：<服务端原因>」
pub async fn resolve_full(it: &OnlineItem, quality: &str) -> Result<Resolved, String> {
    let resp = api::online_resolve(
        &it.source,
        &it.id,
        &it.name,
        &it.singer,
        &it.album,
        quality,
        &it.token,
    )
    .await;
    let v = match resp {
        Ok(v) => v,
        Err(e) => {
            let tried = crate::source::tried_sources(&it.source).await;
            return Err(crate::source::unavailable_message(&e, &tried));
        }
    };

    let item = v.get("item").cloned().unwrap_or(serde_json::Value::Null);
    let pick = |k: &str| {
        item.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let mut url = pick("url");
    if url.is_empty() {
        url = v
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
    }
    if url.is_empty() {
        let tried = crate::source::tried_sources(&it.source).await;
        return Err(crate::source::unavailable_message(
            "服务端没有返回可播直链",
            &tried,
        ));
    }
    let source = {
        let s = pick("source");
        if s.is_empty() {
            it.source.clone()
        } else {
            s
        }
    };
    let fallback = v.get("fallback").and_then(|x| x.as_bool()).unwrap_or(false)
        || source != it.source;
    Ok(Resolved {
        url,
        source,
        requested: it.source.clone(),
        fallback,
        note: pick("note"),
        lx_error: pick("lx_error"),
    })
}
