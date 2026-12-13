# FNOS 音乐 API 兼容层 —— 验收记录（t8）

- 模块：`rust/crates/tingyu-server/src/compat/fnos/`（11 个文件 / 2,711 行）
- 规格：`docs/fnos-api-spec.md`（45 端点 + 数据结构 + 认证 + 语义）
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

## 5. 复现命令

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
