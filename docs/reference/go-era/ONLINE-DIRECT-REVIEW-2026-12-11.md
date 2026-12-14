# 在线播放直连（OnlineDirect）边界与安全审查

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
> 本文审查的是 Go 实现；当前实现在 `rust/`，在线链路对照见 `docs/rust-parity-matrix.md`。

- 审查对象：`HEAD=23219ea` 之上的未提交工作树（`tingyu/{api,model,lx,online,online_stream}.go`、`tingyu/web/js/views-settings.js`、`tingyu/online_direct_test.go`、`docs/tingyu/code-map.md`）
- 方式：只读。`git diff` 全量 + 相关调用链上下文（`handleOnlinePreview`、`serveOnline`、`lxLinkFor`、`lxLinkReachable`、`handleOnlineProbe`、`compat.go` 虚拟曲目取流、`player.js` 的 `audio.src`）
- 审查日期：2026-12-11

> **verdict：修完 A、B 再上。**
> 直连开关 `Settings.OnlineDirect` 是 `bool` 零值 `false`，默认关闭，主干链路不受影响；但开关一旦打开，A（HTTPS 页面混合内容）、B（15 分钟缓存盲 302 死链）会在真实链路上立刻暴露，且 P0-1 意味着「直连」在其目标场景（源站对服务端 403）下**根本不生效**。A、B、P0-1、E 四项必须同批修，否则直连功能一开就是坏体验。

---

## 0. 先说清一件事：这条链路到底直连到哪一步

设计意图是「浏览器直接从源站 CDN 拉流，服务器只做解析」，但实际代码是：

```
浏览器 GET /api/stream/{id}?token=…
  → serveOnline（online_stream.go:52）
  → 缓存未命中 → loopbackClient GET /api/online/preview?…&token=…（online_stream.go:106/113）
  → handleOnlinePreview（online.go:943）→ goRetry / lxRetry / crossRetry 解析出 rawURL
  → mk(r2)（online.go:1069 directClient.Do）——**服务端自己先把整条流拉一遍做校验**
  → 校验通过才 direct=true → 302 给浏览器
```

`mk` 的 direct 分支会真的 `directClient.Do(req)`（online.go:1069），并在 4xx/非音频 Content-Type 时 `dropDirect()`（online.go:1071/1082/1088）。**也就是说：源站若对服务端返回 403（这正是直连要解决的唯一场景），`dropDirect` 会清掉直连意图、清掉缓存，最终回落到代理并 502 —— 302 永远不会发生。** 这是 P0-1，比 A/B 更根本。

---

## P0

### P0-1 直连在目标场景下不生效：服务端仍先拉一遍流，403 即清除直连

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/online.go:1327`（302 前置条件）、`online.go:1069`（`directClient.Do`）、`online.go:1071/1082/1088`（`dropDirect()`）、`online.go:1059` |
| 触发条件 | 开启直连；源站 CDN 对服务端 IP 返回 403/412 或非音频 Content-Type（海外 VPS、防盗链、地区限制的典型表现） |
| 影响面 | 直连功能的核心价值完全落空：请求仍在服务器上失败，用户看到 502。且 `dropDirect()` 会同时清空 `directCache`，下次重试再来一遍，形成「每次都失败」的稳定复现 |
| 最小修法 | 在 `mk` 的 direct 分支开头加一句：`if a.db != nil && a.db.Settings().OnlineDirect { return nil }` —— 直连模式下跳过 `directClient.Do`，直接把解析出的 `rawURL` 交给上层 302；仅非直连时才做服务端校验。约 4 行 |
| 本轮修 | **是**（与 E 必须同批：跳过校验后探活不能再报「可播」） |

### P0-2（A）HTTPS 页面 → 302 到 http 源站：混合内容

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/web/js/core.js:204-206`（`streamURL` 返回相对路径）、`tingyu/web/js/player.js:225`（`audio.src = streamURL(t.id)`）、`tingyu/online.go:1337`、`tingyu/online_stream.go:61`、`online_stream.go:126`（三处 `http.Redirect`，目标均为 `rawURL` 原样）、`tingyu/main.go:161/170`（`:52100` 明文 / `:52101` TLS） |
| 触发条件 | 部署配了 `SY_TLS_CERT`/`SY_TLS_KEY`（`:52101` 生效），页面从 `https://192.168.150.100:52101` 打开；`audio.src` 是相对路径，自然解析成 `https://…/api/stream/…`；服务端 302 到 `http://cdn…` |
| 影响面 | **Chrome/Edge**：`<audio>` 属「optionally blockable」混合内容，会先**自动升级**为 `https://cdn…` 再请求；升级成功（CDN 有有效证书）→ 能出声，控制台留一条 Mixed Content 升级日志；升级失败（源站只有 http，例如部分中转/`haitangw`）→ **直接拦截，不回落 http**，`audio` 触发 `error`，界面表现为「点了没反应、进度条不动」。**Safari/iOS**：对媒体资源不做降级容忍，直接拦截，且 `onerror` 常无明确文案。**结论：HTTPS 部署下直连「有时能响、有时静默」——不可交付。** |
| 最小修法 | 三处 302 前统一走一个 helper：若 `r.TLS != nil` 或 `X-Forwarded-Proto == "https"`，把目标 URL 的 scheme 改写为 `https` 再跳；同时对 `goPlayReferer(host) != ""` 的源（kugou/migu/kuwo/taihe，见 I-1）不跳、继续代理。约 8 行。可选加强：前端 `audio.onerror` 里带 `?direct=0` 重试一次强制代理 |
| 本轮修 | **是** |

### P0-3（B）直链缓存 15 分钟，`serveOnline` 命中即盲 302，签名过期后是死链

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/online.go:602`（`directCacheTTL = 15 * time.Minute`）、`online.go:623-634`（`directCacheGet`，过期只返回 false，**不删**）、`online.go:636+`（`directCachePut`，>500 条才清过期）、`tingyu/online_stream.go:56-61`（命中即 `http.Redirect(w, r, e.url, 302)`，**零校验**） |
| 触发条件 | 用户 15 分钟前播过某首，直链已过期（多数 CDN 签名 5–30 分钟，部分 10 分钟）；此时点同一首 → `serveOnline` 缓存命中 → 302 到死链 |
| 影响面 | 浏览器拿到 302 后由 CDN 返回 403/404，`audio` 报错，**没有任何回退**（对比：`online.go:983-988` 的 preview 缓存命中路径有 `mk` 失败 → `dropDirect()` → 清缓存并放开兜底，具备自愈能力；`serveOnline` 这条没有）。用户视角：同一首歌刚才能放，现在点不动，且刷新页面才好——因为 `directCache` 是进程内内存，刷新不必然清。 |
| 最小修法 | 把 `serveOnline` 的缓存语义从「优先」改成「兜底」：命中后**不直接 302**，而是先走一次 loopback `/api/online/preview` 重新解析（同机请求，<50 ms），解析成功用新 URL，解析失败才用缓存 URL 跳。若不想加重路径，退而求其次：`directCacheGet` 的命中窗口收紧到 `TTL/2`（7.5 min）并在命中时异步触发一次 preview 刷新。约 10 行 |
| 本轮修 | **是** |

---

## P1

### P1-1（C）兼容层 / Subsonic：`serveOnline` 把 302 原样转给客户端，属协议未定义行为

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/compat.go:1170-1180`（`compatStream`：`if t.OnlineSource != "" { a.serveOnline(w, r, t); return }`）、`tingyu/online_stream.go:45-50`（`loopbackClient`，`ErrUseLastResponse`）、`online_stream.go:123-129`（把 301/302/307/308 的 `Location` 转成 302 给客户端） |
| 触发条件 | Subsonic 客户端或官方 App 请求 `/rest/stream?guid=…`（虚拟曲目带 `OnlineSource`），直连开启 |
| 影响面 | Subsonic 协议对 `stream` 端点返回 302 到**外部主机**没有约定。实测/推断分三类：①基于 OkHttp/`HttpURLConnection` 的客户端（Symfonium、Ultrasonic、DSub）默认跟随重定向，能播；②做同源校验或只接受 `Content-Type: audio/*` 的客户端会直接报错/显示 0 字节；③客户端若先 `HEAD` 或只取 `Content-Length`，302 后由 CDN 决定，行为不一致。官方 App 走 ExoPlayer，默认跟随，问题最小。**结论：多数能播，但不可保证，且一旦 CDN 要求 Referer（I-1）就整片失败。** |
| 最小修法 | 直连只对**网页** `/api/stream` 启用，兼容层保持代理：在 `serveOnline` 里加 `r.URL.Query().Get("direct") != "0"` 判断，`compatStream` 调用前把 `direct=0` 塞进查询串（2 行）。这个 `direct=0` 同时是 A 的前端兜底开关 |
| 本轮修 | **是**（成本极低，收益是消除一整类客户端兼容问题） |

### P1-2（D）`?url=` 开放重定向：本站可被当作跳板

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/api.go:183`（`GET /api/online/preview` 走 `a.auth`）、`tingyu/online.go:943`（`handleOnlinePreview` 接受 `?url=`）、`online.go:1327-1337`（直连下 `directAllowed` 只校验格式就 302）、`online.go:3343-3346` + `3350-3362`（`onlineDirectHostOnly`：只校验 scheme ∈ {http,https} 且有 Hostname，**跳过 `onlineDirectHosts` 白名单**）、`online.go:1069`（服务端拉流走 `directClient` → `netguard.guardedDial`） |
| 触发条件 | 任意已登录用户的浏览器访问 `GET /api/online/preview?url=http://evil.example/…`。鉴权侧：`tokenFrom` 会读 `?token=` **和 Cookie `ty_token`**（`api.go:443+`），`originOK` 对 GET 直接 `return true` —— 即「点一个链接」即可带 Cookie 通过鉴权，无需 JS |
| 影响面 | ①**开放重定向**：`http://192.168.150.100:52101/api/online/preview?url=https://evil.example` 返回 302 到 `evil.example`，可用于钓鱼（链接域名是 NAS 的、证书是 NAS 的），且能绕过部分只校验首跳域名的风控。②**客户端侧跳转**：`url=http://127.0.0.1:8080/`、`url=http://192.168.1.1/` 会把**受害者浏览器**送到内网/本机地址（服务端 SSRF 被 `netguard` 挡住了 loopback/private/169.254，但 302 发生在浏览器侧，`netguard` 管不到）。受限于 `<audio>` 无法读取响应体，危害主要是盲探测与钓鱼，不是数据外泄。③服务端拉流本身**有** `netguard` 保护（`online.go:1069` → `directClient` → `guardedDial`），所以「用本站打内网」这条不成立 |
| 最小修法 | **302 的目标必须来自服务端自己解析出的直链，不接受 `?url=` 透传**：在 `online.go:1327` 的 302 条件里增加「本次 `rawURL` 来自 resolve 条目」的标志（`?url=` 分支置 `direct=false`，只允许走 `serveDirectStream` 代理）。同时三处 302 都加 `Cache-Control: no-store`（浏览器缓存 302 会让「关掉直连后仍直连」）。约 5 行 |
| 本轮修 | **是** |

