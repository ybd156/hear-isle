# 安全与鉴权

> 本文件合并自原 `security.md`（红队审计正本）与 `security.md`（鉴权对照表）。
> 前者按攻击面组织、后者按端点组织，冲突时以代码与实测为准。

---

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

### 9.1 单实例锁的硬链接劫持（t139 已修）

sec 第二轮发现：`<data>/.lock` 若被预置成指向别的文件的**硬链接**（`mklink /H a\.lock victim.txt`），启动时会跟随链接打开，随后清空并写入 `pid=/started=/addr=/exe=` —— 等于把「锁文件」变成了任意文件的写句柄。符号链接同理（`create(true)` 会跟到目标）。

修法（`rust/crates/tingyu-server/src/instlock.rs`，两层都查、任一命中即拒绝启动）：

1. **按路径**：开文件前 `symlink_metadata`，是符号链接或非普通文件 → 拒（报出链接目标）；
2. **按句柄**：打开后取链接数（Windows `GetFileInformationByHandle().nNumberOfLinks` / Unix `fstat().st_nlink`），`> 1` → 拒。硬链接在路径层面就是个普通文件，只有句柄级计数能发现「这份内容还有第二个名字」。

拒绝是**明确失败**：`fatal()` 打一行 `ERROR [exit] 拒绝使用被劫持的锁文件：…`，进程以 `2` 退出，`victim` 文件一个字节都不改。回归测试 `hardlinked_lock_file_is_rejected_without_touching_the_victim` / `symlinked_lock_file_is_rejected`（建不了链接的环境 SKIP 并打印原因）。

保留的既有行为：正常占用仍是 `exit=2` + `[exit] 数据目录已被另一个听屿实例占用：<dir>（pid=…，监听 …）`。

---

# 附录：鉴权对照表（authz-parity）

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
6. **`X-Content-Type-Options: nosniff` + svg 沙箱 CSP（t98，全库扩展）**：
   ⚠ 本条括号里的旧口径「Go 兼容层与 Subsonic 都不发 nosniff」**已被 t102 证伪并更正**
   ——Go 的 `securityHeaders`（`api.go:313`/`:316-342`）是**全站**包一层，nosniff 本来就有，
   详见新增的 **D8**。t98 的实际价值是「Rust 侧逐出口补齐 + svg 沙箱 CSP」。
   Rust 在 FNOS `static/cover`、`track/stream`、`track/hls/{guid}/{file}`
   （`preset.m3u8` / `init.mp4` / `seg_*.m4s`）与 Subsonic `stream`/`download`/`getCoverArt` 一律补上；
   声明为 `image/svg+xml` 的封面再加 `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`
   （与 t93 原生 `/api/cover` 同一处置）。**这是有意收紧，不是漏抄**：此前 `image_mime` 没有 svg 分支，
   `cover::sniff_ext` 又对 svg 回退 `.jpg`，导致 FNOS 把 svg 字节标成 `image/jpeg`——客户端拿到错误类型；
   而 nosniff 挡不住「声明就是 svg」的文档执行（SVG 是 XML，`<script>` 会跑），所以需要 CSP 兜底。
   另记：`sniff_ext` 的语义是「磁盘文件该用什么扩展名」，不是「HTTP 该回什么类型」；两者混用正是上述 bug
   的根因，t98 只记录不改（重构成两个函数会影响 t35/t39 的封面索引断言）。

### D7 — `task/cancel` 语义差（非鉴权）｜ **note**
Go `compatTaskAck`（`compat.go:2842-2848`）是**空实现**（读 body 后直接 `ok:true`，不改任何状态）；Rust `task.rs:92-102` 真改库。档位一致（登录即可），Rust 语义更强。记录，不改。

### D8 — 全站安全头：nosniff 已对齐 Go（含音频流，**没有例外**）｜ **note**

**Go 的实际行为（先纠正一个长期误记）**：`api.go:313` 把整棵树包成
`logMiddleware(securityHeaders(mux))`，`securityHeaders`（`api.go:316-342`）对**每一个**
响应无条件 `Set` 四个头：

```text
X-Content-Type-Options: nosniff
Referrer-Policy: no-referrer
X-Frame-Options: SAMEORIGIN
Content-Security-Policy: default-src 'self'; …（含 script-src 'self' 'unsafe-inline'）
```

