//! FNOS 系统 / 会话端点（t16 §13 P0-2）。
//!
//! 这批端点是官方 App 登录后**立刻**会读的：`initialization/state` → `sys/config`
//! → `sys/info` → `settings/server` → `user/me`，以及顶层 `/api/v1/check-update`。
//! 缺任何一条，客户端就落到兜底 HTML / 404，把服务端判成「版本过低」
//! （`music_app_update_nas`：「音乐应用版本过低，请前往 NAS 升级应用」）。
//!
//! # 对照来源（`tingyu/compat.go`，行为唯一权威）
//!
//! | Go 位置 | method + path | 鉴权 | 本文件 |
//! |---|---|---|---|
//! | `compat.go:69-70` | `GET /api/v1/check-update`、`GET /music/api/v1/check-update` | 公开 | [`check_update`] |
//! | `compat.go:80` | `GET /music/api/v1/initialization/state` | 公开 | [`init_state`] |
//! | `compat.go:81` | `GET /music/api/v1/sys/config` | 公开 | [`sys_config`] |
//! | `compat.go:83` | `GET /music/api/v1/sys/info` | 公开 | [`sys_info`] |
//! | `compat.go:87` | `GET /music/api/v1/settings/server` | 需 token | [`settings_server`] |
//! | `compat.go:88` | `POST /music/api/v1/user/logout` | 公开（只清 Cookie） | [`logout`] |
//! | `compat.go:91` | `GET /music/api/v1/user/me` | 需 token | [`me`] |
//! | —— | `POST /music/api/v1/user/check-password` | 需 token | [`check_password`] |
//!
//! `user/check-password` 在 Go 里**没有注册路由**（`grep -n "check-password"
//! tingyu/*.go` 零命中），只有登录时用的 `compatCheckPassword`（`compat.go:689`）。
//! 这里按那个函数的语义实现：拿会话用户的 `sha256(明文)` 摘要比对，失败回
//! `code:120001` —— 也就是「和登录时同一套判定」。不额外发明字段。
//!
//! # 版本号口径
//!
//! Go 把三个版本号默认成 `1.9.9`（`compat.go:48` 的 `compatVersionDefault`）：
//! 真机 1.1.19 已被新版 App 判「过低」，所以报一个足够新的版本，且默认值收在
//! 一处 —— 三个字面量各写一遍时改漏一个就会「时而能删时而报过低」。
//! Rust 照抄这条口径，同样支持 `SY_COMPAT_VERSION` / `SY_COMPAT_MEDIA_VERSION` /
//! `SY_COMPAT_SYSTEM_VERSION` / `SY_COMPAT_VERSION_CODE` 环境变量覆盖。

use std::sync::{Arc, RwLock};

use axum::body::Bytes;
use axum::extract::Query;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use serde_json::{json, Value};

use super::{auth, credentials, envelope, require};
use crate::state::AppState;

/// 服务端展示名，对齐 `compat.go:37`。
pub const SERVER_NAME: &str = "听屿";

/// 三个版本号的统一默认值，对齐 `compat.go:48`。
const VERSION_DEFAULT: &str = "1.9.9";
/// 默认整型版本码（未设置环境变量 / 设置项时）。
const VERSION_CODE_DEFAULT: i64 = 999_999_999;

/// 网页设置里配置的版本号覆盖值（`Settings` 的 fnos*Version 字段）。
/// 空串 = 该字段回退环境变量 / 默认值；进程启动与保存设置时由
/// [`apply_settings`] 刷新，供本文件的自由函数与 `envelope` 响应头共用。
#[derive(Debug, Clone, Default)]
struct VersionOverride {
    server: String,
    media: String,
    system: String,
    code: String,
}

static VERSION_OVERRIDE: RwLock<VersionOverride> = RwLock::new(VersionOverride {
    server: String::new(),
    media: String::new(),
    system: String::new(),
    code: String::new(),
});

/// 测试里串行化会改写全局版本覆盖的用例（跨模块共享，避免互相踩值）。
#[cfg(test)]
pub(crate) static TEST_OVERRIDE_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 测试锁住版本覆盖期间置 true：并行测试里的 `AppState::boot` 会调用
/// [`apply_settings`] 写入各自的空设置，若不在测试窗口内忽略这些写入，
/// 覆盖值会被并发 boot 冲掉，导致用例偶发失败。仅测试构建存在。
#[cfg(test)]
static TEST_HOLD_OVERRIDE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 把设置里的 fnOS 兼容版本写入运行时覆盖值（空串 = 回退 env / 默认）。
/// 在 `AppState::boot` 与设置保存后调用，立即作用于后续所有兼容层响应。
pub fn apply_settings(s: &tingyu_core::model::Settings) {
    #[cfg(test)]
    if TEST_HOLD_OVERRIDE.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    apply_settings_inner(s);
}

