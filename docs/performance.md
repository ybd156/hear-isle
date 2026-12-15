# tingyu（Rust 版）性能基线 · 2026-12-15

> 本文件是**可复算**的基线，不是印象分。每个数字都由 `tools/verify/perf_probe.py` 在同一台机器上跑出来，
> 原始 JSON 在 `%TEMP%\tingyu-perf\perf-*.json`，本文所有表格都能用第 9 节的命令重跑。
> 唯一没有对照的项（Go 的 cover / 在线 / LX）在表里明确写「未对照」，不做估算填充。

---

## 1. 环境

| 项 | 值 |
| --- | --- |
| CPU | AMD Ryzen 7 5800H（8 核 / 16 线程，移动端标压） |
| 内存 | 59.9 GB |
| OS | Microsoft Windows 10 IoT 企业版 LTSC，10.0.19045 |
| 工具链 | rustc 1.100.1 (20ddd0171 2026-11-25)，stable-x86_64-pc-windows-msvc |
| Go（仅对照用） | go1.27.4 windows/amd64 |
| 构建目录 | `CARGO_TARGET_DIR=D:\AItool\rust\target-perf` |
| 被测二进制 | `target-perf\release\tingyu.exe` 86.97 MB（2026-12-15 01:34:39）<br>`target-perf\debug\tingyu.exe` 106.69 MB（01:29:38）<br>`target-perf\rq\release\tingyu.exe` 87.91 MB（02:20:15，`--features lx-rquickjs`）<br>`tingyu-go.exe` 10.61 MB（`go build -trimpath -ldflags "-s -w"`） |
| 构建参数 | release：`cargo build --release -p tingyu-server`；debug：`cargo build -p tingyu-server`；rq：`cargo build --release -p tingyu-server --features lx-rquickjs` |
| 压测机 = 被测机 | 是。客户端与服务同机共享 16 线程，**QPS 绝对值偏低**，只适合做同机横向对照与回归判定 |
| 临时数据 | `%TEMP%\tingyu-perf`：**运行期峰值 98.77 MB**（夹具 `fixtures\` 34.04 MB + 各档实例的临时 `-data` 副本）；跑完清理中间产物后保留 **44.9 MB**（6 个结果 JSON + 夹具 + Go 对照二进制 10.6 MB） |

> **时效声明（重要）**：本文全部数字来自上表列出的四个二进制（构建于 2026-12-15 01:29~02:20）。
> 工作树在其后仍有他人提交的改动（`collections_api.rs`、`media_api.rs`、`compat/fnos/*`、`compat/subsonic/*`、
> `config.rs`、`ops.rs`、`guard.rs`、`main.rs`、`util.rs`），**因此这些数字对应的是 01:34 那次构建**。
> 若要以最终代码为基线，用第 9 节命令重建三个变体重跑一遍（全量约 7 分钟），不要沿用本文数字。

**夹具**：合成 WAV（44.1 kHz / 单声道 / 16 bit，每首 <1 KB 级别），元数据走文件名解析。
所以本文的扫描数字反映的是**目录/元数据/索引开销**，不含解码开销；真实 4 分钟歌曲的扫描成本会更高，
但「平目录惩罚」这类结构性结论不受影响（对照见 §4.2）。

**统计口径**：除 QPS 阶梯（每档是整批样本的分布，n=100~1000）与流式/在线档（n=5）外，
其余「中位数」为 **5 次独立启动/独立请求取中位**，同时给 p95 与 stdev。方差大的地方在表里单独注明。

---

## 2. 冷启动与就绪

`ready_ms` = `CreateProcess` → `/healthz` 返回 200 的时间（含探针轮询）。

| 库规模 | release ready | debug ready | Go ready | release RSS | debug RSS | Go RSS |
| --- | --- | --- | --- | --- | --- | --- |
| 空库 | 267.53 ms（p95 277.4 / stdev 7.6） | 270.20 ms（271.6 / 4.1） | 268.56 ms（273.2 / 6.0） | 6.98 MB | 13.48 MB | 11.04 MB |
| 3 首 | 266.07 ms（270.1 / 4.3） | 269.78 ms（271.5 / 2.1） | 264.86 ms（275.3 / 6.1） | 7.10 MB | 13.74 MB | 10.77 MB |
| 1000 首 | 260.26 ms（266.7 / 3.7） | 259.42 ms（271.0 / 6.4） | 267.68 ms（309.3 / 18.1） | 8.33 MB | 14.89 MB | 17.04 MB |

**怎么读这张表**：ready 的绝对值被探针的轮询步长（~250 ms）主导，三档之间差 ≤10 ms，
说明**库规模不影响就绪时间**（索引是懒加载读 JSON，不在启动路径上），真实启动耗时 ≤ 267 ms。
RSS 才是可靠信号：release 空库 6.98 MB，1000 首 8.33 MB（+1.35 MB，约 1.35 KB/首）；
Go 空库 11.04 MB，1000 首却跳到 17.04 MB（+6.0 MB，约 6 KB/首）——**Rust 版驻留内存更省，但 Go 版的驻留随库增长更快**。

### 2.1 常驻 10 分钟 RSS 趋势（release，5000 首库副本，每 60 s 采样）

| 时间 | 0 min | 1 min | 2 min | 5 min | 10 min |
| --- | --- | --- | --- | --- | --- |
| RSS | 13.57 MB | 12.79 MB | 12.84 MB | 13.12 MB | **13.25 MB** |
| 发一次请求后 | 12.84 MB | 12.84 MB | 13.10 MB | 13.26 MB | 13.34 MB |

**判读**：1 min → 10 min 只涨 0.46 MB，且最后 5 分钟只涨 0.13 MB（增速在收敛），
每轮请求后的回落也一致（12.84 → 13.34 MB）。**没有泄漏趋势**；这些增量是分配器 arena 与页缓存，
不是每请求泄漏。要抓真泄漏得压几小时并比对 `done` 后的稳态，本基线只覆盖 10 分钟窗口。

---

## 3. 扫码前先看结论（TL;DR）

1. **首个抖动点**：`/api/tracks` 在 release 200 QPS 仍稳（p95 18.0 ms / p99 23.5 ms / CPU 236.7%），**没压出拐点**；
   debug 在 100→200 QPS 之间开始抖（p95 43.3 → 54.9 ms，CPU 615%）。约束是 **CPU**，不是锁。
2. **最贵的三条路径**：① 5000 首**平目录**首扫 19.0 s（Go 2.08 s）；② `/api/tracks` 全量 clone+sort
   （5000 首 p50 13.55 ms，随库线性增长，`limit` 无用）；③ 非流式 `/api/online/search` 等最慢源 1.39 s。
3. **与 Go 的差距**：分层目录扫描 Rust 快 2×、平目录扫描 **Rust 慢 8.6×**；读接口 Go 快 1.4~5.9×；
   流式 range 与启动持平；RSS Rust 省 37%；二进制 Rust 大 8.2×。

---

## 4. 扫描与索引

### 4.1 首扫 / 增量（中位数）

| 项 | release | debug | Go |
| --- | --- | --- | --- |
| 1000 首首扫 | **859.78 ms**（1163 文件/秒，RSS 8.68 MB，CPU 99.2%） | 2517.72 ms（397 文件/秒） | 350.01 ms（2857 文件/秒） |
| 1000 首增量（改 1 文件，n=3） | 39.08 ms（p95 47.39） | 101.34 ms（125.09） | 34.80 ms（35.20） |
| 5000 首首扫（平目录） | **18995.23 ms**（263 文件/秒，RSS 16.39 MB） | 29862.49 ms（167 文件/秒） | 2220.36 ms（2252 文件/秒） |
| 5000 首增量（改 1 文件，n=3） | 187.54 ms（p95 205.0） | 216.57 ms（516.8，方差大） | 178.06 ms（179.6） |

两点必须注意：

* **增量扫不是常数成本**：改 1 个文件，1000 首 39 ms、5000 首 188 ms → 约 **0.037 ms/首**，与库大小成正比。
  也就是说增量扫仍要完整走一遍文件层（stat/比对），只是省了元数据重建。
* debug 与 release 的差距（1000 首：2.52 s vs 0.86 s）主要是解析/字符串处理的开销被 `-O0` 放大，
  **发布判定只看 release**。

### 4.2 目录形状实验（同一 5000 首，只改布局）

| 布局 | release | debug | Go |
| --- | --- | --- | --- |
| 1 个目录 × 5000 文件 | 19002.91 ms | 21623.03 ms | 2084.87 ms |
| 50 个目录 × 100 文件 | **972.53 ms** | **1149.32 ms** | 1999.81 ms |
| 平/分层 比值 | **19.5×** | **18.8×** | **1.04×** |

这是本次测出的**最严重**的性能问题：同样的文件数，只因为塞进一个目录，Rust 版慢 19.5 倍，Go 版基本无惩罚。
根因在 `find_lrc`（见 §7.1），不是磁盘 IO（两次实验 CPU 都接近 100%、单核跑满、耗时 ∝ 文件数²）。

> 说明：本套件的「5000 首 full」夹具本身就是单目录平铺，所以 §4.1 的 `5000.首扫` ≈ 上表「1 目录 × 5000」；
> `50×100` 是对照组。真实音乐库通常是「艺人/专辑/曲目」三到四层，每目录几十个文件 —— 会落在接近 0.97 s 的那一档。

### 4.3 大库读接口（串行、每请求新建连接、n=20）

| 接口 | release 1000 首 | release 5000 首 | debug 5000 首 | Go 1000 首 | Go 5000 首 |
| --- | --- | --- | --- | --- | --- |
| `/api/tracks?limit=50` | 4.12 ms（p95 4.46） | **13.55 ms**（p95 17.85） | 22.99 ms（p95 32.92） | 1.41 ms | 6.21 ms |
| `/api/tracks?limit=500` | 11.00 ms（p95 12.37） | **20.40 ms**（p95 21.36） | 53.64 ms（p95 58.40） | 3.10 ms | 6.28 ms |
| `/api/albums` | 0.70 ms（p95 0.83） | 4.97 ms（p95 5.38） | 7.03 ms（p95 7.96） | 0.32 ms | 0.84 ms |
| `/api/search?q=` | 1.13 ms（p95 1.28） | 8.41 ms（p95 8.98） | 11.53 ms（p95 12.05） | 0.59 ms | 1.57 ms |

**关键判据**：`limit=50` → `limit=500` 只涨 51%（13.55→20.40），但库从 1000 → 5000 涨 229%（4.12→13.55）。
说明成本由**库大小**决定、与返回条数基本无关 —— 即「每请求全量克隆 + 全量排序 + 再分页」，
这正是 `Library::tracks` 的实现（§7.2）。Go 版同一接口 6.21 ms 且 limit 无关（6.21 vs 6.28），是索引式实现。

### 4.4 扫描期间读接口是否被锁阻塞

| 项 | release | debug |
| --- | --- | --- |
| 基线（静止库，50 QPS 打 `/api/tracks`） | p50 13.804 / p95 17.778 ms | p50 21.646 / p95 33.631 ms |
| 全扫期间（force 扫描 + 50 QPS） | **p50 12.022 / p95 17.636** ms（RSS 22.62 MB，CPU 148.3%） | p50 21.090 / p95 33.326 ms |
| 结论 | **没有被锁阻塞**（p95 甚至略降，因为热数据已在页缓存） | 同 |

两版都确认：扫描线程与查询路径之间没有长期持锁。代价是扫描占满一整个核（CPU 99~102%），
在 8 核机器上也就是 1/8 的机器资源。

---

## 5. API 并发（5000 首库，每档 5 s，含 0.5 s 预热不计）

`tracks50` = `/api/tracks?limit=50`；`cover` = `/api/cover/{key}`；`stream_range` = `/api/stream/<id>` + `Range: bytes=0-`。

### 5.1 release

| QPS | tracks50 p50 / p95 / p99 | CPU | RSS | cover p50 | stream_range p50 |
| --- | --- | --- | --- | --- | --- |
| 20 | 13.17 / 24.91 / 36.62 ms | 23.6% | 19.71 MB | 0.75 ms | 0.80 ms |
| 50 | 12.87 / 16.33 / 22.97 ms | 54.8% | 20.96 MB | 0.57 ms | 0.66 ms |
| 100 | 17.07 / 26.18 / 30.81 ms | 151.3% | 28.75 MB | 0.60 ms | 0.78 ms |
| 200 | **12.01 / 18.04 / 23.52 ms** | 236.7% | **38.64 MB** | 0.49 ms | 0.58 ms |

### 5.2 debug

| QPS | tracks50 p50 / p95 / p99 | CPU | RSS |
| --- | --- | --- | --- |
| 20 | 25.86 / 37.90 / 42.39 ms | 48.9% | 27.56 MB |
| 50 | 25.19 / 51.86 / 65.86 ms | 125.2% | 32.34 MB |
| 100 | 28.18 / 43.26 / 52.51 ms | 247.5% | 45.78 MB |
| 200 | **35.78 / 54.89 / 75.58 ms** | **615.3%** | **76.88 MB** |

### 5.3 Go（对照）

| QPS | tracks50 p50 / p95 / p99 | CPU | RSS |
| --- | --- | --- | --- |
| 20 | 5.25 / 8.76 / 10.28 ms | 21.1% | 35.21 MB |
| 50 | 4.80 / 6.22 / 8.25 ms | 31.6% | 29.95 MB |
| 100 | 4.56 / 5.57 / 6.66 ms | 66.3% | 29.92 MB |
| 200 | 6.72 / 11.64 / 16.91 ms | 169.5% | 40.96 MB |

### 5.4 首个抖动点判定

* **release**：`tracks50` 的 p50 在 20~200 QPS 间基本平坦（12.0~17.1 ms），p95 最坏 26.2 ms，
  **200 QPS 内没有抖动**。真正的天花板是 CPU：200 QPS 吃 236.7%（≈ 11.8 ms CPU/请求），
  16 线程理论顶到 ~1350 QPS，但客户端与服务同机，再往上测的是压测脚本自己。
* **debug**：100 → 200 QPS 之间抖动明显（p95 43.3 → 54.9 ms，+27%；CPU 615%），
  **debug 构建的拐点在 100 QPS 附近**。所以「用 debug 版做容量判断」会低估 ~15 倍，必须用 release。
* `cover` / `stream_range` 全程 p50 <1 ms、CPU <10%，不是瓶颈；它们的 p99 在 20 QPS 档出现 21 ms / 13~18 ms 的尾刺，
  是冷启动连接与页缓存预热（首轮），不是稳态问题。
* 错误率：release/debug 阶梯全部 0 错误；Go 的 cover 全 404（见 §6.3 注），不计入错误率。

---

## 6. 在线链路与 LX（这批代码的重头）

测试条件：本地起 stub 源（127.0.0.1），外网源保持默认（会超时），`SY_ONLINE_DIRECT_ANY=1` 放行本机直链。
**没有压任何公网地址。**

### 6.1 搜索：首个源 vs 全部完成（release，n=5，每次换关键词避开搜索缓存）

| 指标 | p50 | p95 | 说明 |
| --- | --- | --- | --- |
| `/api/online/search`（非流式，wall） | **1391.0 ms** | 1903.9 ms | 等最慢源，被 2 s 超时封顶（stdev 462，方差大） |
| `/api/online/search/stream`（wall） | 1136.3 ms | 1151.9 ms | 客户端读到底 |
| **首个 `source` 行到达** | **156.5 ms** | 240.5 ms | 本地 stub 源先回，平均 2.0 个源 |
| **`done` 行到达（全源完成）** | 453.1 ms | 780.2 ms | 外网源在其后才吐结果 |

**结论**：流式接口的首字节是「最快那个源」的延迟（156 ms），非流式接口是「最慢那个源」的延迟（1391 ms）——
**同一批源，差 8.9 倍**。UI 用 `/stream` 就够；非流式接口只适合脚本/兼容调用。

源不可达档（外网源全部超时，仍压 5000 首库）：

| 并发 | p50 | p95 | p99 | achieved | CPU | RSS | 错误 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 10 QPS | 1087.2 ms | 1143.6 ms | 1226.4 ms | 10.0 | 7.7% | 25.35 MB | 0 |
| 25 QPS | 1178.7 ms | 1526.7 ms | 1588.3 ms | 25.0 | 22.3% | 41.77 MB | 0 |

**不会拖住 worker**：achieved 与目标 QPS 完全一致、0 错误、CPU 只有 7.7%/22.3% ——
2 s 超时是硬上限，请求不会在队列里累积。抖动来自超时源的完成时间分布（p99 1588 ms，仍在 2 s 预算内）。

### 6.2 `/api/online/preview`

| 项 | 值 |
| --- | --- |
| 1 MB 响应 p50 / p95 | 1.84 / 2.52 ms（另一轮 2.55 / 3.17 ms） |
| 吞吐（单连接串行） | 393~544 req/s |
| 语义 | **缓冲式代理**：整个响应在交给 axum 之前收完 → 首字节 ≈ 全量时间 |

本地 stub 让这个数字很好看，但语义决定了**大文件/慢上游会把 ttfb 拖到全长**：
1 MB 时 2.5 ms 无所谓，10 MB 时约 25 ms 起，弱网源会到秒级。这是结构性问题，不是常数问题。

### 6.3 LX 后端对照（node vs rquickjs）

| 指标 | node 后端（默认） | rquickjs 后端（`--features lx-rquickjs`） | 结论 |
| --- | --- | --- | --- |
| `/api/lx/status` | 0.169 ms | 0.216 ms | 持平 |
| `/api/lx/play` 冷启（第 1/2/3 次） | **106.5** / 0.3 / 0.2 ms | **9.2** / 0.4 / 0.3 ms | **rquickjs 快 11.6×**（省 97 ms） |
| `/api/lx/play` 热路径 p50 | 0.266 ms | 0.262 ms | 持平 |
| `/api/lx/search`（POST，脚本源内搜索） | 0.36 ms | 0.282 ms | 持平（两版均 `items=0`，见注） |
| 直链不可达档（单次） | 7.69 ms | 5.66 ms | 都很快：`SY_ONLINE_DIRECT_ANY=1` 下不做直链校验 |

* 注 1：`lx.search` 返回 `items=0` 是因为夹具脚本（`tools/verify/fixtures/lx_perfstub.js`）的 `search` 返回形状
  未被引擎识别为曲目列表。**不影响计时结论**（脚本已装载、宿主已调用、时间是真的），但别拿这个数字判断「搜索功能正常」。
* 注 2：同一请求在**不加** `SY_ONLINE_DIRECT_ANY=1` 时返回 400（`lx.play.cold` 早轮样本 status 400），
  这是直链校验生效的正常行为，不是 bug。
* 注 3：rquickjs 把所有 LX 调用塞进**一条专用线程**（`tingyu-lx-rquickjs`，`REPLY_TIMEOUT=60 s`），
  吞吐上限 ≈ 1 / invoke 延迟。热路径 0.26 ms → 理论上限 ~3800 invoke/s，日常够用，
  但**脚本自身阻塞（网络请求）会串行排队**，这点与 node 后端不同（node 侧是多进程/子进程模型）。

---

## 7. 瓶颈定位（函数级）

### 7.1 第一名：`find_lrc` —— 每个文件重新列举一次目录

* 位置：`rust/crates/tingyu-core/src/scan.rs:262 fn find_lrc(audio: &Path) -> String`，
  由 `scan.rs:248` 在 `scan_one` 内**每首**调用。
* 实现：`std::fs::read_dir(dir)`（`scan.rs:272`）后把**每个 entry 的名字**转小写与 `{stem}.lrc` 比较（`scan.rs:271`）。
* 成本：一个目录里 N 个文件 → N 次 `read_dir` × 每个列 N 个 entry = **O(N²)** 次目录遍历与字符串分配。
* 证据（同一批 5000 首、只改布局）：1 目录 × 5000 = **19.0 s**；50 目录 × 100 = **0.97 s**（19.5×）。
  debug 同形（21.6 s vs 1.15 s，18.8×）。Go 在完全相同的两组实验里是 2.08 s vs 2.00 s（**1.04×，无惩罚**）。
* 为什么值得改：真实库常有「合集/原声带/单曲堆」目录，几百上千首平铺并不罕见；
  这一个是**唯一**能把 5000 首首扫从 1 s 量级拖到 19 s 量级的地方。

### 7.2 第二名：`Library::tracks` —— 每请求全量克隆 + 全量排序

* 位置：`rust/crates/tingyu-server/src/domain/library.rs:89 pub fn tracks(&self, q: &TrackQuery) -> Page<Track>`。
* 链路：`self.db.visible_tracks()`（`rust/crates/tingyu-core/src/store.rs:236`，`filter(!hidden).cloned().collect()`，等于又整份复制一次；`include_hidden=true` 时走 `store.rs:231 tracks()` = `self.read().data.tracks.clone()`）
  → `items.retain(...)` → `sort_tracks(&mut items, &q.sort)` → `paginate(&items, q.limit, q.offset)`。
  即**先克隆全库、再全量过滤排序、最后才截取 50 条**。
* 证据：5000 首 p50 13.55 ms，`limit` 从 50 加到 500 只涨到 20.40 ms（+51%），
  而库从 1000 加到 5000 涨到 3.3 倍 —— 成本由库大小决定。并发档 CPU 236.7% @200 QPS ≈ 11.8 ms CPU/请求，
  与单请求 p50 同量级，说明**时间几乎全在服务端计算**（clone + 排序），不是网络。
* 同源问题：`library.rs:114 tracks_by_ids` 每次调用都 `self.db.tracks()` 建全库 `HashMap`；
  收藏/歌单/历史列表都是这条路径。
* 对照：Go 版同接口 5000 首 6.21 ms 且与 limit 无关（6.21 / 6.28），是索引式实现。

### 7.3 第三名：非流式在线搜索等最慢源

* 位置：`/api/online/search` 的聚合路径会等所有源完成（`SEARCH_TIMEOUT=2 s` / `HTTP_TIMEOUT=2 s` 封顶）；
  流式版已经把「先到先发」做出来了（首源 156 ms）。
* 代价：p50 1391 ms vs 流式首行 156.5 ms，**8.9×**。外网源不稳定时段，非流式接口会长期停在 1~2 s。

### 7.4 第四名：`preview` 的缓冲式转发

* 位置：`rust/crates/tingyu-server/src/api/online_api.rs:1108` 附近的 preview 代理。
* 语义：先把上游整个响应收进内存/缓冲区，再交给 axum 一次性写出 → 首字节等待 = 全量下载时间。
* 本地 stub 1 MB 只 1.84~2.55 ms，掩盖了问题；换成 10 MB 或慢上游就是几百毫秒~秒级。

### 7.5 第五名：LX 宿主冷启（node）

* node 后端首次 `play` 需要拉起宿主：**106.5 ms**；rquickjs 只要 **9.2 ms**（11.6×）。
  冷启只影响首播/冷启动后的第一个 LX 请求，热路径两版都是 0.26 ms。

---

## 8. 与 Go 版对照（同机、同一批请求、同一套夹具）

| 项 | Rust release | Go 1.27 | Rust/Go |
| --- | --- | --- | --- |
| 空库就绪 | 267.53 ms | 268.56 ms | 1.00× |
| 空库 RSS | 6.98 MB | 11.04 MB | **0.63×（Rust 省 37%）** |
| 1000 首首扫 | 859.78 ms | 350.01 ms | 2.46× 慢 |
| 5000 首首扫（平目录） | 18995.23 ms | 2220.36 ms | **8.56× 慢** |
| 5000 首首扫（50×100） | 972.53 ms | 1999.81 ms | **0.49×（Rust 快 2.1×）** |
| 5000 首增量 | 187.54 ms | 178.06 ms | 1.05× |
| `/api/tracks?limit=50` @5000 | 13.55 ms | 6.21 ms | 2.18× 慢 |
| `/api/tracks?limit=500` @5000 | 20.40 ms | 6.28 ms | 3.25× 慢 |
| `/api/albums` @5000 | 4.97 ms | 0.84 ms | 5.9× 慢 |
| `/api/search` @5000 | 8.41 ms | 1.57 ms | 5.4× 慢 |
| `/api/stream` + Range @200 QPS | 0.58 ms | 0.55 ms | 1.05× |
| `tracks50` @200 QPS p95 | 18.04 ms | 11.64 ms | 1.55× 慢 |
| `tracks50` @200 QPS CPU | 236.7% | 169.5% | 1.40× |
| 二进制大小 | 86.97 MB | 10.61 MB | 8.2× |

**未对照项（不编数字）**：

* `/api/cover/{key}`：Go 版同一请求 100% 404（路由/封面键字段不同），无法同口径比较。
* 在线链路与 LX：Go 版架构不同（sidecar `musicdl` + node 宿主），Rust 版是内嵌引擎，没有等价调用面。
* Go 的「扫描期间读接口」档：Go 重扫 5000 首只需 2.2 s，探针在 4 s 轮询内抓不到 `running` 态，本轮未取得数据。
* 结论层面：**Rust 版这次重写的性能账，输在「扫描的目录遍历」和「每请求全量克隆」两处实现细节，
  不是输在语言/运行时**。分层目录扫描 Rust 反而快 2.1×、流式与启动持平、RSS 省 37%。

---

## 9. 怎么重跑（一条命令）

```powershell
# 环境（本机固定）
$env:CARGO_HOME='D:\AItool\rust\cargo'; $env:RUSTUP_HOME='D:\AItool\rust\rustup'
$env:PATH="D:\AItool\rust\cargo\bin;$env:PATH"; $env:CARGO_TARGET_DIR='D:\AItool\rust\target-perf'
$env:PYTHONIOENCODING='utf-8'

# 构建（三个变体，互不干扰）
cargo build --release -p tingyu-server                      # → release
cargo build -p tingyu-server                                # → debug
cargo build --release -p tingyu-server --features lx-rquickjs --target-dir D:\AItool\rust\target-perf\rq

# 复跑：核心项（启动 / 扫描 / 目录形状 / 并发阶梯），必须先停掉自起实例
Stop-Process -Name tingyu -Force -ErrorAction SilentlyContinue
python tools\verify\perf_probe.py --bin D:\AItool\rust\target-perf\release\tingyu.exe --label release `
  --only boot,scan,shapes,ladder --lib 5000 --qps 20,50,100,200 --load-secs 5 `
  --json "$env:TEMP\tingyu-perf\perf-release.json"

# 在线 + LX（node 后端）
python tools\verify\perf_probe.py --bin D:\AItool\rust\target-perf\release\tingyu.exe --label release `
  --only online --online-n 5 --json "$env:TEMP\tingyu-perf\perf-online.json"

# 在线 + LX（rquickjs 后端）
python tools\verify\perf_probe.py --bin D:\AItool\rust\target-perf\rq\release\tingyu.exe --label rq `
  --only online --env "TINGYU_LX_BACKEND=rquickjs" --json "$env:TEMP\tingyu-perf\perf-rq.json"

# 常驻 RSS 趋势（10 分钟）
python tools\verify\perf_probe.py --bin D:\AItool\rust\target-perf\release\tingyu.exe --label release `
  --only idle --idle-min 10

# Go 对照（可选：需 go1.27+，解压 $env:TEMP/go-tree-2026-12-14.zip 后 go build）
python tools\verify\perf_probe.py --kind go --bin "$env:TEMP\tingyu-perf\tingyu-go.exe" --label go `
  --only boot,scan,shapes,ladder --lib 5000 --qps 20,50,100,200 --load-secs 5

# 清理
Remove-Item "$env:TEMP\tingyu-perf" -Recurse -Force
```

脚本输出行格式：

```
PERF|case=<名称>|p50=…|p95=…|p99=…|max=…|stdev=…|rss=…MB|cpu=…%|n=…|qps=…|achieved=…
```

要点：脚本**纯标准库**（argparse/http.client/subprocess/threading），不装任何依赖；
自己起实例（127.0.0.1 + `%TEMP%` 临时 `-data`），跑完自己收尾（含 node 宿主子进程）；
`--env` 透传环境变量（如 `SY_ONLINE_DIRECT_ANY=1`、`TINGYU_LX_BACKEND=rquickjs`）；
`--clean` 连临时夹具一起删。全量四档（boot+scan+shapes+ladder+online）约 6~7 分钟，
在线档约 30 s，idle 档按 `--idle-min` 走。

---

## 10. 结论与建议排序（只排序，不改代码）

**改哪里最划算（按「收益/改动比」降序）**

1. **`find_lrc` 加目录列表缓存**（`scan.rs:262`）：按目录记忆一次 `read_dir` 结果（`HashMap<PathBuf, HashSet<String>>`，随扫描批次失效）。
   预期把平目录 5000 首从 **19 s → 1 s 量级**（对齐 50×100 档），改动 20 行以内，**收益 19×**。
2. **`Library::tracks` 去掉全量 clone**（`library.rs:89` + `store.rs:231/236`）：用 `Arc<Vec<Track>>` 快照 + 只 clone 分页切片；
   `tracks_by_ids`（`library.rs:114`）顺带建 `id → index` 映射。预期 `/api/tracks` **13.55 ms → <1 ms 级**，
   并把 200 QPS 下的 CPU 从 236.7% 压到几十 %（clone+sort 是它主要开销）。这是「并发上限」的真正来源。
3. **非流式 `/api/online/search` 改成早返回 + 后台补齐**（流式已有该能力）：预期 **1391 ms → ~160 ms**。
   顺带把 2 s 超时做成可配（800 ms 是更合理的默认）。
4. **`preview` 改真正的流式转发**（`online_api.rs:1108` 附近）：大文件 ttfb 从「全长」降到「首包」，
   本地 1 MB 看不出差别，线上慢源/大文件差别是数量级。
5. **默认 LX 后端切 rquickjs**（`--features lx-rquickjs`）：首播省 **97 ms**（106.5 → 9.2 ms），热路径不变；
   代价是所有 LX 调用走单线程串行，需配合并发上限。
6. 真机验收时若发现「大库下点开列表卡一下」，按 §4.3 先看 `/api/tracks` 的 p95，
   而不是去查磁盘/封面 —— 数据显示瓶颈在内存里的 clone+sort，不在 IO。

**发布前建议钉住的回归红线（同一台机器、release、5000 首、平目录）**

| 指标 | 当前 | 红线（超过就算退化） |
| --- | --- | --- |
| 5000 首首扫（平目录） | 19.0 s | 22 s |
| 5000 首首扫（50×100） | 0.97 s | 1.4 s |
| 5000 首增量扫 | 188 ms | 300 ms |
| `/api/tracks?limit=50` @5000 p95 | 17.85 ms | 30 ms |
| `tracks50` @200 QPS p95 | 18.04 ms | 40 ms |
| `/api/online/search/stream` 首源 p95 | 240 ms | 400 ms |
| 空库 RSS | 6.98 MB | 12 MB |

---

## 11. 附：原始数据索引

| 文件 | 内容 |
| --- | --- |
| `%TEMP%\tingyu-perf\perf-release.json` | release 全量 47 行（boot/scan/shapes/ladder/contention） |
| `%TEMP%\tingyu-perf\perf-debug.json` | debug 全量 49 行（含 online） |
| `%TEMP%\tingyu-perf\perf-go.json` | Go 对照 36 行（boot/scan/shapes/ladder） |
| `%TEMP%\tingyu-perf\perf-online.json` | release 在线 + LX（node）13 行 |
| `%TEMP%\tingyu-perf\perf-rq.json` | rquickjs 在线 + LX 13 行 |
| `%TEMP%\tingyu-perf\perf-idle.json` | 常驻 RSS 趋势 |
| `tools/verify/perf_probe.py` | 探针本体（纯标准库，`--help` 看全部开关） |
| `tools/verify/fixtures/lx_perfstub.js` | LX 夹具脚本（musicUrl/lyric/search，含 deadlink 档） |

各 JSON 都有 `meta`（二进制路径/大小/时间、CPU 核数、argv）与 `results`（每行一个 case），
可直接做版本间 diff。
