# 听屿 · 私人音乐服务

自建音乐服务端：**单二进制、零外部依赖**，自带 Web 播放器、REST API 和 Subsonic 协议，
手机端用音流 / Symfonium / Amperfy / play:Sub 直接连；在线搜歌由可选的 musicdl sidecar 提供。

- Go 标准库实现，`CGO_ENABLED=0`，交叉编译无痛
- 元数据全部自己解析：MP3(ID3v2/v1)、FLAC(Vorbis comment)、M4A/MP4、WAV
- 封面：内嵌 APIC/PICTURE/covr → 同目录 `cover.jpg|folder.jpg|album.jpg` 兜底
- 歌词：内嵌 USLT/LYRICS → 同名 `.lrc` 兜底，网页按时间轴滚动高亮
- 多曲库目录、文件夹浏览、收藏、歌单、播放历史、定时增量扫描
- 浏览器放不了的格式可 `?format=mp3` 走 ffmpeg 实时转码
- 在线搜歌：**边搜边显示**（哪个源先回就先出）、封面/试听/歌词、按关键词搜歌单、整单下载
- 全屏歌词页：封面模糊背景、当前行居中放大、点行跳转
- 自动去重：同一首歌的重复副本只展示质量最好的一份（`/api/tracks?dup=1` 可看全部）

## 快速开始

### Docker（1Panel / 任意 Linux）

唯一的容器入口是仓库里的 **`deploy-tingyu/`**（主程序 + musicdl sidecar 两个服务）：

```bash
# 1. 把源码交叉编译成 Linux 二进制
GOOS=linux GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" \
  -o deploy-tingyu/tingyu-linux-amd64 .
# 2. 数据目录交给容器用户（uid 10001）
cd deploy-tingyu && mkdir -p data && chown -R 10001:10001 data
# 3. 改掉 docker-compose.yml 里的 SY_ADMIN_PASS，然后起服务
docker compose up -d --build
```

镜像里已带 `ffmpeg`（转码）与 `nodejs` + `lxhost/`（洛雪自定义源）。
`docker-compose.yml` 里把 `/opt/music` 换成你的音乐目录（只读挂载），浏览器打开
`http://服务器IP:52100`；账号是 `SY_ADMIN_USER`（默认 `admin`），密码取 compose 里的 `SY_ADMIN_PASS`。

1Panel 建反向代理：域名 → `127.0.0.1:52100`，开 WebSocket，即可走 https；
反代不在私有网段时补 `SY_TRUSTED_CIDRS`。

### 本机

```bash
go build -trimpath -ldflags "-s -w" -o tingyu.exe .
.\tingyu.exe -library "D:\Music" -data ".\data" -addr ":52100"
```

## 配置

| 参数 | 环境变量 | 默认 | 说明 |
|---|---|---|---|
| `-library` | `SY_LIBRARY` | `/music` | 曲库目录，多个用 `;` 分隔 |
| `-data` | `SY_DATA` | `/data` | 索引 / 封面 / 歌词 |
| `-addr` | `SY_ADDR` | `:52100` | 监听地址 |
| `-user` | `SY_ADMIN_USER` | `admin` | 管理员 |
| `-pass` | `SY_ADMIN_PASS` | `admin` | 密码（首次启动写入） |
| `-scan-interval` | `SY_SCAN_INTERVAL` | `0` | 定时增量扫描，如 `30m` |
| `-ffmpeg` | `SY_FFMPEG` | 自动探测 | ffmpeg 路径，用于转码 |
| `-online-url` | `SY_ONLINE_URL` | 空 | musicdl sidecar 地址，如 `http://127.0.0.1:53000` |
| `-online-token` | `SY_ONLINE_TOKEN` | 空 | sidecar 的 `API_TOKEN` |

## API

