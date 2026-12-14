# 听屿 · 私人音乐服务

自建的音乐服务端：**单二进制、零外部依赖**，自带 Web 播放器、REST API、Subsonic 协议，
以及和飞牛官方 App 兼容的 `/music/api/v1/*` 接口。手机端用音流 / Symfonium / Amperfy /
play:Sub 或飞牛官方 App 直接连，浏览器打开就是一个完整的播放器。

- Go 标准库实现，`CGO_ENABLED=0`，交叉编译无痛
- 元数据自己解析：MP3（ID3v2/v1）、FLAC（Vorbis comment）、M4A/MP4、WAV
- 封面与歌词：内嵌优先，同目录 `cover.jpg` / 同名 `.lrc` 兜底
- 多曲库目录、文件夹浏览、收藏、歌单、播放历史、定时增量扫描
- 浏览器放不了的格式可 `?format=mp3` 用 ffmpeg 实时转码
- 在线搜歌（可选 sidecar）：边搜边显示、试听、整单下载、下载后自动补歌词与封面
- 可选组件（musicdl / ffmpeg）**不随镜像分发**，在设置页按需安装

---

## 快速开始（Docker）

镜像由 GitHub Actions 构建并推到 GHCR（`linux/amd64`）：

| 镜像 | 说明 | 体积 |
|---|---|---|
| `ghcr.io/ybd156/tingyu:latest` | 主程序 + Web 界面 | ~109 MB |
| `ghcr.io/ybd156/tingyu-online:latest` | 在线搜歌 sidecar（Python） | ~179 MB |

### 1. 准备目录

```bash
mkdir -p /opt/tingyu/data /opt/tingyu/deps
# 容器以 uid 10001 运行，数据目录要交给它
chown -R 10001:10001 /opt/tingyu/data /opt/tingyu/deps
```

`data/` 存索引、封面、歌词、播放历史；`deps/` 存按需安装的组件，重建容器不会丢。

### 2. 配置

复制 `.env.example` 为 `.env`，至少改两个值：

```ini
MUSIC_DIR=/opt/music            # 你的音乐目录（只读挂载）
SY_ADMIN_PASS=换成一个强口令     # 首次启动时写入
ONLINE_API_TOKEN=换成一串随机值  # 主程序与 sidecar 之间的凭据
```

### 3. 起服务

```bash
docker compose up -d
```

浏览器打开 `http://服务器IP:52100`，用 `admin` + 上面设的口令登录。

> 外网访问请在前面挂反向代理（1Panel / nginx / Caddy）并开 HTTPS。
> 程序本身**只监听明文 HTTP**，不自签证书、不内置 TLS。
> 反代不在私有网段时，把它的地址段写进 `SY_TRUSTED_CIDRS`，否则客户端 IP 会全变成反代 IP。
> **开了 `SY_TRUST_PROXY` 就必须配 `SY_TRUSTED_CIDRS`**，否则启动时告警并**忽略**这个开关（t94）。

### 4. 安装可选组件

登录后进 **设置 → 组件**：

- **内置源（musicdl）**：装完才能用「在线搜歌」，约 60 MB
- **ffmpeg**：装完才能转码 / 内嵌封面，约 29 MB

两个都是**默认不装**的，原因见下方「可选组件」。装好会显示版本号，不需要重启。

---

## 本机运行

适合开发或先试用。需要 Go 1.22+：

```bash
cd tingyu
go build -trimpath -ldflags "-s -w" -o tingyu.exe .
./tingyu.exe -library "D:\Music" -data ".\data" -addr ":52100" -pass 你的口令
```

Windows 上 `build.bat` 会一次跑完：同步构建上下文 → Go 格式/静态检查/测试 →
前端单测 → 六道门禁 → 交叉编译 linux 二进制。

---

## 配置

命令行参数与环境变量一一对应，环境变量优先（容器里只用环境变量）。