fn apply_settings_inner(s: &tingyu_core::model::Settings) {
    let mut g = VERSION_OVERRIDE
        .write()
        .unwrap_or_else(|e| e.into_inner());
    g.server = s.fnos_server_version.trim().to_string();
    g.media = s.fnos_media_version.trim().to_string();
    g.system = s.fnos_system_version.trim().to_string();
    g.code = s.fnos_version_code.trim().to_string();
}

/// 测试专用：锁住全局覆盖，返回 RAII 守卫；出作用域自动清空覆盖并释放锁，
/// 期间其他线程的 `apply_settings`（AppState::boot）不会冲掉测试设置。
#[cfg(test)]
pub(crate) struct TestOverrideGuard(Option<std::sync::MutexGuard<'static, ()>>);

#[cfg(test)]
impl TestOverrideGuard {
    pub(crate) fn lock() -> Self {
        let g = TEST_OVERRIDE_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        TEST_HOLD_OVERRIDE.store(true, std::sync::atomic::Ordering::SeqCst);
        Self(Some(g))
    }

    /// 只供测试调用：直接写入覆盖值，绕过 hold 拦截。
    pub(crate) fn apply(&self, s: &tingyu_core::model::Settings) {
        apply_settings_inner(s);
    }
}

#[cfg(test)]
impl Drop for TestOverrideGuard {
    fn drop(&mut self) {
        apply_settings_inner(&tingyu_core::model::Settings::default());
        TEST_HOLD_OVERRIDE.store(false, std::sync::atomic::Ordering::SeqCst);
        self.0.take();
    }
}

fn configured_version(pick: impl Fn(&VersionOverride) -> &str) -> String {
    let g = VERSION_OVERRIDE.read().unwrap_or_else(|e| e.into_inner());
    pick(&g).trim().to_string()
}

fn env_or(key: &str, default: &str) -> String {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => default.to_string(),
    }
}

/// 配置值（非空）优先，否则环境变量，最后默认值。
fn pick_version(configured: &str, env_key: &str, default: &str) -> String {
    let v = configured.trim();
    if !v.is_empty() {
        return v.to_string();
    }
    env_or(env_key, default)
}

/// `serverVersion` —— App 判「服务端应用版本过低」读的就是它。
pub fn api_version() -> String {
    pick_version(
        &configured_version(|g| &g.server),
        "SY_COMPAT_VERSION",
        VERSION_DEFAULT,
    )
}

/// `mediasrvVersion` —— 必须是三段号（`^v?\d+\.\d+\.\d+`），四段号客户端解析不出来。
pub fn media_version() -> String {
    pick_version(
        &configured_version(|g| &g.media),
        "SY_COMPAT_MEDIA_VERSION",
        VERSION_DEFAULT,
    )
}

/// `systemVersion` —— NAS 系统版本，客户端也可能拿它做过低判断。
pub fn system_version() -> String {
    pick_version(
        &configured_version(|g| &g.system),
        "SY_COMPAT_SYSTEM_VERSION",
        VERSION_DEFAULT,
    )
}

/// 整型版本码：客户端的版本比较可能落在 build code 上，取 0 就等于「过低」。
pub fn version_code() -> i64 {
    let configured = configured_version(|g| &g.code);
    if let Ok(v) = configured.parse::<i64>() {
        return v;
    }
    pick_version_code(
        &configured,
        &std::env::var("SY_COMPAT_VERSION_CODE").unwrap_or_default(),
    )
}

/// 纯函数版版本码解析：配置值优先（必须是整数），否则环境变量，最后默认值。
fn pick_version_code(configured: &str, env_value: &str) -> i64 {
    configured
        .trim()
        .parse::<i64>()
        .or_else(|_| env_value.trim().parse::<i64>())
        .unwrap_or(VERSION_CODE_DEFAULT)
}

