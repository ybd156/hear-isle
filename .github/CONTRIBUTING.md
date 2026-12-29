# 参与贡献

感谢你愿意改进听屿。请先阅读本指南与 [行为准则](CODE_OF_CONDUCT.md)。

## 报告问题

- 通过仓库的 Issue 模板提交 Bug 或功能建议，尽量写清版本（`VERSION` 或设置页「关于」）、部署方式（本机 / Docker / 飞牛 NAS）、复现步骤与相关日志。
- 安全问题请按 [安全说明](SECURITY.md) 中的方式私下反馈，不要在公开 Issue 中粘贴口令、Token、私网地址或曲库隐私信息。
- 提交前先搜索已有 Issue，避免重复；日志请只保留必要片段并打码。

工作区在 `rust/`，包含五个 crate：

| crate | 职责 |
|---|---|
| `tingyu-core` | 数据模型、元数据解析、在线解析与播放核心、LX 宿主 |
| `tingyu-sources` | 在线音乐源客户端与质量/取链策略 |
| `tingyu-server` | HTTP 服务、REST API、Subsonic、飞牛（fnOS）兼容层 |
| `tingyu-web` | Leptos/WASM 前端与静态资源 |
| `tingyu-cli` | 命令行工具 |

## 构建与验证

PR 会触发 `.github/workflows/ci.yml` 跑 Rust 工作区测试；镜像由 `image.yml` 在 main 上构建发布。本地 Linux / WSL 验证：

```bash
(cd rust && cargo test --workspace --locked)
python3 tools/verify/run-e2e.py
```

需要前端产物时，先在 `rust/crates/tingyu-web` 执行 `trunk build --release`，再构建服务端。

## 提交规范

- 一个提交只做一件事，提交信息用中文或英文均可，建议带范围前缀，例如 `fix(fnos): ...`、`feat(web): ...`、`docs: ...`。
- 不要提交 `data/`、日志、临时脚本、构建产物、任何口令或 Token；它们应在 `.gitignore` 之外。
- 修改 API、协议兼容行为或数据库字段时，同步更新 `docs/` 与相关测试。
- 修改 `tingyu-web` 或 `tingyu-server` 后，请确保 Rust 测试通过；涉及接口或播放链路时同时跑 `run-e2e.py`。
- 不要顺手格式化无关文件，保持 diff 聚焦。
- 涉及界面改动时，请同时检查桌面端与手机端布局。

## Pull Request

1. 从 `main` 拉出分支开发，保持与上游同步。
2. 在 PR 描述中说明：改了什么、为什么改、如何验证（命令或页面路径）、是否影响 API / 兼容层 / 数据格式。
3. 确保 CI（构建镜像与测试）通过，并回应评审意见。
4. 合并后如需发版，请按 [`CHANGELOG.md`](CHANGELOG.md) 的格式更新记录并同步 `VERSION`。

## 许可

本项目以 [PolyForm Noncommercial License 1.0.0](LICENSE) 授权。提交 Pull Request 即表示你同意以相同许可发布你的贡献，并确认你有权提交这些代码。第三方组件许可见 [`docs/licenses.md`](docs/licenses.md) 与 [`docs/third-party.md`](docs/third-party.md)。