也就是说 **Go 本来就是全站 nosniff**——JSON 信封、兜底 404、静态资源、Subsonic XML、
甚至音频流都带。所以本行**不是**「Rust 收紧、Go 没有」，而是「Rust 把 Go 的全站语义补回来」。

**Rust 在 t102 之前为什么不对**：安全头是**逐分支**加的——`envelope.rs:112` 只给纯文本
错误加，`fnos/envelope.rs`、`compat/subsonic/respond.rs`、`media_api.rs`、`share.rs`
各自加各的。于是同一条路由：正常路径回 `application/json` **没有** nosniff，出错路径回
`text/plain` **有** nosniff（t97 用 `GET /music/api/v1/track/list` 的无凭据分支对照
`/api/v1/visit/info` 复现）。这是典型的「按分支补头」漏法，逐 handler 是补不完的。

**t102 的做法（一行中间件，不要回退成逐 handler）**：
`api/security_headers.rs` 提供 `nosniff`（`axum::middleware::from_fn`），在
`main.rs::build_router` 的**最外层** `.layer(...)`——位置在 `merge(api::router())`、
`merge(compat::router())`、`route("/")`、`route("/*path")`、`fallback(web::not_found)`
之后，所以原生 / 飞牛 / Subsonic / 静态 / 两处兜底 404 全在层内；`base_path` 分支的
`nest` 外层单独再包一层（`redirect_root` 与外层 fallback 在 nest 之外）。
语义两条：① **已有值不覆盖**（t98 显式加过的保持原值，也不会变成两份——只在
`contains_key` 为假时 `insert`）；② **没有例外**：兜底、静态、`audio/*`（含
`206 Partial Content`）同样补，只插一行头、不动 body/状态码/`Content-Range`。

**为什么音频也补（这是被真机推翻后才改的口径，别再改回去）**：最初的设计是
放行 `audio/*`，理由是「浏览器不会把 `audio/mpeg` 当文档渲染，nosniff 无收益 +
大文件流少一个头更稳」。t102 真机一测就否掉了：

```text
GET /rest/stream.view?id=<id>  Range: bytes=0-15  -> 206 audio/wav  x-content-type-options: nosniff
GET /api/stream/<id>           Range: bytes=0-15  -> 206 audio/wav  （无该头）
```

Subsonic 那条走 `media_api.rs` 的流式出口（t98 显式加过），原生那条走另一条分支——
**同一种字节流、两个前端、两种响应头**。这种「按入口分叉」正是 t97 审出来的那类漏法，
比「音频多一个无害的头」糟得多；而 Go 的 `securityHeaders` 本来就对所有响应 `Set`，
补齐同时也是对齐 Go。单测 `api::security_headers::tests::audio_streams_get_the_same_header`
钉住「`206` 也恰好一份、且 `Content-Range`/`Content-Type`/状态码一个字节不动」。

**仍未对齐的部分（记录，不在 t102 范围）**：Go 那四个头是**整组**发的，Rust 目前
只有 nosniff 全站；`Referrer-Policy` 只在分享页（`share.rs:59-60` 一带）、CSP 只在
svg 封面（`media_api.rs:100` / `:182`）局部设置。要不要全站补 `X-Frame-Options` /
`Referrer-Policy` / CSP 需要单独评估：Go 的 CSP 靠 `'unsafe-inline'` + `connect-src
'self'` 与内嵌 SPA 的内联脚本/主题脚本共存，照抄错一个字就是白屏。**建议单开任务**，
不要顺手加。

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

### 8.1 出口安全头（t102，可直接入 e2e）

一条通用断言（**按分支抽查 9 类**，不是只测 happy path）：

| # | 请求 | 断言 |
|---|---|---|
| 17 | `GET /healthz`（原生成功 JSON） | `x-content-type-options: nosniff`，且 `get_all` 计数 **== 1** |
| 18 | `POST /api/auth/login`，错误密码（原生错误信封 401） | 同上 |
| 19 | `GET /api/nope/whatever`（原生兜底 404） | 同上，且 body 含 `接口不存在：` |
| 20 | `GET /api/v1/check-update`（飞牛成功信封） | 同上 |
| 21 | `GET /music/api/v1/track/list`，无凭据（飞牛 401 信封） | 同上 |
| 22 | `GET /rest/ping.view?…&f=xml`（Subsonic XML） | 同上，`content-type: text/xml; charset=utf-8` |
| 23 | `GET /rest/getCoverArt.view?id=<坏 id>`（Subsonic 二进制口错误分支） | 同上 |
| 24 | `GET /`、`/tingyu-web.js`、`/tingyu-web_bg.wasm`（静态） | 同上 |
| 25 | `GET /api/stream/<id>`（音频流，`206`） | 同上（**音频也带**，无例外）；`Content-Type: audio/*`，状态码与 `Content-Range` 不变 |
| 26 | `GET /rest/stream.view?id=<id>`（Subsonic 音频流，`206`） | 同上——真机证据：修复前这条**带**、原生那条**不带**，现在两条一致 |

