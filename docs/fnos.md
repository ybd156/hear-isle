# FNOS 兼容层

> 本文件合并自原 `fnos.md`（客户端行为规格）与 `fnos.md`（端点验收记录）。

---

# FNOS 音乐服务 API 兼容层规格

> 目标：听屿（Rust 重写版）同时提供两套对外接口——
> 1. **听屿原生 API** `/api/*`（126 条路由，冻结，供听屿自己的前端使用）
> 2. **FNOS 兼容 API** `/music/api/v1/*`（45 个端点，新增，供飞牛音乐 App 直接接入）
>
> 两套接口共用同一套领域模型与存储，FNOS 层只做协议适配，不含独立业务逻辑。
>
> 规格来源：`kuilei0926/FeiNiuMusic` 客户端源码（Dart），已落盘 `D:\Documents\飞牛音乐\docs/reference/fnos-app\`。
> 该客户端是「飞牛音乐 App」的第三方实现，其调用的就是 NAS 原生音乐服务的真实协议。

---

## 1. 传输与认证

### 1.1 请求头

| 场景 | 请求头 |
|---|---|
| 普通请求 | `Cookie: music-token=<token>` |
| 中继模式 | `Cookie: music-token=<token>; mode=relay` |
| 带安全码 | 追加 `x-access-code: base64(utf8(code))`、`x-access-source: app` |

- 认证**不是** Bearer token，必须用 Cookie。
- `mode=relay` 表示经飞牛中继（FN Connect）转发，服务端据此校验来源。
- 静态资源（封面、音频流、HLS 分片）同样需要带 Cookie，客户端用独立的 `imageAuthHeaders()` 构造。

### 1.2 baseUrl 约定

- 客户端填写的服务器地址可能是 `http://host:port` 或 `http://host:port/music/api/v1`。
- 客户端会用 `replaceAll(RegExp(r'/music/api/v1/*$'), '')` 剥掉后缀，再拼 `/music/api/v1` 前缀。
- 因此服务端必须把全部业务端点挂在 `/music/api/v1` 下，且能容忍末尾斜杠。

### 1.3 重定向

- 客户端 `followRedirects=false`，手动跟随 3xx（最多 5 跳，同 URL 自循环即终止）。
- 音频流 `/track/stream` 可能 302 到网盘 CDN：
  - **同源**跳转（scheme+host+port 全等）→ 保留 `music-token` Cookie
  - **跨主机**跳转 → 剥离 Cookie（第三方 CDN 用自身签名鉴权）
- 服务端若做反向代理，需保证同源跳转不会把 HTTPS 请求 302 回自身（客户端会判定为死循环并报错）。

### 1.4 登录

```
POST /music/api/v1/user/password-login
Content-Type: application/json

{
  "username": "string",
  "password": "<sha256(明文密码) 的 64 位小写 hex>",
  "deviceId": "<32 位 hex>"
}
```

响应：

```json
{
  "code": 0,
  "msg": "",
  "data": {
    "userToken": "<token，客户端写入 Cookie music-token>",
    "user": { "name": "string", "guid": "string", "role": "string" }
  }
}
```

- 密码**不是明文**传输，客户端先做 SHA-256 再提交。
- 业务码 **120001** = 账号或密码错误（服务端 `msg` 为英文，客户端会替换成中文提示）。
- 登录请求本身不携带有效 token；中继模式下需带 `Cookie: mode=relay`。

### 1.5 会话失效

客户端把以下三种情况判定为会话失效，触发静默重登或强制登出：

1. HTTP 401
2. 业务 `code == 401`
3. `msg` 包含 `invalid token`（大小写不敏感）

服务端实现时建议统一用 `{"code":401,"msg":"invalid token"}` + HTTP 200，与客户端兼容性最好。

---

## 2. 响应封装

### 2.1 统一信封

```json
{ "code": 0, "msg": "", "data": <T> }
```

- `code == 0` 为成功，非 0 一律视为业务失败。
- `msg` 为失败原因（可能为空，客户端会回退到本地兜底文案）。

### 2.2 分页

```json
{ "code": 0, "msg": "", "data": { "list": [...], "total": 123, "sort": "optional" } }
```

- `size = -1` 表示「一次返回全部」，服务端需支持（歌单/收藏列表默认用 `-1`）。
- **例外**：`/album/list-all`、`/artist/list-all` 返回 `data:{ "list": [...] }`，**没有 `total`**。

### 2.3 数值宽容

客户端对数值字段做了宽容解析（`_toInt`）：字符串数字、`"2024-01-01"` 形式的日期都会被 `int.tryParse` 处理。服务端返回数字即可，但不要返回 `null` 以外无法解析的类型。

---

## 3. 领域模型（JSON 字段名即契约）

### 3.1 Track

```json
{
  "guid": "string",
  "title": "string",
  "coverId": "string|null",
  "year": 0,
  "discNo": 0,
  "trackNo": 0,
  "duration": 0,
  "isCue": false,
  "createdAt": 0,
  "updatedAt": 0,
  "album": { Album },
  "artists": [ { Artist } ],
  "isFavorite": false,
  "hasLyric": false,
  "audioSpec": { AudioSpec },
  "isrc": "string|null",
  "genres": [ { Genre } ],
  "accessStatus": 0
}
```

- `duration` 单位：**秒**。
- `createdAt` / `updatedAt`：**秒**级 Unix 时间戳（FnMusic 客户端用
  `Instant.ofEpochSecond(createdAt)` 渲染「添加日期」；发毫秒会变成五万年后的
  日期）。`duration` 与 `audioSpec.duration` 仍是毫秒，`audioSpec.bitrate` 是 bps。
- `accessStatus == 3` 表示音频文件失效/已删除（歌单里显示为灰）。客户端还会兼容 `audioFileDeleted` / `isAudioFileDeleted` / `audio_file_deleted` 三个旧字段，服务端只需返回 `accessStatus`。
- `hasLyric` 可为 `null`（未知）。

### 3.2 AudioSpec

```json
{
  "bitDepth": 24,
  "sampleRate": 96000,
  "channel": 2,
  "bitrate": 1411200,
  "codec": "flac",
  "format": "flac",
  "duration": 0,
  "size": 0,
  "path": "string|null"
}
```

- `bitrate` 单位 bps，`size` 单位字节。

### 3.3 Album / Artist / Playlist / Genre

```json
// Album
{ "guid": "", "name": "", "coverId": null, "releaseDate": 0, "trackCount": 0, "createdAt": 0 }
// Artist
{ "guid": "", "name": "", "coverId": null, "trackCount": 0, "albumCount": 0 }
// Playlist
{ "guid": "", "name": "", "coverId": null, "trackCount": 0, "createdAt": 0, "updatedAt": 0 }
// Genre
{ "guid": "", "name": "", "coverId": null, "trackCount": 0, "createdAt": 0, "updatedAt": 0 }
```

