# Go ↔ Rust 鉴权语义逐条对齐（t62）

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。

> 范围：`tingyu/compat.go`（FNOS 兼容层 74 条路由）+ `tingyu/api.go`（本体 `/api/*`）+ `tingyu/subsonic.go`（Subsonic）。
> 对照对象：`rust/crates/tingyu-server/src/compat/fnos/*`、`api/mod.rs`、`compat/subsonic/auth.rs`。
> 只读调查，未改任何 `.rs`；需要改代码的条目见 §7「差异清单」，已按严重度排好，交由 captain 派单。
> t47 已证明「非 admin 打管理端点 = 20/20 全 403」；本文回答的是**另一件事**：同一端点在两侧的判定是否逐条等价。

---

## 0. 结论摘要

- **等级表 74 条里 71 条等价**（10 条 admin 完全对齐、61 条登录档对齐），3 条不是「等级」问题而是**门禁缺失**（owner 档）：
  - `GET track/playlist-detail/list`、`GET playlist/purge-track-count` 在 Rust 只校验登录、**不校验歌单归属**（Go 均 `canEditPlaylist` → 403）。实测 bob 拿到 `code:0`。
- **两个状态码口径不一致**：Go 的「未登录」是**真 HTTP 401**（`compatErr(StatusUnauthorized, 401, "未登录或登录已过期")`），Rust 兼容层回 **HTTP 200 + `{"code":401,"msg":"invalid token"}`**。403（非管理员）两侧都是真 HTTP 403，一致。
- **token 三通道 Rust 缺两条**：Go 认 `Cookie music-token` → `Authorization: Bearer` → `?token=`；Rust 只认 cookie（`music-token`，兜底 `ty_token`）。实测 Bearer / `?token=` 均 `code:401`。
- 本体 `/api/*` 侧**完全等价**：四通道顺序相同（Bearer → X-Auth-Token → `?token=` → cookie `ty_token`），未登录 401 与文案、非管理员 403 与文案都逐字相同。
- Subsonic 侧 Rust 是 **Go 的超集**（多认 `apiKey`/cookie/Bearer/`?token=`），语义不冲突，留档备查。

---

## 1. 复现方法

环境（t62 实测用的就是这套）：

```powershell
$env:SY_DATA='.tmp-t62\data'; $env:SY_ADDR='127.0.0.1:52991'
$env:SY_ADMIN_USER='alice'; $env:SY_ADMIN_PASS='alice12345'; $env:SY_FNOS_COMPAT='1'
D:\AItool\rust\target-t62\debug\tingyu.exe      # cargo build -p tingyu-server --offline
```

两个账号：`alice`（初始化管理员）、`bob`（`POST /api/users {"name":"bob","pw":"bob12345"}`，alice Bearer 调用）。
token 取法：`POST /api/auth/login {"username":"alice","pw":"alice12345"}` → `data.token`（本体）；FNOS 侧用同一 token 作 `Cookie: music-token=<token>`（`tokens` 表共用，`fnos/auth.rs:57 st.token_user`）。
alice 建歌单：`POST /music/api/v1/playlist/create {"name":"alice-private"}` → `data.guid = pl834229327ffb7d68`。

---

## 2. 全表（Go 行号 → 路径 → 档 → Rust 门禁）

档位记号：**P**=无鉴权（`compatPublic`）、**A**=要登录（`compatAuth`）、**D**=要管理员（`compatAdmin`）、**X**=特殊包装（不套 compatAuth）。
Rust 门禁行号 = `rust/crates/tingyu-server/src/compat/fnos/<file>` 里 handler 第一行的 `require(...)`/`require_admin(...)`（**门禁在 handler 内**，不是中间件，理由见 `fnos/mod.rs:298-301`）。路由注册行号 = `fnos/mod.rs`。