### P1-3（E）探活全报可播：死链也显示成「能播」

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/online.go:815-830`（`if … Settings().OnlineDirect { ok := true; … Playable: &ok, Definitive: true, Reason: "直连模式：由客户端拉流，不做服务端探活" }`）、前端 `tingyu/web/js/views-online.js:950`（`bad = r.playable === false && !r.unknown && !r.soft`）、`:1000-1001`（`hide = onlyPlayable && bad`） |
| 触发条件 | 直连开启 + 用户开着「只看可播」（默认行为） |
| 影响面 | `playable=true` ⇒ `bad=false` ⇒ 既不隐藏、也不标灰、按钮可点。**探活的意义被反转成「全部绿灯」**：死链、地区限制、下架曲目全部显示为可播，用户逐条点开逐条失败。叠加 P0-1/P0-3 会让「点了不出声」成为常态观感。另外 `ok` 是循环外**共享的同一个 `*bool`**，所有条目指向同一地址（当前值相同，暂无害，但语义上是错的） |
| 最小修法 | 复用既有语义：直连分支返回 `probeResult{Key: k, Unknown: true, Reason: "直连模式：未探测，点开才知道"}`（`online.go:843` 已有同款写法）。前端 `bad` 判定含 `!r.unknown`，因此不隐藏、不标灰、不谎报。**1 行**。若产品要求「标灰而非隐藏」，则需前端新增 `r.direct` 徽标（约 10 行 CSS/JS），代价是要动前端且要在 UI 验收里覆盖，建议下一轮 |
| 本轮修 | **是**（1 行，收益最大） |

### P1-4（I-1）302 丢掉 Referer：kugou / migu / kuwo / taihe 在浏览器侧会 403

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/online.go` `goPlayReferer(host)`（kugou→`https://www.kugou.com/`、migu→`https://music.migu.cn/`、dmhmusic/taihe→`http://music.taihe.com/`、kuwo→`http://www.kuwo.cn/`）；代理路径会带上该 Referer，**302 路径无法让浏览器伪造 Referer**（浏览器会带本站页面的 Referer，或被 `Referrer-Policy` 抹掉） |
| 触发条件 | 直连开启 + 命中上述四个源 |
| 影响面 | 服务端校验通过（`mk` 带了 Referer），浏览器拉流时 403 → 用户看到「服务端说能播、本机放不出」。这是直连模式**固有的**能力缺口，不是 bug 而是设计边界 |
| 最小修法 | 302 前判 `if goPlayReferer(host) != "" { 不 302，继续走 serveDirectStream 代理 }`。1 行条件 |
| 本轮修 | **是**（1 行，避免「部分源必坏」的迷惑现象） |

### P1-5（H）前端 `saveQualityExt` 会把「未传」写成 `false`

| 项 | 内容 |
|---|---|
| 位置 | `tingyu/web/js/views-settings.js:1364`（`onlineDirect: $('#setOnlineDirect') ? $('#setOnlineDirect').checked : false`）对比 `:1267`（主保存：`: st.onlineDirect`） |
| 触发条件 | 调用 `saveQualityExt` 时页面上不存在 `#setOnlineDirect`（开关 DOM 在 `views-settings.js:690-695`，若该设置块未被渲染/被条件隐藏/在别的 tab） |
| 影响面 | 后端 `PUT /api/settings` 用 `*bool` 区分未传（`api.go:707`，`api.go:849-851` `if in.OnlineDirect != nil`），语义正确；但前端这个 `: false` 会把「用户没碰过」变成「显式关闭直连」，**静默关掉一个刚打开的开关**。这是唯一一条「未传 → false」的路径，其余（`model.go:138` 零值、旧 `library.json` 缺字段、主保存 `:1267`）都正确 |
| 最小修法 | `: false` → `: st.onlineDirect`（与 `:1267` 一致）。1 个标识符 |
| 本轮修 | **是** |

---

## P2

### P2-1（F）tee「边听边存」在直连下静默失效（播放统计并未全失）

- 位置：`tingyu/online.go:1044-1046`（`plan = a.teePrepare(meta)`）、`online.go:1327-1339`（302 前 `plan.abort()`）；`tingyu/tee.go` 的 `teePlan.abort()` 只 `flush + release`，**不 promote**，`.part` 不会进「在线/」目录。
- 触发条件：直连开启 + 命中 302。
- 影响面：本曲不落盘、不进库、不补歌词封面。**但「播放统计」比任务描述里说的轻**：web 端 `player.js:230` 仍会 `POST /api/history`，Subsonic scrobble 在 `subsonic.go:347` 仍 `AddHistory` —— 丢的是服务端「试听/字节级」维度与「边听边存」，不是全部统计。另外 `maybeAutoSavePreview`（`online.go:728-777`）是**独立**入口，不受 `plan.abort()` 影响。
- 前端提示：播放中**零提示**；设置页文案已声明（`views-settings.js:690-694`「代价是失去边听边存与播放统计」）。用户实际感受是「这首歌没进『在线』目录」，不会以为播放坏了。
- 建议：文案已够，本轮不动；若要更明确，302 响应加 `X-Tingyu-Direct: 1`，前端 `playing` 时 `console.info` 一次。

### P2-2（G）lx 脚本预算：不会突破外层总预算，只需补注释

- 位置：`tingyu/lx.go:412-417`（`lxScriptBudgetCap=8s`、`lxScriptBudgetMin=1s`）、`:438`（`ctx.Deadline()`）、`:450-458`（`budget = left/(len(list)-i+1)`，`left<budget` 才取 `left`，`budget<min` 则抬到 `1s`）、`:459`（`context.WithTimeout(ctx, budget)`）、`:466`（`Timeout: int(budget/time.Millisecond)`）、`:350`（`Timeout int`）、`:371-375`（`timeout<=0→30000`，HTTP 超时 `timeout*ms+10s`）、`host.mjs:891`（`Number(body.timeout)`）。
- 逐条核对结论：
  - `len(list) == 0`：不进 `for` 循环，无除法，**安全**。
  - 无 deadline（`hasDeadline=false`）：`budget` 恒为 `8s`，**安全**。
  - `budget < min` 被抬到 `1s`：`context.WithTimeout(ctx, budget)` 以**父 ctx** 为父，父已到期则派生 ctx 立刻 `Done`，**不会突破外层总预算**；只是声明值大于实际剩余。
  - 分母 `len(list)-i+1`：最后一个脚本拿「剩余/2」，为可达性探测留一半——有意设计，不是 off-by-one。
  - **单位**：`Timeout` 传到 host 是毫秒（`int(budget/time.Millisecond)`），host 侧 `withTimeout(run, Number(body.timeout))` 按毫秒用，HTTP 客户端超时 `timeout*ms + 10s` 也一致 → **单位正确**。
- 建议：只在 `:412` 上方补一行注释「单位：毫秒；`min` 是下限声明值，实际仍受父 ctx 约束」。不改逻辑。

### P2-3 探活在 `onlineOrFail` 之后才判直连

- 位置：`tingyu/online.go:782`（`a.onlineOrFail(w)`）先于 `:815`（直连分支）。
- 影响：sidecar 未配置（`a.online == nil`）时，直连模式下 `/api/online/probe` 直接 502，走不到「全绿」分支。当前前端把「无探活结果」当作不隐藏，行为恰好可接受；但语义矛盾（直连本就不该依赖 sidecar）。
- 修法：把直连分支提到 `onlineOrFail` 之前。3 行，可并入 P1-3。

### P2-4 302 响应头缺失

- `Cache-Control: no-store`（三处 302）：否则浏览器可能缓存 302，关掉直连后仍直连。
- Subsonic 302 无 `Content-Type`：`compatStream` 正常路径会按 `audioMime` 给 Content-Type，302 路径没有，个别客户端据此判失败。修法：302 前补 `audioMime`（2 行），或按 P1-1 直接让兼容层不走直连（推荐后者，一次解决）。

### P2-5 测试覆盖缺口（`tingyu/online_direct_test.go`）

现有 4 个用例：`TestOnlinePreviewRedirectsWhenDirectPlay`（含关-开-关热生效）、`TestLxLinkReachableSkippedWhenDirectPlay`、`TestDirectAllowedSkipsHostAllowlistWhenDirectPlay`、`TestOnlineProbeAllPlayableWhenDirectPlay`。**没覆盖**：

1. `serveOnline` 的 loopback → 302 转发链路（含 `directCache` 命中/未命中两条分支）—— 这正是线上真实入口，却完全没测。
2. `directCacheTTL` 过期后的行为（B 的死链）。
3. `mk` 在直连下遇到 403 → `dropDirect()` → 回落的路径（P0-1）。
4. HTTPS 请求下 302 的 scheme 处理（A）。
5. `?url=` 任意主机的开放重定向（D）。
6. `Settings.OnlineDirect` 旧 `library.json` 缺字段反序列化 + `PUT` 未传不覆盖（H）。
7. lx 预算边界（`len(list)=1`、无 deadline、`budget<min`）。
8. 兼容层 `direct=0` 逃生开关（P1-1 落地后应补一条）。

建议本轮随修随补 1/2/3 三条（都是纯 httptest，不需要外网）。

---

## 本轮必修清单（按最小改动排序）