### 3.4 Lyric

```json
{ "guid": "", "content": "<LRC 文本>", "isLRC": true, "offset": 0 }
```

歌词列表响应：`data: { "list": [Lyric], "preferred": "<lyric guid>" }`

### 3.5 漫游

```json
// RoamTrack
{ "roamId": "string", "track": { Track } }

// GET /track/roam-start → data
{ "current": RoamTrack, "next": RoamTrack|null }

// GET /track/roam-next → data
{ "previous": RoamTrack|null, "current": RoamTrack|null, "next": RoamTrack|null }
```

### 3.6 搜索结果

`SearchTrack = Track + { "score": 0.0 }`

### 3.7 coverId 命名约定

带类型前缀：`track_<guid>`、`album_<guid>`、`artist_<guid>`、`playlist_<guid>`。

客户端 `deriveCoverGuid()` 会剥掉前缀得到裸 guid（编辑歌曲时提交 `coverGUID` 用）。服务端上传封面后应返回带前缀的 coverId。

---

## 4. 端点清单（45 个）

前缀统一 `/music/api/v1`。所有端点都需认证（除登录）。

### 4.1 认证

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| POST | `/user/password-login` | body `{username,password,deviceId}` | `{userToken, user{}}` |

### 4.2 曲目

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/track/list` | `page,size,sort?` | `{list:[Track],total,sort}` |
| GET | `/track/genre-detail/list` | `genreGUID,page,size,sort?` | 同上 |
| GET | `/track/album-detail/list` | `albumGUID,page,size` | 同上 |
| GET | `/track/artist-detail/list` | `artistGUID,page,size,sort?` | 同上 |
| GET | `/track/playlist-detail/list` | `playlistGUID,page,size` | 同上 |
| GET | `/track/metadata` | `guid` | `{track:Track, audioSpec:{}}` |
| POST | `/track/metadata` | body（见下） | — |
| GET | `/track/stream` | `guid` | **音频字节流**（可 302） |
| POST | `/track/transcode` | body `{guid, output{}}` | `{url:"相对路径"}` |
| POST | `/track/transcode/quit` | body `{guid}` | — |
| POST | `/track/transcode/heartbeat` | body `{guid, timestamp}` | — |
| GET | `/track/roam-start` | `deviceId` | `{current, next?}` |
| GET | `/track/roam-next` | `deviceId, relativeRoamId` | `{previous?,current?,next?}` |

`POST /track/metadata` body：

```json
{
  "guid": "",
  "title": "",
  "album": { "guid": "", "name": "" },
  "artistGUIDs": ["..."],
  "genreGUIDs": ["..."],
  "coverGUID": "",
  "coverId": "",
  "discNo": 0,
  "trackNo": 0,
  "year": 0
}
```

`POST /track/transcode` body：

```json
{ "guid": "", "output": { "codec": "opus|mp3|flac", "channel": 2, "bitrate": 320 } }
```

- `bitrate` **仅在 codec=flac 时传**（客户端注释：mp3/opus 带 bitrate 会显著劣化音质）。
- 返回 `data.url` 通常是相对路径，以 `/music/api/v1` 开头；客户端会拼上 baseUrl。
- 转码会话需要客户端周期性 `heartbeat`（`timestamp` 必须非零），切歌/停止时 `quit` 释放。

### 4.3 专辑

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/album/list` | `page,size,sort?` | `{list:[Album],total,sort}` |
| GET | `/album/list-all` | — | `{list:[Album]}` **无 total** |

### 4.4 歌手

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/artist/list` | `page,size` | `{list:[Artist],total}` |
| GET | `/artist/list-all` | — | `{list:[Artist]}` **无 total** |
| POST | `/artist/create` | body `{name, coverId?}` | `Artist`（含新 guid） |

### 4.5 风格

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/genre/list` | `page,size,sort?` | `{list:[Genre],total,sort}` |

### 4.6 歌单

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/playlist/list` | `page,size`（`size=-1` 全量） | `{list:[Playlist],total}` |
| POST | `/playlist/create` | body `{name, coverId?}` | `Playlist` |
| POST | `/playlist/delete` | body `{guid}` | — |
| POST | `/playlist/edit` | body `{guid, name?, coverId?}` | — |
| POST | `/playlist/add-track` | body `{guid, trackGUIDs:[...]}` | — |
| POST | `/playlist/remove-track` | body `{guid, trackGUIDs:[...]}` | — |
| GET | `/playlist/purge-track-count` | `guid` | `{total: n}` |
| POST | `/playlist/purge-track` | body `{guid}` | — |

- `purge-track-count` **只查数量**，`purge-track` 才真正删除失效曲目。两者必须都实现，否则客户端的「清除无效歌曲」提示数字为 0。

### 4.7 收藏

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| POST | `/favorite-track/create` | body `{trackGUID}` | — |
| POST | `/favorite-track/delete` | body `{trackGUID}` | — |
| GET | `/favorite-track/list` | `page,size,sort?`（`size=-1` 全量） | `{list:[Track],total}` |

### 4.8 歌词

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/lyric/list` | `trackGUID` | `{list:[Lyric], preferred}` |

客户端取首选歌词：先按 `preferred` 匹配 guid，否则取 `list[0]`。

### 4.9 搜索

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/search/track` | `q,page,size` | `{list:[SearchTrack],total}` |
| GET | `/search/album` | `q,page,size` | `{list:[Album],total}` |
| GET | `/search/artist` | `q,page,size` | `{list:[Artist],total}` |

### 4.10 播放历史

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/play-history/list` | `page,size` | `{list:[Track],total}` |
| POST | `/play-history/delete` | body `{trackGUIDs:[...]}` | — |

### 4.11 封面与静态资源

| 方法 | 路径 | 参数 | 说明 |
|---|---|---|---|
| GET | `/static/cover` | `coverId, size, t?` | 返回图片字节；`t` 为 cache busting 时间戳 |
| POST | `/static/cover/track` | multipart 字段 `file` | 返回 `{coverId}` |
| POST | `/static/cover/playlist` | multipart 字段 `file` | 返回 `{coverId}` |
| GET | `/music/static/assets/img/playlist-covers/{1,2,3,4}.png` | — | **注意无 v1 前缀**，内置随机封面素材 |

- 封面请求统一尺寸 `size=800`（客户端全局常量），服务端可按 size 缩放，也可忽略 size 返回原图。

