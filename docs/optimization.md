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
| **SQLite WAL 主存储** | `tingyu-core/src/sqlite_store.rs`、`store.rs`、`domain/sharing.rs` | 曲库/用户/令牌/歌单/收藏/历史/统计迁到 `tingyu.db`（WAL + `synchronous=NORMAL`），按上一版影子做行级 diff 单事务写入；旧 `library.json` / `activity.json` 首次启动自动迁移并保留。备份改为先事务性写 SQLite、成功后再落旧格式快照；旧备份缺少活动字段时保留当前历史/统计；`export_json_bytes`/`replace_all` 返回错误且恢复失败回滚内存。10,000 首 + 5 个各 2,000 首歌单的迁移/重开测试通过 |
| **高频写入合并落盘** | `store.rs::DeferredWriter` | `record_play` / `add_history` 只改内存并标脏，单后台写者按 1 秒窗口合并；写盘持 `inner` 读锁，与同步保存（设置/用户/收藏）互斥且不阻塞其他读；`flush()` 与 Drop 都会落盘，崩溃最多丢约 1 秒统计/历史 |
| **转码断连回收** | `domain/playback.rs` | 响应流被丢弃时 `CancelOnDrop` 发取消信号，等待任务 `start_kill()` 并回收 ffmpeg、立即释放并发 permit；保留 64 KiB 读块 |
| **首屏 CSS 合并与缓存** | `tingyu-web/scripts/post_build_hash.py`、`assets/sw.js`、`server/src/web.rs` | 构建期把 19 个阻塞 CSS 按原顺序合并为 `css/app-<sha256前16位>.css` 并删除旧文件；单链接 + immutable 长缓存；SW v8 预缓存该哈希文件并缓存优先；实际镜像构建日志：`css bundle: 19 -> 1 (css/app-f8bb3b21564c9c76.css, 647283 bytes)` |
| **播放活动拆分落盘** | `store.rs`（`activity.json`、`ActivityView`、`Db::save_locked`） | `history` / `playStats` / `playHours` 从 `library.json` 拆到独立小文件；高频合并写只重写活动文件，不再反复序列化整库。旧库首次打开自动迁移并清理主库旧字段；两份文件各自原子替换并保留 `.bak` |
| **转码结果缓存与 Range 复用** | `domain/playback.rs`、`state.rs` | 以源路径/大小/mtime、目标格式/码率/编码器/封装及 ffmpeg 路径生成 SHA-1 键；首次边转边写 `.tmp`，ffmpeg 正常退出后原子换入；后续 Range/HEAD 请求直接走本地文件（206/Content-Range），不再启动 ffmpeg。默认上限 512 MiB（`SY_TRANSCODE_CACHE_MB` 调整），按 mtime 从旧到新淘汰，半截缓存自动清理 |
| **WASM 体积优化** | `post_build_hash.py::optimize_wasm`、`.github/workflows/image.yml`、`index.html` | 镜像构建固定安装 Binaryen `version_134.a` 并校验 SHA-256，对 Trunk staging 的 wasm 执行 `wasm-opt -Oz --strip-debug` 并显式只启用标准特性（bulk-memory、nontrapping-float-to-int、mutable-globals、sign-ext、reference-types）；禁止 `--all-features`（会引入浏览器不支持的 compact imports），产物含该实验特性时拒绝替换；`TY_WASM_OPT=1` 时找不到/优化失败直接阻断构建，优化无收益则保留原文件；`decode-main.js` 改为 `defer`，不阻塞首屏解析 |
| **Linux E2E 接入 CI** | `.github/workflows/ci.yml::e2e`、`tools/verify/run-e2e.py` | 独立 job 构建 Trunk release 前端，再由 `run-e2e.py --release --offline` 构建 release 服务端并跑 API/兼容层/播放链路验收；与单测、WASM 编译检查并行。CI 设置 `TINGYU_E2E_NET_OPTIONAL=1`，第三方音源/httpbin 波动只记录不阻断；本地接口、权限、缓存与 SSRF 等断言仍是硬门禁 |
| **在线首播预热与整单队列** | `views/online.rs`、`api.rs::online_warm`、`warm.rs::WarmPolicy::adaptive_ahead`、`state.rs::replace_queue_keep_current` | 在线榜单/歌单行在鼠标移入、键盘聚焦、触屏按下时提前调用 `/api/online/warm` 解析直链并写入 `play_memo`；点击时 `/api/online/preview` 直接命中记忆，冷启动取链约 0.8–1.2s 的等待明显缩短。点击榜单/歌单任意一首会把整单虚拟曲目放入待播放队列并立即播被点曲目；分页接口只返回当前页时先以当前页开播，后台拉齐整单后原位替换队列且不打断当前播放。`warm_plan` 按最近真实命中率自适应前瞻：至少 4 首预热样本后才调整，命中率 <25% 时前瞻减半、>75% 时加 1（上限 6），关闭预热时保持 0；歌单首屏预热首数读取 `/api/online/metrics` 的 `effectiveAhead`（当前首 + 前瞻，默认 4 首），命中低时自动少预热，命中高时多预热一首 |
| **音源健康与预热指标面板** | `GET /api/online/metrics`、`views/online.rs::OnlineHealthPanel` | 只读复用 `lx_health::report/advice`（零网络探测）与 `WarmStats`，返回每个脚本的成败/判死源、启停与调权建议、预热成功/失败/命中率以及配置/实际前瞻。在线页顶部默认折叠展示，支持手动刷新；不额外对源站发探测请求 |
| **自动档实际音质显示** | `online_info.rs::quality_badge_text`、`components/player_bar.rs`、`views/now.rs` | 试听音质为「自动」时，底部播放条与全屏播放页的音质下拉旁显示服务端实际返回的音质（如 `FLAC`、`320k · mp3`）；切到固定档位后不再重复显示，只保留所选档位 |
| **自动音质升级与候选排序** | `tingyu-core/src/online/resolve.rs`、`views/settings/sources.rs` | 原生源在自动档只返回低于 320k 的链接时，再用最多 8 秒预算询问已安装的 LX 脚本，更高音质才替换、失败保留原生结果；跨源兜底同分候选按标称音质优先，避免被排在前面的 128k 条目挤掉；设置页「自动」文案同步改为「优先高音质」 |
| **大文件测试拆分** | `domain/core_backend_tests/*.rs`、`api/{online_api,media_api}_tests.rs`、`domain/library_tests.rs`、`compat/fnos/fnos_tests.rs` | 将五个大文件的测试模块按 `#[path]` 拆到独立文件，不改公开 API 与响应形状；`core_backend.rs` 由 7,485 行降到约 5,060 行，`online_api.rs` 降到约 2,350 行，`library.rs` 降到约 970 行 |
| 扫描目录缓存 | `tingyu-core/src/scan.rs::DirCache` | 按父目录建表，文件交错遍历时每个目录仍只枚举一次 |
| Linux RSS 指标 | `api/metrics.rs` | 从 `/proc/self/status` 读取 `VmRSS`，不再恒为 0 |
| ffmpeg 安装修正 | `api/system_api.rs` | 下载地址改为 Linux 静态构建，落盘后补 `0755` 权限 |
| 移除 Windows 运行分支 | `instlock.rs`、`system_api.rs`、`metrics.rs`、`domain/ops.rs` 等 | 删除 `cfg(windows)` 与 Win32/注册表实现，Linux 代码路径成为唯一路径 |

