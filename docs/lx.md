# 听屿 LX 宿主协议（lxhost）

> **这份文档管什么**：LX（洛雪）源脚本与宿主之间的契约——脚本里能用的 `lx.*`、宿主的 CLI 与
> `--serve` HTTP 接口、数据形状、两套后端（node / 进程内嵌）的差异，以及 Rust 宿主侧的调度约束。
>
> **来源与维护**：由 Go 时代的 `tingyu/lxhost/README.md`（12,330 B，2026-12-14 归档）迁移并**校订到 Rust 现状**。
> **以 `rust/crates/tingyu-core/src/online/lx/` 的实现为唯一真源**；本文与代码不符时改本文，不要改代码去迁就文档。
> 文中 `host_api.rs:475` 这类行号都指 Rust 侧文件（`rust/crates/tingyu-core/src/online/lx/*.rs`）。

---

## 0. 三个角色

| 角色 | 是什么 | 谁在用 |
|---|---|---|
| **脚本（LX source）** | 一段 JS，声明 `sources`、监听 `lx.EVENT_NAMES.request`、返回直链/歌词/封面 | 用户从脚本仓库导入（`.js` 正文存进脚本库） |
| **宿主（lxhost）** | 执行脚本的运行时。当前唯一实现是 `assets/lxhost/host.mjs`（单文件、零 npm 依赖） | node 后端 spawn 它；进程内嵌后端复用**同一套 prelude 语义** |
| **Rust 宿主侧** | `LxEngine`：脚本库、后端选择、超时/预算、取链调度、直链记忆、降级记录 | `tingyu-server` 的 `/api/online/*`、`/api/lx/*` |

关键约束：**脚本看到的 `lx.*` 必须与"后端是谁"无关**。做不到的部分（见 §6）宁可抛错，
也不要静默返回空值——后者会让脚本作者以为自己的代码写错了。自动降级只对**引擎自己标记过**的能力缺口生效（§3），
普通脚本异常不会被当成"后端不行"。

---

## 1. 文件与入口

同一份 `host.mjs`（39,464 B）在仓库里曾有**三份逐字节相同**的副本，SHA256 前缀 `5F14E3815BCFD15F`：

| 路径 | 角色 | 现状 |
|---|---|---|
| `rust/crates/tingyu-core/assets/lxhost/host.mjs` | **编译期内嵌**（`host_script.rs:35` 的 `include_str!`），运行期真正执行的就是这份 | 活文件，唯一需要维护的一份 |
| `tingyu/lxhost/host.mjs` | Go 时代副本 | 随 Go 树归档，不再更新 |
| `deploy-tingyu/lxhost/host.mjs` | Go 时代镜像构建上下文里的副本（已随 Go 树归档，仅存档） | 同上 |

**运行期怎么找到它**（`host_script.rs:104` `resolve_host_script`，四级顺序）：

1. 显式配置（`TINGYU_LX_HOST` / `LxConfig::host_script`）——存在就用，不存在记一条警告继续往下找；
2. `<data_dir>/lxhost/host.mjs`——数据目录里的副本，**持久、用户可改**；
3. `<exe 同级>/lxhost/host.mjs`——老部署布局（脚本和二进制放一起）；
4. **内嵌**：把 `include_str!` 的正文写到 `<data_dir>/lxhost/host.mjs`。

为什么不再用「相对 CWD 的 `lxhost/host.mjs`」——见 `host_script.rs:5-11`：从 `rust/` 起服务时
CWD 里根本没有这个目录，node 后端必然 `spawn` 失败。现在第 2 级优先「数据目录」也是为了容器：
镜像里的目录可能只读，而数据目录一定可写。

> 进程内嵌后端**不需要**宿主文件（它自带 prelude）；但它需要能看到 `<data>/lxhost/host.mjs`
> 里用户手改过的补丁吗？——不需要，内嵌后端的 prelude 是编译进二进制的。这一点在切换后端时会产生
> 「同一个脚本行为不同」的错觉，属已知差异（§10）。

---

## 2. 运行时要求