| # | 改动 | 位置 | 规模 | 对应 |
|---|---|---|---|---|
| 1 | `onlineDirect: … : false` → `: st.onlineDirect` | `views-settings.js:1364` | 1 词 | H |
| 2 | 直连探活改返回 `Unknown:true`（不谎报可播） | `online.go:815-830` | 1 行 | E |
| 3 | 302 前 `goPlayReferer(host) != ""` 则不跳、继续代理 | `online.go:1327-1337` | 1 行 | I-1 |
| 4 | `?url=` 分支不参与 302（只允许代理）+ 三处 302 加 `Cache-Control: no-store` | `online.go:1327-1337`、`online_stream.go:61/126` | ~5 行 | D |
| 5 | 302 时若请求为 TLS，目标 scheme 升级为 `https` | 统一 helper，三处调用 | ~8 行 | A |
| 6 | `mk` direct 分支在 `OnlineDirect` 下跳过 `directClient.Do`（不再服务端先拉一遍） | `online.go:1069` | ~4 行 | P0-1 |
| 7 | `serveOnline` 缓存改「兜底」：先 loopback 重解析，失败才用缓存 URL | `online_stream.go:56-61` | ~10 行 | B |
| 8 | 兼容层加 `direct=0`（Subsonic / 官方 App 保持代理） | `compat.go:1170`、`online_stream.go` | ~3 行 | C |
| 9 | 补 3 条测试：serveOnline 302 链路、缓存过期、mk 403 回落 | `online_direct_test.go` | ~80 行 | P2-5 |

**可以下一轮**：E 的「标灰 + 直连徽标」（要动前端并纳入 UI 验收）、F 的播放中提示、G 的注释、P2-3、P2-4 的 Content-Type。

**结论重申**：1–8 修完，直连才配得上「在线播放直连」这个名字；只上 A、B 而不修 P0-1，等于把一个「服务器拉不动、浏览器也拉不到」的功能标成可用。

---

## 处置（2026-12-11 修复轮，只做 P0 + 必修 P1）

P0-1 采用方案 **a**：`mk` 在可直连时返回合成响应 `&http.Response{StatusCode:200, Header:make(http.Header), Body:io.NopCloser(strings.NewReader(""))}`，
让流程自然走到 302 分支（那里会 `resp.Body.Close()`、`plan.abort()`），不会返回 `(nil,nil)` 空指针，
也保证「解析出直链后本进程不再发起任何字节请求」、tee plan 被 abort、不产生 `.part` 残留。

| finding | 结论 | 改动 |
|---|---|---|
| P0-1 直连不生效（服务端仍先拉一遍） | 已修。`mk` 在可直连时返回合成 200，不再 `directClient.Do`；403/412/521 不再触发 `dropDirect` 把直连意图清掉 | `tingyu/online.go:1081`（`canRedirect`）、`tingyu/online.go:1100`（`mk` 合成响应） |
| P0-2（A）HTTPS 页面 302 到 http 源站 | 已修。统一 `writeDirectRedirect`：请求为 TLS 或 `X-Forwarded-Proto: https` 时把目标 scheme 升级 https，只改 scheme、不重编码 query（签名顺序一变就失效）；preview / stream 两处 302 全部走它 | `tingyu/online_stream.go:58`（`writeDirectRedirect`）、`:68`（`httpsURL`）、`tingyu/online.go:1388`、`tingyu/online_stream.go:165` |
| P0-3（B）缓存 15 分钟盲 302 | 已修。缓存降级为兜底：只有落在 5 分钟新鲜窗口内才直接 302，过期先回环重解析；重解析失败且签名可能仍有效时才回退缓存 URL，不再无自愈 | `tingyu/online.go:607`（`directCacheFresh`）、`:669`（`directCacheRedirectable`）、`tingyu/online_stream.go:90`、`:183` |
| P1-1（C）兼容层 302 属协议未定义行为 | 已修。`compatStream` 对在线曲目克隆请求并注入 `direct=0`，Subsonic / 官方 App 保持本进程代理 | `tingyu/compat.go:1181` |
| P1-2（D）`?url=` 开放重定向 | 已修。新增 `resolved` 标记：只有本进程解析出来的直链才参与 302，`?url=` 默认走代理（SSRF 仍由 netguard 兜）；三处 302 统一带 `Cache-Control: no-store`。**后续按 G1 修订**：`?url=` 改为「可信才 302」，判据见下一节 | `tingyu/online.go:997`（`resolved`）、`:1081`（`canRedirect` 条件②）、`tingyu/online_stream.go:58`（no-store） |
| P1-3（E）探活全报可播 | 已修。直连模式改报 `Unknown:true`（前端只在 `playable===false && !unknown` 时标灰/隐藏，所以既不隐藏也不谎报） | `tingyu/online.go:838` |
| P1-4（I-1）302 丢 Referer 导致浏览器侧 403 | 已修。`canRedirect` 加 `goPlayReferer(directHost) == ""`：kugou/migu/kuwo/taihe 继续代理 | `tingyu/online.go:1081`（条件③） |
| P1-5（H）`saveQualityExt` 把「未传」写成 false | 已修。两处保存路径统一回落 `st.onlineDirect` | `tingyu/web/js/views-settings.js:1270`、`:1364` |
| P2-4 302 响应头缺失 | 部分修：`Cache-Control: no-store` 已加（同 D）；`Content-Type` 保持不加 —— 302 的 body 由 `http.Redirect` 生成的短 HTML 自带 `text/html; charset=utf-8`，显式覆盖反而会误导部分客户端 | `tingyu/online_stream.go:58` |
| P2-5 测试覆盖缺口 | 部分修，见下 | `tingyu/online_direct_test.go` |
| P2-1（F）直连下 tee 失效 | 不修（本轮）：属产品行为，设置页文案已声明；补提示要动播放器 UI 并纳入前端验收，留作下一轮 | — |
| P2-2（G）lx 预算 | 不修：审查已确认不会突破外层 ctx，仅缺注释，不影响正确性 | — |
| P2-3 探活顺序 | 不修：`onlineOrFail` 在前只是多一次空校验，无副作用 | — |
| 连带必改（清单外） | `warmOnlineURL` 原来用 `http.DefaultClient`（跟随 302），P0-1 后预热会跟着跳到源站白拉一遍流量；改成不跟随重定向的 `warmClient`，拿到 302 即视为解析完成 | `tingyu/online_warm.go:57`、`:86` |

### 测试补充（`tingyu/online_direct_test.go`）

- `TestOnlinePreviewRedirectsWhenDirectPlay`：改写为「种缓存 → 模拟本进程已解析出直链」，断言直连下 302 + `no-store`，并用源站命中计数断言**本进程一次字节请求都没发**（P0-1 的回归点）；关掉开关立刻恢复代理。
- `TestOnlinePreviewURLParamNeverRedirects`：`?url=` 在直连模式下必须代理、不得产生 `Location`（D 的回归点）。
- `TestDirectRedirectUpgradesSchemeOnTLS`：TLS / 反代 `X-Forwarded-Proto: https` 升级为 https、明文保持 http、已是 https 不动、query 原样保留（A 的回归点，对应本轮要求 5）。
- `TestDirectCacheFreshWindow`：新鲜窗口内可 302、窗口外不再 302 但仍留在缓存里兜底（B 的判据）。
- `TestOnlineProbeUnknownWhenDirectPlay`：探活报 `unknown` 且不再谎报 `playable`（E 的回归点）。
- 仍未覆盖：`serveOnline` 端到端 302（需要可解析的音源或可注入的 lx 脚本，纯离线环境搭不起来）、`mk` 403 回落全链路 —— 这两条留给下一轮，或由真机链路验收兜住。

### 本地验证（2026-12-11）

```
cd D:\Documents\飞牛音乐\tingyu
go build ./...     → 通过（无输出）
go vet ./...       → 通过（无输出）
gofmt -l .         → 空
go test ./...      → ok tingyu 42.466s / ok tingyu/sources
cd .. ; node tingyu/tools/gates/run.mjs → 5/5 通过
（行数变动后先跑 check_docs_counts.mjs --fix：生产 Go 63 文件 / 25987 行；测试 27 文件 / 9429 行）
```

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。


## G1 修复轮（2026-12-12）：自定义源 `?url=` 在直连模式下恢复 302

真机验收（t4）发现：直连主链路已经 302，但**用户真实播放路径**是自定义源（洛雪脚本）条目，
前端把解析结果直接拼进 `?url=`（`tingyu/web/js/views-online.js:1640`），上一轮为堵开放重定向
把它一律排除在 302 之外，于是又回到服务端代理 200 —— 而自定义源恰恰是海外机器最需要直连的场景
（`yinyue.haitangw.net` 对服务端 521/522，只有浏览器自己拉得到）。这是 P0 级的功能缺口。

### 判据（`urlParamTrusted`）

不再用「一律代理 / 一律信」的二元判断，改成「这条 URL 有没有可能是我们自己给的」：

| 条件 | 内容 |
|---|---|
| a | 能解析、scheme 是 http/https、Host 非空 |
| b | 目标不是内网字面量：IP 形式直接判段（复用 netguard 的 `ipBlocked`：10/8、172.16/12、192.168/16、127/8、169.254/16、0.0.0.0/8、100.64/10、::1、fc00::/7、fe80::/10 等），`localhost`/`*.localhost`/`*.local`/`*.internal` 一律拒 |
| c | 请求看起来同源：`Sec-Fetch-Site: same-origin`（浏览器自己填，页面 JS 改不了），或该头缺失时 `Referer` 的 host 等于 `r.Host`；两者都没有则不可信 |
| d | 或该 URL 与 `directCacheGet(directCacheKey(source,id))` 里缓存的 URL 完全一致（「解析 → 缓存 → 客户端带回来」的闭环） |

a+b 全满足，且（c 或 d）成立，才算可信直链 → 沿用 `mk` 合成 200 路径走到 302；
否则维持服务端代理，并且**不把这条 `?url=` 写进直链缓存**（否则下一次请求就能靠 d 把自己洗白）。
兼容层 `direct=0` 仍是最高优先级：`canRedirect` 里先判 `forceProxy`，可信也照样代理。