/// 稳定的服务端 GUID。Go 用 `sha1hex("tingyu-server")`（`compat.go:373`）；
/// 这里用 sha256 前 32 位 hex —— 客户端只把它当不透明 ID，稳定即可。
pub fn server_guid() -> String {
    let d = tingyu_core::infra::sha256::sha256(b"tingyu-server");
    hex::encode(d)[..32].to_string()
}

/// `nasOAuth`：官方是**对象**不是布尔。给 `false` 会让整条 `sys/config` 解析失败
/// （`compat.go:357` 的实证：`type 'bool' is not a subtype of Map<String, dynamic>?`）。
fn nas_oauth() -> Value {
    json!({
        "enabled": false,
        "enable": false,
        "clientId": "",
        "redirectUri": "",
        "scope": "",
    })
}

/// 服务端能力表，对齐 `compat.go:291-343`。
///
/// 各客户端版本读的键名不一致（`folderView` / `trackDelete` / `deleteTrack` …），
/// 全部置 true、宁可多给；`multiUser` / `upload` 为 false 是 Go 的既有取值。
fn capabilities_obj() -> Value {
    // 键多到 json! 会撞递归上限，逐个插。true / false 的取值与
    // `compat.go:291-343` 一一对应（`multiUser` / `upload` 在 Go 里是 false）。
    let mut m = serde_json::Map::new();
    for k in [
        // camelCase
        "folderView", "folderViewWrite", "trackDelete", "trackRemove", "deleteTrack",
        "removeTrack", "fileDelete", "folderDelete", "trackWrite", "trackEdit",
        "playlistWrite", "favoriteWrite", "hls", "transcode", "lyric", "cover",
        "search", "download", "sharedLibrary", "manage", "admin",
        "delete", "restore", "recover", "edit", "rename", "browse", "folderAdd",
        // snake_case 镜像：App 点「删除」时会重拉 sys/config 再本地判定，
        // 只给 camelCase 时它取到 null → 判「不支持 / 过旧」。
        "folder_view", "folder_view_write", "folder_delete", "folder_recover",
        "file_delete", "track_delete", "track_remove", "track_write", "track_edit",
        "playlist_write", "favorite_write", "shared_library", "nas_admin",
    ] {
        m.insert(k.to_string(), Value::Bool(true));
    }
    for k in ["multiUser", "upload", "multi_user"] {
        m.insert(k.to_string(), Value::Bool(false));
    }
    Value::Object(m)
}

/// `capabilities` 字段的容器类型。Go 用 `SY_CAPS_AS_LIST=1` 切成字符串数组做对照实验
/// （`compat.go:496-510`），这里保留同一个开关。
fn capabilities() -> Value {
    if env_or("SY_CAPS_AS_LIST", "") == "1" {
        return json!([
            "folderView", "folder_view", "folderViewWrite", "folder_view_write",
            "folderDelete", "folder_delete", "folderRecover", "folder_recover",
            "fileDelete", "file_delete", "trackDelete", "track_delete",
            "removeTrack", "trackRemove", "track_remove", "trackWrite", "track_write",
            "trackEdit", "track_edit", "playlistWrite", "playlist_write",
            "favoriteWrite", "favorite_write", "sharedLibrary", "shared_library",
            "admin", "upload", "hls", "transcode", "cover", "lyric", "search",
            "download", "delete", "restore", "recover", "edit", "rename", "browse"
        ]);
    }
    capabilities_obj()
}

/// 「组件 → 版本」映射，对齐 `compat.go:448-466`。
///
/// App 的 `versions` 字面量与 `/api/v1/check-update`、`music_app_update_nas`
/// 落在同一段对象池里 —— 更新检查读的是这个映射，不是扁平的 serverVersion。
/// 组件名官方怎么拼没有实证，常见写法全给上（多余键客户端会忽略）。
fn versions() -> Value {
    let api = api_version();
    let media = media_version();
    let sys = system_version();
    json!({
        "music": media, "musicApp": media, "musicServer": media,
        "mediasrv": media, "mediasrvVersion": media,
        "server": api, "app": api,
        "nas": sys, "system": sys, "fnos": sys,
        "trim": api,
        // snake_case 组件名（App 里 versions 与 snake 键并存）
        "music_app": media, "media_srv": media, "server_app": api,
        "nas_app": media, "system_version": sys,
    })
}

