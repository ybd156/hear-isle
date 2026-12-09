# lxhost — 洛雪音乐（LX Music）自定义源 JS 宿主 PoC

给「听屿」在线搜歌补上 **取链 / 歌词 / 封面** 的一环：把用户下载的 LX 自定义源 `.js`
放进一个受限的 `node:vm` 沙箱里跑起来，用 CLI 或常驻 HTTP 暴露给 Go 侧。

- 零 npm 依赖，单文件 `host.mjs`，Node 20+（开发环境 Node v24.21.0）。
- stdout **只输出一行 JSON**，脚本 `console` 与诊断日志全部走 stderr。
- 不修改 `tingyu\` 下任何 Go 文件。

## 文件

| 文件 | 作用 |
| --- | --- |
| `host.mjs` | 宿主：`lx` 运行时 + CLI + `--serve` HTTP 服务 |
| `sample.js` | 假源自测：`tx` 源，`musicUrl` / `lyric`，不依赖网络 |
| `sample-http.js` | 用 `lx.request` 真打公网（httpbin → 163 兜底），验证回调/超时/错误 |
| `README.md` | 本文件 |

## 快速开始

```bash
node host.mjs --script sample.js --list
node host.mjs --script sample.js --source tx --action musicUrl --quality 320k --info '{"name":"测试"}'
node host.mjs --script sample.js --source tx --action lyric   --info '{"name":"测试"}'
node host.mjs --script sample-http.js --action lyric --info '{}'
node host.mjs --serve --port 53110
```

## 协议实现范围

| LX API | 状态 | 说明 |
| --- | --- | --- |
| `lx.version` | ✅ | 固定 `'2.0.0'` |
| `lx.env` | ✅ | 固定 `'desktop'` |
| `lx.currentScriptInfo` | ✅ | 由文件头 `@name/@description/@version/@author/@homepage` 解析，另带 `rawScript`、`scriptPath` |
| `lx.EVENT_NAMES` | ✅ | `inited` / `request` / `updateAlert` |
| `lx.on(name, fn)` / `lx.off` | ✅ | 支持多 handler，`request` 只用第一个 |
| `lx.send(name, data)` | ✅ | `inited` 抓 `sources`/`openDevTools`；`updateAlert` 与自定义事件只记录 |
| `lx.request(url, options, cb)` | ✅ | `method/headers/body/form/formData/timeout`；`cb(err, { statusCode, headers, body, raw })`，`body` 为文本、`raw` 为 Buffer |
| `lx.utils.buffer.from/fromArrayBuffer/toArrayBuffer/concat/isBuffer` | ✅ | 直接包 `Buffer` |
| `lx.utils.crypto.md5 / randomBytes` | ✅ | `md5` 返回 hex 字符串 |
| `lx.utils.crypto.aesEncrypt/aesDecrypt` | ✅ | 任意 Node 支持的 mode（`aes-128-ecb`/`aes-128-cbc`/`aes-256-cbc`…），默认 PKCS#7；第 5 个可选参数传 `'none'` 关闭 padding |
| `lx.utils.crypto.rsaEncrypt` | ⚠️ | 只做 **PKCS#1 v1.5** 公钥加密，无 OAEP、无私钥解密 |
| `lx.utils.zlib.inflate/deflate` | ✅ | 返回 `Promise<Buffer>`（与 LX 一致）；`inflate` 依次尝试 zlib/raw/gzip；另有 `inflateSync/deflateSync` |
| `sources` 校验 | ✅ | key 只收 `kw/kg/tx/wy/mg/local`，`actions`/`qualitys` 按白名单过滤 |

脚本隔离：`vm.createContext(sandbox)` + `sandbox.globalThis = sandbox`，**不 eval 到主进程全局**；
顶层执行与每次 handler 调用都带 `vm` timeout（同步死循环会被打断）；
`unhandledRejection` / `uncaughtException` 只记日志，不打崩进程。

## CLI 契约

```
node host.mjs --script <绝对或相对路径> [--list]
              [--source kw|kg|tx|wy|mg|local] [--action musicUrl|lyric|pic]
              [--quality 128k|320k|flac|flac24bit] [--info '<json>'] [--info-file <json文件>]
              [--init-timeout 10000] [--request-timeout 30000]
```

`--info` 就是脚本里看到的 `info.musicInfo`。宿主按 LX 规范组装：

- `musicUrl` → `info = { type: <quality 或 info.type 或 null>, musicInfo }`
- `lyric` / `pic` → `info = { musicInfo }`
- 事件 payload → `{ source, action, info }`

**stdout 输出形状**

```jsonc
// --list
{"ok":true,"stage":"list","host":"0.1.0","lxVersion":"2.0.0","script":"...","meta":{...},"openDevTools":false,
 "sources":{"tx":{"name":"测试源","actions":["musicUrl","lyric"],"qualitys":["128k","320k"]}}}