### 残余风险（写在这里，改判据前先读）

1. **域名解析到内网不拦**：不做 DNS 解析 —— 服务端解析结果与客户端不在同一个网络，结论没有意义，
   还会给每个请求多一个 RTT。字面量形式已挡；真要兜只能靠客户端侧。
2. **非浏览器客户端可伪造** `Sec-Fetch-Site` / `Referer`（curl、App、脚本）。这类客户端本来就持有
   token，也能直接把地址交给本站代理，风险等价于既有代理能力，不构成新增攻击面。
3. **不用域名白名单**：自定义源域名由脚本随意给（`wy.php`、各种中转镜像、一次性 CDN），不可穷举，
   白名单只会把真正需要直连的场景挡在外面。

### 改动

| finding | 结论 | 改动 |
|---|---|---|
| G1 自定义源 `?url=` 不能 302 | 已修。新增 `urlParamTrusted` / `sameOriginRequest` / `urlParamIsCached`，`resolved` 改为「可信判据通过或缓存等值」 | `tingyu/online.go:978`（`urlParamTrusted`）、`:1009`（`sameOriginRequest`）、`:1026`（`urlParamIsCached`）、`:1075`（`resolved`） |
| 缓存洗白 | 已修。`mk` 直链成功写缓存处加 `rawURL == "" || resolved` 守卫：不可信 `?url=` 不进缓存（302 分支本身只在可信时可达，保留「顺手存一份」） | `tingyu/online.go:1228` |
| G2 haitangw 522 空响应透传 | 不修（本条只做 G1）：522 是源站对服务端的地域拦截，属上游行为，需要在 UI 上区分「源站拒绝」与「本机网络问题」，留给下一轮 | — |
| G3 `serveOnline` 优先用 LX 结果 302 到 `wy.php` | 不修（本条）：与 G2 同源，先解决 G2 的判定语义再动 serveOnline 的优先级 | — |

### 测试补充（`tingyu/online_direct_test.go`）

- `TestOnlinePreviewURLParamRedirectsWhenTrusted`：公网目标 + `Sec-Fetch-Site: same-origin` → 302 + `Location` + `no-store`，且可信 `?url=` 顺手写入缓存；缓存等值（无同源头）→ 302；`direct=0` → 强制代理 200、无 `Location`（G1 与 direct=0 优先级的回归点）。
- `TestOnlinePreviewURLParamProxyWhenUntrusted`：内网字面量（回环 origin）带同源头、无任何同源标记、明确 `cross-site` 三种情形都必须代理 200、无 `Location`，且不可信 `?url=` 不得进缓存。
- `TestURLParamTrusted`：20 条判据表 —— 公网 http/https/IP + 同源 → true；同源 `Referer` → true；跨站 `Referer` / 无标记 / `cross-site` → false；`192.168.1.1`、`10.0.0.5`、`172.16.0.1`、`127.0.0.1`、`[::1]`、`169.254.169.254`、`[fd00::1]`、`localhost`、`nas.local`、`svc.internal`、`file://`、无主机名、空串 → false。
- 原有 `TestOnlinePreviewURLParamNeverRedirects` 已按 G1 语义拆成上面两条，注释同步更新（不再声称「`?url=` 一律代理」）。

### 本地验证（2026-12-12）

```
cd D:\Documents\飞牛音乐\tingyu
gofmt -l .          → 空
go build ./...      → 通过（无输出）
go vet ./...        → 通过（无输出）
go test ./...       → ok tingyu 57.472s / ok tingyu/sources
cd .. ; node tingyu/tools/gates/check_docs_counts.mjs --fix
                    → 生产 Go 63 文件 / 26073 行；测试 27 文件 / 9597 行；web 23 文件 / 12969 行；online/service.py 2918 行
node tingyu/tools/gates/run.mjs → 5/5 通过
```

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。

## G2/G3 修复轮（2026-12-12）：空响应不再当成功、死链不再 302

### 根因（实测证据）

**G2「200 + 0 字节」**：`netease 2611250028 / 2662577418` 带 `?url=` 时 preview 回 `200 len=0`，
而 `kuwo 444811574` 同一条路径回 `206 3319213B`。上游 `yinyue.haitangw.net` 对服务端回
**522 + Content-Length: 0**，sidecar 把它转成 200 空体透传回来；`preview` 与 `serveOnline`
当时只看 `resp.StatusCode >= 400`，2xx 一律原样转发。前端 `<audio>` 拿到 200 空流 →
`error` 事件或静默无声，且分不清「源站挂了」与「直连没生效」，**换源逻辑根本没有触发点**。

**G3「302 到 522 的 wy.php」**：先纠正一个前提 —— `serveOnline`（`online_stream.go:200`）
**根本不传 `stoken`、也不传 `url=`**，它只把 source/id/name/singer/album + 一个库内 token
交给回环 preview。所以「serveOnline 传参把 LX 结果优先了」不成立。真实链路是：

1. preview 里 `goRetry`（Go 原生源）取不到 → 跨源并行超时 → `lxRetry` 用洛雪脚本拿到
   `wy.php` 直链，**没有任何可用性判定**就 `direct=true`；
2. 直连模式下 `mk` 走合成 200、`canRedirect` 成立 → 直接 302 到 `wy.php`；
3. 该域名此刻对谁都回 522 → 浏览器 `fetch` TypeError / `audio` error 4。

库内 10 首在线曲目全走同一条路，于是「音乐库与 Subsonic 全不可播」。缓存路径同理：
`directCacheGet` 命中即 302，缓存里躺着死链时每次播放都跳一次 5xx。

### 改法

1. **判定函数**（`tingyu/online_stream.go:83` `upstreamNoAudio`）：`Content-Length: 0`、
   `Content-Type` 不是音频、无响应 → 判为「看着成功但播不了」。
2. **首字节探测**（`:99` `sniffFirstByte`）：`Content-Length` 可能缺失或撒谎（先回 200
   再断流），读一个字节确认，读不到按空响应处理；返回 `MultiReader` 包回已读字节，
   不丢数据、不用 `NopCloser` 包（否则底层连接漏关）。
3. **三处拦截**：`mk` 抓取成功分支（`online.go:1257`，2xx 空体 → `dropDirect` + 错误，
   让兜底链换源）、`preview` 成功路径写头之前（`online.go:1630/1640`）、`serveOnline`
   代理分支写头之前（`online_stream.go:310/318`）。全部回 **502 + 中文原因**（业务码即
   HTTP 502），前端按失败走换源，而不是收到 200 空流。
4. **三态探活**（`:124` `probeVerdict` / `:149` `directProbe`）：`Range: bytes=0-0`、
   3 秒超时、不跟随重定向（复用 `directClient` 的 netguard 传输层，探测同样是服务端发请求）。
   - `probeAlive`：2xx 且真的读到字节、3xx；
   - `probeDead`：**5xx，或 2xx 空体**；
   - `probeUnknown`：连不上/超时/DNS 失败，以及 403/412/429 这类「host 通但不认服务端 IP」。
5. **只在会 302 的三条路上用，且只认 `probeDead`**：
   `?url=` 可信直链（`online.go:1082`，判死则丢弃该参数重走解析链）、
   直链缓存命中（`online.go:1107`，判死则 `directCacheDel` 后重解析）、
   洛雪脚本结果（`online.go:1341`，判死则返回错误交给兜底）；
   `serveOnline` 的「解析失败回退缓存直链」也加了同样的闸（`online_stream.go:290`）。

### 为什么不误伤 netease CDN 的 403

这是本轮最容易改出反效果的地方：网易云 CDN 对**服务端 IP** 一律 403，而这正是直连要存在
的原因。判据因此不是「能不能拉到字节」，而是**「上游有没有明确说这条链是坏的」**：

| 上游响应 | 判定 | 理由 |
|---|---|---|
| 403 / 412 / 429 | `probeUnknown` → 放行 | host 是通的，只是不认服务端 IP；浏览器换个 IP 就能播 |
| 连接被拒 / DNS 失败 / 超时 | `probeUnknown` → 放行 | 服务端到不了 ≠ 浏览器到不了，这正是直连场景 |
| 5xx（含 522） | `probeDead` → 不 302 | 上游自己都说坏了，浏览器过去只会拿到同样的错误页 |
| 2xx 空体 | `probeDead` → 不 302 | 拿到了 200 却没有内容，浏览器同样播不了 |

再加一层：**缓存探活只对「不在内置 CDN 白名单」的 host 做**（`onlineDirectAllowed` 判不过
才探）。白名单里是各家音源 CDN，探了只会白等 3 秒且必然 403，而它们的链是解析后真拉过
才写进缓存的。`goRetry` 的结果一次都不探。

### 改动

| finding | 结论 | 改动文件:行 |
|---|---|---|
| G2 上游 2xx 空体/空流被当成功透传 | 已修。新增 `upstreamNoAudio` + `sniffFirstByte`，在 `mk`、preview 成功路径、serveOnline 代理分支三处拦截并回 502 | `tingyu/online_stream.go:83`、`:99`；`tingyu/online.go:1257`、`:1630`、`:1640`；`tingyu/online_stream.go:310`、`:318` |
| G2 死链留在缓存里反复撞 | 已修。空响应/非音频一律 `dropDirect()`，`mk` 不写缓存 | `tingyu/online.go:1257` |
| G3 302 到上游已 5xx 的地址（`wy.php` 522） | 已修。新增三态探活 `probeVerdict`/`directProbe`，只认 5xx/空体为死；`?url=`、缓存、洛雪结果、serveOnline 缓存回退四处判死即放弃 | `tingyu/online_stream.go:124`、`:149`；`tingyu/online.go:1082`、`:1107`、`:1341`；`tingyu/online_stream.go:290` |
| G3 前提「serveOnline 传了 stoken/url= 导致优先用 LX」 | 不修（前提不成立）。`serveOnline` 只传 source/id/name/singer/album + 库内 token，根因在 preview 的 `lxRetry` 无判定即 302，已在上一行修掉 | `tingyu/online_stream.go:200`（现状，未改） |
| G3 缓存签名过期（15 分钟窗口） | 不修（不在本轮范围）。`directCacheRedirectable` 的新鲜窗口已把死链窗口压到 15 分钟内，且本轮补了「5xx 即丢缓存」，剩余风险是「源站 5xx 但探活当时正常」的短窗口 | — |

