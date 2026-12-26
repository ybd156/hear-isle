# 听屿 · 自托管音乐库与在线音源聚合

**听屿（Listen Isle / hear-isle）** 是一个自建、自托管的音乐服务端：把你自己的音乐目录变成一个随时随地可访问的私人音乐库，同时聚合在线音源、支持洛雪（LX）自定义脚本，并兼容 **飞牛音乐（fnOS）** 官方 App 与 Subsonic 系客户端。

- **单二进制、零外部运行时依赖**：Rust 实现（`rust/` 工作区，五个 crate），Leptos 前端编译为 WASM 内嵌进服务端二进制
- **网页端就是完整播放器**：曲库浏览、搜索、队列、全屏歌词、收藏、歌单、播放历史、快捷键，桌面与手机端自适应
- **多协议接入**：原生 REST API、Subsonic API，以及与飞牛官方 App 兼容的 `/music/api/v1/*` 接口
- **在线搜歌**：`tingyu-sources` 内置多个音源客户端，并可选挂载洛雪（LX）JS 脚本；NDJSON 流式出结果，可下载落盘到曲库
- **飞牛兼容层**：账号登录、歌单/歌词/封面缓存、在线歌单与在线榜单开关、真实音质元数据与真实码率探测、播放过的歌曲服务端缓存

> 音频来源始终是你自己的文件；在线搜歌只是把第三方公开接口的检索/取链结果代理给你，详见文末「免责与致谢」。

---

## 功能特性

### 曲库与元数据

- 多曲库根目录、文件夹视图；扫描**单飞 + 增量**（size/mtime 未变跳过），可随时停止，停止不会误删索引；设置页支持增量扫描 / 全量重扫
- 自己解析元数据：MP3（ID3v2/v1）、FLAC（Vorbis comment）、M4A/MP4、WAV
- 封面：内嵌 APIC / PICTURE / covr → 同目录 `cover.jpg|folder.jpg|album.jpg`；歌词：内嵌 USLT / LYRICS → 同名 `.lrc`
- 同名不同版本自动去重，只展示质量最好的一份；`/api/tracks?dup=1` 查看全部
- 封面/歌词自动补全（可在设置中关闭）、元数据刮削接口、回收站、备份与 JSON 导出/导入
- 曲库**只读**：服务不会写入或删除你的音乐文件（删除操作只影响索引/回收站；在线下载落在 `<data>/downloads`）

### 网页播放器

- 支持 Range/206，可拖动进度、断点续传；非原生格式按需转码，转码并发受限（排不上队返回 503）
- 全屏歌词页（封面环境光背景、当前行放大、点击跳转）、播放队列、收藏、歌单、播放历史
- 快捷键：`Space` 播放/暂停，`←`/`→` 快退/快进 5 秒，`J`/`K` 上一首/下一首，`L` 显示歌词，`Q` 播放队列
- 桌面端玻璃拟态界面与手机端底部标签栏；主题、强调色、字号可调
- 多用户、分享链接（公开 / 仅分享者账号 / 链接密钥）与设置分组权限；所有登录用户可在「设置 · 账号」自助修改密码

### 在线搜歌与 LX 脚本

- 多源并发、**NDJSON 流式**返回：哪个源先回就先渲染哪一段；搜索结果批量探活，播不了的整行压暗并标原因
- 同一源可挂多个洛雪（LX）脚本，按取链成功率自动排序；「设置 → 在线源」可见每个脚本的成功率与取链跑道
- LX 宿主两种后端协议等价：外部 `node`（≥ 20，`TINGYU_NODE` 可指定路径），或编译期 `--features lx-rquickjs` 在进程内跑脚本
- 在线曲目**真实音质元数据与真实码率探测**：按实际探测到的码率/大小展示与返回，跳过仅试听片段的误判；试听「自动」档优先流畅（128k），下载取最高可用音质
- 下载落盘后自动补 `.lrc` 与内嵌封面；下载目录自动纳入曲库根，下载过的曲目播放时优先走本地文件
- 歌单「全部下载」会立即加入「等待下载」列表，由后台逐首解析并排队，不阻塞页面
- 在线榜单 / 在线歌单页面；换源结果会记住，下载时使用替换后的版本

### 客户端接入

