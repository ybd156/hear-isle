# 飞牛 FN ID / FN Connect 接入可行性调研

> 调研范围：飞牛音乐 App（Flutter `fnos-app` 参考源码、Kotlin `FnMusic` 客户端）+ 听屿（`rust/`）兼容层现状。纯调研，不改代码。
> 结论先行：**「FN ID」是飞牛官方的设备连接/中继定位标识，不是飞牛账号，也不是可本地实现的登录协议。听屿的 `/music/api/v1/*` 协议已兼容官方 App；自建服务端自身无法“接入 FN ID”，只有部署在已开通 FN Connect 的飞牛 NAS 上、由 NAS 侧把中继的 `/music` 路由到听屿时才可复用；否则应使用「NAS 直连」+ 自有 HTTPS 域名/内网穿透。**

---

## 1. 登录页的「FN ID」入口到底做什么

### 1.1 客户端界面与表单
- Kotlin 客户端 `feature/session/.../ConnectionScreen.kt:149-199` 有两个 tab：**「NAS 直连」**与 **「FN Connect」**。
  - 选 FN Connect 时显示输入框，label 为 `FN ID`，placeholder 为「输入你的 FN ID」；
  - 无论哪种 tab，下方始终还有**「音乐账号」**和**「密码」**两个输入框；
  - 提交条件（L93-94）：账号、密码非空，且 FNID 长度 ≥6 或 直连 URL 非空。
- 构造的登录信息是 `Endpoint.FnConnect(fnId)` 或 `Endpoint.Direct(url)` + `ConnectionProfile(endpoint, username, allowPrivateLanHttp)` + 明文密码，再交给会话协调器。
- 这已经说明：**FN ID 只是“怎么找到你的服务器”的连接方式，不是一种账号凭证**。

### 1.2 输入格式
- Dart 客户端 `account_store.dart:339-366`：输入以 `http://` / `https://` 开头视为服务器地址，否则视为 FN ID；FN ID 会去掉 `.5ddd.com` 后缀。修改地址/FNID 会清空 token。
- FNID 是账号维度的稳定标识（与账号条目一起保存），地址账号没有 fnId；合并重复账号按 `fnId + username`，FNID 账号重连时不管地址怎么在内外网 IP/中继间变化，仍然是同一账号。源码注释明确写「FNID 身份不能被地址账号污染」。

### 1.3 完整登录流程（两类客户端一致）
1. 用户输入 **FN ID + 音乐账号 + 密码**，点击登录。
2. 客户端用内置的 `authx` 签名调用**飞牛官方云接口**，把 FN ID 换成该设备的可达地址列表（内网 IP / 公网 IP / 中继域名、端口）。
3. 客户端按顺序探测地址：直连内网/公网（HTTP/HTTPS），或走官方中继 HTTPS `https://<xxx>.5ddd.com`、`https://<xxx>.fnos.net`；中继模式请求会带 `Cookie: mode=relay`。
4. 找到可用服务端后，调用听屿/飞牛音乐服务端的**本地密码登录接口**：
   `POST /music/api/v1/user/password-login`
   body：`{ "username": "...", "password": "<sha256(明文) 64位小写hex>", "deviceId": "<32位hex>" }`
   （Dart `api_client.dart:500-561`、Kotlin `SessionCoordinator.kt:56-72`）
5. 服务端返回 `data.userToken`，客户端以 `Cookie: music-token=<token>` 保存会话；之后所有 `/music/api/v1/*` 请求带该 Cookie，中继时再加 `mode=relay`。
6. 再调用 `systemConfig` 等接口取服务端名称/版本。

**全程没有任何飞牛云用户账号登录、OAuth 授权码、账号绑定、免密票据或本地账号映射协议参与** —— FN ID 只参与第 2 步的“寻址”。

---

## 2. 涉及的域名、接口、签名与凭证

### 2.1 FN ID 解析接口（官方云）
源码两处实现，域名/路径不同但字段一致：