| 命令行 | 环境变量（现行） | 兼容旧名（Go 版） | 默认 | 说明 |
|---|---|---|---|---|
| `-music` / `-library` | `SY_MUSIC_DIR` | `SY_LIBRARY` | `/music` | 曲库目录，多个用 `;` 分隔 |
| `-data` | `SY_DATA` | — | `/data` | 索引 / 封面 / 歌词 / 组件 |
| `-addr` | `SY_ADDR` | — | `:52100` | 监听地址 |
| `-user` | `SY_ADMIN_USER` | — | `admin` | 管理员用户名 |
| `-pass` | `SY_ADMIN_PASS` | — | `admin` | 密码（仅首次启动写入，之后以库里为准） |
| `-scan-interval` | `SY_SCAN_INTERVAL` | — | 空 | 定时增量扫描，如 `30m`；只作**首次**播种，之后以设置页为准 |
| `-ffmpeg` | `SY_FFMPEG` | — | 自动探测 | ffmpeg 路径，留空则找 PATH 与 `<data>/tools/ffmpeg` |
| `-online-url` | `SY_ONLINE_URL` | — | 空 | 外部 sidecar 地址，如 `http://online:53000`（**语义已变**，见下） |
| — | `SY_ONLINE_AUTOSTART` | — | 开 | `0` 让主程序别自己拉起 sidecar（容器里由 compose 管） |
| `-log` / `-log-file` | `SY_LOG` | `SY_LOG_FILE` | 空 | 日志路径，留空写 `<data>/tingyu.log` |
| `-log-rotate-mb` | `SY_LOG_ROTATE_MB` | — | `8` | 单个日志文件上限（MiB） |
| `-log-keep` | `SY_LOG_KEEP` | — | `5` | 轮转保留份数（含当前） |
| `-trust-proxy` | `SY_TRUST_PROXY` | — | 关 | 采信反代的 `X-Forwarded-Proto/Host/For`。**必须同时配 `SY_TRUSTED_CIDRS`**，否则启动时告警并忽略（信任被强制关闭，`config.rs:549` `enforce_trust_policy`） |
| `-trusted-cidrs` | `SY_TRUSTED_CIDRS` | — | `10/8,172.16/12,192.168/16,127.0.0.1/32,::1/128` | 可信反代地址段，逗号分隔。**只列真正在链路上的反代网段**：默认是整段私网，把 docker 网桥 `172.17.0.0/16` 也算进去了，端口映射下 peer 就是网桥地址——等于任何客户端都能自报 IP、限流按伪造 IP 分包（t94 / SEC-4） |
| `-base-path` | `SY_BASE_PATH` | — | 空 | 挂在子路径下时的前缀，如 `/tingyu` |

**旧名仍然生效**：`SY_LIBRARY`、`SY_LOG_FILE` 照旧能读，启动时会打一条 WARN 提醒改用新名；
两个名字都设时以现行名为准，也打 WARN。命令行同样接受 `-library` / `-log-file`。

### 从 Go 版升级（`.env` 原样搬过来）

2024 年那套 `SY_LIBRARY` / `SY_LOG_FILE` 的 `.env` **不用改就能跑**，只是启动日志里会各多一条
WARN。需要动手的只有这几项：

