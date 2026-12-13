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

/// 解析临时播放直链
pub async fn resolve(it: &OnlineItem, quality: &str) -> Result<String, String> {
    let v = api::online_resolve(
        &it.source,
        &it.id,
        &it.name,
        &it.singer,
        &it.album,
        quality,
        &it.token,
    )
    .await?;
    let url = v
        .get("url")
        .and_then(|x| x.as_str())
        .or_else(|| {
            v.get("item")
                .and_then(|i| i.get("url"))
                .and_then(|x| x.as_str())
        })
        .unwrap_or_default()
        .to_string();
    if url.is_empty() {
        Err("没解析到直链".into())
    } else {
        Ok(url)
    }
}