| 客户端 | 域名 / 路径 | 请求 | 备注 |
|---|---|---|---|
| Dart `fnos-app/fn_connection_probe_service.dart:587-615` | `https://5ddd.com/api/v1/fn/con` | `POST`，body `{"fnId": "<id>"}` | header `authx` |
| Kotlin `FnConnectResolver.kt:17-63` | `https://fnos.net/api/v1/fn/con` | `POST`，body `{"fnId": "<normalized>"}` | header `authx` + `fn-sign` |

响应结构（`fn_models.dart:29-90` 示例）：
```json
{
  "code": 0, "msg": "success",
  "data": {
    "ddns": null,
    "ipv4": ["内网IPv4..."],
    "ipv6": [],
    "publicIpv4": ["公网IPv4..."],
    "publicIpv6": [],
    "fn": ["xxxxx.5ddd.com:443"],
    "port": { "httpsPort": 5667, "httpPort": 5666 },
    "checkSum": "24756",
    "ver": "3.0.0",
    "forbbidPublicIpv6": false
  }
}
```
客户端以 `data.fn` 为官方中继域名列表。

### 2.2 `authx` 签名（应用侧凭证，不代表设备所有权）
- Dart：`_authxPrefix = 'NDzZTVxnRKP8Z0jXg1VAMonaG8akvh'`，`_apiKey = 'zIGtkc3dqZnJpd29qZXJqa2w7c'`（`fn_connection_probe_service.dart:150-152`）。
- Kotlin：`FN_CONNECT_API_KEY` 同值，另有 `fn-sign: sha256("trim_connect`${fnId}`${timestamp}anna")`（`FnConnectResolver.kt:17-63`）。
- 签名公式：`md5(prefix_url_nonce_timestamp_md5(body)_apiKey)`，拼成 `nonce=...&timestamp=...&sign=...`。
- 这些密钥硬编码在**客户端安装包内**，只用于客户端调用官方接口的请求校验；**不是设备注册凭证，也不能用来在飞牛云上注册新设备或签发中继域名**。
- 注：Kotlin 对普通 `/music` API 请求也会加 `authx`（`Authx.kt:13-66`，普通 key 为 `6D5602D4-A342-4799-A0F0-BB795E7167D0`）；听屿目前不校验该头，不影响兼容。

### 2.3 中继与地址探测
- Dart `fn_connection_probe_service.dart:864-958`：已登录带 `Cookie: music-token=<token>; mode=relay`（中继）或 `music-token=<token>`（直连）；未登录中继带 `Cookie: mode=relay`。探测 `GET /music/api/v1/track/list`（已登录）或根路径（未登录）；要求 HTTP < 400 且业务 `code == 0`，不接受 HTTP→HTTPS 的 302。超时：直连 3s，中继 10s（L99-130）。
- Kotlin `FnConnectResolver.kt:66-96`：只接受 `https://<candidate>/music/`、443 端口、host 以 `.fnos.net` 或 `.5ddd.com` 结尾；先 `GET https://<relay>/music/` 激活，要求最终 URL 不变、`Content-Type: text/html`、HTML 含 `<title>飞牛音乐</title>`。注释提到旧中继重定向时加 `mode=relay`，新中继直接提供音乐服务。

### 2.4 本地音乐服务鉴权（听屿已实现）
- 登录：`POST /music/api/v1/user/password-login`，body 为 `{username, password: sha256hex|明文, deviceId}`；错误口令返回 HTTP 200 + `code:120001`（`docs/fnos.md` §1.4、`crates/tingyu-server/src/compat/fnos/auth.rs:215-225`）。
- 会话：`Cookie: music-token=<tok>`（也支持 `Authorization: Bearer`、`?token=`、`ty_token` 兜底），中继请求带 `Cookie: mode=relay`（`auth.rs:42-65, 128-155`）。
- 安全码（可选）：请求头 `x-access-code: base64(utf8(code))` + `x-access-source: app`（`auth.rs:157-207`）；Dart 侧校验接口为 `GET {base}/access_code_verify`（`access_code_service.dart:44-81`，204=无需，401=需要）。
- 听屿兼容层路由位于 `/music/api/v1/*`（`crates/tingyu-server/src/compat/fnos/mod.rs:59-227`），未实现 `/access_code_verify`（本次 grep 无命中；App 对该接口非预期状态码的注释按“暂不要求安全码”处理）。

