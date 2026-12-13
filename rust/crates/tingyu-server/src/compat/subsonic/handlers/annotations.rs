//! 标注类端点：star / unstar / setRating / scrobble。
//!
//! `star` 支持三种目标：曲目 `id`（可重复）、`albumId`、`artistId`。后两种在本库
//! 没有独立的星标存储，做法是**给该专辑/艺术家的全部曲目打星**——客户端读回
//! `getStarred2` 时看到的是派生结果，视觉上一致。
//!
//! `setRating` 目前没有评分字段（`Track` 上就没有），保留端点、接受请求、返回
//! `status="ok"`，绝不回错误：客户端在播放页会周期上报，回错误会打断播放。

use axum::response::Response;

use super::super::respond::code;
use super::Ctx;

pub async fn star(cx: &Ctx<'_>) -> Response {
    annotate(cx, true)
}

pub async fn unstar(cx: &Ctx<'_>) -> Response {
    annotate(cx, false)
}

fn annotate(cx: &Ctx<'_>, on: bool) -> Response {
    let mut ids: Vec<String> = cx.p.all("id");
    for album_id in cx.p.all("albumId") {
        ids.extend(cx.st.lib.album_tracks(&album_id).into_iter().map(|t| t.id));
    }
    for artist_id in cx.p.all("artistId") {
        ids.extend(
            cx.st
                .lib
                .artist_tracks(&artist_id)
                .into_iter()
                .map(|t| t.id),
        );
    }
    if ids.is_empty() {
        return cx.fail(code::MISSING_PARAM, "缺少 id");
    }
    for id in ids {
        cx.st.coll.set_favorite(cx.user(), &id, on);
    }
    cx.ok_with(|_| {})
}

pub async fn set_rating(cx: &Ctx<'_>) -> Response {
    if cx.p.trimmed("id").is_empty() {
        return cx.fail(code::MISSING_PARAM, "缺少 id");
    }
    // 评分不入库（模型里没有该字段）；接受并忽略，保持客户端状态机正常。
    cx.ok_with(|_| {})
}

/// 上报播放。`id` 可重复（客户端一次报多首时有用），`time` 忽略（用服务端时间）。
pub async fn scrobble(cx: &Ctx<'_>) -> Response {
    let ids = cx.p.all("id");
    if ids.is_empty() {
        return cx.fail(code::MISSING_PARAM, "缺少 id");
    }
    for id in ids {
        cx.st.coll.add_history(cx.user(), &id, 0, "subsonic");
    }
    cx.ok_with(|_| {})
}