### 2.1 系统 / 会话 / 探测（9 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 69 | GET | `/api/v1/check-update` | P | mod.rs:66 | sys.rs:399 `check_update` 无 | ✅ |
| 70 | GET | `/music/api/v1/check-update` | P | mod.rs:67 | 同上 | ✅ |
| 77 | GET | `/trimcon` | P | mod.rs:74 | sys.rs:607 `trimcon` 无 | ✅ |
| 78 | POST | `/trimcon` | P | mod.rs:74 | 同上 | ✅ |
| 79 | GET | `/trimcon/` | P | mod.rs:75 | 同上 | ✅ |
| 80 | GET | `/music/api/v1/initialization/state` | P | mod.rs:77-80 | sys.rs:275 无 | ✅ |
| 81 | GET | `/music/api/v1/sys/config` | P | mod.rs:81 | sys.rs:321 无 | ✅ |
| 83 | GET | `/music/api/v1/sys/info` | P | mod.rs:82 | sys.rs:344 无 | ✅ |
| 92 | GET | `/music/api/v1/shared-library/list` | A | mod.rs:244 | folder.rs:52 `require` | ✅ |

Go 72-74（`/api/v1/visit/info`、`/api/v1/visit/domain`、`/api/v1/fn/con`）在 Rust 由**本体路由**实现（`api/mod.rs:250-252`，handler `api/mod.rs:326`），无鉴权 —— 与 Go `compatPublic` 同档 ✅。

### 2.2 用户 / 迁出（4 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 87 | GET | `/music/api/v1/settings/server` | A | mod.rs:83 | sys.rs:369 `require` | ✅ |
| 88 | POST | `/music/api/v1/user/logout` | P | mod.rs:84 | sys.rs:386 无 | ✅ |
| 90 | POST | `/music/api/v1/user/password-login` | X `originGuard(compatLogin)` | mod.rs:88-91 | auth.rs:104 无 require | ⚠️ 见 D6（Rust 无 originGuard） |
| 91 | GET | `/music/api/v1/user/me` | A | mod.rs:85 | sys.rs:424 `require` | ✅ |

### 2.3 曲目（13 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 96 | GET | `track/list` | A | mod.rs:93 | track.rs:63 | ✅ |
| 97 | GET | `track/roam-start` | A | mod.rs:130 | track.rs:498 | ✅ |
| 98 | GET | `track/roam-next` | X `compatRoamOne(1)` | mod.rs:131 | track.rs:523 | ⚠️ 见 D6（wrapper 内含 compatAuth，等价） |
| 99 | GET | `track/roam-previous` | X `compatRoamOne(-1)` | mod.rs:132-135 | track.rs:700 | ⚠️ 同上 |
| 100 | GET/POST | `track/metadata` | A | mod.rs:110-113 | track.rs:189 / 208 | ✅ |
| 101 | GET | `track/audio-info` | A | mod.rs:136 | track.rs:558 | ✅ |
| 102 | POST | `track/delete` | **D** | mod.rs:305 | track.rs:591 `require_admin` | ✅ |
| 103 | GET | `track/stream` | A | mod.rs:114 | track.rs:313 | ✅（但缺 `?token=`，见 D4） |
| 104 | GET | `track/album-detail/list` | A | mod.rs:98-101 | track.rs:111 | ✅ |
| 105 | GET | `track/artist-detail/list` | A | mod.rs:102-105 | track.rs:135 | ✅ |
| 106 | GET | `track/playlist-detail/list` | A **+ canEditPlaylist(1378)** | mod.rs:106-109 | track.rs:163 | ❌ **D2**（无 owner 校验） |
| 160 | POST | `track/transcode` | A | mod.rs:115-118 | track.rs:383 | ✅ |
| 161 | POST | `track/transcode/heartbeat` | A | mod.rs:126-129 | track.rs:458 | ✅ |
| 162 | POST | `track/transcode/quit` | A | mod.rs:122-125 | track.rs:476 | ✅ |
| 163 | GET | `track/hls/{guid}/{file...}` | A | mod.rs:142-145 | hls.rs:257 | ✅（缺 `?token=`，见 D4） |

