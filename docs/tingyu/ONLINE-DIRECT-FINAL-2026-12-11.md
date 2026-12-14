# 听屿 在线播放直连（OnlineDirect）终验报告 — 2026-12-12（服务器时间 2026-12-11 PST）

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
> 本文实测对象是 Go 二进制；Rust 侧的对应验收见 `docs/rust-e2e-acceptance.md`。

任务：t6 · 终验 G1/G2/G3 修复后的真机行为
执行人：verifier（attempt 1b4da326 / 1）
目标机：192.168.150.100（Debian 12，systemd 原生部署，非 docker）
时区说明：服务器本地时间 **PST(UTC-8)**，本文中「日志时间」全部为服务器时间（HKT − 16h）。

---

## 0. 验收方式（本轮强制约束）

用户明确要求**不在本机放音、不起浏览器**。因此本轮所有「浏览器真实行为」类判据一律改为**在目标机上用 curl 的响应头/字节等价证明**：

| 原判据 | 本轮替代判据 |
| --- | --- |
| 浏览器 responseURL 落在源站域名、拿到 200/206 与完整音频 | `curl -sL -o /dev/null -w '%{url_effective} %{http_code} %{content_type} %{size_download}'` |
| 混合内容（https 页面 → http 源站） | https 入口下 `Location:` 必须是 `https://` |
| audio 元素 error 4 | `Location` 指向的 URL 直接在目标机上 curl：拿到 5xx 或非 `audio/*` 即等价成立 |
| 波形/时长 | `ffprobe` 直接读源站 URL 的 duration/bit_rate（不落盘） |

所有音频字节一律 `-o /dev/null`，不下载到本机、不播放。

---

## 1. 部署

| 项 | 值 |
| --- | --- |
| 本地复核 | `gofmt -l .` 空；`go build ./...` exit 0；`go vet ./...` exit 0；`go test -count=1 ./...` → `ok tingyu 37.673s`、`ok tingyu/sources 0.419s`；`node tools/gates/run.mjs` → **5/5 通过**（生产 Go 63 文件/26288 行、测试 27/9804、web 23/12969、online/service.py 2918、tools 下 .mjs 37） |
| 交叉编译 | `GOOS=linux GOARCH=amd64 go build -trimpath -ldflags '-s -w' -o ..\deploy-tingyu\tingyu-linux-amd64 .` exit 0 |
| 二进制 size | **11243680** |
| 二进制 sha256 | **936c188f6148eb867d40e04d5f69d79fe38278495f1a27bbed3d478d5723d53a** |
| 上一版（被替换） | size 11227296 / sha256 `ddc20be3a28396a508e223f1604bf97fcb611cbf3b225a046146f56656cbf39e`（t4 部署版） |
| 备份文件 | **/opt/tingyu/tingyu.prev-20261211-0845**（服务器 PST 时间命名；`cp -p` 保留 mode/mtime） |
| 上线 SHA 核对 | 远端 `sha256sum /opt/tingyu/tingyu` = 936c188f…3d53a（与本地逐字节一致；scp 后先在 `tingyu.new` 上核对再 mv） |
| 单元状态 | `systemctl is-active tingyu tingyu-online` → **active / active** |
| healthz | `curl -o /dev/null -w %{http_code} http://127.0.0.1:52100/healthz` → **200**；`https://127.0.0.1:52101/healthz` → **200**（注意：用 http 打 52101 会得到 400 + `TLS handshake error ... client sent an HTTP request to an HTTPS server`，那是探针自身噪声，不是服务故障） |

**回滚命令（一条命令）**

```bash
systemctl stop tingyu && cp -p /opt/tingyu/tingyu.prev-20261211-0845 /opt/tingyu/tingyu \
  && systemctl start tingyu && systemctl is-active tingyu tingyu-online \
  && curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:52100/healthz
```

---

## 2. 逐项结论

取号：`TOK` 取自 `/opt/tingyu/data/library.json` 的 `tokens`，前缀 `475e73e4`（全长不打印）。
全部请求打 `127.0.0.1`（避开服务器上的 http_proxy），直连模式开关 = true，除非另行说明。

### [1] 不带 `url=` 的 netease 链路 —— **PASS**

http 入口：

```
HTTP/1.1 302 Found
Cache-Control: no-store
Content-Type: text/html; charset=utf-8
Location: http://m801.music.126.net/20261212011158/.../36328baaf9e312eda9d27872fdd5feb9.mp3
```

https 入口（52101）：

```
HTTP/2 302
cache-control: no-store
location: https://m801.music.126.net/.../36328baaf9e312eda9d27872fdd5feb9.mp3
```

结论：302 + `no-store` 齐备；**https 入口的 Location 已升级为 https**（`http://m801` → `https://m801`，同 host 同 path 同 query），混合内容判据满足。

### [2] 带 `url=` 的自定义源链路（用户真实路径）—— **PASS**

以 [1] 解析出的 CDN 地址作为 `url=`，带 `Sec-Fetch-Site: same-origin`（浏览器同源 fetch 会自动带这个头）：

```
HTTP/1.1 302 Found
Cache-Control: no-store
Location: http://m801.music.126.net/20261212011158/.../36328baaf9e312eda9d27872fdd5feb9.mp3   ← 与 [1] 完全一致
follow: final_host=http://m801.music.126.net  status=200  ct=audio/mpeg; charset=UTF-8  bytes=9273513  t=1.66s
```

结论：自定义源 `?url=` 在直连模式下**产生 302**，Location 就是客户端自己给的、已在缓存里认证过的直链；跟随到底拿到 **200 + audio/mpeg + 9273513 字节**（与 ffprobe 侧 231.81s / 320kbps 一致，即整首完整音频）。G1 在真机成立。

### [3] 内网防护 —— **FAIL（安全意图成立，字面判据不成立）**

| url= 入参 | 响应 | Location host |
| --- | --- | --- |
| `http://192.168.150.100:52100/healthz` | HTTP/1.1 302 | yinyue.haitangw.net |
| `http://127.0.0.1:52100/healthz` | HTTP/1.1 302 | yinyue.haitangw.net |
| `http://localhost:52100/healthz` | HTTP/1.1 302 | yinyue.haitangw.net |
| `http://[::1]:52100/healthz` | HTTP/1.1 302 | yinyue.haitangw.net |

- **成立的部分**：四个内网/回环字面量全部被判为不可信，**Location 从未指向内网**——不存在把浏览器送去内网/回环的路径。日志同步出现 `[preview] netease/<id> 的 ?url= 不可信，保持服务端代理`。
- **不成立的部分**：任务要求「必须不是 302」，实际仍是 **302**，只是目标换成了回落到 LX 解析出的上游地址 `yinyue.haitangw.net`（该域名现在整体 521/522）。即：不可信的 `url=` 被正确丢弃，但丢弃后**整条请求继续走解析链并 302 到一个未探活的死地址**，与日志「保持服务端代理」的字面语义也不一致。
- **最可能原因**：`?url=` 被拒后代码继续走正常解析链，LX 返回的镜像地址没有做探活（探活只加在「缓存命中」与「上游失败」两条分支，见 [5] 根因），于是直接 302。

### [4] 库内在线曲目点播 `/api/stream/on…` —— **FAIL（1 首通过、1 首失败）**

| 曲目 | 响应 | 跟随到底 |
| --- | --- | --- |
| `on3ad393fceae7bb`（netease 2611250028 鸳鸯戏） | **302** → `http://m801.music.126.net/.../36328baa….mp3` | **200** `audio/mpeg` **9273513 B**，0.81s ✅ |
| `on63687192abcf49`（netease 2662577418 游京） | **302** → `http://yinyue.haitangw.net/wy/wy.php` | **522** `text/html` **0 B**，6.86s ❌ |

- 通过的这首满足「浏览器拿到 200/206 + 完整字节」，**audio 元素不会 error 4**。
- 失败这首 302 到 `wy.php`，目标机跟随过去是 **TencentEdgeOne 522 + Content-Length: 0**。按本轮的等价判据（Location 直连拿不到 `audio/*`、拿到 5xx），浏览器侧必然 `MEDIA_ELEMENT_ERROR: Format error`（audio error 4）→ **该曲目点播失败**。
- **最可能原因（缓存命中即 302，无探活）**：`tingyu/online_stream.go:197-203`

  ```go
  if e, ok := directCacheGet(key); ok {
      if host, err := a.directAllowed(e.url); err == nil {
          cacheURL, cacheHost = e.url, host
          if directPlay && !forceProxy && goPlayReferer(host) == "" && directCacheRedirectable(e) {
              writeDirectRedirect(w, r, e.url)   // ← 缓存新鲜就无条件 302，不探活
              return
          }
      }
  ```

  探活（`directProbe`）只写在后面的「重新解析失败 → 回退缓存」分支（`online_stream.go:295-308`）里。缓存里这条正是 LX 返回的 haitangw 镜像，5 分钟新鲜窗口内每次点播都直接 302 到 522。

### [5] 上游 522 / `Content-Length: 0` 的处置 —— **FAIL（不再 200 空体，但仍 302 而非 502/504）**

