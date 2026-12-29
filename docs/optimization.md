# 优化路线图（Linux 基线）

> 依据 2026-12-29 的源码审计与验证。已完成项见「已落地」；其余按收益/风险排序，未改动前不要当成现有能力。

## 已落地

| 项 | 位置 | 效果 |
|---|---|---|
| Linux 原生验收入口 | `tools/verify/run-e2e.py` | 取代 PowerShell 脚本；flock 单实例守卫、进程组清理、不按进程名杀进程 |
| CI 测试门禁 | `.github/workflows/ci.yml` | PR/push 跑 `cargo test --workspace --locked` 与 `wasm32` 编译检查；固定 Rust 1.89.0 |
| 原子保存与恢复 | `rust/crates/tingyu-core/src/store.rs` | 旧主文件硬链接为 `.bak` 后再原子 rename，消除主文件缺失窗口；启动时主文件缺失可从 `.bak` 恢复；rename 后同步父目录 |
| 批量删除索引重建 | `store.rs`、`library_api.rs`、`compat/fnos/{track,folder}.rs` | 500 首批量删除从最多 501 次完整重建降为循环结束一次重建 |
| 重索引热点 | `store.rs::reindex_locked` | `online_refs` 路径映射从每首 O(m) 查找改为一次建表；去重键预计算并复用 |
| 设置保存避免整库重建 | `store.rs::set_settings` | 只有 `dedupe` 变化才重建索引 |
| 本地标记索引复用 | `domain/online.rs`、`core_backend.rs`、`api/online_api.rs` | 原生在线搜索也复用按库代数缓存的 `LocalMarkerIndex`；构建时不再 clone 全库曲目 |
| **高频写入合并落盘** | `store.rs::DeferredWriter` | `record_play` / `add_history` 只改内存并标脏，单后台写者按 1 秒窗口合并；写盘持 `inner` 读锁，与同步保存（设置/用户/收藏）互斥且不阻塞其他读；`flush()` 与 Drop 都会落盘，崩溃最多丢约 1 秒统计/历史 |
| **转码断连回收** | `domain/playback.rs` | 响应流被丢弃时 `CancelOnDrop` 发取消信号，等待任务 `start_kill()` 并回收 ffmpeg、立即释放并发 permit；保留 64 KiB 读块 |
| **首屏 CSS 合并与缓存** | `tingyu-web/scripts/post_build_hash.py`、`assets/sw.js`、`server/src/web.rs` | 构建期把 19 个阻塞 CSS 按原顺序合并为 `css/app-<sha256前16位>.css` 并删除旧文件；单链接 + immutable 长缓存；SW v8 预缓存该哈希文件并缓存优先；实际镜像构建日志：`css bundle: 19 -> 1 (css/app-f8bb3b21564c9c76.css, 647283 bytes)` |
| 扫描目录缓存 | `tingyu-core/src/scan.rs::DirCache` | 按父目录建表，文件交错遍历时每个目录仍只枚举一次 |
| Linux RSS 指标 | `api/metrics.rs` | 从 `/proc/self/status` 读取 `VmRSS`，不再恒为 0 |
| ffmpeg 安装修正 | `api/system_api.rs` | 下载地址改为 Linux 静态构建，落盘后补 `0755` 权限 |
| 移除 Windows 运行分支 | `instlock.rs`、`system_api.rs`、`metrics.rs`、`domain/ops.rs` 等 | 删除 `cfg(windows)` 与 Win32/注册表实现，Linux 代码路径成为唯一路径 |

## 后续优化（按优先级）

### P1：把 Linux E2E 接入 CI

- 当前 `ci.yml` 只跑单测和 WASM 检查，`image.yml` 只做构建；API / 兼容层 / 播放链路验收尚未在 GitHub Actions 自动运行。
- 增加独立 E2E job：先生成 `dist`，再执行 `python3 tools/verify/run-e2e.py`；可按 PR/夜间或路径过滤触发，控制反馈时长。

### P1：转码结果复用（可选）

- 当前每次带 `format` 的 `/api/stream` 仍从文件开头转码，拖动进度条会重复编码；断开回收已解决槽位泄漏，但重复 CPU 成本仍在。
- 可按 `track id + mtime + format + bitrate` 做有界磁盘缓存，命中时直接走 Range 流；需要配额、过期与源文件变更失效策略。

### P2：WASM 体积与解析优化

- `index.html` 仍设置 `data-wasm-opt="0"`，release 不执行 `wasm-opt`。
- 固定 Binaryen 版本，在 release 构建启用 `wasm-opt -Oz`；记录优化前后 `.wasm` 体积与加载耗时，体积收益不足或构建时间暴涨则回退。

### P2：持久化模型演进（面向超大曲库）

- `library.json` 仍是单文件全量快照；合并写已降低切歌/历史造成的写放大，但同步保存设置、用户等操作仍是全量写。
- 曲库达到数万首后，可把播放历史、统计、下载记录拆到独立小文件或 SQLite WAL，曲库主索引保留 JSON 以兼容旧数据。
- 验收：5000 / 20000 首夹具下对比 `/api/tracks` 分页、切歌写放大、冷启耗时。

### P2：大文件拆分（有明确边界再做）

- `core_backend.rs` 7,475 行、`views/online.rs` 4,513 行、`api/online_api.rs` 3,442 行、`views/settings/sources.rs` 3,131 行。
- 优先按「在线搜索」「歌单缓存」「LX 管理」拆子模块，不改变公开路由与响应形状；每次只搬一个域并跑对应测试。

## 复测命令

```bash
# 全量单测
(cd rust && cargo test --workspace --locked)

# Linux 端到端（首次需构建；之后可 --skip-build）
python3 tools/verify/run-e2e.py

# 性能探针（先构建 release）
(cd rust && cargo build --release --locked -p tingyu-server --features lx-rquickjs)
python3 tools/verify/perf_probe.py --bin rust/target/release/tingyu --label release \
  --only boot,scan,shapes,ladder --lib 5000 --qps 100,200 --load-secs 5
```

## 验证状态（2026-12-29）

- GitHub Actions（`23ac675`）：`ci` run `52512749890` success（`cargo test --workspace` + `wasm-check`）；`image` run `52512749914` success（trunk release、server release、内嵌 dist 验证、镜像推送/导出）。
- 镜像构建日志确认 CSS 合并实际生效：`[post_build_hash] css bundle: 19 -> 1 (css/app-f8bb3b21564c9c76.css, 647283 bytes)`，并将该哈希文件写入 `sw.js` 预缓存。
- 本地曾用合成 staging 验证构建钩子（`CSS_BUNDLE_OK` / `CSS_SW_OK`）、`py_compile` 与 `node --check`；Rust 1.89 `cargo check --workspace --locked` 通过。最终单测与 release 构建以 GitHub Actions 为准。