### 2.4 专辑 / 歌手 / 风格 / 搜索（11 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 108 | GET | `album/list` | A | mod.rs:147 | catalog.rs:40 | ✅ |
| 109 | GET | `album/detail` | A | mod.rs:149 | catalog.rs:281 | ✅ |
| 110 | GET | `artist/list` | A | mod.rs:154 | catalog.rs:71 | ✅ |
| 111 | GET | `artist/detail` | A | mod.rs:159 | catalog.rs:298 | ✅ |
| 112 | GET | `album/artist-detail/list` | A | mod.rs:150-153 | catalog.rs:323 | ✅ |
| 113 | GET | `genre/list` | A | mod.rs:161 | catalog.rs:139 | ✅ |
| 120-123 | GET | `search/track|album|artist|playlist` | A | mod.rs:214-217 | catalog.rs:163/188/212/391 | ✅ |
| 124 | GET | `search/suggest` | A | mod.rs:218 | catalog.rs:349 | ✅ |
| 128 | GET | `static/cover` | A | mod.rs:229 | media.rs:126 | ✅ |

### 2.5 歌单 / 收藏 / 历史 / 歌词 / 事件（21 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 115 | GET | `playlist/list` | A **+ 过滤 1333** | mod.rs:163 | collection.rs:59（`playlists_for` 过滤 :63） | ✅ |
| 116 | GET | `playlist/detail` | A **+ canEdit 1347** | mod.rs:192-195 | collection.rs:427 → `can_view` :463 | ✅（文案见 D3） |
| 117 | GET | `playlist/batch-detail` | A **+ 过滤 1363** | mod.rs:196-199 | collection.rs:454 → `can_view` :463 | ✅ |
| 131 | GET | `favorite-track/list` | A | mod.rs:209-212 | collection.rs:357 | ✅ |
| 132 | POST | `favorite-track/create` | A | mod.rs:201-204 | collection.rs:327 | ✅ |
| 133 | POST | `favorite-track/delete` | A | mod.rs:205-208 | collection.rs:342 | ✅ |
| 134 | GET | `play-history/list` | A | mod.rs:220-223 | collection.rs:377 | ✅ |
| 135 | POST | `event/report` | A | mod.rs:283 | event.rs:24 | ✅ |
| 138 | POST | `playlist/create` | A | mod.rs:164-167 | collection.rs:88 | ✅ |
| 139 | POST | `playlist/edit` | A **+ canEdit 2554** | mod.rs:172-175 | collection.rs:138 → `can_edit` :148 | ✅（文案 D3） |
| 140 | POST | `playlist/add-track` | A **+ canEdit 2596** | mod.rs:176-179 | collection.rs:171 → :181 | ✅（文案 D3） |
| 141 | POST | `playlist/remove-track` | A **+ canEdit 2596** | mod.rs:180-183 | collection.rs:211 → :221 | ✅（文案 D3） |
| 142 | POST | `playlist/delete` | A **+ canEdit 2654** | mod.rs:168-171 | collection.rs:115 → :125 | ✅（文案 D3） |
| 143 | GET | `playlist/purge-track-count` | A **+ canEdit 2672** | mod.rs:184-187 | collection.rs:262（`_who` 未用） | ❌ **D2** |
| 144 | POST | `playlist/purge-track` | A **+ canEdit 2696** | mod.rs:188-191 | collection.rs:279 → :289 | ✅（文案 D3） |
| 127 | GET | `lyric/list` | A | mod.rs:213 | media.rs:28 | ✅ |

（`play-history/delete` 对应 Go 无独立路由行 —— Go 把删除历史合并进 `play-history/list` 之外的 `POST /play-history/delete`？实测 Go 路由表 135 行是 `event/report`，`play-history/delete` **不在** 74 行里；Rust `mod.rs:224-227` 是多出来的一条登录档端点，见 D6。）

### 2.6 共享库 / 文件夹 / 任务 / app-center（18 条）