| 后端 | 要求 | 拿不到时的表现 |
|---|---|---|
| `node` | Node **20+**（Go 时代实测 v24.21.0；Rust 侧**不校验版本号**，只校验能跑） | 启动时逐个探测 `TINGYU_NODE` → PATH 的 `node` → `nodejs`，各跑一次 `--version` 挑能用的；全失败则取链报 `没有可用的 LX 后端（node 未启动）`（`host.rs:78`） |
| `embedded` | 编译时开了 cargo feature `lx-rquickjs` | `check_backend_available` 直接报「缺少 `lx-rquickjs` feature……请设 `TINGYU_LX_BACKEND=node`」，**不静默降级**（`mod.rs:204`） |

`auto` 是默认值：先试内嵌，装载失败或脚本用到内嵌不支持的能力才降级到 node（§3）。

> 社区新版聚合脚本（多接口并发 `lx.request` + `Promise`）在内嵌引擎里常见
> `Error blocking on a promise resulted in a dead lock` / 超时；同一脚本切
> `TINGYU_LX_BACKEND=node` 可正常返回。部署时（尤其 Docker 镜像自带 node）建议显式设 `node`。
> 另外脚本返回的第三方直链会被直链白名单拒（「域名 X 不在直链白名单」），自建实例可设
> `SY_ONLINE_DIRECT_ANY=1` 或 `SY_ONLINE_DIRECT_HOSTS=host1,host2` 放行（官方 `music.163.com` 已内置）。

---

## 3. 选后端

环境变量 `TINGYU_LX_BACKEND`（`mod.rs:78` `LxBackend::parse`，大小写与 `-`/`_` 不敏感）：

| 取值 | 含义 |
|---|---|
| `embedded`（别名 `inline` / `inproc` / `rquickjs` / `qjs` / `quickjs`） | 只用进程内嵌；不可用就报错，**不降级** |
| `node`（别名 `process` / `host`） | 只用 node 子进程 |
| `auto`（默认；无法识别的值也回落到这里） | 先内嵌；**装载失败**（`mod.rs:350-354`）直接降级 node。运行期的能力缺口只有带 `engine-unsupported:` 标记才算（`host.rs:107-119` 的 `is_unsupported`），普通脚本错**不**降级 |

其它相关环境变量（`LxConfig::from_env`，`mod.rs:150`）：

| 变量 | 默认 | 作用 |
|---|---|---|
| `TINGYU_NODE` | `node` | node 可执行文件（可以是绝对路径） |
| `TINGYU_LX_HOST` | `lxhost/host.mjs` | 宿主脚本路径（§1 第 1 级） |
| `TINGYU_LX_PORT` | `0` | `--serve` 端口；**0 = 让宿主自己挑空闲端口** |

**降级只记一次**：`note_degrade`（`mod.rs:309`）写一条 `warn!` 并存入 `degrade` 槽，
`backend_note()` 读给前端看——避免每个请求刷一行日志把日志刷爆。
注意"只记一次"说的是**记录**，不是路由：`backend()`（`mod.rs:275-283`）只按「内嵌是否存在 + 配置值」判断，
不看降级槽，所以后续请求**仍然先试内嵌**、失败后再落 node（多付一次失败的代价，但不会误切后端）。

装配期纪律：服务端用的是 `LxConfig::default()`（`port=0`、`backend=Auto`、`attempt_timeout=8s`、
`link_budget=12s`、`wave=32`、`cheap_top=4`、`min_kbps=64`），构造点不读环境变量；
为了让「同一份二进制切后端」可用，`LxEngine::new` 里会**再叠一次** `TINGYU_LX_BACKEND`（`mod.rs:195-197`）。

---

## 4. CLI 契约（人工排查用）

Rust 宿主侧**不走** CLI 模式，只用 `--serve`（列表与取链都走 HTTP）。CLI 留着是给人工验证脚本：

```bash
node host.mjs --script ./some.js --list
node host.mjs --script ./some.js --source kw --action musicUrl --quality 128k
node host.mjs --script ./some.js --source kw --action lyric --info-file info.json
```