// 调用成功
{"ok":true,"stage":"request","source":"tx","action":"musicUrl","quality":"320k","result":"https://example.com/test.mp3"}
{"ok":true,"stage":"request","source":"tx","action":"lyric","quality":null,"result":{"lyric":"...","tlyric":"...","lxlyric":"..."}}

// 失败（Go 侧只需判 ok + stage + error）
{"ok":false,"stage":"init","error":"脚本 10000ms 内未发送 inited 事件"}
{"ok":false,"stage":"request","error":"源 tx 未声明 action=pic（已声明: musicUrl, lyric）"}
{"ok":false,"stage":"args","error":"--info 不是合法 JSON: ..."}
```

**退出码**：`0` 成功；`1` 加载/初始化/请求失败；`2` 参数错误（含 `--info` 非法 JSON）。
失败时 stdout 仍只有那一行 JSON，stderr 有细节。

`result` 里的 Buffer 会被转成 `{"__type":"Buffer","encoding":"base64","base64":"...","length":N}`。

## `--serve` 契约

```
node host.mjs --serve [--port 53110] [--host 127.0.0.1] [--init-timeout 10000] [--request-timeout 30000]
```

启动成功后在 stdout 打一行：`{"ok":true,"stage":"serve","listen":"http://127.0.0.1:53110","pid":1234}`。

| 路由 | 说明 |
| --- | --- |
| `POST /invoke` | body `{"script":"<绝对路径>","source":"tx","action":"musicUrl","quality":"320k","info":{...},"timeout":30000}` |
| `GET /list?script=<urlencoded 路径>` | 返回该脚本的 `sources`/`meta`（路径必须 URL 编码，中文路径尤其） |
| `GET /health` | `{"ok":true,"cached":["<已加载脚本路径>", ...]}` |

- 同一 `script` 路径只初始化一次，缓存键是 `绝对路径 + mtime + size`（脚本被改写会自动重载）。
- 同一实例的调用**串行**（脚本内部可能有共享状态），不同实例并行。
- 错误也是 HTTP 200 + `{"ok":false,...}`（`args` 类错误返回 400），Go 侧统一按 `ok` 判。

## Go 侧怎么接

### 方案 A（推荐）：`--serve` 常驻

```go
type invokeReq struct {
    Script  string          `json:"script"`
    Source  string          `json:"source"`
    Action  string          `json:"action"`
    Quality string          `json:"quality,omitempty"`
    Info    json.RawMessage `json:"info"`
    Timeout int             `json:"timeout,omitempty"`
}
type invokeResp struct {
    Ok     bool            `json:"ok"`
    Stage  string          `json:"stage"`
    Error  string          `json:"error"`
    Result json.RawMessage `json:"result"`
}
```

1. 进程启动时 `exec.Command("node", hostMjs, "--serve", "--port", "53110")`，
   `cmd.SysProcAttr = &syscall.SysProcAttr{HideWindow: true}`（Windows 别弹黑框），
   读 stdout 第一行拿到 `listen` 即就绪；进程退出时 `cmd.Process.Kill()`。
2. 每次取链 `http.Post("http://127.0.0.1:53110/invoke", "application/json", body)`。
3. 首次调用会付一次初始化成本（几十 ms），之后本机实测 **~8ms/次**（含 HTTP 往返）。

### 方案 B：每次子进程

```go
args := []string{hostMjs, "--script", scriptPath, "--source", "tx",
    "--action", "musicUrl", "--quality", "320k", "--info-file", infoFile}