### 4.12 文件夹 / 共享库

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| GET | `/shared-library/list` | — | `{...}`（文件夹树） |
| GET | `/folder-view/list` | `parentPath` | `{...}`（该目录下文件夹+曲目） |
| POST | `/folder-view/delete` | body `{folderPaths:[], isPermanent:bool, trackGUIDs:[]}` | — |

- 按曲目 GUID 删除时 `folderPaths` 传空数组。
- `isPermanent=true` 会删除 NAS 上的物理文件。

### 4.13 事件上报

| 方法 | 路径 | 参数 | 返回 data |
|---|---|---|---|
| POST | `/event/report` | body `{events:[{eventType, occurredAt, payload}]}` | — |

`eventType` 已知值：`track_play`；`payload: {trackGUID}`。上报失败不影响播放（客户端吞异常）。

---

## 5. 实现约定（Rust 侧）

### 5.1 分层

```
crates/tingyu-server
  ├── api/            # 听屿原生 /api/*（126 条，已冻结）
  ├── compat/         # 本规格：/music/api/v1/*（45 条）
  │     ├── auth.rs       # password-login、Cookie 提取、会话失效
  │     ├── envelope.rs   # {code,msg,data} 序列化 + 分页包装
  │     ├── track.rs      # list/detail/metadata/stream/transcode/roam
  │     ├── catalog.rs    # album/artist/genre/search
  │     ├── playlist.rs   # CRUD + purge
  │     ├── favorite.rs
  │     ├── lyric.rs
  │     ├── static_cover.rs
  │     ├── folder.rs
  │     └── event.rs
  └── domain/         # 与 api/ 共用的领域模型与仓储
```

- `compat/` 只做协议适配：把 FNOS 的请求参数映射到 domain service，把 domain 模型映射成 FNOS JSON。**不重复实现业务规则**。
- 两套接口共用同一份 Track/Album/Artist/Playlist 存储，`isFavorite`、`accessStatus`、`trackCount` 等冗余字段由 domain 层维护。

### 5.2 认证中间件

- 从 `Cookie` 头解析 `music-token`；同时解析 `mode=relay` 标记。
- 校验 `x-access-code`（若服务端启用了安全码）：base64 解码后与配置比对。
- 失败统一返回 `{"code":401,"msg":"invalid token"}` + HTTP 200。
- 登录端点不走此中间件。

### 5.3 音频流

- `GET /track/stream?guid=` 需支持 `Range` 请求（客户端播放器会分段拉取）。
- 若音频存放在网盘/远程存储，可 302 到 CDN；跨主机跳转时客户端会剥离 Cookie，因此 CDN URL 必须自带签名。
- 本地文件直接返回字节流，带 `Content-Type`（`audio/flac`、`audio/mpeg` 等）、`Content-Length`、`Accept-Ranges: bytes`。

### 5.4 转码

- 会话表：`guid → {codec, channel, bitrate, created_at, last_heartbeat}`。
- `heartbeat` 更新 `last_heartbeat`；超时（建议 60s）由后台任务清理。
- 输出 HLS（`.m3u8` + 分片），URL 以 `/music/api/v1` 开头，客户端会拼 baseUrl。
- `quit` 立即释放并删除临时分片。

### 5.5 兼容性红线

以下行为一旦偏离，飞牛音乐 App 会直接不可用：

1. 认证必须是 `Cookie: music-token=`，不能改成 Authorization。
2. 响应必须是 `{code,msg,data}` 信封，`code==0` 表示成功。
3. 登录密码是 **SHA-256 hex**，不是明文。
4. 业务码 120001 必须用于「账号密码错误」。
5. 分页字段必须是 `list` / `total`（不是 `items` / `count`）。
6. `accessStatus==3` 必须表示音频失效。
7. `/album/list-all`、`/artist/list-all` 的 `data` 里不能塞 `total`（客户端按无分页解析，多字段无害但不要改变 `list` 位置）。
8. `size=-1` 必须支持全量返回。
9. 封面 URL 参数是 `coverId` / `size` / `t`。
10. `/static/cover` 等静态资源同样需要 Cookie 认证。

---

## 6. 与听屿原生 API 的关系

| 维度 | 听屿原生 `/api/*` | FNOS 兼容 `/music/api/v1/*` |
|---|---|---|
| 消费者 | 听屿自己的前端 | 飞牛音乐 App |
| 认证 | 现有 JWT/Session（冻结不变） | `music-token` Cookie |
| 信封 | 现有 `{code,message,data}`（冻结不变） | `{code,msg,data}` |
| 分页 | 现有字段（冻结不变） | `{list,total,sort}` |
| 端点 | 126 条（冻结） | 45 条（新增） |
| 业务逻辑 | domain 层 | **复用同一 domain 层** |

两套接口**并存**，互不影响。FNOS 层是纯适配器。

---

## 7. 验证清单

实现完成后逐项验证（可用 `curl` 或集成测试）：

- [ ] `POST /music/api/v1/user/password-login` 用 SHA-256 密码登录成功，返回 `userToken`
- [ ] 带 `Cookie: music-token=<token>` 请求 `/track/list?page=1&size=50` 返回分页
- [ ] 不带 Cookie 请求任意端点返回 `code:401`
- [ ] `size=-1` 返回全量
- [ ] `/album/list-all` 的 `data` 只有 `list`
- [ ] `GET /track/stream?guid=` 支持 Range，返回 206
- [ ] `POST /track/transcode` 返回 `data.url`，`heartbeat` 续期成功，`quit` 后分片清理
- [ ] `accessStatus=3` 的曲目在歌单详情里正确标记
- [ ] `GET /static/cover?coverId=track_xxx&size=800` 返回图片
- [ ] `POST /static/cover/track` multipart 上传返回 `{coverId:"track_<guid>"}`
- [ ] `POST /playlist/purge-track-count` 与 `/purge-track` 数量一致
- [ ] `GET /lyric/list` 的 `preferred` 指向 `list` 内某个 guid
- [ ] 跨主机 302 时不回传 `music-token`（安全）

---

# 附录：端点验收记录（fnos-compat-acceptance）

# FNOS 音乐 API 兼容层 —— 验收记录（t8）

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
> Rust 实现见 `rust/crates/tingyu-server/src/compat/fnos/`，越权对照见 `docs/security.md`。