| 客户端 | 地址 | 说明 |
|---|---|---|
| 浏览器 | `http://服务器IP:52100` | 完整功能，桌面 / 手机自适应 |
| Subsonic 系（音流 / Symfonium / Amperfy / play:Sub 等） | `http://域名:52100` | 明文、`enc:` 或 token 认证均可；默认 XML，`f=json` 返 JSON |
| 飞牛音乐 App / 第三方 FnMusic | `https://域名/music` | 需 HTTPS；口令按 SHA-256 提交；详见下方「飞牛（fnOS）兼容」 |

Subsonic 覆盖 `ping` / `getArtists` / `getAlbumList2` / `search3` / `stream` / `download` / `getCoverArt` / `getLyrics` / `getPlaylists` / `star` / `scrobble` / `startScan` 等。

---

## 快速开始

### Docker Compose（推荐）

镜像由 GitHub Actions 构建并推送到 GHCR（`linux/amd64`）：**`ghcr.io/ybd156/tingyu:latest`**（主程序 + 内嵌 Web 界面）。终端用户部署文件是 [`docker/docker-compose.yml`](docker/docker-compose.yml)：

```bash
# 1. 准备环境变量：至少修改 SY_ADMIN_PASS（至少 8 位）与 MUSIC_DIR（宿主机曲库目录）
cp docker/.env.example docker/.env

# 2. 数据目录（索引、封面、缓存、下载、日志）交给容器用户 uid 10001
mkdir -p docker/data && sudo chown -R 10001:10001 docker/data

# 3. 启动
docker compose -f docker/docker-compose.yml --env-file docker/.env up -d
```

- **访问**：容器内监听 `:52100`，宿主机默认只绑定 `127.0.0.1:52100`（建议与反向代理同机部署）。需要局域网/公网直连时，在 `docker/.env` 里把 `TINGYU_BIND=0.0.0.0` 后再执行 `docker compose -f docker/docker-compose.yml --env-file docker/.env up -d`。用户名默认 `admin`，口令为 `docker/.env` 中的 `SY_ADMIN_PASS`（仅首次启动写入，之后以 `/data` 里的库为准）
- **挂载**：`${MUSIC_DIR:-/opt/music}:/music:ro` 为只读曲库；`${DATA_DIR:-./data}:/data` 存放索引、封面、远程封面缓存、下载、备份、日志，重建容器不丢
- **升级**：`docker compose -f docker/docker-compose.yml --env-file docker/.env pull && docker compose -f docker/docker-compose.yml --env-file docker/.env up -d`
- **离线安装**：CI 的 Actions artifact 会附带镜像 `tar.gz`，下载后 `docker load` 即可
- **反向代理**：程序只监听明文 HTTP，HTTPS 由反代（1Panel / nginx / Caddy）终结。开启 `SY_TRUST_PROXY=1` 时必须同时配置 `SY_TRUSTED_CIDRS`（只列真正在链路上的反代网段，如 docker 默认网桥 `172.17.0.0/16`），否则启动告警并强制关闭信任

### 从源码构建镜像

[`docker/Dockerfile`](docker/Dockerfile) + [`docker/docker-compose.yml`](docker/docker-compose.yml) 用于自行构建（默认仍拉取 GHCR 镜像，可切换 `build`）。构建顺序不能反：先 `trunk build --release` 生成 `rust/crates/tingyu-web/dist`，再由 `cargo build` 把 dist 内嵌进二进制，最后 `docker build` 装载。也可直接多阶段构建：

```bash
trunk build --release --manifest-path rust/crates/tingyu-web/Cargo.toml
docker build -f docker/Dockerfile -t tingyu:local .
```

### 本机运行