/// 版本字段的完整集合，对齐 `compat.go:371-406`（`compatVersionBlock`）。
///
/// 关键：官方 App 同时存在 `serverVersion` 与 `server_version` 两套字面量，
/// 判「音乐应用版本过低」时读的是 **snake_case** 那套；只发 camelCase 时它取到
/// null → 未知即按过旧处理。两套都发，别赌它读哪套。
fn version_block() -> Value {
    let api = api_version();
    let media = media_version();
    let sys = system_version();
    let guid = server_guid();
    let code = version_code();
    let mut out = json!({
        "serverGUID": guid, "serverName": SERVER_NAME,
        "serverVersion": api, "mediasrvVersion": media, "systemVersion": sys,
        "version": api, "appVersion": api,
        "nasOAuth": nas_oauth(),
        "versions": versions(),
        // snake_case 镜像
        "server_guid": guid, "server_name": SERVER_NAME,
        "server_version": api, "mediasrv_version": media,
        "system_version": sys, "app_version": api,
        // 「音乐应用版本」可能用到的键名，一次铺满（compat.go:413-437）
        "musicVersion": media, "music_version": media,
        "musicAppVersion": media, "music_app_version": media,
        "musicSrvVersion": media, "music_srv_version": media,
        "fnMusicVersion": media, "fn_music_version": media,
        "mediaVersion": media, "media_version": media,
        "serviceVersion": media, "service_version": media,
        "nasVersion": sys, "nas_version": sys,
        "nasAppVersion": media, "nas_app_version": media,
        "packageVersion": media, "package_version": media,
        "pkgVersion": media, "pkg_version": media,
        "appVer": api, "serverVer": api,
    });
    let nested = json!({
        "version": media, "serverVersion": media, "server_version": media,
        "name": SERVER_NAME,
    });
    if let Some(m) = out.as_object_mut() {
        for k in ["app", "music", "service", "media"] {
            m.insert(k.to_string(), nested.clone());
        }
        // 整型版本码：字符串抬到 9.9.9 仍无效，说明它比的是另一个字段
        for k in [
            "versionCode", "serverVersionCode", "mediasrvVersionCode",
            "appVersionCode", "buildCode", "buildNumber", "version_code",
            "server_version_code", "mediasrv_version_code", "app_version_code",
            "build", "systemBuild",
        ] {
            m.insert(k.to_string(), json!(code));
        }
    }
    out
}

/// `system` 子对象。`name` 固定 `fnOS`（客户端按它识别 NAS 类型）；
/// `build` 是展示用日期戳，Go 写死 `"20261206"`（`compat.go:484`），这里保留覆盖口。
fn system_block() -> Value {
    json!({
        "name": "fnOS",
        "version": system_version(),
        "build": env_or("SY_COMPAT_SYSTEM_BUILD", "20261206"),
    })
}

/// 真实 CPU 架构。Go 写死 `"x86_64"`（`compat.go:486`），这里按编译目标上报，
/// 客户端只做展示，不会拿它做能力判定。
fn platform() -> &'static str {
    std::env::consts::ARCH
}

/// 用户对象，对齐 `compat.go:714-729`（`compatUserObj`）。
fn user_obj(user: &tingyu_core::User) -> Value {
    let now = crate::util::now_unix();
    let created = if user.created_at > 0 {
        user.created_at
    } else {
        now
    };
    json!({
        "guid": auth::user_guid(&user.name),
        "name": user.name,
        "role": if user.admin { "admin" } else { "user" },
        "admin": user.admin,
        "isAdmin": user.admin,
        "is_admin": user.admin,
        "permissions": capabilities(),
        "capabilities": capabilities(),
        "createdAt": created,
        "updatedAt": now,
        "lastAccessedAt": now,
    })
}

fn compat_enabled(st: &AppState) -> bool {
    st.fnos_compat()
}

// ── 公开端点 ────────────────────────────────────────────────────────────────

