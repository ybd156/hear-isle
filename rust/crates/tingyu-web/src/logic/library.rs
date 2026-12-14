use leptos::prelude::*;

use crate::api::{self, AlbumDetail, ArtistDetail, PlaylistDetail, Track};
use crate::state::Store;

pub async fn tracks(query: &str) -> Result<Vec<Track>, String> {
    Ok(api::tracks(query).await?.items)
}

pub async fn albums(query: &str) -> Result<Vec<api::Album>, String> {
    Ok(api::albums(query).await?.items)
}

pub async fn artists() -> Result<Vec<api::Artist>, String> {
    Ok(api::artists().await?.items)
}

pub async fn album(id: &str) -> Result<AlbumDetail, String> {
    api::album(id).await
}

pub async fn artist(id: &str) -> Result<ArtistDetail, String> {
    api::artist(id).await
}

pub async fn playlist(id: &str) -> Result<PlaylistDetail, String> {
    api::playlist(id).await
}

pub async fn favorites() -> Result<Vec<Track>, String> {
    Ok(api::favorites().await?.items)
}

pub async fn history(limit: usize) -> Result<Vec<Track>, String> {
    let list = api::history(limit).await?;
    // 历史接口只回 trackId，用详情补全（失败则跳过该条）
    let mut out = Vec::new();
    for h in list.items {
        if h.track_id.is_empty() {
            continue;
        }
        if let Ok(t) = api::track(&h.track_id).await {
            out.push(t);
        }
    }
    Ok(out)
}

pub fn play(s: Store, list: Vec<Track>, start: usize) {
    if list.is_empty() {
        s.toast("列表是空的");
        return;
    }
    s.play_list(list, start);
}

pub fn play_album(s: Store, id: String) {
    leptos::task::spawn_local(async move {
        match album(&id).await {
            Ok(d) => play(s, d.tracks, 0),
            Err(e) => s.toast(e),
        }
    });
}

pub fn play_artist(s: Store, id: String) {
    leptos::task::spawn_local(async move {
        match artist(&id).await {
            Ok(d) => play(s, d.tracks, 0),
            Err(e) => s.toast(e),
        }
    });
}

pub fn play_playlist(s: Store, id: String) {
    leptos::task::spawn_local(async move {
        match playlist(&id).await {
            Ok(d) => play(s, d.tracks, 0),
            Err(e) => s.toast(e),
        }
    });
}

/// 随机漫游：随机取 20 首
pub fn shuffle_library(s: Store) {
    leptos::task::spawn_local(async move {
        match tracks("?limit=500").await {
            Ok(mut list) => {
                if list.len() < 2 {
                    s.toast("曲库歌太少，没法漫游");
                    return;
                }
                for i in (1..list.len()).rev() {
                    let j = (js_sys::Math::random() * (i + 1) as f64).floor() as usize;
                    let k = j.min(list.len() - 1);
                    list.swap(i, k);
                }
                list.truncate(20);
                play(s, list, 0);
            }
            Err(e) => s.toast(e),
        }
    });
}

pub fn rescan(s: Store, force: bool) {
    leptos::task::spawn_local(async move {
        match api::scan(force).await {
            Ok(_) => s.toast("已开始扫描"),
            Err(e) => s.toast(e),
        }
    });
}

pub fn delete_tracks(s: Store, ids: Vec<String>, mode: &'static str) {
    if ids.is_empty() {
        return;
    }
    let n = ids.len();
    leptos::task::spawn_local(async move {
        match api::delete_tracks(&ids, mode).await {
            Ok(_) => {
                s.toast(format!("已删除 {n} 首"));
                s.reload.update(|v| *v += 1);
            }
            Err(e) => s.toast(e),
        }
    });
}