| Go 行 | 方法 | 路径 | Go 档 | Rust 路由 | Rust 门禁 | 等价 |
|---|---|---|---|---|---|---|
| 147 | POST | `shared-library/create` | **D** | mod.rs:307-310 | folder.rs:291 | ✅ |
| 148 | POST | `shared-library/edit` | **D** | mod.rs:311-314 | folder.rs:328 | ✅ |
| 149 | POST | `shared-library/delete` | **D** | mod.rs:315-318 | folder.rs:364 | ✅ |
| 150 | GET | `shared-library/detail` | A | mod.rs:248-251 | folder.rs:272 | ✅ |
| 151 | POST | `shared-library/scan` | **D** | mod.rs:320-323 | folder.rs:383 | ✅ |
| 152 | POST | `shared-library/scan-all` | **D** | mod.rs:324-327 | folder.rs:397 | ✅ |
| 153 | POST | `task/cancel` | **A** | mod.rs:271 | task.rs:97 | ✅（语义见 D7） |
| 154 | POST | `task/retry` | **D** | mod.rs:329 | task.rs:106 | ✅ |
| 155 | POST | `search/index/rebuild` | **D** | mod.rs:331-334 | task.rs:117 | ✅ |
| 93 | GET | `task/list` | A | mod.rs:265 | task.rs:65 | ✅（两侧都不过滤用户，任务全局可见） |
| 156 | GET | `app-center/authed-dir/list` | A | mod.rs:275-278 | sys.rs:492 | ✅ |
| 157 | GET | `app-center/authed-dir/sub/list` | A | mod.rs:279-282 | sys.rs:526 | ✅ |
| 167 | GET | `folder-view/list` | A | mod.rs:254 | folder.rs:78 | ✅ |
| 168 | POST | `folder-view/playable-tracks` | A | mod.rs:256-259 | folder.rs:456 | ✅ |
| 169 | POST | `folder-view/add-to-playlist` | A **+ canEdit 2119** | mod.rs:260-263 | folder.rs:481 → :499 | ✅（文案 D3） |
| 170 | POST | `folder-view/delete` | **D** | mod.rs:336-339 | folder.rs:130 | ✅ |
| 171 | POST | `folder-view/recover` | **D** | mod.rs:340-343 | folder.rs:520 | ✅ |
| 85-86 | GET | `/music/static/assets/config/assets-manifest.json`、`/music/static/config/assets-manifest.json` | P | api/mod.rs:243-247 | `assets::manifest` 无 | ✅ |

**admin 档统计**：Go 10 条（102/147/148/149/151/152/154/155/170/171）= Rust `admin_router()` 10 条（`mod.rs:302-344`），一一对应，无多无漏。

**Rust 多出来的端点**（Go 无，均登录档或静态，不改默认行为）：`/music/api/v1/`（root_ok）、`/music/api/v1/task/ack`（兼容旧客户端，与 `task/cancel` 同 handler）、`/music/api/v1/user/check-password`、`/music/api/v1/static/cover/track`、`/music/api/v1/static/cover/playlist`、`/music/api/v1/play-history/delete`。

---

## 3. 状态码语义对照（供 t58 复用）

| 场景 | Go | Rust 现状 | 一致？ |
|---|---|---|---|
| 未登录 / token 失效（兼容层） | **HTTP 401** + `{code:401,msg:"未登录或登录已过期"}`（`compat.go:203`） | **HTTP 200** + `{code:401,msg:"invalid token"}`（`envelope.rs:78-80` → `fail` → `json_response` 固定 `StatusCode::OK`，`envelope.rs:33-37`） | ❌ **D1** |
| 已登录非管理员（兼容层） | **HTTP 403** + `{code:403,msg:"需要管理员权限"}`（`compat.go:222`） | **HTTP 403** + 逐字相同文案（`envelope.rs:99-101` `forbidden_admin`） | ✅ |
| 未登录（本体 `/api/*`） | **HTTP 401** + `{code:401,message:"未登录或登录已过期"}` | 同（实测 `[create bob]` HTTP 401，同一文案） | ✅ |
| 非管理员（本体） | **HTTP 403** + `{code:403,message:"需要管理员权限"}` | 同（实测 N2 HTTP 403，同一文案） | ✅ |
| 业务失败（参数错/不存在等） | HTTP 200 + 信封码（`compatErr(w,200,...)`） | HTTP 200 + 信封码 | ✅ |

> 注释口径也要跟着改：`envelope.rs:3-7` 写着「业务失败也回 HTTP 200」，而 Go 的 `compatAuth` 失败是 401 —— 若照 D1 修，注释应改成「业务失败 200；**鉴权失败是唯一例外**（401/403 用真状态码）」，与 `fail_status` 的注释（`envelope.rs:82-87`）合并。

---

## 4. token 三通道 / 四通道对照

