//! 搜索：search / search2 / search3。
//!
//! - `search2` 同时写 `<searchResult2>` 和 `<searchResult3>`（**同一份内容**）。
//!   原因：规范要求 `search2` 回 `searchResult2`，但旧版无论 `search2` 还是
//!   `search3` 都只写 `searchResult3`，飞牛 App 已按 `searchResult3` 取值。
//!   两个都写 = 谁都不会空手而归，代价只有几十字节。
//! - v1 的 `search` 落在 `searchResult2`（信封没有 v1 的 `searchResult` 元素；
//!   v1 客户端极老，这里只保证有结构可用）。
//! - 数量上限：`songCount` 默认 50、`artistCount`/`albumCount` 默认 20（旧版上限）。

use axum::response::Response;

use super::super::model::*;
use super::Ctx;

pub async fn search(cx: &Ctx<'_>) -> Response {
    run(cx, true)
}

pub async fn search2(cx: &Ctx<'_>) -> Response {
    run(cx, true)
}

pub async fn search3(cx: &Ctx<'_>) -> Response {
    run(cx, false)
}

fn run(cx: &Ctx<'_>, emit_v2: bool) -> Response {
    let mut query = cx.p.trimmed("query");
    if query.is_empty() {
        query = cx.p.trimmed("any");
    }
    let song_count = cx.p.int("songCount", 50).max(0) as usize;
    let song_offset = cx.p.int("songOffset", 0).max(0) as usize;
    let artist_count = cx.p.int("artistCount", 20).max(0) as usize;
    let artist_offset = cx.p.int("artistOffset", 0).max(0) as usize;
    let album_count = cx.p.int("albumCount", 20).max(0) as usize;
    let album_offset = cx.p.int("albumOffset", 0).max(0) as usize;

    let mut found = SubSearch::default();
    if !query.is_empty() {
        // 曲目多取 offset 那一段，再切窗口。
        let res = cx.st.lib.search(&query, song_offset + song_count);
        found.song = res
            .tracks
            .iter()
            .skip(song_offset)
            .take(song_count)
            .map(|s| song_of(&s.track))
            .collect();
        found.artist = res
            .artists
            .iter()
            .skip(artist_offset)
            .take(artist_count)
            .map(artist_of)
            .collect();
        found.album = res
            .albums
            .iter()
            .skip(album_offset)
            .take(album_count)
            .map(|a| album_of(a, &[]))
            .collect();
    }

    cx.ok_with(|env| {
        if emit_v2 {
            env.search_result2 = Some(found.clone());
            // 兼容旧版：search2 也带 searchResult3。
            env.search_result3 = Some(found);
        } else {
            env.search_result3 = Some(found);
        }
    })
}