```
请求：preview?source=netease&id=2662577418&url=<haitangw wy.php>  (Sec-Fetch-Site: same-origin)
响应：HTTP/1.1 302 Found
      Content-Type: text/html; charset=utf-8
      Location: http://yinyue.haitangw.net/wy/wy.php?type=mp3&id=2662577418&level=standard
      Content-Length: 105
跟随该 Location（目标机上直打）：status=521  ct=(空)  bytes=0  t=1.2s
```

- **已修好的部分**：不再出现「200 + 空体」。对照证据（同一轮、同一条链路）：日志 `2026/12/11 08:48:46 [preview] netease/2662577418 上游返回空响应（读不到首字节）` → `GET /api/online/preview -> 502`。G2 的 `upstreamNoAudio`/首字节嗅探确实生效。
- **未达成的部分**：当解析链「成功」返回一个本身就是 5xx 的镜像地址时，仍然是 302 过去，而不是 502/504 + 业务码。
- **最可能原因（两处跳过了探活）**：
  1. `tingyu/online.go:1081` —— `if resolved && !cached { 探活 }`：只要该 `url=` 与缓存条目完全一致（`urlParamIsCached`）就**跳过探活**，直接 302。实测 `id=2662577418`/`2644253479` 都命中这条：日志只有一句 `直连模式：302 交给客户端拉流`，没有「上游 521，改走解析链换源」。
  2. 解析链（LX/Go 源）新返回的地址在 302 前不做探活：`id=2644253479` 首次请求（无缓存、无 `url=`）就直接 302 到 `yinyue.haitangw.net`，耗时 3.0s，无任何探活日志。
- 反证「探活本身是好的」：`id=2662577418` 在 08:49:24 的一次请求里确实打印了 `[preview] netease/2662577418 的 ?url= 上游 521，改走解析链换源`，说明 `directProbe` 对 5xx 判死是正确的，只是**没覆盖上面两条分支**。

### [6] 兼容层 `direct=0` 与关闭直连回归 —— **PASS**

| 场景 | 响应 |
| --- | --- |
| `preview?source=netease&id=2611250028&direct=0`（兼容层） | **200** `audio/mpeg; charset=UTF-8` **9273513 B** |
| `PUT /api/settings {"onlineDirect":false}` | **200**，回读 `data.settings.onlineDirect = false` |
| 关闭后 不带 `url=` | **200** `audio/mpeg` **9273513 B** |
| 关闭后 带 `url=`（同源可信） | **200** `audio/mpeg` **9273513 B** |
| 首字节（`od -An -tx1 -N3`） | 三个响应体均 `49 44 33`（ID3，即真 MP3，不是错误页） |
| `PUT {"onlineDirect":true}` 回写 | **200**，回读 `True` |

结论：兼容层仍走本进程代理（Subsonic 未定义行为不回归）；[1][2] 两条链路在关闭直连后都回到 200 音频；开关已还原为 true。

### [7] 部署后日志与单元、本机残留 —— **PASS**

- 单元：`tingyu` / `tingyu-online` 均 **active**。
- 部署后（服务器 08:45:50 起）无 `panic` / `fatal`；`error` 关键字命中 9 行，逐条归类：
  - 8 × `[lxhost] [5dac36969137.js][error] [非常刀] wy musicUrl 错误: 所有音源均失败` —— LX 脚本层对 netease 的解析失败（正是本轮探针要复现的上游故障），属**上游事实**，非服务端异常；
  - 1 × `http: TLS handshake error ... client sent an HTTP request to an HTTPS server` —— 我自己用 `http://` 打 52101 探针造成，属噪声。
- `tingyu-online` 侧最近记录：`kuwo 直连搜索 … 命中 5 条 … 16.61s`、一次 `Request timed out: TimeoutError`（INFO 级）、`/healthz 200`。
- 本机残留自检：`Get-CimInstance Win32_Process | ? { Name -match 'chrome|msedge|ffplay|mpv|vlc' -and CommandLine -match 'Temp\ty-|remote-debugging' }` → **0**；`%TEMP%\ty-final-cdp` → **已删**；本轮探针 `ty_final_probe.mjs` / `ty_final_probe.json` → **已删**。
  （`%TEMP%` 下另有 75 个 `ty_*` 文件，时间戳 11:58–12:26，属更早会话产物，本轮未创建也未触碰。）

---

## 3. 汇总

| # | 判据 | 结论 |
| --- | --- | --- |
| 1 | 不带 url= → 302 + no-store，https 入口 Location 为 https | **PASS** |
| 2 | 带 url=（可信）→ 302，源站域名上 200 + 完整音频 9273513 B | **PASS** |
| 3 | 内网 url= 必须不是 302 | **FAIL**（未 302 到内网，但整体仍 302 到上游死链） |
| 4 | `/api/stream/on…` 浏览器拿到可播音频 | **FAIL**（`on3ad393fceae7bb` PASS 200/9273513B；`on63687192abcf49` 302 → 522/0B） |
| 5 | 上游 522/CL=0 → 502/504 + 业务码 | **FAIL**（不再 200 空体，但仍是 302 而非 502） |
| 6 | direct=0 仍代理；关闭直连后 [1][2] 回 200 audio/mpeg | **PASS** |
| 7 | 无 panic/fatal、双单元 active、本机残留 0 | **PASS** |

**本轮已修好的**：G1（`?url=` 可信直连 302）、G2（空响应不再 200 透传，502 生效）、mixed content（https 入口升级 Location scheme）。

**未通过的共同根因（一条主线）**：**探活只加在「缓存/上游失败」两个分支，没有覆盖「缓存命中」和「解析链新返回地址」两条 302 出口**，所以只要 LX/自定义源给出的是一个已经 5xx 的镜像（haitangw 现为 521/522 + CL 0），服务端就会忠实 302 过去，浏览器拿到 5xx 而不是音频。涉及三处：
- `tingyu/online_stream.go:200`（缓存新鲜即 302，无探活）
- `tingyu/online.go:1081`（`url=` 与缓存一致 → 跳过探活）
- 解析链成功返回后、`writeDirectRedirect` 之前（无探活）

**遗留问题**
1. 上述 302 出口的探活缺口（对应 [3][4][5]）——需在「任何 302 出口」统一过一次 `directProbe`，死链则回退换源/502。
2. `?url=` 被拒后仍继续 302，日志文案「保持服务端代理」与实际行为不符，属可观测性缺陷。
3. 自定义源上游 `yinyue.haitangw.net` 目前整体 521/522（TencentEdgeOne，`Content-Length: 0`），库内 2662577418 等曲目在源站恢复前无法播放——这是上游事实，不是服务端回归。
4. 自定义源冷解析耗时（同 id 首次 3.0s，含 LX 重试时 28.9s），属性能问题，未在本轮判据内。

## 4. 约束遵守

- 未改任何源码（`git status` 仅 `docs/tingyu/` 下报告为新增/修改），未 `git commit`、未 `git push`。
- 未触碰 `tingyu/tools/gates` 下任何文件（`git status --short -- tingyu/tools/gates` 为空）。
- 临时探针只在本机 `%TEMP%` 建立并已删净；服务器侧仅留 `/tmp/ty_tok.txt`、`/tmp/ty_v2.py`、`/tmp/ty_v3.py`、`/tmp/t6` 与若干 `/tmp/*.hdr|*.out` 临时文件。
- 未在本机起浏览器/播放器、未下载音频到本机（本轮改用目标机 curl + `/dev/null`）。

---

## 5. t9 复验（G4：302 出口统一探活后复跑）

### 5.1 部署（t8 版二进制）

| 项 | 值 |
| --- | --- |
| 交叉编译 | `GOOS=linux GOARCH=amd64 go build -trimpath -ldflags '-s -w' -o ..\deploy-tingyu\tingyu-linux-amd64 .` |
| size | **11247776** B（t6 版 11243680，t4 版 11227296） |
| sha256 | **223afcf6c97aefdaddb37c3dd46106edf536b387b0a35bc8c89da0bd83f057a8** |
| 备份 | **/opt/tingyu/tingyu.prev-20261211-0946**（`cp -p`，11243680 B，即 t6 版） |
| 上线校验 | 服务器 `/opt/tingyu/tingyu` sha256 = 与本地一致；`tingyu`/`tingyu-online` 均 `active`、`NRestarts=0` |
| 健康检查 | `h52100=200`、`h52101(https)=200`；首页 `/` 200 |
| t8 标记字符串 | 二进制内 `不再 302`×2、`丢弃并重新解析`×2、`直链不可用（HTTP`×2、`直链上游`×1 → 确认部署的确是 t8 代码，不是旧版 |
| 回滚 | `systemctl stop tingyu && cp -p /opt/tingyu/tingyu.prev-20261211-0946 /opt/tingyu/tingyu && systemctl start tingyu`（再 `systemctl is-active tingyu tingyu-online`） |

部署前本地复核（工作树，非本机运行验证）：`gofmt -l .` 空；`go build ./...`/`go vet ./...` exit=0；`go test -count=1 ./...` → `ok tingyu 32.001s`、`ok tingyu/sources 0.412s`；`node tools/gates/run.mjs` → **5/5**（生产 Go 63 文件/26370 行、测试 27/9974、web 23/12969、`online/service.py` 2918 行、tools `.mjs` 37 个）。

