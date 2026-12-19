## 改动说明

<!-- 这个 PR 解决了什么问题 / 实现了什么功能，关联 Issue 可写 Fixes #123 -->

## 改动类型

- [ ] Bug 修复
- [ ] 新功能
- [ ] 文档 / 配置
- [ ] 重构 / 性能
- [ ] 其他：

## 验证记录

<!-- 写清跑了什么、结果如何；涉及界面请附截图或页面路径 -->

- [ ] `cargo test -p tingyu-server --offline --features lx-rquickjs`
- [ ] `cargo test -p tingyu-web --offline`（如改了前端）
- [ ] `trunk build --release`（如改了 `tingyu-web`）
- [ ] `pwsh -File tools\verify\run-e2e.ps1`

## 检查清单

- [ ] 未提交 `data/`、日志、构建产物、口令或 Token
- [ ] 协议 / API / 配置变化已同步更新 `docs/`
- [ ] 改动聚焦，没有无关格式化