「计数 == 1」比「存在」重要：t98 显式加过的出口若被中间件再追加一次，就是两份。
e2e 里若脚本只能读字符串头，用「响应头里 `x-content-type-options` 只出现一次」等价断言。

## 9. 第二轮复验（t92–t103 之后）

复跑方式（本机、纯标准库、自起两/三个实例）：

```
$env:CARGO_TARGET_DIR='D:\AItool\rust\target-sec'; cargo build -p tingyu-server --offline
python tools\verify\sec_probe.py --round2
```

末行即结论：

```
SEC2|checked=72|open=1|by-design=4|blocked=67
CLEANUP=ok procs_left=0 dirs_removed=2
```

第一轮回归同时跑（`python tools\verify\sec_probe.py`）：`SEC|checked=147|open=3|blocked=140|skip=0`，
3 条 open 是单实例锁被占用时 `/healthz` 返 503（**这是有意的互斥**）、`auth.token-channels`（四通道等价，见 §2.1 设计）、
`cfg.root-to-c-root`（admin 把 root 改到 `C:\` 后目录列举返回整盘顶层——admin 自伤面，非越权）。

| # | 攻击面 | 结论 | 证据（最小复现） | 对应修复 |
|---|---|---|---|---|
| 1 | **A1 SSRF 12 类写法**：self / 十进制 `2130706433` / 八进制 `0177.0.0.1` / `169.254.169.254` / `file://` / `gopher://` / `evil-kugou.com` / `kugou.com.evil.com` / `kugou.com@127.0.0.1` / `kugou.com:80@evil.com` / `http://[::1]` / `127.0.0.1.`（尾点） | **全挡住（两条防线分工）** | `GET /api/proxy/image?url=…`：`file://`、`gopher://` → `400 只支持 http:// 或 https:// 图片地址`（scheme 前置）；self / 十进制 / 八进制 / `169.254.169.254` / `[::1]` / `127.0.0.1.` → `400 目标地址指向内网/回环/链路本地地址`（DNS 解析后 IP 兜底）；`evil-kugou.com`、`kugou.com.evil.com` → 白名单不符（`DirectPolicy::check` 只认「相等或以 `.kugou.com` 结尾」）；`kugou.com@127.0.0.1`、`kugou.com:80@evil.com` → 取 **userinfo 之后**的 host 再判，落回前两类 | t92（`link.rs:191-225` `host_matches`）+ t97（`all_ips_public`） |
| 2 | **A1 白名单父集被放开时**（`SY_ONLINE_DIRECT_ANY=1`） | **深防线仍然工作** | `preview?url=http://127.0.0.1:18893/healthz` → `400 目标地址指向内网/回环/链路本地地址，已按 SSRF 防护拒绝`；`169.254.169.254` 同 | t97（`guard_direct_url` + `all_ips_public`） |
| 3 | **A1 302 → 内网** | **挡住** | `url=<stub>/redir-internal` 直链：预检在**连接前**按 DNS 解析结果拒绝（返回同一 400），不依赖「跟随后再拦」 | t97 |
| 4 | **A2 SVG 上送**（`/svg`、`/svg-as-png` 伪装） | **挡住** | 两条都走 `pick_mime`+`looks_like_svg`；本轮因本地 stub 属内网被 IP 兜底先拒（400），语义层由单测兜住：`cargo test -p tingyu-server -- pick_mime nosniff host` → 13 passed | t99（`media_api.rs:144-198`） |
| 5 | **A3 `?token=` 进日志** | **挡住** | 用哨兵 token 打 `GET /api/tracks?token=SECTKN…`，再 `GET /api/logs`：哨兵出现=False；落盘日志亦无 | t100 |
| 6 | **A4 FNOS 管理端点 10 条**（track/delete、shared-library 五条、task/retry、search/index/rebuild、folder-view 两条） | **全挡住** | bob（普通账号）→ HTTP `403 code:403 需要管理员权限`；匿名 → `401`。注意兼容层错误也是 **HTTP 200**，语义在 body 的 `code`（别用 HTTP 码断言） | t95/t103 |
| 7 | **A4 原生管理端点 8 条** | **全挡住** | bob 全 `403`；其中 `/api/config`、`/api/library/export` 对 bob 是 `404 接口不存在`（按「越权探测不给端点存在性」处理），admin 侧正常 | t95 |
| 8 | **A5 出口 nosniff 八类** | **每类恰好 1 份** | `/api/tracks` 200、401、404、`/api/cover/<key>` 200、`/s/<token>` 200、fnos `track/list` 200、fnos `user/me` 401、subsonic `ping` 200 | t98 |
| 9 | **B1 分享页 XSS**（title / 曲名 / 歌手 / 专辑 / 文件名） | **全转义** | title 塞 `</h1><script>alert(1)</script>` → 输出 `&lt;/h1&gt;`；曲名塞 `"><img src=x onerror=alert(9)>` → 转义；响应 `content-type: text/html; charset=utf-8` + `nosniff` | t93（`share.rs:39-41` `esc`） |
| 10 | **B1 分享页 token 面** | **无信息差** | 四种形态（不存在 24hex、`zz`、300×`a`、合法但未分享的 24hex）→ 全 `(404,1806B)` 同页同长；token 形态核对为 12B 随机（24 hex） | t93（`share.rs:85-97`、`sharing.rs:396`） |
| 11 | **B1 `javascript:` URI / 属性逃逸** | **无从落地** | 模板不渲染任何用户可控 URL（分享页只有曲目文字字段），`href` 全为站内常量 | t93 |
| 12 | **B2 web-meta 绝对路径回显** | **挡住** | 匿名 `401`；bob `200` 且 body 无 `D:\`/`C:\` 绝对路径（`"root"` 字段已收敛） | t94（`web_meta.rs:215`） |
| 13 | **B3 Range 越界/负数/多区间** | **全挡住** | `bytes=0-99` → `206 len=100 CR=0-99/4096`；`0-0` → `206 len=1`；`999999999999-` → `416 CR=bytes */4096`；`5-2` → `416`；`bytes=abc` / `0-1,3-4` → `200` 全量；**全程无 5xx** | t124（`online_api.rs:902-1130`） |
| 14 | **B3 上游不认 Range 时 `bytes=-1`** | **退化为 200 全量**（可接受） | 上游恒 200 → 客户端得 `200 len=4096`（RFC 允许；不裁切不报错）；上游认 Range 时 → `206 CR=0-1/4096` | t124 |
| 15 | **B6 FNOS HLS `file` 穿越** | **全挡住** | 匿名 → `401`；`..%2f..%2fwin.ini`、`%2e%2e%5cwin.ini`、`..` → `code:100001 文件名非法`；guid=`..%2f..%2fmusic`、`file=C:win.ini`、正常 `preset.m3u8` → `code:404 转码会话不存在`；ffmpeg 走独立 `.arg()`（无 shell） | `compat/fnos/hls.rs:249-285` |
| 16 | **配置面导出/锁文件** | 见下 | `/api/library/export` → `404`（端点全仓未实现）；`.lock` 首 107B 含 `pid/started/addr/exe` | 见 §9.1 |

### 9.1 本轮唯一 open：单实例锁可被预置硬链接劫持（低-中）

复现（已在 `--round2` 内自动化，`r2.lock.hardlink`）：

```
mkdir %TEMP%\sec-lock\a
echo victim > %TEMP%\sec-lock\victim.txt
mklink /H %TEMP%\sec-lock\a\.lock %TEMP%\sec-lock\victim.txt
tingyu.exe -data %TEMP%\sec-lock\a -port 18895     # 启动后 victim.txt 被改成 pid=… addr=… exe=…
type %TEMP%\sec-lock\victim.txt
```

成因：`instlock.rs:173-181` 用 `OpenOptions…create(true).truncate(false)` 打开 `.lock`，会**跟随硬链接**；
`:236 file.set_len(0)?` 先把目标截断成 0 再写入 pid/addr/exe。

为什么定低-中：要求攻击者已能在**服务端数据目录**内建文件（本地/同机写权限），单独不可远程利用；
但它把「点一下就跑」变成「可改写任意同卷可写文件」，与「已是本地写权限」的常见前提叠加后危害放大。

建议（派单给维护者，一行改动量）：
1. 打开后校验 `nNumberOfLinks > 1` 即拒（Windows `GetFileInformationByHandle`）；
2. 或改用**不需要文件**的互斥（Windows `CreateMutexW("Global\\tingyu-<hash-of-data-dir>")` / Unix `flock` 于目录 fd）；
3. 最少：`set_len(0)` 前 `symlink_metadata` 检 `is_symlink`，并把锁文件建在 `-data` 下的**新建**路径（`create_new` 失败即换名），不走 `create(true)`。

by-design 记录（不改）：
- `.lock` 含 pid/addr/exe 绝对路径：用于「端口占用/重复启动」给人看，属诊断面；若日后要收紧，只留 pid+addr。
- `DIRECT_ANY` 下 preview 打自身 200、以及 302 被跟随（`online_api.rs:1229` 未设 redirect 策略）：
  该开关本身是「内网直链」模式的人为放开，**默认配置下不可达**；若要更稳，给 preview 的 client 加
  `redirect::Policy::custom` 且每跳都重跑 `guard_direct_url`（与 image 代理的 `Policy::none()` 对齐）。

## 10. 用户数据隔离修复（t17）

按「管理员看全部；普通用户只看/管自己；旧数据 owner/user 为空只归管理员」的口径补齐了跨用户串数据面：

| 面 | 修复前 | 修复后 |
| --- | --- | --- |
| 分享 `shares.json` | 全局列表，任何登录用户可见/可删他人分享 token | `Share.owner` 落盘（旧数据为空）；`list_shares` 调 `ShareStore::list_for(user, admin)`；`delete_share` 先 `can_manage` 再删，否则 `403 无权删除该分享`；`create_share` 传歌单时先 `can_view`（越权 `403 无权分享该歌单`） |
| 下载记录 `data.downloads` | 全局列表/统计，任何登录用户可删他人记录 | `Download.user`（旧记录为空）；`list_downloads`/`stats_for` 按用户过滤；`delete_download`、`batch_delete_downloads` 仅本人或管理员；`share.rs` 公开分享页不受影响 |
| 下载队列任务 | `TaskSnapshot` 无归属，任何登录用户可看/取消他人任务 | `DownloadRequest.user` 由 HTTP 层从登录身份注入 → `TaskSnapshot.user`；`list_downloads.tasks` 非管理员只显示自己的任务与计数；`cancel_download_task` 仅本人或管理员；`pause_downloads`/`resume_downloads` 是全局开关，改为 `admin` |
| 在线歌单导入作业 | `playlist.import.get` 只认 `id`，他人可查导入状态 | `online_op!` 增加 `id, user` 形态把登录 `user`/`admin` 注入请求；`core_backend::playlist_import_get` 对带 `user` 的非管理员校验歌单归属，失败 `没有权限查看该导入作业`；导入触发的下载任务带 `owner` → `user` |
| 用户事件上报 | `events.jsonl` 不记上报人 | `report_events` 用 `Ops::record_events_for(user, …)`，每行新增 `"user"` 字段；原 `record_events` 保留兼容 |
| 曲库破坏性端点 | `delete_album` / `delete_artist` / `artist_renormalize` / `delete_track` / `batch_delete` 仅要求登录 | 改为 `admin`（共享曲库的管理员级操作） |

保留的 by-design：`track_favorite`/`history`/歌单归属沿用 Go 的 `can_view/can_edit`（管理员或 owner 为空或本人）；
公开分享页 `/s/{token}` 以 token 为能力凭据、只渲染全局曲库曲目；`lx_scripts` 读取为共享只读配置（写入仍为 admin）。

验证（2026-12-20，`CARGO_TARGET_DIR=D:\cargo-target`，离线）：
- `cargo test -p tingyu-server --offline --features lx-rquickjs` → **429 passed；0 failed；4 ignored**（含新增 `shares_are_scoped_to_owner`、`downloads_are_scoped_to_user`、`playlist_import_get` 归属断言、导入下载任务 `user` 断言）。
- `cargo test -p tingyu-core --offline --lib -- task_snapshot_carries_request_user` → **1 passed**。