| 参数 | 语义 | 默认 |
|---|---|---|
| `--script <path>` | 脚本文件路径 | 必填（`--serve` 模式下由请求携带） |
| `--list` | 只做初始化并打印 `sources` 声明，不处理请求 | — |
| `--source <kw\|kg\|tx\|wy\|mg>` | 音乐源 key | `kw` |
| `--action <musicUrl\|lyric\|pic>` | **只有这三个**（没有 `musicSearch`，搜索是 `/api/online/search` 那条独立链路） | `musicUrl` |
| `--quality <128k\|320k\|flac\|flac24bit>` | 音质 | `128k` |
| `--info <json>` / `--info-file <path>` | 传给脚本的 `info`（单曲的 `musicInfo`） | `{}` |
| `--init-timeout <ms>` | 脚本初始化超时 | `10000` |
| `--request-timeout <ms>` | 单次 `--action` 超时 | `30000` |

**stdout 只输出一行 JSON**（任何日志、`console.log` 都走 stderr），三种形状逐字如下：

```json
// --list
{"ok":true,"stage":"list","script":"<路径>","meta":{…},"sources":{"kw":{"name":"…","actions":["musicUrl"],"qualitys":["128k"]}}}
// --action 成功
{"ok":true,"stage":"request","source":"kw","action":"musicUrl","quality":"128k","result":…}
// --action 失败（脚本抛错 / 超时 / 源不支持）
{"ok":false,"stage":"request","source":"kw","action":"musicUrl","error":"<原文>"}
```

`meta` 就是脚本 `version.json` 里 `meta` 的过滤结果（`host.mjs:601-613`），少了它不影响取链，但排查「这个名字是谁报的」时要看它。

`result` 的形状跟着 action 走：

| action | 脚本返回 | 传给脚本的 info | 宿主回报的 result |
|---|---|---|---|
| `musicUrl` | 直链字符串（或 `{url}`） | `{type:<quality>, musicInfo:<info>}` | 直链字符串 |
| `lyric` | `string` 或 `{lyric, tlyric?, lxlyric?}` | `{musicInfo:<info>}` | 同左 |
| `pic` | 图片 URL 字符串 | `{musicInfo:<info>}` | 同左 |

音质不在脚本 `sources[<key>].qualitys` 里时**不报错**：宿主只在日志里警告一句
`[<key>] 警告: 源 <key> 未声明音质 <quality>，仍按 <quality> 传递`（`host.mjs:644-645`），
然后把 `type` 原样传给脚本——脚本自己决定要不要换音质。**所以"声明里没这档"不等于"取不到"。**

退出码（`host.mjs:1022-1032` + `runCli`）：`0` 成功（含 `--help`/`--version`）；`1` 运行期失败
（脚本抛错/超时/源不支持）；`2` 参数错误——缺 `--script`、`--action` 非法、`--info-file` 读不出、
`--info`/`--info-file` 不是合法 JSON；这四种都会往 stdout 打 `{"ok":false,"stage":"args",…}`
（`host.mjs:727/757/769/779`）。

---

## 5. `--serve` HTTP 契约（Rust 真正走的路径）

启动：

```bash
node host.mjs <script? 可省> --serve --port <port> --host 127.0.0.1
```

* Rust 传 `LxConfig::port`，**默认 0**（`mod.rs:136`）——宿主 `listen(0)` 由内核挑端口，再从 stdout 的
  ready 行读回真实端口。这样 53110 被占用**不再是启动失败**（`node.rs:6` 的注释就是讲这件事）。
* `DEFAULT_PORT = 53110`（`node.rs:29`）只是「`--port 0` 拿不到端口时的兜底常量」。
* ready 行（stdout 第一行，`node.rs:184` 解析）：`{"ok":true,"stage":"serve","listen":"http://127.0.0.1:PORT","pid":N}`；
  Rust 侧就绪超时 **12s**（`READY_TIMEOUT`）。

端点：

| 方法 | 路径 | 请求 | 响应 |
|---|---|---|---|
| `POST` | `/invoke` | `{script?: "<abspath>", code?: "<base64 源码>", name?, source, action, quality, info, timeout}` | 同 §4 的 `--action` 结果（`ok/stage/source/action/quality/result/error`） |
| `GET` | `/list?script=<abspath>` 或 `?code=<base64>[&name=]` | — | 同 §4 的 `--list` 结果 |
| `GET` | `/health` | — | `{ok:true, host:"<HOST_VERSION>", lxVersion:"2.0.0", node:"v…", cached:[…]}` |

四条必须记住的语义：

