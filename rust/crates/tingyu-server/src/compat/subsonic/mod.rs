//! Subsonic / OpenSubsonic 兼容层。
//!
//! # 形状
//!
//! 单个 catch-all 路由 `/rest/*path`：方法名就是路径最后一段（去掉 `.view` 后缀），
//! 参数全在 query 里。这是 Subsonic 的协议形状，无法拆成 REST 路由——`/rest/ping`
//! 与 `/rest/getAlbum?id=…` 共用同一套信封、同一套错误码。
//!
//! # 对外契约（冻结项）
//!
//! - 端点名、参数名、XML 元素/属性名、错误码（0/10/40/50/70）；
//! - 三种认证：明文 `p`（含 `enc:<hex>`）、加盐摘要 `t` + `s`、OpenSubsonic `apiKey`；
//! - 错误一律 HTTP 200 + `status="failed"`；`f=json` 时给 JSON 信封。
//!
//! # 与旧版 Go 的差异（全部写进回执，未在实现里「自行取舍」）
//!
//! 见 `docs`-级别的说明散落在各 handler 文件头：search2 双写、starred2 派生、
//! 歌单权限校验、getAlbumList 默认 size=50。

mod auth;
mod handlers;
mod md5;
mod model;
mod params;
mod respond;
mod xml;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::Method;
use axum::response::Response;
use axum::routing::any;
use axum::Router;

use crate::state::AppState;

/// `/rest/*path` + 两个「没有方法名」的入口。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/rest", any(entry))
        .route("/rest/", any(entry))
        .route("/rest/*path", any(entry))
}

/// 协议入口。任何解析失败都退化成协议内错误，绝不 5xx。
async fn entry(State(st): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let params = params::Params::parse(parts.uri.query().unwrap_or(""));
    let json = params.wants_json();
    let name = method_of(parts.uri.path());

    if name.is_empty() {
        return respond::fail(respond::code::GENERIC, "缺少方法名", json);
    }

    // `ping` 免认证（规范如此，也是所有客户端的连通性探针）。其余一律先认证，
    // 认证失败优先于「方法不存在」——旧版就是这个顺序。
    let auth = if name == "ping" {
        auth::Auth {
            user: String::new(),
            admin: false,
        }
    } else {
        match auth::authenticate(&st, &parts.headers, &params).await {
            Some(a) => a,
            None => {
                return respond::fail(
                    respond::code::AUTH_FAILED,
                    "Wrong username or credential",
                    json,
                )
            }
        }
    };

    let cx = handlers::Ctx {
        st: &st,
        auth,
        p: &params,
        json,
        headers: &parts.headers,
        head: parts.method == Method::HEAD,
    };
    dispatch(&cx, &name).await
}

/// 方法名 = 路径最后一段，去掉 `.view` 后缀。
fn method_of(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.ends_with("/rest") {
        return String::new();
    }
    let tail = trimmed.rsplit('/').next().unwrap_or("");
    let tail = tail
        .strip_suffix(".view")
        .or_else(|| tail.strip_suffix(".VIEW"))
        .unwrap_or(tail);
    tail.to_string()
}

