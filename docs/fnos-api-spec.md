# FNOS 音乐服务 API 兼容层规格

> 目标：听屿（Rust 重写版）同时提供两套对外接口——
> 1. **听屿原生 API** `/api/*`（126 条路由，冻结，供听屿自己的前端使用）
> 2. **FNOS 兼容 API** `/music/api/v1/*`（45 个端点，新增，供飞牛音乐 App 直接接入）
>
> 两套接口共用同一套领域模型与存储，FNOS 层只做协议适配，不含独立业务逻辑。
>
> 规格来源：`kuilei0926/FeiNiuMusic` 客户端源码（Dart），已落盘 `D:\Documents\飞牛音乐\.fnos-ref\`。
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
- `createdAt` / `updatedAt`：**毫秒**时间戳。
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