| 载体 | Go 兼容层 `compatTokenUser`（compat.go:229-247） | Rust 兼容层 `token_from`（fnos/auth.rs:28-36） | 一致？ |
|---|---|---|---|
| `Cookie: music-token` | ✅ 第 1 位 | ✅ 第 1 位 | ✅ |
| `Authorization: Bearer` | ✅ 第 2 位 | ❌ | **D4** |
| `?token=` | ✅ 第 3 位 | ❌ | **D4** |
| `Cookie: ty_token` | ❌ | ✅ 第 2 位（兜底，Rust 扩展） | 多认 |

| 载体 | Go 本体 `tokenFrom`（api.go:541-555） | Rust 本体 `auth.rs:25-44` | 一致？ |
|---|---|---|---|
| `Authorization: Bearer` | 1 | 1 | ✅ |
| `X-Auth-Token` | 2 | 2 | ✅ |
| `?token=` | 3 | 3 | ✅ |
| `Cookie: ty_token` | 4 | 4 | ✅ |

实测（bob 的有效 token 换载体打 `GET /music/api/v1/playlist/list`）：

```
[C1 no-credential]   HTTP 200  {"code":401,"data":null,"msg":"invalid token"}
[C2 Bearer only]     HTTP 200  {"code":401,"data":null,"msg":"invalid token"}   ← Go 应 200/code0
[C3 ?token= only]    HTTP 200  {"code":401,"data":null,"msg":"invalid token"}   ← Go 应 200/code0
[C4 cookie ty_token] HTTP 200  {"code":0,"data":{"list":[],"total":0},"msg":"ok"}
```

> `fnos/auth.rs:3` 的注释「**不能用 Authorization**（红线 1）」与 Go 实际行为相反：Go 认 Bearer。这条注释建议改成「客户端主用 Cookie；Bearer/`?token=` 作为兜底必须支持（Go `compat.go:236-245`）」。

---

## 5. Subsonic 认证对照

| 通道 | Go `subAuth`（subsonic.go:166-197） | Rust `authenticate`（subsonic/auth.rs:34-53） | 一致？ |
|---|---|---|---|
| `u` + `p=<明文>` | ✅ | ✅ | ✅ |
| `u` + `p=enc:<hex>` | ✅（hex 解码后按明文校验，:180-184） | ✅（`decode_password` :117-125） | ✅ |
| `u` + `t=md5(seed+s)` + `s` | ✅（:188-195，要求 `u.Enc` 非空） | ✅（`verify_salted_token` :141-148，要求 `u.enc` 非空） | ✅ |
| `u` 为空、`t=<token>` 直当登录 token | ✅（:170-173） | ⚠️ 走 `via_token` 的 query `token`/`apiKey` 分支（:57-104），`t` 不当 token | 行为近似，参数名不同（Go 用 `t`，Rust 用 `token`/`apiKey`） |
| `apiKey=` | ❌ | ✅（OpenSubsonic 扩展，:57-66） | Rust 超集 |
| `?token=` / Bearer / `Cookie: music-token` | ❌ | ✅（`token_candidates` :84-104） | Rust 超集 |
| `t` 大小写 | 严格小写比较（`hex.EncodeToString` 结果） | 不区分大小写（`want.to_ascii_lowercase()` :142） | Rust 更宽容 |

结论：Subsonic 侧**不存在拒绝对齐风险**（Rust 只多认不少认），无需改代码；若日后要对齐 Go，删掉超集通道即可 —— 不建议，Navidrome/Amperfy 这类客户端会用到 cookie 通道。

---

## 6. owner 档真机矩阵（bob 打 alice 的资源）

账号：`alice`(admin) / `bob`(user)；资源：alice 建的歌单 `pl834229327ffb7d68`；bob 的凭据 = `Cookie: music-token=<bob token>`。