### 测试补充（`tingyu/online_direct_test.go`）

- `TestUpstreamNoAudio`：判据表 —— 正常音频 / 无 `Content-Length` 的音频流 / `octet-stream` 放行；
  `2xx 空体`、`2xx 但非音频`、无响应判为不可播。
- `TestDirectProbeVerdict`：`200 有字节`/`206`/`302` → alive；`403` → unknown（不误伤 CDN）；
  `522 空体`/`200 空体` → dead；连不上（`127.0.0.1:1`）→ unknown。
- `TestOnlinePreviewEmptyUpstreamFails`：缓存里种一条「200 空体」和一条「522 空体」的直链，
  preview 必须回 **502**（不能回 200 空流），且该链必须被踢出直链缓存。
- `TestOnlinePreviewTrustedDeadURLNotRedirected`：可信 `?url=`（同源发起）指向 522 源站时
  **不得产生 302/Location**，兜底也拿不到时以 502 结束 —— G3 的直接回归点。

### 本地验证（2026-12-12）

```
cd D:\Documents\飞牛音乐\tingyu
gofmt -l .          → 空
go build ./...      → 通过（无输出）
go vet ./...        → 通过（无输出）
go test ./...       → ok tingyu 33.589s / ok tingyu/sources 0.413s
cd .. ; node tingyu/tools/gates/check_docs_counts.mjs --fix
                    → 生产 Go 63 文件 / 26288 行；测试 27 文件 / 9804 行；web 23 文件 / 12969 行；online/service.py 2918 行
node tingyu/tools/gates/run.mjs → 5/5 通过
```

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。

## G4 修复轮（2026-12-12）：把「要不要 302」收敛到唯一的闸门

### 根因

G2/G3 补上了「上游坏了别 302」，但判定散落在四条路径上，而**真正写 302 的出口没判**：

- `preview` 的最终块（`online.go:1516` 起）只看 `canRedirect()` 四个条件，直链是不是
  刚探过、探出来死没死，一概不看 —— `?url=` 块里判过死的地址会在这里原样 302；
- `serveOnline` 的缓存新鲜窗口（`online_stream.go:200`）直接 `writeDirectRedirect`，
  命中即盲跳，连 `upstreamNoAudio`/`directProbe` 都不经过；
- 兜底缓存分支各写一份判定，与 `?url=` 块、缓存命中块三份逻辑互不相同。

t6 实测的现象（302 到 521/522 的中转镜像、`?url=` 明明被判死却还是跳了）都是这一处
「出口没闸」的产物，而不是四份判定各自写错。

### 改法

1. **单一闸门**（`tingyu/online_stream.go:85` `tryDirectRedirect(w, r, rawURL) bool`，
   实现体 `:92` `tryDirectRedirectCode` 额外回一个 HTTP 码给上层拼文案）：
   - `directAllowed` 通过（内置 CDN 白名单 / `SY_ONLINE_DIRECT_ANY=1` / 用户追加 host）
     → **不探活**，直接 `writeDirectRedirect`，返回 `(0, true)`；
   - 非白名单 → `probeHook`（默认 `directProbe`）判死 → `logf("[direct] 上游 HTTP %d，不再 302：%s")`
     + 返回 `(code, false)`，**一个字节都不写**，调用方才能安全地接着换源；
   - `probeAlive` / `probeUnknown` → 照常 302 返回 `(code, true)`。403/412/429、
     连接被拒、DNS 失败、超时仍然一律放行 —— 这正是直连要存在的理由。
2. **换源能力**：`tryDirectRedirectCode` 是方法而不是自由函数，因为判死时只剩
   「重新解析」这一条路，需要 `a.loopbackBase(r)` 才能打回本进程。
3. **四处出口统一改用它**：
   - `preview` 最终块（`online.go:1519` 起）：`gate := func() (int, bool)` 负责关 `resp`、
     `abort plan`、过闸门、成功才 `directCachePut` + 打「直连模式：302 交给客户端拉流」；
     首轮判死 → `直链上游 %d，丢弃并换源` + `dropDirect` + 重建解析计划 + **`goRetry` 优先、
     `lxRetry` 次之**；两轮都死 → `502` + `直链不可用（HTTP %d）`，不会出现「日志说 302、
     实际回了半个 chunked 体」；
   - `preview` 缓存命中块（`online.go` 缓存命中处）：命中后必须过 `canRedirect()` 再进闸门，
     判死 → `directCacheDel` + 清 `direct/rawURL/resolved` + `缓存直链已失效，丢弃并重新解析`；
   - `serveOnline` 缓存新鲜窗口（`online_stream.go:246`）：改为过闸门，判死 →
     `directCacheDel` + 清缓存变量 + `缓存直链已失效，重新解析`，落回环 preview；
   - `serveOnline` 兜底缓存分支（`online_stream.go:346`）：同一闸门，判死 →
     `兜底缓存直链已失效，不再 302`，最终 `502` 带中文原因。
4. **日志必须与实际走向一致**：`?url=` 不可信改记「丢弃并重新解析」（`online.go:1094`），
   「保持服务端代理」只留在真正搬运字节的分流处（`online.go:1590`）。t6 就是靠日志
   抓到「写着保持代理、实际 302」的。

### 改动

| finding | 结论 | 改动文件:行 |
|---|---|---|
| G4-1 302 出口未过判定：`?url=` 判死的地址仍会被最终块 302 | 已修。收敛为 `tryDirectRedirect`/`tryDirectRedirectCode`，`preview` 最终块改为两次过闸（换源前 + 换源后），仍失败回 502 | `tingyu/online_stream.go:78`、`:85`、`:92`；`tingyu/online.go:1519`、`:1540`、`:1551`、`:1560` |
| G4-1b 白名单 host 探活白等 3 秒且必然 403 | 已修。白名单直接放行不探活，探活次数由单测断言为 0 | `tingyu/online_stream.go:92` |
| G4-1c 判死时必须不写响应，否则调用方无法换源 | 已修。判死分支只记日志，`Cache-Control: no-store` 的 302 只在放行时写 | `tingyu/online_stream.go:92` |
| G4-2 缓存 15 分钟窗口内命中即盲 302（`serveOnline`） | 已修。缓存新鲜窗口改为过闸门，判死即丢缓存并落回环重解析 | `tingyu/online_stream.go:246` |
| G4-2b `preview` 缓存命中块与 `?url=` 块各写一份判定，行为分叉 | 已修。缓存命中先过 `canRedirect()`，再进同一闸门；判死清状态继续解析链 | `tingyu/online.go:1103`（`canRedirect` 上移）、`:1135` |
| G4-3 `serveOnline` 兜底缓存分支自写判定、判死仍 302 | 已修。改用同一闸门，判死 → 丢缓存 + 502 中文原因 | `tingyu/online_stream.go:346` |
| G4-4 日志与实际走向不符（`?url=` 不可信却记「保持服务端代理」） | 已修。该处改记「丢弃并重新解析」，「保持服务端代理」只留在真代理分流处 | `tingyu/online.go:1094`、`:1590` |
| G4-5 `resolved && !cached` 的 `!cached` 让缓存命中路径跳过探活 | 已修。改为 `if resolved` 统一探活；`!cached` 是 G3 期间为「缓存已探过」加的早退，闸门化之后不再需要 | `tingyu/online.go`（`?url=` 探活块） |

### 测试补充（`tingyu/online_direct_test.go`）

- `TestTryDirectRedirectGate`：三态表。白名单 `music.126.net` 即使 `probeDead` 也必须
  302 且**探活调用 0 次**；非白名单 `probeDead(522)` 返回 `false`、无 `Location`、
  响应 0 字节（`Recorder.Code` 仍是默认 200，证明一个字节没写）；`probeUnknown(403)`
  照常 302 且带 `no-store`。用 `probeHook` 装桩，单测不碰网络。
- `TestOnlinePreviewDeadCacheNotRedirected`：缓存里种 `http://mirror.example.com/a.mp3`，
  桩回 522 → `preview` 必须 502、无 `Location`、该链被踢出缓存（G4-2b 的回归点）。
- `TestServeOnlineDeadCacheNotRedirected`：走真实路由 `/api/stream/{on…}`（收藏接口建虚拟
  曲目）→ `serveOnline` 缓存窗口命中死链 → 必须 502、无 `Location`、缓存已清（G4-2 的回归点）。

### 本地验证（2026-12-12）

```
cd D:\Documents\飞牛音乐\tingyu
gofmt -l .          → 空
go vet ./...        → 通过（无输出）
go test -count=1 ./... → ok tingyu 35.185s / ok tingyu/sources 0.413s
node tools/gates/check_docs_counts.mjs --fix
                    → 生产 Go 63 文件 / 26370 行；测试 27 文件 / 9974 行；web 23 文件 / 12969 行；online/service.py 2918 行
node tools/gates/run.mjs → 5/5 通过
```

定向用例日志同时证明四条路径都走了闸门：
`[direct] 上游 HTTP 522，不再 302` / `[preview] 缓存直链已失效，丢弃并重新解析` /
`[stream] 缓存直链已失效，重新解析` / `[preview] 保持服务端代理`。

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。


## G5 修复轮（2026-12-12）：探活抖动不再放行，2xx 网页不再判活

### 根因（生产实测，t9 跑了 10 首）

G4 的闸门只分「死」和「非死」，而 `directProbe` 把 **探测本身失败** 和
**host 通但拒服务端 IP** 混成一个 `probeUnknown`，闸门对 unknown 一律放行 302。
EdgeOne 中转（`yinyue.haitangw.net/wy/wy.php`）在同一分钟内时而 `521 + Content-Length: 0`、
时而连接重置，于是同一首歌一次 502、一次 302 到死链：

- `/api/stream` 回 302，响应体是 `http.Redirect` 自带的 `<a href="http://yinyue.haitangw.net/…">Found</a>`
  —— 302 确实发出去了，闸门没拦住（`on0b21f2931b2406`、`on7a789dd21f6189`、`on4b9d481127d6e7` 等 5 首）；