---

## 3. 可行性结论

### 3.1 听屿服务端能做的部分
听屿现有兼容层已经覆盖 FN ID 流程的**后半段**：
- `/music/api/v1/user/password-login`、`music-token`、`mode=relay` Cookie、`x-access-code` 安全码头、探测所需的 `track/list` 等均能处理；
- `is_relay()` 只用于识别中继请求，不授予额外权限；
- 因此，只要请求真的被转发到听屿，官方 App 通过「FN Connect」与「NAS 直连」两种入口在协议层都能登录成功。

### 3.2 FN ID 本身为什么不能由听屿“接入”
| 问题 | 结论 |
|---|---|
| FN ID 是什么 | 飞牛 NAS 设备的 **FN Connect 唯一定位标识**，不是飞牛账号，也不是音乐账号 |
| 谁分配/注册 FN ID | 飞牛官方云服务（5ddd.com / fnos.net）与已开启 FN Connect 的 fnOS 设备 |
| 客户端如何解析 | 用内置 `authx` 调官方 `/api/v1/fn/con`，返回内网/公网/中继地址 |
| 中继域名/证书/DNS 归谁 | 飞牛官方中继（`*.5ddd.com` / `*.fnos.net`） |
| 听屿能否自行签发 FN ID / 接入官方中继 | **不能**。客户端硬编码官方域名与签名、校验 `.5ddd.com/.fnos.net` 证书；听屿是独立二进制，无官方设备身份与中继注册通道 |
| 能否做“本地账号映射/免密” | **不建议且技术上不成立**：FN ID 不随登录请求传给听屿，password-login 只带 username/sha256(password)/deviceId；`mode=relay` 只是客户端自行携带的 Cookie，可被任意伪造，服务端无法据此确认请求来自哪个 FN ID 或当局域网/中继 |

### 3.3 可行路径（按推荐顺序）

#### 方案 A：听屿跑在已开启 FN Connect 的飞牛 NAS 上，由 NAS 网关把中继 `/music` 路由到听屿
**唯一能真正沿用官方 FN ID 中继的方式，属于部署/反代配置，不需要改听屿 Rust 代码。**

前提与步骤：
1. NAS 已登录飞牛账号并开启 FN Connect，拿到 FN ID，确认 `https://<fnId>.5ddd.com/music/`（或 `.fnos.net/music/`）在浏览器可访问；
2. 让该路径反向代理到听屿监听端口（默认 `:52100`）。若听屿本身以 `/music` 子路径暴露，启动时设 `SY_BASE_PATH=/music`（`rust/crates/tingyu-core/src/infra/basepath.rs` 支持剥离前缀与重写根相对路径）；若反代已剥掉 `/music` 前缀，则无需设置；
3. 反代保留 Cookie（`music-token`、`mode=relay`）、查询串与 `Authorization`/`x-access-code` 头，不做跨 host 跳转，HTTPS 由 NAS/官方中继侧终止；
4. 若官方 App 走 Kotlin 客户端，会要求 `GET /music/` 返回含 `<title>飞牛音乐</title>` 的 HTML；如走 Dart 客户端，未登录探测要求 `/music/...` 返回业务 `code==0`（登录后探测 `/track/list`）；
5. App 登录页选 **FN Connect**，填 NAS 的 FN ID + 听屿本地「音乐账号 / 密码」即可。

