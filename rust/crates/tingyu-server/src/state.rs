//! 进程级共享状态。
//!
//! 只放「一次启动内不变或需要跨请求共享」的东西：配置、库、各领域服务、
//! 限速器、以及几个全局开关。所有 handler 通过 `State<Arc<AppState>>` 拿到它。

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use axum::http::{HeaderMap, Method};
use tingyu_core::infra::password;
use tingyu_core::media::cover::CoverStore;
use tingyu_core::scan::Scanner;
use tingyu_core::{Db, Settings, Token, User};
use tingyu_core::model::Download;
use tingyu_core::online::downloads::{Queue, QueueConfig};
use tingyu_core::online::{default_verify, HttpDownloader, TaskState};

use crate::auth::{self, Ctx};
use crate::config::Config;
use crate::domain::collections::Collections;
use crate::domain::download_pending::PendingDownloads;
use crate::domain::library::Library;
use crate::domain::ops::Ops;
use crate::domain::online::Online;
use crate::domain::playback::{Playback, PlaybackConfig};
use crate::domain::sharing::{Backup, Downloads, ShareStore, Trash, Uploader};
use crate::envelope::ApiError;
use crate::guard::LoginGuard;
use std::collections::HashMap;

/// 飞牛网关 Unix Socket 的内部标记头。只有 `serve_gateway_unix` 会注入这个头，
/// 每次启动随机生成，防止同机的 TCP 客户端伪造 `X-Trim-*` 网关头冒充管理员。
pub const GATEWAY_MARKER_HEADER: &str = "x-tingyu-gateway-marker";

/// 本次进程的网关内部标记（32 字节随机数的十六进制）。
pub fn gateway_marker() -> &'static str {
    static MARKER: OnceLock<String> = OnceLock::new();
    MARKER.get_or_init(|| {
        use std::io::Read;
        let mut buf = [0u8; 32];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut buf);
        }
        buf.iter().map(|b| format!("{b:02x}")).collect()
    })
}

pub struct AppState {
    pub cfg: Config,
    /// 反代信任策略（`SY_TRUST_PROXY` / `SY_TRUSTED_CIDRS`）。
    /// 默认「不信任何转发头」；只有显式开启且对端在可信网段时才采信 `X-Forwarded-For`。
    pub proxy: crate::auth::ProxyTrust,
    pub db: Arc<Db>,
    pub scanner: Arc<Scanner>,
    pub lib: Library,
    pub coll: Collections,
    pub play: Playback,
    pub ops: Ops,
    pub uploads: Uploader,
    pub shares: Arc<ShareStore>,
    /// 封面目录的**进程内唯一**索引。`/api/cover`、FNOS `static/cover`、
    /// Subsonic `getCoverArt` 全部走它，不再每次请求各自扫目录。
    /// `RwLock` 只为「清理缓存/换目录后整体替换实例」这一件事。
    pub covers: Arc<RwLock<Arc<CoverStore>>>,
    pub trash: Trash,
    pub backup: Backup,
    pub downloads: Downloads,
    /// 进程内下载队列：`/api/downloads` 的 tasks、`DELETE /api/downloads/task/:id`
    /// 都直接读它。Go 版这批任务表在 sidecar 进程里，Rust 收敛到同一进程。
    pub dl_queue: Arc<Queue>,
    /// 「等待下载」列表：批量下载先入这里，由后台 worker 解析直链后再进 `dl_queue`。
    pub pending_dl: Arc<PendingDownloads>,
    /// 真实的在线体系（搜索/取链/下载队列都在里面）。`None` = 初始化失败，
    /// 对外表现仍是「在线音源未配置」，但曲库、播放、管理功能不受影响。
    pub core_online: Option<Arc<tingyu_core::online::Online>>,
    pub online: Online,
    pub logins: LoginGuard,
    weak_admin: AtomicBool,
    /// 初次运行引导是否尚未完成（全新安装且未写 `setup.json` 标记）。
    setup_pending: AtomicBool,
    restart: AtomicBool,
    /// 飞牛（fnOS）兼容层当前是否生效：`cfg.fnos_compat && settings.fnos_compat`。
    /// 进程配置 `-no-compat` / `SY_FNOS_COMPAT=0` 优先级最高，设置页只能在其为真时开关。
    fnos_compat: AtomicBool,
    pub started_at: i64,
}