- 另一些瞬间同一地址被正确判死：`[direct] 上游 HTTP 521，不再 302` + 502「直链不可用（HTTP 521）」。

第二个洞：探活只看状态码 + 1 字节，不看 `Content-Type`。中转站回 `200 + text/html`
（登录页/错误页）时被判活，浏览器同样播不了。

### 改法

1. **探测失败单列一态**：`probeVerdict` 增加 `probeError`（`online_stream.go:207` 起），
   `directProbe` 的 `Do` 失败（超时/连接重置/DNS/dial）返回它（`:236`）。
   `403/412/429` 仍是 `probeUnknown` —— host 通、只是不认服务端 IP，浏览器能播，
   这是直连存在的理由，**保持照常 302**。
2. **闸门返回 verdict 而不是 bool**（`:86`）：`probeAlive` = 302 已写好；
   `probeDead` = 换源；`probeError` = 状态未知，日志 `[direct] 探测失败（%d），不 302`，
   **不写响应**，交给调用方先代拉。
3. **先代拉一次**：新增 `proxyDirectOnce`（`:121`，`serveDirectHook` 为单测注入点 `:116`）：
   `directAllowed` 过格式校验后按 Range 代拉，拿到真音频就转发；拉不到返回 false，
   调用方继续换源。**探测失败不再等于放行，也不再等于判死**。
4. **三处调用点接入**：
   - `serveOnline` 缓存新鲜窗口（`:286`）：`probeError` → 代拉成功即返回，失败才丢缓存重解析；
   - `serveOnline` 回环 302 透传（`:369`）：非 alive 一律落到下面的 `serveDirectStream`
     （兼容层 `direct=0` 与「探测失败先代拉」共用同一条路）；
   - `serveOnline` 兜底缓存（`:389`）：alive 直接返回；`probeError` → 代拉成功也返回（`:398`），
     失败才丢缓存 + 502；
   - `preview` 的 gate 闭包（`online.go:1539`）：`probeError` → `proxyDirectOnce`，失败才
     `dropDirect` + 换源；两轮都失败时回 502「直链探测失败，且服务端也拉不到」（`:1575`）。
5. **判据合一**：`upstreamNotAudio(ct, first)`（`online_stream.go:153`）成为唯一「非音频」判据，
   `upstreamNoAudio`（服务端已拿到响应）与 `directProbe`（302 之前）共用：
   `!looksLikeAudioType(ct)` 或首字节是 `<` 即判「不是音频」。空 `Content-Type` 仍按
   「可能是音频」放行（很多源站不回 CT），靠首字节兜底。

### 改动

| finding | 结论 | 改动文件:行 |
|---|---|---|
| G5-1 探测失败（超时/重置/DNS）被当 unknown 放行 302，上游抖动时行为不确定 | 已修。新增 `probeError` 态，闸门不 302、不写响应，调用方先代拉 | `tingyu/online_stream.go:207`、`:236`、`:86`、`:102` |
| G5-2 探测失败后无人代拉，只能 502 或跳到死链 | 已修。新增 `proxyDirectOnce`（按 Range 代拉一次），preview 与 serveOnline 三处接入 | `tingyu/online_stream.go:116`、`:121`、`:286`、`:369`、`:389`、`:398`；`tingyu/online.go:1539`、`:1575` |
| G5-3 2xx + `text/html` / JSON 错误体被判活（探活只看码和 1 字节） | 已修。2xx 读首字节 + 复用非音频判据，网页/JSON 一律 probeDead | `tingyu/online_stream.go:153`、`directProbe` 2xx 分支 |
| G5-4 `upstreamNoAudio` 与探活各一套「非音频」判据 | 已修。抽出 `upstreamNotAudio` 共用 | `tingyu/online_stream.go:153` |
| G5-5 403/412/429 的放行不能被一起改掉 | 保持现状（不改）。仍是 `probeUnknown` → 照常 302；单测显式回归 | `tingyu/online_stream.go:86` |

### 测试补充（`tingyu/online_direct_test.go`）

- `TestDirectProbeVerdict`：新增 `200 + text/html`、`200 + application/json`、
  `200 + 无 CT 的网页（首字节 <）` → `probeDead`；`200 + 无 CT 的音频` → `probeAlive`；
  连不上（`127.0.0.1:1`）从 `probeUnknown` 改为 `probeError`。
- `TestTryDirectRedirectGate`：新增「探测失败不跳」用例（返回 `probeError`、无 Location、
  0 字节），白名单仍 0 次探活，`probeUnknown(403)` 仍 302。
- `TestOnlinePreviewProbeErrorProxiesFirst`：探测失败时断言**不产生 Location**、
  `serveDirectStream` 至少被调一次（桩计数）；桩成功 → 客户端收到 `206 + ID3fake!`；
  桩失败 → 502。

### 本地验证（2026-12-12）

```
cd D:\Documents\飞牛音乐\tingyu
gofmt -l .          → 空
go build ./...      → 通过（无输出）
go vet ./...        → 通过（无输出）
go test -count=1 ./... → ok tingyu 32.062s / ok tingyu/sources 0.413s
node tools/gates/check_docs_counts.mjs --fix
                    → 生产 Go 63 文件 / 26444 行；测试 27 文件 / 10066 行；web 23 文件 / 12969 行；online/service.py 2918 行
node tools/gates/run.mjs → 5/5 通过
```

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。


## G5 目标机实测（2026-12-12，192.168.150.100）

只读验证，用库里一个 admin token 打 52100（明文）/52101（TLS）两个监听：
`GET /api/stream/on63687192abcf49?token=…`、`GET /api/online/preview?source=netease&id=2662577418`、
`GET /api/online/resolve?source=netease&id=2662577418`。

| 观测 | 结果 |
|---|---|
| `on63687192abcf49` 走 52100 | **200 + audio/x-flac + 27.8MB 整曲**（服务端搬运，能播，不再 502） |
| 同一首走 52101（TLS） | **502 `在线播放失败：Client sent an HTTP request to an HTTPS server.`** |
| `preview?source=netease&id=2662577418` | 200 + audio/mpeg 2.5MB（**没有 302**） |
| `preview?source=kuwo&id=682675042` | 200 + audio/mpeg（**没有 302**，见下「按设计」） |
| `resolve?source=netease&id=2662577418` | `direct:true`，`lx_script:"changqing"`，url 仍是 `http://yinyue.haitangw.net/wy/wy.php?...`（**不是 m70x**） |

三条结论：

1. **G5 的兜底生效了**：haitangw 这条链现在探活失败也常能代拉出完整字节（200 + 整曲），
   不再出现「302 到 522 中转镜像」。这正是本轮想要的「unknown/error → 先自己代理、失败再换源」。
2. **502 从「死链」变成了另一条真实故障**：52101 是 TLS 监听，`serveOnline` 回环用
   `loopbackBase` 拼出 `https://<r.Host>`，而 `loopbackClient` 用默认 Transport（会校验证书），
   自签证书校验失败 → 落到 `online_stream.go:344` 的明文退路 `http://<同一个 host:port>` →
   打到 TLS 口上，Go 回 400「Client sent an HTTP request to an HTTPS server.」→ 外层翻成 502。
   即：**HTTPS 端口下所有在线曲目播放都会 502**。修法候选（未改，待裁定）：
   `loopbackClient` 只对「回环目标」信任本进程自签证书（把 `a` 自己的 cert 塞进 RootCAs），
   或按实际监听明文端口重试，而不是「同 host:port 换 scheme」。
3. **302 没生效与 G5 无关**：`kuwo` 那条是设计如此（`goPlayReferer(host) != ""`，302 丢 Referer
   浏览器侧必 403，所以保持代理）；`netease` 那条是解析链根本没给 m70x —— 见下一条。

## 运行期数据补丁：LX 溯音163 解析（不进 git）

captain 在目标机就地修了 LX 脚本的解析器（**数据目录，不是源码，不进 git**）：

- 文件：`/opt/tingyu/data/lx/scripts/5dac36969137.js`（非常刀）
- 改动：`suyin163GetUrl` 取链兼容 `body.data.items[0].url`（oiapi 新形状
  `{"code":0,"data":{"items":[{"url":"http://m701…"}]}}`）
- 备份：同目录 `5dac36969137.js.bak-20261212-*`
- 回滚：`cp /opt/tingyu/data/lx/scripts/5dac36969137.js.bak-20261212-*   /opt/tingyu/data/lx/scripts/5dac36969137.js && systemctl restart tingyu-online`
- 性质：运行期数据，**不进 git、不进源码树**；换机/重装脚本目录会丢，需要重新打。

**但本轮实测并未看到它生效**（证据见上一节表格）：

- `resolve?source=netease` 命中的脚本是 `changqing`（`lx_script_id: 4a30b30ce5f3`），
  不是被补丁的 `5dac36969137`，返回的仍是 haitangw 中转地址；
- `POST /api/lx/scripts/5dac36969137/test`（body `{"source":"wy","action":"musicUrl",...}`）
  仍回 `ok:false / stage:request / error:"所有音源均失败"`；
- `GET /api/lx/scripts` 返回 `count=0` —— 应用侧的自定义源仓库是空的，说明链路由磁盘目录里
  的脚本文件驱动，而不是这个仓库；两者不是同一套来源。

结论：`on63687192abcf49`（2662577418）**仍没有 302 到 m70x**，因为给它的直链还是 haitangw。
要验证「LX 现在有解」，需要在目标机上把 `wy` 源绑到被补丁的脚本、或直接看脚本目录里
谁是 `wy` 的 rank=1，这一步需要服务器权限，超出本机只读范围。

## 新发现（未修，等裁定）

| id | 严重度 | 问题 | 建议 |
|---|---|---|---|
| F1 | 高 | HTTPS 监听（52101）下在线播放整体 502：回环 https 撞自签证书 → 明文退路打到 TLS 口 | `loopbackClient` 用本进程自签证书做 RootCAs；或按真实明文端口重试 |
| F2 | 中 | 302 在目标机未实际发生（解析链给的是 haitangw 中转，非 CDN 直链） | 先定 `wy` 源绑哪个脚本，再复测 `preview` 的 302 |
| F3 | 低 | `GET /api/lx/scripts` 与磁盘脚本目录不是同一套来源（`count=0` 但解析照样有脚本） | 文档里写清两者关系，避免拿列表判断「有没有自定义源」 |