cmd := exec.Command("node", args...)
cmd.SysProcAttr = &syscall.SysProcAttr{HideWindow: true}
out, err := cmd.Output()   // stdout=结果, stderr=日志
```

- `--info-file` 比 `--info` 稳：Windows 下 cmd/PowerShell 5.1 会吃掉 JSON 里的双引号，
  Go 的 `exec.Command` 本身不经过 shell 所以两种都行，但文件方式对拍错最省心。
- 成本：每次 **80–140ms**（Node 启动 + vm 初始化），适合低频/调试。

**结论：生产用 `--serve`，`--script` 子进程留给「验证某个用户脚本能不能跑」这种一次性动作。**

## 已知不支持 / 与真实 LX 的差异

1. **无代理**：Node `fetch` 不读 `HTTP_PROXY/HTTPS_PROXY`，也没有 `--proxy`。源站在墙外时直连会失败
   （错误会明确报 DNS/超时/拒绝连接，不是宿主 bug）。要支持需自己实现 CONNECT 隧道。
2. **`lx.utils.crypto.rsaEncrypt` 只做 PKCS#1 v1.5**；无 `rsaDecrypt`、无 OAEP、无私钥操作。
   真实源里常见的「AES 解响应 + RSA 加密密钥」链路，前半段能跑，后半段需补。
3. **无 `lx.utils.crypto` 的 hmac/sha1/sha256 等**（脚本可自己用 `Buffer`/`lx.utils.crypto.md5` 兜）。
4. **`lx.request` 不支持**：cookie 持久化、自定义 TLS/证书、`redirect: manual` 之外的策略、
   响应二进制以外的响应类型（`resp.raw` 已给 Buffer，够用）。也没有桌面端的请求代理设置。
5. **`lx.env` 恒为 `desktop`**，没有 mobile 分支。
6. **事件方向不全**：宿主只会向脚本发 `request`；`inited` 是脚本发给宿主。
   LX 主程序里脚本可收的其它事件（如 `updateAlert` 回执）没有实现，`lx.send` 收到未知事件只记日志。
7. **没有 UI 侧能力**：`openDevTools` 只是记录，不会真开 DevTools。
8. **搜索不在范围内**（LX 自定义源本身就不含搜索，搜索仍由听屿自己的接口做）。
9. **脚本可信度**：沙箱能挡住全局污染和同步死循环，但挡不住 `while(true)` 落在 `setTimeout` 里、
   或者脚本发大量网络请求。`--serve` 模式下建议只接用户主动导入的源，并给 `/invoke` 带 `timeout`。
10. `lx.utils.zlib.inflate` 返回 Promise（与 LX 一致）；如果某个老脚本按同步 Buffer 用，会拿到 Promise。

## 验收记录（本机实测，Node v24.21.0 / Windows）

```
$ node host.mjs --script sample.js --list
{"ok":true,"stage":"list","host":"0.1.0","lxVersion":"2.0.0","script":"D:\\Documents\\飞牛音乐\\tingyu\\lxhost\\sample.js","meta":{"name":"听屿测试源","description":"lxhost 宿主自测用的假源，不依赖网络，只验证协议往返","version":"1.0.0","author":"lxhost-poc","homepage":"https://example.com/tingyu"},"openDevTools":false,"sources":{"tx":{"name":"测试源","actions":["musicUrl","lyric"],"qualitys":["128k","320k"]}}}
exit=0

$ node host.mjs --script sample.js --source tx --action musicUrl --quality 320k --info '{"name":"测试","singer":"测试"}'
{"ok":true,"stage":"request","source":"tx","action":"musicUrl","quality":"320k","result":"https://example.com/test.mp3"}
exit=0

$ node host.mjs --script sample.js --source tx --action lyric --info '{"name":"测试"}'
{"ok":true,"stage":"request","source":"tx","action":"lyric","quality":null,"result":{"lyric":"[00:00.000]测试源 - 测试歌曲\n[00:01.000]这是一段用于验证宿主协议的歌词\n[00:04.500]第二行歌词\n[00:08.000]结束","tlyric":"[00:00.000]Test Source - Test Song","lxlyric":"[00:01.000]<0,300>这<300,300>是<600,300>一<900,300>段<1200,400>歌<1600,400>词"}}
exit=0

$ node host.mjs --script sample-http.js --action lyric --info '{}'
{"ok":true,"stage":"request","source":"kw","action":"lyric","quality":null,"result":{"lyric":"[00:00.000]lx.request ok: httpbin HTTP 200 381B\n[00:02.000]{ \"args\": { \"from\": \"lxhost\" }, \"headers\": { \"Accept\": \"*/*\", \"Accept-Encoding\": \"br, gzip, deflate\", \"Accept-Language\":\n[00:04.000]网络链路测试结束","_debug":{"target":"httpbin","url":"https://httpbin.org/get?from=lxhost","attempts":[{"target":"httpbin","url":"https://httpbin.org/get?from=lxhost","ok":true,"status":200,"bytes":381,"elapsed":1393}],"snippet":"{ \"args\": { \"from\": \"lxhost\" }, \"headers\": { \"Accept\": \"*/*\", \"Accept-Encoding\": \"br, gzip, deflate\", \"Accept-Language\":"}}}
exit=0
（本机直连 httpbin 成功，未走 HTTP_PROXY；说明 Node fetch 确实忽略了代理环境变量）

$ curl.exe -s -X POST http://127.0.0.1:53110/invoke -H "Content-Type: application/json" --data-binary @body.json
{"ok":true,"stage":"request","source":"tx","action":"musicUrl","quality":"320k","result":"https://example.com/test.mp3"}

$ curl.exe -s http://127.0.0.1:53110/health
{"ok":true,"stage":"health","host":"0.1.0","lxVersion":"2.0.0","cached":["D:\\Documents\\飞牛音乐\\tingyu\\lxhost\\sample.js","D:\\Documents\\飞牛音乐\\tingyu\\lxhost\\sample-http.js"]}
```

失败路径也验过：语法错误 / 顶层抛错 / 不发 `inited`（超时）/ handler 抛错 / `lx.request` 超时 /
handler 同步死循环，全部返回 `{"ok":false,"stage":...}` 且退出码非 0，进程不崩。

## 备注

- Windows 下用 PowerShell 5.1 传 `--info` 时双引号会被吞（`'{"a":1}'` 传到子进程变成 `{a:1}`），
  这是 shell 的问题；用 `--info-file` 或 PowerShell 7.3+ 的 `$PSNativeCommandArgumentPassing`。
- 端口冲突时换 `--port`；`--serve` 下 Ctrl+C 会优雅关闭。