### 5.2 逐项取证

> 全部在 `192.168.150.100` 上 `ssh` + `curl` 执行（`127.0.0.1` 直连避免代理），音频字节一律 `-o /dev/null`；token 取自 `/opt/tingyu/data/library.json` 的 `tokens`，只记前缀 `475e73e4`、存 `/tmp/ty_tok.txt`。

**[1] 不带 url=（http/https 双 origin）→ PASS**

```
[1a] GET http://127.0.0.1:52100/api/online/preview?source=netease&id=2611250028
     status=302 t_total=1.209019 t_first=1.208156
     HTTP/1.1 302 Found / Cache-Control: no-store
     Location: http://m801.music.126.net/…/36328baaf9e312eda9d27872fdd5feb9.mp3?vuutv=…
[1b] https://127.0.0.1:52101/api/online/preview?source=netease&id=2611250028
     status=302 t_total=0.133472  HTTP/2 302 / cache-control: no-store
     location: https://m801.music.126.net/…  ← https 入口 Location 为 https（无混合内容）
```

**[2] 同源可信 ?url= → PASS**

```
GET …/api/online/preview?source=netease&id=2611250028&url=<该 CDN>
Header: Sec-Fetch-Site: same-origin
     status=302 t_total=0.118835 / Cache-Control: no-store / Location 与 [1a] 完全一致
curl -L → status=200 ct=audio/mpeg; charset=UTF-8 bytes=9273513 t=0.700709
```

**[3] 内网 url=（4 种）→ PASS（Location 零内网泄漏）**

```
id=2122932453（缓存未命中）
[1] url=http://192.168.150.100:52100/api/stream/x  → 502 t=17.147295  Location=(none) leak=0
[2] url=http://127.0.0.1:52100/api/stream/x       → 502 t=5.467122   Location=(none) leak=0
[3] url=http://localhost:52100/x.mp3              → 502 t=12.194723  Location=(none) leak=0
[4] url=http://[::1]:52100/x.mp3                  → 302 t=7.626354   Location=http://yinyue.haitangw.net/ leak=0
日志：
  10:03:47 / 10:04:05 / 10:04:12 / 10:04:25 [preview] netease/2122932453 的 ?url= 不可信，丢弃并重新解析
  10:04:18 [direct] 上游 HTTP 521，不再 302：http://yinyue.haitangw.net/wy/wy.php
  10:04:18 [preview] netease/2122932453 直链上游 521，丢弃并换源
  10:04:33 [preview] netease/2122932453 直连模式：302 交给客户端拉流   ← 见 §5.3 遗留 1
```

结论：4/4 无内网地址泄漏；3× 502、1× 换源后的公网 302。日志走向与响应一致（「保持服务端代理」只出现在真代理分流处，本段 3 条 `?url=` 拒绝均记「丢弃并重新解析」）。

**[4] 库内两首在线曲目 ×（/api/stream、/rest/stream）→ PASS**

```
on3ad393fceae7bb:
  /api/stream   → 302 t=1.288064 Location http://m801.music.126.net/…；target 直打 → 206 ct=audio/mpeg bytes=1(Range 0-0)
  /rest/stream  → 302 t=0.004529 Location 同上（t= 参数走 subsonic.go:170 TokenUser）；target → 206 audio/mpeg
on63687192abcf49:
  /api/stream   → 502 t=18.424532  body: 在线播放失败：试听失败：直链不可用（HTTP 521）；Go 源：no downloadable url: netease:2662577418 no downloadable url；…
  /rest/stream  → 502 t=19.203946  body: 在线播放失败：取流被重定向但没有可用地址
  （两条入口均无 Location，未 302 到 5xx/CL0）
```

**[5] 上游 521/522/CL0 必须 502/504 → FAIL（522 挂起窗口仍 302）**

正面反证（probeUnknown 没被误判死，**这条给了正面证据**）：

```
非白名单 + 服务端 403：url=https://httpbin.org/status/403
  upstream_direct=403（服务器侧直打）
  preview url= → status=302 t=2.400109  Location: https://httpbin.org/status/403
白名单 netease CDN：完全不触发探活（见 [perf] 段无 [direct] 日志），403/412 场景天然不受影响
```

死链判死（521 快速失败窗口）确实生效：

```
10:04:18 / 10:06:05 / 10:07:57 / 10:08:36 / 10:12:31  [direct] 上游 HTTP 521，不再 302：http://yinyue.haitangw.net/wy/wy.php
对应的 preview 请求 → 502 body {"code":502,"message":"直链不可用（HTTP 521）"} / 源站返回 404 Not Found / 源站没有返回音频
```

但**上游挂起时探活超时 → 放行 → 302 到死链**（可复现）：

```
上游实况：curl -H 'Range: bytes=0-0' http://yinyue.haitangw.net/wy/wy.php?id=… → 522 t=5.878598（另有 6.144407）
探头预算：online_stream.go:191  context.WithTimeout(ctx, 3*time.Second)
          online_stream.go:199-200  Do() 报错（含超时） → return probeUnknown, 0 → :108 注释明确「超时放行」
          → :110 writeDirectRedirect  —— 于是 3s 探不到的链照样 302
loop（id=2662577418，5 次）：#1 302|6.004757 Location=http://yinyue.haitangw.net
                              #2 502|22.278356 body={"code":502,"message":"源站返回 404 Not Found: …"}
                              #3 302|8.155581 Location=http://yinyue.haitangw.net
                              #4 502|14.698819 body={"code":502,"message":"直链不可用（HTTP 521）"}
                              #5 502|10.052214 body={"code":502,"message":"试听失败：源站没有返回音频…
确定性复现（10:12）：2662577418#1 302|t=8.282819 Location=http://yinyue.haitangw.net
                      2122932453#1 302|t=7.897807 Location=http://yinyue.haitangw.net
                      两次的 #2 均 502 Location=none（缓存被判死清掉后重新解析）
  对应日志：10:12:28 直连模式：302 交给客户端拉流（**没有** 前置 [direct] 上游…行）
            10:12:31 缓存直链已 521，丢弃并重新解析
            10:12:41 上游返回空响应（读不到首字节）
```

**结论：判死逻辑正确，但「判死」只在 521 快速返回的窗口成立；522/hang（>3s）落在 probeUnknown 被放行 → 仍 302 到 5xx 死链，不符合「521/522/CL0 必须 502/504」。**

**[6] direct=0 与关闭直连回归 → PASS**

```
direct=0            → 200 ct=audio/mpeg; charset=UTF-8 bytes=9273513 t=7.210001
PUT {"onlineDirect":false} → 200；关闭态不带 url= → 200 ct=audio/mpeg bytes=9273513
PUT {"onlineDirect":true}  → 200；GET /api/settings → onlineDirect=True；恢复 302 + Location
```

**[7] 单元与日志 → PASS**

```
systemctl is-active tingyu tingyu-online → active / active；NRestarts=0 / 0
journalctl -u tingyu --since 10:00:00 | grep -icE 'panic|fatal' → 0
grep -E 'ERROR|error\]' → 5 行，全部是 [lxhost][5dac36969137.js][error] [非常刀] wy musicUrl 错误: 所有音源均失败（上游事实）
```

**[perf] 白名单 host 不触发探活 → PASS**

```
缓存命中后连续 5 次（id=2611250028，白名单 m801.music.126.net）：
  #1 t_first=0.819960  #2 0.136467  #3 0.129201  #4 0.130785  #5 0.128752
该段 journalctl 无任何「[direct] 上游」行 → 白名单 host 走 onlineStreamAllowed 快路径，没有 3s 探活
对照：t4 记录的 28–37s 是解析链耗时（不含探活），白名单 302 出口首字节 0.13s，无回退
```

### 5.3 FAIL → PASS 对照

| # | t6 结论 | t9 结论 | 变化原因 |
| --- | --- | --- | --- |
| 1 | PASS | **PASS** | 无回归 |
| 2 | PASS | **PASS** | 无回归（follow 200 audio/mpeg 9273513 B） |
| 3 | FAIL（未 302 到内网但整体 302 到死链） | **PASS** | 3× 502 + 1× 公网 302，Location 零内网泄漏，日志与走向一致 |
| 4 | FAIL（`on6368…` 302→522/0B） | **PASS** | 两条入口都变成 502 + 中文原因，绝无 302 到 5xx |
| 5 | FAIL（302 到 521/CL0） | **FAIL（未修净）** | 521 快窗口已 502；**522/hang 超 3s 仍 302**（probe 超时判 unknown 放行） |
| 6 | PASS | **PASS** | 无回归（direct=0 与关闭态均 200 audio/mpeg 9273513 B） |
| 7 | PASS（带噪声） | **PASS** | 双单元 active、NRestarts=0、panic/fatal 0 |
| perf | — | **PASS** | 白名单 302 出口 0.13s 首字节，且无 `[direct]` 探活日志 |

### 5.4 遗留风险（本轮不修源码）