impl AppState {
    pub async fn boot(cfg: Config) -> io::Result<Self> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let db = Arc::new(Db::open(&cfg.data_dir)?);
        // 库里原本没有任何用户 = 全新安装。要在 `ensure_admin` 补建管理员之前判断，
        // 否则看 `db.users().is_empty()` 永远为假。
        let fresh_install = db.users().is_empty();
        // 封面库建一次就一直在：目录是唯一真源，索引由 `put()` 增量维护；
        // 外部删了文件（清理缓存）之后用 `reload_covers()` 重扫。
        // 放在 scanner 之前建，好让扫描器拿到同一个句柄做内嵌封面入库。
        let covers: Arc<RwLock<Arc<CoverStore>>> = Arc::new(RwLock::new(Arc::new(
            CoverStore::open(cfg.covers_dir()).map_err(|e| {
                io::Error::new(e.kind(), format!("封面目录不可用：{e}"))
            })?,
        )));
        // 扫描器带内嵌封面入库钩子：本地文件里嵌着的封面在扫描时落进封面库并挂 cover_key，
        // 库列表 / 正在播放 / 现在播放页才能显示本地曲目的封面。
        let scanner = {
            let cov = covers.clone();
            Arc::new(
                Scanner::new(db.clone(), cfg.lyrics_dir()).with_cover_sink(Arc::new(
                    move |path: &Path| -> Option<String> {
                        let bytes = tingyu_core::meta::extract_cover(path)?;
                        let store = cov.read().unwrap_or_else(|e| e.into_inner()).clone();
                        store.put(&bytes)
                    },
                )),
            )
        };

