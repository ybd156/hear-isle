# 文档索引

面向使用者的说明在仓库根 `README.md`；这里是开发与运维的参考入口。

> 当前实现是 `rust/`。Go 时代（`tingyu/`、`deploy-tingyu/`、`online/`）的实现已在 commit `582edb6` 删除，
> 相关文档移到 `docs/reference/go-era/`，其中的 `tingyu/xxx.go:行号` 都是**历史锚点**，不再指向仓库里的代码。

## 现行文档

| 文件 | 内容 |
|---|---|
| `rust/docs/api-contract.md` | `/api/*` 契约：信封、鉴权、逐条路由与响应体——Rust 的唯一验收基准 |
| `acceptance.md` | 端到端验收手册：`run-e2e.ps1` 的断言表、判读方式、已知限制与设计取舍 |
| `security.md` | 安全审计（攻击面正本）+ 鉴权/越权逐条对照与真机 bob/alice 矩阵 |
| `fnos.md` | 飞牛兼容层：客户端行为规格 + `/music/api/v1/*`、`/trimcon`、`/s/{token}` 的端点验收记录 |
| `lx.md` | 洛雪（LX）脚本宿主协议：`lx.*` API、CLI/`--serve` 接口、node 与进程内嵌两套后端的差异 |
| `performance.md` | 性能基线：冷启、扫描、分页、并发、在线与 LX 后端对照（含与 Go 版的实测对比） |
| `ui.md` | 前端巡检与 UI 验收：路由/交互清单、事件闭包红线、真鼠标探针与已知限制 |

## 档案与参考

| 路径 | 内容 |
|---|---|
| `reference/go-era/` | Go 时代：`code-map.md`、`DESIGN.md`、`musicdl-sources.md`、`ONLINE-DIRECT-*` 三篇、`rust-parity-matrix.md`（Go↔Rust 逐项对照）、`go-tree-removal.md`（删树核验与留证）、`api-surface-decisions.md` |
| `reference/api-routes.csv` | Go 路由 × handler × 响应体快照（122 条，由 `tingyu/api.go` 机械提取） |
| `reference/fnos-app/` | 飞牛官方客户端（`kuilei0926/FeiNiuMusic`，Dart）源码副本，`fnos.md` 的规格来源 |
| `samples/lx/` | LX 脚本样例：`sample.js`（假源，不联网）、`sample-http.js`（`lx.request` 链路探针） |

## Go 树快照怎么取

Go 树源码快照**不在仓库里**（`archive/` 被 `.gitignore` 忽略），但可从 commit `3bfb1a0` 1:1 复算：

```powershell
git archive --format=zip -o $env:TEMP/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu
```

- 产物：218 条目 / 892,476 B / SHA256 `F54056C49D6846A2788C657C06D73B62F7C9DCBCD501B88908B89202C1AF5C31`
- 只看单个文件不必解压：`git show 3bfb1a0:tingyu/compat.go`；列清单：`git ls-tree 3bfb1a0 --name-only tingyu`
- 锚在 `3bfb1a0` 是因为那是导出快照时的 HEAD；此后提交未改动 Go 树，所以从它复算与删树前 HEAD 复算逐字节相同
- `git archive` 不含被忽略的 `tingyu/data-real/`（183 MB 运行时数据，含本机口令与索引）——该目录在删树时已**直接删除**，未留档

## 验收与门禁

`tools/verify/` 是唯一入口，用法见 `pwsh tools/verify/run-e2e.ps1 -Help`：

| 脚本 | 作用 |
|---|---|
| `run-e2e.ps1` | 总入口：自建 target、起服务、跑断言、清理；`-SkipBuild` / `-BuildDir` / `-CleanStale` / `-Authz` / `-UiProbe` |
| `e2e_acceptance.py` | 断言库（原生 API / Subsonic / FNOS / 在线链路 / 日志） |
| `authz_matrix.py` | 越权矩阵（管理端点、owner 档） |
| `cover_backfill_check.py` | 封面回填四段与「写入方/读取方同一索引」 |
| `dist_freshness.py` | 前端产物完整性（引用齐全、`build-stamp.json` 哈希、SRI） |
| `probe_purity_check.py` | 事件闭包纯净度（禁 DOM 反射与 `console::log`） |
| `perf_probe.py` | 性能基线复跑（`--kind boot/scan/shapes/ladder/online/idle`） |

`e2e_acceptance.py` 与 `run-e2e.ps1` **单一负责人**：其他人改断言请交 diff 片段，避免并行编辑把脚本改坏。