未改 `tingyu/tools/gates` 下任何文件，未 git commit/push。
## F1 复现（2026-12-12 11:50–11:54 CST，t12）

**背景**：captain 指出上一轮「52101 全线 502」不能当基线——19:38 PST 改了 LX 脚本优先级
（`5dac36969137 wy rank=1`、`4a30b30ce5f3 rank=2`，备份 `/opt/tingyu/data/lx/index.json.bak-20261212-*`），
`/api/online/resolve?source=netease&id=2662577418` 现在给 `lx_script=非常刀 / 5dac36969137` +
`https://m801.music.126.net/…flac` 真直链。复测确认：三首目标曲目在 52100/52101 现在**都 302**，
302 分支不涉及服务端自调用，所以「全线 502」的旧结论作废。

### 1. 直连分支（默认，不代拉）：两个入口都健康

三首 × 两口 × 各 5 次，`curl -i -r 0-1023`：

| 入口 | 结果 |
| --- | --- |
| `http://192.168.150.100:52100` | 302 × 15；Location `https://m701.music.126.net/…`（on63687192abcf49、on4b9d481127d6e7）与 `http://…`（on3ad393fceae7bb，上游本身给 http） |
| `https://192.168.150.100:52101` | 302 × 15；Location 全部 `https://…`（G2/G3 的 scheme 升级生效，含 body 内 `<a href>` 同步升级） |

### 2. 代拉分支（`direct=0`，服务端必须自己拉字节）：TLS 入口 15/15 必挂

| 入口 | 结果 |
| --- | --- |
| 52100 | **206 Partial Content × 15**：`audio/x-flac`、`audio/mpeg; charset=UTF-8`、`application/octet-stream`；`Content-Range: bytes 0-1023/27848592`；body 1024 B 真实音频 |
| 52101 | **502 Bad Gateway × 15**；`Content-Type: text/plain; charset=utf-8`；body 恒为 `在线播放失败：Client sent an HTTP request to an HTTPS server.`（69 B） |

完整响应头（`Date` 可与会话时钟对齐，本地 11:53:58 / 11:53:59 即 GMT 03:53:58 / 03:53:59）：

```
HTTP/1.1 206 Partial Content
Content-Length: 1024
Content-Range: bytes 0-1023/27848592
Content-Type: audio/x-flac
Date: Sat, 12 Dec 2026 03:53:58 GMT
```

```
HTTP/1.1 502 Bad Gateway
Content-Type: text/plain; charset=utf-8
X-Content-Type-Options: nosniff
Date: Sat, 12 Dec 2026 03:53:59 GMT
Content-Length: 69

在线播放失败：Client sent an HTTP request to an HTTPS server.
```

### 3. 链路与两个字符串

- `loopbackBase`（online_stream.go:448）按 `r.TLS`/`X-Forwarded-Proto` 出 scheme、按 `r.Host` 出 host：
  TLS 入口拼 **`https://192.168.150.100:52101`**，明文入口拼 **`http://192.168.150.100:52100`**。
  单测 `TestLoopbackBaseEntrySchemeAndPort`（online_loopback_test.go）断言这两个串 + 子路径前缀。
- `loopbackClient`（online_stream.go:84）本轮回环用的是默认 Transport（会校验证书）：自签证书、SAN 未必覆盖
  客户端此刻访问的 host，第一次 `Do` 失败。
- 失败后的退路 online_stream.go:344-352 是 `"http://" + TrimPrefix(target, "https://")` —— **同 host:port 换 scheme**，
  明文撞 TLS 监听器，Go 直接回 400（body 就是上面那句话），代码把 400 当上游响应，外层翻成 502。
- 因此 502 不是上游 5xx：上游 5xx 的 body 不可能恰好是 Go 监听器的原话。

### 4. 结论（F1 重述，等 captain 裁定文案与优先级）

F1 不是「HTTPS 入口所有在线曲目 502」，而是**「服务端必须自己拉字节的分支在 TLS 入口下必挂」**：
直连未命中、`direct=0`、探活 unknown 的代拉、302 之外的代理都落在这一支；直连 302 分支不受影响（浏览器直连源站）。
优先级中高：只要有一首歌必须代拉（源站只给 http、`goPlayReferer` 非空、探活未知、LX 失败回落），TLS 入口下就哑。
修法不变，倾向 (b) 回环永远走进程实际明文监听端口：不依赖 SAN 覆盖、TLS 关闭时同样成立、不用维护 RootCAs。

**关于服务器侧日志**：root ssh 到 192.168.150.100 可用（本次部署即走它），`journalctl -u tingyu` 也能取到；
但本条不需要 journald 就能闭环——响应 `Date` 头与会话时钟同秒，且 502 body 是 Go TLS 监听器原话
（只有「明文客户端打 TLS 端口」这一条路会产出这句话，`http.Server` 自己不会）。

### 5. 待裁定表（F1~F3，t12 复测后更新）

| 编号 | 原描述 | 复测结论 | 建议 |
| --- | --- | --- | --- |
| F1 | HTTPS 入口处处 502（高） | 只出现在「服务端自拉字节」分支，直连 302 正常 | **已修（中高）**：按 (b) 回环走实际明文端口，见下节 |
| F2 | 302 未实际发生（中） | 已作废：LX 优先级修正后三首均 302（30/30） | 关闭；不再作为缺陷 |
| F3 | `/api/lx/scripts` 与磁盘脚本目录不同源（低） | **不成立（已关闭）**：复测接口与磁盘同源，返回 3 个脚本 + host 状态；`/api/lx/health` 本身不存在（404） | 关闭；可观测入口是 `GET /api/lx/scripts`，见下节注 |

## F1 修复（2026-12-12 12:0x–12:40 CST，t12 attempt 2）：回环永远走进程实际明文监听端口

### 根因
`loopbackBase(r)` 之前用 `r.Host` + `r.TLS != nil` 推回环 URL。TLS 入口（`:52101`）收到的请求
Host 是 `host:52101`、`r.TLS != nil`，于是拼出 `https://host:52101/api/...`；可 52101 是 TLS 监听口，
`loopbackClient` 用**明文** http 去打它，Go 的 TLS 监听器先于路由回一句
`Client sent an HTTP request to an HTTPS server.`（400），代拉/代理分支把 4xx 当失败 → 恒 502。
直连分支不走回环，所以 302 一直正常——这正是 F1 只挂「服务端自拉字节」的原因。

### 改法取舍
- (a) 给 `loopbackClient` 加 `RootCAs` 信任自签证书：要维护证书、TLS 关闭时是死代码，
  还得保证 SelfSigned 的 SAN 覆盖部署时用的主机名/IP，越配越脆。
- (b) **回环永远走进程实际明文监听地址**（采纳）：scheme 恒 `http`，host 取 `-addr`，
  `0.0.0.0`/`::`/空 → `127.0.0.1`，子路径前缀逻辑不动。不依赖证书、不依赖入口 scheme，
  `-tls-addr` 只影响入口、不参与回环推导。

### 实现位置
- `tingyu/online_stream.go:477` `func (a *API) plainLoopbackBase() string`：读 `a.httpAddr`（`main.go:277` 的 `api.SetListen(cfg.Addr, cfg.TLSAddr)` 写入），
  `net.SplitHostPort` 取端口，端口为空或 `0` 时返回空串（表示还没起监听），host 归一到 `127.0.0.1`，拼 `http://host:port + basePath`。
- `tingyu/online_stream.go:453` `func (a *API) loopbackBase(r *http.Request) string`：先取明文结果，非空即返回；
  为空时才回到按 `r.TLS`/`X-Forwarded-Proto` 推 scheme 的旧回退（给未调 `SetListen` 的嵌入式调用与老单测）。
- `tingyu/online_stream.go` import 增 `net`；`loopbackClient`（`online_stream.go:48`）本身不改：
  它仍然是「短超时 + 不重定向」的明文客户端。

### 测试补充（`tingyu/online_loopback_test.go`，新增 4 个用例）
| 用例 | 钉死什么 |
| --- | --- |
| `TestLoopbackBaseUsesPlainListenAddr` | `-addr` 为 `:52100` / `0.0.0.0:52100` / `[::]:52100` / `192.168.150.100:52100`，请求带 `Host: example.com:52101` + `X-Forwarded-Proto: https` + TLS state，`loopbackBase` 仍返回 `http://127.0.0.1:52100`（带 basePath 时含前缀） |
| `TestLoopbackBaseFallsBackWithoutListenAddr` | 没 `SetListen` 时回退到旧推法（`https://h:52101`），确认没把嵌入式用法打断 |
| `TestLoopbackClientKeepsTLSVerification` | 回环客户端不 `InsecureSkipVerify`、不关重定向保护（防止有人用「信任一切」绕过去） |
| `TestOnlineStreamTLSFetchesAudioViaPlainLoopback` | 端到端：`httptest.NewTLSServer(api.Routes())` 收 TLS 请求，`api.SetListen(env.srv.Listener.Addr().String(), "127.0.0.1:1")`，`/api/stream/<id>?direct=0` 必须拿到音频字节（断言 `audio/*` 且 `len > 1 MiB`），不是 502 |

红绿对照：临时把明文分支短路（`if false && ...`）后该端到端用例 FAIL，body 正是那句
`在线播放失败：Client sent an HTTP request to an HTTPS server.`；还原后 PASS。

### 部署（已完成，可直接回滚）
| 步骤 | 值 |
| --- | --- |
| 交叉编译 | `GOOS=linux GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -o .tmp/tingyu.linux .` → 16025067 B，sha256 `4d5538e3f5424ce1899a6d3521863fb9d540fc32343769bb33d0183277262bfd` |
| 旧二进制 | `223afcf6c97aefdaddb37c3dd46106edf536b387b0a35bc8c89da0bd83f057a8`，备份 `/opt/tingyu/tingyu.prev-20261211-2024` |
| 切换 | `mv /opt/tingyu/tingyu.new /opt/tingyu/tingyu && chmod 755 … && systemctl restart tingyu`；`systemctl is-active tingyu tingyu-online` = active / active，`NRestarts=0`，远端 sha 与本地一致 |
| 回滚 | `systemctl stop tingyu && cp -p /opt/tingyu/tingyu.prev-20261211-2024 /opt/tingyu/tingyu && systemctl start tingyu` |

