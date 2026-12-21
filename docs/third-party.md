# 第三方组件与许可证

本仓库自己的代码按 [LICENSE](../LICENSE) 的 **PolyForm Noncommercial 1.0.0** 发布（禁止商业使用）。下面是它依赖、打包或调用到的第三方组件，各自许可以对方为准。

## 静态链接进二进制的 Rust crate

`rust/` 工作区直接依赖 24 个 crate（serde / tokio / axum / reqwest / leptos / lofty / rquickjs …），
`Cargo.lock` 锁定 **290 个 registry crate**。全部许可证分布（`cargo metadata --locked` 实测）：

| 许可证表达式 | crate 数 | 说明 |
|---|---|---|
| `MIT OR Apache-2.0` | 149 | 双许可，任选其一 |
| `MIT` | 67 | |
| `Unicode-3.0` | 18 | ICU/unicode 系（`unicode-*`、`idna`、`icu_*`），随 Rust/Leptos 树进来 |
| `Apache-2.0 OR MIT` | 16 | |
| `MIT/Apache-2.0` | 7 | 旧式写法，同双许可 |
| `Zlib` | 6 | `adler2`/`miniz_oxide`/`flate2` 系 |
| `Unlicense OR MIT` / `Unlicense/MIT` | 6 | `aho-corasick`、`memchr`、`byteorder`、`walkdir` 等 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 | |
| `ISC` / `Apache-2.0 OR ISC OR MIT` | 4 | |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 1 | `r-efi`（可选分支，选 MIT/Apache 即可，不引入 LGPL 义务） |

**没有 GPL / AGPL / SSPL / 非商业许可的依赖**；全部可自由再分发。要逐 crate 清单：

```bash
cd rust && cargo metadata --locked --format-version 1 | jq -r '.packages[] | select(.source) | "\(.name) \(.version) \(.license)"'
```

## 打包进镜像的

| 组件 | 来源 | 许可证 | 说明 |
|---|---|---|---|
| Debian bookworm-slim | 官方镜像 | 各包各自许可 | 运行时基础层（仅含 glibc、ca-certificates、tzdata 等最小集） |
| 本仓库二进制 | `rust/` 构建产物 | PolyForm-Noncommercial-1.0.0 | 静态链接上述 crate 与 rquickjs / QuickJS（MIT）；前端 wasm 已内嵌 |

## 不打包、由用户自备的

| 组件 | 许可证 | 用途 | 缺少时的表现 |
|---|---|---|---|
| ffmpeg | **GPL-2.0-or-later**（个别构建为 LGPL） | 转码、HLS 会话、内嵌封面 | 只能播浏览器原生格式；相关接口报错并提示安装 |
| Node.js ≥ 20 | MIT | 洛雪（LX）自定义脚本的外部 JS 宿主（可选兜底） | 不用外部 node；内嵌引擎即可跑大多数脚本，设置页显示「可选」 |
| 用户导入的 LX 脚本 | 各自作者声明 | 自定义取链逻辑 | 不影响内置源 |

仓库**不分发** ffmpeg 与 Node 的可执行文件：ffmpeg 由用户装到 `<数据目录>/tools/ffmpeg` 或系统 PATH；
LX 脚本默认由 `--features lx-rquickjs` 编入的进程内 QuickJS 引擎执行，Docker 镜像也不再携带 Node。
内嵌引擎已原生支持 AES/RSA(PKCS#1 v1.5)/zlib/Buffer 互转等常用接口；只有脚本用到尚未实现的接口（如 OAEP、wasm）时，才需自行提供 Node 并设 `TINGYU_NODE`。

## 只调接口、不含源码的

- **洛雪音乐（LX Music）自定义源协议**：`crates/tingyu-core/src/online/lx/` 是自研宿主，按脚本期望的
  `lx.*` API 形状提供能力（`request` / `utils.crypto` / `musicUrl` 等）。仓库不含 LX Music 源码，也不分发其安装包。
- **各音乐平台公开接口**：由 `tingyu-sources`（自研的 HTTP 客户端）与用户自行导入的 LX 脚本调用；
  仓库不打包任何平台的客户端或 SDK。
- **飞牛（FNOS）官方 App 协议**：按公开可观测的请求/响应形状实现，仓库不含其客户端代码；
  参考用的 Dart 源码副本在 `reference/fnos-app/`（仅供阅读，不参与构建）。

## 历史说明

Go 时代（已删除，见 commit `582edb6`）的在线搜歌走 Python sidecar + **musicdl**（PolyForm
Noncommercial 1.0.0，不允许随产物分发）。Rust 版改为自研 `tingyu-sources`，仓库与镜像都不再包含 musicdl，
因此不再有「整份产物只能非商业使用」的限制；本文件前述表格才是当前事实。

## 使用边界

- 本仓库自己的代码是 **PolyForm Noncommercial 1.0.0**：自用、研究、教学、非营利组织内部使用可以；
  任何商业用途都要书面授权（销售、付费托管/SaaS、随商业产品分发、变现都算）。
- 静态链接的第三方 crate 全部 permissive（MIT/Apache/Unicode-3.0/Zlib/Unlicense/ISC 等），逐 crate 见
  `licenses.md`；它们不阻碍上述限制，也不会因为它们放宽它。
- **你自备的 ffmpeg（GPL-2.0-or-later）与用户导入的 LX 脚本**仍受各自许可约束。
- 仓库里不放曲库、口令、密钥、cookie（见 `.gitignore`）。