| 用例 | 请求 | Rust 实测 | Go 期望（行号） | 判定 |
|---|---|---|---|---|
| B1 | `GET playlist/list` | `HTTP 200 {"code":0,...,"total":0}` | 别人的歌单连名字都不出现（1333-1335 `continue`） | ✅ |
| B2 | `GET playlist/detail?guid=alice` | `HTTP 200 {"code":403,"msg":"无权访问该歌单"}` | 1347-1349 `403 "无权访问该歌单"` | ✅ |
| B3 | `GET track/playlist-detail/list?playlistGUID=alice` | `HTTP 200 {"code":0,"data":{"list":[],"total":0,"sort":""}}` | 1378-1381 `403 "无权访问该歌单"` | ❌ **D2** |
| B4 | `GET playlist/purge-track-count?guid=alice` | `HTTP 200 {"code":0,"data":{"total":0}}` | 2672-2675 `403 "无权访问该歌单"` | ❌ **D2** |
| B5 | `POST playlist/delete {alice}` | `HTTP 200 {"code":403,"msg":"playlist not yours"}` | 2654-2656 `403 "无权删除该歌单"` | ⚠️ 档位对、文案 **D3** |
| B6 | `POST playlist/edit {alice,"name":"hacked"}` | `HTTP 200 {"code":403,"msg":"playlist not yours"}` | 2554-2556 `403 "无权修改该歌单"` | ⚠️ **D3** |
| B7 | `POST playlist/add-track {alice}` | `HTTP 200 {"code":403,"msg":"playlist not yours"}` | 2596-2598 `403 "无权修改该歌单"` | ⚠️ **D3** |
| B8 | `POST shared-library/create`（admin 档） | `HTTP 403 {"code":403,"msg":"需要管理员权限"}` | 218-227 | ✅ |
| B9 | `POST task/retry`（admin 档） | `HTTP 403 {"code":403,"msg":"需要管理员权限"}` | 218-227 | ✅ |
| B10 | `POST task/cancel`（登录档） | `HTTP 200 {"code":0,"data":{"ok":true}}` | 153 行 `compatAuth`，允许普通账号 | ✅ |
| A1 | alice `GET playlist/detail` 自己的 | `HTTP 200 {"code":0,...,"name":"alice-private"}` | 1347 放行 | ✅ |
| A2 | alice `POST playlist/delete` 自己的 | `HTTP 200 {"code":0}` | 2654 放行 | ✅ |
| N1 | bob `GET /api/playlists/<id>`（本体） | `HTTP 404 接口不存在` | 本体无此路径（不适用） | — |
| N2 | bob `GET /api/users`（本体 admin） | `HTTP 403 {"code":403,"message":"需要管理员权限"}` | `api.go` writeErr(403) | ✅ |
| N3 | alice `GET /api/users` | `HTTP 200 {"code":0,...,"count":2}` | — | ✅ |

> B3/B4 的泄漏面要说清楚：`playlist-detail/list` 返回的是**歌单的 track id 列表经曲库可见性过滤后的结果**（`track.rs:174 st.lib.tracks_by_ids`），所以泄漏的不是他人私有曲目内容，而是「该歌单存在 + 成员 id + 分页总数」；`purge-track-count` 泄漏「失效曲目数」。都属于隐私级信息泄漏，不是数据面越权，但 Go 明确 403，应补。

---

## 7. 差异清单（按严重度，需改代码的已写修法）

### D1 — 兼容层「未登录」不是真 401 ｜ **high** ｜ 影响：客户端掉线判定
- Go：`compat.go:203` `compatErr(w, http.StatusUnauthorized, 401, "未登录或登录已过期")` → **真 HTTP 401**。
- Rust：`fnos/envelope.rs:78-80` `unauthorized()` → `fail(401,"invalid token")` → `json_response` 固定 `StatusCode::OK`（`envelope.rs:33-37`）。
- 实测：`HTTP 200 {"code":401,"data":null,"msg":"invalid token"}`。
- 修法：`unauthorized()` 改为 `fail_status(StatusCode::UNAUTHORIZED, CODE_UNAUTHORIZED, "未登录或登录已过期")`；同步改 `envelope.rs:3-7` 与 `fnos/mod.rs:351-353` 的注释口径（鉴权失败是 HTTP 200 规则的唯一例外，与 403 同族）。
- 注意：这会改变 `C1` 用例的 HTTP 状态码，e2e 里若断言过 `200` 需同步。