1. **`code` 必须是 base64**（标准 base64，`Buffer.from(code,'base64')` 后当源码）。传明文会编译报错
   ——`node.rs:305` 的注释专门写了这条。
2. **Rust 传源码而不是路径**：`/invoke` 与 `/list` 都带 `code`，宿主不读用户的脚本目录。
   这样宿主进程**完全不需要文件系统权限**（容器、NTFS ACL、只读挂载都省事），也让"脚本库在数据库里"
   这件事成立。`script` 路径参数仍然支持（人工调试、`--script` CLI）。
3. **缓存键**：绝对路径 + `mtime` + `size`；用 `code` 时键是 `src:<sha256(源码)>`。同一实例内编译结果复用。
4. **同实例串行**：宿主里所有 `/invoke` 排一个队列（VM 单线程），并发靠 Rust 侧的多波次调度（§9）。
   所以单次调用慢不会互相污染，但会排队——这是 `wave=32` 与 `attempt_timeout=8s` 要一起看的原因。

错误码：业务失败（脚本抛错、超时、`source` 未在脚本里声明、`action` 未声明或没注册 `request` 处理器）
**仍然是 HTTP 200 + `ok:false`**（`host.mjs:956-960`，异常由 `invoke()` 带 `stage:'request'` 抛出，`:629-641`）；
**音质不在声明里不算失败**（只 warn，见 §4）。只有调用方错误才不是 200——`400`（body 不是 JSON、
`script`/`code` 都缺、`action` 不在 `ACTIONS`、`/invoke` 缺 `query` 参数，`host.mjs:900/923/929/933`）
与 `404`（未知路由）。Rust 侧把宿主 4xx 记 `ErrKind::Http4xx`（`error.rs:77`）、429 记 `Http5xx`，
这两种**都不重试**（`error.rs:59`），也不计入脚本失败统计（§9）。

---

## 6. 脚本里能用的 `lx.*`（node 与内嵌的差异表）

| API | node（`host.mjs`） | 进程内嵌（`host_api.rs` 的 prelude） | 备注 |
|---|---|---|---|
| `lx.version` | `"2.0.0"` | 同 | LX 生态版本，脚本用它判兼容 |
| `lx.env` | `"desktop"` | 同 | **恒为 desktop**，没有浏览器/移动端分支 |
| `lx.currentScriptInfo` | `{name,description,version,author,homepage}` | 同 | 从脚本头部注释块解析 |
| `lx.EVENT_NAMES` | `{inited, request, updateAlert}`（**3 个**） | 多一个 **`download`**（4 个，`host_api.rs:29`） | 内嵌多出来的那个不影响旧脚本；**写脚本时不要依赖它** |
| `lx.on(evt, fn)` / `lx.off(evt, fn?)` | 有 | 有 | 同一事件多个监听，按注册顺序调用 |
| `lx.send(evt, data)` | 有 | 有 | 只允许 `inited`/`request`/`updateAlert` 方向 |
| `lx.request(url, opts?, cb?)` | fetch 实现，回调 `(err, resp, body)` + 返回 Promise | **同一形态**（原生回调驱动，`host_api.rs:475-507`） | `resp = {statusCode, headers, body}`，`body` 是字符串；**不自动解析 JSON**，要自己 `JSON.parse` |
| `lx.utils.buffer.from` | 有 | 有 | — |
| `lx.utils.buffer.bufToString` | 有 | 有 | 内嵌比 node 多这一个便捷方法 |
| `lx.utils.buffer.concat` | 有 | 有 | — |
| `lx.utils.buffer.isBuffer` | 有 | 有 | — |
| `lx.utils.buffer.fromArrayBuffer` | 有 | **无** | 需要时用 `from(new Uint8Array(ab))` 兜 |
| `lx.utils.buffer.toArrayBuffer` | 有 | **无** | 同上，反向自己转 |
| `lx.utils.crypto.md5` | 有 | 有 | 返回 hex 字符串 |
| `lx.utils.crypto.randomBytes(n)` | 有 | 有 | 返回 Buffer |
| `lx.utils.crypto.aesEncrypt` | 有 | **抛错**（`host_api.rs:530`） | 消息是「embedded 后端暂不支持 lx.utils.crypto.aesEncrypt（将降级到 node 后端）」——但**消息里没有降级标记**，`auto` 下实际不会自动降级（见 D12） |
| `lx.utils.crypto.aesDecrypt` | 有 | **不存在** | 同上（直接 `undefined`，脚本调用会 TypeError——这也是"降级"信号） |
| `lx.utils.crypto.rsaEncrypt` | 有（只支持 PKCS#1 v1.5） | **抛 `unsupported`** | 不支持 OAEP |
| `lx.utils.zlib.inflate` / `deflate` | 有（返回 Promise，另有 `*Sync`） | **没有 `zlib`**（全目录 0 命中） | 用到的脚本一律降级 node |
| `lx.utils.str2b64` | — | 有（内嵌额外提供） | Go 时代补的便捷方法，保持兼容 |

