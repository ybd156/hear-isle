use leptos::prelude::*;

use crate::api::{self, Playlist};
use crate::state::Store;
use crate::util::navigate;

pub async fn list() -> Result<Vec<Playlist>, String> {
    Ok(api::playlists().await?.items)
}

pub fn create(s: Store, name: String, track_ids: Vec<String>) {
    let name = name.trim().to_string();
    if name.is_empty() {
        s.toast("名字不能为空");
        return;
    }
    leptos::task::spawn_local(async move {
        match api::create_playlist(&name, &track_ids).await {
            Ok(p) => {
                s.toast("歌单已创建");
                s.reload.update(|v| *v += 1);
                navigate(&format!("#/playlist/{}", p.id));
            }
            Err(e) => s.toast(e),
        }
    });
}

pub fn rename(s: Store, id: String, name: String) {
    let name = name.trim().to_string();
    if name.is_empty() {
        return;
    }
    leptos::task::spawn_local(async move {
        match api::rename_playlist(&id, &name).await {
            Ok(_) => {
                s.toast("已重命名");
                s.reload.update(|v| *v += 1);
            }
            Err(e) => s.toast(e),
        }
    });
}

pub fn remove(s: Store, id: String, name: String) {
    s.confirm(
        "删除歌单",
        format!("确定删除歌单《{name}》？歌曲文件不会被删除。"),
        "删除",
        true,
        move || {
            let id = id.clone();
            leptos::task::spawn_local(async move {
                match api::delete_playlist(&id).await {
                    Ok(_) => {
                        s.toast("已删除歌单");
                        s.reload.update(|v| *v += 1);
                        navigate("#/home");
                    }
                    Err(e) => s.toast(e),
                }
            });
        },
    );
}

pub fn add_tracks(s: Store, pid: String, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    let n = ids.len();
    leptos::task::spawn_local(async move {
        let mut ok = 0;
        let mut last_err = String::new();
        for id in ids {
            match api::playlist_add(&pid, &id).await {
                Ok(_) => ok += 1,
                Err(e) => last_err = e,
            }
        }
        if ok == n {
            s.toast(format!("已加入 {n} 首"));
        } else {
            s.toast(format!("加入 {ok}/{n} 首：{last_err}"));
        }
        s.reload.update(|v| *v += 1);
    });
}

pub fn remove_track(s: Store, pid: String, tid: String) {
    leptos::task::spawn_local(async move {
        match api::playlist_remove(&pid, &tid).await {
            Ok(_) => {
                s.toast("已移出歌单");
                s.reload.update(|v| *v += 1);
            }
            Err(e) => s.toast(e),
        }
    });
}