| 旧配置 | 现在会发生什么 | 建议 |
|---|---|---|
| `SY_LIBRARY` | 生效，打 WARN | 有机会时改成 `SY_MUSIC_DIR` |
| `SY_LOG_FILE` | 生效，打 WARN | 改成 `SY_LOG` |
| `SY_SCAN_INTERVAL` | 生效，但只在**空库首次启动**时播种设置；老库里的值以设置页为准 | 想改扫描间隔请用设置页 |
| `SY_TRUST_PROXY` / `SY_TRUSTED_CIDRS` | 生效，但**语义变严**：只有 TCP 对端落在可信网段时才采信 `X-Forwarded-For`，且不再只看回环就放行；**只开 `SY_TRUST_PROXY` 不给网段 = 启动告警 + 强制关闭信任** | 反代不在私有网段时必须显式写 `SY_TRUSTED_CIDRS`；容器里反代在网桥上时写 `172.17.0.0/16`（或 compose 自定义网段） |
| `SY_ONLINE_URL` | 生效，但**语义变了**：以前指「外部 Python sidecar」，现在指「洛雪宿主」的地址；内置源不需要它 | 纯内嵌源部署请**删掉**这一行 |
| `SY_ONLINE_TOKEN` | **不再读**（内嵌源不需要共享 token），启动会打 WARN | 可以删掉 |
| `SY_LX_PORT` / `SY_CFG_RAW` / `SY_CFG_OVERRIDE` | 不再读，启动会打 WARN | 可以删掉 |
| `SY_NODE` | 仍生效：会被当成 `TINGYU_NODE` 的兜底值并打 WARN | 改成 `TINGYU_NODE` |
| `-ffmpeg` / `-online-token` 命令行 | 不再读，启动会打 WARN | 用 `SY_FFMPEG`（`SY_ONLINE_TOKEN` 直接删） |

---

## 可选组件

两个组件都有许可或体积上的原因，**不打包进镜像**，由用户在设置页自行决定装不装。

### 内置源：musicdl

