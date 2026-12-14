# 听屿 · 私人音乐服务

自建的音乐服务端：**单二进制、零外部运行时依赖**，自带 Web 播放器、REST API、Subsonic 协议，
以及与飞牛官方 App 兼容的 `/music/api/v1/*` 接口。手机端用音流 / Symfonium / Amperfy /
play:Sub 或飞牛官方 App 直接连，浏览器打开就是完整播放器。

- Rust 实现（`rust/` 工作区，五个 crate），`CGO_ENABLED=0` 风格的无外部依赖构建
- 元数据自己解析：MP3（ID3v2/v1）、FLAC（Vorbis comment）、M4A/MP4、WAV；封面/歌词内嵌优先，同目录 `cover.*` / 同名 `.lrc` 兜底
- 多曲库目录、文件夹浏览、收藏、歌单、播放历史、定时增量扫描
- 在线搜歌：`tingyu-sources` 内置各源客户端 + 可选洛雪（LX）自定义脚本宿主；NDJSON 流式出结果
- HLS 转码会话（FNOS App 用）与 `?format=mp3` 转码（ffmpeg 可选）

---

## 快速开始（Docker）

镜像由 GitHub Actions 构建并推到 GHCR（`linux/amd64`）：`ghcr.io/ybd156/tingyu:latest`（主程序 + Web 界面）。

```bash
mkdir -p /opt/tingyu/data
chown -R 10001:10001 /opt/tingyu/data    # 容器以 uid 10001 运行
cp .env.example .env                     # 至少改 SY_ADMIN_PASS
docker compose up -d                     # 浏览器开 http://服务器IP:52100，用 admin 登录
```

`data/` 存索引、封面、歌词、日志、下载记录；重建容器不丢。

> 外网访问请在前面挂反向代理（1Panel / nginx / Caddy）并开 HTTPS。程序本身**只监听明文 HTTP**。
> 反代不在私有网段时把它的网段写进 `SY_TRUSTED_CIDRS`；**开了 `SY_TRUST_PROXY` 就必须同时配它**，
> 否则启动告警并强制关闭信任（默认整段私网会把 docker 网桥也算进去，见下方配置表）。

需要自己构建镜像时用 `deploy/`（`Dockerfile` + `docker-compose.yml` + `.env.example`）。

---

## 本机运行

需要 Rust stable（MSVC 工具链）与 wasm32 target；前端用 trunk 构建。

```powershell
cd rust
cargo build --release -p tingyu-server
.\target\release\tingyu.exe -music "D:\Music" -data ".\data" -addr ":52100" -pass 你的口令
```

改了前端（`rust/crates/tingyu-web/`）要先 `trunk build`（产物在 `crates/tingyu-web/dist/`，由 `build.rs`
内嵌进二进制；缺 `dist/` 时只 warn，运行时走「503 + 提示」分支）。不改前端就只需 `cargo build`。

常用开发参数：`-data <dir>`（数据目录，多实例必须不同）、`-web <dist>`（用磁盘上的 dist，免重编）、
`-reset-admin`（重置管理员口令）、`-addr 127.0.0.1:52100`。

---

## 配置

命令行参数与环境变量一一对应，环境变量优先（容器里只用环境变量）。