        let playback_cfg = PlaybackConfig {
            ffmpeg: detect_ffmpeg(),
            transcode_max: std::env::var("SY_TRANSCODE_MAX")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(3),
            lyrics_dir: cfg.lyrics_dir(),
            transcode_cache_dir: cfg.data_dir.join("transcode-cache"),
            transcode_cache_max_bytes: std::env::var("SY_TRANSCODE_CACHE_MB")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
                .map(|mb| mb.saturating_mul(1024 * 1024))
                .unwrap_or(512 * 1024 * 1024),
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
        let pending_dl = Arc::new(PendingDownloads::new());
        // 启动即按设置生效：`downloadConcurrency` / `downloadRateKbps` 是用户在
        // 网页里改过的值，不能因为硬编码的 3 并发就把它当没设过。
        {
            let s = db.settings();
            dl_queue.set_concurrency(s.download_concurrency.clamp(1, 8) as usize);
            dl_queue.set_rate_kbps(s.download_rate_kbps.max(0) as u32);
        }
        // 在线门面：能力来自 `tingyu_core`，成功就用它的后端，失败就保持
        // 「未配置」但路由照样在（客户端按接口在不在判断服务端版本）。
        let mut online = Online::new(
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
        );
        // `covers` 已在前面建好：`ScrapeDeps` 与扫描器共用同一份句柄。
        if let Some(core) = core_online.clone() {
            // 刮削要真写库、真落封面/歌词。目录必须与 scanner（`Scanner::new(..,
            // cfg.lyrics_dir())`）、播放端、封面读路径用的是同一套 `Config` 取值，
            // 否则刮削写下的文件播放端读不到；库用 boot 里已建的同一个 `Arc<Db>`，
            // 不新开连接。
            //
            // 封面库也必须传**同一份**句柄（下面 `Self` 的那个 `covers`）：刮削/回填
            // 写图走它，`/api/cover` 读索引也走它，各自 `CoverStore::open` 会让写出的
            // 封面只活在临时实例的索引里 → 新 key 立刻 404。
            let deps = crate::domain::core_backend::ScrapeDeps::new(
                db.clone(),
                covers.clone(),
                cfg.lyrics_dir(),
            );
            online.install(std::sync::Arc::new(
                crate::domain::core_backend::CoreBackend::new(core).with_deps(deps),
            ));
        }
        // 反代信任：Go 的做法是「配置无效就退化成不采信」（`main.go:279-287`），
        // 这里同样——绝不在解析失败时半信半疑地放行一部分网段。
        let proxy = match crate::auth::ProxyTrust::from_config(cfg.trust_proxy, &cfg.trusted_cidrs) {
            Ok(p) => {
                if p.enabled() {
                    tracing::info!(
                        "[boot] 采信反代转发头（SY_TRUST_PROXY=1），可信网段：{}",
                        p.cidrs().join(", ")
                    );
                }
                p
            }
            Err(e) => {
                tracing::warn!("[boot] 反代信任配置无效：{e}（忽略 X-Forwarded-* 头）");
                crate::auth::ProxyTrust::disabled()
            }
        };
        let fnos_compat = cfg.fnos_compat && db.settings().fnos_compat;
        // 飞牛兼容层上报的版本号可在网页设置里改；启动时先把设置写进运行时覆盖值。
        crate::compat::fnos::sys::apply_settings(&db.settings());
        let st = Self {
            proxy,
            lib: Library::new(db.clone()),
            coll: Collections::new(db.clone()),
            play: Playback::new(db.clone(), playback_cfg),
            ops: Ops::new(db.clone(), scanner.clone(), &cfg.data_dir),
            uploads: Uploader::new(db.clone(), cfg.uploads_dir()),
            shares,
            covers,
            trash: Trash::new(cfg.trash_dir()),
            backup: Backup::new(cfg.data_dir.join("backups")),
            downloads: Downloads::new(db.clone()),
            dl_queue: dl_queue.clone(),
            pending_dl: pending_dl.clone(),
            core_online: core_online.clone(),
            online,
            logins: LoginGuard::new(),
            weak_admin: AtomicBool::new(false),
            setup_pending: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            fnos_compat: AtomicBool::new(fnos_compat),
            started_at: crate::util::now_unix(),
            scanner,
            db,
            cfg,
        };
        // 等待下载列表的后台解析 worker：批量端点入列后立即返回，worker 逐首取链、
        // 入下载队列。没有在线能力时无需启动（批量端点本身也会返回未配置）。
        if let (Some(core), Ok(handle)) =
            (st.core_online.clone(), tokio::runtime::Handle::try_current())
        {
            let dir = st.cfg.data_dir.join("downloads");
            for _ in 0..crate::domain::download_pending::WORKER_COUNT {
                handle.spawn(crate::domain::download_pending::run_worker(
                    core.clone(),
                    st.dl_queue.clone(),
                    st.pending_dl.clone(),
                    dir.clone(),
                ));
            }
        }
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
        // 下载落盘目录也纳入曲库根：下载完成的文件不用手工去「设置 → 添加目录」，
        // 下一次扫描（下载完成会自动触发）就进曲库，专辑 / 艺术家 / 搜索都能看到。
        // 放在 `if seeded` 之前：`add_root` 自己会保存并起一次扫描。
        {
            let dl_dir = st.cfg.data_dir.join("downloads");
            let _ = std::fs::create_dir_all(&dl_dir);
            let raw = dl_dir.to_string_lossy().to_string();
            if dl_dir.is_dir() && !st.db.roots().iter().any(|r| crate::util::within(&raw, r)) {
                match st.ops.add_root(&raw) {
                    Ok(res) if res.added => {
                        tracing::info!("[boot] 下载目录已纳入曲库根：{}", res.path)
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("[boot] 下载目录未能纳入曲库根：{e}"),
                }
            }
        }        // 老版本下载的本地曲目没有补过在线封面：启动时按「标题 + 歌手」匹配在线曲目一次性补回。
        let filled = crate::domain::core_backend::backfill_local_online_covers(st.db.as_ref());
        if filled > 0 {
            tracing::info!("[boot] 已为 {filled} 首已下载曲目补上在线封面");
        }
        // 老下载记录没有存封面地址：按在线虚拟曲目 / 已入库本地曲目一次性补回并落盘。
        // 列表读取时还有一层即时解析兜底（见 `domain::download_sidecars`）。
        let backfilled = crate::domain::download_sidecars::backfill_download_covers(st.db.as_ref());
        if backfilled > 0 {
            tracing::info!("[boot] 已为 {backfilled} 条下载记录补上封面地址");
        }
        // 老版本下载的歌曲只有音频本体：启动后后台按在线来源补回同名歌词与封面并挂进
        // 曲库（上限 120 首、串行，失败跳过）。带网络请求，不能压着 boot 阻塞首屏。
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let db = st.db.clone();
            let covers = st.covers.clone();
            let online = st.online.clone();
            handle.spawn(async move {
                let n = crate::domain::download_sidecars::backfill_download_sidecars(
                    &online,
                    &covers,
                    db.as_ref(),
                    120,
                )
                .await;
                if n > 0 {
                    tracing::info!("[boot] 已为 {n} 首已下载歌曲补全歌词/封面");
                }
            });
        }
        // 老库里在线虚拟曲目按 MP3 128kbps 登记，飞牛 App 会显示成低音质；
        // 启动时统一升级成 FLAC 无损口径（与在线层实际取流一致），幂等。
        // 已经按真实取链回填过音质元数据的曲目（id 记在 `<data>/quality-probed.json`）不动。
        let probed = crate::domain::core_backend::load_probed_quality_ids(&st.cfg.data_dir);
        let upgraded = crate::domain::core_backend::upgrade_virtual_track_quality(
            st.db.as_ref(),
            &probed,
        );
        if upgraded > 0 {
            tracing::info!("[boot] 已把 {upgraded} 首在线虚拟曲目升级为无损音质元数据");
        }
        if seeded {
            st.db.save();
            st.ops.start_scan(false);
        }
        st.ensure_admin()?;
        // 初次运行引导：全新安装 → 待引导（前端展示设置向导）；老库升级直接补写标记不打扰。
        {
            let marker = st.cfg.data_dir.join("setup.json");
            if marker.is_file() {
                st.setup_pending.store(false, Ordering::Relaxed);
            } else if fresh_install {
                st.setup_pending.store(true, Ordering::Relaxed);
                tracing::info!("[boot] 首次运行：等待引导页完成管理员设置");
            } else {
                let admin = st.cfg.admin_name.trim();
                let admin = if admin.is_empty() { "admin" } else { admin };
                if let Err(e) = write_setup_marker(&marker, admin) {
                    tracing::warn!("[boot] 写入初始化标记失败：{e}");
                }
            }
        }
        // `SY_SCAN_INTERVAL` / `-scan-interval`：Go 用它播种设置里的 scanInterval
        // （`main.go:307-310`），之后以库里为准、设置页可改。这里同样只生效一次。
        if let Some(seed) = st.cfg.scan_interval_seed.clone() {
            let mut body = serde_json::Map::new();
            body.insert("scanInterval".to_string(), serde_json::Value::String(seed.clone()));
            match st.ops.update_settings(&body) {
                Ok(s) if s.scan_interval == seed => {
                    tracing::info!("[boot] 扫描间隔按环境变量置为 {seed}（之后以设置页为准）")
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("[boot] 写入扫描间隔 {seed} 失败：{e}（沿用原设置）"),
            }
        }
        // 老数据里「下载过但没记 source/id」的曲目：补建 在线→本地 映射，
        // 否则每次播放都要先取链（2~3 秒）才回落到本地文件（Go `main.go:237`）。
        // 大库这一步是 O(曲目数)，不能压在 boot 里阻塞首屏 —— 丢给阻塞线程池。
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let db = st.db.clone();
            handle.spawn_blocking(move || {
                let n = db.backfill_online_refs();
                if n > 0 {
                    tracing::info!(
                        "[boot] 已补建 {n} 条「在线曲目 → 本地文件」映射（播放直接走本地）"
                    );
                }
            });
        }
        // 队列走到终态就落一条下载记录，`/api/downloads` 的历史因此和 Go 版一致：
        // 任务表（实时）与记录表（持久）各管各的，前端两个都读。
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let q = dl_queue;
            let dl = st.downloads.clone();
            let db = st.db.clone();
            let ops = st.ops.clone();
            let covers = st.covers.clone();
            let online = st.online.clone();
            handle.spawn(async move {
                let mut rx = q.subscribe();
                loop {
                    let ev = match rx.recv().await {
                        Ok(ev) => ev,
                        // 下载很密时广播可能被覆盖：跳过漏掉的，订阅不能因此断掉。
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if !ev.state.is_terminal() {
                        continue;
                    }
                    // DownloadEvent 只带进度，曲目信息要回查快照（终态快照仍在表里）。
                    let Some(t) = q.task(&ev.id) else { continue };
                    let done = ev.state == TaskState::Done;
                    // 下载记录的 `id` 是在线曲目 id：封面按「在线→本地映射 → 落地路径
                    // → 同源在线虚拟曲目」解析一份存进记录，列表直接可用。
                    let cover = if done {
                        crate::domain::download_sidecars::resolve_download_cover(
                            db.as_ref(),
                            &t.source,
                            &t.track_id,
                            &ev.path,
                        )
                    } else {
                        String::new()
                    };
                    let rec = Download {
                        id: t.track_id.clone(),
                        user: t.user.clone(),
                        name: t.name.clone(),
                        singer: t.singer.clone(),
                        album: t.album.clone(),
                        source: t.source.clone(),
                        path: ev.path.clone(),
                        bytes: ev.bytes_done as i64,
                        at: crate::util::now_unix(),
                        ok: done,
                        error: ev.error.clone(),
                        cover,
                    };
                    dl.record(rec.clone());
                    if !done {
                        // 歌单导入作业的失败回填（`Pending.token` = 队列 task id）。
                        crate::domain::core_backend::backfill_after_download(
                            db.as_ref(),
                            &ev.id,
                            &ev.path,
                            false,
                            &ev.error,
                        )
                        .await;
                        continue;
                    }
                    // 成功的收尾（补歌词/封面 sidecar → 记映射 → 扫库 → 回填元数据）会打
                    // 网络，放独立任务跑：不阻塞后面终态事件落记录。
                    let db = db.clone();
                    let ops = ops.clone();
                    let covers = covers.clone();
                    let online = online.clone();
                    let dl = dl.clone();
                    let task_id = ev.id.clone();
                    let path = ev.path.clone();
                    let err = ev.error.clone();
                    let source = t.source.clone();
                    let track_id = t.track_id.clone();
                    let title = t.name.clone();
                    let artist = t.singer.clone();
                    tokio::spawn(async move {
                        // 1) 音频旁补同名 `.lrc` 与 `cover.<ext>`（已有歌词/封面不覆盖），
                        //    封面字节同时入库拿 cover_key。失败只是结果为空，不影响下载成功。
                        let side = crate::domain::download_sidecars::save_download_sidecars(
                            &online, &covers, &source, &track_id, &path, &title, &artist,
                        )
                        .await;
                        // 2) 下载成功就把「在线曲目 → 落地文件」记下来（Go `online.go:3718`）：
                        //    在线歌单里的虚拟曲目播放时据此改放本地，省掉一次取链。
                        // 3) Go 版下载收尾也会 `sc.Start()`：不扫库的话本地文件没有
                        //    Track，映射指向的 path 查不到曲目，等于白记。放在 sidecar 之后，
                        //    扫库时同目录的 `.lrc` 才会被扫描器挂上 `lyric_path`。
                        if !path.trim().is_empty() {
                            db.set_online_ref(&source, &track_id, &path);
                            ops.start_scan(false);
                        }
                        // 4) 歌单导入作业的回填（`Pending.token` = 队列 task id）：
                        //    成功就把 `local_track_id` 升级成扫到的真实曲目，最多等 ~6s。
                        crate::domain::core_backend::backfill_after_download(
                            db.as_ref(),
                            &task_id,
                            &path,
                            true,
                            &err,
                        )
                        .await;
                        // 5) 扫库把落地文件收进曲库后，把在线曲目的封面补到这条本地曲目上，
                        //    下载的 flac 没嵌封面也能在专辑页显示封面。
                        crate::domain::core_backend::attach_online_cover_after_download(
                            db.as_ref(),
                            &source,
                            &track_id,
                            &path,
                        );
                        // 6) sidecar 拿到的封面 key / 歌词路径挂到本地曲目上（只填空缺）。
                        if crate::domain::download_sidecars::apply_sidecars_to_track(
                            db.as_ref(),
                            &path,
                            &side,
                        ) {
                            db.save();
                        }
                        // 7) 按文件实际内容回填时长/码率/采样率/格式与内嵌封面：
                        //    扫库可能先于补标签完成，或老版本按错扩展名解析成了 0。
                        let store = covers.read().unwrap_or_else(|e| e.into_inner()).clone();
                        crate::domain::core_backend::refresh_local_track_meta(
                            db.as_ref(),
                            store.as_ref(),
                            &path,
                        );
                        // 8) 记录里的封面升级：sidecar 封面优先（本地封面库，稳），
                        //    没有就看扫库后本地曲目挂上的 cover_key / 在线封面。
                        let mut rec = rec;
                        let upgraded = if !side.cover_key.is_empty() {
                            format!("/api/cover/{}", side.cover_key)
                        } else {
                            crate::domain::download_sidecars::resolve_download_cover(
                                db.as_ref(),
                                &rec.source,
                                &rec.id,
                                &rec.path,
                            )
                        };
                        if !upgraded.is_empty() && upgraded != rec.cover {
                            rec.cover = upgraded;
                            dl.record(rec);
                        }
                    });
                }
            });
        }
        tracing::debug!("[boot] 在线引擎为进程内嵌模式，随服务常驻，无需单独启动宿主");
        Ok(st)
    }