### 目标机实测（192.168.150.100，`?direct=0` 即「服务端自拉字节」那条分支）
| 口径 | 修前 | 修后 |
| --- | --- | --- |
| 52101 TLS 代拉，三首 ×5（`-r 0-262143`） | 15/15 = 502（69 B 那句英文） | 15/15 = 206（16×octet-stream、5×x-flac、4×mpeg），另 1 次重启后首请求瞬时 502（82 B，非该文案），复测 3/3 正常 |
| 52101 TLS 代拉稳定性采样 | — | **三首各 10 次 = 30/30 成功，0 失败** |
| 52101 TLS 代拉整曲（不带 Range） | — | `27848592 B` flac / `6530058 B` octet-stream，整首字节 |
| 52101 默认直连三首 ×5 | 30/30 302（本来正常） | 30/30 = 200/206 + audio 字节（重启后缓存冷先走代理，无 502、无退化） |
| 52100 明文代拉三首 ×3 | 9/9 206 | 9/9 206（不回归） |
| 服务器日志 | — | `systemctl` 层正常；本表用响应 `Date` 头 + body 文案闭环，未取 journald |

### 残余风险
- 回环改走明文端口后，若以后把 `-addr` 也套上 TLS（本仓库没有这种配置），回环会失效——
  `plainLoopbackBase` 的注释里已写明「回环只认明文监听地址」。
- 代拉分支仍承担「上游 403/网页 200」的判定（G2/G3/G4/G5 的闸门），本次未动那些判据。

### 注：F3 的可观测入口（顺手纠正）
`GET /api/lx/health` 在目标机上返回 `{"code":404,"message":"接口不存在：GET /api/lx/health"}`
（路由表 `tingyu/api.go:208-214` 里也确实只有 `/api/lx/scripts`、`/api/lx/scripts/{id}/enable`、
`/api/lx/order`、`/api/lx/scripts/{id}/test`、`/api/lx/host/start`）。正确入口是
`GET /api/lx/scripts`，复测返回 host 运行状态 + 3 个脚本，与磁盘同源：

| id | 名称 | rank（kg/kw/mg/tx/wy） |
| --- | --- | --- |
| `f4fed0d62355` | fish_music | 3/3/3/2/3 |
| `5dac36969137` | 非常刀 | 2/2/2/0/**1** |
| `4a30b30ce5f3` | changqing | 1/1/1/1/2 |

所以 F3 的「接口 count=0」是旧观测（补丁前/旧二进制），现状是接口与磁盘一致，按关闭处理。

### 本地验证（本任务代码冻结时，2026-12-12 12:40）
| 命令 | 结果 |
| --- | --- |
| `go build ./...` | exit 0 |
| `go vet ./...` | exit 0 |
| `gofmt -l .` | 空 |
| `go test -count=1 ./...` | `ok tingyu 34.753s`、`ok tingyu/sources 0.417s` |
| `node tools/gates/run.mjs` | **5/5 通过**（`check_docs_counts --fix` 已先跑：生产 Go 63 文件 26473 行、测试 28 文件 10225 行） |

12:52 复跑门禁变成 **4/5**，唯一失败项是 `check_deploy_sync`：
`deploy-tingyu/online/service.py` 119388 B ≠ `online/service.py` 121448 B。
归因是**别人**在 12:43 改了 `online/service.py`（`git diff --stat` = 60 insertions / 17 deletions，
`online_stream.go` 的 mtime 是 12:11），本任务没碰这个文件，也没跑发布副本同步。
处理口径：由改 `service.py` 的那条线（或 captain）跑一次 `build.bat` 的同步步骤，再复跑门禁即回 5/5；
本任务不手改 `deploy-tingyu/` 下的副本。

## §8 LX 健康自检（2026-12-12）：事故 A / B 从「只有日志」变成「有数字」

**背景（两起事故的共同点：都没有可观测的数字）**

- 事故 A：脚本读错字段 → 搜索/取链全灭 → 一天刷 202 次 `[lx] ... 取链失败`，只有翻日志才知道是哪个脚本、在哪个源上坏。
- 事故 B：脚本把中转域名写死成 `yinyue.haitangw.net`（2026-12 起整站 521/522）→ 脚本"能换到地址"但地址是死的，用户看到的是"自定义源不能用"，而脚本本身没有任何报错。

自检只做三件事，全部只读、不参与放行决策：**逐脚本失败计数**、**连续死镜像判定**、**启动第一屏自检**。

### 实现清单（全部最小改动）

| 文件 | 位置 | 改动 |
| --- | --- | --- |
| `tingyu/lx_health.go` | 新增 | 观测器 `lxHealth`：`observeLink` / `observeFail` / `snapshot` + 启动自检 `logHealthStartup` + `GET /api/lx/health` |
| `tingyu/lx.go:438-443` | `lxLinkFor` 的 `note` 闭包 | 失败统一进 `observeFail(src, entry, err)`（5 个失败点只改一处即全覆盖） |
| `tingyu/lx.go:505,512` | `lxLinkFor` 两处成功返回 | `observeLink(src, entry, i+1, link)`：观测**脚本原样给出的 URL**（镜像改写分支也观测原值，脚本的源病没变） |
| `tingyu/lx.go:114` | `/api/lx/scripts` 响应 | 追加 `"health": a.lxHealth.snapshot(rt)`：一次调用既能看脚本，也能看健康度 |
| `tingyu/api.go:34,94,212` | 结构体字段 / 构造 / 路由 | `lxHealth *lxHealth` 字段、`newLXHealth()`、`GET /api/lx/health`（`a.auth`，与 `/api/lx/scripts` 同级） |
| `tingyu/main.go:275` | `NewAPI` 之后 | `api.LogLXHealthStartup()`：重启即打第一屏 |
| `tingyu/lx_health_test.go` | 新增 8 个用例 | 阈值 / 连击归零 / 限流窗口 / 失败计数 / 端点空态 / scripts 带 health / 启动日志 / 删除残影 |

### 判定口径

- **死镜像**：脚本返回的直链 host 命中已知死镜像表（`yinyue.haitangw.net`、`musicapi.haitangw.net`、`music.haitangw.cc`、`music.nxinxz.com`、`175.27.166.236`），且这条链接被可达性门禁判死。连续 `lxHealthSuspectStreak = 3` 次同一 host → `suspect=true`。
- **取链失败**：`lxLinkFor` 里任一脚本的失败（未声明 musicUrl / 调用失败 / `resp.Ok=false` / 返回值解析失败 / 直链不可用）都计入 `fails`，同时累计 `failStreak`。
- **限流**：同一 `(脚本, 死镜像)` 与同一 `(脚本, 源)` 的 WARN 最短间隔 `lxHealthWarnWindow = 10 分钟`。计数照常累加，只有打印被限流 —— **限流是为了不让一次全灭把日志刷成 200 行，不是为了少记数字**。

### 机测（192.168.150.100，2026-12-12 09:27–09:33 PST）

1. **启动第一屏**（`journalctl -u tingyu`，重启后首屏）：
   `[lx-health] wy 启用脚本按序：1=非常刀(5dac36969137) 2=changqing(4a30b30ce5f3) 3=fish_music(f4fed0d62355)`
   同屏还有一条真实信号：`[lx-health] 以下脚本 rank=0（从未排序，会排到最后）：5dac36969137@tx`。
2. **端点**：`GET /api/lx/health` → `200 {"code":0,"data":{"scripts":[...]}}`；`GET /api/lx/scripts` 的 `health` 字段与它同源同内容。没有观测时是 `{"scripts":[]}`，不是 404、也不是 `null`。
3. **限流实测**（临时上传一个只在 `musicUrl` 返回 `http://yinyue.haitangw.net/...` 的假脚本，启用后排在真脚本之后，随后删除）：
   同一窗口内 4 次取链 → `changqing` 的 `wy` 计数 `deadHits=4`、`suspect=true`，而 `grep -c 死镜像` 只有 **1** 条 WARN：
   `[lx-health] 脚本「changqing」(4a30b30ce5f3) 连续 3 次给出死镜像 yinyue.haitangw.net（wy 当前 rank=2，第 2 顺位）：整站 521/522（2026-12 起）；建议调整该源排序`。
4. **清理**：假脚本已 `DELETE`，`/api/lx/scripts` 顺序回到 `wy: 1=非常刀 2=changqing 3=fish_music`，`/api/lx/health` 里不再出现该 id。这一条是机测抓到、当场修掉的缺陷：`snapshot` 原先会给已删除脚本留一行只有 id 的残影，现在 `store.Get` 找不到就跳过（`lx_health.go:227-240`，用例 `TestLXHealthSnapshotDropsDeletedScript`）。
5. **重启后计数清零**是设计内行为：观测只存内存，不落盘。要看跨重启的历史就 grep `[lx-health]`。

### 本轮顺带看到的两件事（不属于本任务改动范围，交回 captain）

- `changqing` 在 `wy` 上仍然返回 `yinyue.haitangw.net`：排序修好只改变「先试谁」，脚本内部写死的中转域名没变。事故 B 的根在脚本，不在排序；`suspect=true` 正是给这种状态的数字。
- 同一时段 4 次 preview 里 3 次 502，日志是三个脚本 `context deadline exceeded`（LX 调用超时后 Go 源兜底也没成），与 F1 的回环 / 混合内容无关，属另一条线。

### 回滚方式

删 `tingyu/lx_health.go`、`tingyu/lx_health_test.go`，撤掉 `lx.go` 的 3 处调用、`api.go` 的字段/构造/路由、`main.go:275` 一处调用即可：无数据迁移、无配置项、无落盘格式变化。

**边界**：未改 `tingyu/tools/gates` 下任何文件。`deploy-tingyu/online/service.py` 只是按 `check_deploy_sync` 要求从 `online/service.py`（captain 当轮修改）同步了一次副本，内容非我所写。