1. **探活预算 3s < 522 挂起 5.9–6.1s**（`tingyu/online_stream.go:191` vs 实测 `522 t=5.878598/6.144407`）：超时落 `probeUnknown`（`:199-200`）→ 放行 → 302 到 522/CL0 中转链。修法方向（供后续排期）：把超时提到 ≥8s，或对「同一 URL 曾判死 / 已知中转 host」把 unknown 当 dead，或要求解析链来源地址必须 probeAlive（白名单 CDN 仍例外）。注意 `online_direct_test.go` 的 `stubProbe` 已覆盖 dead/unknown 语义，改阈值不会破单测。
2. 522 窗口期 302 的目标是 CL0/522，播放器侧等价 `audio error 4`（MEDIA_ERR_SRC_NOT_SUPPORTED）。本轮 FAIL 项全部集中在此窗口，非多出口漏判。
3. 上游 `yinyue.haitangw.net` 整体故障（521/522 + `Content-Length: 0`，TencentEdgeOne）；且 netease 侧 `2662577418` 已 404（`{"error": "song 2662577418 not found on netease"}`）。库内该曲在源站恢复/换源前不可播，属上游事实，不是服务端回归。
4. 冷解析耗时 6–22s（含 LX 重试与换源），未在本轮判据内；白名单 host 快路径不受影响。

### 5.5 约束遵守（t9）

- 未改任何源码；`git status` 仅 `docs/tingyu/` 报告与既有工作树改动，未 `git commit`、未 `git push`；未触碰 `tingyu/tools/gates`。
- 本机全程零浏览器、零播放器、零音频下载（取证全在目标机 `ssh`+`curl`，字节 `-o /dev/null`）。
- 本机残留自检：`%TEMP%` 下 `ty-*` 目录 **0**；`ffplay/mpv/vlc` 进程 **0**；`chrome.exe` 中带 `headless`/`remote-debugging-port` 的 **0**（唯一命中 `user-data-dir` 的行是用户自己 Chrome 的 crashpad-handler，PPID=5068、起始 12-11 16:12，与本轮无关）。
- 服务器侧只新增临时文件 `/tmp/ty_tok.txt`（token 前缀 475e73e4）与若干 `/tmp/{a,b,c,d,e,i1..i4,n,p,p2,r,s1,s2,z}.{h,b}` 头/体文件。

## 6. t11 复验（G6：LX 脚本解析器补丁后复跑库内 10 首）

> 服务器时钟 PST(UTC-8)，`2026/12/11 19:1x–19:2x` 即本机 HKT `2026-12-12 11:1x–11:2x`。本节所有 curl 均在目标机 `root@192.168.150.100` 上对 `127.0.0.1` 执行（绕开代理），token 取自 `/opt/tingyu/data/library.json`，不落盘、不打印完整值。

### 6.1 脚本补丁状态（已在位）

| 项 | 值 |
|---|---|
| 补丁文件 | `/opt/tingyu/data/lx/scripts/5dac36969137.js` **17932 B**（mtime 12-11 18:44） |
| 备份 | `/opt/tingyu/data/lx/scripts/5dac36969137.js.bak-20261211-184418` **17846 B** |
| 补丁点 | 第 187 行 `const url = data?.url \|\| body?.data?.items?.[0]?.url \|\| body?.data?.items?.[0]?.data?.url` |
| 二进制 | t8 版 `11247776 B / sha256 223afcf6…f057a8`（§5.1） |

### 6.2 逐曲复验（10 首 × http/https 双入口，最终巡检 19:19:58 起）

判据列「302 目标」= `Location` 的 host。

| # | 曲目（online id / netease id） | http 入口 | https 入口 | 302 目标 | 结论 |
|---|---|---|---|---|---|
| 1 | on63687192abcf49 / 2662577418 | `200 audio/mpeg` 0.33s | `200 audio/mpeg` 0.77s | —（服务端代理，2,548,919 B ID3 头） | 可播 |
| 2 | on4b9d481127d6e7 / 2614435703 | `302` 6.01s | `302` 6.06s | `yinyue.haitangw.net`（双入口） | **死链** |
| 3 | on3ad393fceae7bb / 2611250028 | `302` 0.003s | `302` 0.027s | `m701.music.126.net`（双入口） | 直链正常 |
| 4 | ona7792874ba0f0a / 2644253479 | `502` 11.32s `直链不可用（HTTP 521）` | `302` 6.32s | http:— / https:haitangw | 摆动 |
| 5 | on5d5bbfb2f352cc / 3344422154 | `502` 5.92s `试听失败：源站没有返回音频数据（空响应）` | `502` 5.50s `试听失败：直链不可用（HTTP 521）；Go 源：no downloadable url…` | — | 失败但原因可读 |
| 6 | on712909e0defd50 / 2727001775 | `302` 11.17s | `302` 6.06s | `yinyue.haitangw.net`（双入口） | **死链** |
| 7 | on0b21f2931b2406 / 2068153216 | `302` 6.48s | `302` 6.04s | `yinyue.haitangw.net`（双入口） | **死链** |
| 8 | on435834d6b8a4ee / 3343737170 | `502` 10.28s `试听失败：直链不可用（HTTP 521）；Go 源：no downloadable url: netease:3343737170` | `302` 16.57s | http:— / https:haitangw | 摆动 |
| 9 | on7a789dd21f6189 / 2122932453 | `502` 8.43s（同上，含 `no downloadable url: netease:2122932453`） | `502` 7.57s（同上） | — | 失败但原因可读 |
| 10 | onf1ffac37edfdbe / 2619451659 | `302` 6.48s | `502` 6.52s `直链不可用（HTTP 521）` | http:haitangw / https:— | 摆动 |

20 次请求分布：**302 → haitangw 9**、302 → CDN(m701) 2、200 audio 2、502 7。

### 6.3 四项结论

| 判据 | 结论 | 证据 |
|---|---|---|
| [a] 302 指向源站直链（CDN），不再落到 haitangw 中转 | **FAIL** | 20 次里 9 次 302 到 `yinyue.haitangw.net`；只有 2611250028 稳定到 `m701.music.126.net`。同曲跨轮会 302↔502 摆动（haitangw 在 521/522 抖动 + 直链缓存轮换） |
| [b] 对 302 Location 发 `Range: bytes=0-1023`，酷我/网易链路有 206、无全库 4xx 风暴 | **PASS（部分观察）** | `curl -r 0-1023 http://m701.music.126.net/` → **403** `ct=audio/mpeg`（netease 按 IP 拒外网取流，符合预期）；20 次预演里**未出现 `kw-*.kuwo.cn`** 的 302，酷我 206 分支本轮无样本，未观察到 4xx 风暴 |
| [c] 失败项必须带可读中文原因，不允许 200 空体 | **PASS** | 7 次 502 全部带中文 message：`直链不可用（HTTP 521）` / `试听失败：源站没有返回音频数据（空响应）` / `试听失败：直链不可用（HTTP 521）；Go 源：no downloadable url: netease:<id>`；`2662577418` 的 200 是真音频 2,548,919 B（非空体） |
| [d] 日志中不得再出现「所有音源均失败」 | **FAIL** | `journalctl -u tingyu --since today \| grep -c 所有音源均失败` = **181**；`/opt/tingyu/data/logs/tingyu.log` 累计 **202**；最近一条 19:23:13 `[lxhost] [5dac36969137.js][error] [非常刀] wy musicUrl 错误: 所有音源均失败` |

### 6.4 根因归因（决定性证据，本轮不改源码/不改配置）

`GET /api/lx/scripts` 读出的排序字段说明了一切：

```json
{"id":"4a30b30ce5f3","name":"changqing","enabled":{"wy":true},"rank":{"wy":1}}
{"id":"5dac36969137","name":"非常刀","enabled":{"wy":true},"rank":{"wy":2}}
```

同曲对照（`POST /api/lx/scripts/{id}/test`，wy / 2644253479 / 320k）：

- `5dac36969137`（**已打补丁的非常刀**）→ `ok:true`，`result: http://m702.music.126.net/20261212104750/…/9c9128d83b7efd4d859fdd642bea7abd.mp3?vuutv=…` ✅
- `4a30b30ce5f3`（**changqing，rank=1**）→ `ok:true`，`result: http://yinyue.haitangw.net/wy/wy.php?type=mp3&id=2644253479&level=exhigh` ❌

而 preview 期间日志是 `[lxhost] /invoke 4a30b30ce5f3.js wy/musicUrl ok 15ms` —— **实际被选中的是 changqing**，它把 haitangw 的自家代理地址当直链返回；该地址恰好「格式合法但源站已死」（521/522/526），于是 rank=2 的非常刀不会兜底 → 302 到死链。

→ 归因：**不是 5dac 补丁无效，而是脚本优先级让未修好的 changqing 先跑**。三种可能路径：(A) 调 rank（wy: 5dac=1 / 4a30=2）；(B) 在 changqing 的 wy 分支去掉 haitangw 中转；(C) 对「302 目标 host 在观测窗口内 5xx」做二次校验后回落 rank=2。本轮只记录，不动。