    /// 首次启动或 `-reset-admin` 时准备管理员账号。
    fn ensure_admin(&self) -> io::Result<()> {
        let name = self.cfg.admin_name.trim();
        let name = if name.is_empty() { "admin" } else { name };
        let existing = self.db.user(name);
        let must_set = self.cfg.reset_admin || existing.is_none();
        if !must_set {
            // 已经存在管理员时，`SY_ADMIN_PASS` 是**不生效**的（口令以库里的哈希为准）。
            // 这件事必须说出来：2026-12-15 上线首日，运维改了 .env 里的口令重启，
            // 结果一直 401，日志里没有任何线索，只能去读源码才发现「只在首次创建时生效」。
            if !self.cfg.admin_pass.trim().is_empty() && !self.cfg.reset_admin {
                tracing::warn!(
                    admin = name,
                    "SY_ADMIN_PASS 已设置但管理员已存在，本次**不会**改口令；\
                     要按 .env 重置口令请加 `-reset-admin` 启动一次（会同时让所有旧会话失效）"
                );
            }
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
            perms: Vec::new(),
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
        if let Some((uid, _display, admin)) = self.gateway_identity(headers) {
            return Ok(self.gateway_ctx(&uid, admin));
        }
        let token = auth::token_from(headers, q);
        if token.is_empty() {
            return Err(auth::unauthorized());
        }
        let user = self.token_user(&token).ok_or_else(|| auth::unauthorized())?;
        Ok(Ctx {
            admin: user.admin,
            perms: user.perms.clone(),
            user: user.name,
            token,
        })
    }

    /// 仅在飞牛统一网关 Socket 模式下采信网关注入的身份头。
    /// TCP 模式即使客户端伪造 `X-Trim-*` 也一律忽略。
    pub fn gateway_identity(&self, headers: &HeaderMap) -> Option<(String, String, bool)> {
        if self.cfg.gateway_socket.is_none() {
            return None;
        }
        // 只有经 Unix Socket 转发、且带有本次进程随机标记的请求才采信网关头；
        // 即使同时监听 TCP，普通客户端也无法伪造 X-Trim-* 提权。
        if headers
            .get(GATEWAY_MARKER_HEADER)
            .and_then(|v| v.to_str().ok())
            != Some(gateway_marker())
        {
            return None;
        }
        let raw_uid = headers.get("x-trim-userid")?.to_str().ok()?.trim();
        let uid: String = raw_uid
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .take(64)
            .collect();
        if uid.is_empty() {
            return None;
        }
        fn percent_decode_text(raw: &[u8]) -> String {
            let mut out = Vec::with_capacity(raw.len());
            let mut i = 0;
            while i < raw.len() {
                if raw[i] == b'%' && i + 2 < raw.len() {
                    let hex = |b: u8| -> Option<u8> {
                        match b {
                            b'0'..=b'9' => Some(b - b'0'),
                            b'a'..=b'f' => Some(b - b'a' + 10),
                            b'A'..=b'F' => Some(b - b'A' + 10),
                            _ => None,
                        }
                    };
                    if let (Some(h), Some(l)) = (hex(raw[i + 1]), hex(raw[i + 2])) {
                        out.push((h << 4) | l);
                        i += 3;
                        continue;
                    }
                }
                out.push(raw[i]);
                i += 1;
            }
            String::from_utf8_lossy(&out).into_owned()
        }
        let display = headers
            .get("x-trim-username")
            .map(|v| percent_decode_text(v.as_bytes()))
            .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(64).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("飞牛用户 {uid}"));
        let admin = headers
            .get("x-trim-isadmin")
            .and_then(|v| v.to_str().ok())
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
            .unwrap_or(false);
        Some((uid, display, admin))
    }