**"不支持"怎么表达**：约定是引擎侧抛带 `engine-unsupported:` 前缀的错（或含 `unsupported feature` /
`not implemented` / `该特性不支持` / `不支持的特性`），`LxEngine` 的 `is_unsupported`（`host.rs:107-119`）
据此记一次降级并让本次请求改走 node。反过来，脚本自己抛的 `source not supported` / `源不支持` 被**显式排除**在降级判据之外
（t57 用真脚本踩到过这个坑）。

> **现状缺口（D12）**：内嵌 prelude 的 `unsupported()`（`host_api.rs:304-307`）抛的是
> 「embedded 后端暂不支持 …（将降级到 node 后端）」，文里没有 `engine-unsupported:`，也不匹配上面任何一个短语
> → **`auto` 下用到 `aesEncrypt`/`rsaEncrypt` 的脚本会直接失败，不会自动降级**。
> 修法二选一（都只需一行）：① 把 prelude 的消息改成 `engine-unsupported: lx.utils.crypto.<name>`；
> ② 在 `is_unsupported` 里加 `"embedded 后端暂不支持"` 这一条。修前请把本节当生产事实看。

---

## 7. 脚本可见的全局与沙箱

| | node | 内嵌 |
|---|---|---|
| 隔离 | `vm.createContext` + **无原型对象**做 global（`host.mjs:530-549`，否则 `globalThis.constructor` 一步就能摸到宿主 `Function`）；关掉 `eval`/`new Function`（`codeGeneration:{strings:false,wasm:false}`）；再给宿主函数套一层 `harden` 掐断 `fn.constructor("return process")()` | rquickjs 独立 `Context`，只注入白名单全局（`host_api.rs:365-401`） |
| 可用全局 | `console`、`setTimeout/clearTimeout/setInterval/clearInterval/setImmediate/queueMicrotask`、`URL`/`URLSearchParams`、`TextEncoder`/`TextDecoder`、`atob`/`btoa`、`performance`、`Buffer`、`lx`；**不暴露** `process`/`require`/`fs` | 同一份白名单（`Buffer` 由 prelude 实现，`atob`/`TextEncoder`/`performance` 由 prelude 补齐，见 `host_api.rs:365-401`） |
| 初始化超时 | `--init-timeout`（默认 10s） | `INIT_TIMEOUT` 同口径 |
| 单次请求超时 | `--request-timeout`（默认 30s） | 由 Rust 侧 `attempt_timeout` 兜（8s） |
| 死循环 | `runInContext({timeout})` 能打断同步死循环（`host.mjs:570`） | 靠宿主泵的时间片/轮次上限兜底；做法与验证见 `embedded_probe.rs:20 MAX_PUMP_ROUNDS` |
| `setTimeout` 死循环 | **挡不住**（已知差异） | 同样挡不住；只能靠请求超时 |

两者都不给脚本网络以外的能力：`lx.request` 是唯一的出网通道，走宿主自己的 HTTP 客户端/代理配置。
内嵌后端的 `lx.request` 由 Rust 侧实现（原生 `__tingyu_native.request`，`host_api.rs:9`），复用同一套 UA 与代理设置。

> **进程层兜底已退化（D11）**：Go 时代用 `node --permission` 拉起宿主——脚本即便逃出 `vm` 也读不了文件、
> 起不了子进程（`host.mjs:550-551` 的注释就是这么写的）。当前 Rust 的 `node.rs:154-159` 只传
> `--serve --port … --host 127.0.0.1`，**没有 `--permission`**，所以边界只剩「vm 硬化 + 不暴露 process」这一层。
> 对内网自用可接受；要对外多租户部署必须补回来（见 §10 D11）。

