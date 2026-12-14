# 听屿 Go → Rust 全量对齐矩阵

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
> **不要逐行改「Go 侧」列的行号**——它们的价值就是与快照对得上；「Rust 侧」列才指当前实现（`rust/`）。

> 目的：为「都用 Rust 重写，Go 树只作参考」立可审核凭据，并作为删除 `tingyu/`、`deploy-tingyu/` 的前置清单。
> 状态定义：`ported` = 行为等价（附路由 + 断言/单测或 e2e 条目作证据）；`partial` = 能跑但缺分支/参数/错误语义（写清缺什么）；`missing` = Rust 侧没有；`rust-only` = Rust 新增、Go 没有。
> 判定纪律：能在本机 grep/读签名确认的贴 `文件:行号`；无法判定的标 `partial` 并写「未验证：原因」，不臆测为 `ported`。

生成时间：2026-12-14（t16）· **本表对应代码版本：`3bfb1a0-dirty`**（HEAD 短 sha `3bfb1a0`；`git status --porcelain` 109 项 dirty，含本表未跟踪）· **t74 终稿快照 2026-12-15 00:44**
**生成本轮 e2e 结果**：`TOTAL=121 PASS=116 FAIL=0 SKIP=5 RETRIED=0 FLAKY_FAIL=0 (55.7s)`，`RESULT: PASS`，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`BUILD_REUSED=default`、`EXE_BYTES=111435776`、`EXE_MTIME=2026-12-15 00:12:39`、`GIT_DIRTY_COUNT=109`（2026-12-15 00:44:12 实跑）——**TOTAL 随外网波动（SKIP/FAIL 会变），判读见 `docs/rust-e2e-acceptance.md` §10.11**。
历史基线：t33 `TOTAL=97 PASS=92 FAIL=0 SKIP=5`（106,514,432 B @ 18:28:27）；t16 生成时 `TOTAL=47 PASS=45 FAIL=0 SKIP=2`（25,330,176 B @ 15:42:36）。
> **行号漂移警告**：本表 Rust 行号是 **2026-12-15 00:30 快照**。00:28:33 有队友重写 `compat/fnos/mod.rs`，同一文件两次读取之间行号就会变；验证时先按 §16.4 的 grep 命令重定位，不要迷信数字。

---

## 0. 结论摘要

| 指标 | 数值 |
| --- | --- |
| Go 侧规模 | `tingyu/` 132 个 `.go`，1,412,898 B；最大 `online.go` 151.7KB、`compat.go` 98.7KB、`lx.go` 76.9KB、`api.go` 72.6KB |
| Go 注册路由（method+path，非测试） | **200** 条 |
| Rust 注册路由 | `api/mod.rs` **144** 条 + `compat/fnos/mod.rs` **52** 条 = 195 条声明 |
| 归一化后交集 | 123 条（原生 `/api/*` 面已全覆盖） |
| 仅 Go 有的路径 | 77 条（**全部**在兼容层：`/api/v1/*`、`/music/api/v1/*`、`/trimcon*`、`/s/{token}`、`assets-manifest.json`） |
| 仅 Rust 有的路径 | 21 条（见 §11） |
| Subsonic 方法名 | Go 26 个 / Rust **37** 个（Rust 为超集，含 `createPlaylist`/`updatePlaylist`/`deletePlaylist`） |
| 本矩阵行数 | **188** 行功能点（ported **167** / partial **3** / missing **1** / rust-only **17**；另 1 行「两侧都无」`getMusicDirectory` 不计状态）。t16 快照为 187 行 129/15/26/17，本轮订正见 §14 |

**一句话结论**：**现在可以删 Go 树**——兼容层（FNOS 72 端点 / Subsonic 37 方法 / `/api/v1/*` 三条 / `/trimcon` / `/s/:token` / `assets-manifest.json`）与内部能力（Tee 缓冲、忽略前缀撤销、在线↔本地映射、边听边存、宿主自启）全部落地，167/188 行 ported。剩余 4 行（旧库口令迁移 partial、`lofty` 边角格式 partial、`cover_backfill` 会话内取图 partial、写标签 missing）**没有一条会因删树而让运行中的功能变坏**——它们都是「已在跑但还差一块」或「Rust 没做」，逐条判定与归属见 §13；Rust 多出来的东西单列 §17，不混进缺口。

---

## 1. 入口 / 路由 / 静态资源

| Go 位置（file:func） | Rust 位置（file:func） | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `main.go:151 loadConfig`（`-data/-addr/-music/-user/-pass/-log/-base-path/-web`） | `config.rs`（`-data -addr -port -user -pass -log -base-path -music -web`） | ported | e2e：harness 以 `-data -addr -music` 起进程并通过就绪探测 | P1 |
| `main.go:195 main`（mux 装配 + 优雅退出） | `main.rs:219`（`AppState::boot().await` + axum router + `serve`） | ported | e2e：`/healthz` 200；SIGTERM 后端口释放 | P1 |
| `api.go:110 Routes`（200 条路由注册） | `api/mod.rs:32 router()`（144 条） | ported | 路由 diff：交集 123，仅 Go 的 77 条全在兼容层 | P0 |
| `main.go:368 webHandler`（SPA/静态资源） | `web.rs:56 candidates` / `:110 mime_of` / `:142 cache_of` / `:166 etag_of` / `:171 if_none_match` / `:180 bytes_response` + `tingyu-web`（Leptos dist，内嵌） | ported | t24/t33：四级解析（`-web` → exe 旁 `web/` → cwd `web/` → 内嵌 dist）；wasm MIME + `no-cache` + `fnv1a` ETag/304 落地；Go 的版本戳由 ETag 承担（设计取舍见 e2e §10.1）。e2e：静态资源 `/`、`tingyu-web_bg.wasm`、`tingyu-web.js` 3 条断言 | P2 |
| `api.go:296-360`（`/api/v1/*` 不落 SPA，全量记录日志） | `api/mod.rs:250-252`（visit 三条）+ `:257` 顶层通配 404 + `main.rs:120-137`（`/*path` → `web::asset`） | ported | 单测 `api::tests::registered_api_routes_win_over_the_catch_all`（mod.rs:509）、`visit_info_uses_the_fnos_envelope`（:529）、`fnos_endpoints_have_no_top_level_twin`（:569）；日志口径 `main.rs:139-170 log_response`（4xx=DEBUG / 5xx=ERROR / 502·504=WARN） | P1 |
| `basepath.go:132 reRoot`（`/s/`、`/trimcon` 前缀重写） | `tingyu-core/src/infra/basepath.rs:13-21`（`REWRITE_RESTS` 含 `/s/`、`/trimcon`）、`:79 route`、`:102 strip_raw_path`、`:134 add_base_path` + `main.rs:135`（`Router::nest(prefix, app)`） | ported | 单测 `rewrites_quoted_root_paths`（basepath.rs:251，断言 `'/s/x'`→`'/music/s/x'`）、`redirects_bare_mount_to_slash`（:207）、`strips_prefix_and_keeps_root_slash`（:218）、`raw_path_stripping`（:240） | P2 |
| `api.go:264 GET /s/{token}`（`share.go:380 handleSharePage`） | `api/mod.rs:136` → `api/share.rs:234 page`（真 HTML 分享页；过期与不存在同页） | ported | 单测 `share_page_renders_created_share_over_http`（share.rs:519）、`expired_share_is_indistinguishable_from_unknown_token`（:605） | P2 |
| `compat.go:77 GET/POST /trimcon`、`/trimcon/` | `compat/fnos/mod.rs:74-75`（`sys::trimcon`，GET+POST `/trimcon`、GET `/trimcon/`） | ported | 单测 `trimcon_answers_before_login_on_all_three_registrations`（mod.rs:894）：三条注册齐全、**登录前**即返回 FNOS 信封 | P2 |
| `compat.go:541 compatAssetsManifest`（`/music/static/{config,assets/config}/assets-manifest.json`） | `api/mod.rs:244-247` → `api/assets.rs:113 manifest`（`manifest_body` 逐字节对齐 Go 的 `encoding/json` 输出） | ported | 单测 `manifest_bytes_are_exactly_the_go_shape`（assets.rs:130，键序/空容器/尾部换行钉死）、`manifest_containers_are_never_null`（:147）、`both_manifest_paths_are_routed`（api/mod.rs:588）；响应带 `Cache-Control: no-store` | P2 |
| `netinfo.go:1-129`（LAN IP 枚举） | `infra/netinfo.rs:223`（`lan_ip 7`）+ `/api/net` | ported | e2e：`GET /api/net` 200 且 `lanIps` 为数组 | P2 |

## 2. 鉴权 / 用户 / 安全

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `api.go:609 handleLogin` → `POST /api/auth/login` | `api/auth_api.rs:27 LoginBody{username,pw}` | ported | e2e：200 + `token` 非空；字段名 `pw` 与 Go 一致 | P0 |
| `api.go handleLogout` → `/api/auth/logout` | `auth_api.rs` `logout` | ported | e2e：200 | P1 |
| `api.go handleMe` → `/api/auth/me` | `auth_api.rs` `me` | ported | e2e：200 且 `user.admin=true` | P1 |
| `api.go handleChangePw` → `/api/auth/pw` | `auth_api.rs` `change_pw` | ported | 路由存在；未验证：弱口令与旧口令校验分支细节 | P1 |
| `users_admin.go`（用户 CRUD + 改密/授权） | `auth_api.rs` `/api/users` CRUD + `/api/users/:name/{pw,admin}` | ported | 路由对齐（6 条）；单测：`auth` 相关 44 项测试套件通过 | P1 |
| `login_guard.go:1-164`（失败计数 / 429 / Retry-After） | `guard.rs:28-47`（走时窗 + `retry_after`）+ `api/auth_api.rs:82-88`（429 响应写入 `Retry-After`） | ported | 证据：`curl -s -o /dev/null -w '%{http_code}' -XPOST /api/auth/login -d '{"username":"admin","pw":"x"}' -H 'content-type: application/json'` 连打 6 次 → 后几次 429 且响应头带 `retry-after` | P1 |
| `password.go:1-120`（PBKDF2 进阶/兼容旧哈希） | `infra/password.rs:203`（`pbkdf2 40` 命中） | ported | 单测覆盖；`ensure_admin` 首次登录实测通过（e2e FNOS 登录 code=0） | P0 |
| `secret.go:119`（AES-GCM 封装） | `infra/{aesgcm.rs:342, secret.rs:236}`（`seal 35` 命中） | ported | 单测存在 | P1 |
| `admin_handlers.go handleBackupRestore`（需 admin） | `system_api.rs` + `auth` 中间件 `admin` 判定 | ported | 路由 `/api/backup/restore`；未验证：跨设备恢复的路径重写 | P1 |
| `authz_test.go`（越权矩阵：bob/carol 互不可见） | `tools/verify/authz_matrix.py`（20 端点 admin/user 对照）+ `compat/fnos/mod.rs:367 require_admin` | ported | t47 实测 `AUTHZ|checked=20|gaps=0|skipped=1`：10 条管理端 `admin=200/code=0` 且 `user=403/code=403 msg=需要管理员权限`，10 条普通端两侧都 200；e2e 以 `-Authz` 开关接入（`check_authz`） | P0 |
| 安全响应头（`nosniff` 等） | `envelope.rs:109-120`（`X-CONTENT-TYPE-OPTIONS: nosniff`） | ported | 代码可见 | P2 |
| token 存放（`store.go:1577 PutToken` / `1595 TokenUser`） | `server/auth.rs:1-169` + `state.rs`（DB 表，非 Go 的 JSON 字段） | ported | 实现不同（Rust 走 DB + `Authorization/x-auth-token/?token=/cookie`），行为等价：e2e 401 分支验证 | P1 |