    /// 把飞牛 UID 映射为听屿内部用户 `fnos:<uid>`；首次访问自动建号，
    /// 管理员标记每次跟随网关头同步。歌单/收藏/历史按该稳定内部名归属。
    pub(crate) fn gateway_ctx(&self, uid: &str, admin: bool) -> Ctx {
        let internal = format!("fnos:{uid}");
        let existing = self.db.user(&internal);
        let is_new = existing.is_none();
        let mut user = existing.clone().unwrap_or_else(|| User {
            name: internal.clone(),
            salt: String::new(),
            hash: String::new(),
            enc: String::new(),
            weak_password: false,
            admin,
            perms: Vec::new(),
            created_at: crate::util::now_unix(),
        });
        if is_new || user.admin != admin || user.weak_password {
            user.admin = admin;
            user.weak_password = false;
            self.db.put_user(user.clone());
        }
        Ctx {
            user: internal,
            token: String::new(),
            admin,
            perms: user.perms,
        }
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

    /// 飞牛（fnOS）兼容层当前是否生效（设置页可热切换，进程配置可强制关闭）。
    pub fn fnos_compat(&self) -> bool {
        self.fnos_compat.load(Ordering::Relaxed)
    }

    /// 设置写入后把「飞牛兼容模式」立即作用到活着的进程。
    /// 进程启动时用 `-no-compat` / `SY_FNOS_COMPAT=0` 关掉的情况下保持关闭。
    pub fn apply_settings(&self, s: &Settings) {
        self.fnos_compat
            .store(self.cfg.fnos_compat && s.fnos_compat, Ordering::Relaxed);
        crate::compat::fnos::sys::apply_settings(s);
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

    /// 封面索引（进程内唯一实例）。写侧 `put()` 之后读侧立刻可见，因为
    /// 两边拿的是同一个 `Arc<CoverStore>`。
    pub fn covers(&self) -> Arc<CoverStore> {
        self.covers.read().unwrap().clone()
    }

    /// 重扫封面目录（「清理缓存」删完文件之后必须调，否则索引里留着死路径）。
    pub fn reload_covers(&self) {
        self.reload_covers_at(&self.cfg.covers_dir());
    }

    /// 换目录 + 重建索引，语义上是「整体替换实例」。
    ///
    /// Rust 侧 `covers_dir` 由 `data_dir` 派生、`data_dir` 启动即定，运行时没有
    /// 「改配置换封面目录」这条路（改 data_dir 要重启）；这个入口留给
    /// 「清理/迁移后重建」与测试，行为与换目录一致：旧实例被丢弃。
    pub fn reload_covers_at(&self, dir: &Path) {
        match CoverStore::open(dir) {
            Ok(s) => *self.covers.write().unwrap() = Arc::new(s),
            Err(err) => {
                tracing::warn!(%err, dir = %dir.display(), "封面目录不可用，沿用旧索引")
            }
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.cfg.data_dir
    }

    /// 初次运行引导是否待完成。
    pub fn setup_pending(&self) -> bool {
        self.setup_pending.load(Ordering::Relaxed)
    }

    /// 引导完成：写 `setup.json` 标记并关闭待引导状态。
    pub fn finish_setup(&self, admin: &str) -> io::Result<()> {
        write_setup_marker(&self.cfg.data_dir.join("setup.json"), admin)?;
        self.setup_pending.store(false, Ordering::Relaxed);
        Ok(())
    }
}

/// 写初始化标记 `setup.json`（先写临时文件再改名，避免半截文件）。
fn write_setup_marker(path: &Path, admin: &str) -> io::Result<()> {
    let body = serde_json::json!({
        "done": true,
        "admin": admin,
        "doneAt": crate::util::now_unix(),
    })
    .to_string();
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

/// 找 ffmpeg：环境变量 → PATH 上的 `ffmpeg` → 常见安装位置。
fn detect_ffmpeg() -> String {
    if let Ok(v) = std::env::var("SY_FFMPEG") {
        if !v.trim().is_empty() {
            return v;
        }
    }
    let exe = "ffmpeg";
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
    #[tokio::test]
    async fn ensure_admin_writes_password_fields_into_right_slots() {
        let cfg = tmp_cfg("cred");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");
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

    /// 回归：`AppState::boot` 必须把 [`crate::domain::core_backend::ScrapeDeps`]
    /// 注入 `CoreBackend`。没注入时 `POST /api/scrape` 恒 400「刮削需要曲库句柄」
    /// （`SCRAPE_NO_DEPS`），整条刮削链路是死的。
    ///
    /// 断言方式是「补齐依赖之后错误文案变了」：`scrape_run` 的执行顺序是
    /// `scrape_parse` → 取 deps → `scrape_one`，所以
    /// * 空 ids 报到的是 parse 的「没有选中曲目」（跟依赖无关）；
    /// * 非空 ids 若缺 deps，会在进 `scrape_one` 之前就 `Err(SCRAPE_NO_DEPS)`；
    ///   这里拿到 `Ok` 回执（空库里曲目不存在 → items 里带错误）就证明 deps 在位。
    #[tokio::test]
    async fn boot_injects_scrape_deps() {
        let cfg = tmp_cfg("scrape-deps");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");

        let status = st.online.status();
        assert_eq!(
            status["backend"],
            serde_json::json!("tingyu-core"),
            "boot 之后在线后端必须是 tingyu-core，不能还是 Unconfigured"
        );
        assert_eq!(status["configured"], serde_json::json!(true));

        let err = st
            .online
            .scrape(&serde_json::json!({
                "ids": [],
                "fields": ["cover"],
                "dryRun": true,
            }))
            .await
            .expect_err("空 ids 应被参数校验拦下");
        assert_eq!(err, "没有选中曲目", "错误应来自 parse，而不是缺依赖");

        let out = st
            .online
            .scrape(&serde_json::json!({
                "ids": ["no-such-track"],
                "fields": ["cover"],
                "dryRun": true,
            }))
            .await
            .expect("deps 注入后不能再报 SCRAPE_NO_DEPS");
        assert_eq!(out["total"], serde_json::json!(1));
        assert_eq!(out["changed"], serde_json::json!(0));
        assert!(
            !out.to_string().contains("刮削需要曲库句柄"),
            "回执里不该出现缺依赖文案：{out}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 一张合法的最小 PNG（`sniff_ext` 只认前 8 字节魔数，`put` 还要求 ≥128 字节）。
    fn png_bytes(fill: u8) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.resize(200, fill);
        v
    }

    /// 回归：封面索引必须是**进程内唯一实例**。
    ///
    /// t39 之前每个请求各自 `CoverStore::open()`（= 扫一遍封面目录），
    /// FNOS `static/cover` 一次请求就是一次全目录扫描。这里锁死「取出来的是同一份」，
    /// 谁再把它改成 `open()` 都会红。
    #[tokio::test]
    async fn covers_instance_is_shared_across_calls() {
        let cfg = tmp_cfg("covers-shared");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");

        let a = st.covers();
        let b = st.covers();
        assert!(Arc::ptr_eq(&a, &b), "两次 covers() 必须返回同一个实例");
        assert!(std::ptr::eq(a.dir(), b.dir()), "实例的目录也应一致");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：`put()` 写完立刻能在**同一个实例**上读到。
    ///
    /// 旧实现（各请求自己 `open`）能过，是因为每次 open 都重扫目录把新文件捡进来；
    /// 改成共享实例后，这条就变成对「put 必须增量更新索引」的硬约束。
    #[tokio::test]
    async fn cover_put_is_immediately_readable_on_shared_instance() {
        let cfg = tmp_cfg("covers-put-read");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");
        let png = png_bytes(0x11);

        let key = st.covers().put(&png).expect("put 应成功");
        assert_eq!(
            st.covers().read(&key),
            Some(png.clone()),
            "共享实例上刚写的图必须能读到（磁盘名带后缀，key 不带）"
        );
        // 带后缀的老链接也要能命中同一个文件。
        assert_eq!(st.covers().read(&format!("{key}.png")), Some(png));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 热替换：换目录后旧索引必须整体丢弃，只认新目录里的内容。
    #[tokio::test]
    async fn reload_covers_at_swaps_the_whole_index() {
        let cfg = tmp_cfg("covers-reload");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");

        let old_png = png_bytes(0x22);
        let old_key = st.covers().put(&old_png).expect("put 应成功");

        let other = std::env::temp_dir().join(format!(
            "tingyu-state-covers-reload-other-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(&other).expect("建新封面目录");
        let new_png = png_bytes(0x33);
        let new_key = tingyu_core::media::cover::cover_key(&new_png);
        assert_ne!(old_key, new_key, "两份不同字节的图应有不同 key");
        // 磁盘上按 `put()` 的口径命名（key + 后缀），索引由 reload 重建。
        std::fs::write(other.join(format!("{new_key}.png")), &new_png).expect("写新图");

        st.reload_covers_at(&other);
        assert_eq!(
            st.covers().read(&new_key),
            Some(new_png),
            "换目录后应重新扫到新目录里的图"
        );
        assert_eq!(
            st.covers().read(&old_key),
            None,
            "旧目录的 key 必须随索引一起消失"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// `resolve` 的越权形状：`..`、绝对路径片段、空 key 一律不命中。
    #[tokio::test]
    async fn cover_resolve_rejects_traversal_shapes() {
        let cfg = tmp_cfg("covers-traversal");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");
        let png = png_bytes(0x44);
        let key = st.covers().put(&png).expect("put 应成功");

        for bad in ["", "  ", "..", "../etc/passwd", "a/b", "a\\b"] {
            assert_eq!(st.covers().read(bad), None, "越权形状必须不命中：{bad:?}");
        }
        // 正常 key 不受影响。
        assert!(st.covers().read(&key).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 全新安装应进入初次运行引导；`finish_setup` 写标记后重启不再待引导；
    /// 已有用户的老库升级不应被引导拦住。
    #[tokio::test]
    async fn fresh_install_pending_setup_cleared_by_finish_and_marker() {
        let cfg = tmp_cfg("setup-fresh");
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg.clone()).await.expect("boot 应成功");
        assert!(st.setup_pending(), "全新安装应处于待引导状态");
        assert!(!dir.join("setup.json").is_file(), "标记还没写");
        st.finish_setup("admin").expect("finish_setup 应成功");
        assert!(!st.setup_pending(), "finish_setup 后不再待引导");
        assert!(dir.join("setup.json").is_file(), "标记文件应已写出");
        drop(st);

        // 带着标记重启：即使库里已有用户也不等待引导。
        let st2 = AppState::boot(cfg).await.expect("二次 boot 应成功");
        assert!(!st2.setup_pending(), "已有 setup.json 时不应再引导");
        let _ = std::fs::remove_dir_all(&dir);

        // 老库升级：没有标记、但库里已经有用户 → boot 直接补写标记，不进入引导。
        let cfg3 = tmp_cfg("setup-legacy");
        let dir3 = cfg3.data_dir.clone();
        let db = Db::open(&dir3).expect("open db");
        db.put_user(User {
            name: "admin".to_string(),
            salt: String::new(),
            hash: "pbkdf2$1000$00$00".to_string(),
            enc: String::new(),
            weak_password: false,
            admin: true,
            created_at: 1,
            perms: Vec::new(),
        });
        db.save();
        drop(db);
        let st3 = AppState::boot(cfg3).await.expect("老库 boot 应成功");
        assert!(!st3.setup_pending(), "已有用户的老库不应进入引导");
        assert!(dir3.join("setup.json").is_file(), "老库应被补写标记");
        let _ = std::fs::remove_dir_all(&dir3);
    }

    #[tokio::test]
    async fn gateway_identity_trusts_trim_headers_only_with_socket() {
        let mut cfg = tmp_cfg("gateway-identity");
        cfg.gateway_socket = Some(cfg.data_dir.join("app.sock"));
        cfg.base_path = "/app/tingyu".into();
        let dir = cfg.data_dir.clone();
        let st = AppState::boot(cfg).await.expect("boot 应成功");
        let mut h = HeaderMap::new();
        h.insert("x-trim-userid", "1001".parse().unwrap());
        // 网关头是 HTTP 头，中文用户名会以 URL 编码形式传入。
        h.insert("x-trim-username", "%E5%BC%A0%E4%B8%89".parse().unwrap());
        h.insert("x-trim-isadmin", "true".parse().unwrap());
        // 没有 Unix Socket 转发标记时，即使处于网关模式也不能采信网关头。
        assert!(st.gateway_identity(&h).is_none());
        h.insert(
            GATEWAY_MARKER_HEADER,
            gateway_marker().parse().unwrap(),
        );
        assert_eq!(
            st.gateway_identity(&h),
            Some(("1001".to_string(), "张三".to_string(), true))
        );
        let ctx = st
            .auth(&h, &Method::POST, &HashMap::new())
            .expect("网关身份应免密通过");
        assert_eq!(ctx.user, "fnos:1001");
        assert!(ctx.admin && ctx.token.is_empty());
        let u = st.db.user("fnos:1001").expect("应自动建映射账号");
        assert!(u.admin && !u.weak_password);
        let _ = std::fs::remove_dir_all(&dir);

        // 普通 TCP 模式绝不能采信客户端伪造的 X-Trim-* 头。
        let cfg2 = tmp_cfg("gateway-untrusted");
        let dir2 = cfg2.data_dir.clone();
        let st2 = AppState::boot(cfg2).await.expect("boot 应成功");
        assert!(st2.gateway_identity(&h).is_none());
        assert!(st2.auth(&h, &Method::POST, &HashMap::new()).is_err());
        let _ = std::fs::remove_dir_all(&dir2);
    }
}