---

## 8. 数据形状（逐字，别猜）

`sources` 声明（初始化时 `lx.send(lx.EVENT_NAMES.inited, {sources})` 的内容）：

```js
{
  kw: {
    name: '示例源',
    actions: ['musicUrl', 'lyric'],   // 只允许 musicUrl / lyric / pic
    qualitys: ['128k', '320k'],       // 注意拼写是 qualitys（生态约定），不是 qualities
  },
}
```

* 源 key 白名单：`kw` `kg` `tx` `wy` `mg`（`host.mjs:33` 还接受 `local`；Rust 的 `types.rs:11`
  **只认 5 个，`local` 会被丢弃**——本仓库的本地文件不走 LX）。
* 音质白名单：`128k` `320k` `flac` `flac24bit`（两边一致，`types.rs:14`）。
* Buffer 跨进程序列化（node 侧）：

```json
{"__type":"Buffer","encoding":"base64","base64":"…","length":123}
```

---

## 9. Rust 宿主侧的调度契约（不属于 LX 协议，但决定脚本体感）

`resolve.rs` 是 Rust 新增的取链调度器，一个源上可能启用十几个脚本：

| 参数 | 值 | 含义 |
|---|---|---|
| `attempt_timeout` | 8s | 单脚本单次上限（且不超过预算剩余的一半） |
| `link_budget` | 12s | 一次取链的总预算，用完就停，**绝不无限重试** |
| `wave` | 32 | 一波并发几个脚本 |
| `cheap_top` | 4 | 廉价模式只试前 4 个（播放器要快） |
| `min_kbps` | 64.0 | 直链探测的最低码率门槛 |

* **波浪**：一波并发 `wave` 个，取「序号最小且成功」的那个——结果确定（不会因为谁先回而变），
  又不被最慢的脚本拖住。
* **超时不计失败统计**：网络慢不该让脚本背锅，否则一次抖动就能把好脚本压到队尾（`resolve.rs` 头部注释）。
* **记忆（memo）**：同曲直链缓存（`memo_get`/`memo_put`/`memo_forget`），命中直接返回；
  失效/过期由调用方 clear。
* **单飞（Flight）**：同源同曲的并发取链只打一次外部接口，其余等结果。
* **降级**：内嵌报能力缺口（带 `engine-unsupported:` 标记）→ 记一次 warn → **本次请求立刻重试 node**；
  后续请求仍会先试内嵌（`backend()` 不读降级槽），所以带缺口的脚本每次都要多一次失败开销。

---

## 10. 已知差异与不做的事