/// `GET /music/api/v1/initialization/state`。
///
/// Go 把 `initialized/init/needInit/state/status/progress` 全写死成「已就绪」
/// （`compat.go:254-269`）。这里保留同一形状，但把「是否初始化」落到真实判定上：
/// 库里已经有账号 = 已初始化（`AppState::boot` 的 `ensure_admin` 保证至少一个），
/// 库空 = 尚未初始化 —— 两种状态都能表达，且可达状态下的取值与 Go 一致。
pub async fn init_state(State(st): State<Arc<AppState>>) -> Response {
    if !compat_enabled(&st) {
        return envelope::fail(envelope::CODE_NOT_FOUND, "compat disabled");
    }
    let initialized = !st.db.users().is_empty();
    let inner_block = {
        let mut inner = version_block();
        if let Some(m) = inner.as_object_mut() {
            m.insert("capabilities".to_string(), capabilities());
        }
        inner
    };
    let api = api_version();
    let media = media_version();
    let sys = system_version();
    envelope::ok(json!({
        "initialized": initialized,
        "init": initialized,
        "needInit": !initialized,
        "step": if initialized { "done" } else { "guide" },
        "state": if initialized { "ready" } else { "waiting" },
        "status": if initialized { "ready" } else { "waiting" },
        "progress": if initialized { 100 } else { 0 },
        "serverName": SERVER_NAME,
        "serverVersion": api,
        "mediasrvVersion": media,
        "systemVersion": sys,
        "version": api,
        "appVersion": api,
        "versions": versions(),
        "capabilities": capabilities(),
        "server": inner_block,
        "config": inner_block,
        // snake_case 镜像：App 判断「音乐应用版本」读的是这一套键名
        "server_version": api,
        "mediasrv_version": media,
        "system_version": sys,
        "app_version": api,
        "server_name": SERVER_NAME,
    }))
}

/// `GET /music/api/v1/sys/config`。对齐 `compat.go:570-619`。
///
/// 客户端点「删除 / 文件夹」时只读这一条响应做本地能力判定，所以能力表在
/// 顶层、`config`、`server` 三处都放一份。
pub async fn sys_config(State(st): State<Arc<AppState>>) -> Response {
    if !compat_enabled(&st) {
        return envelope::fail(envelope::CODE_NOT_FOUND, "compat disabled");
    }
    let inner_block = {
        let mut inner = version_block();
        if let Some(m) = inner.as_object_mut() {
            m.insert("capabilities".to_string(), capabilities());
        }
        inner
    };
    let mut out = inner_block.clone();
    if let Some(m) = out.as_object_mut() {
        m.insert("config".to_string(), inner_block.clone());
        m.insert("sysConfig".to_string(), inner_block.clone());
        m.insert("capabilities".to_string(), capabilities());
        m.insert("server".to_string(), inner_block);
        m.insert("system".to_string(), system_block());
    }
    envelope::ok(out)
}

/// `GET /music/api/v1/sys/info`。对齐 `compat.go:470-488`（App 的「设置 → 关于」）。
pub async fn sys_info(State(st): State<Arc<AppState>>) -> Response {
    if !compat_enabled(&st) {
        return envelope::fail(envelope::CODE_NOT_FOUND, "compat disabled");
    }
    let inner_block = {
        let mut inner = version_block();
        if let Some(m) = inner.as_object_mut() {
            m.insert("capabilities".to_string(), capabilities());
        }
        inner
    };
    // 不同导航层级的客户端读的嵌套不一样，镜像全给上。
    let mut out = inner_block.clone();
    if let Some(m) = out.as_object_mut() {
        m.insert("info".to_string(), inner_block.clone());
        m.insert("server".to_string(), inner_block.clone());
        m.insert("config".to_string(), inner_block);
        m.insert("system".to_string(), system_block());
        m.insert("hardware".to_string(), json!({"platform": platform()}));
    }
    envelope::ok(out)
}

/// `GET /music/api/v1/settings/server`。对齐 `compat.go:553-562`。
pub async fn settings_server(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let mut out = version_block();
    if let Some(m) = out.as_object_mut() {
        m.insert("name".to_string(), json!(SERVER_NAME));
        m.insert("lang".to_string(), json!("zh-CN"));
        m.insert("language".to_string(), json!("zh-CN"));
        m.insert("timezone".to_string(), json!("Asia/Shanghai"));
        m.insert("capabilities".to_string(), capabilities());
        m.insert("server".to_string(), version_block());
    }
    envelope::ok(out)
}