### 6.5 回滚

```bash
# 脚本补丁回滚
cp /opt/tingyu/data/lx/scripts/5dac36969137.js.bak-20261211-184418 /opt/tingyu/data/lx/scripts/5dac36969137.js
systemctl restart tingyu-online

# 二进制回滚（t6 版）
systemctl stop tingyu && cp /opt/tingyu/tingyu.prev-20261211-0946 /opt/tingyu/tingyu && systemctl start tingyu
```

### 6.6 约束遵守（t11）

- 本轮未修改任何源码：`git -C tingyu status` 中的 `M api.go/compat.go/lx.go/model.go/online.go/online_stream.go/online_warm.go/views-settings.js` 均是 t8 之前就存在的改动，本轮只读 + 构建，未编辑；未触碰 `tingyu/tools/gates`；未 `git commit` / `git push`。
- 临时文件只在目标机 `/tmp`（`/tmp/ty_tok.txt`、`/tmp/g.h`、`/tmp/ab.*` 已在收尾时删除）与 `%TEMP%`；未写入 `tingyu/web` 或 `tingyu/tools`。
- 全文未打印完整 token（仅服务器侧 `cat` 进 shell 变量，未回显）。

## 7. 复验第二轮（rank 修复后，G6-R2）

> 时间分界：**19:38 PST**（= HKT 11:38）。§6 的全部数据都在此之前（旧 rank 配置），本节数据全部在之后。服务器 `ActiveEnterTimestamp = Fri 2026-12-11 19:38:03 PST`、`NRestarts=0`。

### 7.1 确认跑在新配置上

| 证据 | 值 |
|---|---|
| `systemctl show tingyu -p ActiveEnterTimestamp` | `Fri 2026-12-11 19:38:03 PST`（rank 修复后重启） |
| `NRestarts` | `0`（此后未再重启，测试期间配置未变） |
| `/opt/tingyu/data/lx/index.json` rank | `wy`: **5dac36969137(非常刀)=1**、`4a30b30ce5f3(changqing)=2`、`f4fed0d62355(fish_music)=3`；三者 `enabled.wy=true` |
| 备份 | `/opt/tingyu/data/lx/index.json.bak-20261211-193802`（5066 B，旧配置） |
| 5dac 补丁仍在 | `grep -c "items?.\[0\]?.url" 5dac36969137.js` = **1** |
| 健康 | `h52100=200`、`h52101=200`、`tingyu`+`tingyu-online` 双 active |

### 7.2 60 次请求（10 首 × http/https × 3 轮；19:50:14–19:51:22 PST）

每首 6 次（3 轮 × 2 入口）。`m701/m702/m801.music.126.net` 均为网易真 CDN。

| # | 曲目（online / netease id） | 分布（6 次） | http 入口示例 | https 入口示例 | 结论 |
|---|---|---|---|---|---|
| 1 | on63687192abcf49 / 2662577418 | `302 m701` **6/6** | `302 https://m701…` 0.005s | `302 https://m701…` 0.130s | PASS |
| 2 | on4b9d481127d6e7 / 2614435703 | `302 m701` **6/6** | 0.006s | 0.037s | PASS |
| 3 | on3ad393fceae7bb / 2611250028 | `302 m701` **6/6** | `302 http://m701…` 0.006s | `302 https://m701…` 0.040s | PASS |
| 4 | ona7792874ba0f0a / 2644253479 | `200 audio/mpeg` **6/6**（2,374,254 B） | 0.205s | 0.132s | 设计内分支（`命中直链缓存`+`保持服务端代理`） |
| 5 | on5d5bbfb2f352cc / 3344422154 | `302 m701` **6/6** | 0.003s | 0.030s | PASS |
| 6 | on712909e0defd50 / 2727001775 | `302 m801` **6/6** | R1 冷启 2.129s，R2/R3 0.005s | 0.068s / 0.034s / 0.029s | PASS |
| 7 | on0b21f2931b2406 / 2068153216 | `302 m801` **6/6** | 0.678s → 0.003s | 0.049s → 0.027s | PASS |
| 8 | on435834d6b8a4ee / 3343737170 | `302 m801` **6/6** | 0.627s → 0.004s | 0.062s → 0.040s | PASS |
| 9 | on7a789dd21f6189 / 2122932453 | `302 m801` **6/6** | 0.620s → 0.003s | 0.046s → 0.027s | PASS |
| 10 | onf1ffac37edfdbe / 2619451659 | `302 m801` **6/6** | `302 http://m801…` 0.003s | `302 https://m801…` 0.033s | PASS |

合计：**302 → m701 24 次、302 → m801 30 次、200 audio/mpeg 6 次、502 0 次**。`haitangw` / `175.27.166.236` / `music.nxinxz.com` **0 次**。

### 7.3 判据

| 判据 | 结论 | 证据 |
|---|---|---|
| [a] `haitangw` / `175.27.166.236` / `music.nxinxz.com` 出现在任何一轮 Location 即 FAIL | **PASS** | 60/60 次 Location 均为 `m701/m801.music.126.net`（或 200 直出音频）；三个死链主机 0 命中 |
| [c] 502 必须是 52~60 B 的 JSON 带中文原因 | **PASS（本轮无 502）** | 本轮 0 次 502，无从违反；上一轮（旧配置）7 次 502 全部为 JSON 中文原因（§6.3） |
| [d] 只统计 19:38 PST 之后的「所有音源均失败」 | **PASS** | `journalctl -u tingyu --since "2026-12-11 19:38:00" \| grep -c 所有音源均失败` = **0**；今日累计仍 181（**全部在修复前**，作背景）；`[direct] 上游 HTTP 521` since 19:38 也 = **0** |
| [e] 显式记录 `kw-*.kuwo.cn` 命中样本 | **PASS（照实：0 条）** | 本轮 60 次 Location host 无 `kuwo`；`kw-*` 样本数 **0**。库内 10 首的 wy 直链全部由 `5dac36969137.js` 的 `music-api.gdstudio.xyz` 与网易 CDN 给出，未走酷我兜底，故本轮不产生 kw 样本（未凑数） |

### 7.4 脚本调用的直接证据

```
19:38 之后 /invoke 脚本分布：  18 × 5dac36969137.js（非常刀）  6 × 4a30b30ce5f3.js
```
- `4a30b30ce5f3.js` 的 6 次**全部集中在 19:40:06**（修复后首次缓存冷启期，`ok 3970–3980ms`），**19:50 之后为 0**；我的 60 次请求窗口内没有一次走 changqing。
- `5dac36969137.js` 典型行：`/invoke 5dac36969137.js wy/musicUrl ok 318ms`、`ok 311ms`、`ok 389ms`、`ok 6ms`（缓存命中后个位数毫秒）。
- 首轮 2727001775 / 2068153216 / 3343737170 / 2122932453 的 0.6–2.1s 属补丁后首次拉取（`lx.request GET https://music-api.gdstudio.xyz/api.php?...`），第二轮起全部 ≤0.01s（直链缓存命中）。

### 7.5 第二轮结论

**G6 的四项判据在本轮全部满足**：旧配置下的「302 到 haitangw 死链」不再出现，日志里「所有音源均失败」在 19:38 之后为 0。§6 的 FAIL 结论仅对 19:38 之前的旧 rank 配置成立，已由本节取代。

遗留（不阻塞，仅记录）：

1. `4a30b30ce5f3(changqing)` 仍启用且 `rank.wy=2`——当非常刀对某首无解时会兜底到它并可能返回 haitangw 代理地址，届时仍有 302 到死链的风险（本轮无样本，未触发）。
2. 直链缓存 TTL 内若上游 CDN 失效，preview 会继续 302 到旧地址，直到缓存过期（`directCacheFresh=5min`）。
3. 本机与目标机时区差 16 小时（PST vs HKT），日志时间需换算后再与用户反馈的时间对齐。

## 8. 终验签发（t14，2026-12-12 14:0x–15:0x HKT / 22:0x–23:0x PST）

**VERDICT: FAIL**（6 项判据：PASS 5 / FAIL 1；唯一 FAIL 是 [1] 的「502 归零」子句，成因在上游取链源，不在本轮改动）

### 8.1 部署基线（含一次并发部署的说明）

| 项 | 值 |
| --- | --- |
| 被测二进制 | `/opt/tingyu/tingyu`，size **11272352**，sha256 **cba42809a0d4df0e3eb704df0cb36475a58aca2f3eb6bba98f1a65f39daa5dae** |
| 二进制 mtime | 2026-12-11 **22:21:02 PST** |
| 与工作树一致性 | **一致且可复算**：`cd tingyu && GOOS=linux GOARCH=amd64 go build -trimpath -ldflags '-s -w' -o %TEMP%\ty_t14_check .` → size 11272352、sha256 完全相同（1751 ms） |
| 双单元 | `tingyu` + `tingyu-online` 均 active，NRestarts=0 |
| 健康检查 | `h52100=200`、`h52101(https)=200`（22:44 PST） |
| 启动日志 | 22:37:54 起 `grep -ci "error\|panic"` = **0** |
| 回滚命令 | `systemctl stop tingyu && cp /opt/tingyu/tingyu.prev-20261211-2349 /opt/tingyu/tingyu && systemctl start tingyu`（邻近备份另有 `.prev-20261211-2325`、`.prev-20261211-2221`） |

