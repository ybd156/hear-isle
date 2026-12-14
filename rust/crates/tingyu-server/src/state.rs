//! 进程级共享状态。
//!
//! 只放「一次启动内不变或需要跨请求共享」的东西：配置、库、各领域服务、
//! 限速器、以及几个全局开关。所有 handler 通过 `State<Arc<AppState>>` 拿到它。

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::http::{HeaderMap, Method};
use tingyu_core::infra::password;
use tingyu_core::scan::Scanner;
use tingyu_core::{Db, Settings, Token, User};
use tingyu_core::model::Download;
use tingyu_core::online::downloads::{Queue, QueueConfig};
use tingyu_core::online::{default_verify, HttpDownloader, TaskState};

use crate::auth::{self, Ctx};
use crate::config::Config;
use crate::domain::collections::Collections;
use crate::domain::library::Library;
use crate::domain::ops::Ops;
use crate::domain::online::Online;
use crate::domain::playback::{Playback, PlaybackConfig};
use crate::domain::sharing::{Backup, Downloads, ShareStore, Trash, Uploader};
use crate::envelope::ApiError;
use crate::guard::LoginGuard;
use std::collections::HashMap;

pub struct AppState {
    pub cfg: Config,
    pub db: Arc<Db>,
    pub scanner: Arc<Scanner>,
    pub lib: Library,
    pub coll: Collections,
    pub play: Playback,
    pub ops: Ops,
    pub uploads: Uploader,
    pub shares: Arc<ShareStore>,
    pub trash: Trash,
    pub backup: Backup,
    pub downloads: Downloads,
    /// 进程内下载队列：`/api/downloads` 的 tasks、`DELETE /api/downloads/task/:id`
    /// 都直接读它。Go 版这批任务表在 sidecar 进程里，Rust 收敛到同一进程。
    pub dl_queue: Arc<Queue>,
    /// 真实的在线体系（搜索/取链/下载队列都在里面）。`None` = 初始化失败，
    /// 对外表现仍是「在线音源未配置」，但曲库、播放、管理功能不受影响。
    pub core_online: Option<Arc<tingyu_core::online::Online>>,
    pub online: Online,
    pub logins: LoginGuard,
    weak_admin: AtomicBool,
    restart: AtomicBool,
    pub started_at: i64,
}

impl AppState {
    pub async fn boot(cfg: Config) -> io::Result<Self> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let db = Arc::new(Db::open(&cfg.data_dir)?);
        let scanner = Arc::new(Scanner::new(db.clone(), cfg.lyrics_dir()));

        let playback_cfg = PlaybackConfig {
            ffmpeg: detect_ffmpeg(),
            transcode_max: std::env::var("SY_TRANSCODE_MAX")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(3),
            lyrics_dir: cfg.lyrics_dir(),
        };