/// `POST /music/api/v1/user/logout`：只清凭据，不需要服务端做什么
/// （对齐 `compat.go:565-568`，`MaxAge=-1` 在 Go 里落成 `Max-Age=0`）。
pub async fn logout() -> Response {
    let mut resp = envelope::ok(json!({"ok": true}));
    if let Ok(v) = HeaderValue::from_str("music-token=; Path=/; Max-Age=0") {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    resp
}

/// `GET /api/v1/check-update` 与 `GET /music/api/v1/check-update`。
///
/// 对齐 `compat.go:1140-1154`：永远是「已最新」（`hasUpdate/needUpdate/forceUpdate`
/// 全 false，`updateType` 为 0）。这条以前落到 SPA 兜底返回 HTML，客户端解析失败
/// 就当「NAS 版本过低」—— 这正是「服务端应用版本过低」的真正来源。
pub async fn check_update() -> Response {
    let api = api_version();
    let media = media_version();
    envelope::ok(json!({
        "hasUpdate": false,
        "needUpdate": false,
        "forceUpdate": false,
        "latest": media,
        "latestVersion": media,
        "currentVersion": media,
        "serverVersion": api,
        "version": api,
        "downloadUrl": "",
        "releaseNotes": "",
        "updateType": 0,
    }))
}

// ── 需登录 ──────────────────────────────────────────────────────────────────

/// `GET /music/api/v1/user/me`。对齐 `compat.go:731-748`。
///
/// 除了用户对象，还要把服务端版本塞进 user：有些客户端在「关于」页读
/// `data.user.serverVersion`，缺了就一直显示空 → 判「版本过低」。
pub async fn me(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let Some(user) = st.db.user(&who.user) else {
        return envelope::unauthorized();
    };
    let mut obj = user_obj(&user);
    if let Some(m) = obj.as_object_mut() {
        m.insert("serverVersion".to_string(), json!(api_version()));
        m.insert("mediasrvVersion".to_string(), json!(media_version()));
        m.insert("serverName".to_string(), json!(SERVER_NAME));
        // snake_case 镜像（App 判断版本读这一套）
        m.insert("server_version".to_string(), json!(api_version()));
        m.insert("mediasrv_version".to_string(), json!(media_version()));
        m.insert("server_name".to_string(), json!(SERVER_NAME));
    }
    envelope::ok(obj)
}

/// `POST /music/api/v1/user/check-password`。
///
/// Go 没有这条路由（`compat.go` 里只有登录时调用的 `compatCheckPassword`，
/// `compat.go:689-712`）。这里按同一语义实现：body `{password}`，接受
/// `sha256(明文)` 的 64 位 hex 或明文，判定与登录完全一致；失败回
/// `code:120001`（客户端按它翻译成「密码错误」），成功回 `{ok:true}`。
///
/// 会话是前提：这条只在「已登录、想二次确认口令」时被调用，没有会话就没有
/// 「当前用户」可校验，直接 401。
pub async fn check_password(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let given = v
        .get("password")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if given.is_empty() {
        return envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid password");
    }
    let Some(user) = st.db.user(&who.user) else {
        return envelope::unauthorized();
    };
    if credentials::verify_async(st.data_dir().to_path_buf(), user.clone(), given.clone()).await {
        return envelope::ok(json!({"ok": true, "valid": true}));
    }
    // 与登录一致的失败语义：HTTP 200 + code 120001
    envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid password")
}

// ── app-center：客户端「选择音乐目录」用的目录浏览器 ──────────────────────

/// `GET /app-center/authed-dir/list` —— 已授权的音乐目录。
///
/// 客户端对这个响应做**严格类型解析**（2026-12-06 用 logcat 二分出来的结论）：
/// `storageType` 必须是数字（0=本地存储），`permission` 必须是字符串 `"1"`；
/// 任一处类型不对，整条响应会被判成解析失败。Go `compat.go:2870` 也留了一个
/// `<data>/compat_authed_dirs.json` 的调试钩子（能不改二进制就换响应），这里照留。
pub async fn authed_dirs(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let hook = st.data_dir().join("compat_authed_dirs.json");
    if let Ok(text) = std::fs::read_to_string(&hook) {
        let text = text.trim_start_matches('\u{feff}');
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            return envelope::ok(v);
        }
    }
    let list: Vec<Value> = st
        .db
        .roots()
        .into_iter()
        .map(|p| {
            let name = crate::util::dir_name_of(&p);
            json!({
                "path": p,
                "storageType": 0,
                "permission": "1",
                "uname": if name.trim().is_empty() { p.clone() } else { name },
                "comment": "",
            })
        })
        .collect();
    envelope::ok(json!({"list": list}))
}

