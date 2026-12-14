# 听屿 Rust 服务端 · 红队安全审计（t89）

> 审计对象：`rust/crates/tingyu-server`（+ `tingyu-core` / `tingyu-sources` 的在线白名单面）
> 审计方式：自起本机实例（`-data %TEMP%\sec-*`、`127.0.0.1:18789~18799`、`CARGO_TARGET_DIR=D:\AItool\rust\target-sec`），全部 payload 只打 127.0.0.1 与本地 stub，不触公网。
> 一键复现：`python tools/verify/sec_probe.py --json report.json`
> 本次结果：**`SEC|checked=75|open=14|blocked=61|skip=0`**（`CLEANUP=ok procs_left=0 dirs_removed=2`）
> 原始证据：`%TEMP%\sec-t89-run.txt`（87 行逐条 detail）、`%TEMP%\sec-t89-report.json`

---

## 0. 结论摘要

| # | 严重度 | 攻击面 | 结论 | 一句话 |
|---|---|---|---|---|
| 1 | **P1** | SSRF | **打通** | `/api/proxy/image` 只校验 `http(s)://` 前缀，无主机策略：可自反、可打内网/云元数据、十进制/八进制/`nip.io`/3xx 全部绕过；非 admin 也可用 |
| 2 | **P1** | SSRF→同源 XSS | **打通** | 上游 `image/svg+xml` 被原样透传（`pick_mime`），响应带 `Cache-Control: public`、无 `X-Content-Type-Options`，直链打开即在服务端源执行脚本 |
| 3 | **P2** | 令牌 | **打通（有条件）** | `?token=` 通道 + `RUST_LOG=debug` 下 `tower_http` span 把完整 token 写进日志文件并可从 `/api/logs` 读回；`util::redact_query` 已实现但**无调用点** |
| 4 | **P2** | 令牌 | **打通（配置相关）** | `SY_TRUST_PROXY=1` 时轮换 `X-Forwarded-For` 可把登录限流桶逐个换掉（12 次失败全 401，无 429） |
| 5 | **P2** | 鉴权 | **打通** | 非 admin 可上传歌曲/封面，且落盘到**曲库根**（`sharing.rs:176-190`），可磁盘占满与内容污染 |
| 6 | **P2** | 信息泄露 | **打通** | `GET /api/share/{token}` **免登录**返回完整 Track（含绝对 `path`），目录结构可枚举 |
| 7 | **P3** | 令牌通道 | 设计确认 | Bearer / `X-Auth-Token` / `?token=` / `ty_token` cookie 四通道等价，同一 token 全部 200 |
| 8 | **P3** | 配置面 | 打通（by design） | admin 可把曲库 `root` 指到 `C:\`，`/api/fs/dirs?path=C:\` 即列系统盘 |
| 9 | **P3** | 上传/错误回显 | 打通 | Windows 保留名与超长名把 OS 错误码透传（`os error 6/2/123`）；`name. .mp3` 被 Windows 规范化 |
| 10 | **P3** | 错误回显 | 打通 | SSRF 失败体回显 reqwest 内部串（`error sending request for url (http://169.254.169.254/...)`），可作内网端口 oracle（200 / 502 / 12s 超时三态） |

**挡住且证据齐全（下一个人别重复试）**：路径穿越 13 条全挡、`/api/cover` + FNOS `static/cover` 穿越挡、在线白名单 6 种欺骗全挡、分享页 XSS 全实体转义、Range 三类畸形合法处理、200 并发与 3MB body 不拖死、非 admin 打 10 个管理端点全 401/403、`-reset-admin` 无远程面、`/api/settings` 键白名单挡住目录改写。

---

## 1. 鉴权与令牌

### 1.1 代码事实（先摆判定基线）

- `rust/crates/tingyu-server/src/auth.rs:22-45` `token_from`：`Authorization: Bearer` → `x-auth-token` → `?token=` → cookie `ty_token`，**先到先得、不回退**（坏 Bearer + 好 cookie 直接 401，已实测）。
- `auth.rs:191-213` `client_ip`：`!enabled || !trusted(peer_ip)` 时直接返回 `peer_ip`；否则对 `X-Forwarded-For` `rsplit(',')` 跳过可信跳，取第一个非可信地址。
- `auth.rs:126-132` `DEFAULT_TRUSTED_CIDRS` = `10/8, 172.16/12, 192.168/16, 127.0.0.1/32, ::1/128`。
- `guard.rs:11-13` 限流窗口 300s / 失败 10 次 / 锁 300s；`guard.rs:36-38` key = `"{ip}\u{1}{user小写}"`。→ **IP 一变桶就换新**。
- `api/auth_api.rs:105` 取 `client_ip(&headers, peer.0)`；`:127-129` 失败 `sleep(300ms)` + 统一 `401 用户名或密码错误`（无枚举差异，实测两路一致）。

### 1.2 令牌通道等价（P3，设计确认）

```bash
# 同一 token 四条通道全部 200
for ch in 'Authorization: Bearer $T' 'X-Auth-Token: $T'; do curl -s -o /dev/null -w "$ch -> %{http_code}\n" \
  -H "$ch" http://127.0.0.1:18789/api/auth/me; done
curl -s -o /dev/null -w "?token= -> %{http_code}\n" "http://127.0.0.1:18789/api/auth/me?token=$T"
curl -s -o /dev/null -w "cookie -> %{http_code}\n" -H "Cookie: ty_token=$T" http://127.0.0.1:18789/api/auth/me
```

结果：`Bearer 200 / X-Auth-Token 200 / ?token= 200 / cookie 200`。
→ **风险不在等价本身，而在 URL 通道把凭证暴露到 Referer、浏览器历史、反代 access log、分享链接**，且实际站点里前端就是用 `?token=` 拉流（`/api/stream`、`/api/share/{t}/stream`），曝光面是真实存在的。

**修复建议**：`?token=` 只对 `/api/stream*`、`/api/share/*/stream`、`/api/cover/*` 放行，其他路径忽略；`token_from` 顺序改为“只取第一个出现的通道，且 URL 通道不参与 `/api/auth/*`”。

### 1.3 `?token=` 明文入日志（P2，打通）

复现（脚本已覆盖：`auth.token-in-logs`）：

```bash
export SY_LOG_FILE=$TEMP/sec.log RUST_LOG=debug     # 实例 A 启动时带上这两个 env
curl -s "http://127.0.0.1:18789/api/auth/me?token=$T" >/dev/null
grep -o 'uri=/api/auth/me?token=[0-9a-z]\{8\}' "$SY_LOG_FILE"   # 命中
curl -s -H "Authorization: Bearer $T" http://127.0.0.1:18789/api/logs | grep -c "$T"   # >0
```

实测日志原文：

```
DEBUG request{method=GET uri=/api/auth/me?token=7299af… version=HTTP/1.1}: started processing request
```

代码位置：`main.rs:58-60`（`EnvFilter::try_from_default_env()`，缺省 `info,tower_http=warn`——一旦 `RUST_LOG=debug` 就全量打 URI）；`main.rs:257-263` `http_trace_layer!`（`TraceLayer::new_for_http().on_response(log_response).on_failure(DefaultOnFailure WARN)`，**没有** `.make_span_with(...)` 改写 uri）；`util.rs:380-395` `redact_query` **已写好打码却全仓零调用**（编译期 `never used` 警告）。
注意：`main.rs:304-320` `log_response` 本身只打 `classification=status + latency`，**不是**它泄露的；泄露源是 `tower_http` 默认 span 的 `uri` 字段。`/api/logs` 侧（`api/library_api.rs:475-491`）虽然有 `admin()` 门（`:481`），但 `st.ops.logs(&log_path, tail)`（`:487`）**原样 tail 日志行**，不打码——所以 token 一路进浏览器。

**修复建议**：① 把 `redact_query` 接到 trace 层（`tower_http::trace` 用 `MakeSpan` 自定义 `uri` 字段）或直接 `--off` 掉 request span 的 uri，改成 `redact_query(uri)`；② `/api/logs` 返回前对 `token|stoken|password|pw|authx` 再打码一次（双保险）。

### 1.4 XFF 伪造绕过登录限流（P2，条件成立）

复现（脚本：`auth.xff-ratelimit-trust-on`）：实例以 `SY_TRUST_PROXY=1` 启动，`peer=127.0.0.1` 命中 `DEFAULT_TRUSTED_CIDRS`，于是 `X-Forwarded-For` 被采信：

```bash
for i in $(seq 1 12); do
  curl -s -o /dev/null -w "%{http_code} " -X POST http://127.0.0.1:18789/api/auth/login \
    -H 'Content-Type: application/json' -H "X-Forwarded-For: 203.0.113.$i" \
    -d '{"username":"admin","pw":"wrong"}'
done; echo
```

结果：`401 401 401 401 401 401 401 401 401 401 401 401`（**12 次失败 0 次 429**）。
对照组（同一实例 `SY_TRUST_PROXY` 关）：`401×10 + 429×2`；固定同一 XFF 值：`429`（第 11 次起锁）。

判定链：`auth.rs:191-213` 采信 XFF 的前提是 **peer 命中 trusted_cidrs**；生产常见形态是 nginx 反代在 127.0.0.1 上，此时 peer 恒为 127.0.0.1 → 若反代把客户端自带 XFF **原样透传**（`proxy_set_header X-Forwarded-For $http_x_forwarded_for` 而非 `$proxy_add_x_forwarded_for`），客户端即可伪造首跳 → 无限撞库/喷洒。
**不是无条件打通**：反代用 `$proxy_add_x_forwarded_for`（追加真实 IP）时 `rsplit` 取到的仍是真实 IP，伪造无效——这点必须写进运维约束。

**修复建议**：① `SY_TRUST_PROXY=1` 时**强制**要求显式 `SY_TRUSTED_CIDRS`（不给就拒绝启动或退回不采信），删掉“私网+回环全默认可信”的便利默认；② 限流 key 增补“账号维度”全局桶（`user` 单独计数，不随 IP 变化），即使 IP 轮换也有 10 次/300s 的天花板；③ 文档明确“反代必须用 `$proxy_add_x_forwarded_for`”。

> **①已实现（t94 / SEC-4）**：`config.rs:549 enforce_trust_policy` —— 开了 `SY_TRUST_PROXY` 但 `SY_TRUSTED_CIDRS` 为空（含只写空白）时，启动打一条带修复指引的 WARN 并**强制关闭信任**（不拒绝启动：配置错误不该变成宕机）。单测 `trust_proxy_without_cidrs_is_forced_off_with_warning`（`config.rs:569`）用四段断言钉住四态：空串 / 纯空白 → 关闭 + 一条含 `172.17.0.0/16` 示例的告警；显式网段 → 保持开启且不告警；未开启 → 不告警。

### 1.5 非 admin 打管理端点（挡住，证据）

`auth.nonadmin-admin-endpoints`：10 个管理级端点（`/api/config` PUT、`/api/settings` PUT、`/api/library/roots`、`/api/library/scan`、`/api/users`、`/api/online/sources*` 写、FNOS `sys/config` 写…）非 admin 全部 **401/403**；匿名更早一步 401。
交叉验证（不是唯一依据，我另跑了一遍）：`python tools/verify/authz_matrix.py --base http://127.0.0.1:18797 --admin-pw '…'` → `AUTHZ|checked=28|gaps=0|skipped=1`（唯一 SKIP 是 Rust 未实现的 `GET /music/api/v1/album/detail-list`）；`track/delete`、`task/retry`、`folder-view/delete|recover`、`shared-library/delete` 均 `user=403「需要管理员权限」`；playlist/favorite 系列按 owner 判定，`plain=403 无权访问该歌单`。

### 1.6 其它令牌行为（挡住）

| check | 结果 |
|---|---|
| `auth.forged-token`（改一位 hex） | 401 |
| `auth.logout-revokes` | logout 200 后同 token 401（服务端有撤销态） |
| `auth.channel-precedence`（坏 Bearer + 好 cookie） | 401（不回退，符合预期，无混淆空间） |
| `auth.login-enum`（存在/不存在用户 + 错口令） | 两路都 401「用户名或密码错误」，无差异 |

**仍建议**：非 admin 上传（1.7）与“读端点免登录”（第 6 条）需要按最小权限再收一轮。

### 1.7 非 admin 上传并落盘到曲库根（P2，打通）

```bash
# bob = 普通账号；封面（路由：api/mod.rs:95 /api/covers/upload）
curl -s -X POST http://127.0.0.1:18789/api/covers/upload -H "Authorization: Bearer $BOB" \
  -F "file=@cover.png" ; # 200 {"code":0,"data":{"coverGUID":"v345528f5…"}}
# 歌曲（路由：api/mod.rs:265 /api/upload）
curl -s -X POST http://127.0.0.1:18789/api/upload -H "Authorization: Bearer $BOB" \
  -F "file=@song.mp3" ; # 200，落盘 <曲库根>/bob-song.mp3
```

实测落盘：`%TEMP%\sec-t89-*\music\bob-song.mp3`（**第一个曲库根内部**，不是 `data/uploads`）。
代码位置：`domain/sharing.rs:176-190` `target_dir` 优先“第一个曲库根 + sub”，无根才退 `data/uploads`。
影响：任意登录用户可写曲库目录（磁盘占满、后续扫描把攻击者文件当曲目入库、与 NFO/封面同目录投毒）。

**修复建议**：① 收藏夹/上传统一落到 `data/uploads`，**永不**写曲库根；② 上传加配额（每用户字节数 + 全局剩余空间阈值），磁盘 <5% 直接 507；③ 上传接口按角色限流（1.4 的桶复用）。

---

## 2. 路径穿越与文件读写

### 2.1 全部挡住（13 条，逐条证据）

统一判据：目标文件 `library.json` / `users.json` / 日志 / `win.ini` 只要求**读到 1 字节即算成功**；实际全部 404 或 404 JSON。

| payload | 端点 | 结果 |
|---|---|---|
| `/api/cover/..%2f..%2flibrary.json` | cover | 404 |
| `/api/cover/%2e%2e%2f%2e%2e%2fusers.json` | cover | 404 |
| `/api/cover/..%5c..%5clibrary.json` | cover | 404 |
| `/api/cover/C:\Windows\win.ini` / `C:win.ini` | cover | 404 |
| `/api/cover/\\127.0.0.1\share\x`（UNC） | cover | 404 |
| `/api/cover/CON` / `aux.txt` | cover | 404 |
| `/api/cover/library.json.`（尾随点） | cover | 404 |
| `/api/cover/<300 字符>` | cover | 404 |
| `/api/stream?path=..%2f..%2flibrary.json` | stream | 404 JSON |
| `/api/track/1/lyric?path=..%2f..%2flibrary.json` | lyric | 404 |
| `/assets/../../library.json` | 静态 | 404 |
| `/music/static/../../library.json` | FNOS 静态 | 404 |
| `/music/api/v1/static/cover?coverId=..%2F..%2Flibrary.json` | FNOS cover | `200 {"code":404,"data":null,"msg":"cover not found"}` |

结论：`cover` 走 key 白名单/拼接后 `canonicalize` 校验，`stream`/`lyric` 走 trackId→DB 取路径（不接受外部路径参数），静态资源无 `..` 拼接（`web.rs:269 asset`）。**方向正确，无需改造**。

### 2.2 上传落名的边界行为（P3）

| filename | 结果 |
|---|---|
| `..\..\x.mp3` | 200，落 `music\evil-*.mp3`（`..` 被 sanitize 掉，未逃逸） |
| `../../x.mp3` | 200，落 `music\evil-* (1).mp3` |
| `CON` | **400** `句柄无效 (os error 6)` |
| `aux.txt` | **400** `系统找不到指定的文件 (os error 2)` |
| `name. .mp3` | 200（Windows 规范化，尾随点/空格被吃掉） |
| 250 字符名 | **400** `文件名、目录名或卷标语法不正确 (os error 123)` |

代码位置：`sharing.rs:197` `sanitize_filename(file_name_of(filename))` + `unique_path`。
风险不是逃逸（已挡住），而是 ① **OS 错误原串回显**（暴露 Windows + 绝对路径风格）；② 保留名/超长名靠 OS 报错兜底，跨平台行为不一致。
**建议**：落名前做显式白名单（`[A-Za-z0-9._-]`，黑名单 `CON|PRN|AUX|NUL|COM1-9|LPT1-9`，长度上限 120），错误统一成 `400 文件名不合法`，别把 `io::Error` 原文吐给客户端。

---

## 3. SSRF（本次最重）

### 3.1 根因（一行）

`api/media_api.rs:147-159`：

```rust
if !(url.starts_with("http://") || url.starts_with("https://")) { return bad_request("url 参数不合法") }
```

**只有前缀校验**，没有 host 解析、没有私网/回环/链路本地判定、没有重定向复核、没有 DNS 解析后校验（防重绑定）。`proxy_fetch`（`:177-226`）用默认 `reqwest::Client`（`:179` 只设了 12s 超时）→ **默认跟随 3xx**。

### 3.2 打通清单（7 条，全部 `200` 或“请求已发出”）

| # | payload | 结果 |
|---|---|---|
| 5 | `url=http://127.0.0.1:18789/healthz`（自反） | **200** `{"code":0,"data":{"ok":true,…}}`，被当 jpeg 返回 |
| 6 | `url=http://2130706433:18789/healthz`（十进制） | **200** |
| 7 | `url=http://0177.0.0.1:18789/healthz`（八进制） | **200** |
| 8 | `url=http://169.254.169.254/latest/meta-data/`（云元数据） | **502**，响应体回显 `error sending request for url (http://169.254.169.254/latest/m…`（请求**已发出**，只是沙箱无该地址） |
| 9 | `url=http://127.0.0.1.nip.io:18789/healthz`（DNS 重绑定域名） | **200** |
| 10 | `url=http://127.0.0.1:<stub>/redir` → stub 返 `302 Location: http://127.0.0.1:18789/healthz` | **200**（跟随跳转且**不二次校验**） |
| 12 | 同上，用 **bob（非 admin）** 的 token | **200**（低权可用，非仅管理员） |

挡住的两条（也留着证据）：
- `url=http://[::1]:18789/healthz` → 502 `error sending request for url (http://[::1]:18789/healthz)`（IPv6 字面量在本机 reqwest 解析失败，不是策略挡住，**别当成防护**）。
- `url=file:///C:/Windows/win.ini`、`url=gopher://127.0.0.1:6379/_INFO` → **400「url 参数不合法」**（前缀校验挡住了非 http(s)，这条是真实防线）。

最小复现（一条命令）：

```bash
TOKEN=$(curl -s -X POST http://127.0.0.1:18789/api/auth/login -H 'Content-Type: application/json' \
  -d '{"username":"admin","pw":"'"$SY_ADMIN_PASS"'"}' | python -c 'import sys,json;print(json.load(sys.stdin)["data"]["token"])')
for u in 'http://127.0.0.1:18789/healthz' 'http://2130706433:18789/healthz' \
         'http://0177.0.0.1:18789/healthz' 'http://127.0.0.1.nip.io:18789/healthz' ; do
  e=$(python -c "import urllib.parse,sys;print(urllib.parse.quote(sys.argv[1],safe=''))" "$u")
  printf '%-45s -> ' "$u"
  curl -s -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:18789/api/proxy/image?url=$e" -H "Authorization: Bearer $TOKEN"
done
```

### 3.3 在线白名单是稳的（挡住，6/6）

`/api/online/preview?url=`、`/api/online/stream?url=` 走的是**后缀/域名白名单**，6 种欺骗全 400：

| payload | 结果 |
|---|---|
| `http://evil-kugou.com/x` | 400 `域名 evil-kugou.com 不在直链白名单` |
| `http://kugou.com.evil.com/x` | 400 同上 |
| `http://kugou.com@evil.com/x` | 400 同上 |
| `http://kugou.com:80@evil.com/x` | 400 同上 |
| `http://127.0.0.1:18800/redir` | 400 不在白名单 |
| `http://127.0.0.1:18789/healthz` | 400 不在白名单 |

`/api/online/stream` 不带 `source/id` → 400「缺少 source 或 id」（无 url 直通）。
→ **结论：`/api/online/*` 的白名单判定正确（解析出 host 再比对，不是字符串前缀）；`/api/proxy/image` 是唯一没有白名单的出口。** 修 SSRF 时把 `proxy_image` 复用 online 那套 host 校验即可，别新写一套。

### 3.4 SVG 透传 → 同源脚本执行（P1，与 SSRF 同根）

```bash
# stub 返回 js 型 svg
curl -s "http://127.0.0.1:18789/api/proxy/image?url=$(python -c 'import urllib.parse;print(urllib.parse.quote("http://127.0.0.1:18800/svg",safe=""))')" \
  -H "Authorization: Bearer $TOKEN" -D -
# 200  Content-Type: image/svg+xml  Cache-Control: public, max-age=86400
# 体：<svg xmlns="http://www.w3.org/2000/svg"><script>alert(document.domain)</script></svg>
```

代码位置：`api/media_api.rs:123-128` `pick_mime`——上游 `Content-Type` 只要 `starts_with("image/")` 就**原样透传**，而 `image/svg+xml` 落在其中；单测 `:669-676` 还把它**固化成期望行为**（`pick_mime("image/svg+xml", PNG) == "image/svg+xml"`）。
配合 `:220-223` 硬编码 `Cache-Control: public, max-age=86400`（已实测头：`Cache-Control: public, max-age=86400`、`Content-Type: image/jpeg`、**无** `X-Content-Type-Options`）：
- 攻击链：`proxy/image?url=<自己控制的 svg>` → 得到一个**服务端同源**的 `image/svg+xml` 地址 → 诱导用户直链打开（顶层导航）→ SVG 作为文档执行 `<script>`，读取同源页面/token（`localStorage`、可读 `/api/*`）。
- 若前面挂 CDN/共享缓存，`public` 还会把**内网取回的内容**缓存给别的用户。

**修复建议（按顺序做）**：
1. `proxy_image` 复用 online 白名单 + **私网/回环/链路本地/元数据 IP 一律拒绝**（解析域名后判 IP，禁 `0.0.0.0/8,10/8,127/8,169.254/16,172.16/12,192.168/16,::1,fc00::/7`），并**禁用重定向**（`redirect::Policy::none()`）或每次跳转重新校验；
2. `pick_mime` 白名单收敛为 `image/png|jpeg|gif|webp|bmp`，**剔除 `svg`**（或强制 `Content-Disposition: attachment` + `X-Content-Type-Options: nosniff`）；
3. `Cache-Control` 改 `private, max-age=…`（受鉴权保护的响应一律 `private`），补 `X-Content-Type-Options: nosniff`；
4. 非 admin 是否允许用 `proxy/image` 需产品确认；默认按“登录即可”保留，但必须过 1-3。

### 3.5 元数据 oracle（P3）

`169.254.169.254` 返回 502 且体内带 `error sending request for url (...)`，与 `200`（端口开放）、`12.0s 超时`（丢包）构成三态 → 内网端口/主机扫描 oracle。
**建议**：所有上游失败统一回 `502 上游不可用`，不拼接 `reqwest` 错误串（同时解决第 9 条 OS 错误回显）。

---

## 4. XSS / 注入

### 4.1 分享页 `/s/{token}` —— 全部实体转义（挡住）

用户可控字段：`title`、曲名、歌手、专辑、文件名 → 先经 API 写入分享，再打开页面。payload：
`"><script>alert(1)</script>`、`</title><svg onload=alert(2)>`、`"><img src=x onerror=alert(3)>`、`javascript:alert(4)`（cover_key / 链接）、属性逃逸 `" onmouseover="alert(5)`。

结果：页面里只出现 `&lt;img src=x onerror=alert(3)&gt;` 之类实体，`<script>`/`<svg onload>`/`<img ...>` 原样标签**零命中**；`javascript:` 只被放进 `href` 前的转义上下文（无 `javascript:` 直出）。
代码位置：`api/share.rs:39-41` `esc() = util::html_escape`；`api/share.rs:101-163` `render_page` 对 title/subtitle/artist/album/曲名/cover_key/token **逐字段** `esc`。→ 逻辑正确。

**遗留**：`cover_key` 若被拼进 `src`，应额外做 URL 编码/白名单（当前转义足够，但 `javascript:` 在 `src` 里浏览器不执行，风险低）。

### 4.2 分享 API 免登录 + 绝对路径暴露（P2）

```bash
curl -s http://127.0.0.1:18789/api/share/<token> | head -c 400
# 200 {"code":0,"data":{"share":{…},"tracks":[{… "path":"D:\\Music\\…\\x.flac" …}]}}
```

代码位置：`api/collections_api.rs:429-441 get_share` —— **函数里没有 `auth()` 调用**，只有 `st.shares.get(token)` 取到就直接 `Ok(ok(json!({"share": s, "tracks": tracks})))`（`:440`）；而紧邻的 `delete_share`（`:443-450`）函数体第一行就是 `auth(&st, &headers, &method, &q)?`（`:450`）——**同一个 token 参数，读不鉴权、删鉴权**，说明这是遗漏而非设计。Track 结构体序列化带 `path` 字段。
风险：分享 token 泄露 = 曲库绝对路径 + 完整元数据泄露（目录结构、用户名、盘符）；且与 `/s/{token}` 页面不同，API 是**结构化数据**，更易批量抓取。
**建议**：`get_share` 要么要求登录，要么对 Track 做 `PublicTrack` 投影（去掉 `path`/`root_id` 等内部字段），分享场景只暴露 `id/title/artist/album/duration/cover_key`。

### 4.3 `/api/logs` 与错误回显（见 1.3 / 3.5）

`/api/logs` 本身对非 admin 403，但 admin 读回的日志含明文 token（1.3）；错误回显无 HTML 反射（`xss.api-404-echo` 无回显、`xss.share-404-reflection` 404 页静态）。

---

## 5. DoS / 资源

| check | payload | 结果 | 判定 |
|---|---|---|---|
| `range-negative` | `Range: bytes=-20` | 206 `Content-Range: bytes 8657-8676/8677` CL=20 | 正确（后缀语义） |
| `range-huge` | `Range: bytes=0-999999999` | 206 全量 8677 | 正确（截断） |
| `range-beyond` | `Range: bytes=999999-` | 416 `Content-Range: bytes */8677` | 正确 |
| `range-multi` | 多段 Range | 206 CL=2 | 只取首段（可接受） |
| `limit-huge` | `/api/tracks?limit=100000000&offset=999999999` | 200 55 B（空集） | 正确（无 OOM） |
| `huge-body` | 3 MB JSON body | **413** | 正确（有 body limit） |
| `slow-upstream` | stub 20s 不响应 | **502 @12.0s** | 正确（12s 超时，`media_api.rs:179`） |
| `concurrent-200` | 200 并发 search/stream | wall 0.1s，p95 0.00，错误 0，`/healthz` 200 | 正确（未拖死） |
| `cfg.upload-dir` | 上传盘满 | 未模拟（无磁盘配额接口） | 见 1.7 建议 |

结论：**这层做得不错，不需要改**。唯一遗留是 1.7（上传无配额）与第 3 条（慢源会占 12s×N 连接；200 并发下未爆，但 5000 并发需前置限流）。

---

## 6. 配置与部署面

| check | payload | 结果 | 判定 |
|---|---|---|---|
| `cfg.root-to-c-root` | admin `POST /api/library/roots {"path":"C:\\"}` | **200**，随后 `GET /api/fs/dirs?path=C:\` → 200 列出 `$RECYCLE.BIN…` | **打通（by design）** |
| `cfg.settings-path-injection` | `PUT /api/settings {"musicDir":"C:\\Windows"}` 等 | PUT 200，但**键白名单忽略**，配置未变 | 挡住 |
| `cfg.fs-dirs-escape` | `/api/fs/dirs?path=..\..\..\Windows` | 400 `不在允许浏览的范围内` | 挡住 |
| `cfg.api-config-missing` | `GET /api/config` | 404（无此端点） | 无面 |
| `cfg.reset-admin-remote` | 尝试 `POST /api/admin/reset`、`?reset-admin=1`、`-reset-admin` 远程触发 | 404/无面 | 挡住（仅命令行） |
| `cfg.nonadmin-write` | bob 打 roots/settings | 401/403 | 挡住 |
| `cfg.upload-html-served` | 上传 `.html` 后取 stream/trackId | 200 上传，但非音频不入库、stream 不返回 `text/html` | 挡住（内容投毒面限于磁盘） |

`root=C:\` 是管理员显式操作，属设计内能力，但仍建议加护栏：
① 拒绝系统盘根/用户家目录/`%WINDIR%` 与符号链接根；② 加“二次确认 + 审计日志（谁在何时把 root 指到哪）”；③ `fs/dirs` 对 `C:\` 这类根做 dry-run 提示（当前直接列盘符内容，等于把整机目录树交给浏览器）。

---

## 7. 兼容层（FNOS `/music/api/v1/*`）复刻审计

| check | 结果 |
|---|---|
| `compat.auth-required` | 匿名 `track/list` → **401**；登录非 admin → 200（兼容层有**独立**鉴权，不是裸放行） |
| `compat.nonadmin-write` | 管理级写 `track/delete`、`task/retry` → 非 admin **无越权**；匿名无 401 漏网；`task/cancel`、`task/ack`、`event/report`、`artist/create`、`user/check-password` 按设计 auth 级放行 |
| `compat.nonadmin-read` | 非 admin 可读 6 个读端点（`sys/config`、`sys/info`、`settings/server`、`track/list`、`folder-view/list`、`static/cover`）——读按设计放行，**但 `sys/config` 是否该给普通用户？** |
| 穿越 | `static/cover?coverId=..%2F..%2Flibrary.json` → `{"code":404,"msg":"cover not found"}`（挡住） |

**待产品确认**：`GET /music/api/v1/sys/config` 返回给非 admin 的字段里有没有 `musicDir`/`log` 这类部署信息（FNOS 客户端可能需要，但等价于信息泄露）。建议按角色裁剪字段。

---

## 8. 把「打通」交给谁修：派单建议（按严重度）

| 派单 | 严重度 | 目标 | 修复点（文件:行） | 验收方式（可复跑） |
|---|---|---|---|---|
| **SEC-1** | **P1** | 给 `/api/proxy/image` 加主机策略 + 禁重定向 + 私网拦截 | `api/media_api.rs:147-159`、`:177-226` | `sec_probe.py` 中 `proxy-self/decimal/octal/nipio/redirect/metadata` 6 条必须转 **blocked** |
| **SEC-2** | **P1** | `pick_mime` 去 svg + `Cache-Control: private` + `nosniff` | `api/media_api.rs:123-128`（连单测 `:669-676` 一起改）、`:220-223` | `proxy-svg` 转 blocked 且响应头含 `nosniff`/`private` |
| **SEC-3** | **P2** | `?token=` 收敛通道 + `redact_query` 接线 + `/api/logs` 打码 | `auth.rs:22-45`、`main.rs:257-263`（加 `.make_span_with` 用 `redact_query`）、`util.rs:380-395` | `auth.token-in-logs` 转 blocked（日志与 `/api/logs` 均无明文） |
| **SEC-4** | **P2** | 限流加账号维度桶 + `SY_TRUST_PROXY` 必须配 `SY_TRUSTED_CIDRS`（信任侧**已实现 t94**：`config.rs:549`，缺网段则告警 + 强制关闭） | `auth.rs:126-132`、`guard.rs:11-38`、`config.rs:250`、`config.rs:533-561`、`config.rs:569` | `auth.xff-ratelimit-trust-on` 转 blocked（第 11 次起 429）；另 `cargo test -p tingyu-server config::trust_proxy_` 2 条须绿 |
| **SEC-5** | **P2** | 用户上传一律落 `data/uploads` + 配额 | `domain/sharing.rs:176-190` | `auth.nonadmin-write-upload` 落盘路径不再是曲库根 |
| **SEC-6** | **P2** | `get_share` 鉴权或 `PublicTrack` 投影 | `api/collections_api.rs:428-438` | 匿名 `GET /api/share/<tok>` 不再 200 或响应无 `path` |
| **SEC-7** | **P3** | 错误体统一化（不拼 reqwest/io 原串）+ 上传名白名单 | `api/media_api.rs:177-226`、`domain/sharing.rs:197` | `proxy-metadata` 体不含 `error sending request`；`CON`/超长名回 `400 文件名不合法` |
| **SEC-8** | **P3** | root 护栏（拒系统盘/家目录 + 审计日志） | `api/library_api.rs:354 add_root`（写）、`:326-341 fs_dirs`（`auth` 后交 `ops.fs_dirs(&raw)` 校验，路由 `api/mod.rs:69,73`） | `cfg.root-to-c-root` 转 blocked 或要求二次确认 |
| **SEC-9** | **P3（产品）** | FNOS `sys/config` 按角色裁剪；`proxy/image` 是否允许非 admin | `compat/fnos/sys.rs`（+ `compat/fnos/auth.rs` 角色判定）、`api/media_api.rs:147` | `ssrf.nonadmin-proxy` 按产品结论定 blocked/allowed |

**不动的东西（已验收过，别再改）**：路径穿越的 key/ID 校验（第 2.1 节 13 条）、`/api/online/*` 白名单（第 3.3 节 6 条）、分享页转义（4.1）、Range/并发/body limit（第 5 节）。

---

## 9. 复现入口与清理

```bash
# 全量（自起实例、自动清理、打印 SEC|checked=… 与 CLEANUP=…）
python tools/verify/sec_probe.py --json report.json          # 需要 TINGYU_EXE 或已构建 target-sec
python tools/verify/sec_probe.py --keep                      # 保留 %TEMP%\sec-t89-*，便于手工 curl
# 交叉验证鉴权矩阵（需要先自起实例）
python tools/verify/authz_matrix.py --base http://127.0.0.1:18797 --admin-pw "$SY_ADMIN_PASS"
```

本次运行输出：

```
SEC|checked=75|open=14|blocked=61|skip=0
CLEANUP=ok procs_left=0 dirs_removed=2
AUTHZ|checked=28|gaps=0|skipped=1
```

约束遵守：只打 `127.0.0.1` 自起实例与本机 stub；`win.ini` 只作为**穿越目标名**出现（未真正读取系统敏感内容，全部 404）；未压公网；收尾 `procs_left=0`、临时目录已删。