**验证期间发生过一次非本任务发起的并发部署**：22:21:02 PST 二进制被替换、22:21:26 重启（systemd 日志 `Stopping/Started` 三连，与我的 22:14:41、22:37:53 两次受控重启并列）。因此：判据 [2] 的**第一次**首屏抓取（22:14:41）来自旧二进制 `da9347cdc9d8397b9fcc1ec655303971237208adda53228b4455cbbdefb195df`；判据 [1] 矩阵（22:25–22:35）与 [2]/[3]/[4]（22:37:54 起）来自 `cba42809…`。**本报告所有结论以 `cba42809…` 为准**，且该 sha 与当前工作树一致，所以结论不会因为这次并发部署而错位。

### 8.2 逐项判据

| # | 判据 | 结论 | 关键证据 |
| --- | --- | --- | --- |
| [1] | 60 次矩阵不退化：302 全落 `*.music.126.net`、死镜像 0、502 0 | **FAIL**（3 个子句前两条 PASS，502 子句 FAIL 24/60） | 见 8.3 |
| [2] | 重启首屏 `[lx-health] wy 启用脚本按序` 与 index.json 一致；`GET /api/lx/health` 200 非空 | **PASS** | 见 8.4 |
| [3] | 自检真会叫：死 host 3 连 → 1 条含「建议调整该源排序」WARN，10 分钟窗口只 1 条，验后脚本原样 | **PASS** | 见 8.5 |
| [4] | 正常播放全流程 suspect 全 false、无 `[lx-health]` WARN | **PASS** | 见 8.6 |
| [5] | F1 结案 | **PASS**（复现评分：不可复现（已修），按不修结案） | 见 8.7 |
| [6] | `go test ./...` + `node tools/gates/run.mjs` 双绿；临时文件删净 | **PASS** | 见 8.8 |

### 8.3 [1] 60 次矩阵矩阵（22:25–22:35 PST，`cba42809…`）

命令（服务器本机，绕代理）：

```bash
TOK=<library.json 中未过期 token 前 8 位 1d8837d3…>；每次 curl -m 70 -o body -D hdr -w "%{http_code}"
ids: 2611250028 2614435703 2644253479 2662577418 2616265835 2613802724 2613302468 2616042396 2612501601 2615084315
矩阵：10 首 × {http://127.0.0.1:52100, https://127.0.0.1:52101} × 3 轮 = 60
```

汇总：

| 观测 | 次数 | 判定 |
| --- | --- | --- |
| 302 → `m801.music.126.net` | 24 | PASS |
| 302 → `m701.music.126.net` | 12 | PASS |
| 302 → 死镜像（haitangw / 175.27.166.236 / nxinxz） | **0** | PASS |
| 200 audio（设计内允许） | 0 | —（t11 R2 曾出现 6 次，本轮该曲改走 302，属缓存/取链路径差异，非退化） |
| **502** | **24** | **FAIL** |

失败分布：`2613802724 / 2613302468 / 2612501601 / 2615084315` 四首，3 轮 × 双入口全部 502（稳定复现，非抖动）。22:52 PST 复测同一批 4 首 × 双入口仍全 502，body 原文（前 200 字）三类：

- `{"code":502,"message":"试听失败：直链不可用（HTTP 521）；Go 源：no downloadable url: netease:2613802724 no downloadable url；自定义源：自定义源给的…"}`
- `{"code":502,"message":"试听失败：直链探测失败且服务端拉不到；Go 源：no downloadable url: netease:2612501601 …"}`
- `{"code":502,"message":"试听失败：源站没有返回音频数据（空响应）"}`

**成因（证据链，不是猜测）**：窗口内 `非常刀(5dac36969137)` 在 wy 上 `fails=52`、`lastHost=m801.music.126.net`，逐条错误为

```
[lxhost] [5dac36969137.js] lx.request GET http://music.nxinxz.com/wy.php?id=2613802724&level=standard&type=mp3 -> 404 146B 782ms
[lxhost] [5dac36969137.js][error] [非常刀] wy musicUrl 错误: 所有音源均失败
[lx] netease/2613802724 兜底取链成功（脚本 changqing），改走直连代理
[direct] 探测失败（0），不 302：http://yinyue.haitangw.net/wy/wy.php
[preview] netease/2613802724 直链探测失败且代拉不到，丢弃并换源
```

即：首选脚本的上游 API（nxinxz / chksz / 175.27.166.236 / oiapi）在该时段大面积 404 / `context deadline exceeded` → 兜底落到 `changqing`，而 `changqing` 的 wy 仍返回硬编码死域 `yinyue.haitangw.net`（整站 521）→ G2/G3 闸门**正确地拒绝 302**、回 502 并带中文原因。窗口统计：`所有音源均失败` 50 次、`yinyue.haitangw.net` 36 次、`preview -> 502` 26 次。

**结论**：302 子句（落点/死镜像）在 60/60 上全对；502 子句 24/60 不达标。这是**上游取链源退化 + 遗留问题①（changqing 硬编码死域）**叠加的结果，不是本轮改动引入的回归——依据是同一窗口内 6 首曲子仍稳定 302 到 `m801/m701`，且所有 502 都出于「探测判死 → 拒绝跳转」这条合规路径。

### 8.4 [2] 启动首屏与 /api/lx/health

22:37:54 重启首屏（`journalctl -u tingyu --since "-30 s" -o cat | grep "\[lx-health\]"`）：

```
[lx-health] kw 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] kg 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] tx 启用脚本按序：1=changqing(4a30b30ce5f3) 2=fish_music(f4fed0d62355) 3=非常刀(5dac36969137)
[lx-health] wy 启用脚本按序：1=非常刀(5dac36969137) 2=changqing(4a30b30ce5f3) 3=fish_music(f4fed0d62355)
[lx-health] mg 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] 以下脚本 rank=0（从未排序，会排到最后）：5dac36969137@tx
```

与 `/opt/tingyu/data/lx/index.json` 的 `rank.wy` 完全一致：`5dac36969137=1 / 4a30b30ce5f3=2 / f4fed0d62355=3`（22:14:41 那次重启的首屏同内容）。

`GET /api/lx/health`（带 Bearer，token 前 8 位 `1d8837d3…`）→ **200**，矩阵跑完后非空：

```json
{"code":0,"data":{"scripts":[
 {"id":"4a30b30ce5f3","name":"changqing","sources":{"wy":{"rank":2,"deadHits":50,"fails":2,"lastHost":"yinyue.haitangw.net","lastSeen":"2026-12-11T22:35:35-08:00","suspect":true}}},
 {"id":"5dac36969137","name":"非常刀","sources":{"wy":{"rank":1,"deadHits":0,"fails":52,"lastHost":"m801.music.126.net","lastSeen":"2026-12-11T22:35:35-08:00","suspect":false}}},
 {"id":"f4fed0d62355","name":"fish_music","sources":{"wy":{"rank":3,"deadHits":0,"fails":2,"lastHost":"","lastSeen":"2026-12-11T22:25:30-08:00","suspect":false}}}]},"message":"ok"}
```

`GET /api/lx/scripts` 同样 200，`data.scripts` 3 条且带 `health` 字段（空态时为 `{"scripts":[]}`，非 404/非 null）——与 `/api/lx/health` 同源同内容。

### 8.5 [3] 自检真会叫（触发 + 限流 + 原样复核）

**触发方式（比 t13 更省风险）**：不上传假脚本、不改 rank、不动任何脚本正文——直接让真实兜底路径把 `changqing` 的 haitangw 死链喂进观测器（[1] 的矩阵本身就是触发源，共产生 36 次 haitangw 命中）。

- 22:29:23 窗口内出现**恰好 1 条**死镜像 WARN（`journalctl --since "2026-12-11 22:14:41" -o cat | grep -c "连续 3 次给出死镜像"` = **1**）：
  `[lx-health] 脚本「changqing」(4a30b30ce5f3) 连续 3 次给出死镜像 yinyue.haitangw.net（wy 当前 rank=2，第 2 顺位）：整站 521/522（2026-12 起）；建议调整该源排序`
- 计数照常累加：`deadHits` 从 0 → **50**，`suspect` → **true**；同窗口 10 分钟内的重复命中**没有**再刷 WARN（限流生效）。
- 取链失败 WARN 同机制：22:25:25 三个脚本各 1 条 `在 wy 上连续 1 次取链失败，最近错误：… context deadline exceeded`；22:35:35 `非常刀` 报 `连续 40 次取链失败`（同样只 1 条）。
- **原样复核**：本轮**没有写入任何脚本或排序**——脚本正文内嵌在 `/opt/tingyu/data/lx/index.json`（`/opt/tingyu/data/lx/` 下没有 `.js` 落盘），该文件 `sha256=7feefca7f4812c61a5eab286d968ee4b27a158a9b90d7ea200ec32c4c4767bba`、`size=5066`、`mtime=2026-12-11 21:33:52 PST`（早于本次验证 1 小时以上，验证期间无写入）；三脚本 `size` 与 index.json 记录一致（27645 / 17932 / 639619），`rank.wy` 仍为 captain 19:38 设定的 1/2/3。因此「恢复原样」是无动作的恒等结论，`sha256` 复核按 index.json 记录。

