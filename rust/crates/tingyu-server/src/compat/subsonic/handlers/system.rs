//! 系统类端点：ping / getLicense / getUser / getMusicFolders / getScanStatus /
//! startScan / getOpenSubsonicExtensions。
//!
//! `getLicense` 永远 `valid="true"`：本地自建服务没有订阅概念，一旦回 false，
//! 不少客户端会锁播放功能（这是旧版行为，保留）。

use axum::response::Response;
use tingyu_core::User;

use super::super::model::*;
use super::super::respond::code;
use super::Ctx;

pub async fn ping(cx: &Ctx<'_>) -> Response {
    cx.ok_with(|_| {})
}

pub async fn get_license(cx: &Ctx<'_>) -> Response {
    cx.ok_with(|env| {
        env.license = Some(SubLicense { valid: true });
    })
}

/// OpenSubsonic 扩展声明。只声明真的支持的那一个。
pub async fn get_open_subsonic_extensions(cx: &Ctx<'_>) -> Response {
    cx.ok_with(|env| {
        env.open_subsonic_extensions = Some(SubOpenSubsonicExtensions {
            open_subsonic_extension: vec![SubOpenSubsonicExtension {
                name: "apiKeyAuthentication".to_string(),
                versions: vec![1],
            }],
        });
    })
}

pub async fn get_user(cx: &Ctx<'_>) -> Response {
    let mut name = cx.p.trimmed("username");
    if name.is_empty() {
        name = cx.user().to_string();
    }
    // 规范：非管理员只能查自己。
    if name != cx.user() && !cx.admin() {
        return cx.fail(code::NOT_AUTHORIZED, "无权查询其他用户");
    }
    let Some(u) = cx.st.db.user(&name) else {
        return cx.fail(code::NOT_FOUND, "User not found");
    };
    cx.ok_with(|env| {
        env.user = Some(user_of(&u));
    })
}

pub async fn get_music_folders(cx: &Ctx<'_>) -> Response {
    cx.ok_with(|env| {
        env.music_folders = Some(SubMusicFolders {
            music_folder: vec![SubMusicFolder {
                id: 1,
                name: "音乐库".to_string(),
            }],
        });
    })
}

pub async fn get_scan_status(cx: &Ctx<'_>) -> Response {
    cx.ok_with(|env| {
        env.scan_status = Some(scan_status(cx));
    })
}

/// 触发扫描。`force` 时忽略 mtime 缓存（旧版语义）。
pub async fn start_scan(cx: &Ctx<'_>) -> Response {
    let force = cx.p.flag("force");
    // 已经在扫时 start 会返回 false，但状态照样要回给客户端。
    let _ = cx.st.scanner.start(force);
    cx.ok_with(|env| {
        env.scan_status = Some(scan_status(cx));
    })
}

fn scan_status(cx: &Ctx<'_>) -> SubScanStatus {
    let st = cx.st.scanner.state();
    let scanning = st.running && !st.stopping;
    let count = if scanning {
        st.done as i32
    } else {
        cx.st.db.tracks().len() as i32
    };
    SubScanStatus { scanning, count }
}

/// 领域用户 → 协议用户。
///
/// 规范里每个 role 都是**必填布尔**，客户端常按固定位读取；只把 adminRole /
/// settingsRole 跟账号走，其余能力本服务都有，一律 true（与旧版一致）。
pub fn user_of(u: &User) -> SubUser {
    SubUser {
        username: u.name.clone(),
        email: String::new(),
        scrobbling_enabled: true,
        admin_role: u.admin,
        settings_role: u.admin,
        share_role: true,
        stream_role: true,
        upload_role: true,
        playlist_role: true,
        cover_art_role: true,
        comment_role: true,
        podcast_role: false,
        jukebox_role: false,
        download_role: true,
    }
}
