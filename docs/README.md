# 文档

面向使用者的说明在仓库根 `README.md`；这里是开发时的参考入口。

> **当前实现是 `rust/`**。标「Go 时代」的文档描述已归档的 Go 实现，里面的 `tingyu/xxx.go:行号`
> 都是**历史锚点**，指向 §历史档案在哪 的那份快照，不是当前代码。

## 当前实现（活文档）

| 文件 | 内容 |
|---|---|
| `rust/docs/api-contract.md` | `/api/*` 契约：信封、鉴权包装、逐条路由与响应体——Rust 的唯一验收基准 |
| `docs/rust-parity-matrix.md` | Go ↔ Rust 逐项对照矩阵（ported / partial / missing，含缺口判定） |
| `docs/lxhost-protocol.md` | LX 脚本宿主协议：`lx.*` API、CLI 与 `--serve` 接口、node 与进程内嵌两套后端的差异、Rust 侧调度参数 |
| `docs/api-surface-decisions.md` | 对外 API 面的取舍记录（哪些不做、为什么） |
| `docs/authz-parity.md` | 鉴权/越权逐条对照 + 16 条可执行断言 + 真机 bob/alice 矩阵 |
| `docs/fnos-compat-acceptance.md` | 飞牛兼容层（`/music/api/v1/*`、`/trimcon`、`/v`）验收记录 |
| `docs/rust-e2e-acceptance.md` | 端到端验收手册（`run-e2e.ps1` 的断言表与判读方式） |
| `docs/go-tree-removal.md` | Go 树删除前置核验：引用清单、留证、删后验证与回滚 |
| `tools/verify/` | 门禁与验收脚本：`run-e2e.ps1`（总入口）、`e2e_acceptance.py`（断言库）、`authz_matrix.py`（越权矩阵）、`cover_backfill_check.py`、`err-code-audit.py`、`probe_purity_check.py` |

## 历史档案（Go 时代）

| 文件 | 内容 |
|---|---|
| `docs/tingyu/DESIGN.md` | 前端设计规范：配色、字号、间距、组件与动效的「意图 → 代码值」对照表（Rust 侧对应 `rust/crates/tingyu-web/`） |
| `docs/tingyu/code-map.md` | Go 后端代码地图：文件按域分组、每个文件负责什么、路由归属 |
| `docs/tingyu/musicdl-sources.md` | 在线搜歌各音源的字段差异、取流方式与已知坑（改 sidecar 解析时先看这份） |
| `docs/tingyu/ONLINE-DIRECT-REVIEW-2026-12-11.md` | 在线链路逐条对照（整篇以 Go 行号为锚） |
| `docs/tingyu/ONLINE-DIRECT-FINAL-2026-12-11.md` | 同上，终稿 |
| `docs/tingyu/ONLINE-DIRECT-VERIFY-2026-12-11.md` | 同上，验证记录 |
| `docs/samples/lx/` | LX 脚本样例：`sample.js`（假源，不联网）、`sample-http.js`（`lx.request` 链路探针） |

## 历史档案在哪

Go 树（`tingyu/`、`deploy-tingyu/`）的源码快照**不在仓库里**（`.gitignore:91` 忽略 `archive/`，0.85 MB 二进制不随仓库走），
但可以从 commit `3bfb1a0` **1:1 复算**：

```powershell
git archive --format=zip -o archive/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu
```

- 产物：`archive/go-tree-2026-12-14.zip` —— 218 条目 / 892,476 B
  / SHA256 `F54056C49D6846A2788C657C06D73B62F7C9DCBCD501B88908B89202C1AF5C31`（t85 实测：从 `3bfb1a0` 复算结果逐字节相同）
- 校验：`(Get-FileHash archive/go-tree-2026-12-14.zip -Algorithm SHA256).Hash` 必须等于上面的值
- 只看单个文件不必解压：`git show 3bfb1a0:tingyu/compat.go`；列清单：`git ls-tree 3bfb1a0 --name-only tingyu`
- 为什么锚在 `3bfb1a0`：它是导出快照时的 HEAD；此后提交没碰过 Go 树——实测 `git diff --name-only 3bfb1a0 HEAD -- tingyu deploy-tingyu`
  为 0 条，`git ls-tree 3bfb1a0 -- tingyu` 与 HEAD 同为 188 条目。所以从 `3bfb1a0` 复算与从当前 HEAD 复算**逐字节相同**；
  等真删了 `tingyu/`，`3bfb1a0` 就是最后一个还能直接复算的锚点。
- **不额外打 ref 标记**：那需要仓库所有者同意；`3bfb1a0` 这个 commit sha 本身就是长期可引用的锚点。

`git archive` 不含被 `.gitignore` 的 `tingyu/data-real/`（183 MB 运行时数据，从未入库）——它**不删**，
删树那天先移出仓库，步骤与检查点见 `docs/go-tree-removal.md` §6.1。
门禁与验收脚本的用法见 `tools/verify/run-e2e.ps1` 的 `-Help` 与 `docs/rust-e2e-acceptance.md`。