在线搜歌的解析能力来自 [musicdl](https://github.com/CharlesPikachu/musicdl)，它采用
**PolyForm Noncommercial 1.0.0**，不允许随产物分发。所以镜像里只有接口和代理层，
点「安装内置源」时由 sidecar 用 pip 装到 `/deps`（`PIP_TARGET`），只在这台机器上运行。

- 不装：在线搜歌不可用，曲库、播放、Subsonic、官方 App 全部正常
- 卸载：停容器 → 删 `deps/` 下对应目录 → 重启

### ffmpeg

转码（APE / WMA / DSF 没法直接在浏览器里播）和「下载后内嵌封面」需要 ffmpeg。
镜像不预装，点「安装 ffmpeg」会下载静态构建（GPL）解到 `<data>/tools/ffmpeg`，
也可以在裸机部署时自己装好并设 `SY_FFMPEG`。

- 不装：网页播放只支持浏览器原生格式，下载功能不受影响

对应接口：`GET /api/tools`、`POST /api/tools/install`、
`GET /api/online/setup`、`POST /api/online/setup/install`（后两者需管理员）。

---

## 功能

### 曲库与元数据

- 扫描是**单飞 + 增量**：size/mtime 没变就跳过，扫描可随时停止（停止不会误删索引）
- 同名不同版本自动去重，只展示质量最好的一份；`/api/tracks?dup=1` 看全部
- 封面优先级：内嵌 APIC/PICTURE/covr → 同目录 `cover.jpg|folder.jpg|album.jpg`
- 歌词优先级：内嵌 USLT/LYRICS → 同名 `.lrc`
- 曲库目录**只读挂载**，服务不会写入或删除任何音频文件（删除只影响索引）

### 播放

- 支持 Range/206，可拖动进度、可断点续传
- 非原生格式自动转码；转码有并发上限（`SY_TRANSCODE_MAX`，默认 3），排不上队会返回 503
- 全屏歌词页：封面模糊背景、当前行居中放大、点行跳转
- 播放队列、收藏、歌单、播放历史都在网页端完成

### 在线搜歌

- 多个源并发搜索，哪个先回就先显示哪一行（NDJSON 流式）
- 搜索结果先批量探活，播不了的整行压暗并标原因，不会点进去等 20 秒才报错
- 同一音乐源可挂多个洛雪自定义脚本，**顺序按取链成功率自动排**（成功即停），
  设置页能直接看到每个脚本的成功率；手动拖动会清掉该源战绩
- 下载落盘后自动补 `.lrc` 与内嵌封面；下载过的在线曲目**播放时优先走本地文件**

### 客户端接入

| 客户端 | 地址 | 说明 |
|---|---|---|
| 浏览器 | `http://服务器IP:52100` | 完整功能 |
| Subsonic 系（音流 / Symfonium / Amperfy / play:Sub） | `http://域名:52100` | 明文、`enc:` 或 token 认证均可 |
| 飞牛官方 App / 第三方（seasonyuu/FnMusic） | `https://域名/music` | 需 HTTPS；密码按 SHA-256 提交 |

Subsonic 已实现 `ping`、`getArtists`、`getAlbumList2`、`search3`、`stream`、`download`、
`getCoverArt`、`getLyrics`、`getPlaylists`、`star/unstar`、`scrobble`、`startScan` 等
常用接口，默认 XML，`f=json` 返回 JSON。

官方协议兼容层实现了登录、曲库、专辑、艺术家、歌单增删改、搜索、歌词、收藏、
播放历史、HLS 转码等接口；歌单封面上传与 NAS OAuth 未实现。

---

## HTTP API 摘要

统一响应 `{"code":0,"message":"ok","data":...}`；鉴权 `Authorization: Bearer <token>`，
浏览器里登录会种 `ty_token` cookie，`<audio>`/`<img>` 这类不能带头的请求直接可用。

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
| POST | `/api/scan` · `/api/scan/stop` | 触发扫描 / 停止扫描 |
| GET | `/api/downloads` | 下载任务与记录（三态） |
| GET | `/api/logs?tail=N` | 服务端日志尾部（管理员，上限 2000 行） |
| GET | `/api/tools` | 组件状态（ffmpeg / node） |
| GET | `/api/online/search/stream` | 在线流式搜索（NDJSON） |
| POST | `/api/online/download` | 下载到曲库并触发扫描 |

完整列表见 `rust/docs/api-contract.md`（Rust 的唯一验收基准）；Go 时代的路由表在
`docs/tingyu/code-map.md`（历史档案，源码快照见 `docs/README.md`）。

---

## 目录结构

```
rust/              Rust 工作区（五个 crate：core / sources / server / cli / web）
  crates/tingyu-web/ 前端（Leptos + trunk，产物由 build.rs 内嵌进 server）
online/            在线搜歌 sidecar（Python，musicdl 接口；镜像用 online/Dockerfile）
deploy/            镜像构建上下文（Dockerfile、compose、.env.example）
docs/              契约、对照矩阵、验收与历史档案（入口见 docs/README.md）
archive/           Go 时代源码快照（go-tree-*.zip）
tools/verify/      验收与门禁脚本（run-e2e.ps1 是总入口）
.github/workflows/ CI：构建镜像 + 推送 GHCR
docker-compose.yml 终端用户部署文件
```

---

## 开发

```bash
cd rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
cargo test -p tingyu-core --offline
cargo test -p tingyu-server --offline
pwsh ../tools/verify/run-e2e.ps1         # 端到端验收（先 cargo build）
```

- `tools/verify/run-e2e.ps1` 是验收总入口：自己起服务、跑原生 API / Subsonic / FNOS / 在线链路断言，
  以 `RESULT: PASS (TOTAL=… FAIL=0 …)` 为准；断言表见 `docs/rust-e2e-acceptance.md`
- 改了 `rust/crates/tingyu-web/` 必须 `trunk build` 再重编 `tingyu-server`（前端产物由 `build.rs` 内嵌，
  缺 `dist/` 时只 warn 并走「503 + 提示」分支）
- `online/service.py` 只有一份，镜像由 `online/Dockerfile` 构建（Go 时代的 `deploy-tingyu/online/` 副本已归档）
- Go 时代的路由表/设计规范属历史档案，见 `docs/README.md` 的「历史档案」一节

CI 在每次 push 到 `main` 时构建并推送两个镜像。

---

## 许可

本仓库代码采用 MIT（见 `LICENSE`）。第三方组件与它们的许可列在 `THIRD-PARTY.md`，
其中 musicdl 是 **PolyForm Noncommercial 1.0.0**，只能自用，不要二次分发带它的镜像。

本项目不提供、不托管任何音频内容：曲库来自你自己的文件，在线搜歌只是把第三方
公开接口的结果代理给你，请自行确认使用方式符合当地法律与服务条款。