/// `GET /app-center/authed-dir/sub/list?parent=` —— 只允许浏览曲库根之内的子目录。
pub async fn authed_sub_dirs(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let roots = st.db.roots();
    if roots.is_empty() {
        return envelope::fail(envelope::CODE_NOT_FOUND, "没有配置曲库目录");
    }
    let raw = crate::util::q_first(&q, &["parent", "parentPath", "path"]);
    let parent = if raw.trim().is_empty() {
        roots[0].clone()
    } else {
        crate::util::clean_path(raw.trim())
    };
    if parent.trim().is_empty() {
        return envelope::bad_param("路径非法");
    }
    if !crate::util::within_any(&roots, &parent) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "目录不在授权范围内");
    }
    let Ok(entries) = std::fs::read_dir(&parent) else {
        return envelope::bad_param("目录不可读");
    };
    let mut items: Vec<(String, String)> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let path = std::path::Path::new(&parent).join(&name);
        items.push((name, crate::util::clean_path(&path.to_string_lossy())));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let list: Vec<Value> = items
        .into_iter()
        .map(|(name, path)| json!({"path": path, "name": name}))
        .collect();
    envelope::ok(json!({"list": list}))
}

// ── trim-network 连接模式探测（t29）──────────────────────────────────────

/// `/trimcon` 的响应体，对齐 `compat.go:519-540`（`compatTrimcon`）。
///
/// 为什么这条是必需项：真机日志里**唯一一条 404** 就是
/// `[other] GET /trimcon -> 404 ua="trim-network/0.1.8"`。
/// trim-network 是 App 里独立的原生网络层，**登录前**先探这个路径判断这台 NAS
/// 是直连还是走中继；404 会让它判定「NAS 侧能力未知」，而未知在老客户端里
/// 等价于「过旧」—— 用户点删除时不做任何业务请求、直接弹「音乐应用版本过低」。
///
/// 所以这里返回一份**合法的直连描述**：`mode`/`connectMode` 都是 `direct`，
/// `relay=false`，`connected=true`，并把版本块、能力块、`nasOAuth` 一起给上
/// （`nasOAuth` 必须是对象，`compat.go:91` 与 `sys/config` 同一个坑）。
fn trimcon_payload() -> Value {
    let api = api_version();
    let media = media_version();
    let sys = system_version();
    json!({
        "mode": "direct",
        "connectMode": "direct",
        "relay": false,
        "enabled": true,
        "connected": true,
        "nasOAuth": nas_oauth(),
        "serverGUID": server_guid(),
        "serverName": SERVER_NAME,
        "serverVersion": api,
        "mediasrvVersion": media,
        "systemVersion": sys,
        "version": api,
        "versions": versions(),
        "capabilities": capabilities(),
    })
}

