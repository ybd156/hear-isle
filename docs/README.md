# 文档索引

面向使用者的说明在仓库根 [`README.md`](../README.md)；这里是开发与运维的参考入口。

## 社区与治理

| 文件 | 内容 |
|---|---|
| [`CONTRIBUTING.md`](../.github/CONTRIBUTING.md) | 贡献指南：开发环境、构建测试、提交规范与 PR 流程 |
| [`CODE_OF_CONDUCT.md`](../.github/CODE_OF_CONDUCT.md) | 贡献者行为准则 |
| [`SECURITY.md`](../.github/SECURITY.md) | 漏洞报告流程、安全边界与加固建议 |
| [`LICENSE`](../LICENSE) | PolyForm Noncommercial License 1.0.0 |
| [`CHANGELOG.md`](../CHANGELOG.md) | 版本更新记录 |

## 现行文档

| 文件 | 内容 |
|---|---|
| [`rust/docs/api-contract.md`](../rust/docs/api-contract.md) | `/api/*` 契约：信封、鉴权、逐条路由与响应体——Rust 的唯一验收基准 |
| `acceptance.md` | 端到端验收手册：`run-e2e.py` 的断言表、判读方式、已知限制与设计取舍 |
| `security.md` | 安全审计（攻击面正本）+ 鉴权/越权逐条对照与真机 bob/alice 矩阵 |
| `fnos.md` | 飞牛兼容层：客户端行为规格 + `/music/api/v1/*`、`/trimcon`、`/s/{token}` 的端点验收记录 |
| `fnid-research.md` | 飞牛 FN ID / FN Connect 接入可行性调研 |
| `lx.md` | 洛雪（LX）脚本宿主协议：`lx.*` API、CLI/`--serve` 接口、node 与进程内嵌两套后端的差异 |
| `performance.md` | 性能基线：冷启、扫描、分页、并发、在线与 LX 后端对照 |
| `optimization.md` | Linux 基线优化路线图：已落地项、下一批热点与复测命令 |
| `ui.md` | 前端巡检与 UI 验收：路由/交互清单、事件闭包红线、真鼠标探针与已知限制 |
| `licenses.md` | Rust 依赖许可证清单（自动生成） |
| `third-party.md` | 第三方组件与许可证说明 |
| `ops/cloudflare-free-cache.md` | Cloudflare 免费缓存相关的运维说明 |

## 设计稿与历史验收

| 路径 | 内容 |
|---|---|
| `design/ui-layout-options.html` · `design/ui-layout-options-v2.html` · `design/ui-style-options.html` | 早期 UI 布局与风格方案设计稿 |
| `audit/ui-acceptance-2026-12-15.md` | 2026-12-15 UI 验收记录 |
| `audit/ux-audit.md` | UX 巡检与问题清单 |
| `verification/t5-local-download-fixes-verify.md` | 本地下载相关修复的阶段验证记录 |

> `audit/`、`verification/` 以及各长文中的历史实测段落保留 2026-12 的 Windows 环境原始记录用于追溯；现行 Linux 构建与验收入口以本页和根目录 `README.md` 为准。

## 验收与门禁

`tools/verify/` 是唯一入口，用法见 `python3 tools/verify/run-e2e.py --help`：

| 脚本 | 作用 |
|---|---|
| `run-e2e.py` | 总入口：自建 target、起服务、跑断言、清理；`--skip-build` / `--build-dir` / `--clean-stale` / `--authz` / `--ui-probe` |
| `e2e_acceptance.py` | 断言库（原生 API / Subsonic / FNOS / 在线链路 / 日志） |
| `authz_matrix.py` | 越权矩阵（管理端点、owner 档） |
| `cover_backfill_check.py` | 封面回填四段与「写入方/读取方同一索引」 |
| `dist_freshness.py` | 前端产物完整性（引用齐全、`build-stamp.json` 哈希、SRI） |
| `probe_purity_check.py` | 事件闭包纯净度（禁 DOM 反射与 `console::log`） |
| `perf_probe.py` | 性能基线复跑（`--kind boot/scan/shapes/ladder/online/idle`） |
| `sec_probe.py` | 安全探针（SSRF、越权、令牌通道等，默认只打本机） |
| `webmeta_check.py` | `/api/system/web-meta` 与内嵌前端指纹核对 |
| `err-code-audit.py` | 错误码与回显审计 |
| `ui_favorite_probe.mjs` | 前端收藏交互探针 |
| `selftest_purity_gate.py` | 纯净度门禁自检 |

`e2e_acceptance.py` 与 `run-e2e.py` **单一负责人**：其他人改断言请交 diff 片段，避免并行编辑把脚本改坏。