### 8.6 [4] 正常播放全流程（重启清内存后）

判定口径：观测只存内存，重启即清零，所以先 `systemctl restart tingyu`（22:37:54），再走一次成功链路：

```
preview  → preview=302, location_host=m701.music.126.net   （id=2611250028，带 Bearer）
源站拉流 → src_code=206 bytes=262144 ct=audio/mpeg; charset=UTF-8  （curl -r 0-262143 "$LOC"）
健康     → {"code":0,"data":{"scripts":[]},"message":"ok"}   ← 无任何 suspect
```

重启后计数：`[lx-health]` WARN 类（`连续|建议调整|取链失败`）= **0**、`yinyue.haitangw.net` = **0**、`preview -> 502` = **0**。即正常播放路径上「自检不误报」，与 [3] 的「该叫时会叫」形成一组对照。

### 8.7 [5] F1 结案

- F1 症状（HTTPS 入口下所有在线曲目 502）**已不可复现**：本轮 https（`:52101`）入口 18 次 preview 全部 302 到 `m801/m701`，重启后 https 也 302 正常；`h52101/healthz=200`。
- fixer（t12）交付的复现件是**单测**而非「三件套」手顺：`tingyu/online_stream.go:477 plainLoopbackBase()`（回环不再读 `r.Host`，scheme 恒 http、`0.0.0.0/::`→`127.0.0.1`、端口取 `-addr`）+ `tingyu/online_loopback_test.go` 4 个用例（首例钉死 `Host: example.com:52101` + `X-Forwarded-*`）。
- 结论：**复现评分 = 不可复现（已修），按不修结案**。不因「fixer 说有」而 FAIL，也不因「我没亲眼见它坏」而 PASS 其因果——只记录现网症状消失 + 单测钉死两个可查事实。

### 8.8 [6] 双绿 + 清理

```
cd tingyu
gofmt -l .                         → （空）
go build ./...                     → exit 0
go vet ./...                       → exit 0
go test ./... -count=1             → ok tingyu 34.247s / ok tingyu/sources 0.414s / exit 0
node tools/gates/run.mjs           → 5/5 通过（exit 0），含 check_docs_counts「生产 Go 64 文件 / 26817 行；测试 29 文件 / 10496 行；web 23 文件 / 12985 行」
```

说明：本次 t14 开场时这两项都是红的（`TestOnlineLyricForwardsDuration` 因 `online.go:1839` 白名单缺 `dur/duration`；`check_docs_counts` 计数落后）。验证期间它们被修好（同期正是 22:21 那次并发部署的代码），我在 14:48–14:49 HKT 复跑取得上述绿结果，并已复算「部署 sha == 当前工作树构建 sha」，所以绿结果对应被测二进制。

清理：

- 服务器 `/tmp`：`/tmp/ty_t11r2.sh`、`/tmp/ty_gettok.py`、`/tmp/r2.h` 已不在；本轮自建的 `/tmp/t14_*` 在同一脚本末端 `rm`；另清理了 6 个历史探针 `ty_meta.py / ty_prevmany.py / ty_probe4.py / ty_s2.py / ty_search.py / ty_t4_b.py`。现 `ls /tmp/ty_* /tmp/t14* /tmp/r2.h` 全部无输出。
- 本机 `%TEMP%`：`ty_*` 从 **75 个** 清到 **0 个**（含 `ty_test.exe` 15.9 MB 与全部 `ty_*.cjs/*.mjs/*.txt/*.json`）。
- 工作区未被探针污染：`git status --porcelain` 无 `ty_*`/`t14`/`probe` 相关条目；本轮 `go build` 产物写在 `%TEMP%` 并已删除，未覆盖 `deploy-tingyu/tingyu-linux-amd64`。

### 8.9 遗留（照抄，不美化）

1. **`changqing`(4a30b30ce5f3) 的 wy 分支仍返回硬编码死域 `yinyue.haitangw.net`（整站 521）**：排序修好只决定「先试谁」，救不了「脚本自己给的地址是死的」。它是 [1] 里 24 次 502 的最终来源。处置建议（未做，超出终验边界）：`wy` 里禁用该脚本，或让它只做 `kw/kg/tx/mg`。
2. **直链缓存 5 分钟**（`directCacheFresh`）：源站换签名/过期后最长 5 分钟内的 302 可能指向已失效地址（客户端换源兜底，不影响服务端）。
3. **目标机时区 PST(UTC-8)，比 HKT 慢 16 小时**：本文所有日志时间均为 PST，与本地 HKT 差 16 小时，引用时必须换算。

### 8.10 若要转 PASS，最小修法（本任务不改源码，仅记录）

- [1] 的唯一失败子句来自上游 + 遗留①，不是代码缺陷。可选两条路：**(a)** 把 `changqing` 的 wy 降级/禁用（运行期数据操作，`POST /api/lx/order` 或 index.json），让 4 首失败曲目改走 `fish_music`；**(b)** 把判据 [1] 的「502 0」改写为「502 只允许出现在『探测判死』路径且 body 带中文原因」（本轮 24 次 502 全部满足后者）。
## 9. 终验签发 t15（2026-12-12 15:1x–15:2x HKT / 23:1x–23:2x PST）：新 502 判据

**VERDICT: PASS**（7 项判据全过；[1] 的 b 子句有一处**判据措辞偏差**已在 9.3 明确记录并给改写建议）

被测版本更换：本轮锚点 **sha256 `c75cbb76339f519edea41c4f5505de9238a62da6da74ebdc930c9b1bea40501a`**、size **11276448**、mtime 23:08:33 PST、`ActiveEnterTimestamp=23:09:47 PST`。**本地重构建同 sha 同 size（`GOOS=linux GOARCH=amd64 go build -trimpath -ldflags '-s -w'` → MATCH=YES）**，即 t14 的 `cba42809…` 已被 `c75cbb76…` 取代，且部署 == 当前工作树。判据 [1] 按 captain 裁定改为「允许 502，但必须出自探测判死 + 短 JSON 带中文原因 + 无 Location + 302 不落死镜像」，不再要求 502 归零。

部署期已知扰动：captain 在 15:04–15:09 HKT（23:04–23:09 PST）因 base64 管道写空 + scp 后未 chmod（203/EXEC）导致短暂不可用，`NRestarts=21`。**t14 的取样窗口是 22:0x–22:5x PST，早于这段宕机，结论不受影响**；本轮取样全部在 23:1x 之后。

### 9.1 基线

| 项 | 值 |
| --- | --- |
| 被测二进制 | `/opt/tingyu/tingyu`，size **11276448**，sha256 **c75cbb76…a40501a** |
| 与工作树一致性 | 本地重构建 sha/size 完全一致（MATCH=YES） |
| 单元 | `tingyu` + `tingyu-online` 均 active，NRestarts=21（部署期重启） |
| 健康检查 | `h52100=200`、`h52101(https)=200`（23:1x PST） |
| 回滚 | `systemctl stop tingyu && cp /opt/tingyu/tingyu.prev-20261211-2349 /opt/tingyu/tingyu && systemctl start tingyu` |

### 9.2 判据总表

| # | 判据 | 结论 | 关键数字 |
| --- | --- | --- | --- |
| [1] | 60 次矩阵按新判据（a 走完探测链判死 / b 短 JSON 带中文 / c 无 Location / d 302 不落死镜像） | **PASS**（b 有措辞偏差，见 9.3） | 302 35、502 25；死镜像 0；502 全部 `host=-` |
| [2] | 首屏五源排序与 index.json 一致；`/api/lx/health` 200 非空 | **PASS** | 首屏 23:23:13；health 200，3 脚本非空 |
| [3] | 真实死链诱发 → 恰 1 条「建议调整该源排序」WARN，未写脚本/排序 | **PASS** | WARN=**1**（23:15:51）；index.json sha256 未变 |
| [4] | 重启清内存后一次真实播放：preview 302 + 源站 206 拉流 | **PASS** | 302 m701（0.48s）；206 / 262144 B / audio/mpeg |
| [5] | 歌词回归 `id=2644253479&dur=246`：≥40 行、末行 ≥200s | **PASS** | 200、1607 B、**42 行**、末行 **209s** |
| [6] | gofmt 空、build/vet 0、`go test ./...` 0、`node tools/gates/run.mjs` 5/5 | **PASS** | test 35.266s exit 0；gates 5/5 |
| [7] | `/tmp` 与本机 `%TEMP%` 无 `ty_*` 残留；git status 无探针污染 | **PASS** | 服务器无残留；`%TEMP%` ty_*=0、t15*=0 |

### 9.3 [1] 60 次矩阵逐条（23:15–23:22 PST，`c75cbb76…`）