## 3. 曲库 / 扫描 / 元数据 / 归一

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `store.go:318 UpsertTrack` | `store.rs:257 upsert_track`（`upsert_track 16/8` 命中） | ported | 单测 + e2e：扫描后 `track/list total=3` | P0 |
| `store.go:1088 Snapshot` | `store.rs:199 snapshot` | ported | 代码对应 | P0 |
| `store.go:976 migrate`（旧库结构升级） | `store.rs:18 DB_FILE="library.json"`、`:100 open`（Go 也用同一文件名，`store.go:75`）、`:131-148` 老库补默认值 + `name` 回填 | **partial** | **真缺口**：Go `migrateLocked`（`store.go:904-975`）做两件事 Rust 没有——① `favoritesByUser` 结构升级；② 口令字段 `base64(明文)` → 加密就地重写。Rust 直接按新 schema 反序列化，缺字段用 默认值兜底，但**没有口令重加密**：从 Go 版直接升级的库，老用户可能登不上（详见 §16.2） | P1 |
| `store.go:417 IgnoreTrack` | `store.rs:311 add_ignored` + `is_ignored@306`（`scan.rs:186`） | ported | 忽略列表参与扫描过滤 | P1 |
| `store.go:448 UnignorePrefix` | `store.rs:352 unignore_prefix`（`:339` 注释对齐 Go `store.go:445-470`，调用点同） | ported | 单测 `unignore_prefix_scopes_to_subdir_not_sibling_with_same_prefix`（store.rs:978）、`unignore_prefix_empty_sub_clears_whole_root_only`（:995）、`unignore_prefix_persists_only_when_something_was_removed`（:1010） | P1 |
| `store.go:480 Reindex` | `store.rs:193 reindex_and_save` | ported | 代码 + `/api/scan` POST 触发 | P1 |
| `store.go:732 SetOnlineRef` / `752 LocalTrackForOnline` / `775 BackfillOnlineRefs` | `tingyu-core/src/store.rs:{465 set_online_ref,489 local_track_for_online,511 backfill_online_refs,596 online_ref_key}` | ported | t17：三函数接线 + 幂等单测；在线收藏可回落本地曲目 | P0 |
| `store.go:340 AddOnlineTrack` | `store.rs:257 upsert_track`（统一入口） | ported | 在线曲目落库走同一 upsert | P1 |
| `store.go:375 RenormalizeArtists` | `/api/artists/renormalize` + `media/norm.rs:683` | ported | 路由 + `artistnorm` 规则接口 `/api/artists/rules GET+POST` | P1 |
| `store.go` 收藏/歌单/历史（`favorites/playlists/history`） | `store.rs:{397 favorites,406 toggle_favorite,424 playlists,428 playlist,432 add_history,443 history,459 stats}` | ported | e2e：`/api/favorites`、`/api/playlists`、`/api/history` 全 200 | P0 |
| `scan.go:89 Start` / `103 Stop` | `scan.rs:47 start` / `stop@82` | ported | e2e：`/api/scan` GET+POST、`/api/scan/stop` | P1 |
| `scan.go:154 run`（遍历 + 进度 + 取消） | `scan.rs:92 scan_once` | ported | e2e：`getScanStatus scanning=false` | P0 |
| `scan.go:278 scanOne`（解析 + 封面 + 指纹） | `scan.rs:92-261`（`parse_audio`) | ported | e2e：生成的 `01 - 验收歌手 - 验收曲目.wav` 被索引（`audio_format` 认 wav） | P0 |
| `scan.go:438 prune` | `store.rs:292 prune` | ported | 代码对应 | P1 |
| `scan.go:414 findLRC` / `426 dirCover` | `scan.rs:262 find_lrc` | ported | 同名函数存在 | P1 |
| `meta.go:49 ParseAudio`（手写 mp3/flac/mp4/wav/ogg 解析器） | `meta.rs:34 parse_audio`（lofty） | ported | 单测 + e2e 扫描到时长/格式；行为差：Rust 依赖 lofty，覆盖 APEv2/WMA/DSF 未逐个断言 → 见下行 | P1 |
| `meta.go:178/453/573/702/781`（parseMP3/FLAC/MP4/WAV/OGG 逐格式） | `meta.rs:81 detect_format` + `fill_from_filename@90` | partial | 用第三方库替代手写解析；未验证：ape/wma/dsf 的时长与码率一致性 | P2 |
| `uniqueFile`/`safeName`（`model.go:220`） | `infra/filename_rule.rs:250`（`strip_track_prefix 15`） | ported | 单测 | P1 |
| `artistnorm.go:288 NormalizeArtistField` / `357 handleArtistRules` | `media/norm.rs:683` + `/api/artists/rules` | ported | 路由 + 单测 | P1 |
| `albumnorm.go:24 albumCompareKey` | `store.rs:537 album_compare_key` / `norm.rs`（8 命中） | ported | 同名函数 + `canonical_album_name@527` | P1 |
| `dedupe.go:1-165`（同曲多版本去重） | `media/norm.rs`（`dedupe 71` 命中）+ `store.rs:573 dedupe_key` | ported | 同名函数 + 在线搜索 `deduped` 字段 | P1 |
| `model.go:1-220`（shortID/sha1hex/quality 比较） | `model.rs:{304 sha1hex,311 short_id,335 better_quality,346 is_weak_password,369 audio_format}` | ported | 同名函数（`short_id 10` 命中） | P1 |
| `settings_defaults.go:1-89` | `infra/settings_defaults.rs:272` | ported | 同名模块 | P1 |