### D2 — owner 档漏检 2 条歌单端点 ｜ **high** ｜ 影响：他人歌单元数据泄漏
- 端点 1：`GET /music/api/v1/track/playlist-detail/list?playlistGUID=` —— `fnos/track.rs:158-179`，`require` 后直接 `st.lib.tracks_by_ids(&p.track_ids)`，无 `can_view`。Go `compat.go:1378` 有。
- 端点 2：`GET /music/api/v1/playlist/purge-track-count?guid=` —— `fnos/collection.rs:257-271`，只用 `_who` 判登录。Go `compat.go:2672` 有。
- 修法（两处同形，接在 `st.db.playlist(...)` 之后）：
  ```rust
  if !st.coll.can_view(&p, &who.user, who.admin) {
      return envelope::fail(envelope::CODE_FORBIDDEN, "无权访问该歌单");
  }
  ```
  `collection.rs:262` 的 `let Ok(_who)` 要改成 `let Ok(who)`。

### D3 — owner 拒绝文案不逐字 ｜ **medium** ｜ 影响：客户端 toast 直接显示
- Go：`edit`/`add-track`/`remove-track`/`purge-track`/`folder add-to-playlist` → `"无权修改该歌单"`（2555/2597/2697/2120）；`delete` → `"无权删除该歌单"`（2655）；`detail`/`purge-track-count` → `"无权访问该歌单"`（1348/2673）。
- Rust：全部 `"playlist not yours"`（`collection.rs:125/148/181/221/289`、`folder.rs:499`；`detail` 已是 `"无权访问该歌单"` ✅）。
- 修法：按端点把 msg 换成上面对应文案（`envelope::fail(CODE_FORBIDDEN, "无权…")`）。

### D4 — 兼容层缺 Bearer 与 `?token=` 通道 ｜ **high** ｜ 影响：`<audio>`/ffmpeg/第三方壳子拿不到流
- Go：`compatTokenUser`（`compat.go:231-245`）三段顺序 cookie → Bearer → `?token=`。
- Rust：`fnos/auth.rs:28-36` 只读 cookie（`music-token` → `ty_token`）。
- 实测：`C2`/`C3` 均 `code:401`。
- 修法：`token_from` 扩展为三通道（保持 cookie 优先、`ty_token` 兜底最后），并把 `auth.rs:3` 的「不能用 Authorization」注释改成与 Go 一致。函数签名需要带上 query 表 → `session()` 调用点（`fnos/mod.rs:390` `auth::session(st, headers)`）要补 `q: &HashMap<String,String>`；`require`/`require_admin` 的全部 handler 调用点都要跟着改（建议加 `require_q(...)` 变体，主链 handler 已有 `Query(q)` 的直接传，其余在签名上补 `Query(q)`）。

### D5 — Subsonic 超集 ｜ **low / 仅留档**
见 §5。Rust 多认 `apiKey`/cookie/Bearer/`?token=`、`t` 大小写不敏感。不冲突，建议保留。

### D6 — Rust 侧扩展与约束（不改默认行为，仅记录）
1. `POST user/password-login`：Go 套 `originGuard(compatLogin)`（`compat.go:90`，`originOK` 见 `api.go:557-575`：写方法带 Origin 时校验 Host），Rust 无 origin 校验 → **CSRF 面略宽**（登录接口本身用用户名口令，风险低）。
2. `cfg.fnos_compat=false` 时 Rust `session()` 直接 `None`（`fnos/auth.rs:47-49`）→ 74 条全 401；Go 是「不注册路由」→ 404。用 `SY_FNOS_COMPAT=0` 的部署会看到 401 而不是 404。
3. `x-access-code` 闸门（`fnos/auth.rs:70-83`）Go 无；默认不配 `SY_FNOS_ACCESS_CODE` 时只做形态校验，不拦截。
4. Rust 多出的端点：`/music/api/v1/`、`task/ack`、`user/check-password`、`static/cover/track`、`static/cover/playlist`、`play-history/delete`。
5. `track/roam-next`/`roam-previous` 在 Go 是 `compatRoamOne(±1)` 包装（wrapper 内部过 `compatAuth`），Rust 是 handler 内 `require` → 档位等价。
6. **`X-Content-Type-Options: nosniff` + svg 沙箱 CSP（t98，全库扩展）**：Go 兼容层与 Subsonic
   都不发 nosniff，Rust 在 FNOS `static/cover`、`track/stream`、`track/hls/{guid}/{file}`
   （`preset.m3u8` / `init.mp4` / `seg_*.m4s`）与 Subsonic `stream`/`download`/`getCoverArt` 一律补上；
   声明为 `image/svg+xml` 的封面再加 `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`
   （与 t93 原生 `/api/cover` 同一处置）。**这是有意收紧，不是漏抄**：此前 `image_mime` 没有 svg 分支，
   `cover::sniff_ext` 又对 svg 回退 `.jpg`，导致 FNOS 把 svg 字节标成 `image/jpeg`——客户端拿到错误类型；
   而 nosniff 挡不住「声明就是 svg」的文档执行（SVG 是 XML，`<script>` 会跑），所以需要 CSP 兜底。
   另记：`sniff_ext` 的语义是「磁盘文件该用什么扩展名」，不是「HTTP 该回什么类型」；两者混用正是上述 bug
   的根因，t98 只记录不改（重构成两个函数会影响 t35/t39 的封面索引断言）。