## 后续优化（按优先级）

### P2：持久化模型演进（SQLite 已落地，后续可做脏表跟踪）

- 已迁到 SQLite WAL：曲库/用户/令牌/歌单/收藏/历史/统计按行存放，保存时与上一版影子 diff 只写变化行；`library.json` / `activity.json` 仅作首次迁移与导出兼容。
- 仍可优化：每次保存仍会全量序列化内存 `Persisted` 生成行快照，十万级曲库可进一步做脏表/脏行跟踪；`synchronous=NORMAL` 在掉电时可能丢最近事务，极端持久性要求可改 `FULL`。

### P2：大文件拆分（有明确边界再做）

- 测试模块已从 `core_backend.rs`（约 5,060 行）、`online_api.rs`（约 2,350 行）、`library.rs`（约 970 行）、`media_api.rs`（约 1,530 行）、`compat/fnos/mod.rs`（约 450 行）拆出；生产代码仍集中在这些文件。
- 下一步优先按「在线搜索」「歌单缓存」「LX 管理」拆生产子模块；`views/online.rs`、`views/settings/sources.rs` 等前端大文件同样只按明确边界拆，不改变公开路由与响应形状；每次只搬一个域并跑对应测试。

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

## 验证状态（2026-12-30）

- 最终代码提交：`118dd74`；`ci` run `52610542151` **success**，`image` run `52610542101` **success**。
- `ci`：`cargo test --workspace --locked` 通过（core 621、server 472、sources 208、web 163，0 failed），`wasm-check` 通过，Linux E2E job 通过；E2E 报告 `TOTAL=185 PASS=176 FAIL=0 SKIP=9 RETRIED=6 FLAKY_FAIL=0`（`RESULT: PASS`），`PURITY|files=73|handlers=400|hits=0`。跳过项为未启动的慢速/可选夹具与 CI 可选外网断言，本地接口、权限、SSRF 白名单等硬断言全部通过。
- `image`：Trunk release 构建、服务端 release 构建、内嵌 dist 验证与 GHCR 推送全部通过；镜像 digest `sha256:d30f30f335ea5ed99aef7997e9d7a86ae1963937d7cf9021ce60a91554331d0f`。
- 构建日志确认 WASM 优化实际生效：`wasm-opt -Oz: 4859284 -> 3885775 bytes （-973509，-20.0%）`；CSS 合并日志：`css bundle: 19 -> 1 (css/app-b947f148f4c4add6.css, 647964 bytes)`，哈希 CSS 已写入 `sw.js` 预缓存。注：早期 `--all-features` 产物含实验性 compact imports，Chrome 无法实例化；`c8f575a` 改为显式标准特性并拦截该特性，后续提交保持同一策略，线上 Chrome 可正常启动到登录界面。
- 工作流 Actions 已升级到 Node24 运行时版本（checkout v7、cache v6、upload-artifact v7、setup-buildx v4、login v4），本轮 `ci`/`image` 均通过且日志无 Node.js 20 弃用警告。
- 本地曾用合成 staging 验证构建钩子（`CSS_BUNDLE_OK` / `CSS_SW_OK`）、`py_compile` 与 `node --check`；Rust 1.89 `cargo check --workspace --locked` 通过。最终单测、E2E 与 release/镜像构建以 GitHub Actions 为准。