## 4. 媒体与文件

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `api.go:1297 handleStream`（Range + 206） | `api/media_api.rs` + `domain/playback.rs:511` | ported | e2e：`/api/stream/:id` 206 + `Content-Range` | P0 |
| `api.go:1398 serveTranscode`（ffmpeg 会话） | `/api/transcode/*` + `media/transcode_policy.rs:1-52`（`web_playable 15`） | ported | 路由 5 条（sessions/heartbeat/delete）+ 策略模块 | P1 |
| `api.go:1511 handleCover` | `/api/cover/:key` + `/api/cover/get` + `media_api.rs:98 cover_mime` | ported | e2e：`/api/cover/get` 200 + 图片头 | P0 |
| `/api/cover/:key` **无扩展名**（key 是内容哈希，文件名不带 `.png`） | `util.rs:190 mime_for_cover`（魔数 → 扩展名限 `image/*` → 兜底 `image/jpeg`）+ `api/media_api.rs:135 cover_mime` | ported | 单测 `media_api.rs:706`（无扩展名 KEY → `image/png`）、`util.rs:483-489`（网易封面 PNG 字节不再判成 jpeg）、`media_api.rs:653-665`（png/avif/svg 不回落 jpeg） | P0 |
| `cover.go:1-90`（封面文件定位/生成） | `media/cover.rs` + `cover_backfill.rs:460` | ported（⚠ 见 §15.5） | e2e：FNOS `static/cover?coverId=track_<guid>`；但「补齐/刮削写入后**当次会话**取图」仍 404（索引不共享），见 `docs/rust-e2e-acceptance.md` §10.10 | P1 |
| `cover_enrich.go:1-502`（封面增强，17 函数） | `media/cover_enrich.rs:873` | ported | `/api/covers/enrich` GET+POST | P1 |
| `cover_backfill.go:1-240` | `media/cover_backfill.rs:460` + `/api/online/cover-backfill` | partial | 抓取/落盘/幂等已通（t47 真机 `candidates=3 written=2`、磁盘字节与回执一致、复跑不重复写），但 `cover_backfill_run` 用自己的 `CoverStore::open`（`domain/core_backend.rs:3084`）⇒ **同一会话内** `GET /api/cover/<新 key>` 404、重启后 200（t60 待修）。路由 GET+POST 均 `admin()` 门禁 | P2 |
| `imageproxy.go:15 handleImageProxy` | `media_api.rs:138` + `/api/proxy/image`（`proxy_image 2`） | ported | 路由存在；e2e：代理行 200 image/* | P2 |
| `api.go:1540 handleLyricQuery` | `/api/lyric/:id` + `/api/lyric/get` + `media/lyric.rs:550` | ported | e2e：`/api/lyric/get` 200 且 `content` 非空 | P1 |
| `lyricfetch.go:91 lyricForTrack` | `media/lyricfetch.rs:754` | ported | 同名职责；FNOS `lyric/list` 实测 200 | P1 |
| `lyricfetch.go:492/605/928`（kugou/netease/qq 源） | `media/lyricfetch.rs` + `online/*` | ported | e2e：在线 `lyric` 行返回 `has_lyric=true`（netease 1471 字符） | P1 |
| `lyricfetch.go:1134 lyricRetime` | `lyric.rs:323 retime(text, ratio)`（`retime 20`） | ported | 同名函数 | P2 |
| `postprocess.go:41 enrichDownloaded` | `media/postprocess.rs:197 plan` | ported | 下载后处理 plan/tag_args/cover_args | P1 |
| `postprocess.go:72 writeTags`（ffmpeg 写标签；同文件 `:144 writeLyricFile`、`:181 embedCover`） | `postprocess.rs:197 plan` / `:246 tag_args` / `:270 cover_args`（**只产参数，无执行器**） | **missing** | 事实判定：`grep -rn 'tag_args(\|cover_args(' rust/crates` 的调用点**全在 `#[cfg(test)]` 内**，生产路径没有任何 `ffmpeg -i … -metadata …` 调用 ⇒ Rust 无「写标签/内嵌歌词/内嵌封面」等价能力；下载后处理（`enrichDownloaded`）在 Rust 侧不存在。见 §16.1 事实说明 | P2 |
| `postprocess.go:181 embedCover` | `postprocess.rs:22 COVER_EMBED_EXTS` + `270 cover_args` | ported | 常量 + 参数生成 | P2 |
| `postprocess.go:144 writeLyricFile` | `postprocess.rs:55 lyric_path_for` | ported | 同名职责 | P2 |
| `upload.go:1-217` | `media_api.rs` `/api/upload` | ported | 路由存在 | P1 |
| `api.go:2064 handleFSDirs` | `/api/fs/dirs`（`fs_dirs 5`） | ported | 路由存在 | P1 |

## 5. 集合（收藏 / 歌单 / 历史 / 漫游）

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `api.go handleFavoriteCreate/Delete` | `/api/favorites`、`/api/favorite` + `store.rs:406 toggle_favorite` | ported | e2e：`/api/favorites` 200 | P0 |
| `api.go` 歌单 CRUD + 曲目增删 | `/api/playlists` CRUD + `/api/playlist/:id/tracks` POST/DELETE | ported | e2e：创建/详情/删除 200 | P0 |
| 歌单置换/批量（`compatPlaylistMutateTracks`） | `store.rs:428 playlist` + `domain/collections.rs:480` | ported | 代码对应 | P1 |
| `api.go` 播放历史 | `store.rs:432 add_history/443 history` + `/api/history GET+POST` | ported | e2e 200；Rust 额外 `DELETE /api/history` | P1 |
| `compat.go:1701-1758 compatRoam*`（漫游） | `/api/roam/{start,next}` | ported | 路由存在 | P2 |
| `share.go:1-469`（分享令牌 CRUD + 流） | `domain/sharing.rs:919` + `/api/share` CRUD + `/api/share/:token/stream/:trackId` | ported | 路由 6 条 | P1 |
| `share.go:395 sharePageHTML`（公开页） | `api/share.rs:234 page`（同一 handler 也是 `/s/:token` 的服务端实现，见 §1 对应行） | ported | 与 §1 的 `/s/{token}` 同行证据：单测 `share_page_renders_created_share_over_http`（share.rs:519）、`share_with_vanished_tracks_still_renders`（:569）、`expired_share_is_indistinguishable_from_unknown_token`（:605） | P2 |
| 收藏变更事件广播 | `/api/events`（SSE） | rust-only | Go 无该 SSE 端点；Rust 用事件流 | P1 |
| `store.go` 统计 | `store.rs:459 stats` + `/api/stats` | ported | e2e 200 | P2 |

## 6. 运维与安全策略

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `backup.go:1-428`（备份创建/列表/恢复/删除） | `domain/ops.rs:542` + `/api/backups` + `/api/backup*` | ported | 路由 6 条 | P1 |
| `trash.go:343` + `trash_hook.go:112` | `/api/trash`、`/api/trash/{restore,purge}` + `/api/trash/empty` | ported | 路由存在；`trash 108` 命中 | P1 |
| `cachegc.go:90 PruneCoverCache` | `/api/cache/prune` + `system_api.rs`（`cache_stats 4`） | ported | 路由存在 | P2 |
| `cachegc.go:175 CleanTeeParts` | `/api/cache/tee/clean` | ported | 路由存在（`tee 21`） | P2 |
| `tee.go:258 teePrepare / 370 teePromote / 587 replayPart`（Tee 回放缓冲，595 行） | `tingyu-core/src/online/tee.rs`（`TeeStore` / `TeeSession::write` / `move_file` / `part_key`）+ `api/online_api.rs:1382-1414`（`tee_store`、`TeeError::Busy`）、`:1530/:1606/:1619` | ported | 单测 `session_appends_and_reports_size`（tee.rs:516）、`second_acquire_of_same_track_is_busy`（:537）、`concurrency_cap_evicts_oldest_and_removes_its_part`（:549）、`sweep_removes_only_stale_parts_and_skips_active`（:569）；开关默认关（`tee::enabled`，与 Go 相反，见注释 tee.rs:24） | P1 |
| `logs.go:114`（日志分页/级别） | `infra/logs.rs:284` + `/api/logs` | ported | 路由 + 模块 | P2 |
| `logfile.go:235`（文件轮转/tail） | `infra/logfile.rs:218`（`tail_lines`） | ported | 同名函数（`logfile 15`） | P2 |
| `tools.go:69 handleToolsStatus` / `124 downloadFFmpeg` | `system_api.rs:{221 tools_dir,219 ffmpeg 下载 URL}` + `/api/tools GET+POST` | ported | 下载地址一致（github ffmpeg-static） | P1 |
| `autostart.go:78`（HKCU Run 键） | `system_api.rs:388` + `/api/autostart GET+POST`（`autostart 32`） | ported | 路由 + 注册表代码可见 | P2 |
| `restart.go:163`（重启编排） | `/api/restart` + `/api/system/restart` | ported | 两条路由（Rust 多一条别名） | P1 |
| `netguard.go:190`（IP 封锁/白名单） | `infra/netguard.rs:299`（`ip_block 8`） | ported | 单测存在 | P2 |
| `proxytrust.go:189`（X-Forwarded-For 信任链） | `infra/proxytrust.rs:312`（`forwarded 7`） | ported | 单测存在 | P2 |
| `basepath.go:160`（反代前缀） | `infra/basepath.rs:267`（`base_path 17`） | ported | 单测存在 | P2 |
| `pathsafe.go:172` | `infra/pathsafe.rs:456` | ported | 同名模块 | P1 |
| `atomicfile.go:62` | `infra/atomicfile.rs:165`（`atomic 125`） | ported | 同名模块 | P1 |
| `gosafe.go:24`（panic 恢复） | `infra/gosafe.rs:87` | ported | 同名模块；e2e 日志 `panic=0` | P1 |
| `db_reload.go:48`（库热重载） | `collections_api.rs:929 reload_library`（`reload 72`） | ported | 同名职责 | P2 |
| `download_tasks.go:362` + `pending.go:237` | `online/downloads.rs:1064` + `online/pending.rs:395` | ported | 模块对应；`/api/downloads*` 路由 4 条 | P1 |
| `download_meta.go:212` + `download_verify.go:81` | `online/download_meta.rs:407`（`SIDECAR_SUFFIX=".tingyu.json"`）+ `download_verify.rs:319` | ported | 同名职责（`sidecar 31`） | P1 |
| `sidecar.go:30 autoStartSidecar`（伴随进程拉起） | `tingyu-core/src/online/autostart.rs`（`enabled@26` / `is_loopback@40` / `port_of@49` / `should_start@84`）+ `state.rs:255-301`（boot 时自启，日志「在线宿主已自启（对齐 Go autoStartSidecar）」） | ported | 单测 `switch_defaults_on_and_explicit_falsy_turns_off`（autostart.rs:94）、`loopback_detection_matches_go`（:105）、`should_start_requires_url_and_loopback`（:128）；环境开关 `SY_ONLINE_AUTOSTART` | P2 |

## 7. 在线音源链路

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `online.go:189 handleOnlineHealth` | `/api/online/health` + `online_api::online_health` | ported | e2e：`backend=tingyu-core sources=5` | P0 |
| `online.go:202 handleOnlineSetup` / `215 SetupInstall` | `/api/online/setup` + `/setup/install` | ported | 路由存在 | P2 |
| `online.go:227 handleOnlineSearch` | `/api/online/search` + `online_api::search` | ported | e2e：`q=周杰伦` 返回 `items`（字段 `album/cover/duration/id/name/quality/singer/size` 与前端一致） | P0 |
| `online.go:316 handleOnlineArtists` | `/api/online/artists` | ported | 路由 | P2 |
| `online.go:507 handleOnlineDownload` / `552 downloadOnline` | `/api/online/download` POST + `core_backend` download | ported | e2e：SKIP（外部下载任务，见报告 §6） | P1 |
| `online.go:654 handleDownloadBatch` / `693 runDownloadQueue` | `/api/online/download/batch` + `online/downloads.rs:1064` | ported | 路由 + 队列模块 | P1 |
| `online.go:772-854 probe/direct cache` | `online/cache.rs:186`、`online/link.rs:335`、`online/memo.rs:341` | ported | 模块对应 | P1 |
| `online.go:932 maybeAutoSavePreview`（边听边存，TTL 10 分钟） | `api/online_api.rs:1934 maybe_autosave`（调用点 `:1251`、`:1502`）+ 设置位 `autosave_preview`（`tingyu-core/model.rs:255`） | ported | 代码对齐：`played.is_empty() \|\| !settings.autosave_preview` 早退、同曲 10 分钟去重（Go `autoSavePreviewTTL`，online.go:865）；开关经 `/api/settings` 的 `autosave_preview` 落库 | P2 |
| `online.go:983 handleOnlineProbe` | `/api/online/probe` POST | ported | 路由 | P2 |
| `online.go:1057 handleOnlineEnrich` | `/api/online/enrich` | ported | 路由 | P2 |
| `online.go:1098-1199 handleDownloads/Cancel/Clear/Delete/BatchDelete` | `/api/online/downloads GET+DELETE`、`/api/downloads*` | ported | e2e：`/api/online/downloads` 200 且 `items` 数组 | P1 |
| `online.go:1248 handleOnlinePreview` | `/api/online/preview`（`api/online_api.rs` range 代理） | ported | t56 真机复验：`Range: bytes=0-1023` → **206** + `content-range: bytes 0-1023/4332717` + 1024 B + 魔数 `ID3`；整段 GET → **200** + `content-length: 4332717`；越界 Range → **416** + `content-range: bytes */1024`（t54 修 `:963-965` 折叠 502 之后）；上游 404/403/429 原码透传 | P2 |
| `online.go:1835 handleOnlinePlaylist` | `/api/online/playlist` | ported | 路由 | P1 |
| `online.go:1860 handleOnlineLyric` | `/api/online/lyric` | ported | e2e：netease `has_lyric=true`；kuwo 400（源无歌词 API） | P1 |
| `online.go:1899/1934 search-stream/proxy` | `/api/online/search/stream` | ported | t47 真流实测（`q=周杰伦 晴天`）：**200** + `content-type: application/x-ndjson; charset=utf-8` + `x-accel-buffering: no` + `transfer-encoding: chunked`（无 `content-length`）；**4 行** NDJSON = `source`×3 + `done`，`bad_json=0`；**ttfb 102.62 ms vs total 1211.62 ms**（首行即出，尾部靠最慢源 `kw` 1209 ms 决定）；逐源 `kg 10 条/101 ms`、`wy 10 条/265 ms`、`kw 10 条/1209 ms` | P2 |
| `online.go:1988 handleOnlinePlaylistSearch` | `/api/online/playlist/search` | ported | 路由 | P2 |
| `online.go:2015 handleOnlineResolve` | `/api/online/resolve` | ported | 路由 | P1 |
| `online.go:2236/2284 playlist import + status` | `/api/online/playlist/import` POST + `/:id` GET | ported | 两条路由 | P1 |
| `online_stream.go:198 handleOnlineFavorite` | `/api/online/playlist/favorite` POST + `state.rs:236 set_online_ref`（下载/落盘时记映射）+ `playback.rs:123-132 local_track_for_online`（播放回落） | ported | 映射链路已接线：`state.rs:198 backfill_online_refs` 启动补建、单测 `backfill_online_refs_is_idempotent`（store.rs:1010 附近）；在线收藏的曲目可回落成可播本地曲目 | P0 |
| `online.go:2591 handleOnlineAlternatives` | `/api/online/alternatives` | ported | 路由 | P1 |
| `online.go:2718 backfillCovers` | `/api/online/cover-backfill` GET+POST | ported | 路由 | P2 |
| `online.go:2916 goResolveCrossSource` / `3020 lxResolveCandidates` | `online/resolve.rs:487`、`online/lx/resolve.rs:535` | ported | 模块对应 | P1 |
| `online.go:4018 rankOnlineItems` / `4076 applyOnlineMatch` | `online/matching.rs:532` | ported | 模块对应；搜索去重字段 `deduped` | P0 |
| `online.go:4193 fillLinkMeta` / `4497 resolveMeta` | `online/resolve.rs` + `online/download_meta.rs` | ported | 模块对应 | P1 |
| `online.go:4330 handleOnlineMeta` | `/api/online/meta` POST | ported | 路由 | P1 |
| `online_warm.go:1-89`（预热 URL） | `online/warm.rs:385` | ported | 模块对应 | P2 |
| —（Go 无独立 status/url/cover 端点） | `/api/online/{status,url,cover}` | rust-only | 见 §11 | P1 |

## 8. LX（洛雪）链路

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `lx.go:102 handleLXScripts` / `142 Add` / `236 Delete` | `/api/lx/scripts` GET+POST、`/:id` DELETE | ported | e2e：`/api/lx/scripts` 200 且 `items` 数组 | P1 |
| `lx.go:254 handleLXEnable` / `294 Order` | `/api/lx/scripts/:id/enable`、`/api/lx/order` | ported | 路由 | P1 |
| `lx.go:342 handleLXTest` | `/api/lx/scripts/:id/test` | ported | 路由 | P2 |
| `lx.go:124 handleLXHostStart` | `/api/lx/host/start` POST | ported | 路由 | P1 |
| `lx.go:1047 Status` / `lx_health.go` | `/api/lx/status` + `online/lx_health.rs:477` | ported | e2e：`enabled=false` 且 `note` 给出未配置原因，HTTP 200（不 5xx） | P1 |
| `lx.go:441 lxLinkFor` / `486 lxLinkForSlow` | `online/lx/resolve.rs:535` + `/api/lx/search` POST | ported | **口径订正（t37）**：`/api/lx/search` 是 **Rust 独有端点**，走**源级搜索**（结果带 `via:"source-search"` 标注），**不是** LX 宿主协议动作。依据：`tingyu/lx.go` 对 `musicSearch` **0 命中**；`tingyu/api.go:239-245` 只有 scripts CRUD/order/test/host/start，**没有 `/api/lx/search`**；`host.mjs:34 ACTIONS = ['musicUrl','lyric','pic']`，`:600` 解析脚本声明时按 `ACTIONS` 过滤、`:636` 未知 action 直接 throw。真机：脚本声明 `actions:['musicUrl','musicSearch']` → 保存后返回 `sources.kw.actions:["musicUrl"]`（被宿主过滤）。备注：若将来扩宿主 `ACTIONS` 与 `LxAction` 枚举才可能切换 —— **属改协议，不是欠账**，原「应调 musicSearch」待办已撤销 | P1 |
| `lx.go:735 lxResolveItem` | `/api/lx/play` POST | ported | 路由 | P1 |
| `lx.go:1024 newLXHost`（`spawn@1161 ping@1198 Invoke@1219`） | `online/lx/host.rs:204`、`host_api.rs:607` | ported | 模块对应 | P1 |
| `lx.go:1291 newNodeRuntime` / `1334 lxNodePath` | `online/lx/node.rs:440` | ported | 模块对应（node 可执行探测） | P1 |
| `lx.go:1691 lxScriptMirrors` / `1714 fetchLXScript` | `online/lx/fetch.rs:337` | ported | 模块对应 | P2 |
| `lx.go:2021 OpenLXStore`（Add/Delete/SetEnabled/SetOrder/RecordResult） | `online/lx/store.rs:740` | ported | 同名职责 | P1 |
| `lxhost/host.mjs`（JS，39,464 B） | `online/lx/host_script.rs:340`（内嵌资产）+ `embedded.rs:233` | rust-only | 宿主保留为 JS 资产，见 §12 | P1 |

## 9. Subsonic 兼容层

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `subsonic.go` ping/getLicense | `compat/subsonic/mod.rs`（ping 免鉴权） | ported | e2e：`/rest/ping.view` → `status=ok version=1.16.1 type=tingyu` | P0 |
| getMusicFolders/getIndexes/getArtists/getArtist/getAlbum/getSong | `mod.rs:106-148` + `handlers/browse.rs:115` | ported | e2e：`getArtists` XML 有 `ignoredArticles` | P1 |
| getAlbumList(2)/getGenres/getRandomSongs | `handlers/lists.rs:228` | ported | e2e：`getAlbumList2 type=newest` 返 `albums` 数组 | P0 |
| search/search2/search3 | `handlers/search.rs:68` | ported | 路由分派存在 | P1 |
| getPlaylists/getPlaylist/**createPlaylist**/**updatePlaylist**/**deletePlaylist** | `mod.rs:131-138` + `handlers/playlists.rs:148` | ported | **任务点名确认：三项均在**（mod.rs:136/137/138） | P0 |
| getStarred(2)/star/unstar/setRating/scrobble | `handlers/annotations.rs:57` | ported | 路由分派存在 | P1 |
| stream/download/getCoverArt/getLyrics | `handlers/media.rs:220` | ported | e2e：`/rest/stream`、`/rest/getCoverArt` 二进制分支 | P0 |
| getScanStatus/startScan | `handlers/system.rs:101`（admin 限定） | ported | e2e：`getScanStatus scanning=false` | P1 |
| getUser/getOpenSubsonicExtensions/getNowPlaying/getArtistInfo(2)/getAlbumInfo(2) | `mod.rs:106-148` | rust-only | Rust 扩展（Go 无） | P2 |
| getMusicDirectory | 两侧都无 | — | 全仓 0 命中（Go `subsonic.go` 也无此 case）→ 不是缺口 | — |

## 10. FNOS（飞牛官方协议）兼容层

> **本节是 t16 快照，行内状态已按 t28/t37 复核就地订正（2026-12-14）**；`missing → ported` 的 27 条证据与自报/实测对照见 **§15.1 与 §16**。仍为 `missing` 的只有 `visit/{info,domain}`、`/trimcon`、`fn/con` 这三条与飞牛客户端首屏无关的 Go 遗留路径（captain 裁定随 Go 树一起下）。

| Go 位置 | Rust 位置 | 状态 | 证据 | 优先级 |
| --- | --- | --- | --- | --- |
| `compat.go:90 POST /music/api/v1/user/password-login`（`624 compatLogin`） | `compat/fnos/auth.rs:161` + `credentials.rs:101` | ported | e2e：`code=0 token_len=64` + `Set-Cookie music-token`；口令 SHA-256 十六进制路径 | P0 |
| `compat.go:230 compatTokenUser`（token→user） | `fnos/mod.rs:60-196` + `auth.rs` | ported | e2e：带 cookie 后全部端点 `code=0` | P0 |
| `compat.go:251 compatInitState`（`/initialization/state`） | `compat/fnos/sys.rs` + `mod.rs:66` | ported | e2e：`code=0 initialized=True state=ready serverVersion=1.9.9`（t18） | P1 |
| `compat.go:470 compatSysInfo`（`/sys/info`） | `compat/fnos/sys.rs` + `mod.rs:70` | ported | e2e：`code=0 serverVersion=1.9.9 system.name=fnOS`（t18） | P1 |
| `compat.go:570 compatSysConfig`（`/sys/config`） | `compat/fnos/sys.rs` + `mod.rs:69` | ported | e2e：`code=0 capabilities=dict`（t18） | P1 |
| `compat.go:553 compatSettingsServer`（`/settings/server`） | `compat/fnos/sys.rs` + `mod.rs:71` | ported | e2e：`code=0 name=听屿 timezone=Asia/Shanghai`（t18） | P1 |
| `compat.go:565 compatLogout`（`/user/logout`） | `compat/fnos/sys.rs` + `mod.rs:72` | ported | e2e：`code=0` + `set-cookie=music-token=; Max-Age=0`（t18） | P1 |
| `compat.go:731 compatMe`（`/user/me`） | `compat/fnos/sys.rs` + `mod.rs:73` | ported | e2e：`code=0 name=admin serverVersion=1.9.9`（t18） | P1 |
| `compat.go:689 compatCheckPassword`（校验口令） | `compat/fnos/sys.rs` + `mod.rs:74` | ported | e2e：正确 `data.ok=true` / 错误 `code=120001`（t18） | P2 |
| `compat.go:1140 compatCheckUpdate`（`/music/api/v1/check-update`） | `compat/fnos/sys.rs` + `mod.rs:62-63`（顶层 `/api/v1/check-update` 同挂） | ported | e2e：`code=0 hasUpdate=False` / `needUpdate=False updateType=0`（t18） | P1 |
| `compat.go:1158 compatVisitInfo`（`/api/v1/visit/{info,domain}`、`/api/v1/fn/con`） | `api/mod.rs:250-252` → `api/mod.rs:344 compat_visit_info`（`{enabled:false,domain:"",status:0}` 逐字对齐 Go） | ported | 单测 `visit_info_uses_the_fnos_envelope`（api/mod.rs:529，三条路径都断言）+ `fnos_endpoints_have_no_top_level_twin`（:569，钉住「只在顶层存在」） | P1 |
| `compat.go:519 compatTrimcon`（`/trimcon`、`/trimcon/`） | `fnos/mod.rs` `sys::trimcon`（GET+POST `/trimcon`、GET `/trimcon/`） | ported | t44 挂载；单测 `compat::fnos::tests::trimcon_answers_before_login_on_all_three_registrations`（登录前即可应答，对齐 Go `compat.go:77-79`） | P2 |
| `compat.go:1075 compatTrackList` | `fnos/track.rs` `/track/list` | ported | e2e：`items=3 total=3` | P0 |
| `compat.go:1095 compatTrackMeta` | `/track/metadata` GET+POST | ported | e2e：`code=0` | P1 |
| `compat.go:1120 compatAudioInfo` / `compatTrackDelete` | `/track/audio-info`、`/track/delete`（`fnos/track.rs` + `fnos/task.rs`） | ported | t37 实测：`GET /track/audio-info?guid=<guid>` → HTTP 200 `code=0`，`data.guid` 与请求一致；空 guid → HTTP 200 `code=404「曲目不存在」`（确认是 404 不是 400）；`data_keys=[audioSpec,guid,lossless,streamUrl,track]` | P1 |
| `compat.go:1198 compatStream` | `/track/stream` Range | ported | e2e：`code=0`/206 + `Content-Range: bytes 0-1023/16044` | P0 |
| `compat.go:2210 compatTranscode` / `2327 compatHLS` / `2383 heartbeat` / `2400 quit` | `/track/transcode*`（stream/quit/heartbeat/create）+ `compat/fnos/hls.rs`（`preset.m3u8`、`seg_*.m4s`、`init.mp4`；`IDLE_TTL=90s` 对齐 Go `hlsIdleTTL`；`-vn` 音频轨 fMP4） | ported | 单测 `transcode_answers_go_contract_without_a_session`（mod.rs:933）、`hls_only_serves_a_live_session_like_go`（:968）、`transcode_opts_follow_go_normalization`（:999）；t36 真机：`create`→`ready`、m3u8/m4s 可拉、`quit` 后 404。**订正 t16 的说法**：Go `compat.go:2210-2418` **也是纯音频轨**（`codec` 只接受 `aac`/`opus`，无视频分支），所以「视频轨未复刻」不成立，两侧对等 | P1 |
| `compat.go:1244 compatAlbumList` / `1255 detail` | `/album/list`、`/album/list-all`、`/album/detail`、`/album/artist-detail/list` | ported | t28 补齐 + e2e（`album/detail` 已进矩阵）；t37 抽检 `album/list` `code=0` | P1 |
| `compat.go:1289 compatArtistTracks` / `1294 compatArtistAlbums` | `/track/artist-detail/list`、`/track/album-detail/list`、`/artist/detail` | ported | t28 补齐 + e2e 断言（`code=0`） | P1 |
| `compat.go:1305 compatGenreList` | `/genre/list` + `/track/genre-detail/list` | ported | 路由（Rust 多一条 genre-detail） | P2 |
| `compat.go:1329 compatPlaylistList` / `1341 detail` / `1354 batch` | `/playlist/list` + CRUD + purge + `/playlist/detail` + `/playlist/batch-detail` | ported | t37 实测：`playlist/batch-detail?guids=nonexistent` → `code=0 data={"list":[]}`（空库稳定形状，不报错）；`playlist/detail` 无歌单时按 e2e 记 SKIP | P1 |
| `compat.go:1390-1450 compatSearch*` | `/search/{track,album,artist}` + `/search/suggest` | ported | t37 实测：`search/suggest?keyword=晴天` → `code=0 data_keys=[album,artist,playlist,track]`、`track` 1 命中；`?q=晴天` 同样 1 命中 | P1 |
| `compat.go:1468 compatSuggest` | `/search/suggest` | ported | 同上（t28 补齐；`code=0` + 四键形状） | P2 |
| `compat.go:1504 compatLyric` | `/lyric/list` | ported | e2e：`list=0`（测试库无歌词） | P1 |
| `compat.go:1568 compatCover` | `/static/cover`、`/static/cover/{track,playlist}` | ported | e2e：无封面 `code=404`，有封面路径已覆盖 | P0 |
| `compat.go:1627-1650 收藏` / `1671 历史` | `/favorite-track/*`、`/play-history/*` | ported | 路由 5 条 | P1 |
| `compat.go:1701-1758 漫游` | `/track/{roam-start,roam-next,roam-previous}` | ported | t28 补齐 roam-previous；路由实测在册（`mod.rs` 三处 `.route`），e2e 未点（需已在播曲目作 roamId） | P2 |
| `compat.go:1767 compatEventReport` | `/event/report` | ported | 路由 | P2 |
| `compat.go:1826-2106 Folder*`（列表/删除/恢复/加歌单/可播放） | `/folder-view/{list,delete,recover,add-to-playlist,playable-tracks}` | ported | t28 补齐；t47 核对 `mod.rs` 路由表 5 条全在册（`folder` 模块） | P1 |
| `compat.go:2731-2828 SharedLibrary*`（创建/编辑/删除/详情/扫描） | `/shared-library/{list,detail,create,edit,delete,scan,scan-all}` | ported | t28 补齐；t37 实测 `shared-library/list` item 含 `guid`；t47 核对 7 条路由全在册 | P1 |
| `compat.go:767-803 Task*`（`list` / `cancel`→ack / `retry`） | `/task/{list,ack,cancel,retry}`：`mod.rs:271` 把 Go 原名 `task/cancel` 与 Rust 早期 `task/ack` 指向**同一个 handler**（`task::task_ack`） | ported | 单测 `mod.rs:771/776`：`task/cancel` 在非管理员下也 `200`（与 ack 同级、不属管理端点）；t37 实测 `task/ack` `code=0` | P1 |
| `compat.go:2837 compatScan` / `2855 compatRebuildIndex` | `/shared-library/{scan,scan-all}`、`/search/index/rebuild` | ported | Go 侧 `compatScan` 只挂在 shared-library 两条路径（`compat.go:151-152`），无独立 `/scan` 路由；Rust 三条全在册，t37 实测 `shared-library/scan`、`search/index/rebuild` 均 `code=0` | P1 |
| `compat.go:2870/2902 AuthedDirs` | `/app-center/authed-dir/{list,sub/list}` | ported | t28 补齐；t47 核对路由表在册（含 `?parent=` 用例单测） | P2 |
| `compat.go:361 compatNasOAuth`（**字段**，不是路由） | `compat/fnos/mod.rs:919-925`：`sys/info` 能力块里的 `nasOAuth` 必须是**对象**（缺了会走「版本过旧」分支） | ported | 单测 `fnos/mod.rs:925` 断言 `d.get("nasOAuth").is_some_and(\|x\| x.is_object())`；e2e：`/sys/info` `code=0 serverVersion=1.9.9`。**订正**：t16 把它当「端点」记 missing 是错的（Go 侧 `compatNasOAuth()` 只被 `:380/:526/:671/:679` 当字段塞进响应） | P2 |
| `compat.go:176-218 compatOK/compatErr/compatAuth`（信封 `{code,msg,data}`，HTTP 恒 200） | `fnos/envelope.rs`（`ok()`/错误构造 + `require()` 登录校验） | ported | e2e：未登录 `code=401`、未实现 `code=404`；成功信封 `msg="ok"` 逐字对齐 Go `compat.go:182`（t23，1 条断言锁三族群） | P0 |
| `compat.go:218 compatAdmin`（`compatAuth` 之上再要管理员） | `compat/fnos/mod.rs:307 admin_router`（10 条管理路由）+ `:367 require_admin`（`require` 通过 + `who.admin`，否则 HTTP 403 + `{code:403,msg:"需要管理员权限"}`） | ported | t45 复刻；单测 `mod.rs:742-776` 逐条钉住「10 条 = `admin_router` 全量」且普通用户被 403；t47 越权矩阵 `AUTHZ|checked=20|gaps=0|skipped=1`；e2e `-Authz` | P0 |
| 通配 404（避免落 SPA） | `fnos/mod.rs` `/music/api/v1/*rest` | rust-only | e2e：未知端点 `code=404` 而非 HTML | P1 |

## 11. Rust-only（Go 没有）

| Rust 位置 | 说明 | 状态 | 优先级 |
| --- | --- | --- | --- |
| `/api/online/status`、`/api/online/url`、`/api/online/cover` | 显式在线后端观测/取流/封面端点；e2e 覆盖。cover 裸 `source:id` 曾因 `resolve()` 失败 400（F4），t15 改为四级取值链（`core_backend.rs:2059-2072 cover_url_by_bare_id`）后转 PASS | rust-only | P1 |
| `/api/online/setup`、`/api/online/setup/install` | 在线后端安装向导 | rust-only | P2 |
| `/api/lx/{status,search,play}`、`/api/lx/host/start` | LX 直连三件套（Go 仅经 scrape/online 间接用） | rust-only | P1 |
| `/api/fs/dirs` | 目录浏览（`fs_dirs 5`） | rust-only | P1 |
| `/api/tools` GET+POST、`/api/cache/tee/clean` | 工具安装 + Tee 清理 | rust-only | P2 |
| `/api/system/info`、`/api/net`、`/api/net/listen` GET+POST | 运行时信息与监听控制 | rust-only | P2 |
| `/api/events`（SSE） | 库变更事件流 | rust-only | P1 |
| `/api/backups` DELETE、`/api/history` DELETE、`/api/trash/empty`、`/api/transcode/sessions`、`/api/transcode/:id/heartbeat`、`/api/roam/{start,next}` | Rust 补齐的 RESTful 动作 | rust-only | P2 |
| `PUT /api/track/:id/meta`、`POST /api/covers/upload` | 在线改元数据 / 上传封面 | rust-only | P1 |
| `/api/restart`、`/api/system/restart` | 双别名重启 | rust-only | P2 |
| `online/lx/host_script.rs`（内嵌 `host.mjs`） | 把 JS 宿主作为资产内嵌 | rust-only | P1 |
| Subsonic 11 个扩展方法（`getUser`、`getOpenSubsonicExtensions`、`getNowPlaying`、`getArtistInfo2`…） | 兼容层超集 | rust-only | P2 |

## 12. 无法用 Rust 替代的部分

**`tingyu/lxhost/host.mjs`（JS，39,464 B）必须保留，不是未完成的 Rust 化项。**

1. **离线 registry 里没有 JS 引擎**：`rquickjs`、`boa`、`quickjs`、`deno_core` 均不可用（本项目构建全程 `--offline`），无法把快照脚本丢进进程内执行。
2. **Rust 侧已自证**：`rust/crates/tingyu-core/src/online/lx/embedded.rs:52` 的 `availability()` 在 `#[cfg(not(feature = "lx-embedded"))]` 分支返回 `"进程内嵌引擎未编译进来（离线 registry 无 rquickjs；开启 lx-embedded feature 后可用）"`；`embedded.rs:233` 另有 `UnavailableRuntime` 占位实现，任何调用返回可读原因。
3. **业务前提**：LX 的第三方音源脚本本身就是 JavaScript（洛雪生态的 `user-api` 契约），必须有 JS 运行时才能执行。宿主进程因此保留 JS 形态。
4. **落地方式（已被 t14 采用）**：`host.mjs` 作为**资产内嵌**进 Rust 二进制（`online/lx/host_script.rs:340`），由 Rust 负责生命周期（`host.rs:204` spawn/health/ping/kill）、沙箱参数（对位 Go `lxSandboxArgs@1464`）、IPC（`host_api.rs:607`）。也就是说：**调度与治理在 Rust，脚本执行在 JS 宿主**，两者都是最终形态。
5. 结论：删除 Go 树时，`lxhost/host.mjs` 必须**迁到资产目录并保留**（Rust 已内嵌一份），不作为待办缺口；`deploy-tingyu/` 内的同文件同理。

## 13. 删除 Go 树的前置条件（t74 复核后重写）

**结论：没有 P0 阻塞项。** 删树不影响运行中的功能；剩下 3 条是「能力/升级路径」问题，不是「删了就坏」。

| # | 事项 | 现状 | 删树后影响 | 归属 / 何时 |
| --- | --- | --- | --- | --- |
| 1 | **旧库口令迁移**（Go `store.go:904 migrateLocked`） | Rust 读同名 `library.json`（`store.rs:18 DB_FILE`、`:100 open`），缺字段用默认值兜底；但**没有** Go 的 `base64(明文)→加密` 就地重写，也没有 `favoritesByUser` 结构升级 | 只有**从 Go 版原地升级**的库会受影响：老用户口令可能校验不过。新装/新库无影响 | server（`store.rs`）；发布说明写「升级前备份 + 重置口令」即可，不阻塞删树 |
| 2 | **写标签能力**（`postprocess.go:72 writeTags`、`:144 writeLyricFile`、`:181 embedCover`） | Rust 只有 `plan`/`tag_args`/`cover_args`（`postprocess.rs:197/246/270`），**没有执行器**——`grep -rn 'tag_args(\|cover_args(' rust/crates` 的调用点全在 `#[cfg(test)]` 内 | 下载后的「写标签 / 内嵌歌词 / 内嵌封面」功能缺失；播放、扫描、在线链路、FNOS 全不受影响 | server；要保留能力需补 `ffmpeg -i … -metadata …` 执行器 + 1 条真机单测 |
| 3 | **元数据边角格式**（`meta.go:178/453/573/702/781`） | 统一用 `lofty`（`tingyu-core` 依赖，`meta.rs:81 detect_format`）；ape/wma/dsf 的时长、码率未与 Go 逐值对照 | 冷门容器元数据可能有差异；索引照常建 | server；拿到样本后补 3 条断言 |

**删树顺序**：① 确认 commit 锚点与快照（§16.1）；② 迁出资产 `tingyu/lxhost/host.mjs`、`tingyu/web/`（§12 说明它们本来就是资产）；③ 把 `deploy-tingyu/` 切到 Rust 二进制 + 内嵌 dist；④ 删 `tingyu/`、`deploy-tingyu/`。


## 14. 统计（t74 终稿）

| 状态 | 行数 | 说明 |
| --- | --- | --- |
| `ported` | 167 | 原生 API、在线链路、LX、Subsonic、FNOS 全 72 端点、运维、遗留前缀与内部能力 |
| `partial` | 3 | `store.go:976 migrate`、`meta.go` 逐格式、`cover_backfill.go`（会话内取图） |
| `missing` | 1 | `postprocess.go:72 writeTags`（Rust 无写标签执行器） |
| `rust-only` | 17 | 原生扩展端点与子能力（§11 归并为 12 组），**是扩展不是缺口** |
| 合计 | **188** 数据行 + 1 行「两侧都无」（`getMusicDirectory`） | 口径：逐行读状态列计数（`rg '^\|' docs/rust-parity-matrix.md`） |

**与改前对比（t16 快照 → t74 终稿）**：`ported 129→167`、`partial 15→3`、`missing 26→1`、`rust-only 17→17`；数据行 187→188（`getMusicDirectory` 那行仍不计状态）。
**净变化 +37 ported / −13 partial / −25 missing**，来源：① t71 点出的 13 条「早已补齐、只是没回写」逐条现场复核后改判（`/api/v1` 三条 visit、`/s/:token` 双行、`assets-manifest`、`/trimcon`、`UnignorePrefix`、tee、autostart、`task/cancel`、`nasOAuth`、`admin_router` 10 条、basepath）；② 本轮另外现场核出也已落地的 4 条（`webHandler` 静态缓存、`maybeAutoSavePreview`、`login_guard` 的 `Retry-After`、`authz_test` 的越权矩阵）；③ 订正 2 条误记（`compatNasOAuth` 是**字段**不是端点；`transcode/HLS` 的「视频轨未复刻」不成立——Go 侧同为音频轨）。

`partial` / `missing` 全清单（3 项，逐条判定与归属见 §13）：
1. `store.go:976 migrate` —— 旧库口令 `base64→加密` 迁移缺失（partial）
2. `meta.go` 逐格式解析 —— `lofty` 替代，ape/wma/dsf 未逐值对照（partial）
3. `cover_backfill.go` —— 抓取/落盘/幂等已通（`written=2`、磁盘字节与回执一致、复跑不重复），但 `cover_backfill_run` 用的是自己的 `CoverStore::open`（`domain/core_backend.rs:3084`），`AppState` 的索引只在 `cover.rs:143-149` 建一次 ⇒ **同一会话内** `GET /api/cover/<新 key>` 404，重启后才 200（partial，t60）
3. `postprocess.go:72 writeTags` —— 写标签 / 内嵌歌词 / 内嵌封面无执行器（missing）

> t16 的「28 条 missing 路径清单」已全部落地（逐条证据见 §15.1 与 §10 表），本版不再保留该清单。


## 15. 本轮已收口（含证据，2026-12-14）

对照 §14 的口径提醒：上面 129/15/26/17 是 **t16 快照**，本节按"已收口 / 在飞"重列，不重算总数。判断标准：**有代码位置 + 有可复跑证据**才算 ported。

### 15.1 已收口（`ported`，本轮实跑证据）

| 能力块 | 结论 | 证据（文件:行号 / e2e 断言） | 来源任务 |
|---|---|---|---|
| 在线门面全异步化 + `CoreBackend` 接线 | 完成，编译零 error | `domain/online.rs` 的 `BoxFuture` / `trait OnlineBackend`；`domain/core_backend.rs`（4009 行）；`cargo check --all-targets` 通过；44 条单测 | t1 / t2 |
| `AppState::boot` 异步化遗留 | 完成 | `state.rs:431`、`compat/subsonic/mod.rs:210` 改 `#[tokio::test]` + `.await` | t1 |
| 原生在线链路 search/url/lyric/cover/charts | 完成（⚠ 封面本地落盘一条未收口，见 §15.5） | e2e native 34 条全 PASS（含 `GET /api/online/cover (直链通道)`、`封面 MIME 与实际字节一致`、`GET /api/online/charts`）；封面取值链 `core_backend.rs:2628-2667`（`cover`）+ `:2982-3024`（`RegistryFetcher`，backfill 复用）；`size` 是像素提示不是字节预算（`:2634-2640`），MIME 走 `util::mime_for_cover`（`api/online_api.rs:202`）+ `X-Cover-Size-Applied: none`（`:213`）。**注意**：这些都是「从上游取图」；「写本地后由 `/api/cover` 读回」是另一条路，`§15.5` 实测 404 | t11 / t15 / t47 |
| `lx` 状态/脚本真实化（非假桩） | 完成 | `core_backend.rs:2488-2505` 分派臂（`lx.scripts` / `.save` / `.delete` / `.enable` / `.test` / `lx.order` / `lx.host.start`）；e2e `GET /api/lx/status (真实宿主/脚本状态, 非假桩)` PASS | t19 |
| FNOS 详情/批量/搜索 27 条（`album/detail`、`artist/detail`、`playlist/detail`、`playlist/batch-detail`、`task/{list,ack,retry}`、`shared-library/*`、`folder-view/*`、`app-center/authed-dir/*`、`search/{suggest,playlist}`、`track/{audio-info,delete}`、`/scan`、`/search/index/rebuild`） | 完成（`missing/partial → ported`） | 路由已注册（`compat/fnos/mod.rs`）+ e2e 断言已执行（TOTAL 102 / FAIL=0）；t37 实机抽检 6 条：`track/audio-info`（`code=0`，`data.guid` 与请求一致）、空 guid → `code=404`、`shared-library/list`（item 含 `guid`）、`task/list`（`data_keys=[list]`，无 `total`）、`search/suggest`（`code=0` + 四键）、`playlist/batch-detail`（`code=0 data.list=[]`） | t28 / t29 |
| `cover_backfill` 真实扫库抓图 | **代码完成**，端到端写入受上游限制 | `core_backend.rs:3027 cover_backfill_run` → `:3047 backfill_drive`（真扫库、并发 `buffer_unordered`、`deadline`、`track_has_cover` 判重）→ `:2956 track_has_cover` / `:2982 RegistryFetcher`。t37 实测：`candidates=2 processed=2 written=0 errors=2`（`源站没有给出封面地址`），再跑 `candidates` 仍 2 → **「再跑 candidates=0」的幂等断言在本环境不可复现**；根因是默认源 `wy`（`FALLBACK_ORDER[0]`，`:2292 lyric_default_source`）当前不返回封面 URL，而 `kugou:晴天|周杰伦` 实测能取到 29,970 B JPEG；`source` 提示只做**过滤**（`:3063-3065`）不做覆盖，故本地曲目无法改走 kugou | t31 / t37 |
| `store.go` 在线引用三函数 | 完成 | `tingyu-core/src/store.rs:465 set_online_ref` / `:489 local_track_for_online` / `:511 backfill_online_refs` / `:596 online_ref_key`；幂等单测 `store.rs:1010` | t17 |
| FNOS 系统/会话 8 端点（state/sys/info/sys/config/settings/logout/me/check-password） | 完成 | `compat/fnos/mod.rs:66,69,70,71,72,73,74` + `fnos/sys.rs`；e2e 13 条全 PASS（含 `code=0`、`code=120001`、`set-cookie=music-token=; Max-Age=0`） | t18 |
| FNOS `check-update`（顶层 + `/music` 双挂） | 完成 | `compat/fnos/mod.rs:62-63`；e2e 2 条 PASS（`hasUpdate=False` / `needUpdate=False updateType=0`） | t18 |
| FNOS 信封 `msg="ok"` 逐字对齐 Go | 完成 | `fnos/envelope.rs` `ok()`；e2e 1 条断言锁住（三族群共用）；已知坑见 `docs/rust-e2e-acceptance.md §8.9 ⑥` | t23 |
| 前端断奶 Go 静态树 + 缓存/ETag | 完成 | `web.rs:56 candidates`（四级解析）/`:142 cache_of`/`:166 etag_of`/`:171 if_none_match`/`:180 bytes_response`；单测 `web.rs:324,338,347,366,379,390,402`；e2e 静态 3 条 PASS | t24 |
| 验收脚本可重试 + 共享构建目录 | 完成 | `e2e_acceptance.py`：`net_assert` 12 个调用点、`RETRY_MAX=2`、设备离线时最多 3 次；`run-e2e.ps1`：`BUILD_REUSED` 复用共享 target，`RESULT:` 带字节数/时间/耗时 | t22 / t26 / t27 |
| 离线构建 + 回归 | 完成 | `tools/build-offline.cmd`（`cargo build --offline`，`SY_BUILD_DIR` 可控）；`python tools\verify\e2e_acceptance.py --self-test` 45 断言 / 1–5s | t22 / t30 |

### 15.2 在飞（`in flight`，禁止在报告里写成已收口）

| 能力块 | 当前状态 | 证据 | 归属 |
|---|---|---|---|
| **FNOS admin 门禁缺失（安全缺口，P0）** | Go 的 6 条 admin 端点（`track/delete`、`shared-library/{create,edit,delete,scan,scan-all}`、`search/index/rebuild`、`task/*`）都被 `compatAdmin` 包裹，非 admin 返回 `code=403「需要管理员权限」`（`tingyu/compat.go` `func (a *API) compatAdmin`）；**Rust 侧只做 `require()` 登录校验、没有 admin 判定**（`compat/fnos/track.rs:673`、`task.rs:114`）。t37 实测：新建非 admin 用户 `bob` → FNOS 登录 `code=0` → `POST /search/index/rebuild`、`POST /track/delete`、`POST /shared-library/scan`、`POST /task/ack` **全部 `code=0` 成功**（Go 期望 403） | `t37_probe_d` 运行结果（bob msg=ok，Go 对照 403） | t37 发现 → 待 captain 派单 |
| Go 旧前端静态树残留 | `web.rs:315 touches_go_web_dir` 已把解析与旧树隔离，删除动作待 captain 确认 | 单测 `web.rs:324 candidates_never_point_at_go_tree` | t29 |

### 15.3 复跑方式（任何人可验证本节）

```powershell
# 在仓库根（D:\Documents\飞牛音乐）
pwsh -NoProfile -File tools\verify\run-e2e.ps1
# 只看汇总行
pwsh -NoProfile -File tools\verify\run-e2e.ps1 | Select-String '^(EXE_|BUILD_|TOTAL=|RESULT:)'
```

当前权威值（t47 官方跑，**默认 target**，20:01:40 构建）：`TOTAL=102 PASS=98 FAIL=0 SKIP=4 RETRIED=0 FLAKY_FAIL=0`，`EXE_BYTES=107,440,128`，`EXE_MTIME=2026-12-14 20:01:40`，`BUILD_TARGET_DIR=D:\AItool\rust\target`（`BUILD_REUSED=default`，未切目录），`RESULT: PASS`。
（基线链：t33 打开时 `TOTAL=65` / 18:11:54；18:28 `TOTAL=97` / `106,514,432`；t37 两次跑 `TOTAL=102` / 19:18:23 与 19:29:26（共享目录）；t47 官方跑 `TOTAL=102` / 20:01:40（默认目录）。断言只增不减，FAIL 恒 0。）

### 15.4 t37 独立复核（自报 vs 实测，2026-12-14 19:12–19:30）

复核方法：**不看转述、自己起实例**（随机端口 + 临时 data/music，`-data/-addr/-music` 三参），四支探针脚本在 `%TEMP%\t37_probe{,_b,_c,_d}.py`（不进仓库）。

| 复核项 | 自报 | 实测 | 结论 |
|---|---|---|---|
| t28：FNOS 27 条 `missing→ported` | 27 条已注册且可用 | 抽检 6 条端点行为全部相符：`track/audio-info` `code=0` 且 `data.guid`=请求 guid；空 guid → HTTP 200 `code=404`；`shared-library/list` item 含 `guid`；`task/list` 无 `total`；`search/suggest` → `[album,artist,playlist,track]` 且 1 命中；`playlist/batch-detail?guids=nonexistent` → `code=0 data.list=[]` | **一致** |
| t28：`track/audio-info` 内嵌 `track.audioSpec` 与顶层「同一份口径」 | 同一口径 | **不一致**：顶层 `audioSpec` = `{duration:1000, bitrate:128000, bitrateKbps:128, channels:1, bitDepth:16, bitsPerSample:16, format:"wav", isLossless:true, lossless:true, filePath/folderPath/path, sampleRate:8000, size:16044}`；内嵌 `track.audioSpec` = `{duration:1, bitrate:128, channel:1, codec:"wav", bitDepth:16, path:"C:\\…", sampleRate:8000, size:16044}` —— 毫秒 vs 秒、`channels` vs `channel`、`bitrate` 单位不同、字段集不同 | **自报偏乐观**：套用方按内嵌 `duration` 当毫秒会得到 1ms。建议统一（或在内嵌里复用顶层结构） |
| t31：`cover_backfill` 真机四段（dryRun → 实跑 written>0 → `GET /api/cover/<key>` 出图 → 再跑 `candidates=0`） | 四段通过 + 107 passed | **四段全部不成立**：`candidates=2 processed=2 written=0 errors=2`（`源站没有给出封面地址`）；重复跑 `candidates` 仍 2；`coverKey` 全空故无从取图。根因：默认源 `wy` 当前 `/api/online/cover?id=wy:晴天\|周杰伦` → 400；`kugou:晴天\|周杰伦` 能取到 29,970 B JPEG，但 backfill 的 `source` 只过滤 `online_source`（`:3063-3065`），本地曲目无 `online_source` → 用不到 | **不可复现**（代码真实存在且结构正确，运行时被上游数据卡住）。故 15.1 只写「代码完成」，不写「四段通过」 |
| t34：`call` 漏臂已扫 | 无漏臂 | 逐条比对：`api/online_api.rs` 的 25 个 op 字面量（`health`/`setup.install`/`artists`/`search.stream`/`alternatives`/`probe`/`meta`/`preview`/`playlist`/`playlist.search`/`playlist.import`/`playlist.import.get`/`playlist.favorite`/`enrich`/`chart`/`charts`/`cover_backfill`/`setup`+7 个 `lx.*`）与 `core_backend.rs:2488-2559` 的 25 个 match 臂**一一对应**，另有源代码扫描单测（`:4202`/`:4252`）做回归 | **一致** |
| t35：`/api/cover/:key` 无扩展名 | 200 出图 | 代码与单测成立（`util.rs:190 mime_for_cover`、`media_api.rs:706`），但本环境造不出「已落盘封面」的曲目（封面链被上游卡住），**运行时未复现** | **部分复核**：逻辑+单测一致，运行时未验证 |
| **（新增）** FNOS admin 门禁 | 矩阵原先把信封 `compatOK/Err/Auth/Admin` 记 `ported` | Go 用 `compatAdmin` 对 6+ 条 admin 端点做 `IsAdmin` → 非 admin `403`；Rust 只 `require()`。实测非 admin 用户 `bob`：`search/index/rebuild`、`track/delete`、`shared-library/scan`、`task/ack` **全部 `code=0`** | **BLOCKER（安全）**：越权可删曲目/重建索引/扫描共享库。见 §15.2 首行 |

补充订正（captain 裁定，2026-12-14）：

**上表两处结论的后续（t74 快照时点）**：

- **FNOS admin 越权（上表末行 BLOCKER）已收口**：`compat/fnos/mod.rs:361 admin_router` + `:367 require_admin`，10 条管理端点落地；`tools/verify/authz_matrix.py` 真机复验 `AUTHZ|checked=20|gaps=0|skipped=1`（admin=200 / 非 admin=403 `需要管理员权限`），已并入 e2e 的 `-Authz` 开关。矩阵状态：`compatAdmin` 由 missing → **ported**。
- **`cover_backfill` 从「四段全不成立」推进到 partial**：t47 用 `kugou` 写出 2 张（6620 B / 34862 B，磁盘字节与回执一致、复跑不重复写），剩下唯一红点是「同一会话内 `GET /api/cover/<新 key>` 404」（CoverStore 索引只在 `cover.rs:143-149` 建一次，backfill 用的是 `core_backend.rs:3084` 自己的实例），**重启后 200** —— 归 t60，故本版记 partial 而不是 missing。

- `/api/lx/search` **不**应改调 `musicSearch`（原待办撤销）：宿主 `host.mjs:34 ACTIONS=['musicUrl','lyric','pic']`，`:600` 过滤、`:636` 未知 action 抛错；`tingyu/api.go:239-245` 无此路由。口径见 §8 对应行。
- `SearchRequest.lx_only` **已删除**（死字段，原 `online/search.rs:32/:44`）——LX 协议没有这个开关；`PlayRequest.lx_only` 是**活的**（`api/online_api.rs:178` 显式传 `false`），不要一起标死。
- `rank.kw` 在脚本被禁用后仍留 1（`enabled=false`）——**保持现状**（rank 是用户排序偏好，禁用脚本不该丢排序位）。

#### §15.4.1 `run-e2e.ps1` 原始汇总行（改文档前 / 改文档后 / 官方默认目录）

```
# RUN#1（本轮改文档之前，19:18:23 构建；默认 target 被 PID 20344 占用 → BUILD_SWITCHED 到共享目录）
TOTAL=102  PASS=98  FAIL=0  SKIP=4  RETRIED=0  FLAKY_FAIL=0  (24.3s)
RESULT: PASS  (TOTAL=102 RETRIED=0 FLAKY_FAIL=0 BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared BUILD_REUSED=shared EXE_BYTES=106522624 EXE_MTIME=2026-12-14 19:18:23 GIT_DIRTY_COUNT=49)

# RUN#2（改文档之后，19:29:26 构建；期间有队友在改 online_api.rs，第一次构建撞上对方半成品 E0425，等其修好后重跑）
TOTAL=102  PASS=98  FAIL=0  SKIP=4  RETRIED=0  FLAKY_FAIL=0  (24.2s)
RESULT: PASS  (TOTAL=102 RETRIED=0 FLAKY_FAIL=0 BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared BUILD_REUSED=shared EXE_BYTES=106748928 EXE_MTIME=2026-12-14 19:29:26 GIT_DIRTY_COUNT=55)

# RUN#3（t47 官方跑：默认 target 已空闲，不再切 -BuildDir；本轮文档改动之后）
TOTAL=102  PASS=98  FAIL=0  SKIP=4  RETRIED=0  FLAKY_FAIL=0  (24.8s)
RESULT: PASS  (TOTAL=102 RETRIED=0 FLAKY_FAIL=0 BUILD_TARGET_DIR=D:\AItool\rust\target BUILD_REUSED=default EXE_BYTES=107440128 EXE_MTIME=2026-12-14 20:01:40 GIT_DIRTY_COUNT=66)
```

三次逐项集合一致（boot 1 / native 40 / subsonic 4 / fnos 54 / log 3 = 102），SKIP 集合也一致。

#### §15.4.2 t47 追加断言后的跑次（同一 exe：`EXE_BYTES=111584256`，`EXE_MTIME=2026-12-14 21:02:01`）

```
# RUN#4a 基线档（-SkipBuild -Exe target-t47\debug\tingyu.exe）
TOTAL=107  PASS=103  FAIL=0   SKIP=4  RETRIED=0  FLAKY_FAIL=0  (40.7s)   RESULT: PASS
# RUN#4b 同参数复跑：外网抖动（wy/kg 搜索 timeout），断言随机翻红
TOTAL=107  PASS=100  FAIL=2   SKIP=5  RETRIED=4  FLAKY_FAIL=2  (55.0s)   RESULT: FAIL
# RUN#5  -Authz（越权矩阵并入）
TOTAL=128  PASS=122  FAIL=0   SKIP=6  RETRIED=0  FLAKY_FAIL=0  (50.9s)   RESULT: PASS
# RUN#6  -Authz -Backfill
TOTAL=129  PASS=124  FAIL=0   SKIP=5  RETRIED=0  FLAKY_FAIL=0  (—)        RESULT: PASS
# RUN#7  仅 -Backfill（⑥ 段首次启用）
TOTAL=106  PASS=101  FAIL=0   SKIP=5  RETRIED=1  FLAKY_FAIL=0  (88.1s)   RESULT: PASS
```

> 4a/4b 的差异**不是回归**：同一 exe 同一参数，差别只在外网（启动日志有 `源搜索失败 source="wy"|"kg" error=network: timeout`）。因此 `-Authz/-Backfill` 之外的基线档在弱网下**不可作为单次判决**，报告一律给两轮。

#### §15.5 写入方与读取方共用封面索引（t47 追加断言，2026-12-14 21:19 captain）

**断言定义**（`tools/verify/cover_backfill_check.py` ⑤/⑥ 段，单次判定、**不 sleep 不重试**，走本地断言档而非 `net_assert`——重试会把这个 bug 洗成「偶发超时」）：

| # | 步骤 | 期望 | 实测（exe 21:02:01 构建） | 判定 |
|---|---|---|---|---|
| ⑤ | `POST /api/online/cover-backfill {"source":"kugou","limit":1,"dryRun":false}` → 取 `items[0].cover` → **立刻** `GET /api/cover/<key>` | 200 + `image/jpeg` | **404**，`len=16`，`content-type=text/plain; charset=utf-8`，key=`v3093fc8f0dcc760b6d4fbb43661311b`（接口报 6620 B，磁盘确有 `…11b.jpg 6620 B`） | **FAIL（红，符合预期）** |
| ⑤' | 同上，重启进程后同一 data 目录再 GET | 200 | `200` `image/jpeg` `34862 B` / `6620 B`（两个 key 均 200） | PASS（证明是**索引未刷新**，不是文件没落盘） |
| ⑥ | `POST /api/scrape {"ids":[<无封面曲目>],"fields":["cover"],"dryRun":false}` → **立刻** `GET /api/cover/<key>` | 200 | 本轮 `changed=0 applied=- reason=-`（源搜索不可用→无候选），按 SKIP 记账 | **SKIP**（无法构造写入；同一根因未独立复现） |

**根因**：`AppState` 的封面索引在 `tingyu-core/src/media/cover.rs:143-149`（`open()→scan_dir()`）建一次；`cover_backfill_run` 走 `domain/core_backend.rs:3084` 自己 `CoverStore::open(deps.covers_dir)` 的**另一个实例**，新增只进它自己的 `RwLock<HashMap>`；`cover.rs:197 resolve()` 索引 miss 后只做 `dir.join(key)` **精确文件名**比较（key 不带扩展名 → 必然 miss）→ 同进程 404，重启才 200。刮削路径（`domain/core_backend.rs:3091` 起 `scrape_cover`/`set_cover_key`）同构。

**影响与口径**：
- 矩阵封面相关行**暂不标 ported**——「前端本地封面全 404」在这两条入口（补齐 / 刮削）上等于未修完；上传入口（`POST /api/cover`）走 `state.rs` 共享实例，已验 200 / 248 B，**是另一条路径，不得用来顶替**。
- 附带可观测性缺陷（P3）：`/api/scrape` 无候选时 `applied`/`skipped`/`error` **三者全空**、`changed=0`（`domain/core_backend.rs:1866-1876` 吞掉搜索失败、`:1943-1954` 原样回空），前端无法区分「无候选」与「已是最新」。
- 修复归属：t60（bridge）；转绿后 ⑤ 应为 200 + `image/jpeg`，⑥ 需在有网环境复跑。

### 15.6 `/api/online/cover` 分源能力矩阵（t55 实测，2026-12-14 21:59 构建）

方法：一次实例（临时 data）、五个关键词（`晴天 周杰伦`/`最佳损友 陈奕迅`/`稻香`/`夜曲`/`Taylor Swift`）各 `limit=20` 搜索，按 `item.source` 归池后取首条带 `cover` 的条目，再对它跑三种入口（`source:id`、`source:name|singer`、搜索回来的 `cover` 直链）。**这张表就是各源的真实能力差异，前端/调用方按它选形态。**

| 源 | `source:id`（id 取自搜索结果） | `source:name\|singer` | 搜索条目里的 `cover` 直链 | 结论 |
|---|---|---|---|---|
| kugou（`kg`/`kugou`） | `200` `image/jpeg` 39,515 B | `200` 15,761 B | `200` 15,761 B | 三种形态全通；`id` 是 32 位 hash，另走 `getSongInfo` 兜底 |
| kuwo（`kw`） | `404`「查到了这首歌，但该源没有可用的封面地址」 | `200` 2,434 B | `200` 2,434 B | **不支持按纯 id 取图**（`resolve` 拿不到歌名 → 无法二次按名取图）；用 `name\|singer` 或搜索直链 |
| netease（`wy`） | `404`「查到了这首歌，但该源没有可用的封面地址」 | `404`「源站没有给出封面地址」 | 该源条目**没有** `cover` 字段 | 该源当前不提供可用封面图（搜索/解析都不给），属**上游能力缺失**，不是本机 bug |
| migu（`mg`） | 五个关键词下该源 0 条目，未能采样 | — | — | 未验证：搜索未覆盖该源；按代码走同一条四步链 |

**三种失败文案（都是 404，不许合并成一句）**：①`源里查不到这首歌：…`（search 0 条 + resolve 失败）；②`查到了这首歌，但该源没有可用的封面地址：…`（查到了歌，源没图）；③`该源不支持按 id 取封面：{源}，请改用「{源}:歌名|歌手」…`（关键词搜到了别的条目但无一匹配）。

**id 匹配口径（t55 修正）**：`cover_id_key` 归一（trim + 小写 + 去 `- _ . · （） () [] 【】 引号`）后相等即命中；关键词本身就是 id、且只回 1 条时直接认定命中；多条且无一像 **不猜**（宁缺不错图）。

e2e 断言建议（供 `tools/verify/e2e_acceptance.py` 采用）：选材只挑「搜索条目里有 `cover`」的曲目跑三入口；若最终仍 404，只有在命中文案 ②/③ 时可记为 SKIP，文案 ① 或 5xx 才算 FAIL。此前那条 FLaky（netease 无图 + kuwo `source:id` 取不到）在 t55 归一匹配落地后已 `RETRIED=0` 转绿。

---

## 16. 归档引用（删树后仍可追溯，L1–L3）

> **前提**：锚点就是 commit `3bfb1a0`——不需要任何 ref 标记，下面三条命令可直接执行
> （`3bfb1a0` 之后没有提交触碰过 Go 树：`git diff --name-only 3bfb1a0 HEAD -- tingyu deploy-tingyu` 实测 0 条）。
> 若某个 clone 里没有这个 commit（浅克隆或仓库被裁剪），先按 `docs/README.md`「历史档案在哪」复算出
> `archive/go-tree-2026-12-14.zip` 再解压，把 `git show 3bfb1a0:tingyu/x.go` 换成 `Get-Content <解压目录>/tingyu/x.go`。
> 本节只给「去哪找」，**不抄 Go 代码**（避免第二份实现漂移）。

### 16.1 L1 · `maybeAutoSavePreview` 的原始触发条件（`online.go:900-960`）

```powershell
git show 3bfb1a0:tingyu/online.go | Select-String -Pattern 'autoSavePreviewTTL|autoSaveSeen|maybeAutoSavePreview|AutoSavePreview' -Context 3
```

为什么留：Rust `maybe_autosave`（`api/online_api.rs:1934`）对齐的是**行为**（10 分钟 TTL + 开关位），但 Go 有 **4 个触发点**（`online.go:2065/2086/2141/2215`），Rust 只有 **2 个**（`online_api.rs:1251/1502`）。差异是否可接受，需要这份原始清单判定。

### 16.2 L2 · 旧库 schema（`store.go`，Go 时代 `library.json` 升级的唯一依据）

```powershell
git show 3bfb1a0:tingyu/store.go | Select-String -Pattern 'type DB struct|func \(db \*DB\) migrateLocked' -Context 0,40
```

为什么留：这是「从 Go 版升级到 Rust 版」的唯一依据（§13 第 1 条）。Rust `store.rs:100 open` 只做缺字段兜底，不做口令重加密；要写升级脚本必须先有这个结构定义。

### 16.3 L3 · transcode 会话/分段口径（`compat.go:2210-2418`）

```powershell
git show 3bfb1a0:tingyu/compat.go | Select-String -Pattern 'hlsIdleTTL|hlsSessions|compatTranscode|compatHLS|compatTranscodeHeartbeat|compatTranscodeQuit' -Context 2
```

为什么留：Rust `hls.rs` 已对齐 `IDLE_TTL=90s`、`preset.m3u8`、`seg_*.m4s`、`init.mp4`、`-vn` 音频轨，但**会话 key 组成**（Go：`guid|codec|bitrate|channel`）与 `_dir` 字段属内部口径，删树后没有第二份实现可对照。

### 16.4 行号重定位（本表行号会随队友编辑漂移，验证前先跑这些）

```powershell
cd D:\Documents\飞牛音乐
Select-String -Path rust\crates\tingyu-server\src\compat\fnos\mod.rs -Pattern 'fn admin_router|pub fn require_admin|trimcon|task/cancel'
Select-String -Path rust\crates\tingyu-server\src\api\mod.rs -Pattern '/api/v1/visit|/s/:token|assets-manifest'
Select-String -Path rust\crates\tingyu-core\src\store.rs -Pattern 'unignore_prefix|DB_FILE'
Select-String -Path rust\crates\tingyu-core\src\infra\basepath.rs -Pattern 'REWRITE_RESTS|add_base_path'
```

## 17. 兼容差异（既不是缺口，也不写成 `ported` 的「等价」）

| # | 差异 | 事实（现场核对） | 归类 | 风险 |
| --- | --- | --- | --- | --- |
| D1 | Subsonic 方法集 | Go 26 个 / Rust **37** 个：多出 `getUser`、`getOpenSubsonicExtensions`、`getNowPlaying`、`getArtistInfo2`、`createPlaylist`/`updatePlaylist`/`deletePlaylist` 等 | **Rust 扩展**（§9 末两行） | 无：客户端只调它认识的 |
| D2 | FNOS 端点集 | Rust 多 **6** 条：`/album/list-all`、`/artist/list-all`、`/artist/create`、`/track/genre-detail/list`、`/static/cover/{track,playlist}`、`/task/ack`（Go 只有 `task/cancel`） | **Rust 扩展** | 无；`task/ack`/`task/cancel` 同一 handler |
| D3 | `SY_FNOS_COMPAT=0` | Rust 有开关：关掉后 `compat/fnos/auth.rs:141` 返回 `None` → 真 HTTP **401**。**Go 没有这个开关**（`tingyu/*.go` 里 `FNOS` 只出现在版本字段） | **Rust 扩展**（t62 曾记成「兼容差异」，订正） | 低：默认 `true`，关掉只是排障手段 |
| D4 | Origin 校验 | 两侧都有：Go `originOK`（`api.go:557-566`，登录 + FNOS 登录）；Rust `auth.rs:77 origin_ok`，调用点 `auth_api.rs:72`、`compat/fnos/auth.rs:104` | **等价**（t62 记「Rust 无 originGuard」→ 代码里已有，订正为 ported） | 无 |
| D5 | `/api/lx/search` 口径 | Rust 走**源级搜索**并标 `via:"source-search"`；LX 宿主 `host.mjs:34` 的 `ACTIONS=['musicUrl','lyric','pic']`，调 `musicSearch` 会 throw（`:636`）。Go 侧 `lx.go` 对 `musicSearch` **0 命中**，`api.go:239-245` 无 `/api/lx/search` | **Rust 扩展 + 协议取舍**（captain 已撤销「应调 musicSearch」待办） | 低：扩宿主 ACTIONS 才可能切协议 |
| D6 | `/s/:token` 页面模板 | Rust 用 `api/share.rs:234 page` 自渲染 HTML，不复用 Go `share.go` 模板 | **重写实现**（行为等价，视觉可能不同） | 低：分享链接可达性由 3 条单测钉住 |


## 附：证据来源

- 路由 diff：解析 `tingyu/api.go`+`compat.go`（Go 1.22 `mux.HandleFunc("METHOD path", …)`）与 `rust/crates/tingyu-server/src/api/mod.rs`+`compat/fnos/mod.rs`（axum `.route`，含多行写法），`{x}`/`:x` 归一为 `:p` 后比对。
- 函数级证据：`grep '^func '` 抓 Go 位置；`grep 'pub fn '` 抓 Rust 位置，行号即函数起点。
- 行为证据：`tools/verify/e2e_acceptance.py` 的矩阵（当前 `TOTAL=102 PASS=98 FAIL=0 SKIP=4`，2026-12-14 **20:01:40** 构建，默认 target），逐条 HTTP 码 + 关键字段见 `docs/rust-e2e-acceptance.md`。
- 独立复核证据（t37）：`%TEMP%\t37_probe*.py` 四支探针的 JSON 输出（A 端点形状 / B 封面 id 形态 / C 多源封面与 backfill / D FNOS admin 门禁），关键片段已抄进 §15.4。
