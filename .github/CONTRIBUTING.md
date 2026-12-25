# 参与贡献

感谢你愿意改进听屿。请先阅读本指南与 [行为准则](CODE_OF_CONDUCT.md)。

## 报告问题

- 通过仓库的 Issue 模板提交 Bug 或功能建议，尽量写清版本（`VERSION` 或设置页「关于」）、部署方式（本机 / Docker / 飞牛 NAS）、复现步骤与相关日志。
- 安全问题请按 [安全说明](SECURITY.md) 中的方式私下反馈，不要在公开 Issue 中粘贴口令、Token、私网地址或曲库隐私信息。
- 提交前先搜索已有 Issue，避免重复；日志请只保留必要片段并打码。

## 开发环境

- Rust stable（Windows 下为 MSVC 工具链）；`tingyu-web` 需要 Rust 1.88+
- `wasm32-unknown-unknown` target 与 [Trunk](https://trunkrs.dev/)（仅修改前端 `rust/crates/tingyu-web/` 时需要）
- 端到端验收脚本需要 PowerShell 7 与 Python 3

工作区在 `rust/`，包含五个 crate：

| crate | 职责 |
|---|---|
| `tingyu-core` | 数据模型、元数据解析、在线解析与播放核心、LX 宿主 |
| `tingyu-sources` | 在线音乐源客户端与质量/取链策略 |
| `tingyu-server` | HTTP 服务、REST API、Subsonic、飞牛（fnOS）兼容层 |
| `tingyu-web` | Leptos/WASM 前端与静态资源 |
| `tingyu-cli` | 命令行工具 |

## 本地构建与测试

```powershell
cd rust

# 后端单测
cargo test -p tingyu-core --offline
cargo test -p tingyu-server --offline

# 前端单测
cargo test -p tingyu-web --lib --offline

# 前端类型检查（改动了 tingyu-web 时）
cargo check -p tingyu-web --target wasm32-unknown-unknown --offline

# 前端构建（改动了 tingyu-web 时）
cd crates\tingyu-web
trunk build --release

# 服务端构建（需要内嵌 JS 引擎时加 --features lx-rquickjs）
cargo build -p tingyu-server --offline
```

端到端验收（原生 API / Subsonic / FNOS / 在线链路）：

```powershell
pwsh -File tools\verify\run-e2e.ps1
```

只跑前端改动时，也请确认上面的 `cargo check -p tingyu-web --target wasm32-unknown-unknown --offline` 通过。

## 提交规范

- 一个提交只做一件事，提交信息用中文或英文均可，建议带范围前缀，例如 `fix(fnos): ...`、`feat(web): ...`、`docs: ...`。
- 不要提交 `data/`、日志、临时脚本、构建产物、任何口令或 Token；它们应在 `.gitignore` 之外。
- 修改 API、协议兼容行为或数据库字段时，同步更新 `docs/` 与相关测试。
- 修改 `tingyu-web` 后请附带至少一条单测或说明手动验证的页面路径；修改 `tingyu-server` 后请跑通上面的单测与 e2e。
- 不要顺手格式化无关文件，保持 diff 聚焦。
- 涉及界面改动时，请同时检查桌面端与手机端布局。

## Pull Request

1. 从 `main` 拉出分支开发，保持与上游同步。
2. 在 PR 描述中说明：改了什么、为什么改、如何验证（命令或页面路径）、是否影响 API / 兼容层 / 数据格式。
3. 确保 CI（构建镜像与测试）通过，并回应评审意见。
4. 合并后如需发版，请按 [`CHANGELOG.md`](CHANGELOG.md) 的格式更新记录并同步 `VERSION`。

## 许可

本项目以 [PolyForm Noncommercial License 1.0.0](LICENSE) 授权。提交 Pull Request 即表示你同意以相同许可发布你的贡献，并确认你有权提交这些代码。第三方组件许可见 [`docs/licenses.md`](docs/licenses.md) 与 [`docs/third-party.md`](docs/third-party.md)。