统一响应 `{"code":0,"message":"ok","data":...}`；鉴权 `Authorization: Bearer <token>`，
`<audio>`/`<img>` 这类不能带头的请求用 `?token=`（登录也会种 cookie，浏览器里可直接用）。

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/auth/login` | `{username, pw}` → `{token}` |
| GET | `/api/stats` | 曲目/专辑/艺术家/总时长/格式分布 |
| GET | `/api/albums` `/api/album/{id}` | 专辑列表 / 详情 |
| GET | `/api/artists` `/api/artist/{id}` | 艺术家 |
| GET | `/api/tracks?albumId=&artistId=&q=&sort=&limit=&offset=` | 曲目 |
| GET | `/api/search?q=` | 歌曲/专辑/艺术家联合搜索 |
| GET | `/api/stream/{id}` | 音频，支持 Range；`?format=mp3&bitrate=256k` 转码；`?download=1` 下载 |
| GET | `/api/cover/{key}` | 封面（长缓存） |
| GET | `/api/lyric/{id}` | LRC 原文 |
| GET/POST | `/api/favorites` `/api/favorite` | 收藏 |
| GET/POST | `/api/playlists` · `/api/playlist/{id}` | 歌单增删改查 |
| GET/POST | `/api/history` | 播放历史 |
| POST/GET | `/api/scan` `/api/scan` | 触发 / 查询扫描进度 |
| GET | `/api/library/roots` · POST/DELETE 同名 | 多曲库目录管理 |
| GET | `/api/folders?root=&path=` | 按目录浏览（同时列出磁盘上的空目录） |
| GET | `/api/fs/dirs?path=` | 服务器目录浏览（设置页选目录用，带白名单） |
| GET | `/api/online/health` | sidecar 状态 |
| GET | `/api/online/search` | 一次性搜索（兼容用） |
| GET | `/api/online/search/stream` | **流式搜索**，NDJSON，每个源一返回就推一行 |
| GET | `/api/online/playlist/search?q=` | 按关键词搜歌单（不用填 ID） |
| GET | `/api/online/playlist?url=` | 解析歌单曲目 |
| GET | `/api/online/preview?stoken=&source=&id=` | 试听代理（支持 Range） |
| GET | `/api/online/lyric?stoken=&source=&id=` | 在线歌词 |
| POST | `/api/online/download` | 下载到曲库并触发扫描 |

另兼容一批常见别名：`/api/track/list`、`/api/album/list`、`/api/artist/list`、
`/api/lyric/get`、`/api/cover/get`。

## 手机客户端（Subsonic）

| 项 | 值 |
|---|---|
| 服务器 | `http://你的域名:52100` |
| 用户名 / 密码 | `admin` / `admin` |
| 认证 | 明文、`enc:` 或标准 token 均可 |

已实现：`ping`、`getLicense`、`getMusicFolders`、`getIndexes`、`getArtists`、`getArtist`、
`getAlbumList2`、`getAlbum`、`getSong`、`search3`、`getStarred2`、`star/unstar`、`scrobble`、
`stream`、`download`、`getCoverArt`、`getLyrics`、`getPlaylists`、`getPlaylist`、
`createPlaylist`、`updatePlaylist`、`deletePlaylist`、`getScanStatus`、`startScan`。
默认 XML，`f=json` 返回 JSON（顶层带 `subsonic-response`）。

## 在线搜歌（musicdl sidecar）

主服务不内置任何第三方音源解析，只做代理；sidecar 独立部署、可随时替换：

```
GET  /healthz
GET  /search?q=稻香&sources=netease,qq,kugou&limit=20
POST /download {"source":"netease","id":"...","token":"...","name":"稻香","singer":"周杰伦","album":"魔杰座"}
```

`token` 是 sidecar 给每首搜索结果的短期凭据（内部映射到 musicdl 的 SongInfo，直链有时效）；
没有 token 时 sidecar 会按 name+singer 重搜一次再下载。

sidecar 实现见 `online/`（Python + musicdl），Docker 方式启动后把 `SY_ONLINE_URL`
指向它即可。下载目录要与 `SY_LIBRARY` 指向同一位置（同一个 volume），
下载完成主服务会自动触发增量扫描。

> **许可**：musicdl 采用 PolyForm Noncommercial 1.0.0，仅限自用；不要把带 musicdl 的镜像对外分发。

### 可播性探测（v1.0.9）

搜索结果渲染完成后，前端会把这一批条目丢给 `POST /api/online/probe` 批量探活，
避免「点了试听等 20 秒，最后报错」：

```
POST /api/online/probe
{"budget":12,"items":[{"key":"<token 或 source:id>","token":"...","source":"netease","id":"..."}]}
→ {"items":[{"key":"...","playable":true,"definitive":true,"size":7922925,"ctype":"audio/mpeg","ms":23}]}
```

判定规则（sidecar 侧 `probe_song`）：