| # | 差异 | 影响 | 处理 |
|---|---|---|---|
| D1 | 内嵌无 `zlib`、无 `aesDecrypt`、`aesEncrypt`/`rsaEncrypt` 抛错、buffer 少 `fromArrayBuffer`/`toArrayBuffer` | 用到这些的脚本在 `auto`/`embedded` 下都会**直接失败**（原因见 D12） | 要跑这类脚本，显式设 `TINGYU_LX_BACKEND=node` |
| D2 | `lx.EVENT_NAMES` 内嵌 4 个（多 `download`），node 3 个 | 无（多出来不会有害） | 写脚本时按 3 个写 |
| D3 | `local` 源 key：host.mjs 接受，Rust `types.rs` 丢弃 | 声明了 `local` 的脚本会少一个源 | 本仓库不用 `local`；本地曲库走扫描而不是 LX |
| D4 | 版本号三个口径：`host.mjs` 的 `HOST_VERSION='0.1.0'`（宿主自身）、`LX_VERSION='2.0.0'`（LX 生态）、Rust `types.rs:17` 的 `HOST_VERSION="2.0.0"` | 容易误读 | 脚本里判断兼容性请用 `lx.version`（=LX_VERSION），不要用宿主版本 |
| D5 | Rust 不走 CLI 模式 | 无 | CLI 只用于人工排查（§4） |
| D6 | 无代理池/无 `hmac`/`sha1`/`sha256`、`rsaEncrypt` 只有 PKCS#1 v1.5、`lx.env` 恒 `desktop` | 个别脚本需要自己做实现 | 明确不做（保持宿主小）；需要时在脚本里纯 JS 实现 |
| D7 | `openDevTools` 只记录不执行 | 无 | — |
| D8 | 搜索不在 LX 协议内（没有 `musicSearch`） | `--action` 只有三值 | 搜索走 `/api/online/search`（`tingyu-sources` 内嵌源） |
| D9 | 沙箱挡不住 `setTimeout` 死循环 | 极端脚本可能卡住一次请求 | 靠 `attempt_timeout`/`request-timeout` 兜 |
| D10 | 内嵌 prelude 与 `host.mjs` 是两份代码 | 可能漂移 | 改任一侧都要跑 `cargo test -p tingyu-core --features lx-rquickjs`，并同步 §6 表 |
| D11 | node 后端**没有**用 `node --permission` 拉起宿主（Go 时代有），脚本逃出 `vm` 后仍可能触及文件系统/子进程 | 单机自用无碍；多租户/不可信脚本场景是真实风险 | 要收紧：给 `node.rs` 的 spawn 加 `--permission` + `--allow-fs-read=<脚本目录>`（Node 20 需配 `--experimental-permission`），并在 §12 补一条检查 |
| D12 | **降级判据与内嵌报错文案不一致**：prelude 抛「embedded 后端暂不支持 …（将降级到 node 后端）」，但 `is_unsupported` 只认 `engine-unsupported:`/`unsupported feature`/`not implemented`/`该特性不支持`/`不支持的特性` → 能力缺口**不会**自动降级（`host_api.rs:304-307` vs `host.rs:107-119`） | `auto` 模式下用到 crypto/zlib 的脚本直接失败；注释与文档都写了"会降级"，实际不会——排查时会误判成脚本问题 | 二选一改一行：prelude 消息加 `engine-unsupported:` 前缀，或 `is_unsupported` 增加匹配；改完更新本节与 §6 备注 |

---

## 11. 自测样例

| 文件 | 用途 |
|---|---|
| `docs/samples/lx/sample.js` | 假源 `tx`，不联网，只验证协议往返（固定 LRC + `https://example.com/test.mp3`） |
| `docs/samples/lx/sample-http.js` | 源 `kw`，用 `lx.request` 真打 `httpbin.org`（失败退 `music.163.com/api/search/get`），验证回调、超时与"全失败"的错误路径 |

跑法（任选）：

```bash
# CLI：只列声明
node host.mjs --script ../../docs/samples/lx/sample.js --list
# CLI：取直链
node host.mjs --script ../../docs/samples/lx/sample.js --source tx --action musicUrl --quality 128k
# --serve：起服务后 curl
node host.mjs --serve --port 0 --host 127.0.0.1
curl -s -X POST http://127.0.0.1:<port>/invoke -H 'content-type: application/json' \
  -d '{"script":"<abs>/docs/samples/lx/sample.js","source":"tx","action":"musicUrl","quality":"128k","info":{}}'
```

这两个文件是**样例/夹具**，不是可用音源：`sample.js` 只回固定字符串，`sample-http.js` 只是链路探针。

---

## 12. 改宿主时的同步纪律

1. `host.mjs` 只有 `rust/crates/tingyu-core/assets/lxhost/host.mjs` 是活的；改了要重编（`include_str!` 生效）。
   历史副本（`tingyu/`、`deploy-tingyu/`）随 Go 树归档，**不要再同步**。
2. 改 `host.mjs` 的 `lx.*` 面 → 同步改内嵌 prelude（`host_api.rs`）+ §6 表 + `embedded_probe` 的缺口夹具。
3. 改完跑：`cargo test -p tingyu-core --offline --features lx-rquickjs`（内嵌 13 条额外用例）；
   再把 `tingyu-server` 的在线链路单测跑一遍（`cargo test -p tingyu-server --offline`）。
4. 新增 action/音质/源 key：三处一起改——`host.mjs` 常量、`types.rs` 的 `SOURCE_KEYS`/`QUALITIES`/`LxAction`、
   本文档的表。少改一处就会出现"宿主接受了、Rust 丢掉了"的半通状态。