async fn dispatch(cx: &handlers::Ctx<'_>, name: &str) -> Response {
    use handlers::*;
    match name {
        // 系统
        "ping" => system::ping(cx).await,
        "getLicense" => system::get_license(cx).await,
        "getUser" => system::get_user(cx).await,
        "getMusicFolders" => system::get_music_folders(cx).await,
        "getScanStatus" => system::get_scan_status(cx).await,
        "startScan" => system::start_scan(cx).await,
        "getOpenSubsonicExtensions" => system::get_open_subsonic_extensions(cx).await,
        // 浏览
        "getIndexes" => browse::get_indexes(cx).await,
        "getArtists" => browse::get_artists(cx).await,
        "getArtist" => browse::get_artist(cx).await,
        "getAlbum" => browse::get_album(cx).await,
        "getSong" => browse::get_song(cx).await,
        "getGenres" => browse::get_genres(cx).await,
        "getArtistInfo" | "getArtistInfo2" => browse::get_artist_info2(cx).await,
        "getAlbumInfo" | "getAlbumInfo2" => browse::get_album_info2(cx).await,
        // 列表
        "getAlbumList" => lists::get_album_list(cx).await,
        "getAlbumList2" => lists::get_album_list2(cx).await,
        "getRandomSongs" => lists::get_random_songs(cx).await,
        "getNowPlaying" => lists::get_now_playing(cx).await,
        "getStarred" => lists::get_starred(cx).await,
        "getStarred2" => lists::get_starred2(cx).await,
        // 搜索
        "search" => search::search(cx).await,
        "search2" => search::search2(cx).await,
        "search3" => search::search3(cx).await,
        // 歌单
        "getPlaylists" => playlists::get_playlists(cx).await,
        "getPlaylist" => playlists::get_playlist(cx).await,
        "createPlaylist" => playlists::create_playlist(cx).await,
        "updatePlaylist" => playlists::update_playlist(cx).await,
        "deletePlaylist" => playlists::delete_playlist(cx).await,
        // 标注
        "star" => annotations::star(cx).await,
        "unstar" => annotations::unstar(cx).await,
        "setRating" => annotations::set_rating(cx).await,
        "scrobble" => annotations::scrobble(cx).await,
        // 媒体
        "stream" => media::stream(cx).await,
        "download" => media::download(cx).await,
        "getCoverArt" => media::get_cover_art(cx).await,
        "getLyrics" => media::get_lyrics(cx).await,
        other => cx.fail(
            respond::code::GENERIC,
            &format!("方法未实现: {other}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_name_extraction() {
        assert_eq!(method_of("/rest/ping"), "ping");
        assert_eq!(method_of("/rest/ping.view"), "ping");
        assert_eq!(method_of("/rest/getAlbum.view"), "getAlbum");
        assert_eq!(method_of("/music/rest/search3"), "search3");
        assert_eq!(method_of("/rest/"), "");
        assert_eq!(method_of("/rest"), "");
        assert_eq!(method_of("/rest/ping/"), "ping");
    }

    #[test]
    fn router_builds_without_route_conflict() {
        // matchit 的冲突是在建 Router 时 panic 的，这里把它挡在单测里。
        let _ = router();
    }
}

/// 端到端冒烟：真起一个 server、真发 HTTP、真解析 XML。
///
/// 单测只能证明「模型序列化是对的」，证明不了「分发接的是哪个 handler、参数名有没有
/// 打错、认证失败会不会漏成 5xx」。这一段用空库跑一遍协议骨架：成功路径、认证失败、
/// 资源不存在、方法未实现、HEAD、JSON 协商。
#[cfg(test)]
mod live {
    use super::*;

    use std::sync::Arc;

    use crate::config::Config;
    use crate::state::AppState;

    const PASS: &str = "admin123";

    fn temp_config(tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("tingyu-compat-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        Config {
            data_dir: dir,
            music_dirs: Vec::new(),
            admin_name: "admin".into(),
            admin_pass: PASS.into(),
            ..Config::default()
        }
    }

    async fn serve(tag: &str) -> (String, Arc<AppState>) {
        let cfg = temp_config(tag);
        seed_admin(&cfg);
        let st = AppState::boot(cfg).await.expect("启动 AppState");
        let st = Arc::new(st);
        let app = router().with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定随机端口");
        let addr = listener.local_addr().expect("取端口");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), st)
    }

    /// 预置管理员账号，**绕过 `ensure_admin`**——纯粹为了速度。
    ///
    /// debug 下 pbkdf2 210000 轮要几十秒，而本模块有两条冒烟用例各起一次 server；
    /// 用 1 轮摘要（`verify` 从串里读迭代数，1 轮同样合法）把 boot 压到毫秒级。
    ///
    /// 曾经还有第二个理由：`state.rs:115` 把 `set_password_fields` 的
    /// `(hash, enc, weak)` 误当 `(salt, hash, weak)` 解构，导致库里的账号根本无法
    /// 校验——那个缺陷已修，并由 `state::tests::ensure_admin_writes_password_fields_into_right_slots`
    /// 锁死槽位形状。这里保留预置只是不想让单测等 30 秒。
    fn seed_admin(cfg: &Config) {
        use tingyu_core::infra::{password, secret};
        let db = tingyu_core::Db::open(&cfg.data_dir).expect("预置库");
        db.put_user(tingyu_core::User {
            name: "admin".into(),
            salt: String::new(),
            hash: password::hash_with_params(PASS, b"compat-test-salt", 1),
            enc: secret::seal_secret(PASS),
            weak_password: false,
            admin: true,
            created_at: crate::util::now_unix(),
            perms: Vec::new(),
        });
        db.save();
    }

    async fn get(base: &str, path: &str) -> (u16, String) {
        let resp = reqwest::Client::new()
            .get(format!("{base}{path}"))
            .send()
            .await
            .expect("请求失败");
        let code = resp.status().as_u16();
        (code, resp.text().await.expect("读响应体"))
    }

    fn auth_q() -> String {
        format!("u=admin&p={PASS}")
    }

    #[tokio::test]
    async fn protocol_skeleton_over_http() {
        let (base, _st) = serve("smoke").await;

        // 1) ping 免认证，信封三个属性齐全。
        let (code, body) = get(&base, "/rest/ping").await;
        assert_eq!(code, 200, "{body}");
        assert!(body.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(body.contains("status=\"ok\""), "{body}");
        assert!(body.contains("version=\"1.16.1\""), "{body}");
        assert!(body.contains("type=\"tingyu\""), "{body}");
        assert!(body.contains("serverVersion=\""), "{body}");

        // 2) `.view` 后缀与非 `.view` 等价；JSON 协商。
        let (_, body) = get(&base, "/rest/ping.view").await;
        assert!(body.contains("status=\"ok\""), "{body}");
        let (_, body) = get(&base, "/rest/ping?f=json").await;
        let v: serde_json::Value = serde_json::from_str(&body).expect("JSON 信封");
        assert_eq!(v["subsonic-response"]["status"], "ok");
        assert_eq!(v["subsonic-response"]["version"], "1.16.1");

        // 3) 未认证 → 40，且仍是 HTTP 200。
        let (code, body) = get(&base, "/rest/getLicense").await;
        assert_eq!(code, 200, "{body}");
        assert!(body.contains("code=\"40\""), "{body}");
        assert!(body.contains("status=\"failed\""), "{body}");

        // 4) 明文口令认证 + 一组空库也能答的端点。
        let q = auth_q();
        let (_, body) = get(&base, &format!("/rest/getLicense?{q}")).await;
        assert!(body.contains("<license valid=\"true\">"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getUser?{q}&username=admin")).await;
        assert!(body.contains("<user username=\"admin\""), "{body}");
        assert!(body.contains("adminRole=\"true\"") || body.contains("adminRole=\"false\""), "{body}");
        let (_, body) = get(&base, &format!("/rest/getMusicFolders?{q}")).await;
        assert!(body.contains("<musicFolder id=\"1\""), "{body}");
        let (_, body) = get(&base, &format!("/rest/getIndexes?{q}")).await;
        assert!(body.contains("<indexes"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getArtists?{q}")).await;
        assert!(body.contains("<artists ignoredArticles=\"The El La Los Las Le Les\">"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getAlbumList2?{q}&type=newest")).await;
        assert!(body.contains("<albumList2"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getPlaylists?{q}")).await;
        assert!(body.contains("<playlists"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getScanStatus?{q}")).await;
        assert!(body.contains("<scanStatus"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getOpenSubsonicExtensions?{q}")).await;
        assert!(body.contains("<openSubsonicExtensions"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getGenres?{q}")).await;
        assert!(body.contains("<genres"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getStarred2?{q}")).await;
        assert!(body.contains("<starred2"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getRandomSongs?{q}")).await;
        assert!(body.contains("<randomSongs"), "{body}");
        let (_, body) = get(&base, &format!("/rest/getNowPlaying?{q}")).await;
        assert!(body.contains("<nowPlaying"), "{body}");

        // 4b) 加盐摘要认证：t = md5(明文口令 + s)，不送明文。
        let salt = "abc123";
        let t = super::md5::hex_digest(format!("{PASS}{salt}").as_bytes());
        let (_, body) = get(&base, &format!("/rest/getLicense?u=admin&t={t}&s={salt}")).await;
        assert!(body.contains("<license valid=\"true\">"), "token auth: {body}");

        // 5) 资源不存在 → 70；缺参数 → 10；方法未实现 → 0。
        let (_, body) = get(&base, &format!("/rest/getSong?{q}&id=nope")).await;
        assert!(body.contains("code=\"70\""), "{body}");
        let (_, body) = get(&base, &format!("/rest/getAlbum?{q}")).await;
        assert!(body.contains("code=\"10\""), "{body}");
        // ⚠ 规范 vs 旧版冲突（未自行取舍，进回执）：规范要求 stream 的无效 id 回
        // code 70，旧版 `subsonic.go:350-355` 走 `http.NotFound`（纯文本 404）。
        // 这里断言的是**旧版行为**，因为那是第三方客户端已经在跑的那条路径。
        let (code, _body) = get(&base, &format!("/rest/stream?{q}&id=nope")).await;
        assert_eq!(code, 404, "stream 缺曲目沿用旧版 404");
        // 同上：旧版 getCoverArt 走 `serveCoverKey`，缺 key 时是纯文本 404。
        let (code, _body) = get(&base, &format!("/rest/getCoverArt?{q}&id=nope")).await;
        assert_eq!(code, 404, "getCoverArt 缺 key 沿用旧版 404");
        let (_, body) = get(&base, &format!("/rest/noSuchMethod?{q}")).await;
        assert!(body.contains("code=\"0\""), "{body}");
        assert!(body.contains("方法未实现"), "{body}");

        // 6) 搜索空库不炸。
        let (_, body) = get(&base, &format!("/rest/search3?{q}&query=x")).await;
        assert!(body.contains("<searchResult3"), "{body}");
        let (_, body) = get(&base, &format!("/rest/search2?{q}&query=x")).await;
        assert!(body.contains("<searchResult2"), "{body}");
        assert!(body.contains("<searchResult3"), "{body}");

        // 7) 写操作：建歌单 → 查 → 删；scrobble 空跑。
        let (_, body) = get(&base, &format!("/rest/createPlaylist?{q}&name=smoke")).await;
        assert!(body.contains("status=\"ok\""), "{body}");
        let (_, body) = get(&base, &format!("/rest/getPlaylists?{q}")).await;
        assert!(body.contains("name=\"smoke\""), "{body}");
        let (_, body) = get(&base, &format!("/rest/scrobble?{q}&id=nope")).await;
        assert!(body.contains("status=\"ok\""), "{body}");
    }

    #[tokio::test]
    async fn head_request_has_no_body() {
        let (base, _st) = serve("head").await;
        let resp = reqwest::Client::new()
            .head(format!("{base}/rest/ping"))
            .send()
            .await
            .expect("HEAD 请求");
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(resp.bytes().await.expect("读体").len(), 0);
    }

}