| 情况 | 结论 |
|---|---|
| 上游 200/206 且 `Content-Type` 是音频、能读出字节 | 可播 |
| 返回 `text/html`、`json`、`xml` | 不可播（多为错误页/防盗链） |
| 总长度 < `PROBE_MIN_BYTES`（默认 200KB） | 不可播（试听片段，如酷我 185KB 固定片段） |
| 上游 4xx/5xx、连接失败 | 不可播 |
| 到预算还没解析出来 | 不可播 + `definitive:false`（不进缓存，下次重试） |

界面表现：不可播的整行压暗、按钮禁用、大小列标红「不可播」并带原因；
确认过的结果在 Go 侧缓存 10 分钟（`probeCacheTTL`），重复搜索不再重复探测。

可调参数（sidecar 环境变量）：`PROBE_MIN_BYTES`（碎片阈值）、`PROBE_TTL`（缓存秒数）、
`PROBE_WORKERS`（并发数）；批量预算由请求里的 `budget` 控制（3–30 秒，默认 12）。

> 多词关键词（如「晴天 周杰伦」）在 musicdl 的酷我/网易上会走很慢的模糊匹配
> （实测 25s 超时），sidecar 在检索前会把空白压平（「晴天周杰伦」），实测可稳定出结果。

### 下载后自动补全（v1.0.10）

下载落盘后会顺手做两件事，都是为了「换个客户端也能看到封面和歌词」：

1. **同名 `.lrc`**：调 sidecar 的 `/lyric` 取歌词，写到音频同目录的同名 `.lrc`。
   已有非空 `.lrc` 时**不覆盖**（尊重用户手改的歌词）。
2. **内嵌封面**：把搜索结果里的封面图取下来，用 ffmpeg 以 `attached_pic` 写进音频文件
   （mp3/flac/m4a/mp4/aac；ape/wma/dsf/wav 跳过，避免把容器搞坏）。

两者都是可选增强：失败只影响这一步，不影响下载结果；返回体里用 `lyric` / `cover`
两个布尔字段告诉前端补了什么。写文件前会校验路径在曲库根目录内（`underLibrary`），
不会往系统目录写东西。

> 内嵌封面依赖 ffmpeg。容器镜像已内置；裸机部署时把 ffmpeg 放进 `PATH` 或设 `SY_FFMPEG`。
> 没有 ffmpeg 时只写 `.lrc`，封面跳过。

### 官方 App 显示修正 + 播放不再先取链 + 服务端日志入口（v1.2.10）

1. **时间戳一律给秒**。客户端拿到时间戳会自己 ×1000 变毫秒，以前兼容层给的是
   毫秒，「歌曲信息」里的添加日期就溢出成 `58917-08-12`。曲目、专辑、歌单、
   播放历史、写任务的 `createdAt/addedAt/updatedAt` 全部改成秒；`duration`
   仍是毫秒、`bitrate` 仍是 bps（这两个客户端按毫秒/kbps 解释）。
2. **`track/metadata` 的曲目对象补顶层 `channels`**。声道数以前只写在
   `audioSpec` 里，而客户端「歌曲信息」读的是曲目对象本身，于是整行显示 `-`。
3. **老数据补建「在线曲目 → 本地文件」映射**。早期下载流程没把源/在线 id 记进
   `onlineRefs`，这些曲目播放时仍要先去取链（2~3 秒）才回落到本地。现在启动时按
   「标题 + 歌手」唯一匹配补建一次（同名多首就跳过，不猜），实测首字节 4ms。
4. **新增 `GET /api/logs?tail=N`**（仅管理员，上限 2000 行），设置 →
   日志与诊断 多了「查看服务端日志」，直接看 `-log-file` 的尾部，不用再登 NAS。

### 自定义源按成功率自动排序 + 在线歌单本地优先（v1.2.9）

同一音乐源可以启用多个洛雪脚本，之前只按手动排的 `rank` 依次试。现在每个
（脚本, 源）组合都会累计取链战绩，**顺序先看成功率、再看 `rank`**：

1. 每次取链成功/失败都记一次（`ok` / `fail`），存在 `lx/index.json` 的 `stats` 里。
2. 排序用拉普拉斯平滑的成功率 `(ok+1)/(ok+fail+2)`：新脚本落在 0.5（排在已验证可用的
   后面、已验证失败的 `0/4→0.17` 前面），`76/80` 会压过只试过一次的 `1/1`。
3. 设置页的「优先顺序」直接显示每个脚本的成功率；**上移/下移会清掉该源战绩**，
   让手动顺序立刻生效（否则成功率高的脚本会马上把刚拖下去的顶回来）。