/// `GET /trimcon`、`POST /trimcon`、`GET /trimcon/`。
///
/// 对齐 `compat.go:512-541`。三个方法/路径共用同一个 handler，**不做鉴权**
/// （Go 也没挂 `compatAuth`：它在登录前就被请求，带不了 token）。
pub async fn trimcon() -> Response {
    envelope::ok(trimcon_payload())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_block_carries_both_key_styles() {
        // 少一套客户端就取到 null，未知即「过旧」→ 点删除直接弹 toast。
        let v = version_block();
        assert!(v.get("serverVersion").is_some());
        assert!(v.get("server_version").is_some());
        assert_eq!(v.get("serverVersion"), v.get("server_version"));
        assert!(v.get("nasOAuth").is_some_and(|x| x.is_object()), "nasOAuth 必须是对象");
        assert!(v.get("versionCode").and_then(|x| x.as_i64()).is_some());
        assert!(v.get("versions").and_then(|x| x.as_object()).is_some());
    }

    #[test]
    fn capabilities_are_objects_by_default() {
        let c = capabilities();
        assert!(c.is_object(), "默认必须是对象：数组会让整条 sys/config 解析失败");
        assert_eq!(c.get("folderView"), Some(&json!(true)));
        assert_eq!(c.get("folder_view"), Some(&json!(true)));
    }

    #[test]
    fn trimcon_reports_direct_connection_with_full_version_block() {
        // App 登录前探这条判断连接模式；404 会被判成「NAS 能力未知 = 版本过旧」。
        let v = trimcon_payload();
        assert_eq!(v.get("mode"), Some(&json!("direct")));
        assert_eq!(v.get("connectMode"), Some(&json!("direct")));
        assert_eq!(v.get("relay"), Some(&json!(false)));
        assert_eq!(v.get("enabled"), Some(&json!(true)));
        assert_eq!(v.get("connected"), Some(&json!(true)));
        // 版本块与能力块必须齐全：缺一个客户端就回到「未知」分支。
        assert_eq!(v.get("serverVersion"), v.get("version"));
        assert!(v.get("mediasrvVersion").is_some());
        assert!(v.get("systemVersion").is_some());
        assert!(v.get("versions").is_some_and(|x| x.is_object()));
        assert!(v.get("capabilities").is_some_and(|x| x.is_object()));
        assert!(v.get("nasOAuth").is_some_and(|x| x.is_object()), "nasOAuth 必须是对象");
        assert_eq!(
            v.get("serverGUID").and_then(|x| x.as_str()).map(|s| s.len()),
            Some(32),
            "serverGUID 要稳定 32 位 hex（客户端会缓存它做设备绑定）"
        );
    }

    #[test]
    fn media_version_is_three_segments() {
        // 四段号（1.0.11.1）在客户端正则里解析不出来 → 判「未知 = 过旧」。
        let v = media_version();
        let parts: Vec<&str> = v.split('.').collect();
        assert_eq!(parts.len(), 3, "mediasrvVersion 必须是三段号：{v}");
        assert!(parts.iter().all(|p| p.parse::<u64>().is_ok()), "{v}");
    }

    #[test]
    fn server_guid_is_stable_32_hex() {
        let g = server_guid();
        assert_eq!(g.len(), 32);
        assert_eq!(g, server_guid());
        assert!(g.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    /// 网页设置里的版本覆盖：四个字段 + 版本块 + 系统块 + 响应头全部跟着变；
    /// 清空后回退默认（测试里不依赖环境变量，未设时默认 1.9.9 / 999999999）。
    #[test]
    fn settings_version_override_applies_to_fields_blocks_and_headers() {
        let guard = TestOverrideGuard::lock();
        let s = tingyu_core::model::Settings {
            fnos_server_version: " 9.8.7 ".to_string(),
            fnos_media_version: "8.7.6".to_string(),
            fnos_system_version: "7.6.5".to_string(),
            fnos_version_code: "123456789".to_string(),
            ..Default::default()
        };
        guard.apply(&s);
        let api = api_version();
        let media = media_version();
        let system = system_version();
        let code = version_code();
        let block = version_block();
        let sys = system_block();
        let resp = crate::compat::fnos::envelope::json_response(json!({ "code": 0 }));
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        };
        let h_server = header("x-server-version");
        let h_media = header("x-media-server-version");
        // 立刻复位并解锁，避免影响并发跑的其他用例。
        drop(guard);

        assert_eq!(api, "9.8.7");
        assert_eq!(media, "8.7.6");
        assert_eq!(system, "7.6.5");
        assert_eq!(code, 123_456_789);
        assert_eq!(block.get("serverVersion"), Some(&json!("9.8.7")));
        assert_eq!(block.get("server_version"), Some(&json!("9.8.7")));
        assert_eq!(block.get("mediasrvVersion"), Some(&json!("8.7.6")));
        assert_eq!(block.get("systemVersion"), Some(&json!("7.6.5")));
        assert_eq!(block.get("versionCode"), Some(&json!(123_456_789)));
        assert_eq!(sys.get("version"), Some(&json!("7.6.5")));
        assert_eq!(h_server, "9.8.7");
        assert_eq!(h_media, "8.7.6");

        // 复位后：若不是测试环境设了对应环境变量，应回到默认值。
        if std::env::var("SY_COMPAT_VERSION").map(|v| v.trim().is_empty()).unwrap_or(true) {
            assert_eq!(api_version(), "1.9.9");
        }
        if std::env::var("SY_COMPAT_MEDIA_VERSION").map(|v| v.trim().is_empty()).unwrap_or(true) {
            assert_eq!(media_version(), "1.9.9");
        }
        if std::env::var("SY_COMPAT_VERSION_CODE").map(|v| v.trim().is_empty()).unwrap_or(true) {
            assert_eq!(version_code(), 999_999_999);
        }
        // 非法的版本码文本不会让覆盖生效，回退到环境变量/默认值。
        assert_eq!(pick_version_code("abc", ""), 999_999_999);
        assert_eq!(pick_version_code("", "42"), 42);
        assert_eq!(pick_version_code("77", "42"), 77);
    }
}
