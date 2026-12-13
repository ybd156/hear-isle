//! 浏览类端点：getIndexes / getArtists / getArtist / getAlbum / getSong /
//! getGenres / getArtistInfo2 / getAlbumInfo2。
//!
//! 关于 `getIndexes`：旧版把「艺术家分桶」同时写进 `<indexes>` 和 `<artists>`
//! 两个元素里（`artists` 还带 `ignoredArticles`）。规范里 `getIndexes` 只该有
//! `<indexes>`，但飞牛客户端依赖 `<artists>` 里那份带 `ignoredArticles` 的副本
//! 做字母索引跳转，所以**保留双写**，只多不少。

use axum::response::Response;

use super::super::model::*;
use super::super::respond::code;
use super::Ctx;

/// 规范给定的「忽略冠词」，客户端据此把 "The Beatles" 归到 B。
const IGNORED_ARTICLES: &str = "The El La Los Las Le Les";

pub async fn get_indexes(cx: &Ctx<'_>) -> Response {
    index_body(cx)
}

pub async fn get_artists(cx: &Ctx<'_>) -> Response {
    index_body(cx)
}

fn index_body(cx: &Ctx<'_>) -> Response {
    let artists = cx.st.db.artists();
    let index = build_index(&artists);
    cx.ok_with(|env| {
        env.indexes = Some(SubIndexes { index: index.clone() });
        env.artists = Some(SubArtists {
            ignored_articles: IGNORED_ARTICLES.to_string(),
            index,
        });
    })
}

pub async fn get_artist(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(ar) = cx.st.lib.artist(&id) else {
        return cx.fail(code::NOT_FOUND, "Artist not found");
    };
    let albums = cx.st.lib.artist_albums(&id);
    let mut sub = artist_of(&ar);
    sub.album = albums.iter().map(|al| album_of(al, &[])).collect();
    cx.ok_with(|env| {
        env.artist = Some(sub);
    })
}

pub async fn get_album(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(al) = cx.st.lib.album(&id) else {
        return cx.fail(code::NOT_FOUND, "Album not found");
    };
    let tracks = cx.st.lib.album_tracks(&id);
    cx.ok_with(|env| {
        env.album = Some(album_of(&al, &tracks));
    })
}

pub async fn get_song(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(t) = cx.st.lib.track(&id) else {
        return cx.fail(code::NOT_FOUND, "Song not found");
    };
    cx.ok_with(|env| {
        env.song = Some(song_of(&t));
    })
}

pub async fn get_genres(cx: &Ctx<'_>) -> Response {
    let genres = cx.st.lib.genres();
    cx.ok_with(|env| {
        env.genres = Some(SubGenres {
            genre: genres
                .iter()
                .map(|g| SubGenre {
                    name: g.name.clone(),
                    song_count: g.track_count as i32,
                    album_count: g.album_count as i32,
                })
                .collect(),
        });
    })
}

/// 艺术家简介。
///
/// 本地库没有「传记」这种元数据（刮削是在 media 层做的、且不落库），所以这里
/// 只回一个结构完整的空简介：`<artistInfo2></artistInfo2>` 而不是把整个元素
/// 省掉——省掉会让部分客户端把上一次的缓存当成有效内容继续显示。
pub async fn get_artist_info2(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if cx.st.lib.artist(&id).is_none() {
        return cx.fail(code::NOT_FOUND, "Artist not found");
    }
    cx.ok_with(|env| {
        env.artist_info2 = Some(SubArtistInfo2::default());
    })
}

/// 专辑简介，同上。
pub async fn get_album_info2(cx: &Ctx<'_>) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if cx.st.lib.album(&id).is_none() {
        return cx.fail(code::NOT_FOUND, "Album not found");
    }
    cx.ok_with(|env| {
        env.album_info2 = Some(SubAlbumInfo2::default());
    })
}
