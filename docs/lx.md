# 听屿 LX 脚本运行时

听屿在进程内用 **rquickjs（QuickJS）** 执行洛雪音乐（LX）自定义源脚本。没有 Node.js 子进程、没有 `host.mjs`，也不支持把执行后端切换到 Node。

相关源码：`rust/crates/tingyu-core/src/online/lx/`

| 文件 | 作用 |
|---|---|
| `embedded_quickjs.rs` | rquickjs 运行时：装载脚本、派发事件、提供原生 `__tingyu_native.*` |
| `host_api.rs` | JS 侧 prelude（`lx.*`、`Buffer`、定时器、URL、TextEncoder 等）与请求/响应协议 |
| `embedded.rs` | 运行时选择与 `availability()`；引擎未编入时给出可读错误 |
| `compat.rs` | 脚本兼容自检（`ok` / `load_failed` / `unsupported`） |
| `host.rs` | 脚本注册表、事件派发、取链入口与单脚本超时 |
| `resolve.rs` | 多脚本取链调度、成功率排序、波浪并发、单飞与记忆 |

## 运行方式

- 内嵌引擎是唯一后端；`lx-rquickjs` 在 `tingyu-core` 与 `tingyu-server` 的 Cargo 默认 feature 中开启。
- 服务启动时创建引擎线程，脚本按需装载并缓存；进程内常驻，不需要启动任何宿主进程。
- 兼容自检 `/api/lx/compat-check` 逐个装载脚本并分类：
  - `ok`：能装载并完成初始化；
  - `load_failed`：脚本自身装载报错（如重复词法声明）；
  - `unsupported`：脚本依赖引擎未提供的能力（`window`、`checksum` 等）或初始化超时。

## 脚本可用 API

`lx.version`、`lx.env`（恒为 `desktop`）、`lx.currentScriptInfo`、`lx.EVENT_NAMES`（`inited` / `request` / `updateAlert` / `download`）、`lx.on` / `lx.off` / `lx.send`、`lx.request`。

`lx.utils`：`buffer`（`from` / `bufToString` / `concat` / `isBuffer` / `fromArrayBuffer` / `toArrayBuffer`）、`crypto`（`md5` / `randomBytes` / `aesEncrypt` / `aesDecrypt` / `rsaEncrypt` PKCS#1 v1.5）、`zlib`（`inflate` / `deflate` / `gzip` 及 `*Sync` 变体）、`str2b64`。

脚本全局白名单：`console`、定时器、`URL` / `URLSearchParams`、`TextEncoder` / `TextDecoder`、`atob` / `btoa`、`performance`、`Buffer`、`lx`。不暴露 `process`、`require`、`fs`。

`lx.request` 是唯一出网通道，由 Rust 侧 HTTP 客户端实现（复用代理与 UA 设置）。响应形如 `{statusCode, headers, body}`，`body` 不自动解析 JSON。

能力缺口用 `engine-gap:` 前缀标记（见 `host_api.rs::GAP_MARKER`），与脚本自身业务错误区分。

## 数据形状

`sources` 声明（`lx.send(lx.EVENT_NAMES.inited, {sources})`）：

```js
{
  kw: {
    name: '示例源',
    actions: ['musicUrl', 'lyric', 'pic'],
    qualitys: ['128k', '320k', 'flac', 'flac24bit'], // 生态拼写就是 qualitys
  },
}
```

源 key 只认 `kw` / `kg` / `tx` / `wy` / `mg`；音质只认 `128k` / `320k` / `flac` / `flac24bit`。

## 取链调度

`resolve.rs` 在一个源启用的多个脚本间调度：

| 参数 | 默认 | 含义 |
|---|---|---|
| `attempt_timeout` | 8s | 单脚本单次上限（且不超过预算剩余的一半） |
| `link_budget` | 20s | 一次取链总预算，用完即停 |
| `wave` | 32 | 一波并发脚本数 |
| `cheap_top` | 4 | 廉价模式只试排名前 4 个脚本 |
| `min_kbps` | 64 | 直链探测最低码率门槛 |

- 按成功率排序（可配置固定顺序），波浪并发取“序号最小且成功”的结果，结果确定。
- 超时不计入脚本失败统计。
- 同曲直链有 memo 缓存；同源同曲并发取链有单飞合并。
- 脚本启用/停用、成功率与取链跑道在「设置 → 在线源」查看。

## 已知限制

- `lx.EVENT_NAMES` 含 `download`（兼容旧脚本，新脚本不要依赖）。
- `createHash` 支持 md5/sha1；其他算法、AES-CTR、RSA-OAEP、wasm 等未实现能力会以能力缺口报错。
- 同步死循环由初始化/请求超时与泵轮次上限兜底；`setTimeout` 死循环只能靠单脚本超时。
- 搜索不走 LX 协议，走 `/api/online/search` 的内置源。

## 自测

```bash
cargo test -p tingyu-core --features lx-rquickjs online::lx
cargo test -p tingyu-server setup_tests
```