        let shares = Arc::new(ShareStore::open(cfg.share_file()));
        // 在线源门面（`domain::online::Online`）只是接口缝，真实能力在
        // `tingyu_core::online::Online`。这里建一份：成功就以它的队列为准，
        // 失败就退化成「在线功能未配置」但服务照常起得来。
        let core_online = match tingyu_core::online::Online::new(tingyu_core::online::OnlineConfig {
            data_dir: cfg.data_dir.clone(),
            download_dir: cfg.data_dir.join("downloads"),
            concurrency: 3,
            lx: tingyu_core::online::LxConfig::default(),
        })
        .await
        {
            Ok(o) => Some(Arc::new(o)),
            Err(e) => {
                tracing::warn!("在线源初始化失败，在线接口将不可用：{e}");
                None
            }
        };
        let dl_queue = match &core_online {
            Some(o) => o.queue.clone(),
            None => Queue::new(
                QueueConfig::default().with_dir(cfg.data_dir.join("downloads")),
                Arc::new(HttpDownloader::new(reqwest::Client::new())),
                default_verify(),
            ),
        };
        let st = Self {
            lib: Library::new(db.clone()),
            coll: Collections::new(db.clone()),
            play: Playback::new(db.clone(), playback_cfg),
            ops: Ops::new(db.clone(), scanner.clone(), &cfg.data_dir),
            uploads: Uploader::new(db.clone(), cfg.uploads_dir()),
            shares,
            trash: Trash::new(cfg.trash_dir()),
            backup: Backup::new(cfg.data_dir.join("backups")),
            downloads: Downloads::new(db.clone()),
            dl_queue: dl_queue.clone(),
            core_online: core_online.clone(),
            online: Online::new(
                std::time::Duration::from_secs(
                    std::env::var("SY_SOURCE_TIMEOUT")
                        .ok()
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .unwrap_or(8),
                ),
                std::env::var("SY_SOURCE_LIMIT")
                    .ok()
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(50),
            ),
            logins: LoginGuard::new(),
            weak_admin: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            started_at: crate::util::now_unix(),
            scanner,
            db,
            cfg,
        };
        // `-music` / `SY_MUSIC_DIR` 给的目录，启动时补进曲库根（与 Go 版一致：
        // 套件安装脚本就是靠这个参数把 NAS 音乐目录挂进来的）。
        let mut seeded = false;
        for dir in st.cfg.music_dirs.clone() {
            if !dir.is_dir() {
                continue;
            }
            let p = dir
                .to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .to_string();
            if p.is_empty() {
                continue;
            }
            if !st.db.roots().iter().any(|r| crate::util::within(&p, r)) {
                st.db.add_root(&p);
                seeded = true;
            }
        }
        if seeded {
            st.db.save();
            st.ops.start_scan(false);
        }
        st.ensure_admin()?;
        // 队列走到终态就落一条下载记录，`/api/downloads` 的历史因此和 Go 版一致：
        // 任务表（实时）与记录表（持久）各管各的，前端两个都读。
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let q = dl_queue;
            let dl = st.downloads.clone();
            handle.spawn(async move {
                let mut rx = q.subscribe();
                while let Ok(ev) = rx.recv().await {
                    if !ev.state.is_terminal() {
                        continue;
                    }
                    // DownloadEvent 只带进度，曲目信息要回查快照（终态快照仍在表里）。
                    let Some(t) = q.task(&ev.id) else { continue };
                    dl.record(Download {
                        id: t.track_id,
                        name: t.name,
                        singer: t.singer,
                        album: t.album,
                        source: t.source,
                        path: ev.path.clone(),
                        bytes: ev.bytes_done as i64,
                        at: crate::util::now_unix(),
                        ok: ev.state == TaskState::Done,
                        error: ev.error.clone(),
                    });
                }
            });
        }
        Ok(st)
    }

    /// 首次启动或 `-reset-admin` 时准备管理员账号。
    fn ensure_admin(&self) -> io::Result<()> {
        let name = self.cfg.admin_name.trim();
        let name = if name.is_empty() { "admin" } else { name };
        let existing = self.db.user(name);
        let must_set = self.cfg.reset_admin || existing.is_none();
        if !must_set {
            return Ok(());
        }
        let pass = if self.cfg.admin_pass.trim().is_empty() {
            // 没指定口令：沿用 Go 版的「默认口令」策略，标记为弱口令，
            // 非内网登录会被拒绝并提示改密。
            "admin".to_string()
        } else {
            self.cfg.admin_pass.clone()
        };
        let (hash, enc, weak) = password::set_password_fields(&pass);
        let u = User {
            name: name.to_string(),
            salt: String::new(),
            hash,
            enc,
            weak_password: weak,
            admin: true,
            created_at: existing.map(|e| e.created_at).unwrap_or(crate::util::now_unix()),
        };
        self.db.put_user(u);
        if self.cfg.reset_admin {
            // 重置口令后旧会话一律失效。
            let mut g = self.db.write();
            g.data.tokens.clear();
        }
        self.db.save();

        // 明文在手：顺手登记飞牛兼容层要的 sha256 摘要（否则 App 首次登录没法校验）。
        crate::compat::fnos::remember_credential(self.data_dir(), name, &pass);
        tracing::info!(admin = name, "管理员账号已就绪");
        Ok(())
    }

    // ── 认证 ───────────────────────────────────────────────────────────────

    /// 完整认证：来源校验 + token 解析 + 用户存在性。
    pub fn auth(
        &self,
        headers: &HeaderMap,
        method: &Method,
        q: &HashMap<String, String>,
    ) -> Result<Ctx, ApiError> {
        auth::guard(headers, method)?;
        let token = auth::token_from(headers, q);
        if token.is_empty() {
            return Err(auth::unauthorized());
        }
        let user = self.token_user(&token).ok_or_else(|| auth::unauthorized())?;
        Ok(Ctx {
            admin: user.admin,
            user: user.name,
            token,
        })
    }

    /// 只校验 token（音频流、封面这类非 JSON 接口用）。
    pub fn token_user(&self, token: &str) -> Option<User> {
        let name = {
            let g = self.db.read();
            match g.data.tokens.get(token) {
                Some(t) => {
                    if t.expires_at > 0 && t.expires_at <= crate::util::now_unix() {
                        return None;
                    }
                    t.user.clone()
                }
                None => return None,
            }
        };
        self.db.user(&name)
    }

    pub fn require_admin(&self, ctx: &Ctx) -> Result<(), ApiError> {
        if ctx.admin {
            Ok(())
        } else {
            Err(ApiError::forbidden("需要管理员权限"))
        }
    }

    pub fn put_token(&self, token: &str, user: &str, expires_at: i64) {
        let mut g = self.db.write();
        g.data.tokens.insert(
            token.to_string(),
            Token {
                user: user.to_string(),
                expires_at,
            },
        );
        drop(g);
        self.db.save();
    }

    pub fn delete_token(&self, token: &str) {
        let mut g = self.db.write();
        g.data.tokens.remove(token);
        drop(g);
        self.db.save();
    }

    /// 删掉某用户的全部 token，但保留 `keep`。
    pub fn delete_tokens_of(&self, user: &str, keep: &str) {
        let mut g = self.db.write();
        let victims: Vec<String> = g
            .data
            .tokens
            .iter()
            .filter(|(k, v)| v.user == user && k.as_str() != keep)
            .map(|(k, _)| k.clone())
            .collect();
        for k in victims {
            g.data.tokens.remove(&k);
        }
        drop(g);
        self.db.save();
    }

    pub fn clear_tokens_for(&self, user: &str) {
        let mut g = self.db.write();
        let victims: Vec<String> = g
            .data
            .tokens
            .iter()
            .filter(|(_, v)| v.user == user)
            .map(|(k, _)| k.clone())
            .collect();
        for k in victims {
            g.data.tokens.remove(&k);
        }
        drop(g);
        self.db.save();
    }

    // ── 设置与全局开关 ─────────────────────────────────────────────────────

    pub fn settings(&self) -> Settings {
        self.db.settings()
    }

    pub fn set_weak_admin(&self, weak: bool) {
        self.weak_admin.store(weak, Ordering::Relaxed);
    }

    /// 管理员口令是否仍是默认/弱口令（非内网登录要拦）。
    pub fn weak_admin_password(&self) -> bool {
        if self.weak_admin.load(Ordering::Relaxed) {
            return true;
        }
        for u in self.db.users() {
            if !u.admin {
                continue;
            }
            if u.weak_password {
                return true;
            }
            if !u.enc.trim().is_empty() {
                if let Some(plain) = tingyu_core::infra::secret::open_secret(&u.enc) {
                    if password::is_weak_password(&plain) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn request_restart(&self) {
        self.restart.store(true, Ordering::Relaxed);
    }

    pub fn restart_requested(&self) -> bool {
        self.restart.load(Ordering::Relaxed)
    }

    pub fn covers_dir(&self) -> std::path::PathBuf {
        self.cfg.covers_dir()
    }

    pub fn data_dir(&self) -> &Path {
        &self.cfg.data_dir
    }
}

/// 找 ffmpeg：环境变量 → PATH 上的 `ffmpeg` → 常见安装位置。
fn detect_ffmpeg() -> String {
    if let Ok(v) = std::env::var("SY_FFMPEG") {
        if !v.trim().is_empty() {
            return v;
        }
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(exe);
            if p.is_file() {
                return p.to_string_lossy().to_string();
            }
        }
    }
    for cand in ["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/opt/bin/ffmpeg"] {
        if Path::new(cand).is_file() {
            return cand.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_cfg(tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("tingyu-state-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = Config::default();
        cfg.data_dir = dir;
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        cfg
    }

    /// 回归：`ensure_admin` 曾把 `set_password_fields` 的 `(hash, enc, weak)`
    /// 当 `(salt, hash, weak)` 解构，结果是 `salt` 塞了整条 pbkdf2 串、
    /// `hash` 塞了可逆副本、`enc` 留空 —— 所有登录路径都会失败，而当时的
    /// 测试只检查「用户存在」所以测不出来。这里锁死三个槽位的形状。
    #[test]
    fn ensure_admin_writes_password_fields_into_right_slots() {
        let cfg = tmp_cfg("cred");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).expect("boot 应成功");
        let u = st.db.user("admin").expect("admin 账号应已创建");

        assert!(
            u.salt.is_empty(),
            "salt 必须为空（新格式不再列存 salt），实际: {:?}",
            u.salt
        );
        assert!(
            u.hash.starts_with("pbkdf2$"),
            "hash 必须是 pbkdf2 摘要，实际: {:?}",
            u.hash
        );
        assert!(!u.enc.is_empty(), "enc 必须保存可逆副本，实际为空");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