### D7 — `task/cancel` 语义差（非鉴权）｜ **note**
Go `compatTaskAck`（`compat.go:2842-2848`）是**空实现**（读 body 后直接 `ok:true`，不改任何状态）；Rust `task.rs:92-102` 真改库。档位一致（登录即可），Rust 语义更强。记录，不改。

---

## 8. 给 verify 的可执行断言清单（可直接进 e2e `-Authz` 段）

前置：alice=admin、bob=user，alice 建歌单 `$PLG`；`$TA`/`$TB` 为两人 token。

| # | 请求 | 断言 | 现状 |
|---|---|---|---|
| 1 | `GET /music/api/v1/playlist/list`，`Cookie: music-token=$TB` | 响应 `code==0 && total==0`（alice 的歌单不出现） | 现在通过 |
| 2 | `GET /music/api/v1/playlist/detail?guid=$PLG`，bob | `code==403 && msg=="无权访问该歌单"` | 现在通过 |
| 3 | `GET /music/api/v1/track/playlist-detail/list?playlistGUID=$PLG`，bob | `code==403` | **修 D2 后通过** |
| 4 | `GET /music/api/v1/playlist/purge-track-count?guid=$PLG`，bob | `code==403` | **修 D2 后通过** |
| 5 | `POST /music/api/v1/playlist/delete {"guid":$PLG}`，bob | `code==403` | 现在通过（文案待 D3） |
| 6 | `POST /music/api/v1/playlist/edit {"guid":$PLG,"name":"x"}`，bob | `code==403` | 现在通过（文案待 D3） |
| 7 | `POST /music/api/v1/playlist/add-track {"guid":$PLG,"trackIds":["x"]}`，bob | `code==403` | 现在通过（文案待 D3） |
| 8 | `POST /music/api/v1/shared-library/create`，bob | `HTTP 403 && code==403 && msg=="需要管理员权限"` | 现在通过 |
| 9 | `POST /music/api/v1/task/retry`，bob | `HTTP 403 && code==403` | 现在通过 |
| 10 | `POST /music/api/v1/task/cancel {"taskId":"x"}`，bob | `code==0`（普通账号允许取消） | 现在通过 |
| 11 | `GET /music/api/v1/playlist/list`，**无凭据** | `HTTP 401 && code==401 && msg=="未登录或登录已过期"` | **修 D1 后通过**（现状 HTTP 200） |
| 12 | `GET /music/api/v1/playlist/list`，`Authorization: Bearer $TB` | `code==0 && total==0` | **修 D4 后通过**（现状 401） |
| 13 | `GET /music/api/v1/playlist/list?token=$TB`，无 cookie | `code==0 && total==0` | **修 D4 后通过**（现状 401） |
| 14 | `GET /api/users`，`Authorization: Bearer $TB` | `HTTP 403 && code==403 && message=="需要管理员权限"` | 现在通过 |
| 15 | `GET /api/users`，alice Bearer | `code==0 && count>=2` | 现在通过 |
| 16 | `GET /music/api/v1/playlist/list`，`Cookie: ty_token=$TB` | `code==0`（Rust 扩展兜底，防回退） | 现在通过 |

断言 1-10、14-16 可**立即**入 e2e；11-13 要挂在 D1/D4 的修复单上，修复同批落地。