| 命令行 | 环境变量 | 默认 | 说明 |
|---|---|---|---|
| `-music` | `SY_MUSIC_DIR` | `/music` | 曲库目录，多个用 `;` 分隔 |
| `-data` | `SY_DATA` | `/data` | 索引 / 封面 / 歌词 / 日志 |
| `-addr` | `SY_ADDR` | `:52100` | 监听地址 |
| `-user` | `SY_ADMIN_USER` | `admin` | 管理员用户名 |
| `-pass` | `SY_ADMIN_PASS` | `admin` | 口令（仅首次启动写入，之后以库里为准） |
| `-scan-interval` | `SY_SCAN_INTERVAL` | 空 | 定时增量扫描，如 `30m`；只作空库首次播种 |
| `-ffmpeg` | `SY_FFMPEG` | 自动探测 | ffmpeg 路径（PATH 与 `<data>/tools/ffmpeg`） |
| `-log` | `SY_LOG` | 空 | 日志路径，留空写 `<data>/tingyu.log`；`SY_LOG_ROTATE_MB`/`SY_LOG_KEEP` 控轮转 |
| `-trust-proxy` | `SY_TRUST_PROXY` | 关 | 采信反代的 `X-Forwarded-*`。**必须同时配 `SY_TRUSTED_CIDRS`**，否则告警并强制关闭 |
| `-trusted-cidrs` | `SY_TRUSTED_CIDRS` | 整段私网 | 可信反代网段，逗号分隔。**只列真正在链路上的网段**：默认把 docker 网桥 `172.17.0.0/16` 也算进去，端口映射下 peer 就是网桥地址，等于任何客户端都能自报 IP |
| `-base-path` | `SY_BASE_PATH` | 空 | 挂在子路径下时的前缀，如 `/tingyu` |
| — | `SY_ONLINE_AUTOSTART` | 开 | `0` 表示别自启进程内 LX 宿主 |
| — | `TINGYU_NODE` | 自动探测 | LX 宿主用的 node 可执行文件（`SY_NODE` 作兜底并打 WARN） |

旧名 `SY_LIBRARY` / `SY_LOG_FILE` 仍生效（启动各打一条 WARN）；`SY_ONLINE_TOKEN` / `SY_LX_PORT` /
`SY_CFG_RAW` / `SY_CFG_OVERRIDE` 已不再读，启动会 WARN 提示删除。完整清单见 `deploy/.env.example`。

---

## 外部依赖

| 组件 | 是否必需 | 用途 | 缺失时的表现 |
|---|---|---|---|
| ffmpeg | 可选 | 转码（APE/WMA/DSF）、HLS 会话、内嵌封面 | 网页只能播浏览器原生格式；HLS/转码接口报错并给出提示 |
| node ≥ 20 | 可选 | 跑洛雪（LX）自定义脚本的 JS 宿主 | 只用内置源时完全不需要；设置页里 LX 段落显示未安装 |
| 内嵌 JS 引擎 | 编译期可选 | 用 `--features lx-rquickjs` 在进程内跑 LX 脚本，免 node | 未开启则只能走 node；两者协议等价，体积/垫片差异见 `docs/lx.md` |

---

## 功能

### 曲库与元数据

- 扫描**单飞 + 增量**：size/mtime 没变就跳过，可随时停止（停止不会误删索引）
- 同名不同版本自动去重，只展示质量最好的一份；`/api/tracks?dup=1` 看全部
- 封面：内嵌 APIC/PICTURE/covr → 同目录 `cover.jpg|folder.jpg|album.jpg`；歌词：内嵌 USLT/LYRICS → 同名 `.lrc`
- 曲库**只读**：服务不会写入或删除音频文件（删除只影响索引）

### 播放

- 支持 Range/206，可拖动进度、断点续传
- 非原生格式按需转码，转码并发受限（排不上队返回 503）
- 全屏歌词页（封面模糊背景、当前行放大、点击跳转）、队列、收藏、歌单、历史

### 在线搜歌

- 多源并发，**NDJSON 流式**：哪个源先回就先渲染哪一段
- 搜索结果批量探活，播不了的整行压暗并标原因
- 同一源可挂多个 LX 脚本，按取链成功率自动排序；设置页可见每个脚本的成功率
- 下载落盘后自动补 `.lrc` 与内嵌封面；下载过的曲目播放时优先走本地文件
- 元数据刮削：`POST /api/scrape`（`ids`/`fields`/`overwrite`/`dryRun`，字段限 `cover/album/artist/year/genre/lyric`）

### 客户端接入