需要注意的不确定性：fnOS 官方网关是否允许把 `/music` 指向非官方音乐容器/端口、是否只转发到固定的飞牛音乐服务，取决于该版本 NAS 的网关能力；若不能自定义，则方案 A 在中继层不可行，退回方案 B。听屿侧无需新增 FN 协议接口。

#### 方案 B（最稳妥）：不用 FN ID，改用「NAS 直连」+ 自有可达 HTTPS 地址
- 在听屿前挂 Nginx/Caddy 反代并配 HTTPS（听屿只监听明文 HTTP，外网必须反代），或使用内网 IP、Tailscale、Cloudflare Tunnel、自有 DDNS 域名；
- App 选「NAS 直连」，填 `https://<你的域名>/music/`（或对应 base path），再填听屿本地账号密码；
- 移动端如需 HTTP 内网地址，Kotlin 客户端需勾选「允许局域网 HTTP」（`ConnectionScreen.kt:149-199`）。

#### 方案 C：改开源 FnMusic 客户端支持可配置定位/中继服务（仅客户端侧，非听屿兼容层）
- 若希望有“自己的 FN ID 风格入口”，只能在开源 Kotlin 客户端里把 `FnConnectResolver` 的官方域名/域名白名单/签名接口改成可配置，并自行部署定位服务 + 中继（WireGuard/FRP/Tailscale 等）。官方飞牛音乐 App 不受此控制，听屿无法单方面实现。

---

## 4. 若采用方案 A 的最小验证方式

1. 在 NAS 本地先直连确认听屿可用：
   ```bash
   curl -s http://127.0.0.1:52100/music/api/v1/track/list \
     -H 'Cookie: music-token=<TOKEN>; mode=relay'
   ```
   应返回业务 `code: 0`。
2. 登录验证：
   ```bash
   PWD_HASH=$(printf '%s' '你的密码' | sha256sum | cut -d' ' -f1)
   curl -s -X POST http://127.0.0.1:52100/music/api/v1/user/password-login \
     -H 'Content-Type: application/json' \
     -d "{\"username\":\"你的账号\",\"password\":\"$PWD_HASH\",\"deviceId\":\"0123456789abcdef0123456789abcdef\"}"
   ```
   成功返回 `data.userToken`。
3. 通过官方中继验证同一路径：
   ```bash
   curl -s https://<FN_ID>.5ddd.com/music/api/v1/track/list \
     -H 'Cookie: music-token=<TOKEN>; mode=relay'
   ```
   若该 URL 返回听屿的 JSON 且 `code: 0`，则 App 的 FN Connect 入口即可使用。
4. App 端：选 FN Connect → 填 FN ID、音乐账号、密码 → 登录；若失败，切「NAS 直连」填自有 HTTPS 地址完成验证，以区分是 NAS 中继路由问题还是听屿接口问题。

---

## 5. 报告用源码索引

- `docs/reference/fnos-app/fn_connection_probe_service.dart`：定位接口 `/api/v1/fn/con`、authx 签名、探测顺序与中继 Cookie。
- `docs/reference/fnos-app/fn_models.dart`：`FnConnectionResponse` 字段与示例。
- `docs/reference/fnos-app/access_code_service.dart`：`/access_code_verify` 行为。
- `docs/reference/fnos-app/api_client.dart`、`auth_service.dart`、`account_store.dart`：密码登录、token Cookie、FNID 账号模型。
- `FnMusic-main/feature/session/.../ConnectionScreen.kt`：登录页 FN ID / 直连 UI 与提交字段。
- `FnMusic-main/core/network/.../FnConnectResolver.kt`、`Authx.kt`、`SessionCoordinator.kt`、`NetworkRuntime.kt`：Kotlin 定位、签名、会话建立与 Cookie 持久化。
- 听屿：`docs/fnos.md`、`rust/crates/tingyu-server/src/compat/fnos/auth.rs`、`.../fnos/mod.rs`、`rust/crates/tingyu-core/src/infra/basepath.rs`。