- 模块：`rust/crates/tingyu-server/src/compat/fnos/`（11 个文件 / 2,711 行）
- 规格：`docs/fnos.md`（45 端点 + 数据结构 + 认证 + 语义）
- 判据来源：**本文件所有 `code`/字节数/HTTP 状态均为真实请求实测**，不是在文档里推算的
- 构建：`cargo build -p tingyu-server --offline` → `Finished dev profile`（44 warnings / 0 error）
- 测试：`cargo test -p tingyu-server --offline` → **44 passed / 0 failed**
- 路由探测：把 spec 的 45 行端点表解析成 method+URL 逐个请求，判据「响应里是否出现 `no such endpoint`」→ **45/45 命中，缺失 0**

## 1. 逐端点实测（45 + 1 个别名，共 46 条）

说明：`code` 为 FNOS 信封里的业务码（`0` 成功）；接口一律 `{code,msg,data}`，与听屿原生 `/api/*` 的 `{code,message,data}` 是两套，不混用。

| 端点 | code | 响应片段 |
| --- | --- | --- || POST `/user/password-login` | 0 | `{"code":0,"data":{"user":{"guid":"8c6976e5b5410415","name":"admin","role":"admin"},"userToken":"f6df32df09e9298515729c5f7ad395fbdd867a14a4a7de4c089e1f…` |
| GET `/track/list?page=1&size=50` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"6b5daf0cf43b2adf","name":"未知专辑","releaseDate":0,…` |
| GET `/track/genre-detail/list` | 0 | `{"code":0,"data":{"list":[],"sort":"default","total":0},"msg":""}` |
| GET `/track/album-detail/list` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"6b5daf0cf43b2adf","name":"未知专辑","releaseDate":0,…` |
| GET `/track/artist-detail/list` | 0 | `{"code":0,"data":{"list":[],"sort":"default","total":0},"msg":""}` |
| POST `/playlist/create` | 0 | `{"code":0,"msg":"","data":{"guid":"pld9d203ecb65ee66a"}}` |
| GET `/track/playlist-detail/list` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"6b5daf0cf43b2adf","name":"未知专辑","releaseDate":0,…` |
| GET `/track/metadata` | 0 | `{"code":0,"data":{"audioSpec":{"bitDepth":16,"bitrate":96,"channel":1,"codec":"flac","duration":3,"format":"flac","path":"C:\\Users\\Z\\AppData\\Local…` |
| POST `/track/metadata` | 0 | `{"code":0,"data":{"track":{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"6b5daf0cf43b2adf","name":"Demo","releaseDate":20…` |
| GET `/track/stream?guid=…` (Range 0-255) | HTTP 206 | `bytes 0-255/44335 256B audio/flac` |
| POST `/track/transcode` | 0 | `url=/music/api/v1/track/transcode/stream?sid=tc77ad191d2d3e0cbf` |
| POST `/track/transcode/heartbeat` | 0 | `{"code":0,"data":{"renewed":1},"msg":""}` |
| GET `/track/transcode/stream?sid=…` | HTTP 200 | `72768B audio/mpeg head=ID3` |
| POST `/track/transcode/quit` | 0 | `{"code":0,"data":{"released":1},"msg":""}` |
| GET `/track/roam-start?deviceId=…` | 0 | `current.roamId=2b47fe37c22c7cf6@1797196675976` |
| GET `/track/roam-next` | 0 | `{"code":0,"data":{"current":{"roamId":"a87be533d23af3e4@1797196675978","track":{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"gu…` |
| GET `/album/list` | 0 | `{"code":0,"data":{"list":[{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":2024,"trackCount":1},{"cover…` |
| GET `/album/list-all` | 0 | `{"code":0,"data":{"list":[{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":2024,"trackCount":1},{"cover…` |
| GET `/artist/list` | 0 | `{"code":0,"data":{"list":[{"albumCount":1,"coverId":null,"guid":"0543a621a5f1f767","name":"A1","trackCount":1},{"albumCount":1,"coverId":null,"guid":"…` |
| GET `/artist/list-all` | 0 | `{"code":0,"data":{"list":[{"albumCount":1,"coverId":null,"guid":"0543a621a5f1f767","name":"A1","trackCount":1},{"albumCount":1,"coverId":null,"guid":"…` |
| POST `/artist/create` | 0 | `{"code":0,"data":{"albumCount":0,"coverId":null,"guid":"arcafaa81baff4a97e","name":"新歌手","trackCount":0},"msg":""}` |
| GET `/genre/list` | 0 | `{"code":0,"data":{"list":[{"coverId":null,"createdAt":0,"guid":"Pop","name":"Pop","trackCount":1,"updatedAt":0}],"sort":"","total":1},"msg":""}` |
| GET `/search/track` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":20…` |
| GET `/search/album` | 0 | `{"code":0,"data":{"list":[{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":2024,"trackCount":1}],"total…` |
| GET `/search/artist` | 0 | `{"code":0,"data":{"list":[{"albumCount":1,"coverId":null,"guid":"0543a621a5f1f767","name":"A1","trackCount":1}],"total":1},"msg":""}` |
| GET `/playlist/list` | 0 | `{"code":0,"data":{"list":[{"coverId":null,"createdAt":1797196675000,"guid":"pld9d203ecb65ee66a","name":"验收A","trackCount":1,"updatedAt":1797196675000}…` |
| POST `/playlist/edit` | 0 | `{"code":0,"data":{"coverId":null,"createdAt":1797196675000,"guid":"pld9d203ecb65ee66a","name":"验收A2","trackCount":1,"updatedAt":1797196675000},"msg":"…` |
| POST `/playlist/add-track` | 0 | `{"code":0,"data":{"added":0},"msg":""}` |
| POST `/playlist/remove-track` | 0 | `{"code":0,"data":{"removed":1},"msg":""}` |
| GET `/playlist/purge-track-count` | 0 | `{"code":0,"data":{"total":1},"msg":""}` |
| POST `/playlist/purge-track` | 0 | `{"code":0,"data":{"removed":1},"msg":""}` |
| POST `/playlist/delete` | 0 | `{"code":0,"data":null,"msg":""}` |
| POST `/favorite-track/create` | 0 | `{"code":0,"data":null,"msg":""}` |
| GET `/favorite-track/list` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":20…` |
| POST `/favorite-track/delete` | 0 | `{"code":0,"data":null,"msg":""}` |
| POST `/event/report` | 0 | `{"code":0,"data":{"accepted":1},"msg":""}` |
| GET `/play-history/list` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"album":{"coverId":null,"createdAt":1797196627000,"guid":"a9d421af35f82605","name":"Demo","releaseDate":20…` |
| POST `/play-history/delete` | 0 | `{"code":0,"data":{"removed":1},"msg":""}` |
| GET `/lyric/list` | 0 | `{"code":0,"data":{"list":[{"content":"[00:00.00]第一行\r\n[00:03.00]第二行\r\n\r\n","guid":"2b47fe37c22c7cf6","isLRC":true,"offset":0}],"preferred":"2b47fe3…` |
| POST `/static/cover/track` (multipart) | 0 | `{"code":0,"data":{"coverGUID":"v3cc4496d9a35da4120d19ad7f9623c3","coverId":"track_2b47fe37c22c7cf6"},"msg":""}` |
| POST `/static/cover/playlist` (multipart) | 0 | `{"code":0,"data":{"coverGUID":"v3cc4496d9a35da4120d19ad7f9623c3","coverId":"playlist_pld9d203ecb65ee66a"},"msg":""}` |
| GET `/static/cover?coverId=track_…&size=800` | HTTP 200 | `408B image/png cache=public, max-age=604800, immutable` |
| GET `/music/static/assets/img/playlist-covers/1.png` | HTTP 200 | `70B image/png` |
| GET `/shared-library/list` | 0 | `{"code":0,"data":{"list":[{"accessStatus":0,"name":"C:\\Users\\Z\\AppData\\Local\\Temp\\fnos-smoke","parentPath":"","path":"C:\\Users\\Z\\AppData\\Loc…` |
| GET `/folder-view/list` | 0 | `{"code":0,"data":{"folders":[{"name":"sub","parentPath":"C:\\Users\\Z\\AppData\\Local\\Temp\\fnos-smoke\\music3","path":"sub","trackCount":1,"type":"f…` |
| POST `/folder-view/delete` | 0 | `{"code":0,"data":{"ok":true,"removed":0,"trashed":0,"failed":0,"permanent":false},"msg":""}` |
> `folder-view/delete` 这一行是修复后的复测结果：空数组现在是合法 no-op（`removed:0`），`isPermanent:false` 且带真实目录时会把目录整体移进回收站（实测 `removed:1, trashed:1`，源目录消失，回收站落 3 个条目）；两个键都缺才报 `100001 folderPaths or trackGUIDs required`。

## 2. spec §7 验证清单逐项结果

| # | 清单项 | 结果 | 证据 |
| --- | --- | --- | --- |
| 1 | SHA-256 密码登录返回 `userToken` | 通过 | `code:0`，`userToken` 64 字符，`data.user.role="admin"` |
| 2 | 带 `Cookie: music-token=` 请求 `/track/list?page=1&size=50` 返回分页 | 通过 | `data:{list:[…1 条],total:1,sort:"default"}` |
| 3 | 不带 Cookie 请求任意端点返回 `code:401` | 通过 | 抽查 `/track/list`、`/album/list`、`/static/cover` 均 `code:401` |
| 4 | `size=-1` 返回全量 | 通过 | `size=-1` → `total:2`、`list` 长度 2；`size=1` → `list` 长度 1 |
| 5 | `/album/list-all` 的 `data` 只有 `list` | 通过 | `data` 键集合 = `{list}`，无 `total` |
| 6 | `/track/stream?guid=` 支持 Range 返回 206 | 通过 | `HTTP 206`，`bytes 0-255/44335`，`256B audio/flac` |
| 7 | `transcode` 返回 `data.url`，`heartbeat` 续期，`quit` 后清理 | 通过 | `url=/music/api/v1/track/transcode/stream?sid=tc…`；`heartbeat`→`{renewed:1}`；`quit`→`{released:1}`，之后 `stream` 对该 sid 返回 404 |
| 8 | `accessStatus=3` 的曲目在歌单详情里正确标记 | 通过 | 人为删掉 `inner.flac` 后：`Hello:0 inner:3` |
| 9 | `/static/cover?coverId=track_xxx&size=800` 返回图片 | 通过 | `HTTP 200`，`408B image/png`，`cache=public, max-age=604800, immutable` |
| 10 | `/static/cover/track` multipart 返回 `{coverId:"track_<guid>"}` | 通过 | `{"coverGUID":"v3cc44…","coverId":"track_<guid>"}`；`/static/cover/playlist` 同形状返回 `playlist_<guid>` |
| 11 | `purge-track-count` 与 `purge-track` 数量一致 | 通过 | 计数 `1` → `purge-track` `{removed:1}` → 计数 `0` |
| 12 | `/lyric/list` 的 `preferred` 指向 `list` 内某个 guid | 通过 | `list` 一项，`preferred:true`，其 `guid` 落在 `list` 内 |
| 13 | 跨主机 302 时不回传 `music-token` | 不适用 | 本层从不发 `302`/`Location`（grep `SEE_OTHER\|TEMPORARY_REDIRECT\|StatusCode::FOUND\|Location` 无命中）；音频始终由本地文件流式返回，没有可回传 cookie 的重定向 |

## 3. 认证与协商细节（均已实测）

| 场景 | 结果 |
| --- | --- |
| 原生前端 Cookie/`x-auth-token`/`?token=` 换 FNOS 识别 | 登录同时下发 `ty_token`(原生) 与 `music-token`(FNOS) |
| `Cookie: music-token=…; mode=relay`（中继形态） | `code:0` |
| `x-access-code: base64("code")` + `x-access-source: app` | 配了 `SY_FNOS_ACCESS_CODE` 时必须相等；未配置只校验形态 |
| `x-access-code` 传乱码 | `code:401` |
| `/music/api/v1/`（挂载根） | `{"code":0,"data":{},"msg":""}`，便于 App 探测 |
| 未知端点 | `{"code":404,"msg":"no such endpoint: GET /music/api/v1/nope"}` |
| `/api/*` 未知端点（原生层） | `{"code":404,"message":"接口不存在：GET /api/nope"}` —— 两套信封不串味 |

## 4. 实现决定与已知差异

1. **复用 domain，不重复写逻辑**：所有端点在 `AppState` 的域服务上调用（`st.lib`/`st.coll`/`st.play`/`st.ops`/`st.trash`/`st.upload`），fnos 层只做「FNOS 参数 → 域调用 → FNOS 信封」。
2. **GUID 是带前缀的派生值**：`t<hex12>`/`a<hex12>`/`r<hex12>`/`g<name-hash>`/`pl<hex16>`/`tc<hex16>`，与原生 ID 一一映射，且同一曲目在两种 ID 空间下都可寻址。
3. **`transcode.url` 指向本层 stream**：`/music/api/v1/track/transcode/stream?sid=…`，不暴露 ffmpeg 临时文件路径；`stream` 端按 sid 取会话，未知名 → 404。
4. **`bitrate` 只在 `codec=flac` 时生效**，`mp3`/`aac`/`opus` 走 `-q:a` 质量档（spec 的 `bitrate` 语义只对无损有意义）。
5. **`heartbeat` 的 `guid` 既能传 `sessionId` 也能传 `trackGUID`**（spec 写 `guid` 但没限定语义），`timestamp>0` 才覆盖心跳时间。
6. **`size` 上限 500**（防一次拉全库打爆内存），`size=-1` 不走上限；分页 `page` 从 1 起，`page*size` 越界返回空 `list` + 正确 `total`。
7. **`folder-view/delete` 空数组 = no-op**（客户端可能只带 `isPermanent`），两个键都缺才 `100001`。
8. **`playlist/edit` 只改传入的字段**，未传的 `name`/`comment` 保持不变（否则一次改名会把备注清空）。
9. **`artist/create` 创建的歌手落 sidecar**（`<data>/fnos-artists.json`），因为 core 的 artist 是扫描派生出来的、不能凭空建；`artist/list-all` 会合并 sidecar 与派生集合。
10. **`shared-library/list` 用 `accessStatus:0` + 根目录 `trackCount`**，`parentPath` 为根目录的父路径（App 从这一层往上退出）。
11. **音乐库静态资源** `/music/static/assets/img/playlist-covers/1..4.png`：内置 70B 1×1 PNG（`include_bytes!`），不依赖 `tingyu/web/` 里是否存在该文件。
12. **未覆盖**：spec 之外没有额外端点；`GET /playlist/detail` 不属于 spec（歌单详情走 `/track/playlist-detail/list`），传入会得到 404 —— 这是符合规格的行为，不是缺口。
13. **信封 `msg` 逐字对齐 Go**：成功回 `"ok"`（Go `compat.go:182`：
   `map[string]any{"code": 0, "msg": "ok", "data": data}`），此前 Rust 侧回空串
   是这一层唯一的形状偏差，已修正；错误分支照 Go `compat.go:189`
   （`{"code": code, "msg": msg, "data": nil}`）由调用方给文案，没有固定串。
   前端不读这个字段（`tingyu-web` 走原生 `/api/*` 的 `message`），故无连带改动。

## 5. 系统 / 会话端点（t18 补齐，8 个）

飞牛 App 登录后立刻读这一批；缺任何一条，客户端会落到兜底页并判「音乐应用版本过低」。
实现集中在 `rust/crates/tingyu-server/src/compat/fnos/sys.rs`，路由挂在
`compat/fnos/mod.rs`；形状以 Go `tingyu/compat.go` 为权威，下列行号为 Go 侧出处。

| 方法 | 路径 | 鉴权 | Go 出处 | 返回要点 |
|---|---|---|---|---|
| GET | `/api/v1/check-update` | 公开 | `compat.go:69` | `hasUpdate/needUpdate/forceUpdate=false`、`latestVersion=1.9.9`、`updateType=0`（永远「已最新」） |
| GET | `/music/api/v1/check-update` | 公开 | `compat.go:70` | 同上（客户端两个前缀都会打） |
| GET | `/music/api/v1/initialization/state` | 公开 | `compat.go:80` / 体 `251-286` | `initialized/init`、`state/status=ready`、`progress=100`、`serverVersion`、snake_case 镜像、`server/config` 内嵌版本块 |
| GET | `/music/api/v1/sys/config` | 公开 | `compat.go:81` / 体 `570-619` | 平铺版本键 + `config` + `sysConfig` + `capabilities` + `system{name:"fnOS"}`；`nasOAuth` 必须是对象 |
| GET | `/music/api/v1/sys/info` | 公开 | `compat.go:83` / 体 `468-488` | `server/info/config` = 版本块，`system{...}`，`hardware.platform` |
| GET | `/music/api/v1/settings/server` | 需 token | `compat.go:87` / 体 `553-562` | 版本块 + `name` + `lang/language` + `timezone` + `capabilities` |
| POST | `/music/api/v1/user/logout` | 公开 | `compat.go:88` / 体 `565-568` | `Set-Cookie: music-token=; Path=/; Max-Age=0` + `{"ok":true}` |
| GET | `/music/api/v1/user/me` | 需 token | `compat.go:91` / 体 `731-748` | 用户对象（`guid`/`name`/`role`/`admin`/`permissions`）+ `serverVersion` + snake 镜像 |
| POST | `/music/api/v1/user/check-password` | 需 token | 无路由；函数 `compat.go:689-712` | 64 位 hex 比 sha256 → `{"ok":true}`；错则 `code=120001` |

口径统一由 `sys.rs` 的 `api_version()/media_version()/system_version()/version_code()`
提供，默认 `1.9.9` / `999999999`，可用 `SY_COMPAT_VERSION`、`SY_COMPAT_MEDIA_VERSION`、
`SY_COMPAT_SYSTEM_VERSION` 覆盖（与 Go `compat.go:51-62` 一致）。所有 JSON 响应额外带
`X-Server-Version` / `X-Media-Server-Version` 头（Go `compat.go:176-183`）。

两处刻意不写死假值：

- `initialized` 取「库里是否已有用户」的真实状态，因此 `initialization/state` 真能表达两态；
- `hardware.platform` 取 `std::env::consts::ARCH`（Go 写死 `x86_64`，注释已标行号）。

`check-password` 在 Go 里只有函数没有路由，Rust 侧按 App 实际调用的
`POST /music/api/v1/user/check-password` 挂上，语义照抄 `compatCheckPassword`。

实测（`tools/verify/e2e_acceptance.py` 的 `check_fnos()` 新增 12 条断言）：
`TOTAL=59  PASS=57  FAIL=0  SKIP=2`，其中 `initialized=True state=ready`、
`capabilities.folderView=true`、`hasUpdate=False`、`name=admin`、`name=听屿`、
`timezone=Asia/Shanghai`、`check-password` 正误口令分别 `code=0` / `code=120001`、
两条无 Cookie 均 `code=401`、`logout` 返回 `music-token=; Path=/; Max-Age=0`。

## 6. 复现命令

```powershell
# 1) 构建
$env:CARGO_HOME='D:\AItool\rust\cargo'; $env:RUSTUP_HOME='D:\AItool\rust\rustup'
$env:PATH="D:\AItool\rust\cargo\bin;$env:PATH"
cd D:\Documents\飞牛音乐\rust
cargo build -p tingyu-server --offline
cargo test  -p tingyu-server --offline

# 2) 起一个干净实例（新数据目录，注入曲库根）
$root = Join-Path $env:TEMP 'fnos-smoke'
& D:\AItool\rust\target\debug\tingyu.exe -data "$root\data5" -addr 127.0.0.1:52995 -music "$root\music4"

# 3) 登录拿 FNOS token（密码是 SHA-256 十六进制，不是明文）
$hex = (([System.Security.Cryptography.SHA256]::Create()).ComputeHash(
        [Text.Encoding]::UTF8.GetBytes('admin')) | % { $_.ToString('x2') }) -join ''
curl.exe -s -X POST http://127.0.0.1:52995/music/api/v1/user/password-login `
  -H 'Content-Type: application/json' `
  -d "{`"username`":`"admin`",`"password`":`"$hex`",`"deviceId`":`"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa`"}"

# 4) 带 Cookie 打任意端点
curl.exe -s -H 'Cookie: music-token=<userToken>' "http://127.0.0.1:52995/music/api/v1/track/list?page=1&size=50"
```

## 7. 播放链路 / 库管理 / 任务端点（t28 补齐，27 个）

飞牛 App 在「点开详情页 → 播放 → 管理曲库/任务」这条路上要打的端点。
实现落在 `compat/fnos/` 下按域拆分的模块：`track.rs`（播放与删除）、`catalog.rs`（详情与搜索）、
`collection.rs`（歌单详情）、`folder.rs`（共享库/目录）、`task.rs`（任务）、`hls.rs`（HLS 分片）、
`sys.rs`（授权目录），路由统一挂在 `compat/fnos/mod.rs`。行号为 Go `tingyu/compat.go` 出处。

| 方法 | 路径 | 鉴权（`compat.go` 权威分类） | Go 行号 | Rust 门禁实现 | 返回要点 |
|---|---|---|---|---|
| GET | `/music/api/v1/track/audio-info` | 需 token（`compatAuth`） | `101` / 体 `1117` | `require()`（`mod.rs:389`） | `{guid,track,audioSpec,lossless,streamUrl}`；`audioSpec` 走 `compatAudioSpec` 同款口径（`size`/`bitrate`/`duration` 毫秒、`filePath` 正斜杠、`folderPath`） |
| POST | `/music/api/v1/track/delete` | **ADMIN**（`compatAdmin`） | `102` / 体 `1161` | `require_admin()`（`track.rs:591`） | `{deleted,files,permanent,taskId,successCount,failCount}`；非永久删除进回收站，有删除才重建索引 |
| GET | `/music/api/v1/track/roam-previous` | 需 token | `99` | `require()` | `{previous,current,next,roamId,track}`（`roamId`/`track` 是 `current` 的平铺镜像） |
| GET | `/music/api/v1/track/hls/{guid}/{file}` | 需 token（`compatAuth`，**不是 admin**） | `163` / 体 `2327` | `require()`（`hls.rs:276`） | `preset.m3u8` = `application/vnd.apple.mpegurl` + `no-store`，`init.mp4`/`seg_*.m4s` = `video/mp4` / `video/iso.segment` |
| GET | `/music/api/v1/album/detail` | 需 token | `109` / 体 `1255` | `require()` | 专辑对象本体（`guid/name/artist/artistGUID/trackCount/duration/releaseDate/...`） |
| GET | `/music/api/v1/artist/detail` | 需 token | `1275` | `require()` | 艺术家对象本体（含旁挂歌手合并后的专辑数/曲目数） |
| GET | `/music/api/v1/album/artist-detail/list` | 需 token | `112` / 体 `1294` | `require()` | `{list,total,orders:"releaseDate,desc"}` —— 该艺术家的专辑，按发行年倒序 |
| GET | `/music/api/v1/playlist/detail` | 需 token | `116` / 体 `1341` | `require()` | 歌单对象（含 `tracks`）；越权 403、不存在 404 |
| GET | `/music/api/v1/playlist/batch-detail` | 需 token | `117` | `require()` | `{"list":[...]}`，只返回能看到的那几个（Go 形状就只有 list） |
| GET | `/music/api/v1/search/suggest` | 需 token | `124` / 体 `1468` | `require()` | `{track,album,artist,playlist}`（单词单数键，各 ≤10；`playlist` 恒空数组，与 Go 的 plist 未实现一致） |
| GET | `/music/api/v1/search/playlist` | 需 token | `1450` | `require()` | `{list,total}`，按名称子串匹配 + 可见性过滤 + 分页 |
| POST | `/music/api/v1/search/index/rebuild` | **ADMIN** | `155` / 体 `2855` | `require_admin()` | `{tracks,albums,artists}`（重建后统计） |
| GET | `/music/api/v1/task/list` | 需 token | `93` / 体 `767` | `require()` | `{list,total}`；扫描任务以 `scan-<startedAt>` 合成，其余是删除/转码任务，保留最近 20 条 |
| POST | `/music/api/v1/task/ack` | 需 token | 体 `2842` | `require()` | `{ok:true}` |
| POST | `/music/api/v1/task/retry` | **ADMIN** | `154` / 体 `2850` | `require_admin()`（`task.rs`） | 触发重扫，返回最新扫描任务 |
| GET | `/music/api/v1/shared-library/list` | 需 token | `92` / `2481` | `require()` | 每项 `lib_obj` 全字段（**必须含 `guid`**，客户端拿它去 detail/edit/delete） |
| GET | `/music/api/v1/shared-library/detail` | 需 token | `150` / 体 `2828` | `require()` | `?guid=` 或 `?path=` → 单个 `lib_obj`；不存在 404 |
| POST | `/music/api/v1/shared-library/create` | **ADMIN** | `147` / 体 `2731` | `require_admin()`（`folder.rs`） | `{guid,name,path,metadataPreference:"local_only",autoDownloadLyric,contentLastChangedAt,accessStatus}`；空路径 400、≥200 个 `CODE_TOO_MANY`、重复 `CODE_NAME_TAKEN` |
| POST | `/music/api/v1/shared-library/edit` | **ADMIN** | `148` / 体 `2768` | `require_admin()`（`folder.rs`） | 先加新目录再摘旧目录（`oldPath`），同路径视为无操作 |
| POST | `/music/api/v1/shared-library/delete` | **ADMIN** | `149` / 体 `2811` | `require_admin()`（`folder.rs`） | `{ok:true}`，只摘目录不删文件 |
| POST | `/music/api/v1/shared-library/scan` | **ADMIN** | `151` / 体 `2837` | `require_admin()`（`folder.rs`） | `{ok:true}`，起一次全盘扫描 |
| POST | `/music/api/v1/shared-library/scan-all` | **ADMIN** | `152` / 体 `2837` | `require_admin()`（`folder.rs`） | 同上 |
| POST | `/music/api/v1/folder-view/playable-tracks` | 需 token | `168` / 体 `2013` | `require()` | `{tracks,total}` —— `folderPaths` + `trackGUIDs` 合集，截断 1000 |
| POST | `/music/api/v1/folder-view/add-to-playlist` | 需 token | `169` / 体 `2106` | `require()` | `{added,total}`；缺 `playlistGUID` 400、歌单不存在 404、无编辑权 403 |
| POST | `/music/api/v1/folder-view/recover` | **ADMIN** | `171` / 体 `2073` | `require_admin()`（`folder.rs`） | `{restored,scanning}` —— 把忽略表里该目录的前缀摘掉并重扫 |
| GET | `/music/api/v1/app-center/authed-dir/list` | 需 token | `156` / 体 `2870` | `require()`（`sys.rs`） | `{list}`：`{path,storageType:0,permission:"1",uname,comment}` |
| GET | `/music/api/v1/app-center/authed-dir/sub/list` | 需 token | `157` / 体 `2902` | `require()`（`sys.rs`） | `{list:[{path,name}]}`，只列直接子目录、跳过 `.` 开头、越出授权根 403 |

> **分类口径**（t36 按 `tingyu/compat.go` 逐行核对，覆盖本节全部 27 条）：
> - **ADMIN 共 10 条**（`compatAdmin`）：`track/delete`、`shared-library/{create,edit,delete,scan,scan-all}`、`task/retry`、`search/index/rebuild`、`folder-view/{delete,recover}`。其中 `folder-view/delete`（Go `170`）不在上表（它属目录管理段），Rust 侧路由在 `compat/fnos/mod.rs:337`，门禁同为 `require_admin()`。
> - **其余只需 token**（`compatAuth`）：上表 token 行 + `task/cancel`（Go `153`，与 ack 同级、走 `compatTaskAck`）——**普通账号可以取消自己的任务**，不要按 admin 判。
> - `track/transcode` 与 `track/hls` 四条（Go `160–163`）**全是 `compatAuth`**，不是 admin；HLS 清单/分片共用 `hls.rs:276` 的 `require()`。
> - t64 会给 owner 档（`can_view`）补上判定，届时本表再加一列「owner 判定」。

### 7.1 播放链路的实现选择

- **HLS 会话按需自建**：Go 要求先 `POST /track/transcode` 建会话、再拉 `preset.m3u8`；
  Rust 的 `track/transcode` 仍是管道流，所以这里改成「首次请求 `preset.m3u8` 时起 ffmpeg」：
  `-f hls -hls_time 4 -hls_playlist_type event -hls_segment_type fmp4`，
  最多等 8 秒（40×200ms）出清单；同一 `guid@dataDir` 复用会话，90 秒没有心跳就杀进程删目录，
  `track/transcode/quit` 也会顺手回收（与 Go 的 quit 语义一致）。
- **分片鉴权**：清单和分片都走 token 校验（Go 的 `a.compatAuth` 同款），文件名做 `sanitize`
  后只允许落在会话目录里，`..`/`/` 直接 400。
- **删除是软删**：`isPermanent` 才 `remove_file`，否则进回收站；`task/list` 里回一条 `deleteTrack` 任务。

### 7.2 已知差异（如实记录）

1. HLS 会话按需创建（见 7.1），不是 Go 的「transcode 建会话」流程；
2. ~~未复刻 Go 的 `compatAdmin` 管理端判定~~ —— **t36 已复刻**：ADMIN 10 条走 `require_admin()`
   （`compat/fnos/mod.rs:361`，逐 handler 调用点见 §7 端点表的「Rust 门禁实现」列），其余走
   `require()`（`mod.rs:389`）；`task/cancel` 与 `task/ack` 同级、`track/transcode`/`track/hls`
   四条（Go `160–163`）均在 `compatAuth` 档，**不在 admin 档**。e2e 已用「普通账号 → 403
   `需要管理员权限`、管理员 → 200」对齐（见 `docs/acceptance.md` §10.7）；
3. `search/suggest` 的 `playlist` 恒为空数组（Go 的 plist 建议同样未实现）；
4. `roam-previous` 的 `previous/current/next` 取自 store 顺序（Go 取 `db.Tracks` 顺序），
   `roamId` 带 `@<毫秒>` 后缀（沿用既有 Rust 的漫步 id 风格）。
5. **全站 `nosniff` + svg 沙箱 CSP（t98，Rust 扩展）**：Go 不发 `X-Content-Type-Options`，Rust 给
   `static/cover`、`track/stream`、`track/hls/{guid}/{file}`（m3u8/init.mp4/seg_*.m4s）与 Subsonic
   `getCoverArt`/`stream`/`download` 都补了；同时 `image_mime` 补 `svg → image/svg+xml`
   （此前 svg 字节被 `sniff_ext` 回退成 `.jpg`，于是报 `image/jpeg`），svg 封面再加
   `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`。详见
   `docs/security.md` §D6 第 6 条。

### 7.3 验证

```powershell
# 编译 / 单测（t28 基线：check 0 error，test 119 passed）
cd D:\Documents\飞牛音乐\rust
cargo check -p tingyu-server --all-targets --offline
cargo test  -p tingyu-server --offline

# 端到端（含本节 27 个端点的信封/字段/401 断言）
cd D:\Documents\飞牛音乐
pwsh -File tools\verify\run-e2e.ps1
```

t28 实测：`TOTAL=97 PASS=93 FAIL=0 SKIP=4`，其中 SKIP 为「网易云该曲无封面」「合成 WAV 无内嵌封面」；
当前（t56 基线）为 `TOTAL=115 PASS=109 FAIL=0 SKIP=6`。**`TOTAL` 会随外网状态变**（外网不可达时
online 3 条从 FAIL 改记 SKIP），判读口径见 `docs/acceptance.md` §10.11。
两条既有项，加上「fixture 里没有歌单」导致的 `playlist/detail`、`playlist/batch-detail` 两条。

单测走 **axum 层**（`tower::ServiceExt::oneshot` 打真实 Router，不是手调 handler），
`compat/fnos/mod.rs` 的 `tests` 模块里覆盖了：27 条端点逐个「无 Cookie → `code:401`」、
未知 id → `404`、`shared-library/create` 空路径 → `100001`、`add-to-playlist` 缺歌单 → `100001`、
`search/suggest` 四个单数键、`task/list` 只有 `list`（Go 无 `total`）。

两个照 Go 抄的细节（写测试时被反证过，别「修正」回去）：

1. `track/audio-info` 缺 `guid` 也回 **404「曲目不存在」**（Go `compat.go:1122` 用 `db.Track("")`
   查不到就同一条文案），不是 400；
2. `task/list` 只有 `{"list":[...]}`，**没有 `total`**（Go `compat.go:783`）；
   客户端按数组长度自己算。