需要 Rust 1.88+（`tingyu-web` 的 `rust-version`，工作区最低 1.80）、`wasm32-unknown-unknown` target 与 [trunk](https://trunkrs.dev/)（仅重建前端时需要）。

```powershell
cd rust
cargo build --release -p tingyu-server
.\target\release\tingyu.exe -music "D:\Music" -data ".\data" -addr ":52100" -pass 你的口令
```

改了前端（`rust/crates/tingyu-web/`）要先 `trunk build`（产物在 `crates/tingyu-web/dist/`，由 `build.rs` 内嵌进二进制；缺 `dist/` 时只 warn，运行时页面走「503 + 提示」分支）。只改后端不必重建 dist。

常用运行参数：`-data <dir>`（数据目录，多实例必须不同）、`-web <dist>`（用磁盘 dist，免重编）、`-addr 127.0.0.1:52100`、`-reset-admin`（重置管理员口令）、`-no-compat`（关闭飞牛兼容层）。

---

## 飞牛（fnOS）兼容

目标：让飞牛音乐 App（以及第三方 FnMusic 客户端）把听屿当作一台飞牛 NAS 音乐服务来用。规格与逐端点验收记录见 [`docs/fnos.md`](docs/fnos.md)。

- **协议**：`/music/api/v1/*` 兼容接口（认证、曲目、专辑、歌手、风格、歌单、收藏、歌词、搜索、播放历史、封面、文件夹/共享库、事件上报、系统配置、任务等），以及 `/trimcon`、`/api/v1/check-update`、`/static/*`、`/s/{token}` 等资源与分享入口
- **账号登录**：`POST /music/api/v1/user/password-login`（口令 SHA-256 十六进制提交）→ `userToken`，后续请求走 `Cookie: music-token=…`；可在设置中配置访问码（也可用环境变量 `SY_FNOS_ACCESS_CODE`）
- **兼容开关**：默认开启；「设置」中可关闭飞牛兼容模式（接口统一返回 404，网页端与 Subsonic 不受影响），启动参数 `-no-compat` / 环境变量 `SY_FNOS_COMPAT=0` 可强制关闭
- **版本号可在设置修改**：`serverVersion`、`mediasrvVersion`、`systemVersion`（默认 `1.9.9`）与 `versionCode`（默认 `999999999`），即时生效，用于匹配飞牛客户端对服务端版本的预期
- **歌单 / 歌词 / 封面缓存**：
  - 专辑、歌单、在线曲目封面由服务端统一缓存（`<data>/remote-cache/`，TTL 7 天、上限约 128 MB），歌单封面带版本号防客户端陈旧缓存
  - 远程封面拉取对同一域名做**多 IP 回退**（IPv4 优先、去重、最多 3 个钉住 IP；连接失败/超时/5xx 自动换下一个），减少跨境网络下封面偶发 502
  - 歌词按曲目精确匹配后返回，静态封面/歌词资源带长缓存头
- **在线歌单 / 在线榜单开关**：在「设置 → 飞牛 → 飞牛客户端显示」中可关闭「在飞牛客户端显示在线歌单」（`fnosShowOnlinePlaylists`）与「在飞牛客户端显示在线榜单」（`fnosShowOnlineCharts`）；关闭后对应内容不会出现在飞牛音乐 App 里，网页端不受影响
- **飞牛播放过的歌曲服务端缓存与清理**：在「设置 → 飞牛 → 飞牛听过的歌曲缓存」中开启「缓存飞牛听过的音乐」（`fnosCachePlayed`）后，飞牛 App 播放的在线歌曲会在服务端缓存真实音频，再次播放直接走本地缓存并显示真实音质信息；同一页的「已缓存的歌曲」列出占用并支持清理
- **虚拟曲目与真实音质**：在线曲目在飞牛侧以完整曲目字段呈现；默认按无损 FLAC 元数据登记（44.1 kHz / 16 bit），客户端请求流时默认 `lossless` 并逐级降级；在线曲目的实际码率/大小来自真实探测而非固定值
- **FN ID 说明**：飞牛 App 登录页的「FN ID」是官方的设备寻址/中继标识，不是账号体系，也不是本地可实现的登录协议。自建部署请使用「NAS 直连」+ 自有 HTTPS 域名/反代；调研结论见 [`docs/fnid-research.md`](docs/fnid-research.md)

---

## 配置

### 环境变量 / 命令行参数

命令行参数与环境变量一一对应，环境变量优先（容器里只用环境变量）。完整注释版清单见 [`docker/.env.example`](docker/.env.example)。

| 命令行 | 环境变量 | 默认 | 说明 |
|---|---|---|---|
| `-music` | `SY_MUSIC_DIR` | 空（compose 为 `/music`） | 曲库目录，多个用 `;` 分隔 |
| `-data` | `SY_DATA` | `data`（容器 `/data`） | 索引 / 封面 / 歌词 / 远程缓存 / 下载 / 日志 |
| `-addr` | `SY_ADDR` | `:52100` | 监听地址 |
| `-user` | `SY_ADMIN_USER` | `admin` | 管理员用户名 |
| `-pass` | `SY_ADMIN_PASS` | 空（首次运行走引导页） | 口令（仅首次启动写入，之后以库里为准） |
| `-scan-interval` | `SY_SCAN_INTERVAL` | 空 | 定时增量扫描，如 `30m`；仅首次启动播种，之后以设置页为准 |
| `-log` | `SY_LOG` | `<data>/tingyu.log` | 日志路径；`SY_LOG_ROTATE_MB` / `SY_LOG_KEEP` 控轮转（默认 8 MiB × 5 份） |
| `-trust-proxy` | `SY_TRUST_PROXY` | 关 | 采信反代的 `X-Forwarded-*`。**必须同时配 `SY_TRUSTED_CIDRS`** |
| `-trusted-cidrs` | `SY_TRUSTED_CIDRS` | 整段私网 | 可信反代网段，逗号分隔；只列真正在链路上的网段 |
| `-base-path` | `SY_BASE_PATH` | 空 | 挂在反代子路径下时的前缀，如 `/tingyu` |
| — | `SY_FNOS_COMPAT` | 开 | `0` 关闭飞牛兼容层（等价 `-no-compat`） |
| — | `SY_FNOS_ACCESS_CODE` | 空 | 飞牛客户端访问码（设置页留空时回退生效） |
| — | `SY_ONLINE_AUTOSTART` | 开 | `0` 表示不自启进程内 LX 宿主 |
| — | `TINGYU_NODE` | 自动探测 | LX 宿主用的 node 可执行文件 |
| — | `SY_FFMPEG` | 自动探测 | ffmpeg 路径（查找顺序：`SY_FFMPEG` → `PATH` → `/usr/bin`、`/usr/local/bin`、`/opt/bin`） |
| — | `NETEASE_COOKIE` | 空 | 网易云账号 Cookie（可选，留空则 VIP 曲目只给试听） |

旧名 `SY_LIBRARY` / `SY_LOG_FILE` 仍生效（启动各打一条 WARN）；`SY_ONLINE_TOKEN` / `SY_LX_PORT` / `SY_CFG_RAW` / `SY_CFG_OVERRIDE` 已不再读取，启动会 WARN 提示删除。

### 设置页

设置页按用途分组，改动即时保存、即时生效（标「需重启」的项除外）。管理员可为普通用户分配可见的设置分组：

- **账号**：当前登录账号与自助修改密码（所有登录用户可用）
- **通用**：管理员账号、曲库扫描间隔、转码码率/格式、删除方式与回收站、封面/歌词自动补全
- **曲库与存储**：曲库根目录、回收站、备份、封面缓存统计与清理、转码临时文件清理、JSON 导入/导出
- **在线源**：内置源与 LX 脚本管理、启用/停用、取链成功率与跨源策略
- **飞牛**：飞牛兼容对接（兼容模式、访问码、版本号与版本码）、客户端显示开关（在线歌单、在线榜单）与飞牛听过的歌曲缓存
- **播放**：播放器行为与记忆范围
- **界面**：主题、强调色、字号、首页卡片
- **网络**：监听地址、访问入口、开机自启、依赖工具与一键自检
- **用户**：多用户与权限分配
- **分享**：分享链接管理（公开 / 仅分享者账号 / 链接密钥）
- **关于**：版本、运行状态、曲库统计、扫描进度/增量扫描/全量重扫、快捷键与日志诊断入口

### 外部依赖

| 组件 | 是否必需 | 用途 | 缺失时的表现 |
|---|---|---|---|
| ffmpeg | 可选 | 转码（APE/WMA/DSF 等）、HLS 会话、内嵌封面 | 网页只能播浏览器原生格式；HLS/转码接口报错并给出提示 |
| node ≥ 20 | 可选 | 洛雪（LX）自定义脚本的外部 JS 宿主兜底 | Docker 镜像已不带 Node.js；内嵌引擎即可跑大多数脚本；需要外部 node 时可在「设置 → 依赖工具」一键安装（落到 `<data>/tools/node`） |
| 内嵌 JS 引擎 | 编译期可选（Docker 镜像默认开启） | 用 `--features lx-rquickjs` 在进程内跑 LX 脚本，免 node | 未开启则走 node；两套后端协议等价，差异见 [`docs/lx.md`](docs/lx.md) |

> Docker 镜像不随附 ffmpeg（GPL）与 Node.js，LX 脚本由进程内嵌的 rquickjs 引擎执行。设置页可把 ffmpeg 安装到 `<data>/tools`，该目录不在自动探测路径内：设置 `SY_FFMPEG=/data/tools/ffmpeg` 或软链到 `/usr/local/bin/ffmpeg`。Node.js 可在「设置 → 依赖工具」一键安装到 `<data>/tools/node`，LX 的 node 后端会自动发现，无需重启；也支持 `TINGYU_NODE` 显式指定。

---

## HTTP API 摘要

统一响应 `{"code":0,"message":"ok","data":...}`；鉴权 `Authorization: Bearer <token>`（也接受 `X-Auth-Token`、`?token=`、`ty_token` cookie）。`<audio>`/`<img>` 这类不能带头的请求靠 cookie。

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/auth/login` | `{username, pw}` → `{token}` |
| GET | `/api/stats` | 曲目 / 专辑 / 艺术家 / 总时长 / 格式分布 |
| GET | `/api/tracks` | `?albumId=&artistId=&q=&sort=&limit=&offset=` |
| GET | `/api/albums` · `/api/album/{id}` | 专辑列表 / 详情 |
| GET | `/api/artists` · `/api/artist/{id}` | 艺术家 |
| GET | `/api/search?q=` | 歌曲 / 专辑 / 艺术家联合搜索 |
| GET | `/api/stream/{id}` | 音频，支持 Range；`?format=mp3` 转码；`?download=1` 下载 |
| GET | `/api/cover/{key}` · `/api/lyric/{id}` | 封面 / 歌词 |
| GET/POST | `/api/favorites` · `/api/playlists` | 收藏 / 歌单 |
| POST | `/api/scan` · `/api/scan/stop` | 触发 / 停止扫描 |
| GET | `/api/downloads` | 下载任务与记录（含 `percent` 与等待下载列表） |
| GET | `/api/logs?lines=N` | 服务端日志尾部（管理员，上限 2000 行） |
| GET | `/api/tools` | 组件状态（ffmpeg / node） |
| GET | `/api/system/web-meta` | 内嵌/磁盘前端指纹（`wasmSha`/`files`/`bytes`/`builtAt`） |
| GET | `/api/online/search/stream` | 在线流式搜索（NDJSON） |
| POST | `/api/online/download` | 下载到曲库并触发扫描 |
| GET | `/api/proxy/image?url=` | 代理封面图（地址白名单 + 内网黑名单 + 钉 IP + 服务端缓存） |

飞牛兼容接口以 `/music/api/v1/*` 为前缀（兼容层启用时可用）。完整路由与响应体见 [`rust/docs/api-contract.md`](rust/docs/api-contract.md)（Rust 侧验收基准）与 [`docs/fnos.md`](docs/fnos.md)。

---

## 项目结构

```
rust/                       Rust 工作区（5 个 crate）
  crates/tingyu-core/       领域模型、存储、扫描、在线源抽象、LX 宿主
  crates/tingyu-sources/    各在线音源客户端
  crates/tingyu-server/     HTTP 层：原生 API、Subsonic、飞牛兼容层、静态资源
  crates/tingyu-cli/        命令行工具
  crates/tingyu-web/        前端（Leptos 0.7 CSR / WASM + trunk）
docker/                     部署与镜像：Dockerfile、docker-compose.yml、.env.example
docs/                       契约、验收、安全、性能、兼容层等文档（入口 docs/README.md）
  audit/                    历史 UI/UX 验收与审计记录
  design/                   UI 设计稿与布局方案
  ops/                      运维与缓存相关说明
  verification/             阶段性验证记录
tools/verify/               验收与门禁脚本（run-e2e.ps1 是总入口）
.github/workflows/          CI：构建镜像并推送 GHCR
```

---

## 开发与测试

```bash
cd rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
cargo check -p tingyu-web --target wasm32-unknown-unknown --offline
```

```bash
cd rust
cargo test -p tingyu-core --offline
cargo test -p tingyu-server --offline
cargo test -p tingyu-web --lib --offline
pwsh ../tools/verify/run-e2e.ps1          # 端到端验收（自建 target、起服务、跑全部断言、清理）
```

- `run-e2e.ps1` 是验收总入口，用法见 `pwsh tools/verify/run-e2e.ps1 -Help`，断言表与判读方式见 [`docs/acceptance.md`](docs/acceptance.md)，以 `RESULT: PASS (TOTAL=… FAIL=0 …)` 为准
- 其余门禁脚本：`authz_matrix.py`（越权矩阵）、`cover_backfill_check.py`（封面回填）、`dist_freshness.py`（前端产物完整性）、`probe_purity_check.py`（事件闭包纯净度）、`perf_probe.py`（性能基线）等，见 [`docs/README.md`](docs/README.md)
- 参与贡献请阅读 [`CONTRIBUTING.md`](.github/CONTRIBUTING.md)；社区行为准则见 [`CODE_OF_CONDUCT.md`](.github/CODE_OF_CONDUCT.md)

---

## 文档索引

| 文档 | 内容 |
|---|---|
| [`docs/README.md`](docs/README.md) | 文档总索引与验收/门禁脚本清单 |
| [`docs/fnos.md`](docs/fnos.md) | 飞牛兼容层：客户端行为规格、`/music/api/v1/*` 端点清单与验收记录 |
| [`docs/fnid-research.md`](docs/fnid-research.md) | 飞牛 FN ID / FN Connect 接入可行性调研 |
| [`docs/lx.md`](docs/lx.md) | 洛雪（LX）脚本宿主协议：`lx.*` API、后端差异、调度约束 |
| [`docs/acceptance.md`](docs/acceptance.md) | 端到端验收手册与断言表 |
| [`docs/security.md`](docs/security.md) | 安全审计、鉴权与越权对照 |
| [`docs/performance.md`](docs/performance.md) | 性能基线（冷启、扫描、分页、并发、在线与 LX 后端） |
| [`docs/ui.md`](docs/ui.md) · [`docs/audit/ux-audit.md`](docs/audit/ux-audit.md) | 前端巡检、UI/UX 验收记录与已知限制 |
| [`docs/licenses.md`](docs/licenses.md) · [`docs/third-party.md`](docs/third-party.md) | 第三方依赖与许可清单 |
| [`rust/docs/api-contract.md`](rust/docs/api-contract.md) | `/api/*` 接口契约（Rust 侧唯一验收基准） |
| [`CHANGELOG.md`](CHANGELOG.md) | 版本更新记录 |

---

## 安全

如发现安全问题，请按 [`SECURITY.md`](.github/SECURITY.md) 中的方式私下反馈，不要在公开 Issue 中粘贴口令、Token 或内网地址。完整的安全审计与鉴权对照见 [`docs/security.md`](docs/security.md)。

---

## 许可证

本仓库代码采用 **[PolyForm Noncommercial License 1.0.0](LICENSE)**（SPDX：`PolyForm-Noncommercial-1.0.0`）：
自用、研究、教学、非营利组织内部使用均可；**任何商业用途都需要版权持有人的书面许可**（销售、付费托管/SaaS、随商业产品分发、变现等）。

第三方组件适用各自条款，逐 crate 清单见 [`docs/licenses.md`](docs/licenses.md)，说明见 [`docs/third-party.md`](docs/third-party.md)。ffmpeg（GPL-2.0-or-later）与 Node.js 不随仓库分发，由用户自备；Docker 镜像只包含静态链接的内嵌 JS 引擎（rquickjs / QuickJS，MIT）。

---

## 免责与致谢

- 本项目不提供、不托管任何音频内容：曲库来自你自己的文件；在线搜歌只是把第三方公开接口的检索/取链结果代理给你，请自行确认使用方式符合当地法律与各服务条款
- 兼容层协议参考自飞牛音乐客户端（`kuilei0926/FeiNiuMusic`）的公开可观测行为；上游未声明开源许可证，本仓库不含其源码副本；「飞牛」「fnOS」等名称与商标归其权利人所有，本项目与飞牛官方无关
- 感谢 [Rust](https://www.rust-lang.org/)、[Leptos](https://leptos.dev/)、[Axum](https://github.com/tokio-rs/axum)、[lofty](https://github.com/Serial-ATA/lofty-rs) 等开源项目，以及洛雪音乐（LX）脚本生态与 Subsonic 社区
