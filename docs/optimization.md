# 优化路线图（Linux 基线）

> 依据 2026-12-29 的源码审计与本地 Linux 验证。已完成项见「已落地」；其余按收益/风险排序，未改动前不要当成现有能力。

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
| 转码读块 | `domain/playback.rs` | ffmpeg 管道读缓冲从默认 4 KiB 提到 64 KiB |
| Linux RSS 指标 | `api/metrics.rs` | 从 `/proc/self/status` 读取 `VmRSS`，不再恒为 0 |
| ffmpeg 安装修正 | `api/system_api.rs` | 下载地址改为 Linux 静态构建，落盘后补 `0755` 权限 |
| 移除 Windows 运行分支 | `instlock.rs`、`system_api.rs`、`metrics.rs`、`domain/ops.rs` 等 | 删除 `cfg(windows)` 与 Win32/注册表实现，Linux 代码路径成为唯一路径 |

## 下一批优化（按优先级）

### P0：播放统计与历史写入合并落盘

- **证据**：`store.rs::record_play`、`add_history` 每次修改后都在全局写锁内对整个 `Persisted` 执行 `serde_json::to_vec`、写盘与 `fsync`。切歌可能同时触发历史与播放统计两次全量写，库越大阻塞越明显。
- **改法**：增加单后台写者 + 脏代数，播放统计/历史/收藏只改内存并标脏，按约 1 秒窗口合并；低频率强一致写（用户、设置）保留同步路径；优雅退出前 flush。
- **验收**：`play_stats_dedupe_and_persist`、`history_tracks_*` 回归；增加「1000 次 record_play 只落盘 ≤ 2 次」的计数测试；`perf_probe.py --only idle` 观察写放大。

### P1：转码断开时显式终止子进程

- **证据**：`domain/playback.rs` 将 `Child` 交给独立等待任务并持有并发 permit；客户端断开时依赖 ffmpeg 收到 EPIPE 自行退出，缺少显式 kill 与回收超时。
- **改法**：给响应流加 Drop guard/取消通道，断开时 `kill().await` 并回收，确保 permit 及时释放。
- **验收**：新增集成测试——请求转码流后立即断开，断言子进程在 1 秒内退出、并发计数归零。

### P1：前端首屏 CSS 合并与内容哈希

- **证据**：`tingyu-web/index.html` 串行引用 19 个 CSS，`assets/css/*.css` 合计约 647 KB；固定文件名走 `no-cache`，Service Worker 对 CSS 也非缓存优先。
- **改法**：构建期按现有顺序合并、压缩为单个带内容哈希的 CSS；`web.rs` 已有哈希资源 immutable 规则，扩展 Service Worker 的哈希资源匹配即可。
- **验收**：构建产物引用数 19 → 1；对比首屏 LCP/请求数；确保层叠顺序与相对 `url()` 资源不回归。

### P2：WASM 体积与解析优化

- **证据**：`index.html` 设置 `data-wasm-opt="0"`，release 也不执行 `wasm-opt`。
- **改法**：固定 Binaryen 版本，在 release 构建启用 `wasm-opt -Oz`；记录优化前后 `.wasm` 体积与加载耗时，体积收益不足或构建时间暴涨则回退。

### P2：持久化模型演进（面向超大曲库）

- **现状**：`library.json` 单文件全量序列化适合个人 NAS 的中小曲库，但曲库达到数万首后，任何设置/历史变更都伴随全量 JSON 写盘。
- **改法**：短期先做 P0 合并写；中期把播放历史、统计、下载记录拆到独立小文件或 SQLite WAL，曲库主索引保留 JSON 以兼容 Go 版迁移格式。
- **验收**：5000 / 20000 首夹具下对比 `/api/tracks` 分页、切歌写放大、冷启耗时。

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

- Rust 1.89 的 `cargo check --workspace --locked` 已通过（验证 CI 固定的最低版本）。
- 本地 Linux debug 单测：`tingyu-core` 618 passed、`tingyu-sources` 208 passed、`tingyu-web` 161 passed；`tingyu-server` 首轮 474 项中 3 项因原测试假设 Windows 行为/缺少 dist 失败，已分别改为 Linux 断言、缺少 dist 时跳过静态资源段，最终结果以 GitHub Actions `ci.yml` 为准。
- 前端 release 与完整 E2E 不在本地编译；按 `image.yml` / `ci.yml` 在 GitHub Actions 上构建与验证。本地 `rust/target`、`dist` 与临时工具链已清理。