| 客户端 | 地址 | 说明 |
|---|---|---|
| 浏览器 | `http://服务器IP:52100` | 完整功能 |
| Subsonic 系（音流 / Symfonium / Amperfy / play:Sub） | `http://域名:52100` | 明文、`enc:` 或 token 认证均可；默认 XML，`f=json` 返 JSON |
| 飞牛官方 App / 第三方（seasonyuu/FnMusic） | `https://域名/music` | 需 HTTPS；口令按 SHA-256 提交 |

Subsonic 覆盖 `ping`/`getArtists`/`getAlbumList2`/`search3`/`stream`/`download`/`getCoverArt`/`getLyrics`/
`getPlaylists`/`star`/`scrobble`/`startScan` 等；飞牛兼容层覆盖登录、曲库、专辑、艺术家、歌单增删改、
搜索、歌词、收藏、播放历史、HLS 转码、共享库/文件夹视图。

---

## HTTP API 摘要

统一响应 `{"code":0,"message":"ok","data":...}`；鉴权 `Authorization: Bearer <token>`（也接受 `X-Auth-Token`、
`?token=`、`ty_token` cookie）。`<audio>`/`<img>` 这类不能带头的请求靠 cookie。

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
| GET | `/api/downloads` | 下载任务与记录（含 `percent`） |
| GET | `/api/logs?lines=N` | 服务端日志尾部（管理员，上限 2000 行） |
| GET | `/api/tools` | 组件状态（ffmpeg / node） |
| GET | `/api/system/web-meta` | 内嵌/磁盘前端指纹（`wasmSha`/`files`/`bytes`/`builtAt`） |
| GET | `/api/online/search/stream` | 在线流式搜索（NDJSON） |
| POST | `/api/online/download` | 下载到曲库并触发扫描 |
| GET | `/api/proxy/image?url=` | 代理封面图（地址白名单 + 内网黑名单） |

完整路由与响应体见 `rust/docs/api-contract.md`（Rust 的唯一验收基准）。

---

## 目录结构

```
rust/                Rust 工作区（core / sources / server / cli / web 五个 crate）
  crates/tingyu-web/   前端（Leptos + trunk，产物由 build.rs 内嵌进 server）
  crates/tingyu-*/     领域逻辑、各音乐源客户端、HTTP 层、CLI
deploy/              从源码构建镜像：Dockerfile、compose、.env.example
docs/                契约、验收、安全、性能、兼容层文档（入口 docs/README.md）
  reference/         历史档案与外部参考（Go 时代快照、飞牛 App 源码副本）
tools/verify/        验收与门禁脚本（run-e2e.ps1 是总入口）
.github/workflows/   CI：构建镜像并推送 GHCR
docker-compose.yml   终端用户部署文件（拉现成镜像）
```

---

## 开发

```bash
cd rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
cargo test -p tingyu-core --offline
cargo test -p tingyu-server --offline
pwsh ../tools/verify/run-e2e.ps1          # 端到端验收（自己起服务、跑全部断言）
```

- `run-e2e.ps1` 是验收总入口：断言表与判读方式见 `docs/acceptance.md`，以 `RESULT: PASS (TOTAL=… FAIL=0 …)` 为准
- 前端产物由 `build.rs` 内嵌；只改后端时不必重建 dist
- Go 时代实现已删除（commit `582edb6`），历史文档在 `docs/reference/go-era/`

---

## 许可

本仓库代码采用 **[PolyForm Noncommercial License 1.0.0](LICENSE)**（SPDX：`PolyForm-Noncommercial-1.0.0`）：
自用、研究、教学、非营利组织内部使用都可以；**任何商业用途都需要版权持有人的书面许可**（销售、付费托管/SaaS、
随商业产品分发、变现等）。

第三方组件适用各自条款，逐 crate 清单见 `docs/licenses.md`（由 `cargo metadata` 生成），说明见 `THIRD-PARTY.md`。
ffmpeg（GPL-2.0-or-later）与 Node.js 不随仓库分发，由用户自备。

本项目不提供、不托管任何音频内容：曲库来自你自己的文件，在线搜歌只是把第三方公开接口的结果代理给你，
请自行确认使用方式符合当地法律与服务条款。