在线歌单里的虚拟曲目下载过之后，**播放改走本地文件**：下载完成时把
「源 + 在线 id → 落盘路径」记进 `library.json` 的 `onlineRefs`，播放时同源同 id
命中且文件还在就直接发本地字节（Range / 转码 / 离线全部照旧），文件被删掉则回落到
在线取流。只认同源同 id，不按标题猜，避免放错歌。

## 飞牛官方 App / 第三方客户端接入（官方协议兼容层，v1.1.0）

除了 Subsonic，听屿还实现了飞牛音乐的**官方 Web API**（`/music/api/v1/*`），
所以官方 App 与第三方客户端（如 seasonyuu/FnMusic）可以直接把它当 NAS 音乐服务连。

| 项 | 说明 |
|---|---|
| 基址 | `https://你的域名/music`（客户端填这个；必须 HTTPS） |
| 登录 | `POST /music/api/v1/user/password-login`，密码字段是 **SHA-256 十六进制**；返回 `data.userToken`，同时下发 Cookie `music-token` |
| 鉴权 | 认 `Cookie: music-token`、`Authorization: Bearer`、`?token=`；`authx` 签名不校验（服务端宽松） |
| 响应 | `{code,msg,data}`，`code==0` 才算成功；未登录返回 401 |
| 已实现 | `initialization/state`、`sys/config`、`user/me`、`shared-library/list|detail|create|edit|delete|scan|scan-all`、`task/list|cancel|retry`、`track/list`、`track/metadata`、`track/stream`(Range/206)、`track/transcode` + `track/hls/{guid}/preset.m3u8`、`album/*`、`artist/*`、`playlist/list|detail|batch-detail|create|edit|add-track|remove-track|delete|purge-track|purge-track-count`、`track/album-detail/list`、`track/artist-detail/list`、`track/playlist-detail/list`、`search/track|album|artist|playlist|suggest`、`search/index/rebuild`、`lyric/list`、`static/cover`、`favorite-track/list|create|delete`、`play-history/list`、`event/report`、`app-center/authed-dir/list|sub/list` |
| 未实现 | 歌单封面上传（`static/cover/playlist`，multipart）、文件夹视图写操作（`folder-view/delete|recover`）、NAS OAuth |

**标准音质（HLS）**：`POST track/transcode` 会让 ffmpeg 现场切 fMP4 分片（libopus / 48kHz / 双声道，
10 秒一片，`-hls_playlist_type event` 便于边转边播），清单走 `GET track/hls/{guid}/preset.m3u8`，
分片同目录取；播放期间每 10 秒 `transcode/heartbeat` 续期，90 秒无心跳自动回收并清盘，
`transcode/quit` 立即结束。转码产物落在 `SY_DATA/hls/`，不占曲库目录。

自测脚本（模拟官方客户端的 authx 签名与 DTO 形状）：

```bash
python tools/compat_probe.py http://127.0.0.1:52100 admin 你的密码
# 期望 PASS=49 FAIL=0（含歌单写生命周期、库目录增删、HLS 清单与分片）
```

手机接入步骤：

1. 在前面挂一层反向代理做 HTTPS（1Panel / nginx + 证书）——程序本身只监听明文 HTTP，不自签也不内置 TLS；
2. 官方 App / 第三方客户端里选「自定义地址」，填 `https://你的域名/music`；
3. 用听屿的账号密码登录（服务端自动把明文密码比对成 SHA-256）。

> 注意：官方 App 的「标准音质」会请求 `track/transcode` + HLS，这一层还没做，
> 目前请把 App 音质设为「原始/高」，否则该档位会失败。

## 测试

```bash
go test ./...                      # 解析器 + API + Subsonic + 在线代理（含合成音频素材）
node tools/browser_check.mjs http://127.0.0.1:52100   # 真实 Chrome 冒烟：登录/播放/截图/控制台报错
```

浏览器脚本用 CDP 直连本机 Chrome，无第三方依赖，截图落在 `shots/`。

## 已知边界

- 转码依赖 ffmpeg（Docker 镜像已内置）；不装则 APE/WMA/DSF 只能下载不能网页播放。
- 扫描是单飞 + 增量（size/mtime 未变即跳过）；首次全量受磁盘 IO 限制。
- 曲库目录只读挂载，服务不会写入/删除任何音频文件；删除目录只影响索引。
- Subsonic token 认证需要明文种子，`library.json` 的 `enc` 字段是 base64(密码)；
  介意的话清空该字段，客户端改用明文认证。