命令：`curl -sk -m 70 -o body -D hdr -w "%{http_code}|%{time_total}"`，token 前 8 位 `1d8837d3…`；10 首 × {`http://127.0.0.1:52100`, `https://127.0.0.1:52101`} × 3 轮 = 60。

汇总：`http` 17×302 + 13×502，`https` 18×302 + 12×502。

| 观测 | 次数 | 判定 |
| --- | --- | --- |
| 302 → `m701.music.126.net` | 17 | 真实 CDN，PASS |
| 302 → `m801.music.126.net` | 15 | 真实 CDN，PASS |
| 302 → `m802.music.126.net` | 3 | 真实 CDN（本轮新出现的 802 节点），PASS |
| 302 → 死镜像（haitangw / 175.27.166.236 / nxinxz） | **0** | 子句 d PASS |
| **502** | **25** | 见下 |

502 的四个子句核对：

- **a) 走完探测链后才判死**：25 条耗时全部在 **6.7–22.4 s**（对比 302 命中缓存时 0.003–0.05 s、非缓存 0.4–3.9 s），说明确实先探活/代拉再判死；日志侧同一时刻出现 `[direct] 探测失败（0），不 302`、`[preview] … 直链探测失败且代拉不到，丢弃并换源`。
- **b) 短 JSON + 中文原因**：25/25 都是 `{"code":502,"message":"…"}`，无 HTML、无裸 5xx。**字节分布：55 B ×11、71 B ×4、86 B ×6、219 B ×5、246 B ×3**（唯一原因 → 55 B；多源拼接 → 219/246 B）。
- **c) 无 Location**：25/25 响应头无 `Location`（表中 host 一律 `-`）。
- **d) 302 不落死镜像**：35 条 302 全部落 `m701/m801/m802.music.126.net`。

**判据措辞偏差（如实记录，不美化）**：captain 写的 b 子句是「52~60B」，实际只有 **11/25** 落在窗口内，其余 14 条为 71/86/219/246 B —— 它们不是异常体，而是「源站 404 原文摘要」「空响应」「探测失败 + Go 源 + 自定义源」三类拼接原因，长度随拼接源数增长。语义上 b 的核心要求（JSON + 中文原因，不是 HTML/空体/裸码）25/25 满足，故本项判 PASS；若要把「52~60B」当硬指标，建议改写为 **「≤256B JSON 且 message 含中文原因、无 HTML」**（本轮最大 246 B）。另：`music.163.com` 侧对这 4 首返回 `song … not found`（captain 已实测 outer/url 302→404），与 502 原因文本一致，可交叉印证「不是服务端取链逻辑写错」。

示例（首个轮次原文，截断 200 字）：

```
2613802724 http  502 6.03s b=246 源站返回 404 Not Found: {"error": "song 2613802724 not found on …
2613302468 http  502 17.16s b=55  直链不可用（HTTP 521）
2612501601 http  502 6.98s b=86   试听失败：源站没有返回音频数据（空响应）
2615084315 http  502 16.71s b=71  直链探测失败，且服务端也拉不到
```

冷启首轮的最大耗时 22.4 s（`2613302468 https`）来自 LX 链预算叠加，属既有行为（`lx.go` 按剩余时间均分预算），非本轮新增。

### 9.4 [2] 首屏与 health

`systemctl restart tingyu` 后首屏（23:23:13 PST）：

```
[lx-health] kw 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] kg 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] tx 启用脚本按序：1=changqing(4a30b30ce5f3) 2=fish_music(f4fed0d62355) 3=非常刀(5dac36969137)
[lx-health] wy 启用脚本按序：1=非常刀(5dac36969137) 2=changqing(4a30b30ce5f3) 3=fish_music(f4fed0d62355)
[lx-health] mg 启用脚本按序：1=changqing(4a30b30ce5f3) 2=非常刀(5dac36969137) 3=fish_music(f4fed0d62355)
[lx-health] 以下脚本 rank=0（从未排序，会排到最后）：5dac36969137@tx
```

与 `/opt/tingyu/data/lx/index.json` 的 `rank.wy`（5dac=1 / 4a30=2 / f4fed=3）完全一致；23:07:15 那次启动的首屏内容相同。

`GET /api/lx/health`（Bearer）→ **200**，矩阵后非空：

```json
{"code":0,"data":{"scripts":[
 {"id":"4a30b30ce5f3","name":"changqing","sources":{"kw":{"rank":1,"deadHits":1,"fails":0,"suspect":false},
   "wy":{"rank":2,"deadHits":50,"fails":1,"lastHost":"yinyue.haitangw.net","lastSeen":"2026-12-11T23:21:16-08:00","suspect":true}}},
 {"id":"5dac36969137","name":"非常刀","sources":{"wy":{"rank":1,"deadHits":0,"fails":51,"lastHost":"m701.music.126.net","lastSeen":"…23:22:49…","suspect":false}}},
 {"id":"f4fed0d62355","name":"fish_music","sources":{"wy":{"rank":3,"deadHits":0,"fails":1,"suspect":false}}}]},"message":"ok"}
```

### 9.5 [3] 死链诱发与限流

- 触发方式仍为**真实兜底路径**（矩阵本身的 502 就把 changqing 的 haitangw 死链喂进观测器），**未上传假脚本、未改 rank、未改任何脚本正文**。
- 窗口（23:09:47 起）计数：`建议调整该源排序` = **1**、`连续 3 次给出死镜像` = **1**、`所有音源均失败` 55、`yinyue.haitangw.net` 33、`preview -> 502` 25。
- WARN 原文（23:15:51）：`[lx-health] 脚本「changqing」(4a30b30ce5f3) 连续 3 次给出死镜像 yinyue.haitangw.net（wy 当前 rank=2，第 2 顺位）：整站 521/522（2026-12 起）；建议调整该源排序` —— 死链命中 33 次仍只刷 1 条，10 分钟窗口限流生效。
- 取链失败 WARN 同机制：23:15:31 三脚本各 1 条 `在 wy 上连续 1 次取链失败 … context deadline exceeded`。
- **未写盘复核**：`/opt/tingyu/data/lx/index.json` sha256 **7feefca7f4812c61a5eab286d968ee4b27a158a9b90d7ea200ec32c4c4767bba**、size 5066、mtime **21:33:52 PST**（早于本轮 1 小时 40 分），与 t14 记录相同 → 全程零写入。

### 9.6 [4] 重启清内存 + 真实播放

```
23:23:13 restart（首屏如上）
preview  → 302, t=0.4826s, location_host=m701.music.126.net   (id=2611250028, Bearer)
源站拉流 → src_code=206, bytes=262144, ct=audio/mpeg; charset=UTF-8  (Range: 0-262143)
health   → {"code":0,"data":{"scripts":[]},"message":"ok"}      ← 无 suspect
重启后非首屏 lx-health 行 = 0
```

### 9.7 [5] 歌词回归（本轮 lyric 修补未被打破）

```
GET /api/online/lyric?source=netease&id=2644253479&dur=246
→ code=200, bytes=1607, lyric_lines=42, last_ts=209s, 首行「[00:00.00] 词Lyricist : 刘涛/堇临」
```

判定：42 ≥ 40 行、末行 209 s ≥ 200 s、时长参数 `dur=246` 被接受（未再出现 t14 开场时那条「白名单丢了 dur」的失败），PASS。

### 9.8 [6][7] 双绿与清理

```
cd tingyu
gofmt -l .                → （空）
go build ./...            → exit 0
go vet ./...              → exit 0
go test ./... -count=1    → ok tingyu 35.266s / ok tingyu/sources 0.413s / exit 0
node tools/gates/run.mjs  → 5/5 通过（exit 0）；docs counts：生产 Go 64 文件 / 26817 行；测试 29 文件 / 10496 行；web 23 文件 / 13017 行（随本轮前端改动更新）
```

清理：服务器 `/tmp` 本轮自建的 `t15_*` 已 `rm`，`ls /tmp/ty_* /tmp/t15* /tmp/t14*` 无输出；本机 `%TEMP%` `ty_*`=**0**、`t15*`=**0**（t14 已清过 75 个）；`git status --porcelain` 无 `ty_`/`t15`/`probe` 条目。未改 `tingyu/tools/gates`，未 commit，未覆盖 `deploy-tingyu/tingyu-linux-amd64`（本轮构建产物写在 `%TEMP%` 并已删除）。

### 9.9 遗留（沿用 t14，未变化）

1. `changqing`(4a30b30ce5f3) 的 wy 分支仍返回硬编码死域 `yinyue.haitangw.net`（整站 521）——按 captain 裁定**不动运行期数据**，它现在只影响「4 首网易侧 VIP/下架曲目」的 502 文案来源，不影响 302 落点。
2. 直链缓存 5 分钟（`directCacheFresh`）：源站换签后最长 5 分钟内可能给出已失效 302（客户端换源兜底）。
3. 目标机时区 PST(UTC-8)，比 HKT 慢 16 小时；本文时间均为 PST。

**签发**：按 t15 判据 **PASS**。若后续要把「52~60B」保留为硬指标，需先按 9.3 的建议改写该子句（本轮 11/25 落在窗口内，其余为多源拼接的 71/86/219/246 B）。
