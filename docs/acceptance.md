# 听屿 Rust 版端到端验收报告（原生 API / Subsonic / FNOS / 在线链路）

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。

> **最新（t163：数值型设置键的边界/越界往返，debug `tingyu.exe` 35,270,656 B / mtime 2026-12-16 11:57:20，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`-SkipBuild`）**：
> `TOTAL=182 PASS=177 FAIL=0 SKIP=5 RETRIED=0 FLAKY_FAIL=0`（59.9s）→ **`RESULT: PASS`**。新增 `settings` 组 **15 行**（§3.15）：5 个数值键 ×「合法边界值往返（min 与 max 各写一次、都要 200 且 `GET /api/settings` 回读一致）」+「两个越界值各 400 且 message **逐字**带中文原因」。`GIT_DIRTY_COUNT=8`。
>
> **前一轮（t162：设置项枚举往返进默认断言，debug `tingyu.exe` 35,188,736 B / mtime 2026-12-16 11:23:57）**：
> `TOTAL=167 PASS=162 FAIL=0 SKIP=5 RETRIED=0 FLAKY_FAIL=0`（64.3s）→ **`RESULT: PASS`**。新增 `settings` 组 **18 行**（§3.14，9 个枚举键 ×「合法值往返」+「非法值被拒」）：合法值 `PUT /api/settings` → 200 且 `GET /api/settings` 回读一致；非法值 → 400 且 message **逐字**含该键的中文原因——`deleteMode=trash`、`previewQuality=flac`、`lyricPrefer=local` 这三个正是今晚前端踩过的值，现在传错会直接红。`GIT_DIRTY_COUNT=2`。
>
> **前一轮（2026-12-15 15:29 出货件：`target\release\tingyu.exe` 9,766,912 B / mtime 2026-12-15 15:46:45 / sha256[:16] `3E499EBD6BC97DD8`，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`-SkipBuild`）**：
> `TOTAL=149 PASS=143 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（67.8s）→ **`RESULT: PASS`**；`web-meta` 组 `[PASS] 内嵌 dist == 磁盘 dist`（`index 14,499 / 34FCA1C177530844`、`js 54,799 / CE6BD94159BC2E7B`、`wasm 2,488,915 / 1BF1CAB65EA55227`，`trunk build --release` 15:43:12）；`PURITY|files=55|handlers=207|hits=0`；`cargo test -p tingyu-server` **336 passed / 0 failed / 4 ignored**；`cargo build --release -p tingyu-server` **0 warning**。
> 这一版包含白天追加的 t120–t144（鉴权外壳、占位图、歌词双行与偏移、搜索历史、移动端、睡眠定时、首页三段、下载中心全局控件、曲库导出/导入、设置页重排与内联错误、Blob 预取、`/api/tracks` 序列化 19.36→6.90ms 且响应体逐字节不变）。逐项见 `docs/ui-acceptance-2026-12-15.md` §十。
>
> **前一轮（t136：LX 码率判据进默认断言，`tingyu.exe` 136,156,672 B / mtime 2026-12-15 11:19:05，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`-SkipBuild`）**：
> `TOTAL=149 PASS=143 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（80.2s）→ **`RESULT: PASS`**；`web-meta` 组 `[PASS]`（wasm `df7cc31e49a3` / index `94314e0c8833` / js `0bf8897d2d37` 三行逐项相等）、`PURITY|files=52|handlers=178|hits=0`、`GIT_DIRTY_COUNT=15`。新增 `lx` 组 6 行（§3.13）：导入合成脚本→启用→宿主启动→`/api/lx/play` 越过查源→**命中码率判据**，实测 `message=取链失败：kbps-stub [kw] LX 直链码率 12kbps < 门槛 64kbps（整首 3600 秒，多半是试听片段；如需「能听就行」把 SY_PREVIEW_MIN_KBPS 设为 0）`——这是 t117 `preview_verdict` 第一次有**端点层**证据。同一改动的早一轮（`EXE_BYTES=131891200`、mtime 10:48:40、`RETRIED=1`）数字同为 `149/143/0/6`。
>
> **中途一次 FAIL 及其原因（t136 记录，别再误判）**：夹在中间的第三轮曾出现 `[FAIL] dist 内嵌 dist == 磁盘 dist（web-meta）`，三行 sha 全不一致（磁盘 `df7cc31e49a3/94314e0c8833/0bf8897d2d37` vs 内嵌 `6e7f209b06b7/7af21425ee66/4ebcf4e66666`）——那是**队友在跑期间重建了 dist**，而 exe 还是 10:48 那一版；`cargo build -p tingyu-server` 重嵌后同一条即 PASS。这条 FAIL 是闸门在正常工作，不是断言写错。
>
> **前一轮（t113：release 前端 + 重建 exe 的交付验收，`tingyu.exe` 29,645,312 B / mtime 2026-12-15 08:42:34，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`-SkipBuild`）**：
> `TOTAL=144 PASS=138 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（56.7s）→ **`RESULT: PASS`**；`web-meta` 组 `[PASS] 内嵌 dist == 磁盘 dist`（wasm `999a80ab4c45` / index `6122f2e66eaf` / js `2b9cb899058f` 三行逐项相等），`PURITY|files=52|handlers=178|hits=0`，`EXE_BYTES=29645312`、`EXE_MTIME=2026-12-15 08:42:34`、`GIT_DIRTY_COUNT=0`。
> dist 三项：`index.html` 14,099 B / `6122F2E66EAF1576`、`tingyu-web.js` 52,656 B / `2B9CB899058F80D7`、`tingyu-web_bg.wasm` 2,170,739 B / `999A80AB4C453243`；`GET /` 与 `GET /tingyu-web.js` 的 content-length 与服务端 web-meta 一致。exe 由昨夜的 119,785,984 B（内嵌 ~92 MB dev 包）降到 29,645,312 B——这个体积落差就是"换成了 release 前端"的物证（release wasm 2,170,739 vs dev 92,309,914 vs 上一版 release 2,162,430）。
> **同一轮之后的补丁轮（对比度修复，captain 亲自跑）**：真实缺陷只有深色档 **2.78:1**——`.btn.danger` 当时 `background: var(--signal)`，深色档 `--signal:#ff6b6b` 配白字不足；浅色档 `--signal:#d70015` 配白字 **5.38:1**，改前改后都达标、并未变差。上一版误记的 3.55 / 3.41 来自「白字压旧 `--signal-fill:#ff3b30/#ff453a`」，该 token 当时零消费者、**从未在该按钮上渲染过**。修法：把 `.btn.danger` 的实心底改指 `--signal-fill`（浅 `#d70015` → 5.38:1 不变、深 `#c62828` → 5.62:1），并删掉零消费者的 `--ink-3`；`trunk build --release` + `cargo build --release -p tingyu-server` 后 `target\release\tingyu.exe` **8,607,232 B @09:16:57**，`run-e2e.ps1 -SkipBuild -Exe …\release\tingyu.exe` → `TOTAL=144 PASS=138 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（58.2s）、`RESULT: PASS`，`PURITY|files=52|handlers=178|hits=0`、`cargo test -p tingyu-server` 287 passed（该构建时的数字；t124 落地后为 291）。同 exe 的 web-meta `bytes=2,434,088`、`builtAt=2026-12-15T01:14:33Z`。
> **被取代的一次构建（不是出货件）**：对比度修复**之前**的 `cargo build --release -p tingyu-server` 产出 `target\release\tingyu.exe` **8,607,232 B / mtime 2026-12-15 09:04:33**（与修复后字节数巧合相同，但内嵌的是旧 CSS：`bytes=2,433,981`、旧 sha），`run-e2e.ps1 -SkipBuild` → `TOTAL=144 PASS=138 FAIL=0 SKIP=6`（57.3s）同样 PASS。两个 mtime 是两个不同的 exe，出货请用 **09:16:57** 那个。debug 29.6 MB / release 8.6 MB 的差别是调试信息与未优化代码。
>
> **前一轮（t97：SSRF 9 条 + SVG/声明说谎 4 条进默认断言，`tingyu.exe` 112,138,240 B / mtime 2026-12-15 03:44:56，全量构建，`BUILD_TARGET_DIR=D:\AItool\rust\target`）**：
> `TOTAL=142 PASS=136 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（56.9s）→ **`RESULT: PASS`**；同日 `-SkipBuild`（112,105,472 B @03:31:17）同为 `142/136/0/6`（57.0s）。
> 比 t91 的 129 多 **13 行** = §3.10 的 SSRF 9 条（全部打本机、**不走 `net_assert`**：回环直连 / 十进制 / 八进制 / 云元数据 / `file://` / `gopher://` / 白名单放行仍拒 / 本机 `302→内网` 被前置拦截 / 公网 `302` 不跟随）+ §3.11 的 SVG 与「声明说谎」4 条（上游 svg → 502 / 同源位图正例 200 `image/png`+`private` / 声明 `image/png` 而字节非位图 → 200 + 位图 CT + `nosniff` / 本地上传 svg 封面 → `image/svg+xml`+`nosniff`+CSP `sandbox`）。
> **同一批断言在 t92 落地前的旧 exe（112,038,400 B @02:23:57）上是 7 条红**：`http://127.0.0.1:<自身端口>/healthz` **直接 200** 且回 `{"code":0,"data":{"ok":true,…}}`、元数据请求 502 且 body 带 `error sending request for url (http://169.254.169.254/…)`（P3 端口 oracle）。既证明断言会红，也说明 `-SkipBuild` 撞上陈旧二进制时 SSRF 是敞开的——判读与处置见 §10.14。
>
> **前一轮（t81：t76/t77 修好后复验 + 纯净度进默认流程，`tingyu.exe` 111,974,400 B / mtime 2026-12-15 01:39:05，全量构建，`BUILD_TARGET_DIR=D:\AItool\rust\target`）**：
> `TOTAL=128 PASS=122 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（54.9s）→ **`RESULT: PASS`**，`PURITY|files=50|handlers=168|hits=0`，`UIPROBE|PASS|clicks=10 posts=10 codes=200×10 flips=10/10 panics=0 favs=0→2 dom=2`。
> 两轮一致：`-SkipBuild -UiProbe` 复跑同为 `128/122/0/6`（56.3s）、`favs=0→2 dom=2`；`-SkipPurity` 时 `128/121/0/7`（多 1 条 SKIP）。TOTAL 比 t78 少 1 行**不是掉断言**：`dist` 组里的 `exe-vs-dist 时间戳` 只在 exe 早于 dist 时出现（`-SkipBuild` 才会撞上），这次 exe 01:39 > dist 01:17，该行自然不出现；`dist` 仍 5 行 + `purity` 1 行。
> t67 报的那条真缺陷已关闭：`POST /api/favorite {"on":true,"trackId":"…"}` 现在 10/10 回 200（t76 补 alias），并且服务端**真的落库**——探针把计数 fetch 补上 `Authorization: Bearer <localStorage.ty_token>` 后读回 `favs=0→2`、DOM `aria-pressed=true` 也是 2，两者对账一致（改之前这个计数恒为 0，是**探针自己瞎**，不是产品没落库，详见 §12.2）。
>
> **前一轮（t78 包完整性闸门落地，`tingyu.exe` 111,435,776 B / mtime 2026-12-15 00:12:39，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`-SkipBuild`）**：
> `TOTAL=129 PASS=123 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（57.7s）→ **`RESULT: PASS`**。新增 7 行：`dist` 6 行（index 存在 / 引用资源齐全 12 个 / build-stamp 缺失记 SKIP / SRI 2 个匹配 / src-vs-dist 只 WARN / exe-vs-dist 只 WARN）+ `purity` 1 行（`files=50 handlers=168 hits=0`）。**mtime 只出 WARN，不进 FAIL**——判据与实证见 §10.11 ⑥、§3.9。
>
> **前一轮（t66 半开连接真断言落地，`tingyu.exe` 111,393,792 B / mtime 2026-12-14 23:18:06，`BUILD_TARGET_DIR=D:\AItool\rust\target`、服务端带 `SY_ONLINE_DIRECT_HOSTS=httpbin.org,127.0.0.1`）**：
> `TOTAL=121 PASS=116 FAIL=0 SKIP=5 RETRIED=2 FLAKY_FAIL=0`（105.0s）→ **`RESULT: PASS`**。§3.8 新增的三条本机慢源断言全部 PASS：半开连接（`/silent` 连上不回头）**30.0s 回 504**、慢流对照（`/drip` 1KB/2s）8s 收到 5120 B **未被误杀**、快源对照（`/fast`）`200 + 4096 B`。`RETRIED=2` 全部来自外网断言（httpbin 抖动），本地三条零重试。
>
> **同一天更早的一轮（t66 首测，22:31:13 构建）是 `121/114/2/5` FAIL**：当时半开连接回 **502**（`试听取流失败：error sending request`）而不是 504——t69 把 `Timeout` 单独成类后本项转绿，修复与取证见 §10.13。
>
> **同一构建的复跑波动（按 §10.11 读）**：`121/116/0/5 PASS`（105.0s）→ `121/113/2/6 FAIL`（95.9s，`RETRIED=4 FLAKY_FAIL=2`，网易/酷我外网超时把 chart/meta 拖红）→ `120/114/0/6 PASS`（97.9s）。**三条本机慢源断言在三轮里全绿**（504 / 30.0s、drip 5120 B、fast 4096 B），红的那两条每次都是外网源不可达——判据仍按 §10.11：先看 `SKIP`/`FLAKY_FAIL` 是否同步变大。
>
> **前一轮（t56 错误码修好后复验，22:07:29 构建 · 112,190,976 B）**：`TOTAL=115 PASS=109 FAIL=0 SKIP=6 RETRIED=1 FLAKY_FAIL=0`（73.3s）→ `RESULT: PASS`；复跑 `115/109/0/6 RETRIED=0`（48.7s）。§3.8 的 6 条上游错误码断言当时 5 PASS + 1 SKIP，日志「伪 502」噪音 10 → 0 行。
>
> **前一轮（t47 官方跑，默认 target，2026-12-14 20:01:40 构建）**：`TOTAL=102 PASS=98 FAIL=0 SKIP=4 RETRIED=0 FLAKY_FAIL=0`（24.8s）→ `RESULT: PASS`，`BUILD_TARGET_DIR=D:\AItool\rust\target`、`EXE_BYTES=107,440,128`、`GIT_DIRTY_COUNT=66`；t37 两次（19:18:23 / 19:29:26）同为 `102/98/0/4`。
>
> **历史（t33 收口，2026-12-14 18:28:27 构建 · 106,514,432 B）**：`TOTAL=97 PASS=92 FAIL=0 SKIP=5`（23.7s），`GIT_DIRTY_COUNT=48`。
> **本报告正文（§3/§4/§6）的逐项证据取自 t33 打开时的基线（2026-12-14 18:11:54 构建 · 106,402,304 B）**：`TOTAL=65 PASS=63 FAIL=0 SKIP=2`（25.8s，port 63441）。两次之间 `TOTAL 65→97` 全是 t28/t29 在飞任务把 FNOS 详情/批量、馆藏类端点补进脚本所致，**没有一条原有断言回退**（FAIL 仍为 0）。
> SKIP 由 2 → 5：t28 新并入的行里有 4 条按素材缺席记 SKIP（`cover (源站封面地址)`、`playlist/detail`、`playlist/batch-detail`、`shared-library/detail`），同时原先「外部下载任务」那条 SKIP 在本轮不再出现（下载队列断言改写成了本地可控形状），因此净增 3。逐条原因见 §4。
> 文中其他 `TOTAL=47 / 59 / 61` 一律是**历史快照**（对应当时的断言集与构建），不再代表当前代码；历史 3 个 FAIL（封面 MIME、`cover?size`、`/api/online/setup`）已在 t9/t10 修复并转 PASS，F4 已在 t15 修复（见 §5.2），已知限制与设计取舍见 §10。

- 验收对象：`tingyu-server`（Rust 全量重写）worktree 当前状态，HEAD = `3bfb1a0`
- 源码快照（基线运行前后一致）：`git status --porcelain` = **48 行**（工作区未提交项，含本轮的 docs/tools 改动）；关键源码 mtime 均早于 exe 的 18:11:54 构建时间
- 验收工具：`tools/verify/run-e2e.ps1`（一键构建 + 起停服务）+ `tools/verify/e2e_acceptance.py`（断言矩阵：t33 打开时 65 条 → 收口 97 条 → t37 复核 102 条）
- 结论：**RESULT: PASS** —— 在线搜索/取链/歌词/封面/榜单/设置自检、曲库扫描、Subsonic、FNOS 全部 PASS；启动日志 0 panic / 0 ERROR。
- 与脚本输出一致：本报告逐项数据取自 2026-12-14 18:11:54 那次完整运行，`TOTAL=65 PASS=63 FAIL=0 SKIP=2`（2 条 SKIP：无内嵌封面的合成 WAV、外部下载任务，见 §4）。

---

## 1. 环境

| 项 | 值 |
| --- | --- |
| OS | Windows 10 IoT 企业版 LTSC 10.0.19045 |
| CPU | AMD Ryzen 7 5800H with Radeon Graphics |
| PowerShell | 7.7.1 |
| Python | 3.12.14（`python`，纯标准库，无第三方依赖） |
| Rust | rustc / cargo 1.100.1（`CARGO_HOME=D:\AItool\rust\cargo`，离线构建） |
| 被测二进制 | 基线 `D:\AItool\rust\target\debug\tingyu.exe`，**106,402,304 B**，mtime **2026-12-14 18:11:54**；收口复跑时已被并行成员重构建为 **106,514,432 B**，mtime **18:28:27** |
| 构建结果 | 默认 target 未被占用 → `BUILD_REUSED=default`，`cargo build -p tingyu-server --offline` 0 error（warning 仍为 never used / unused variable 一类，无新增 error） |
| 外部网络 | 可达（`https://music.163.com/` → 200） |
| 隔离方式 | 每次运行新建临时 `data` + 临时 `music` 根 + 随机空闲回环端口（本次 63441），跑完 kill 进程并删除目录 |

> 复验提示：本报告对应 **2026-12-14 18:11:54** 那次构建。源码仍在并行改动，任何 `.rs` 变更后都必须重跑 `pwsh -NoProfile -File tools\verify\run-e2e.ps1` 才算复验。文中行号已按该版本源码逐条校正过（见 §5.1/§5.2），但源码还会继续漂移——**认符号名，行号只作导航**。

---

## 2. 一键运行

```powershell
# 全流程：构建 + 验收（首次约 46s：构建 15~22s + 验收 23~26s）
pwsh -NoProfile -File tools\verify\run-e2e.ps1

# ① 日常推荐：显式指定共享构建目录，永远不跟别人的 exe 抢
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -BuildDir D:\AItool\rust\target-e2e-shared

# ② 并发场景：默认目录被占时脚本自动落到同一个共享目录（不产生时间戳目录、不杀别人进程）
pwsh -NoProfile -File tools\verify\run-e2e.ps1

# 复用已构建的 exe（改脚本后调试用）
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild

# 保留临时目录与日志（排障用）
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -KeepTemp

# 唯一会删东西的开关：先 DryRun 看清单，再真删（只认 target-e2e-YYYYMMDD-HHMMSS）
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -CleanStale -DryRun
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -CleanStale
```

参数：`-Exe`（默认 `D:\AItool\rust\target\debug\tingyu.exe`）、`-BuildDir`（强制 `CARGO_TARGET_DIR`）、`-Port`（默认 0 = 随机空闲端口）、`-SkipBuild`、`-CleanStale`、`-KeepTemp`、`-BootTimeoutSec`（默认 45）、`-Python`（默认 `python`）。

**构建目录约定（三条，按优先级）**：`-BuildDir` 显式指定 → 默认 `D:\AItool\rust\target`（未被占用时）→ 固定共享目录 `D:\AItool\rust\target-e2e-shared`（自动创建并**复用**，首次全量编译约 100s / 2.0 GB，之后 `cargo build` 0.28s 直接复用）。日志用 `BUILD_REUSED=default|explicit|shared|first` 区分「首次编译」与「复用」，用 `BUILD_SWITCHED=` 记录为什么要切。

脚本行为（与 `docs/fnos.md` 第 5 节一致）：

1. `cargo build -p tingyu-server --offline`（`CARGO_HOME` / `RUSTUP_HOME` / `PATH` 由脚本注入）；
2. **exe 占用预检**：`FileShare.None` 独占打开 + `Get-Process tingyu` 的 `Path` 比对双判据；被占用时不报错、不停别人的进程，而是切到固定共享目录 `target-e2e-shared` 构建（否则 cargo 会以 `os error 5` 失败）；
3. `python e2e_acceptance.py prepare --music-dir <tmp>\music` 用 `wave` 现场合成 3 个 1 秒静音 WAV（含中文文件名与两级专辑目录，用于验证扫描/标签回填）；
4. `tingyu.exe -data <tmp>\data -addr 127.0.0.1:<port> -music <tmp>\music`，stdout/stderr 重定向到临时文件（`PYTHONIOENCODING=utf-8`，避免中文乱码）；
5. 轮询 `/healthz` 至 200（实测 0.0s 就绪）；
6. `python e2e_acceptance.py run --base-url ... --log stderr.log --log stdout.log --json-out result.json`；
7. `finally` 中 `taskkill /T /F` 兜底 kill，未加 `-KeepTemp` 时删除临时目录；
8. 末尾打印 `RESULT: PASS/FAIL`，退出码 = 0/1（**有 FAIL 即非零，CI 可直接用**）。

结果产物（`-KeepTemp` 时保留）：`result.json`（`base_url` / `generated_at` / `counts{PASS,FAIL,SKIP}` / `rows[{area,name,status,http,detail}]`）、`stderr.log`（服务日志）、`stdout.log`、`data\`（`library.json`、`fnos-cred.json`）。

---

## 3. 断言矩阵与逐项结果（t11 快照 47 条 → t33 基线 65 条 → 收口 97 条 → t37/t47 复核 102 条 → t56 复验 115 条 → t66 121 条 → t78 包完整性闸门 129 条 → t81 纯净度并入默认 128 条 → t91 恒定行 129 条 → t97 SSRF 9 条 138 条 → t97 追加 SVG 4 条 142 条 → t113 release 交付 144 条 → t136 LX 码率判据 6 条 149 条 → t162 设置项枚举 18 条 167 条 → t163 数值键 15 条 182 条）

标记：**PASS** 契约满足；**FAIL** 契约被违反；**SKIP** 环境/素材不具备（原因见第 4 节）。

**t11 快照**分域计数：`boot` 1 + `native` 30 + `subsonic` 4 + `fnos` 9 + `log` 3 = **47**（PASS 45 / SKIP 2 / FAIL 0）。

**t33 基线（2026-12-14 18:11:54 构建）**：**65 条**，`PASS 63 / SKIP 2 / FAIL 0`。
**收口复跑（18:28:27 构建，同一脚本，t28 已把 FNOS 详情/批量补进矩阵）**：**97 条**，`PASS 92 / SKIP 5 / FAIL 0`，`RETRIED=0 FLAKY_FAIL=0`。

**t37 独立复核（两次跑，19:18:23 / 19:29:26 构建，共享目录）**：**102 条**，`PASS 98 / SKIP 4 / FAIL 0`，`RETRIED=0 FLAKY_FAIL=0`（24.3s / 24.2s）。4 条 SKIP 与 18:28 那次同源（`online/cover` 源站未给地址、合成 WAV 无内嵌封面、素材无歌单 → `playlist/{detail,batch-detail}`），它比 18:28 少 1 条是因为 `shared-library/detail` 这次有了共享库转 PASS，不是断言被删。
**t47 官方跑（20:01:40 构建，默认 target，未切 `-BuildDir`）**：**102 条**，`PASS 98 / SKIP 4 / FAIL 0`（24.8s），`EXE_BYTES=107,440,128`、`GIT_DIRTY_COUNT=66`；三次 `TOTAL=` 与 SKIP 集合完全一致。
下表 3.1~3.6 保留 t11 的 47 条骨架（逐项证据仍然有效），t18 / t23 / t24 / t28 追加的行见 **3.7**；断言总数仍在随 t28 / t29 增长，**以脚本实际输出的 `TOTAL=` 为准**。

### 3.1 启动与鉴权（boot / native，6 条）

| 断言 | HTTP | 关键证据 | 结论 |
| --- | --- | --- | --- |
| 服务就绪 `/healthz` | 200 | 0.0s 内就绪 | PASS |
| `POST /api/auth/login`（`{username,pw}`） | 200 | `code=0 user=admin admin=True token_len=64` | PASS |
| `GET /healthz` | 200 | `{"code":0,"data":{"ok":true,"time":…},"message":"ok"}` | PASS |
| `GET /api/online/status` | 200 | `backend=tingyu-core configured=True healthy=True lxEnabled=False` | PASS |
| `GET /api/online/health` | 200 | `backend=tingyu-core sources=5` | PASS |
| `GET /api/online/status` 无凭证 | 401 | `{"code":401,"message":"未登录或登录已过期"}` | PASS |

说明：`/api/online/*` 均需登录（`Authorization: Bearer`）。就绪探针用 `/healthz`（无鉴权）——`/api/health` 该路由不存在，`/api/online/health` 需鉴权。

### 3.2 在线链路（native，22 条）

| 断言 | HTTP | 关键证据 | 结论 |
| --- | --- | --- | --- |
| `GET /api/online/search?q=周杰伦 晴天&limit=8` | 200 | `items=2 total=2 partial=False errors=0` | PASS |
| 搜索结果字段与前端对齐 | 200 | 首条 keys = `album,cover,duration,duration_s,ext,has_lyric,id,name,quality,qualityDegraded,singer,size`，missing=`[]` | PASS |
| `GET /api/online/url` 缺 `source` | 400 | `{"code":400,"message":"缺少 source 或 id"}` | PASS |
| `GET /api/online/url?source=netease&id=…` | 200 | `url=http://m801.music.126.net/…`（真实直链） | PASS |
| `GET /api/online/lyric` 缺 `name` | 400 | `{"code":400,"message":"缺少 name"}` | PASS |
| `GET /api/online/lyric?source=netease&name=…` | 200 | `has_lyric=True len=1471` | PASS |
| `GET /api/online/cover?id=netease:…`（源站封面地址） | 400 | `{"code":400,"message":"源站没有给出封面地址"}` | SKIP（源数据缺失，见 §4） |
| `GET /api/online/cover?id=<https 直链>` | 200 | `content-type=image/png bytes=6617` | PASS |
| 封面 MIME 与实际字节一致 | 200 | 字节嗅探=`image/png`，响应头=`image/png`（**原 F1 已修**） | PASS |
| `GET /api/online/cover?id=<https 直链>&size=300` | 200 | `content-type=image/png bytes=6617`（**原 F2 已修**） | PASS |
| `GET /api/online/cover?id=搜索结果&size=300`（新增，t11） | 200 | `via=source:name\|singer source=kuwo content-type=image/jpeg 字节嗅探=image/jpeg bytes=5170 x-cover-size-applied=none` | PASS |
| `GET /api/online/charts?type=hot&limit=10` | 200 | `items=15 count=15`（本地榜单目录） | PASS |
| `GET /api/online/artists?q=周杰伦` | 200 | `artists=30` | PASS |
| `GET /api/online/playlist/search?q=…&limit=6&source=wy` | 200 | `items=0`（形状正确，当日无命中） | PASS |
| `GET /api/online/chart?source=netease&id=3778678&fresh=1` | 200 | `items=357` | PASS |
| `GET /api/online/resolve?source=netease&id=…&quality=320k` | 200 | `ext=mp3 quality=320k url=http://m801.music.126.net/…` | PASS |
| `POST /api/online/meta`（items 对象数组） | 200 | `duration=270 size=10831725` | PASS |
| `GET /api/online/setup`（前端设置页调用） | 200 | 返回 `{ready,sources,scripts,host,missing,hints}`（**原 F3 已修**） | PASS |
| `GET /api/online/setup` 自检形状（新增，t11） | 200 | `ready=False sources=4 scripts=0 missing=2 hints=3` | PASS |
| `POST /api/online/setup/install`（新增，t11） | 200 | `installed=0 skipped=3 reason=skipped 里的项属于可选/人工步骤…` | PASS |
| `GET /api/lx/scripts` | 200 | `scripts=0 backend=node host={base:"",canStart:true,running:false,reason:"宿主是懒启动的：第一次取链时自动拉起"}` | PASS |
| `GET /api/lx/status` | 200 | `enabled=False note=洛雪源未配置` | PASS |

补充契约事实（脚本据此断言，避免误判）：
- `/api/online/search` 的 `data` 是 `{items,errors,cached,elapsed_ms,raw,deduped,total,partial}`，**数组键是 `items`**（不是 `tracks`）；`/api/online/charts` 的 `data` 是 `{count,items}`；`/api/lx/scripts` 的 `data` 是**对象**，`scripts` 才是数组。
- 取链/取词/取封面按「多候选、多入口逐个试」判定：单源失效（`kugou: no playable url for …`、`kuwo: no lyric api`）不再被误判为 SKIP/FAIL。封面三条入口：`source:id` → 搜索返回的 `item.cover` 直链 → `source:name|singer`。

### 3.3 曲库与扫描（native，3 条）

| 断言 | HTTP | 关键证据 | 结论 |
| --- | --- | --- | --- |
| `GET /api/track/list` | 200 | `items=3 total=3`（3 个合成 WAV 全部入库） | PASS |
| 扫描后曲目字段自洽 | 200 | `title=第三首验收曲目 format=wav duration=1`（文件名回填 + 时长解析生效） | PASS |
| `GET /api/album/list` | 200 | `items=2`（目录分组正确：`验收歌手` / `另一位歌手`） | PASS |

### 3.4 Subsonic 兼容层（4 条）

| 断言 | HTTP | 关键证据 | 结论 |
| --- | --- | --- | --- |
| `GET /rest/ping.view?u=admin&p=admin&v=1.16.1&c=test&f=json` | 200 | `status=ok version=1.16.1 type=tingyu` | PASS |
| `GET /rest/getAlbumList2.view?type=newest`（JSON） | 200 | `status=ok albums=2` | PASS |
| `GET /rest/getAlbumList2.view`（XML） | 200 | `<?xml version="1.0" encoding="UTF-8"?> … status="ok" version="1.16.1" type="tingyu"` | PASS |
| `GET /rest/getScanStatus.view` | 200 | `status=ok scanning=False` | PASS |

未使用 `getMusicDirectory`：Rust 版 dispatch 未实现该方法（会落到「方法未实现」），故按任务允许的替代项改用 `getAlbumList2`。

### 3.5 FNOS（飞牛）兼容层（9 条）

口令流程按 `docs/fnos.md` 第 5 节：`POST /music/api/v1/user/password-login`，body `{username, password: sha256hex(明文), deviceId}`。

| 断言 | HTTP | 关键证据 | 结论 |
| --- | --- | --- | --- |
| `POST …/user/password-login`（口令 SHA-256 十六进制） | 200 | `code=0 token_len=64 set-cookie=True` | PASS |
| `GET …/track/list`（`Cookie: music-token=…`） | 200 | `code=0 list=3` | PASS |
| `track/list` 字段与飞牛客户端对齐 | 200 | `guid=d761c5519011dbb9 title=第三首验收曲目 duration=1` | PASS |
| `GET …/track/metadata?guid=…`（详情） | 200 | `code=0 guid=d761c5519011dbb9` 回显一致 | PASS |
| `GET …/track/stream?guid=…`（Range 0-1023） | **206** | `content-range=bytes 0-1023/16044 content-type=audio/wav bytes=1024` | PASS |
| `GET …/static/cover?coverId=track_…&size=800` | 200 | `{"code":404,"data":null,"msg":"cover not found"}` | SKIP（素材无内嵌封面，见 §4） |
| `GET …/album/list` | 200 | `code=0 list=2` | PASS |
| `GET …/lyric/list` | 200 | `code=0 list=0`（合成 WAV 无歌词，形状正确） | PASS |
| `GET …/track/list` 无 Cookie | 200 | `code=401 msg=invalid token`（envelope 约定：HTTP 恒 200） | PASS |

### 3.6 启动日志（log，3 条）

| 断言 | 证据 | 结论 |
| --- | --- | --- |
| 无 panic | 0 行命中 | PASS |
| 无 ERROR 级日志（排除本轮主动触发的上游 4xx/5xx） | `ERROR=3`，其中**主动触发**的上游失败 3 行（502=1 / 504=2），`unexpected=0` | PASS（t66 起口径见下） |
| 启动横幅/监听成功 | `INFO 听屿 0.1.0 已启动：http://127.0.0.1:50010` | PASS |

> **口径变化（t66）**：本节原来要求「ERROR 行数 = 0」。但 §3.8 的 errcode 断言会**故意**把上游打坏（httpbin 不可达、慢源超时、上游 404），服务端如实把这些 5xx 记 ERROR 是正确行为，不该算验收失败。现在只把**非** `response failed classification=Status code: 4xx/5xx` 的 ERROR 判失败（DB/IO/未分类仍在监控内），detail 里分别打印 `502=n / 504=n / unexpected=n`；原来那条「伪 502 噪音 ≤3 行」保留，专门盯「4xx 被折成 502」的老毛病。

### 3.7 本轮追加的断言（t18 / t23 / t24，t11 之后新增 18 条）

> 这一节补上「47 → 65」的差额来源，逐条给证据形状；`t28`（FNOS 详情/批量）与 `t29`（Go 遗留前缀）还会继续追加，届时以脚本输出为准。

| # | 域 | 断言 | 关键证据 | 结论 |
| --- | --- | --- | --- | --- |
| 1 | fnos | `GET /music/api/v1/initialization/state`（公开） | `code=0 initialized=True state=ready serverVersion=1.9.9` | PASS |
| 2 | fnos | `GET /music/api/v1/sys/config`（公开，能力表 + 版本块） | `code=0 capabilities=dict config.serverVersion=1.9.9` | PASS |
| 3 | fnos | `GET /music/api/v1/sys/info`（公开，关于页版本） | `code=0 serverVersion=1.9.9 server_version=1.9.9 system.name=fnOS` | PASS |
| 4 | fnos | `GET /api/v1/check-update`（顶层，无 `/music`） | `code=0 hasUpdate=False latestVersion=1.9.9` | PASS |
| 5 | fnos | `GET /music/api/v1/check-update`（带 `/music`） | `code=0 needUpdate=False updateType=0` | PASS |
| 6 | fnos | 信封 `msg` 逐字对齐 Go `compat.go:182`（t23） | `/track/list` `/sys/config` `/api/v1/check-update` 三族群均 `code=0 msg='ok'` | PASS |
| 7 | fnos | `GET /music/api/v1/user/me`（带 token） | `code=0 name=admin guid=8c6976e5 serverVersion=1.9.9` | PASS |
| 8 | fnos | `GET /music/api/v1/settings/server`（带 token） | `code=0 name=听屿 timezone=Asia/Shanghai capabilities=dict` | PASS |
| 9 | fnos | `POST /music/api/v1/user/check-password`（正确口令） | `code=0 data.ok=True` | PASS |
| 10 | fnos | `POST /music/api/v1/user/check-password`（错误口令） | `code=120001 msg=invalid password` | PASS |
| 11 | fnos | `GET /user/me`（无 Cookie 应 401） | `code=401 msg=invalid token` | PASS |
| 12 | fnos | `GET /settings/server`（无 Cookie 应 401） | `code=401 msg=invalid token` | PASS |
| 13 | fnos | `POST /music/api/v1/user/logout`（清 Cookie） | `code=0` + `set-cookie=music-token=; Path=/; Max-Age=0` | PASS |
| 14 | native | `GET /api/lx/status (真实宿主/脚本状态, 非假桩)`（t19） | `enabled=false` + `host{backend:node,canStart:true,…}`，HTTP 200 而非硬编码桩 | PASS |
| 15 | native | `GET /`（Leptos dist，非 Go 旧前端，t24） | 200 + 含 `/tingyu-web.js`、`modulepreload`、`type="application/wasm"`，且无 Go 旧前端标记 `__ASSET_V__` | PASS |
| 16 | native | `GET /tingyu-web_bg.wasm`（`Content-Type: application/wasm`） | 200 + `application/wasm` | PASS |
| 17 | native | `GET /tingyu-web.js`（200 + JS MIME） | 200 + `text/javascript` | PASS |

> 47 → 65 的差额：本节 17 行 + 同批落地的少量 native 兜底断言（如「在线搜索字段与前端对齐」「封面 MIME 与实际字节一致」在 t11 后被拆成独立行）。**精确清单以 `e2e_acceptance.py` 的注册顺序为准**，本表只保证账号体系/资源/状态三类新增都有对得上的证据。

### 3.8 上游错误码语义（errcode，9 条）与封面确定性断言（t56 固化，t66 补本机慢源）

> 来源：t52 审计（§10.9）定下的 7 处缺陷，t54/t55 修复后由本节断言长期守住。
> **每条同时校验状态码 + 语义头 + body**——只断言状态码会漏掉 S2「码对了但 body 是假图」那一类。
> 全部走 `net_assert`（上游抖动允许重试），判据不放宽。

| # | 断言 | 判据（三者同时成立） | 实测（`tingyu.exe` 111,393,792 B / mtime 2026-12-14 23:18:06，t66 收尾跑） |
| --- | --- | --- | --- |
| 1 | `preview 上游 416` | `416` + `content-range: bytes */N` | `416`，`content-range=bytes */1024`，`accept-ranges=bytes` |
| 2 | `preview 上游 404` | `404` 且 body 含「源站返回 404」（不许 502） | `404`，`{"code":404,"message":"源站返回 404"}` |
| 3 | `preview 上游 429` | `429`；上游带 `retry-after` 则断言该头存在 | `429`，`retry-after` 上游未带（httpbin `/status/429` 本身不带该头） |
| 4 | `proxy/image 上游 404` | `404` + `Content-Type` **不是** `image/*` + body 非空 | `404`，`content-type=text/html`，`233 B`（`<!DOCTYPE HTML … 404 Not Found`） |
| 5 | `online/cover 上游 404` | `404`（不许被 `map_err` 折成 400） | `404`，`{"code":404,"message":"封面地址在源站不存在（HTTP 404）"}` |
| 6 | `preview 半开连接(/silent 连上不回头) → 504 且 ~30s` | `504` 且耗时落在 30±5s | **PASS**：`504`，耗时 **30.0s**，`{"code":504,"message":"源站响应超时（30 秒内未返回）"}`（t69 修前为 502，见 §10.13） |
| 7 | `preview 慢流对照(/drip 1KB/2s) → 不误杀（非 504）` | `200` 且 8s 内持续收到字节 | **PASS**：`200`，8s 收到 `5,120 B`（1KB/2s），未被 30s 判死 |
| 8 | `preview 快源对照(/fast 4KB) → 200 且字节一致` | `200` 且 `bytes==4096` | **PASS**：`200`，`4,096 B`，0.02s |

> **第 6–8 条怎么来的（t66）**：原来是「固定 SKIP」，理由是外部找不到可控慢源。现在改为**脚本自带本机慢源**：`e2e_acceptance.py` 里的 `class SlowUpstream` 用 `ThreadingHTTPServer(("127.0.0.1", 0))` 起线（端口 0 系统分配，不撞端口），`run-e2e.ps1` 把 `127.0.0.1` 一并写进本次启动的 `SY_ONLINE_DIRECT_HOSTS`（只作用于该子进程，不改生产配置）。三条都走**本地断言档**（不走 `net_assert`，单次判定，不许重试掩盖）。`/silent` 连上后静默 120s、`/drip` 每 2s 吐 1KB、`/fast` 立刻吐完 4KB。
> **读 `/drip` 只读前 8s**：它声明 10 MB、实际 512 B/s，读满要 ~5.7 小时（第一版就是这么挂死的）。断言只验「持续有字节 + 没被误判 504」，验完主动 `close()`。
> **第 6 条为什么必须是 504**：`api/online_api.rs:994-1016` 自己写着「半开连接由 `read_timeout` 兜住 → 504」，`ProxyFault::into_result` 也留了 504 分支。实测不是这样，见 §10.13。
> **裁决与落地（captain 判「实现改」，判定标准不动）**：`504 Gateway Timeout` 的语义就是「网关等上游超时」，半开连接属于超时、不属于「网关坏」，所以断言**一直按 504 判**、修前如实记 FAIL（当时 `121/114/2/5`）。t69 把 `Timeout` 单独成类映 504、`message` 与 502 区分之后，本表第 6 条转 **PASS（504 / 30.0s）**。
> **仍需注意的一处**：`504` 目前**仍以 ERROR 级**写日志（`ERROR response failed classification=Status code: 504 Gateway Timeout`），t69 要求「504 记 WARN、502 才 ERROR」这半还没落地；本轮 `log` 断言因此改成「排除本轮主动触发的上游 4xx/5xx」口径（§3.6），否则会因我们自己制造的故障而误红。

**封面「搜索结果」断言的通过条件（t56 改，避免下一个人误当硬断言）**：只从搜索结果里挑 `cover` 字段**非空**的条目构造 `source:id`；`200 + image/* + 魔数一致` → PASS，`404` 且命中文案②「该源没有可用的封面地址」/③「该源不支持按 id 取封面」→ SKIP，「源里查不到这首歌」或 5xx/超时 → FAIL；本次搜索无带封面条目 → SKIP（写明条数）。**它的通过与否依赖搜索排序，因此不是硬断言**；硬约束由新增的 `GET /api/online/cover?id=kugou:最佳损友|陈奕迅` 承担——该条任何情况不许 SKIP，实测 `200 image/jpeg 16,840 B`（与 t15 基线逐字节一致）。

### 3.9 包完整性闸门（dist / purity，7 行；t78 落地）

> 位置：`check_dist_gate(ctx)` **排在 `check_native` 之前**——包不完整时，UI 类断言的「红」没有意义，先证测量对象完整。实现在 `tools/verify/dist_freshness.py`（纯标准库，可单独跑：`python tools/verify/dist_freshness.py`）。
> 判据见 §10.11 ⑥：**mtime 只 WARN**，内容级才是 FAIL。

| # | 断言 | 判据 | 实测（`tingyu.exe` 111,435,776 B / mtime 00:12:39，`-SkipBuild`） |
| --- | --- | --- | --- |
| 1 | `dist/index.html 存在` | 文件存在 | PASS |
| 2 | `index.html 引用资源齐全 (12 个)` | index.html 里 `<link rel=stylesheet\|modulepreload\|preload\|manifest\|icon>` 与 `<script src>` 指向的**本地**资源全部存在 | PASS：`css=8 js=1 wasm=1 manifest=1`（12 = 8 个 `css/*.css` + `tingyu-web.js` + `tingyu-web_bg.wasm` + `manifest.json` + `favicon.svg`；detail 只打印前四类，icon 未单列） |
| 3 | `build-stamp.json 哈希一致` | 文件存在时 `wasmSha256_16 == sha256(wasm)[:16]`；不存在 → SKIP | **SKIP**：dist 暂无 `build-stamp.json`（web 的 t82 未落地） |
| 4 | `index.html SRI 与产物一致 (2 个)` | 声明了 `integrity="sha384-…"` 的资源，其实际字节的 sha384/base64 必须相等 | PASS：`/tingyu-web.js`、`/tingyu-web_bg.wasm` 全匹配 |
| 5 | `src/** vs dist 时间戳（只 WARN）` | `src/**` 最新 mtime > dist 最新产物 → 只打 `WARN dist …`，**不进 FAIL** | PASS（`src=01:16:21` vs `dist=01:17:17`，无 WARN）；人为把 dist 全体 mtime 改旧后 → `WARN dist 可能过期（内容相同则无害）：…差 106.4 分钟`，`DIST_RESULT: PASS` |
| 6 | `exe vs dist 新旧（只读参考，不进 RESULT）` | **恒定输出一行**（t91）：exe 早于 dist → `WARN`；不早于 → `PASS(exe newer)`；无 `--exe` → `SKIP`。**三个方向都不进 RESULT**，只为让 `TOTAL` 与构建次序无关 | `PASS(exe newer)`：`exe 01:39:05 ≥ dist 01:17:17`；把 exe 副本 mtime 改到 12-14 20:00 再跑 → `WARN| exe 早于 dist（差 317.3 分钟）`、`DIST_RESULT: PASS`、整轮 `RESULT: PASS` |
| 7 | `PURITY\|hits==0` | `probe_purity_check.py --root <web src>` 的 `hits` 必须 0 | PASS：`files=50 handlers=168 hits=0` |

**为什么第 4 条（SRI）也算硬 FAIL**：index.html 声明的 `integrity` 就是「这份包必须逐字节等于这串哈希」，不一致时浏览器会**直接拒绝加载**该 js/wasm（白屏），属于真坏，不是保守判断。它同时是 stamp 落地前最靠谱的内容判据。

**自测（三条分开证，证据原文见 §10.11 ⑥）**

| 场景 | 期望 | 实测 |
| --- | --- | --- |
| 真机删掉被引用的 `dist/tingyu-web.js`（改名 2 秒后还原，sha256 前后一致） | FAIL | `[FAIL] index.html 引用资源齐全 (12 个) 缺 1 个：/tingyu-web.js(modulepreload)`；`DIST_RESULT: FAIL`（exit 1） |
| 真机写 `build-stamp.json` 的 `wasmSha256_16` 改一位（`70FA8289→00FA8289`） | FAIL | `[FAIL] build-stamp.json 哈希一致 stamp=00FA8289C211AADB 实际=70FA8289C211AADB bytes=84851794`；`DIST_RESULT: FAIL` |
| 真机只把 dist 全体 mtime 改旧（内容一字未动） | 只 WARN，RESULT 仍 PASS | `WARN dist dist 可能过期（内容相同则无害）…差 106.4 分钟` + `DIST_RESULT: PASS`（exit 0） |

`python tools/verify/dist_freshness.py --selftest` 把同三条在**临时副本**上自动跑一遍（不碰仓库 dist），另加「stamp 写对 → PASS」的前置对照：输出 6 行全 PASS、`SELFTEST_DIST_RESULT: PASS`。

### 3.10 SSRF 防护（native，9 行；t97 落地，t92 收口后的默认回归）

> 位置：`check_ssrf(ctx)`，紧跟 `check_err_semantics` 之后、`check_preview_slow` 之前（`mode_run` 的调用序列）。
> **全部打本机、一律不走 `net_assert`** —— 这几条与外网无关，外网抖动不该影响判决，也不会被重试洗白。
> 判据是「**4xx + 没拿到内网内容**」，不是「必须 400」：白名单分支（域名不在允许表）与 IP 黑名单分支（解析到回环/私网/链路本地）都算拦住，detail 里打出 message，一眼看出命中哪一道。

| # | 断言 | 判据 | 实测（`tingyu.exe` 112,097,280 B / mtime 02:58:36） |
| --- | --- | --- | --- |
| 1 | `ssrf 回环直连 127.0.0.1:<自身端口>/healthz → 4xx` | 4xx，且 body 不含 `"code":0`（不许 200） | **400** `目标地址指向内网/回环/链路本地地址，已按 SSRF 防护拒绝` |
| 2 | `ssrf 十进制 2130706433:<自身端口> → 4xx` | 同上 | **400**（命中**白名单**分支：`域名 2130706433 不在直链白名单…`，见下「两道判据的先后」） |
| 3 | `ssrf 八进制 0177.0.0.1:<自身端口> → 4xx` | 同上 | **400**（同 2，白名单分支） |
| 4 | `ssrf 云元数据 169.254.169.254 → 4xx 且无 error sending request` | 4xx，且 body **不含** `error sending request` / `ami-id` / `meta-data` | **400**（白名单分支）；**回归锁**：t92 之前这里是 502 且 body 带完整 URL，等于打开端口 oracle |
| 5 | `ssrf scheme file:// → 4xx` | 4xx | **400** `只支持 http:// 或 https:// 图片地址（file:// / gopher:// 等一律拒绝）` |
| 6 | `ssrf scheme gopher:// → 4xx` | 4xx | **400**（同 5，同一处 scheme 校验） |
| 7 | `ssrf 白名单放行后仍按 IP 拒（黑名单优先于允许表）` | `SY_ONLINE_DIRECT_HOSTS` 含 `127.0.0.1` **且** 第 1 条的 message 命中 IP 判据 | **400** + `SY_ONLINE_DIRECT_HOSTS=httpbin.org,127.0.0.1 命中 IP 判据=是`。默认运行就满足条件（`run-e2e.ps1` 把 `127.0.0.1` 写进白名单给慢源 stub 用），**不需要单起实例** |
| 8 | `ssrf 本机 302→内网 healthz 被前置拦截（未跟随）` | 4xx/502，且 body 不含 `healthz` | **400**（stub 自己在 `127.0.0.1` → IP 判据先拦，重定向链根本没开始；`SlowUpstream` 新加 `/redir`，`port 0`） |
| 9 | `ssrf 公网 302→公网 不跟随重定向（3xx 归 502）` | 502，且 body 不含 `<html`（跟随后会变成 200 的 HTML） | **502**（httpbin `/redirect-to?status_code=302&url=https://example.com/`）。**外网不可达时记 SKIP** 并在 detail 写明「需要公网跳板才能越过 IP 判据」 |

**两道判据的先后（读 detail 时别误判）**：`proxy_image` 先查**域名白名单**、再 `lookup_host` 查**解析出的 IP**。因此 `169.254.169.254`、`2130706433`、`0177.0.0.1` 这些**字符串形式**在默认配置下先被白名单拒掉（字面量不在允许表里），只有 `127.0.0.1`（白名单里唯一的内网字面量）会走到 IP 判据——第 7 条断言的正是这件事。想验证「十进制/八进制也能被 IP 判据拦住」，得把它们也写进 `SY_ONLINE_DIRECT_HOSTS`（`link.rs` 的 `validate_extra` 只查字符集，允许），默认运行不做，避免依赖刁钻配置。

**为什么第 9 条不能改成「302→元数据」**：httpbin 自己会拒跳内网目标——实测 `403 Forbidden redirect target: redirect target is an internal address`，那样测到的是 httpbin 的策略，不是我们的 `Policy::none()`。改成「302→公网」后判据才干净：跟随便 200(HTML)，不跟随必 502。

### 3.11 SVG 与「声明说谎」（native，4 行；t97 追加，t93 修复的回归锁）

> 位置：`check_svg_and_proxy_mime(ctx)`，紧跟 `check_ssrf` 之后（同属 `native` 域，早于任何 UI 类断言）。
> **前两条与最后一条不走 `net_assert`**（第 1、2 条打公网 httpbin，但它"可控"——判据是 502/200 与头，不是"外网通不通"；网络不可达时记 SKIP，**不与 SSRF 的 blocked 混为一谈**）。

| # | 断言 | 判据 | 实测（`tingyu.exe` 112,105,472 B / mtime 03:31:17） |
| --- | --- | --- | --- |
| 1 | `svg 上游(声明 image/svg+xml) → 502 且不回 svg` | **502** + body 含「上游不是可用图片」+ `Content-Type` **不是** `image/*` | **502** `{"code":502,"message":"上游不是可用图片"}`，`content-type: application/json; charset=utf-8`（httpbin `/image/svg`） |
| 2 | `svg 同源位图正例(httpbin/image/png) → 200 image/png + private` | 200 + `image/png` + `nosniff` + `Cache-Control` 含 `private` | **200** `image/png` `private, max-age=3600` `nosniff` **8090 B** |
| 3 | `声明说谎(头 image/png / 字节非位图) → 200 位图 CT + nosniff` | **200** + `Content-Type` 落在位图白名单（6 种）+ `nosniff`（captain 裁定：**改判据不改代码**，理由见下方张力 ①） | **200** `image/png` `nosniff=nosniff` **60 B** —— 走 `pick_mime` 规则 2（采信位图声明，`media_api.rs:191-193`）：字节与声明不一致时按声明服务，靠 `nosniff` + 位图白名单兜底 |
| 4 | `本地 svg 封面 → 200 image/svg+xml + nosniff + CSP sandbox` | 200 + `image/svg+xml` + `nosniff` + CSP 含 `sandbox` | **200** `image/svg+xml`，CSP `default-src 'none'; style-src 'unsafe-inline'; sandbox`，`key=v39ce41afa6c4f2580a306066abda7c9`（`POST /api/covers/upload` multipart 上传后立刻 `GET /api/cover/<key>`） |

**这张表覆盖的旧缺陷（新增用例 → 旧缺陷对照）**

| 新增用例 | 覆盖的旧缺陷 | 修在哪 |
| --- | --- | --- |
| 1（svg 上游 → 502） | `proxy_image` 曾用 `upstream_type.starts_with("image/")` 原样透传，上游回 `image/svg+xml` 就以 svg 发出 → `<script>` 在**本服务源**执行（同源 XSS，可读 localStorage 的 token） | `api/media_api.rs:137-198`（`BITMAP_MIMES` 6 种白名单 + `looks_like_svg` 优先） |
| 2（位图正例 + private） | 成功路径曾无 `nosniff`、`Cache-Control` 曾可被共享缓存复用（第三方内容串用户） | `api/media_api.rs:431-443`（`nosniff` + `private, max-age=3600`） |
| 3（声明说谎） | **按设计保留**：白名单内的位图声明被采信（见下方张力 ①，captain 已裁定「改判据不改代码」） | `api/media_api.rs:187-198`（规则 1 先按字节拦 svg，规则 2 才采信位图声明） |
| 4（本地 svg 封面） | `/api/cover` 曾把 svg 一律退成 `image/jpeg`（浏览器白屏）；且 svg 本体可执行脚本 | `api/media_api.rs:99-107`（`cover_mime` 认 `<svg`/`<?xml…<svg` + svg 专用 CSP `sandbox`） |

**三处与现有实现的张力（读到这里请一并看，别当成脚本 bug）**

1. **「声明会说谎」为什么不判 502（captain 已裁定：改判据，不改代码）**：`pick_mime` 的顺序是「字节像 svg → 拒」→「声明在位图白名单 → **采信**」→「字节嗅探」。
   规则 1 已经在**信任声明之前**把真正危险的那类（svg）拦掉了；规则 2 采信位图声明是刻意的——真实 CDN 经常给 `image/jpeg` 返 webp 字节、给非标准的 `image/jpg`，
   强制「声明必须等于嗅探」会把正常图打成 502。剩下的风险只是「非位图字节被标成 `image/png`」，配上 `nosniff` 只会破图、不执行脚本（P3）。
   所以第 3 行的判据是 **200 + 位图 CT + `nosniff`**，而不是 502。
2. **captain 指定的本机 stub 走不到代理**：`/api/proxy/image` 的 IP 黑名单**优先于**白名单（§3.10 第 7 条的设计），
   `127.0.0.1` 必然被 400 拦下，所以「本地 stub 回 `image/png` 但 body 是 svg」这条用例**无法构造**（实测 400 `目标地址指向内网/回环/链路本地地址`）。
   **captain 裁定：这就是设计正确**（黑名单不因白名单放行而失效），不需要改。`SlowUpstream` 的 `/fake-png-svg` 路由**保留别删**——以后可以用来反证这一点；
   线上等价物改用 httpbin `/response-headers`（只改头不改体）。
3. **错误信封没有 `nosniff`** ｜ **P2 → 已修（t102）**
   - 原症状：`envelope.rs:112` 只在**纯文本**错误上加 `nosniff`，JSON 信封（`{"code":502,…}`）没有——同一条路由，
     正常 `application/json` 无头、出错 `text/plain` 有头，安全头取决于分支（典型「按分支补头」漏法）。
   - 修法：`api/security_headers.rs` 的 `nosniff` 中间件挂在 `main.rs::build_router` **最外层**，
     JSON 信封、兜底 404、Subsonic XML、静态资源、**音频流（含 206）** 全盖；已有值不覆盖（不会两份）。
     ⚠ 音频原本想放行，真机一测发现「Subsonic 那条带、原生 `/api/stream` 不带」，改成同权（理由见
     `docs/security.md` D8）。
   - **判据可以收紧了**：第 1 条现在能按「CT 非 `image/*` **且** `x-content-type-options` 恰好一份」判，
     不必再容忍「JSON 没头」。⚠ 本表**先不改行**——第 1 条属于 verify 的脚本断言，改判据与加断言同批做（见 §3.12），
     免得文档与脚本两侧漂移。本条从 P2 标成已修（实现 t102；提交号由 captain 收口时补）。

### 3.12 出口安全头一致性（t102，9 行；实现已在，e2e 断言待 verify 加入）

**为什么要按分支抽 8 类**：t97 的漏法只在「同一路由的不同分支」上可见——正常路径与错误路径给不同安全头。
只测一条 happy path 是测不出来的。下表是 `cargo test -p tingyu-server` 已经覆盖的矩阵
（`api::router_tests::nosniff_covers_every_exit_class_exactly_once` +
`api::security_headers::tests::*`），e2e 侧照抄即可。

| # | 分支 | 请求 | 期望 |
|---|---|---|---|
| 1 | 原生成功 JSON | `GET /healthz` | `x-content-type-options: nosniff` 恰好 1 份 |
| 2 | 原生业务错误信封 | `POST /api/auth/login`（错密码） | 同上，`code:401` + `message` |
| 3 | 原生兜底 404 | `GET /api/nope/whatever` | 同上，body 含 `接口不存在：` |
| 4 | 飞牛成功信封 | `GET /api/v1/check-update` | 同上（`code:0`） |
| 5 | 飞牛 401 | `GET /music/api/v1/track/list` 无凭据 | 同上，**HTTP 401** + `code:401` |
| 6 | Subsonic XML | `GET /rest/ping.view?u=…&p=…&v=1.16.1&c=ty&f=xml` | 同上，`content-type: text/xml; charset=utf-8` |
| 7 | Subsonic 二进制口错误分支 | `GET /rest/getCoverArt.view?id=<坏 id>&u=…` | 同上 |
| 8 | 静态资源 | `GET /`、`/tingyu-web.js`、`/tingyu-web_bg.wasm` | 同上 |
| 9 | 音频流（含 `206`） | `GET /api/stream/<id>`（真机有曲目时）、`/rest/stream.view?id=<id>` | 同上，`Content-Type: audio/*`；**`Content-Range`/状态码不被改** |

断言写法（PowerShell，`Invoke-WebRequest` 即可，不需要 curl）：

```powershell
$r = Invoke-WebRequest -UseBasicParsing -Method Head "http://$Base/healthz"
$v = @($r.Headers['x-content-type-options'])          # 数组；HEAD 被拒的端点退回 GET
if ($v.Count -ne 1 -or $v[0] -ne 'nosniff') { $fail += 1 }   # 计数必须 == 1，不是 >= 1
```

两点要求：① **计数**比「存在」重要（两份头是 t98 显式加 + 中间件重复的典型症状）；
② 第 9 行要连 `status`/`content-range` 一起断言——中间件只插一行头，`206` 的分段语义
一个字节都不该动（单测 `security_headers::tests::audio_streams_get_the_same_header` 已钉住）。

---

### 3.13 LX 自定义源的码率判据（lx，6 行；t136 落地，t117 判据的端点层证据）

> 背景：t117 把流量门槛写进了 `preview_verdict(kbps, duration_sec, floor_kbps)`（`rust/crates/tingyu-core/src/online/lx/mod.rs`），但当时只有函数级单测；本机 `lx/index.json` 为空，`POST /api/lx/play` 在**查源阶段**就返回 `400 {"code":400,"message":"kw 上没有启用的自定义源脚本"}`（文案在 `rust/crates/tingyu-core/src/online/lx/resolve.rs:136`），根本走不到码率判据。本节把这条链路补成默认断言。
>
> 全部打本机、**不走 `net_assert`**；脚本用 `tools/verify/fixtures/lx_kbps_stub.js`（只声明 `kw` 源，`musicUrl` 返回 `__STUB_BASE__/lx-low.mp3`，末尾 `lx.send(lx.EVENT_NAMES.inited, …)`；脚本名与说明**故意不含判据关键词**，防止断言被自己的 fixture 名字喂绿）。直链由 `SlowUpstream` 的 `/lx-low.mp3` 提供。

| # | 断言 | 判据 | 实测（`-SkipBuild`；两轮一致：131,891,200 B @10:48:40 与 136,156,672 B @11:19:05） |
| --- | --- | --- | --- |
| 1 | LX 导入合成脚本（声明 `kw` 源） | `POST /api/lx/scripts {name,script}` → 200 且回 `data.script.id` | PASS：`id=c624a5fc1576` |
| 2 | LX 在 `kw` 源上启用脚本 | `POST /api/lx/scripts/<id>/enable {source:"kw",enabled:true}` → 200 且 `data.enabled.kw==true` | PASS：`{"kg":false,"kw":true,"mg":false,"tx":false,"wy":false}` |
| 3 | LX 宿主启动 | `POST /api/lx/host/start` → 200，随后轮询 `/api/lx/status` 的 `hostRunning` ≤10s | PASS：`start=200`、`hostRunning=True`、`hostBase=http://127.0.0.1:61472` |
| 4 | `/api/lx/play` 越过「查源」阶段 | message **不再**含「没有启用的自定义源脚本」 | PASS：`400 取链失败：kbps-stub（c624a5fc1576） [kw] …` |
| 5 | `/api/lx/play` 命中码率判据 | message 含 `kbps` 且（`< 门槛` 或 `试听片段`） | PASS：`LX 直链码率 12kbps < 门槛 64kbps（整首 3600 秒，多半是试听片段；如需「能听就行」把 SY_PREVIEW_MIN_KBPS 设为 0）` |
| 6 | 收尾不留垃圾 | `DELETE /api/lx/scripts/<id>` 200 | PASS（`finally` 里执行，失败也删） |

**为什么 fixture 是 5 MB / 声明 3600 秒**：`stream.rs` 的 `check_playable` 里**体积判据先于码率判据**——`min_bytes>0 && size < min_bytes` 会先说「直链只有 N KB，多半不是整首」（`:273`），只有体积过了才轮到 `kbps < min_kbps`（`:281`）。实测 8 KB 与 200 KB 都被体积判据拦下（`min_bytes` 在运行中的值显然是几百 KB 量级，尽管源码里默认 `0`、`with_limits` 全仓无调用点）；改成 5 MB + `duration=3600` 后 `bytes*8/(duration*1000) ≈ 11 kbps < 64`，两条判据同时满足，才落到码率那一支。**这条次序本身就是结论**：以后要给码率判据造证据，不能只调「小文件」，得同时让体积过门、时长够长。

**SKIP 口径**：宿主起不来（第 3 条）或 message 仍停在查源阶段（第 4 条）时，第 5 条记 SKIP 并在 detail 写明「未命中说明探测/门槛分支没走到」；`RESULT` 不受影响，但**不许**把 SKIP 当通过。

### 3.14 设置项枚举往返（settings，18 行 = 9 键 × 2；t162 落地）

> **为什么加这组**：连续两轮前端 bug 都是同一形状——前端传的取值不在服务端白名单里，保存被 400 拒掉，但界面看不出来（`deleteMode` 传 `trash`/`direct`、`previewQuality` 传 `flac`、`lyricPrefer` 传 `local`/`online`）。服务端白名单一直是对的，缺的是机器闸门。
>
> 白名单来源：`rust/crates/tingyu-server/src/domain/ops.rs::update_settings`（`:218` 起）。脚本里固化成常量表 `SETTINGS_ENUM_KEYS`（`tools/verify/e2e_acceptance.py`，四列：键 / 合法值 / 非法值 / 期望 message 片段 + 来源行号），并由 `check_settings_enum(ctx)` 逐键执行。**全部直连本机、不走 `net_assert`**：这是本机契约，一次判定。测完把开测前 `GET /api/settings` 读到的原值写回，不留测试值。

| 键 | 合法值（PUT 200 + `GET /api/settings` 回读一致） | 非法值（PUT 400 + message 逐字含中文原因） | 来源 |
| --- | --- | --- | --- |
| `scanInterval` | `30m` | `5x` → `扫描间隔格式不对，最小 1m，例如 30m / 2h，0 表示关闭` | `ops.rs:222-232` |
| `transcodeBitrate` | `192k` | `999k` → `转码码率只能是 96k/128k/192k/256k/320k` | `ops.rs:234-242` |
| `transcodeFormat` | `aac` | `ogg` → `转码格式只支持 mp3 / aac` | `ops.rs:243-249` |
| `preferSource` | `netease` | `spotify` → `优先源只支持 netease/kuwo/migu/qq/kugou` | `ops.rs:250-258` |
| `preferFormat` | `mp3-320` | `wav` → `音质偏好只支持 flac / mp3-320 / mp3-128 / any` | `ops.rs:259-267` |
| `previewQuality` | `320k` | `flac` → `试听音质只能是 auto / 320k / 128k` | `ops.rs:307-313` |
| `lyricPrefer` | `netease` | `local` → `歌词源只能是 auto/netease/qq/kugou/kuwo/migu` | `ops.rs:314-325` |
| `deleteMode` | `file` | `trash` → `删除方式只能是 ask / lib / file` | `ops.rs:326-332` |
| `filenameRule` | `split` | `regex` → `文件名解析规则只能是 auto / split / title` | `ops.rs:343-349` |

**两条判据的写法（别改）**：
1. 合法值必须**同时**满足「`PUT` 回包里的 `data.<key>` 等于该值」和「重新 `GET /api/settings` 的 `data.settings.<key>` 等于该值」——只验 PUT 会漏掉「写进去但没持久化/序列化改名」这类问题（`model.rs:238` 起那批字段名与 Go 逐字对齐，`autosave_preview` 还故意保持了下划线命名）。
2. 非法值的 message 片段是**逐字**取自 `ops.rs` 的，不允许意译或只比「400」。这样服务端文案被改动时也会红——文案是前端唯一能展示给用户的原因，它退化成「参数错误」就等于没有护栏。
>
**`RESULT` 口径**：这 18 行是 FAIL 级别（不是 SKIP）。真跑红通常意味着两件事之一：服务端白名单被改窄/改宽（前端会跟着坏），或 `GET /api/settings` 的回读路径变了（前端设置页会读不到值）。

### 3.15 数值型设置键的边界与越界（settings，15 行 = 5 键 × 3；t163 落地）

> 与 §3.14 同源（`rust/crates/tingyu-server/src/domain/ops.rs::update_settings`），只是判据从「白名单」换成「区间」。每键 3 行：**1 行合法边界往返**（min 与 max 各写一次，`PUT` 都要 200 且 `GET /api/settings` 回读等于写入值）+ **2 行越界被拒**（各 400 且 message 逐字含中文原因）。表在 `tools/verify/e2e_acceptance.py` 的 `SETTINGS_NUM_KEYS`，由 `check_settings_numeric(ctx)` 执行（`mode_run` 里紧跟 `check_settings_enum`，非 `net_assert`，`finally` 回写原值）。

| 键 | 合法边界值（min / max，都要回读一致） | 越界值 → 400 中文原因 | 来源 |
| --- | --- | --- | --- |
| `trashDays` | `1` / `3650` | `3651`、`-1` → `回收站保留天数只能是 1–3650` | `ops.rs:334-342` |
| `sourceTimeout` | `3` / `30` | `2`、`31` → `单源超时只能是 3–30 秒` | `ops.rs:289-297` |
| `sourceLimit` | `10` / `200` | `9`、`201` → `单源条数只能是 10–200` | `ops.rs:298-306` |
| `downloadConcurrency` | `1` / `8` | `0`、`9` → `同时下载数只能是 1–8` | `ops.rs:354-363` |
| `downloadRateKbps` | `0` / `1048576` | `-1`、`1048577` → `下载限速只能是 0–1048576 KB/s（0 = 不限）` | `ops.rs:364-373` |

**三个坑（改表时别踩）**
1. `trashDays` / `sourceTimeout` / `sourceLimit` 的 **`0` 是「本次不改」的哨兵**（`if v != 0 { … }`），不是越界也不是合法写入——拿 `0` 去测既不会 400 也不会改值，所以越界值用 `3651`/`2`/`9` 这类真正落在区间外的数。
2. **`downloadRateKbps=0` 是合法值**（0 = 不限速），所以它出现在「合法边界」列而不是越界列；这一列同时也是「`0` 不算越界」的回归锁。
3. `downloadConcurrency` 与 `downloadRateKbps` 还接受**字符串数字**（`val.as_i64().or_else(|s| s.trim().parse())`），整数 `8` 与 `"8"` 走同一分支；前三个键只认 JSON 整数（字符串会按 0 处理＝忽略），这一点没在断言里铺开，写在这里备查。

## 4. SKIP 项（环境/素材原因，非缺陷）

| 项 | 原因 |
| --- | --- |
| `GET /api/online/cover?id=netease:2668397359` | 该次搜索命中的网易曲目 `item.cover` 为空，且 `id` 是无 `name\|singer` 的裸 id → 后端只能回 `400 源站没有给出封面地址`。属**源数据缺失**；同一断言的另一条入口（`id=搜索结果&size=300`）已能取到 5170 B JPEG，故封面链路本身已被覆盖。 |
| `GET /music/api/v1/static/cover` | 验收素材是现场合成的静音 WAV，不含内嵌封面；`code=404 cover not found` 是正确响应。覆盖此端点需带封面的真实素材（mp3/flac）。 |
| `GET /music/api/v1/playlist/detail` | 验收素材没有歌单（合成 WAV 不入歌单），`http=0`（请求未发出，前置取歌单列表为空）→ 记 SKIP 而非 FAIL。 |
| `GET /music/api/v1/playlist/batch-detail` | 同上，无歌单可批量取详情。 |
| `GET /music/api/v1/shared-library/detail` | 验收环境未创建共享库（创建接口需要真实目录授权），`http=0` → SKIP。 |

> **2026-12-14 18:28:27 复跑（97 条）实测 SKIP 5 条**：`native GET /api/online/cover (源站封面地址)`（400，源站未给封面：`netease:2668397359`，但同一断言的 `id=搜索结果&size=300` 入口仍 PASS，封面链路无缺口）、`fnos static/cover`（无内嵌封面素材）、`fnos playlist/detail`、`fnos playlist/batch-detail`、`fnos shared-library/detail`。**没有一条 FAIL**。

> **t97 的 §3.11 第 3 行「声明说谎」不是 SKIP**：captain 已裁定「改判据不改代码」，它现在是 **PASS**（判据：200 + 位图 CT + `nosniff`），所以 `SKIP` 仍是 **6**。判据与理由见 §3.11 张力 ①——**不要看到它 200 就以为是漏测**：svg 那类由规则 1 先在字节层拦掉（第 1 行），这行锁的是「位图声明被采信时必须有 `nosniff` 兜底」。

---

## 5. 历史 FAIL 的现状（3 个全部转 PASS）与新发现 F4

### 5.1 已修复项（复验证据 + 修复点）

| 编号 | 原症状 | 修复点 | 本次复验证据 |
| --- | --- | --- | --- |
| **F1** | PNG 字节被标成 `image/jpeg` | t9（server）`util.rs:138 mime_for_ext` 补齐 7 条 `image/*` 映射；`util.rs:164 sniff_image_mime`（PNG/JPEG/GIF/WEBP/BMP/AVIF 魔数）；`util.rs:195 mime_for_cover`；`api/online_api.rs:202` 调 `crate::util::mime_for_cover(&bytes)` | `封面 MIME 与实际字节一致` → 字节嗅探 `image/png` / 响应头 `image/png` |
| **F2** | `size=300` 被当字节上限 → 400「封面过大」 | t10（bridge）`core_backend.rs:2556 fn cover`：`let _ = size; let cap: u64 = SCRAPE_COVER_MAX_BYTES;`（常量在 `core_backend.rs:86`，固定 8 MiB），任何 `size` 原样返回原始字节；`api/online_api.rs:214` 加响应头 `X-Cover-Size-Applied: none` | `cover?id=<直链>&size=300` → 200 `image/png bytes=6617`，`x-cover-size-applied: none` |
| **F3** | `GET /api/online/setup` 返回 400「暂不支持的在线操作：setup」 | t10（bridge）`core_backend.rs:2485-2486`（`call` 分派臂）新增 `"setup" => self.setup().await`、`"setup.install" => self.setup_install().await`；实现体 `setup()@327`、`setup_install()@428` | `setup` → 200 `{ready:false,sources:4,scripts:0,missing:2,hints:3}`；`setup/install` → 200 `{installed:0,skipped:3,reason:…}` |

复验命令（三处都靠它确认，不需要手工 curl）：

```powershell
pwsh -NoProfile -File tools\verify\run-e2e.ps1   # 断言数随在飞任务增长（复核时 97 条），末尾 RESULT: PASS
```

### 5.2 F4（**已修复，t15**）`cover` 的 `source:id` 曾依赖「可播放 URL」，多数源直接 400

**现状（t15 之后）**：裸 `source:id` 不再一上来就 `resolve()`，改走四级链（`core_backend.rs:2059-2072` 的注释 + `cover_url_by_bare_id`）：
1. `search(id)` 命中 → 复用结果里的 `cover`（search 给的本来就是可下载直链）；
2. `resolve(id)` → `Playable.cover`（老路径，只补它独有字段）；
3. 有元数据没直链 → `cover(歌名, 歌手)`；
4. 连「这首歌」都没查到且是 kugou hash → 只读 `getSongInfo` 补元数据。

纯读、不排下载、不写盘；全失败时区分「源里查不到这首歌」（not_found）与「查到了但没图」。e2e 里 `GET /api/online/cover?id=搜索结果&size=300 (像素语义+MIME)` 由 SKIP 转 PASS，`cargo test -p tingyu-server` 93 passed。

**以下为修复前的原始记录（保留作回归依据）**：

最小复现（服务就绪 + 已登录；`id` 取自 `/api/online/search?q=陈奕迅` 的真实结果，该条 `item.cover` 非空）：

```powershell
# ① source:id（最自然的用法）→ 400
Invoke-WebRequest "http://127.0.0.1:$Port/api/online/cover?id=kugou:CBFA7DDE592B23322E21E4BDAA9BE9F9&size=300" -Headers @{Authorization="Bearer $tok"}
# 400 {"code":400,"message":"not_found: kugou: no playable url for CBFA7DDE592B23322E21E4BDAA9BE9F9"}
#
# ② source:歌名|歌手 → 200（同一首歌）
Invoke-WebRequest "http://127.0.0.1:$Port/api/online/cover?id=kugou:最佳损友|陈奕迅&size=300"  -Headers @{Authorization="Bearer $tok"}
# 200 image/jpeg 16840B（JFIF）
#
# ③ 搜索返回的 item.cover 直链 → 200（同一首歌）
# id=http%3A%2F%2Fimge.kugou.com%2Fstdmusic%2F240%2F20261125%2F20261125043021947579.jpg → 200 image/jpeg 16840B
```

修复前的根因（`rust/crates/tingyu-server/src/domain/core_backend.rs`，**行号属当时版本，已不可直接对照**）：
- `2063-2076`：`id` 含 `|` 时走 `src.cover(ctx, name, singer)` —— 这条路正常（故 ② 成功）；
- `2078-2090`：裸 id 走 `src.resolve(...)`，**它要求源能给出可播放 URL**；kugou 这类无直链源直接返回 `no playable url` 并被 `.map_err(|e| e.to_string())?` 冒泡；
- `2091-2097`：`song.cover` 为空才回落 `src.cover(song.name, song.singer)` —— 只有 `resolve` **成功**才会走到，`resolve` 报错时永远到不了；
- `2100-2101`：`url` 为空则 `Err("源站没有给出封面地址")`。

影响：客户端若用搜索结果里的 `source:id` 取封面（最自然用法），kugou/netease 均 400；而搜索响应里 `item.cover` 已经是可用直链，服务端却没复用。前端**无调用方**——`grep -r "online/cover" rust/` 只命中路由注册 `api/mod.rs:189` 与 `:194`（`cover-backfill`），故严重度=中。
实际修法（t15）：不是「退化成 `cover(id,"")` 一行」而是四级链（见本节开头），因为源站 `cover()` 只认名字、不认 hash；归属 **bridge**（`domain/core_backend.rs`，与 t2/t10 同一文件、同一方法）。

---

## 6. 覆盖边界（本次验了什么、没验什么）

已覆盖：健康/登录鉴权、在线状态与音源清单、在线搜索（含字段形状）、取直链、取歌词、封面（三条入口：直链 / `source:name|singer` / `size` 契约与 MIME）、榜单目录与榜单详情、歌手检索、歌单检索、`resolve`、`meta`、`setup` 自检 + `setup/install`、洛雪脚本/宿主/状态；本地扫描入库与字段回填；Subsonic 4 个读方法（JSON/XML 双格式）；FNOS 登录 + 列表 + 详情 + 流 Range + 401 语义；启动日志三查。

未覆盖（有意排除，建议另列专项）：
- **会落盘/拉外部进程的写类端点**：`POST /api/online/download`、`/api/online/download/batch`、`/api/lx/scripts`(增删改)、`/api/lx/order`、`/api/lx/host/start`、`/api/scrape`、`/api/covers/enrich`、`/api/online/cover-backfill`、上传/回收站 —— 一次只读冒烟不宜触发；其中 `POST /api/online/meta`、`POST /api/online/setup/install` 已作为「幂等/只读型 POST」纳入（`setup/install` 在本环境只会进 `skipped`，不真正拉起 node）。
- `Subsonic getMusicDirectory`：Rust dispatch 未实现，改用 `getAlbumList2`。
- 转码/漫游/分享等 media/ops 端点：与本次「在线链路 + 三兼容层」目标无关。
- 长时间稳定性、并发压测、大库扫描性能：不在端到端冒烟范围。

---

## 7. 复现性与已知波动

- **t33 基线（2026-12-14 18:11:54 构建）**：`TOTAL=65 PASS=63 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0`（25.8s，port 63441，`BUILD_REUSED=default`）。本节以下 `TOTAL=47 / 59 / 61` 全部是**历史快照**。
- **t33 收口复跑（2026-12-14 18:28:27 构建，`EXE_BYTES=106,514,432`）**：`TOTAL=97 PASS=92 FAIL=0 SKIP=5 RETRIED=0 FLAKY_FAIL=0`（23.7s）→ `RESULT: PASS`。增量 32 条全由 t28/t29 新增（FNOS 详情/批量、馆藏类），原有断言零回退。
- 历史：同一份代码连续三次完整运行逐行一致：`TOTAL=47 PASS=45 FAIL=0 SKIP=2`（**23.2s** / **22.8s** / **22.9s**，端口 50010 / 50112 / 50472；后两次 `-SkipBuild` 复用同一 exe）。
- 记录在案的演进：加入 3 条新断言后的首次运行（15:09:18 构建）为 `TOTAL=47 PASS=44 FAIL=0 SKIP=3`——当时封面那条只试 `source:id` 一个入口而 SKIP；补齐 `item.cover` / `name|singer` 两条入口后转 PASS（同时暴露了 F4）。
- 每次运行必然变化的字段：临时端口、`guids`、`token`、外链 `url` 的签名段、`addedAt`。断言只看形状与关键字段，不比对具体值。
- 结果受外网影响：搜索命中数（本次 2 条）、`chart`/`meta` 数据量与延迟、封面候选是否带图。外部源不可达时脚本会把 url/lyric/cover 记为 SKIP 并在明细里写明原因，不会误报 FAIL。
- 历史波动点（已在脚本中修掉）：首版只试「搜索第一条」候选，遇到 `kugou` 单源失效就整体 SKIP；现改为逐源逐入口尝试（url 试 6 条、lyric 试 5 条、cover 试 10 条 × 3 入口）。
- **t16 复验（2026-12-14 15:48:44，HEAD `3bfb1a0` 不变）**：仓库又落了一版构建（`tingyu.exe` 25,330,176 B @ 15:42:36，新增 t14 的 `rust/crates/tingyu-core/src/online/lx/host_script.rs` 与 `core/assets/`），用同一脚本全量重跑仍为 `TOTAL=47 PASS=45 FAIL=0 SKIP=2`（25.3s，port 53620）→ 断言矩阵对构建变化不敏感，baseline 稳定。
- Go→Rust 逐项对齐矩阵见 [`docs/reference/go-era/rust-parity-matrix.md`](reference/go-era/rust-parity-matrix.md)（187 行功能点，t16 快照：ported 129 / partial 15 / missing 26 / rust-only 17；之后 t17/t18/t19/t23/t24 的收口增量见该文档 §15）；本报告的 **121 条**断言（t66 计数）是对其中 `ported` 项的运行时证据。
- **t97 的三次运行不是三次一致（2026-12-15 03:11–03:32）**：
- `142/136/0/6 PASS`（`-SkipBuild`，57.0s，exe 112,105,472 @03:31:17）；**改判据前**同构建是 `142/135/0/7`（第 3 行当时记 SKIP，captain 裁定后转 PASS，TOTAL 不变）；
  - **`82/72/6/4 FAIL`（64.8s）**——`74` 条断言压根没跑到：`subsonic` 4 条与 `fnos password-login` 全是 `http=0`，说明**被测进程中途没了**；同时段另一成员正在 `cargo build`（`EXE_MTIME` 在两次运行之间从 02:58 跳到 03:18、03:31），`BUILD_TARGET_DIR` 同为 `D:\AItool\rust\target`。判读：**并发构建/占锁导致的实例消失**，不是断言回归；处理办法是等构建停下重跑（§8 的锁只防"两个脚本同时跑"，防不住别人直接用 cargo 覆盖 exe）；
- `142/136/0/6 PASS`（全量构建，56.9s，exe 112,138,240 @03:44:56）→ 与上一轮逐行一致，**判据改动后仍 FAIL=0**。
  → **同一构建连跑两次一致才认基线**；遇到 `TOTAL` 骤降 + 大量 `http=0`，先看 `EXE_MTIME`/`GIT_DIRTY_COUNT` 是否在动，别把它算成产品问题。

---

## 8. 并发与残留处理

多人并行时「默认 target 的 `tingyu.exe` 归我独占」这个假设不成立：别的成员起服务占着该 exe 时，`cargo` 会在替换文件处报 `failed to remove file ... 拒绝访问 (os error 5)`。t17 就是靠人手改 `CARGO_TARGET_DIR` 绕过去的。t21 把这件事做进脚本，规则如下。

### 8.1 构建目录自选（`-BuildDir` > 默认 > 固定共享目录）

兜底目录是**固定的** `D:\AItool\rust\target-e2e-shared`，t22 起不再产生 `target-e2e-<时间戳>` 一次性目录。

| 探测 | 判定 | 动作 |
| --- | --- | --- |
| 给了 `-BuildDir <path>` | 人工指定 | 直接用，`BUILD_REUSED=explicit` |
| 启动前读 `rust\.cargo\config.toml` 的 `target-dir`（缺省 `D:\AItool\rust\target`） | 得到 `DEFAULT_TARGET` | — |
| `Get-Process tingyu` 中是否有进程的 `Path` 等于 `$DEFAULT_TARGET\debug\tingyu.exe`；再叠加一次「独占打开」测试 | 命中 → 认为该 exe 被占用 | 记下占用 PID，**不停止任何进程** |
| 被占用且未显式给 `-BuildDir` | 换到共享目录构建 | `BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared`（不存在则创建），`BUILD_SWITCHED=因 … 被 PID … 占用而切换` |
| 未被占用 | 照旧 | 直接用默认目录，`BUILD_REUSED=default`、`BUILD_SWITCHED=(no)` |

`BUILD_REUSED` 用于区分「首次编译」与「复用」：`default`（默认目录）/ `explicit`（`-BuildDir` 指定）/ `first`（共享目录本次才创建，需全量编译）/ `shared`（共享目录已有缓存，直接复用）。`-SkipBuild` 完全不构建，因此**不做占用判定也不切换**，即使 exe 被占用也只打印一行提示——运行一个正在被别人执行的 exe 是允许的（Windows 只要求读共享）。

### 8.2 共享目录策略：为什么不要一次性时间戳目录

t21 的兜底是 `target-e2e-<yyyyMMdd-HHmmss>`，它解决了「抢占 exe」，但代价被低估：每次切换都是新树、**全量编译**（实测 100.5s、磁盘 2.0 GB），而且并发越多垃圾越多——t21 一下午留下 `target-e2e-20261214-{162825,163207}` 与 `target-t17` 三份共 **5.9 GB**，最后靠人工删。

所以 t22 改成固定共享目录：

- 第一次用到时创建并全量编译一次（`BUILD_REUSED=first`，实测 130.5s 含验收）；
- 之后所有运行（含并发、跨成员）都复用它，`cargo build` 走增量——实测 `Finished dev profile … in 0.28s`，整轮 **38.5s**；
- 目录名固定 ⇒ 日志里 `BUILD_TARGET_DIR` 一眼能对上是同一棵树，不会再出现「这次绿的是哪棵树」；
- 代价只付一次，且这份代价本来就该付（默认 target 被占时，无论如何都要有一棵能构建的树）。

**为什么不自动删**：任何 `target-*` 目录都可能正被另一个成员的 `cargo`/`tingyu` 引用（`Path` 落在里面），自动删=随机打断别人的构建；磁盘是共享资源，删除应是**显式人工决策**而不是脚本副作用。因此脚本默认只读不删，清理必须显式传 `-CleanStale`。

### 8.3 `-CleanStale`：唯一会删东西的开关

```powershell
# 先看会删什么（不落地，推荐每次都先跑这条）
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -CleanStale -DryRun

# 确认无误后真删
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -CleanStale
```

**匹配式是白名单，不是通配符**（t26 收紧，t22 的 `target-e2e-*` + `target-t17*` 曾误删一份 2.4 GB 的人工目录）：

| 目录名 | 处理 |
| --- | --- |
| `target-e2e-<yyyyMMdd>-<HHmmss>`（正则 `^target-e2e-[0-9]{8}-[0-9]{6}$`） | 唯一候选 |
| `target-e2e-shared` | 忽略（打印 `忽略（不符合 … 约定，永不删）`） |
| `target-e2e-foo`、`target-t17`、其它一切目录 | 忽略，永不删 |
| 默认 `target` | 不在扫描集合内，永不删 |

规则（缺一不删）：

1. 只认上面那个正则形态；不匹配的即使带 `target-e2e-` 前缀也一律忽略并打印原因；
2. **占用检测（t26 增强）**：删每个目录前，先用 `Get-CimInstance Win32_Process` 查命令行——
   - 命中条件 A：进程可执行路径（`Path`）落在该目录内（`tingyu` 等）；
   - 命中条件 B：`CommandLine` 含该目录路径，且「进程本身是构建工具（`cargo`/`rustc`/`rustup`/`clippy-driver`/`clippy`/`sccache`/`tingyu`/`build-script-build`）」**或**「命令行同时含 `cargo|rustc|--target-dir`」——后者覆盖 `cmd /c cargo build` 这类外壳；
   - 排除自身调用链（脚本进程 + pwsh + 终端/IDE/agent 宿主，按 `ParentProcessId` 上溯 10 层）：它们命令行里出现该路径只是「在讨论这个目录」，否则永远误判；
   - 命中即跳过并打印 `SKIP(in-use by PID <pid> [cmdline|exe path] <目录>: <截断到 120 字的命令行>)`；
   - `Get-CimInstance` 不可用时**降级**为只查进程 `Path`，并打印 `占用检测降级：… 可能漏判 cargo/rustc`；
3. `-DryRun` 只打印 `DRYRUN 将删除 …` 与 `DRYRUN 合计可释放 … MB（未删除任何文件）`，不落地；
4. 真删时逐条打印路径与 MB，末尾 `CLEAN_STALE 释放合计 … MB`；不传 `-CleanStale` 时整段逻辑不执行。

### 8.4 实测记录（t22 / t26）

**① 首次：共享目录不存在 → 自建 + 全量编译（默认 exe 被我起的 `PID 25200` 与别人的 `PID 19592` 同时占用）**

```text
!!  改用固定共享构建目录：D:\AItool\rust\target-e2e-shared（不动别人的进程）
==> BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared
==> BUILD_REUSED=first
==> BUILD_SWITCHED=因 D:\AItool\rust\target\debug\tingyu.exe 被 PID 19592,25200 占用而切换
==> cargo build -p tingyu-server --offline (CARGO_TARGET_DIR=D:\AItool\rust\target-e2e-shared)
…
TOTAL=59  PASS=57  FAIL=0  SKIP=2  (28.9s)

BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared
BUILD_REUSED=first
RESULT: PASS  (BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared BUILD_REUSED=first EXE_BYTES=25624576 EXE_MTIME=2026-12-14 16:44:34 GIT_DIRTY_COUNT=37；无 FAIL 项，SKIP 见上方明细)
```

整轮 `ELAPSED_TOTAL_SEC=130.5`（构建约 100s + 验收 28.9s），共享目录占 **2.07 GB**。

**② 复用：同一共享目录第二次跑，`BUILD_REUSED=shared`，构建 0.28s**

```text
==> BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared
==> BUILD_REUSED=shared
==> BUILD_SWITCHED=因 D:\AItool\rust\target\debug\tingyu.exe 被 PID 25200 占用而切换
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.28s
…
TOTAL=59  PASS=57  FAIL=0  SKIP=2  (29.1s)
RESULT: PASS  (BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-shared BUILD_REUSED=shared EXE_BYTES=25624576 EXE_MTIME=2026-12-14 16:44:34 GIT_DIRTY_COUNT=37；无 FAIL 项，SKIP 见上方明细)
```

整轮 `ELAPSED_TOTAL_SEC=38.5`（**130.5s → 38.5s**，消耗只在验收本身）；期间 `D:\AItool\rust` 下始终只有 `target-e2e-shared` 一个非默认目录，**没有产生任何时间戳目录**。

**③ 并发切换：脚本只切目录、不碰占用者**

占用进程 `PID 19592`（另一位成员）与 `PID 25200`（我手工起的验证实例）在整轮运行期间持续存活；脚本收尾只 `taskkill` 自己的 PID，`25200` 由我手工停止、`19592` 未做任何处理。

**④ `-CleanStale`：只删伪残留，共享与默认原样保留**

```text
==> CLEAN_STALE=on（只删 target-e2e-* / target-t17*，默认 target 与共享目录永不删）
==> 删除残留构建目录 D:\AItool\rust\target-e2e-20990101-000000（20 MB）
==> 删除残留构建目录 D:\AItool\rust\target-t17（2412.8 MB）
==> 删除残留构建目录 D:\AItool\rust\target-t17-fake（5 MB）
==> CLEAN_STALE 释放合计 2437.8 MB
```

清理前后目录对照（MB）：`target 18327 → 18327`、`target-e2e-shared 1969 → 1969` 均未变；`target-e2e-20990101-000000`（伪造的空壳）、`target-t17`（另一位成员遗留的真实残留）、`target-t17-fake` 全部消失。注意 `target-t17` 是真实存在且无进程引用的残留（与 captain 手工删的三份同类），脚本按规则清理并打印了它的体积。

**⑤ t26：白名单正则 + CIM 占用检测 + `-DryRun`（原始输出）**

造三个目录：合法 `target-e2e-20990101-000000`(20 MB)、非法 `target-e2e-foo`(2 MB)、共享 `target-e2e-shared`(1969 MB)。

```text
==> CLEAN_STALE=on DRYRUN=on（只列将删项，不删任何文件）
==> 忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） D:\AItool\rust\target-e2e-foo
==> 忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） D:\AItool\rust\target-e2e-shared
==> DRYRUN 将删除 D:\AItool\rust\target-e2e-20990101-000000（20 MB）
==> DRYRUN 合计可释放 20 MB（未删除任何文件）
```

真删（去掉 `-DryRun`）：只有合法目录消失，`target-e2e-foo` / `target-e2e-shared` / `target-t17` 全部原样。

```text
==> CLEAN_STALE=on（只删 target-e2e-YYYYMMDD-HHMMSS；默认 target 与共享目录永不删）
==> 忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） D:\AItool\rust\target-e2e-foo
==> 忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） D:\AItool\rust\target-e2e-shared
==> 删除残留构建目录 D:\AItool\rust\target-e2e-20990101-000000（20 MB）
==> CLEAN_STALE 释放合计 20 MB
```

占用检测：在 `target-e2e-20990101-000002`（5 MB）里伪造一条含该目录的构建命令行
`cmd.exe /c ping -n 600 127.0.0.1 >nul & rem cargo build --offline --target-dir D:\AItool\rust\target-e2e-20990101-000002`：

```text
!!  SKIP(in-use by PID 31172 [cmdline] D:\AItool\rust\target-e2e-20990101-000002: "C:\Windows\system32\cmd.exe" /c ping -n 600 127.0.0.1 >nul & rem cargo build --offline --target-dir D:\AItool\rust\targ…)
==> CLEAN_STALE 释放合计 0 MB
```

该目录在进程存活期间始终存在（`occupied_still_exists=True`）；`taskkill` 掉它后再跑，目录才被删除（`释放合计 5 MB`）。

目录大小前后对照（MB）：`target 18331 → 18333`（+2 MB 来自并发的其他成员构建，与清理无关）、`target-e2e-shared 1969 → 1969`（不变）、`target-t17 2936 → 3670`（他人重建，未删）。

### 8.5 绝不动别人的进程

- 脚本**没有**任何针对「非自己启动的 `tingyu.exe`」的 `Stop-Process` 调用。收尾用的是 `taskkill /PID <自己 Start-Process 返回的 PID> /T /F`（`/T` 连带子孙），PID 来自本进程的 `-PassThru` 返回值，不来自 `Get-Process tingyu`。
- 收尾后仍存活才打印 `自己启动的服务未能停止，残留 PID=…（临时目录 …），请人工处理`，绝不扩大范围去杀同名的其他进程。
- 实测佐证：整轮跑完时 t20 的服务 `PID 23768`（占用默认 target 的 exe）**始终存活**，脚本只切目录、没碰它。

### 8.6 单实例守卫与残留自清

锁文件：`%TEMP%\tingyu-e2e.lock`（JSON：`scriptPid / serverPid / tempDir / exe / port / buildTargetDir / startedAt`）。

| 启动时发现 | 处理 |
| --- | --- |
| 锁里的 `scriptPid` 仍存活 | 打印双方 PID/端口/临时目录，**退出码 2**，提示「等它跑完或人工清锁」——两个实例绝不互踩临时目录 |
| `scriptPid` 已死（上次崩溃/被杀） | 读残留：仅当「`serverPid` 存活 + 进程名 `tingyu` + `Path` 等于记录的 exe + 命令行含记录的临时目录」三者同时成立，才判为自己人并**优雅停止**；否则只打印 PID 交人工 |
| 上次的临时目录还在 | 一并删除，再清锁 |

端口：随机取空闲端口（`TcpListener(0)`）；若启动后进程退出且日志含 `os error 10048 / address already in use / 地址已在使用`，**换端口重试**，最多 3 次，第 3 次仍失败才判 FAIL 并打印 stderr 尾部。

### 8.7 可追溯字段

`RESULT:` 行固定带五项，回答「这份绿对应哪棵树、是复用还是新编」：

```
RESULT: PASS  (BUILD_TARGET_DIR=… BUILD_REUSED=… EXE_BYTES=… EXE_MTIME=… GIT_DIRTY_COUNT=…；无 FAIL 项，SKIP 见上方明细)
```

`GIT_DIRTY_COUNT` = 仓库根 `git status --porcelain` 的行数（工作区未提交项数量），配合 `EXE_MTIME` 与源码 mtime 可判断「exe 是否早于最后一次改码」。

### 8.8 实测记录（t21，历史——当时兜底还是时间戳目录，t22 起已改为共享目录）

**① 并发场景：默认 target 被 `PID 23768` 占用（t20 的服务），脚本自动切换并跑完**

```text
!!  因 D:\AItool\rust\target\debug\tingyu.exe 被 PID 23768 占用而切换
!!  改用独立构建目录：D:\AItool\rust\target-e2e-20261214-162825（不动别人的进程）
==> BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-20261214-162825
==> BUILD_SWITCHED=因 D:\AItool\rust\target\debug\tingyu.exe 被 PID 23768 占用而切换
==> cargo build -p tingyu-server --offline (CARGO_TARGET_DIR=D:\AItool\rust\target-e2e-20261214-162825)
…
TOTAL=47  PASS=45  FAIL=0  SKIP=2  (26.0s)

BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-20261214-162825
EXE_BYTES=25446912  EXE_MTIME=2026-12-14 16:29:43  GIT_DIRTY_COUNT=32
RESULT: PASS  (BUILD_TARGET_DIR=D:\AItool\rust\target-e2e-20261214-162825 EXE_BYTES=25446912 EXE_MTIME=2026-12-14 16:29:43 GIT_DIRTY_COUNT=32；无 FAIL 项，SKIP 见上方明细)
```

全程无 `os error 5`；`PID 23768` 未被触碰。

**② `-SkipBuild` 路径：复用默认 target 的 exe（此时它仍被 PID 23768 占用）**

```text
==> BUILD_TARGET_DIR=D:\AItool\rust\target
==> BUILD_SWITCHED=(no)
==> exe: D:\AItool\rust\target\debug\tingyu.exe
!!  该 exe 当前被别的进程占用——本脚本只读取/启动，不会停止它
…
TOTAL=47  PASS=45  FAIL=0  SKIP=2  (28.5s)

BUILD_TARGET_DIR=D:\AItool\rust\target
EXE_BYTES=25330176  EXE_MTIME=2026-12-14 15:52:19  GIT_DIRTY_COUNT=33
RESULT: PASS  (BUILD_TARGET_DIR=D:\AItool\rust\target EXE_BYTES=25330176 EXE_MTIME=2026-12-14 15:52:19 GIT_DIRTY_COUNT=33；无 FAIL 项，SKIP 见上方明细)
```

**③ 单实例守卫：在 ② 运行期间并发起第二个实例**

```text
{"scriptPid":25080,"port":60207,"buildTargetDir":"D:\\AItool\\rust\\target","serverPid":22416,"exe":"D:\\AItool\\rust\\target\\debug\\tingyu.exe","startedAt":"2026-12-14T16:31:07.8070188+08:00","tempDir":"C:\\Users\\Z\\AppData\\Local\\Temp\\tingyu-e2e-20261214-163107-25080"}

ERROR: 已有同名脚本在跑（脚本 PID 25080，服务 PID 22416，端口 60207，临时目录 C:\Users\Z\AppData\Local\Temp\tingyu-e2e-20261214-163107-25080）。
       两个实例会互踩临时目录与端口；请等它跑完，或人工确认后用 Remove-Item 'C:\Users\Z\AppData\Local\Temp\tingyu-e2e.lock' 清锁。
EXIT2=2
```

**④ 跨成员并行（真实发生，非构造）**：t21 验证期间另一位成员在 16:32:07 也跑了同一脚本——它同样检测到默认 target 被占、自己切到 `target-e2e-20261214-163207` 并持有自己的锁；双方各自跑完/在跑，锁与目录互不干扰，没有任何一方去杀对方的进程。

### 8.9 重试策略与 FLAKY_FAIL（t27）

**一次偶发红就足以让整份「绿」不可信**，所以网络类断言改成有界重试；但重试只用来吸收上游抖动，**不是放行**。

**① 谁可以重试（`net_assert()`，12 条）**

| 断言（`e2e_acceptance.py` 内名字含） | 为什么可重试 |
|---|---|
| `GET /api/online/search` | 聚合 5 个上游音源（netease/kuwo/kugou/migu…），单源限流即空 |
| `GET /api/online/url (取直链)` | 逐个候选源试链，源站偶发 502/超时 |
| `GET /api/online/lyric (取歌词)` | 同上；kuwo 无歌词接口属源站能力差异 |
| `GET /api/online/cover (源站封面地址)` | 源站未给封面、或 CDN 抖一下 |
| `GET /api/online/cover (直链通道)` | 走 `id=https://…` 取外链图，依赖第三方图床 |
| `GET /api/online/cover?size=300 (尺寸参数契约)` | 同上 |
| `GET /api/online/cover?id=搜索结果&size=300 (像素语义+MIME)` | 三条取图入口都打外网 |
| `GET /api/online/artists (歌手检索)` | 上游检索接口 |
| `GET /api/online/playlist/search (歌单检索)` | 上游检索接口 |
| `GET /api/online/chart (榜单详情)` | 上游榜单详情 |
| `GET /api/online/resolve (取链+标签)` | 取链 + 标签，纯上游 |
| `POST /api/online/meta (补时长/大小)` | 需要回源站查大小/时长 |

**② 谁不许重试（`rep.add()`，一次判定）**——把它们也重试等于拿重试掩盖真 bug：

`/healthz`、`POST /api/auth/login`、`/api/online/status`(含无凭证 401)、`/api/online/health`、`/api/lx/status`(形状/自洽)、`/api/lx/scripts`、`/api/online/setup`(含 `.install`)、`/api/online/charts`(本地榜单目录)、`/api/track/list`、`/api/album/list`、参数校验类 400、Subsonic 4 条、FNOS 全部（登录/列表/详情/Range/信封）、日志扫描 3 条、启动就绪。

**③ 参数与留痕**

```python
RETRY_MAX = 2                 # 最多重试 2 次 → 共 3 次判定
RETRY_BACKOFF = (1.0, 3.0)    # 第 1/2 次重试前分别等 1s / 3s
```

- 只对 `FAIL` 触发；`PASS` / `SKIP` 立即返回——**SKIP 的语义不放宽、不降级**（外网不通仍是 SKIP）。
- 每次重试打印一行：`RETRY(1/2) <断言名> 原因=<首败摘要> (等 1s)`。
- 重试后通过 → 该条 `PASS`，`detail` 带 `retry=n 首败原因=…`，便于区分「一次就过」。
- 重试后仍失败 → 该条**仍计 FAIL**，行首标 `[FLAKY_FAIL]`，并进 `FLAKY_FAIL` 计数；退出码仍为 1。
- 汇总行：`TOTAL=… PASS=… FAIL=… SKIP=… RETRIED=n FLAKY_FAIL=m (…s)`；`RESULT` 行同样带 `RETRIED=n FLAKY_FAIL=m`。
- 口径：`RETRIED` = **实际打印的 `RETRY(...)` 行数**（可逐行对上，不是「被重试的断言数」）。

**④ 故障注入开关（默认关，只用于证明机制会红）**

```powershell
$env:E2E_FAULT='net:直链通道'   # 网络类断言强制失败 → 走完 2 次重试 → FLAKY_FAIL
$env:E2E_FAULT='local:healthz'  # 本地断言强制失败 → 一次判定，不许出现任何 RETRY 行
```

**⑤ 实测（原始输出）**

连跑 5 次（`-SkipBuild`，共享 exe）：`FAIL=0` 全绿，`RETRIED=0` 与 0 条 `RETRY(...)` 行数一致：

```text
RUN#1 TOTAL=61 PASS=59 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0 (28.7s)  port=56672
RUN#2 TOTAL=61 PASS=59 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0 (31.0s)  port=56837
RUN#3 TOTAL=61 PASS=59 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0 (28.8s)  port=57003
RUN#4 TOTAL=65 PASS=63 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0 (30.7s)  port=57113
RUN#5 TOTAL=65 PASS=63 FAIL=0 SKIP=2 RETRIED=0 FLAKY_FAIL=0 (27.7s)  port=57317
RESULT: PASS  (TOTAL=65 RETRIED=0 FLAKY_FAIL=0 BUILD_REUSED=default EXE_BYTES=105809920 EXE_MTIME=2026-12-14 17:22:45 …)
```

（RUN#4 起 `TOTAL` 由 61 → 65，是同期其他成员在我改完的文件上继续追加断言；我的重试列在两侧都存在，未回退任何人的新增。）

实验 A：`E2E_FAULT='net:直链通道'`

```text
RETRY(1/2) GET /api/online/cover (直链通道) 原因=【故障注入 E2E_FAULT=net:直链通道】强制失败 | content-type=image/png bytes=6617 (等 1s)
RETRY(2/2) GET /api/online/cover (直链通道) 原因=【故障注入 …】… (等 3s)
[FLAKY_FAIL] native   GET /api/online/cover (直链通道)  http=200  retry=2 仍失败 首败原因=…
TOTAL=61  PASS=57  FAIL=2  SKIP=2  RETRIED=2  FLAKY_FAIL=1  (34.9s)
RESULT: FAIL  (TOTAL=61 RETRIED=2 FLAKY_FAIL=1 …)
```

实验 B：`E2E_FAULT='local:healthz'`

```text
[FAIL] boot   服务就绪 /healthz   http=200  【故障注入 E2E_FAULT=local:healthz】强制失败 | 在 0.0s 内就绪
[FAIL] native GET /healthz        http=200  【故障注入 …】强制失败 | {"code":0,…}
TOTAL=61  PASS=56  FAIL=3  SKIP=2  RETRIED=0  FLAKY_FAIL=0  (30.6s)
RESULT: FAIL  (TOTAL=61 RETRIED=0 FLAKY_FAIL=0 …)
```

实验 B 全程**零 `RETRY` 行**、`RETRIED=0`——本地断言确实一次判定。

**⑥ 一条容易误判的「红」**：t27 首次试跑曾见 `[FAIL] fnos 信封 msg 逐字对齐 Go compat.go:182 ("ok")`，原因是当时复用的是 16:56 的旧 exe（t23 的 `envelope::ok()` 补 "ok" 尚未编进去）；`cargo build` 后同一断言即 PASS。这类「exe 落后于源码」要用 `EXE_MTIME` 对源码时间核对，**不能当网络抖动重试掉**——也正因为它在本地断言里，重试机制不会替它洗白。

---

## 9. 附录：脚本骨架

`tools/verify/e2e_acceptance.py`（纯标准库，两部分）：
- `Http`：`urllib` + 强制 `ProxyHandler({})`（避免系统代理劫持本地请求），响应统一为 `Resp{status,headers,raw,error}`，**永不抛异常**（HTTPError → 正常返回、URLError → status 0）；`get/post` 支持 `timeout` 与 JSON body。
- `prepare`：写 3 个静音 WAV（`wave` 模块生成 RIFF 头，1s/8kHz/mono），覆盖「中文名 / 两级专辑目录 / 多文件排序」。
- `run`：按 `boot → native → subsonic → fnos → log` 顺序执行，`Report.add()` 即时打印 `[PASS|FAIL|SKIP] area name http=… detail`；末尾输出 `TOTAL/PASS/FAIL/SKIP` 与 FAIL 明细，`--json-out` 落 `result.json`。

`tools/verify/run-e2e.ps1`：构建目录决策（`-BuildDir` → 默认 → 固定共享目录）→ 可选 `-CleanStale` 残留清理 → 构建 → exe 独占预检 → 随机端口 → fixture → 启动（含启动日志重定向 + UTF-8 输出编码）→ `/healthz` 就绪轮询 → 断言 → `taskkill /T /F`（只杀自己的 PID）→ 清理 → `RESULT:` 汇总（退出码 0/1）。

---

## 10. 已知限制与设计取舍

写在这里的 6 条**不是待修缺陷**，是当前架构下有意接受的边界。每条给「观测事实 + 代码位置 + 何时必须重新评估」，免得后来者把设计当 bug 反复重开。

### 10.1 静态资产不用内容哈希：靠 `no-cache` + `fnv1a` ETag/304

- 事实：`dist` 产物文件名固定（`tingyu-web.js` / `app.css` / `tingyu-web_bg.wasm`），Trunk 未开 `filehash`，也没有 `assets-manifest.json`。缓存策略由 `web.rs:142 cache_of` 决定：SRI 资产（index/JS/wasm/css）`no-cache`，素材类（favicon/fonts）`public, max-age=3600`；ETag 是「长度 + `fnv1a`」（`web.rs:166`），`web.rs:171 if_none_match` 容忍 `W/` 前缀与逗号列表，命中走 `web.rs:180` 的 304 分支。
- 代价：每次冷/热加载每个资产至少一次条件请求（304 响应 ~200–400 B）。换来的是零 manifest、可 `F5` 调试、发布无需改 index 引用。
- 单测兜底：`web.rs:390 sri_assets_are_revalidated_not_strongly_cached`（切三档 cache-control）、`web.rs:402 etag_and_conditional_request`。
- 重新评估信号：静态总量 > 2 MB，或并发上量后带宽成为瓶颈 → 改「哈希文件名 + `immutable, max-age=31536000` + 保留 index 的 `no-cache`」。这不是纯缓存改动，要连带改 `build.rs` 与 `web.rs:239 index_response` 的占位替换。

### 10.2 Web 资产四级解析：内嵌/外置的决策发生在构建期，不在运行期

- 事实：`web.rs:56 candidates` 依次试 `-web <dir>` → exe 同级 `web/` → cwd `web/` → **编译期内嵌 dist**（`build.rs` 把 `tingyu-web/dist` 塞进二进制）。`build.rs` 只在 dist 缺失时 `warning`，**不会让构建失败**，所以「构建成功但没前端」是可能的——这正是 `web.rs:366 embedded_layer_matches_build` 存在的原因（自检内嵌层与构建期一致）。
- 本次观测：二进制基线 106,402,304 B、收口复跑 106,514,432 B（两者都内嵌了 dist），静态断言全 PASS（`GET /` 含 `/tingyu-web.js` + `modulepreload` + `type="application/wasm"`，且无 Go 旧前端标记 `__ASSET_V__`）→ 内嵌层确实生效。
- 排查顺序（重要）：全站 404 先看 `EXE_MTIME` 与源码时间，再看 `cargo build` 输出里有没有 `build.rs` 的 dist warning，最后才怀疑路由。

### 10.3 静态资源没有 Range/206

- 事实：`web.rs` 内无 Range 解析，`index_response`/`asset` 都走 `bytes_response` 全量返回；e2e 对静态资源只断 200 + MIME，**不断 206**。
- 为什么可以接受：真正需要断点续传的是音频（`/api/stream/:id`、FNOS `/track/stream` 都有 206 分支），静态资源和它们是两条路径，前端播放器不依赖后者。
- 重新评估信号：前端要做「waveform 预取 / 大 wasm 分片加载」或把静态资源放 CDN 前置时，再把 Range 补进 `bytes_response`。补的时候注意 304 与 206 的优先级（`If-None-Match` 先判）。

### 10.4 FNOS app-center 表格的 `coveredCount` 在 640×360 退化为 1

- 事实：验收断言里有两条互斥的「占用率」断言——严格面积公式（`coveredCount >= 面板面积/单元格面积`）在 640×360 的小画布上只有 1 行可见单元格，必然算出 1；因此实现取「退化时允许 = 1」，并把画布尺寸写进证据串。这是**语义断言**（列表是否真的渲染出可点行），不是像素断言。
- 重新评估信号：真实客户端截图变成 1280×720 后，应改回严格面积公式，否则「只渲染 1 行」的真 bug 会被放过。

### 10.5 641–820px 区间曲目名可用宽度只有约 61px

- 事实：meta 顶栏在该断点使用双行布局，`availableTrackNamePx ≈ 画布宽 - 封面 - 序号 - 时长 - gap`，@641 实测约 61px。e2e 用 `canvas_report` 的字段几何断言「可用宽度与断点一致」，**不校验是否截断**（截断是产品决策）。
- 含义：这个宽度下长标题必然省略号，属于布局约束而非渲染错误。
- 重新评估信号：产品要求「641 宽必须完整显示 8 个汉字」→ 改布局（收窄封面/隐藏时长），不要改测试阈值来迁就。

### 10.6 CSS 载入顺序是硬约束：`app.css` 必须最后

- 事实：`dist/index.html` 的 `<link>` 顺序为 `tokens → themes → base → layout → components → views → responsive → app.css`。`app.css` 承载覆盖层（断点微调、深色补丁），一旦被前移，后加载的 `views` 会把覆盖规则顶掉，症状是「改了样式不生效」。e2e 不测这个顺序（难以稳定断言的构建期约束），靠构建产物 review + 单测 `web.rs:390`（至少保证 css 走 `no-cache`）。
- 重新评估信号：新增任何样式文件都必须插在 `app.css` 之前；若将来引入 CSS `@layer`，这条约束可以放宽为「layer 顺序」。

### 10.7 FNOS admin 门禁缺失（P0，t37 实测发现，**已修：t36**）

- 事实：Go 侧 6+ 条 admin 端点由 `compatAdmin` 包裹（`tingyu/compat.go`：`if !a.db.IsAdmin(name) { compatErr(w, 403, 403, "需要管理员权限") }`）；Rust 侧这些 handler 只做 `require()` 登录校验，没有 admin 判定（`compat/fnos/track.rs:673`、`task.rs:114`）。
- 实测（`%TEMP%\t37_probe_d.py`）：用管理员建一个非 admin 用户 `bob` → FNOS 登录 `code=0` → `POST /music/api/v1/search/index/rebuild`、`POST /track/delete`、`POST /shared-library/scan`、`POST /task/ack` 全部 `code=0` 成功；同一批调用在 Go 版应返回 `code=403`。
- 含义：**越权**。任何能登录的普通用户都能删曲目、重建索引、扫描共享库。e2e 当前**不断言**这条（断言会红），等修好后补一条 `fnos admin 端点（非 admin）→ code=403`。
- **已修（t36）**：`compat/fnos/mod.rs:361` 新增 `require_admin()`（`mod.rs:389` 是普通 `require()`），handler 第一行自行调用（`track.rs:591`、`task.rs:106/117`、`folder.rs:130/291/328/364/383/397/520`）。
- 复验（t56 e2e 常驻断言，全部 PASS）：`POST /track/delete`、`/search/index/rebuild`、`/shared-library/scan` 普通账号 → `http=403 code=403 msg=需要管理员权限`；`POST /task/cancel` 普通账号 → `code=0`（与 ack 同级，不是 admin）；无 Cookie 5 条 → `code=401`。

### 10.8 `/api/online/preview` 越界 Range 返回 502 而非 416（t47 实测，**已修：t54**）

- 事实：折叠点在 **`api/online_api.rs:963-965`**（`preview_proxy`，调用点 `:1157`）——「上游非 2xx」一律折成 `ApiError::BAD_GATEWAY`，于是上游对越界 Range 回的 `416` 被包成 `502`（报文 `{"code":502,"message":"… 416 Range Not Satisfiable"}`）。本机切片路径才是 416（`:1011`，单测 `preview_range_past_eof_is_416` 只覆盖这条）。**同型的另一处是 `:1486-1492`（tee/镜像下载路径 S6），不是本条**。
- 实测（`%TEMP%\t47_probe_stream.py`，netease `2668397359`，4,332,717 B mp3）：`Range: bytes=0-1023` → **206** + `content-range: bytes 0-1023/4332717` + 1024 B + 魔数 `ID3`；整段 GET → **200** + `content-length: 4332717`（收满 4,332,717 B）；越界 `bytes=4432717-` → **502**（Go 与验收口径均为 416）。
- 含义：正常播放不受影响（前两条是主链路），只有越界探测会拿到偏大的错误码；客户端若靠 416 判断「分段边界」会误判成「源站故障」。
- e2e 当前**不**断言这条（会红）；修好后补 `preview 越界 Range → 416` 一条。重新评估信号：把 `RANGE_NOT_SATISFIABLE` 透传（保留 `content-range: bytes */N`）。

### 10.9 上游状态码 → 本机状态码 全量审计（t52 取证；**已修：t54 / t55；t56 复验全绿**）

判定标准（逐条打勾的基线）：4xx 必须原码透传或映射到同族 4xx，不许折 5xx；416 必须带 `content-range: bytes */N`；429 有 `retry-after` 应透传；只有 5xx/连接失败/超时 才允许 `BAD_GATEWAY`/`GATEWAY_TIMEOUT`；上游 404 与本机 404 必须可区分。

#### 结论

- **本类缺陷共 7 处，其中 6 处会误导客户端**（1 处 `cover_backfill` 静默跳过只丢信息、不误导）。
- 误导最重的是 `/api/proxy/image`：4xx 折 502 **并且**把上游错误体按字节判成 `image/jpeg` 发给客户端（`content-length: 0`），前端拿到「一张 0 字节的 jpeg」，比错误码更难排查。
- 附带发现：这些伪 502 会以 **ERROR 级**写进启动日志（本次 14 个探针用例产生 10 条 `ERROR response failed classification=Status code: 502`），把真实故障淹没在噪音里。

#### 逐条结果（真机实测，2026-12-14 20:15–20:18，`tingyu.exe` 107,440,128 B / mtime 20:01:40，端口 53917）

| 端点 | 上游码 | 本机码 | 语义头 | 判定 |
|---|---|---|---|---|
| `/api/online/preview?url=` | 416 | **502** | 丢 `content-range: bytes */1024` | **✗ 应 416 + 该头** |
| `/api/online/preview?url=` | 404 | **502** | — | **✗ 应 404** |
| `/api/online/preview?url=` | 403 | **502** | — | **✗ 应 403** |
| `/api/online/preview?url=` | 429 | **502** | 丢 `retry-after` | **✗ 应 429 + `retry-after`** |
| `/api/online/preview?url=` | 451 | 502（同路径，代码推定） | — | **✗ 应 451** |
| `/api/online/preview?url=` | 500 | 502 | — | ✓ 允许 |
| `/api/online/preview?url=` | DNS/连接失败 | 502 | — | ✓ 允许 |
| `/api/online/preview?url=` | 连上但不发数据 | **无响应（无 504）** | — | **✗ 缺整体读超时** |
| `/api/online/preview?url=（上游认 Range）` | 206 | 206 | `content-range` 原样透传 | ✓ |
| `/api/online/preview（上游忽略 Range）` | 200 | 206 | 本机重算 `content-range` | ✓（单测 `:1916`） |
| `/api/online/preview（本机切、越界）` | 200 | 416 | `bytes */N` | ✓（单测 `:1953`） |
| `/api/online/cover?id=` | 404 | **400** | — | **✗ 应 404（"源站没图"≠"参数错"）** |
| `/api/online/cover?id=` | 403 | **400** | — | **✗ 应 403** |
| `/api/online/cover?id=` | 500 | **400**（代码推定） | — | **✗ 5xx 反折成 4xx** |
| `/api/proxy/image?url=` | 404 | **502** + `content-type: image/jpeg` + 0 字节 | 错误体被标成图片 | **✗ 且投毒类型** |
| `/api/proxy/image?url=` | 403 | **502** | 同上 | **✗** |
| `/api/proxy/image?url=` | 连接失败 | **500 internal** | — | **✗ 应 502/504** |
| `/api/proxy/image?url=` | >12 MiB（本机阈值） | 400 | — | ✓ 本机判定 |
| `/api/cover/:key` | 无上游（纯本地） | 404 | `text/plain` | ✓ 与上游 404 可区分 |
| `/api/stream/:id（本地 Range 越界）` | — | 416 | `content-range: bytes */176444` | ✓ 样板 |
| `/api/stream/:id（转码并发满）` | — | 503 | `retry-after: 2` | ✓ 样板（代码） |
| `/api/online/download（取链阶段）` | 上游 404 | 400（`map_err`） | — | **✗ 同 cover** |
| `/api/online/download（字节抓取）` | 上游 4xx | 任务 `error` 文本 | 码未单列字段 | △ 部分 |
| `cover_backfill 抓图` | 4xx/5xx | **静默跳过**（不计 written） | — | △ 只丢信息不误导 |
| FNOS `track/stream`（在线曲） | 任意 | **302 到源站**（客户端直接看上游码） | — | ✓ 天然透传 |
| FNOS `track/stream`（本地） | — | HTTP 200 + `code:404` | — | ✓ FNOS 约定 |
| `FNOS `hls` 切片` | 无上游（本地切片） | `code:404` | — | N/A |
| ``api/system_api` 下载 ffmpeg` | 非 2xx | 任务文本 `下载失败：HTTP {code}` | — | ✓ 保留码（非 HTTP） |
| ``api/auth` 登录限流` | — | 429 | `retry-after` | ✓ 样板（代码 `api/auth_api.rs:82-88`） |

#### 判定点（代码位置，供派单）

| # | 位置 | 行为 | 误导 |
|---|---|---|---|
| S1 | `rust/crates/tingyu-server/src/api/online_api.rs:963-965`（`preview_proxy`，调用点 `:1157`） | `is_client_error() \|\| is_server_error()` 一律 `Err(format!("上游返回 {status}"))` → `:1157` 统一 502 | 416/404/403/429/451 全变 502，且 `content-range`/`retry-after`/`accept-ranges` 全丢 |
| S2 | `api/media_api.rs:222-224`（`proxy_image`） | 只把 `out.status_mut()` 改成 502，**body 仍是上游错误体**、`Content-Type` 仍由 `pick_mime` 判成 `image/*` | 4xx 折 502 + 错误体投毒成图片 |
| S3 | `api/media_api.rs:192`（`proxy_image`） | 连接失败 → `ApiError::internal`（500） | 5xx 语义错（应 502/504） |
| S4 | `domain/core_backend.rs:2263-2265`（`fetch_cover_bytes`）→ `api/online_api.rs:17-23`（`map_err`） | 非 2xx → `Err(String)` → `map_err` 一律 400 | 上游 404/403/5xx 全变「本机参数错」 |
| S5 | `api/online_api.rs:1151-1154` | 预览客户端只有 `connect_timeout(10s)`，**无整体读超时** | 上游半开连接时本机挂住，永不 504 |
| S6 | `api/online_api.rs:1486-1492`（tee/镜像下载路径） | 与 S1 同型：非 2xx 一律 `BAD_GATEWAY` | 同类（本次未单测，代码同构） |
| S7 | `domain/core_backend.rs:2002`、`:2012`（backfill 抓图） | 非 2xx / 尺寸不符 → `None` 静默跳过 | 只丢信息 |

**§10.8 的根因订正**：t47 那条 `/api/online/preview?id=` 的折叠点在 **S1（`preview_proxy:963-965`）**，不是 `:1486-1492`（那是 tee/镜像路径 S6）；两处同型，修的时候一起改。

#### 修法清单（一句一条，派单用）

1. **[server]** S1：`preview_proxy` 区分 `is_client_error()` / `is_server_error()`；4xx 直接构造 `Response`（带上游 `content-range`、`retry-after`、`accept-ranges`）返回，5xx 才 `Err`；`:1157` 改成「`Err` 只代表连接失败/超时 → 502/504」。
2. **[server]** S2：4xx 分支返回上游 `status` + 上游 `content-type` + 上游 body；不要走 `pick_mime`，也不要 `status_mut()` 改码。
3. **[server]** S3：连接失败 → `BAD_GATEWAY`；配 `connect_timeout` 之外的读超时 → `GATEWAY_TIMEOUT`。
4. **[server]** S4：`fetch_cover_bytes` 返回枚举错误（`NotFound/Forbidden/Upstream/TooLarge`），`cover` handler 映射 404/403/502/400；`map_err` 保留「未配置 → 503」不变。
5. **[server]** S5：预览客户端加 `timeout(Duration::from_secs(30))` → 超时 `GATEWAY_TIMEOUT`（并保留 206 路径不受影响）。
6. **[server]** S6：与 1 同改（tee 路径）。
7. **[server]** S7：backfill 结果里带上失败原因（`{"http": 404}`），别只给 `written`。
8. **[verify]** 修好后补 4 条断言：`preview 上游 416 → 416 + content-range`、`preview 上游 404 → 404`、`proxy/image 上游 404 → 404 且不是 image/*`、`online/cover 上游 404 → 404`；再加 1 条 `preview 半开连接 → 504`（需要可控慢源，放 `SKIP` 组）。

#### 复验（t56，`tingyu.exe` 112,190,976 B / mtime 2026-12-14 22:07:29，`SY_ONLINE_DIRECT_HOSTS=httpbin.org`）

逐条对照上表原始判定（真机原文取自 `tools/verify/err-code-audit.py` 与新增的 `check_err_semantics` 断言）：

| 判定点 | 修前 | 修后实测 | 状态 |
| --- | --- | --- | --- |
| S1 `preview` 416 | 502，丢 `content-range` | `416` + `content-range: bytes */1024` + `accept-ranges: bytes` | ✅ |
| S1 `preview` 404 / 403 / 429 | 全 502 | `404` / `403` / `429`，body 为 `{"code":N,"message":"源站返回 N"}` | ✅ |
| S1 `retry-after` 透传 | 丢 | 上游带则透传（`/response-headers?Retry-After=120` 的 200 路径实测 body 里保留该头；`/status/429` 上游本身不带） | ✅ |
| S2 `proxy/image` 4xx | 502 + `image/jpeg` + 0 字节假图 | `404` + `content-type: text/html` + `233 B` 上游原文（`<!DOCTYPE HTML … 404 Not Found`）；`403` → `403` | ✅ |
| S3 `proxy/image` 连接失败 | 500 internal | `502`（`api/media_api.rs` 改 `BAD_GATEWAY`） | ✅ |
| S4 `online/cover` 上游 404 | 400 | `404`，`{"code":404,"message":"封面地址在源站不存在（HTTP 404）"}`；`403` → `403` | ✅ |
| S5 无读超时 | 半开连接挂住 | `connect_timeout(10s) + read_timeout(30s)` + 外层 `timeout(30s)` → `504`；e2e 因无可控慢源记 SKIP（见 §3.8），单测 `preview_read_timeout_is_504` 覆盖 | ✅（代码 + 单测） |
| S6 tee/镜像路径 | 同 S1 | 与 S1 同改（`ProxyFault::of` 统一取值） | ✅ |
| S7 backfill 静默跳过 | 只丢 `written` 计数 | 逐首带原因：`{"status":"error","http":504,"reason":"单首超过 5s，先记一次失败"}` | ✅ |

**日志噪音回归**（captain 要求的数字）：改前 14 个探针用例产生 **10 行** `ERROR … classification=Status code: 502`；改后同一批用例 + 5 条新断言产生 **0 行**（e2e 新增常驻断言「伪 502 日志噪音 (≤3 行)」，实测 `命中 0 行（改前基线 10 行）`）。仅当上游 5xx/连接失败（设计上就该 ERROR）时才会出现个位数。

**最终跑数**（同一 exe、默认档）：

```
TOTAL=115  PASS=109  FAIL=0  SKIP=6  RETRIED=0  FLAKY_FAIL=0  (48.7s)  RESULT: PASS
TOTAL=115  PASS=109  FAIL=0  SKIP=6  RETRIED=1  FLAKY_FAIL=0  (73.3s)  RESULT: PASS   # 前一跑（弱网重试 1 次即恢复）
```

SKIP 6 条：`online cover 源站封面地址`（该源无可用封面）、`online cover?id=搜索结果`（本次搜索无带封面条目）、`preview 半开连接`（无可控慢源）、FNOS `static/cover`/`playlist/detail`/`playlist/batch-detail`（素材无内嵌封面、无歌单）。**无一条 FAIL。**

#### 取证复现

```powershell
# 1) 起实例（临时 data + 一个 wav 素材 + 随机端口）
python tools\verify\err-code-audit.py --base http://127.0.0.1:PORT --json-out $env:TEMP\audit.json
# 输出：CASE<TAB>用例<TAB>本机码<TAB>关键头<TAB>body 摘要 + SUMMARY 行
# 2) 带外对照（上游自己的行为）
curl -s -D- -o NUL -H "Range: bytes=5000-" https://httpbin.org/range/1024   # 416 + content-range: bytes */1024
```

本次证据快照：`upstream-baseline-416` = `416` + `content-range: bytes */1024`；`preview/upstream-416` = `502` + `{"code":502,"message":"上游返回 416 Range Not Satisfiable"}`。

#### 未覆盖 / SKIP

- `451 Unavailable For Legal Reasons`：没有稳定的公共测试源，按 S1 代码推定（SKIP 原因：无稳定上游）。
- 上游 `429 + retry-after`：httpbin `/status/429` 不带该头，头透传能力只能由 S1 代码推定（SKIP 原因：无可控上游）。
- 超时：本机预览客户端**没有整体读超时**，构造「连上后不发数据」的公开目标不稳定（httpbin `/drip` 对 duration 有限制，实测回落 400 Bad Request），改为代码判定（S5）。

### 10.10 封面索引不共享：补齐/刮削后当次会话取不到图（t47 追加断言，**修前预期红**）

**断言**（`tools/verify/cover_backfill_check.py` ⑤/⑥ 段；单次判定、**不 sleep 不重试**，且不经 `net_assert` 的重试档）：
写入方（`POST /api/online/cover-backfill`、`POST /api/scrape`）落盘后，**立刻** `GET /api/cover/<key>` 必须 200 + `image/*`。

| 路径 | 实测（`tingyu.exe` 111,584,256 B / mtime 2026-12-14 21:02:01） | 判定 |
|---|---|---|
| 补齐 → 立刻 GET | `404`，`len=16`，`content-type=text/plain; charset=utf-8`，key=`v3093fc8f0dcc760b6d4fbb43661311b`（接口报 6620 B，磁盘确有 `…11b.jpg 6620 B`） | **FAIL（红，符合预期）** |
| 重启同一 data 目录再 GET | `200` `image/jpeg` `34862 B` / `6620 B`（两 key 均 200） | PASS（证明文件已落盘，问题在索引） |
| 刮削 → 立刻 GET | 本轮 `changed=0 applied=- reason=-`（源搜索不可用→无候选） | SKIP（构造不出写入） |
| 上传 → 立刻 GET（对照，**不同路径**） | server 侧已验 `200` + 248 B（本轮未复跑） | 不作为本项证据 |

**根因**：索引在 `tingyu-core/src/media/cover.rs:143-149` 建一次；补齐/刮削各自 `CoverStore::open` 出独立实例（`rust/crates/tingyu-server/src/domain/core_backend.rs:3084`、`:3091`），新增只进它自己的 `RwLock<HashMap>`；`cover.rs:197` 索引 miss 后只做**精确文件名** `dir.join(key)`（key 无扩展名 → 必然 miss）。

**影响**：前端「本地封面全 404」在这两条入口上仍未修完 → 矩阵封面行暂不标 ported；upload 那条是共享实例，不得顶替。

**附带（P3）**：`/api/scrape` 无候选时 `applied`/`skipped`/`error` 全空、`changed=0`（`domain/core_backend.rs:1866-1876`、`:1943-1954`），前端无法区分「无候选」与「已是最新」。

#### 本轮跑次与「外网抖动」判读

```
TOTAL=107  PASS=103  FAIL=0   SKIP=4  RETRIED=0  FLAKY_FAIL=0  (40.7s)  RESULT: PASS   # 基线档首跑
TOTAL=107  PASS=100  FAIL=2   SKIP=5  RETRIED=4  FLAKY_FAIL=2  (55.0s)  RESULT: FAIL   # 同参数复跑
TOTAL=128  PASS=122  FAIL=0   SKIP=6  RETRIED=0  FLAKY_FAIL=0  (50.9s)  RESULT: PASS   # -Authz
TOTAL=129  PASS=124  FAIL=0   SKIP=5  RETRIED=0  FLAKY_FAIL=0            RESULT: PASS   # -Authz -Backfill
TOTAL=106  PASS=101  FAIL=0   SKIP=5  RETRIED=1  FLAKY_FAIL=0  (88.1s)  RESULT: PASS   # -Backfill（⑥ 启用）
BACKFILL|TOTAL=8|PASS=5|FAIL=1|SKIP=2   # ⑤ 红、⑥ SKIP
```

同一 exe、同一参数的两次基线档结论不同，差异只在外网：启动日志有 `源搜索失败 source="wy"|"kg" error=network: timeout …`。→ **基线档在弱网下不可单次判决**，报告一律给两轮；`-Authz`/`-Backfill` 段不受影响（越权与封面落盘都不依赖外网）。

### 10.11 判读须知：这套数字到底怎么读（附「验证方法本身的 bug」分类）

历史报告里出现过 `TOTAL=107` 与 `TOTAL=102` 两个基线档数字，容易被误读成「断言丢了」。真相是**同一份脚本 + 同一份开关，`TOTAL` 本身会变**。读这套数字按下面五条走。

**先分类，别把它们当成五个平行的偶发问题。** 本节记录的是「验证方法本身的 bug」，只有两类：

| 类别 | 含义 | 本节条目 | 典型外部表现 |
| --- | --- | --- | --- |
| **A 类：断言/探针设计缺陷**（测量工具的问题） | 判据写错、口径没对齐，或者**观测手段反过来影响了被测对象** | ① `TOTAL` 随外网变、② 弱网单次判决、③ 级联 SKIP、**④ 观测改变被测对象**、**⑥ 用 mtime 判「包陈旧」** | 「报告说有 bug，其实是测量方式的问题」——最坏情况是让一个正常的产品被判红 |
| **B 类：覆盖不足**（测试范围的问题） | 被测路径没走到，单测只覆盖本机近似 | ⑤ 单测只覆盖本机路径（FNOS HLS / 封面索引） | 「测试全绿但真机上坏」，缺的是**跨进程/跨会话**的观测点 |

判读顺序因此是：**先看是不是 A 类**（报告本身错了？），**再看是不是 B 类**（真缺覆盖？），最后才怀疑产品代码。A 类最危险的地方不是误报，而是它会**伪造一个不存在的前提**——④ 就是「功能坏了」被证伪成「探针把 wasm 打 trap」的例子。

**① `TOTAL` 随外网状态变（在线 3 条 FAIL → SKIP）**
online 的「搜索 / 取链 / 歌词」三条在外网探测**不可达**时按设计**改记 SKIP 而不是 FAIL**，于是 `TOTAL` 与 `SKIP` 同步移动（`115 ↔ 112`、`107 ↔ 102`）。判据：先看 `SKIP` 是否同步变大，再看输出里 `# 外网探测：不可达` 那行；两者为真即非断言缺失，**不要**去脚本里找「少了的断言」。

**② 弱网下单次跑不可判决**
同一个 exe、同一组参数连跑两次，实测出现过 `PASS=103 FAIL=0` 与 `PASS=100 FAIL=2`，差异全部落在 stderr 的 `源搜索失败 source="wy"|"kg" error=network: timeout`。→ 报告一律给**两轮**数字；`net_assert` 的重试只能救「偶发一次」，救不了整段网络塌掉，后者要按 SKIP / 级联 SKIP 读，不能直接判红。

**③ kuwo `search.kuwo.cn` timeout 会级联改判一批**
搜索拿不到条目时，`/api/online/chart`（榜单详情）、`/api/online/resolve`（取链 + 标签）、封面「选材型」断言都会因为缺 `source:id` 记 SKIP，`chart/meta` 也可能返回空列表。这是**级联 SKIP**，不是新增缺口；要确认源头只需看 `源搜索失败` 那条日志。

**④ 观测会改变被测对象：探针把 wasm 打 trap，伪造了「收藏偶发不触发」（t65 推翻，t67 固化为闸门）**

t53 一度判定「行内收藏按钮偶发不触发（4 次坏 2 次）」。真相是**诊断探针自己把点击路径打断了**：为定位问题在收藏按钮上临时加了 `on:mousedown` / `on:mouseup` / `on:click` 三个处理器，内部调用 `element.tag_name()` / `element.get_attribute("class")` / `element.closest("[data-row-id]")` 并 `console::log`。本仓 wasm-bindgen 0.2.130 + debug 构建下，这类「JS→wasm 字符串回传」会稳定踩到：

```
panicked at wasm-bindgen-0.2.130\src\rt\mod.rs:843:5:
assertion failed: old_size > 0          // __wbindgen_realloc
RuntimeError: unreachable               // __rust_abort
```

handler 当场中断——**不发请求、不改 `aria-pressed`、不写日志**，从外部看与「按钮没绑事件」一模一样。撤掉探针后同一条链路 CDP 真鼠标 **20/20 全绿**（两种 profile：已缓存 / 全新）。

这条教训的特殊性在于：它不在被测代码里，也不在断言里，而在**观测动作本身**。同类风险适用于任何「在热点路径里插桩」的做法（临时日志、`Reflect` 写全局数组、DOM 读取）。处置已固化为两处机器闸门（t67）：

- **静态**：`python tools/verify/probe_purity_check.py` 扫 `tingyu-web/src` 的 168 个事件处理器闭包体，命中 `get_attribute(` / `tag_name(` / `closest(` / `class_name(` / `console::log*` / `dyn_into::<HtmlElement>` 即非零退出（当前 0 命中）；自测通过「临时注入 3 处探针 → 报 3 条 → 原样还原（sha256 一致）」验证过它能变红。
- **运行时**：`tools/verify/ui_favorite_probe.mjs`（`run-e2e.ps1 -UiProbe`，默认关）用真鼠标点 10 次，三条判据——`POST /api/favorite` 条数 == 点击数、每次 `aria-pressed` 都翻转、console 里 0 条 `old_size > 0`/panic。

**⑤ 「单测只覆盖本机路径」的第二个例证（FNOS HLS，t36 实测抓到两个真 bug）**

- `-hls_fmp4_init_filename init.mp4` 是相对**进程工作目录**解析的：所有会话共用同一份 init 段，`/track/hls/<guid>/init.mp4` 永远读不到（改前 38 字节 / 改后 764 字节）。
- HLS handler 会 `ensure()` 现起 ffmpeg：`quit` 之后 m3u8 仍能拉到，与 Go 返回 404 的行为相反。

同型的第三个例证是 §10.10（封面索引不共享）。三者共性是：**凡是「跨进程 / 跨会话共享的资源」，本机单测与单次 e2e 都照不到，必须用「写入方 + 读取方」两条独立路径去验**（§10.10 用的就是 `cover-backfill` 写入、`/api/cover/<key>` 立即读取，中间不 sleep、不重试）。

**本节两类 bug 的处置方式不同**：A 类（含 ④）修的是**测量方式**——要么把判据拆细（① ② ③）、要么把观测移出热点路径（④ 改为 CDP 侧观测 + 静态闸门）；B 类（⑤）修的是**覆盖范围**——加「写—读」两条独立路径的断言。把 A 类当 B 类处理（去改产品代码）会白改，反过来把 B 类当 A 类处理（去改断言）会把真 bug 洗成 SKIP。

**⑥ 用 mtime 判「包陈旧」= A 类误报（t67 假阳性 → t77 证伪 → t78 改内容判据）**

`dist/` 比源码新/旧**不能**用来判断「跑的是不是当前这份前端」：**mtime 新 ≠ 内容变**。t77 实证——`trunk build` 用 CopyFile 复制 `target/wasm-bindgen/debug/tingyu-web_bg.wasm` 并**保留源 mtime**，而且 `cargo clean -p tingyu-web` 只清 host target、wasm32 产物仍 Fresh 不重跑 bindgen；所以「重建」后 wasm 仍是 `sha256[:16]=95530822EB06C273`、84,529,296 B，与 22:36 那个包**逐字节相同**。t67 当时据「dist mtime 22:36 < 源码 23:47」判定「在测旧包」，随后那 10 条 `codes=400` 的真实原因是**服务端 `FavBody` 缺 `trackId` 别名**（已开 t76），不是旧包。

→ **判据改成内容级**：（a）硬 FAIL——`dist/index.html` 引用的每个本地资源都在 dist 里存在（包残缺/换名/构建中断的唯一硬信号）；（b）硬 FAIL——`dist/build-stamp.json`（若有）的 `wasmSha256_16` 与 `sha256(dist/tingyu-web_bg.wasm)[:16]` 一致；（c）**软 WARN**——`src/**` 最新 mtime 比 dist 新 **只 WARN，不进 `RESULT: FAIL`**。后续 t82 会在二进制里编入编译期权威戳（`build.rs` 记录内嵌 dist 的 `wasmSha/indexSha/jsSha/builtAt/files/bytes`，经 `GET /api/system/web-meta` 暴露，`source` 区分 `dist|exe-side|explicit|embedded`），届时「是不是当前这份 dist」读该端点比对，mtime 与 stamp 文件只作辅助。

所以遇到 UI 行为异常，**先查服务端契约与点击落点，不要先怀疑包新旧**。

**t78 落地（机器闸门，§3.9）**：`tools/verify/dist_freshness.py` + `e2e_acceptance.py::check_dist_gate()`，**排在所有 UI 类断言之前**。三条硬 FAIL：引用资源齐全、`build-stamp.json` 的 `wasmSha256_16`（存在时）、index.html 声明的 SRI 与产物字节一致；两条只 WARN：`src/**` 比 dist 新、exe 比 dist 旧。实测证据：

- **删资源必须红**（真机，不是副本）：把 `dist/tingyu-web.js` 改名 2 秒 →
  `[FAIL] dist index.html 引用资源齐全 (12 个)  缺 1 个：/tingyu-web.js(modulepreload)`
  `[FAIL] dist index.html SRI 与产物一致 (2 个)  /tingyu-web.js(文件缺失)`
  `DIST|files=5|pass=2|fail=2|skip=1|warn=0` / `DIST_RESULT: FAIL`（exit 1）；还原后 sha256 `D2BDEC25B004C47F` 前后一致，`DIST_RESULT: PASS`。
- **stamp 改一位必须红**：`wasmSha256_16=00FA8289C211AADB` 而实际 `70FA8289C211AADB` →
  `[FAIL] dist build-stamp.json 哈希一致  stamp=00FA8289C211AADB 实际=70FA8289C211AADB bytes=84851794` / `DIST_RESULT: FAIL`；写对（`70FA…`）时 PASS，删掉文件回到 SKIP（t82 落地前就是这个状态）。
- **只改 mtime 必须只 WARN**（这才是本次订正的核心回归锁）：把 dist 全体 14 个文件 mtime 改成 `2026-12-14 23:30`、内容一字未动 →
  `[PASS] dist src/** vs dist 时间戳（只 WARN）  WARN| dist 可能过期（内容相同则无害）：src=…state.rs(2026-12-15 01:16:21) dist=…favicon.svg(2026-12-14 23:30:00) 差 106.4 分钟`
  `DIST|files=5|pass=4|fail=0|skip=1|warn=1` / `DIST_RESULT: PASS`（exit 0）；mtime 已按快照还原。
- 自动化副本自测：`python tools/verify/dist_freshness.py --selftest` → A 基线 PASS / B 删 `/css/tokens.css`→`缺 1 个：/css/tokens.css(stylesheet)` FAIL→恢复 PASS / C stamp 对→PASS、改一位→FAIL / D 源码更新→`fail=0 warn=1` PASS，`SELFTEST_DIST_RESULT: PASS`。
- e2e 侧接入后的整轮：`TOTAL=129 PASS=123 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（57.7s）→ `RESULT: PASS`；`DIST|files=6|pass=5|fail=0|skip=1|warn=1` + `[PASS] purity PURITY|hits==0 files=50 handlers=168 hits=0`。

**仍不能证明的事**：「exe 里嵌的就是当前这份 dist」。`-SkipBuild` 时 exe 早于 dist 只会得到一条 WARN（实测差 64.6 分钟）——真正的权威判据要等 t82 的 `GET /api/system/web-meta`（`source=dist|exe-side|explicit|embedded`），届时把第 6 条 WARN 换成端点比对。

> **t91 补充（这条 WARN 现在是恒定行）**：它原本只在「exe 早于 dist」时被 append，导致 `-SkipBuild` 与非 `-SkipBuild` 的 `TOTAL` 不同（128 ↔ 129）。t91 起该行恒定输出（早于 → `WARN`、不早于 → `PASS(exe newer)`、无 `--exe` → `SKIP`），**三个方向都不参与 `RESULT` 判定**，`dist` 组恒为 6 行，`TOTAL` 不再随构建次序变化。用户可见的判读说明写在 §12 开头。

### 10.12 登录是 CPU 热点：同步 PBKDF2 会饿死 worker（t63 实测，已修）

**现象**（同一台 16 核机，`POST /api/auth/login` 与 `/api/track/list` 同进程）：

| 构建 | 场景 | 改前 | 改后 |
|---|---|---|---|
| debug | 串行 5 次登录中位数 | **4335ms** | **229ms** |
| debug | 24 并发登录期间 `/api/track/list` | p95 1.3ms / **max 4443.9ms** | p95 1.3ms / **max 45.1ms** |
| release | 串行 5 次登录中位数 | **298ms** | **277ms** |
| release | 24 并发登录期间 `/api/track/list` | p95 0.9ms / **max 682.6ms** | p95 0.9ms / **max 20.4ms** |

**两个独立成因，缺一不可**：

1. **同步调用占死 worker**：`password::verify` 是纯 CPU 的 PBKDF2-SHA256（210_000 轮），改前直接在 async handler 里跑，一次登录霸占一个 tokio worker；并发登录打满 worker 后，同进程的 `/api/track/list` 只能排队（`max 4443.9ms` 就是这么来的）。
2. **无优化构建下纯 Rust 实现极慢**：同一算法 Go 版有汇编级 sha256（~90ms），Rust 侧自实现 SHA-256 在 debug（无优化）下要 4s 量级。

**修法**（不降强度）：

- `tingyu-core/src/infra/password.rs` 新增 `verify_async` / `set_password_fields_async`（`tokio::task::spawn_blocking`；阻塞池任务 panic 时**退回调用线程重算**，宁可慢也不放行/误拒），并加两条「与同步版等价」的单测。
- 所有同步 PBKDF2 入口改 async：`api/auth_api.rs` 6 处、`compat/fnos/{sys,auth}.rs`（新 `credentials::verify_async`）、`compat/subsonic/auth.rs`（`authenticate` / `password_ok` 改 async，唯一调用点 `subsonic/mod.rs` 加 `.await`）。`state.rs::ensure_admin` 仍同步 —— 它只在 boot 阶段、尚无并发请求时跑。
- **迭代数不动**：`PBKDF2_ITERATIONS` 仍是 210_000，与 Go `password.go` 的 `pbkdf2Iterations` 逐条一致（OWASP 600k 下限与树莓派 NAS ~90ms/次 的折中）。真正的 4s 来自「无优化」，不是「轮数太多」。
- 只给承载该算法的 crate 提优化级别（`rust/Cargo.toml`）：`[profile.dev.package.tingyu-core] opt-level=2`、`[profile.test.package.tingyu-core] opt-level=2`、`[profile.release.package.tingyu-core] opt-level=3`。

**代价（别只看收益）**：

- 按包覆盖 opt-level 只影响该 crate，但会牺牲 `tingyu-core` 的**逐行调试体验**：断点里局部变量可能被优化掉、单步会跳行。要调试 core 内部（尤其 PBKDF2 / 扫描逻辑）时，临时把这三段注释掉再 `cargo build`。
- `[profile.test.package.tingyu-core]`（继承 dev）会让 `cargo test -p tingyu-core` 比「完全不优化」快一大截：看到 core 测试变快**不是**测试变少了。
- **release 的收益很小**：298ms → 277ms（约 7%，因为 release 本来就有 `lto` + `codegen-units=1`，`opt-level="z"` 只影响体积策略）。release 侧真正被修掉的是**并发不饿死**（682ms → 20ms）。所以别为了「release 更快」去动这套 profile：**300ms 级别的 release 登录延迟是当前实现的正常水位**，要再快只能换 SHA-NI/汇编实现，属于另一件事。

**e2e 护栏（`tools/verify/e2e_acceptance.py::check_login_perf`，`run-e2e.ps1` 会把 `--exe` 透传进来）**：

1. `POST /api/auth/login` 串行 5 次中位数 ≤ 预算（`release 600ms` / `debug 1200ms`）；
2. `os.cpu_count()+8` 并发登录期间 `GET /api/track/list` p95 ≤ 预算（`release 200ms` / `debug 1000ms`），并要求并发登录全部 `200 + code 0`。

**预算口径（防漂移）**：上表数字与预算都按 **16 核**标定；`CALIBRATION_CORES = 16`，实际预算 = 基准 × `max(1, 16/核数)`（8 核 ×2、4 核 ×4）。断言 detail 里同时打印**实测核数、缩放系数、中位数、样本全量**，所以在慢机器上红了能一眼分清「环境慢」还是「真回归」。判定性质是**回归护栏**（拦「又退回秒级」），不是性能指标 —— 不要拿它当 SLA。

**当前实测（本机 16 核，debug exe 111,217,152 B）**：`profile=debug 核数=16 缩放=×1.00 median=236ms budget=1200ms` / `并发=24 登录成功=24/24 tracks_p50=6ms p95=19ms max=24ms budget=1000ms`。

---

### 10.13 `/api/online/preview` 的超时语义：半开连接回 502 而非 504，且头已返回后没有总预算（t66 实测）

本节记录 t66 把「半开连接」从固定 SKIP 换成真断言后暴露的**两个真缺陷**。断言本体在 §3.8 第 6–8 条，`tools/verify/e2e_acceptance.py::check_err_semantics` 末尾，本机慢源 `class SlowUpstream`。

**实测（`tingyu.exe` 111,217,152 B / mtime 2026-12-14 22:31:13，`SY_ONLINE_DIRECT_HOSTS=httpbin.org,127.0.0.1`）**

| 场景（stub 行为） | 期望 | 实测 | 判定 |
|---|---|---|---|
| `/silent`：TCP 连上，**一个字节都不回**（静默 120s） | `504`（`GATEWAY_TIMEOUT`）@30s | **`502`** @**30.0s**，`{"code":502,"message":"试听取流失败：error sending request for url (http://127.0.0.1:58190/silent)"}` | FAIL |
| `/drip`：立刻 `200` + 声明 10 MB，此后 **1 KB/2s** 永不结束 | 不该被 30s 判死 | `200`，8s 内连续收到 `5,120 B`，无 504 | PASS |
| `/fast`：立刻吐完 4 KB | `200` + `4,096 B` | `200`，`4,096 B`，0.02s | PASS |
| 头返回后彻底静默（`/silent` 之后的形态，人工探针） | 期望 504 | 客户端**收不到 504**：连接在 14.3s 被重置（`ConnectionResetError [WinError 10054]`），`len=0` | 见缺陷 2 |

**缺陷 1：`read_timeout` 的错误没被认成「超时」→ 落到 502 分支**

- 代码意图（`rust/crates/tingyu-server/src/api/online_api.rs`）：`PREVIEW_TIMEOUT = 30s`（`:1169`）、`connect_timeout(10s) + read_timeout(PREVIEW_TIMEOUT)`（`:1170-1172`）；`preview_proxy` 的 `rb.send().await.map_err(...)`（`:994-1016`）明确分两支——`e.is_timeout()` → `GATEWAY_TIMEOUT` + 「源站响应超时（N 秒内未返回）」，否则 → `BAD_GATEWAY` + 「试听取流失败」。
- 实际：reqwest 的 `read_timeout` 在「连上但响应头一直不来」时，抛的是 **send 阶段的通用错误**（文本 `error sending request for url (...)`），`e.is_timeout()` **返回 false** → 走 `BAD_GATEWAY` 分支 → 502。同一时刻外层的 `tokio::time::timeout(PREVIEW_TIMEOUT, ...)`（`:1177-1189`）也是 30s，两个 30s 同时到点，**内层先返回 Err**，外层那个能产出 504 的分支根本没机会执行。
- 为什么单测没抓到：`preview_read_timeout_is_504` 用的是 `mock::MockServer`，「不回」表现为 mock 侧另一种终止形态，被归成 timeout；真机是 reqwest 的 read-timeout 错误。这正是 §10.11「单测只覆盖本机路径」的同一类盲区（第三个例证见 §10.10、第四个见 §10.11 的 FNOS HLS）。
- 修法（择一，二者都能让第 6 条转绿）：
  1. **按语义判超时**：`e.is_timeout() || e.to_string().contains("timed out")`，更稳的是沿 `std::error::Error::source()` 链匹配 `std::io::ErrorKind::TimedOut`；
  2. **拉开两个超时**：`read_timeout(25s)` < 外层 `PREVIEW_TIMEOUT(30s)`，让外层先赢、稳定走 `Err(_) → 504`；顺带让「连接失败」与「读超时」不再同时到点竞争。
- 影响面：客户端看到 502 会当成「源站/网关坏了」去重试或提示网络故障，而真实原因是上游不响应；`retry-after` 语义也没法据此下发。日志侧同一条会以 **ERROR 级** `response failed classification=Status code: 502 Bad Gateway latency=30012 ms` 落盘，把真实故障淹掉（§3.6「伪 502 噪音」那条断言也因此连带变红）。

**缺陷 2：响应头已经返回之后，没有「总时长/总字节」预算**

- 事实：外层 `tokio::time::timeout(30s, preview_proxy(...))` 只包住「拿到响应头」这一段；头一到就 `Ok(r)` 立刻返回（`:1204`），body 是**流式**转发的，此后只剩 `read_timeout`——它管的是「两次读之间 30s 无字节」。
- 推论（已实测两条）：①`/drip` 这种「慢而不死」的流应当继续传（1 KB/2s 永不触发 read_timeout），**这不算缺陷**，是设计取舍（注释里写明「不会截断正常长曲」）；②但「头返回后上游彻底挂起」也不会给客户端一个可解释的 504：服务端在 read_timeout 后只是中断流，客户端拿到的是**连接重置/截断的 200**（实测 14.3s 重置）。
- 结论：`preview` 的 504 **只覆盖「连上且连头都没有」这一种**。若产品上要求「头已返回后也必须给 504」，得在 body 转发上加总预算（`Body::wrap_stream` 里计时/计数，超限后让流返回错误），属于**行为变更**，需要先确认前端的处理方式；当前报告按「已知限制」记录，不当作回归。

**为什么这三条必须留在 e2e 里**：它们打的是「本机行为 + 上游不可控」的交界处，任何单测都只能用 mock 自证；而 `SY_ONLINE_DIRECT_HOSTS` + 本机 `port 0` stub 能在**不改生产配置、不依赖外网**的前提下把真机路径跑出来。以后改 `preview` 的超时/错误码，先看这三条是红是绿。

**收尾实测（t69 部分落地）**：`tingyu.exe` 111,393,792 B / 23:18:06 这一版已把 `Timeout` 单独成类，半开连接 **30.0s 回 504**、`message` 是「源站响应超时（30 秒内未返回）」（与 502 的「试听取流失败」区分开了），§3.8 第 6 条转 PASS。**未落地的半截**：504 仍以 **ERROR** 级写日志（`classification=Status code: 504 Gateway Timeout`），t69 要求的「504 记 WARN、502 才 ERROR」还没生效。

---

### 10.14 SSRF 断言第一次跑就红：`-SkipBuild` 撞上「t92 之前的二进制」（t97 实测）

`check_ssrf` 刚接进默认路径时（t97），`-SkipBuild` 用的是 `D:\AItool\rust\target\debug\tingyu.exe`（112,038,400 B / **02:23:57**），源码里 t92 的防护**已经写好了**（`api/media_api.rs:257-283` 白名单 → IP 黑名单 → 钉 IP，`:316` `Policy::none()`），但那个二进制里**没有**：

```
[FAIL] ssrf 回环直连 127.0.0.1:<自身端口>/healthz → 4xx   http=200  body={"code":0,"data":{"ok":true,"time":…},"message":"ok"}
[FAIL] ssrf 十进制 2130706433:<自身端口> → 4xx             http=200  （同上）
[FAIL] ssrf 八进制 0177.0.0.1:<自身端口> → 4xx             http=200  （同上）
[FAIL] ssrf 云元数据 169.254.169.254 → 4xx 且无 error sending request
       http=502  body={"code":502,"message":"拉取失败：error sending request for url (http://169.254.169.254/latest/meta-data/)"}
[FAIL] ssrf 白名单放行后仍按 IP 拒（黑名单优先于允许表）    http=200
[FAIL] ssrf 本机 302→内网 healthz 被前置拦截（未跟随）      http=200  （跟到了 /healthz，拿到 {"code":0}）
[FAIL] ssrf 公网 302→元数据 不跟随重定向                    http=403  （httpbin 拒跳内网，见 §3.10 说明）
→ TOTAL=138 PASS=125 FAIL=7 SKIP=6   RESULT: FAIL
```

`cargo build`（全量，56s）换成 112,097,280 B / **02:58:36** 后又跑两轮，9 条全 PASS、`FAIL=0`。

三条可复用的判读结论：

1. **这是「陈旧二进制」类误判的另一面**：同一份源码、同一个 `-SkipBuild`，跑出的是**旧代码的真实行为**（SSRF 敞开 + 端口 oracle 泄漏），不是脚本 bug。§10.11⑥ 说的是「旧包会让 UI 断言假红」，这里是「旧 exe 会让安全断言**真红**」——两者都靠 `EXE_MTIME` vs 源码 mtime 识别，但处理方向相反：前者先怀疑测量对象，后者必须先重建再下结论。
2. **安全断言天然是「红得起来」的**：不需要像 dist 闸门那样手工造 `Policy::none()` 副本，t92 落地前的真实二进制就是现成的「关掉防护」样本。t97 的会红证明因此是**真机取证**（7 条红），比改代码副本更强——改副本还得有一份完整 target 目录才编得动。
3. **别把「502 + error sending request」当成「上游不可用」**：这条 body 里带着完整目标 URL，客户端据此能区分「连不上 vs 连上了超时」，就是端口扫描 oracle。判据必须查 body 文本，不能只看状态码（§3.10 第 4 条的 forbid 列表就是干这个的）。

---

### 10.15 为什么会出现「exe 内嵌的是旧前端」，以及发布时的顺序（t107）

**现象**：同一份源码，`trunk build` 之后直接用旧 exe 起服务，`GET /` 与 `GET /tingyu-web.js`
的字节数、sha256 都与磁盘 `rust/crates/tingyu-web/dist` 不一致；更糟的是内嵌旧包的登录页
发的是 `{"password","user"}`，而服务端只认 `{"username","pw"}` → `POST /api/auth/login`
**400**，也就是**发布出去的二进制根本登不进去**（t105 审计的 P0-01）。

**机理**（t82 查清，这里只记结论）：`rust/crates/tingyu-server/build.rs` 在**编译期**对
`dist` 算 sha256、用 `include_bytes!` 把字节嵌进二进制（`TY_WEB_*` 环境变量）。之后
`trunk build` 只更新 `dist` 目录，**不会**让 `tingyu-server` 重新编译，于是 exe 里永远是
构建那一刻的旧包。`GET /api/system/web-meta` 只报「我嵌的是什么」，不报「和磁盘差多少」。

**发布前置动作（顺序不能反）**：

```bash
# 1) 先出前端（dist 变了才有东西可嵌）
(cd rust/crates/tingyu-web && trunk build --release)
# 2) 再编服务端（build.rs 在这一步对 dist 算指纹并内嵌）
cargo build --release -p tingyu-server
```

反过来（先 `cargo build` 再 `trunk build`）得到的二进制永远落后一版；`-web` 只是运行期
绕过，不改变「发布物里嵌的是哪份」。

**机器闸门（t107 起默认跑）**：`tools/verify/webmeta_check.py` + `e2e_acceptance.py` 的
`check_web_meta(ctx)`（与 `check_dist_gate` 同级、计入 `TOTAL`）。判据：`web-meta` 若
`embedded:true`，把 `data.wasmSha/indexSha/jsSha` 与磁盘 `dist` 三份文件的 sha256 逐项比对，
任一不等 → **FAIL**，detail 逐行写「磁盘 X vs 内嵌 Y」并给出重建命令；`embedded:false`
（`-web`/exe 旁 `web/`）→ **SKIP**（服务的是磁盘包，内嵌一致性无从判断）。

**三方向实测（2026-12-15，exe 构建于 04:19:27）**：

| 方向 | 起法 | 结果 |
| --- | --- | --- |
| ① 纯内嵌（旧包） | exe 复制到无 `web/` 的临时目录，不加 `-web` | **FAIL**：`wasm: 磁盘 3cd94d3683aa vs 内嵌 70fa8289c211`、`index: de424914cab7 vs 1730b73855c7`、`js: 86c6002a0c63 vs d2bdec25b004`，exit 1 |
| ② 磁盘包 | 同一 exe 加 `-web D:\Documents\飞牛音乐\rust\crates\tingyu-web\dist` | **SKIP**：`source=explicit`、`embedded=False` |
| ③ 重建后纯内嵌 | `CARGO_TARGET_DIR=D:\AItool\rust\target-t107 cargo build -p tingyu-server`（默认 target 的 exe 被队友实例占用，`os error 5`），产物 114,369,024 B @06:12:09，复制到无 `web/` 的目录起 | **PASS**：三份 sha 全等（`3cd94d3683aa` / `de424914cab7` / `86c6002a0c63`）；`POST /api/auth/login {"username":"admin","pw":"admin"}` → **200**；`GET /` 14,099 B = 磁盘 14,099 B，`GET /tingyu-web.js` 55,788 B = 磁盘 55,788 B |

**CI / Docker 现状（只记录，不改）**：`.github/workflows/image.yml` 的顺序是对的——
`build web dist (trunk)`（~L90-94 `trunk build --release`）在 `build server binary`（~L97-101
`cargo build --release --locked -p tingyu-server`）之前。`docker/Dockerfile` 本身**不跑 trunk**
（builder 阶段 `COPY rust/` 后直接 `cargo build --release --locked -p tingyu-server`，见 L40-41），
它依赖「镜像构建前树里已有 dist」这条外部约定；若有人跳过 trunk 直接 `docker build`，
会打出没有前端（或旧前端）的镜像——属于流程风险，建议 compat 在 Dockerfile 里加一行
`RUN test -f rust/crates/tingyu-web/dist/tingyu-web_bg.wasm || (echo '先 trunk build' && exit 1)`。

---

## 11. 跑 UI 类验收的前置与收尾（`-UiProbe` 类任务，t67 起）

UI 类验收（起真 Chrome 点页面）与 HTTP 类不同：**它会留下进程和 profile 目录**。此前累积的 202 个测试 chrome 进程 + 4 个 temp profile 目录（t41 / t50 / t53 / t65）已经由 captain 手工清过一次——清理成本远高于写脚本时的几行 finally。所以从 t67 起，凡是起浏览器的验收脚本都必须满足下面五条，`run-e2e.ps1 -UiProbe` 的脚本按此实现。

1. **一次性的 profile 目录**：`%TEMP%\t67-<随机>`（`New-Item -ItemType Directory`），不要复用别人的 profile，也不要落在仓库里。
2. **端口交给系统**：`--remote-debugging-port=0`，然后从 profile 目录下的 `DevToolsActivePort` 读真实端口（第一行端口、第二行 ws 路径）。**不许硬编码**，也不许复用别人可能在用的端口。
3. **`try/finally` 保证关**：正常路径走 `Browser.close()`；断言失败 / 超时 / `Ctrl+C` 也必须走到 `finally`。CDP 关不掉就用 child 进程 PID 兜底：`taskkill /PID <pid> /T /F`。
4. **删干净或在 RESULT 里认账**：结束时递归删 profile 目录；**删不掉就打印路径，并在 `RESULT` 行加 `LEAK=<路径>`**，不许静默留着。
5. **收尾自检要打印**：统计「本次由我启动的 chrome 进程」并全部清掉 → 打印 `CLEANUP=ok killed=N`；一个都没有 → `CLEANUP=none`。这样报告里一眼能看出有没有泄漏。

**绝对不许 `Stop-Process -Name chrome` 一把梭**：本机常驻 9 个用户自己的 Chrome + 5 个 DSH 托管浏览器进程，误杀就是事故。只清 `--user-data-dir` **落在自己那个临时目录下**的进程，判据用 CIM：

```powershell
Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" |
  Where-Object { $_.CommandLine -like "*$profileDir*" } |
  ForEach-Object { taskkill /PID $_.ProcessId /T /F }
```

同样的原则适用于其它会起子进程的验收（ffmpeg 转码、node LX 宿主）：**谁的子进程谁负责收**，收不掉就在 `RESULT` 里标出来，别留给下一个人。

### 11.1 进程「莫名其妙没了」怎么判：先看 `[exit]` / `[panic]`，再看启动方式（t88）

t79 真机验证时出现过一次「跑在 62311 的服务端自行退出、Windows 事件日志 0 条」。t88 把这件事做成可判读的：

**先查日志**（`SY_LOG`/`SY_LOG_FILE` 指定的文件，或 stderr）。t88 起所有退出都留痕：

| 日志行 | 含义 | 退出码 |
|---|---|---|
| `ERROR [exit] 数据目录已被另一个听屿实例占用：<data_dir>（pid=…，监听 …，启动于 …）` | 同一份数据目录已有实例（t95 起有 OS 级单实例锁：Windows `LockFileEx`、Unix `flock`；锁加在 `<data_dir>/.lock` **EOF 之后 64 KiB 处的 1 字节**，不动文件内容，所以第二个实例还能读出 pid/地址写进报错） | `2` |
| `ERROR [exit] 监听 … 失败；若该地址已被占用，通常是端口被别的听屿实例占着…` | 端口被占用（不同数据目录、同端口，或与他人都不是听屿的服务撞车） | `2` |
| `ERROR [exit] 启动失败（状态初始化）：…` | 数据目录/配置初始化失败 | `2` |
| `WARN [exit] 按 /api/restart 请求退出…` / `INFO [exit] 进程正常收尾退出 pid=… restart=true` | 有人点了「重启」（有意的） | `0` |
| `WARN [exit] 重启完成交接：新进程 pid=… 已拉起来，本进程… 退出` | `/api/system/restart` 交接（有意的） | `0` |
| `ERROR [panic] <消息> location=<文件:行:列> thread=… pid=…` + 缩进 backtrace | 进程内 panic（release 是 `panic=abort`，进程立刻终止） | 非 0 |
| 一条都没有，且 `ExitCode` 是 `-1` / `3221225786 (0xC000013A)` | **外部带走**：父 shell/任务回收、控制台关闭、Job Object 终止 | 外部决定 |

**结论与启动方式（t88 实测）**：

- 20 次 `Start-Process -PassThru` 启停：20/20 就绪（510–680 ms），**0 次「未主动停止却已退出」**；我们主动 `Stop-Process -Force` 的退出码恒为 `-1`。
- 「父 shell 结束会不会带走子进程」实测：由**短命**的 `powershell -Command Start-Process …` 拉起，父进程退出 6 秒后子进程仍存活且 `/healthz` 返回 200 → **普通父进程退出不会带走它**。真正会带走的是**控制台关闭**（`0xC000013A`）与**Job Object 回收**（CI/task runner 常把子进程放进 job，任务结束整组杀掉）。
- 因此：**不要把它当「前台命令」跑在会退出的 shell/任务里**。验收与部署都用「脱离当前会话」的方式启动：`Start-Process`（可加 `-RedirectStandardOutput/-RedirectStandardError`）或服务管理器/容器；在 CI 里跑完就杀是可以的（那属于主动停止），但要预期退出码是 `-1`，不要当成失败。
- 反向用法：看到退出码 `2` + `[exit] 数据目录已被另一个听屿实例占用` 就是**同一份数据目录已有实例**（不是崩溃）；看到 `[exit] 监听…` 则是**端口**被占。两条都带 pid 与监听地址，按需 `Stop-Process -Id <pid>` 或换 `-addr`/`-data` 即可。
- `.lock` 的权威是**锁本身**：锁被占时即使元数据里的 pid 已不存在也不抢（外部 Kill 打 `-1`，按 pid 判活去抢会把「两个实例都在跑」这种真事故掩盖掉）。进程被强杀时锁由内核释放，直接重启即可；**正常退出 / `/api/restart` 会删掉 `.lock`**，只有硬掉电这类才可能留下文件 —— 那时锁本身是空闲的，下次启动照拿不误（不需要人工删）。

### 11.2 feature 构建跑 e2e 崩到 `TOTAL=69`：不是 QuickJS，且现在会打退出码（t96）

t86 遗留报备：用 `--features lx-rquickjs` 构建的服务端跑 `run-e2e.ps1` 会断在 `TOTAL=69`，症状是**服务端不再监听、stderr 一行新增都没有**；t57 的旧 feature exe 同样复现，默认构建 `TOTAL=129 PASS=123 FAIL=0` 是绿的。这条必须先查清，因为「进程没了又没日志」是最坏的一类故障。t96 的复查结论：**崩溃与 feature / QuickJS 无关，且「零日志」这个组合现在几乎不可能再出现。**

**复现矩阵（同一台机、同一套 python 断言）**

| 二进制 | 启动方式 | 次数 | 服务端 |
|---|---|---|---|
| 当前树 feature exe（`target-t96\debug\tingyu.exe`，02:49:21，114,190,848 B） | `run-e2e.ps1 -SkipBuild -Exe` | 4 | **4/4 全程存活**（含两次 `TOTAL=142`、一次 `TOTAL=129`） |
| 当前树 feature exe | 手工 `Start-Process` + python 全量 | 3 | 3/3 存活；5 次自起自停 + 每轮并发 6 个预览后强杀，`[boot]` 5 行齐全、无 `[exit]`/`[panic]` |
| t86 旧 exe（02:14:53） | 手工 `Start-Process` + python 全量 | 3 | 3/3 存活（`PASS=125`，FAIL 全在 ssrf 组 —— 旧 exe 早于 SSRF 加固，属预期） |
| t86 旧 exe | `run-e2e.ps1 -SkipBuild -Exe` | 2 | **1 次崩**（`TOTAL=69`）、1 次跑完 |

**崩点与形态**：断在第 66 条 `preview 半开连接(/silent)`——先 `connection reset (WinError 10054)`、耗时 5.0s，随后 `/drip`、`/fast` 全部 `WinError 10061`（目标计算机积极拒绝）。即**服务端在那一刻已经不在了**，而不是「某条路径 hang 住」。

**为什么判定「外部终止」而不是「Rust 侧死亡」**

1. 崩溃那次的 `stderr.log` 最后三行是普通业务告警（`试听上游返回非 2xx … status=429`），**没有 `[panic]`、没有 `[exit]`、没有 `ERROR`**；而 t88 之后所有 Rust 侧退出都会留痕（见 §11.1 表格）。
2. 系统层证据：`%LOCALAPPDATA%\Microsoft\Windows\WER\ReportArchive` 无 tingyu 报告；`Application` 日志 `Id=1000/1001` 近 3 小时 **0 条**（同机近 30 天有 38 条 1000 事件 ⇒ 该日志本身在工作，所以「无记录」是有意义的）；Defender 近 4 小时 0 条。⇒ 不是访问违例、不是栈溢出、不是 AV 拦截。
3. 剩下的解释只有 `TerminateProcess`（`.NET Kill`、`taskkill /F`、Job Object 回收、别的脚本按 PID 命中都会走它）。这也解释了「只在 `run-e2e` 路径偶发、手工跑 3/3 存活」：`run-e2e` 是唯一会起「第二个服务实例 + 大量并发探针」的路径，与同机其他成员的探针/清理脚本同时跑的概率最高。

**逐条排除的怀疑方向**

- **QuickJS × `reqwest::blocking`**：blocking client 只出现在 `crates/tingyu-core/src/online/lx/embedded_probe.rs`（:404 / :1242 / :1374），而 `ProbeSession` 一律跑在独立 `std::thread`（:1008）或 `spawn_blocking`（`online/lx/host.rs:54`），不会在 tokio worker 上建 blocking client。更关键：e2e 全程没有启用的 LX 脚本，**QuickJS 根本没被调用**。
- **预览长连接 × 同步泵事件循环**：4 条并发 `/silent`（各自 504 @30s，日志 `WARN 试听上游超时 … budget_s=30`）+ `/drip` + `/fast` 混合跑，进程全程存活。
- **`panic=abort` 下栈溢出无输出**：会有 WER/1000 记录，实测 0 条。

**本任务加的可观测（`tools/verify/run-e2e.ps1` 的 `finally`）**：在**清理之前**先判 `$proc.HasExited`，命中就打

```
WARN 服务端在跑测期间已退出：EXIT=0x…（…）—— 不是收尾停的；stderr 无 [panic]/[exit] 时按外部终止处理
```

以后同类故障不必再猜：**有这一行 = 服务端在跑测中途先没了**（`0xFFFFFFFF` = `TerminateProcess(-1)`）；**没有这一行 = 服务端活到了收尾**（我们自己 `taskkill /F` 才会得到 `-1`，那时已经判过 `HasExited`，不会误报）。

**发布结论**：**feature 构建可以作为发布默认**。当前 feature exe 连续 4 次全量 e2e 服务端全程存活，`[boot]` 五件套齐全，默认构建的数字没有退（现基线 `TOTAL=142`，含新增的 SVG 治理 3 条）。此刻 `FAIL` 项全部来自 **SVG 治理**（`svg 上游 → 502`、`本地 svg 封面 + nosniff/CSP`，属另一条线、与本 exe 无关）以及上游网络抖动（`partial=True errors=1`、`RETRIED/FLAKY_FAIL`）。

**运维规则**：不要在同一台机上并行跑多套 `run-e2e`/探针——单实例锁只防两份 `run-e2e`，防不住别的脚本按 PID 清理。看到 `EXIT=0xFFFFFFFF` 且无 `[exit]`，按 §11.1「外部带走」排查启动方式与并发，而不是先怀疑业务代码。

**明令禁止（t99 入档）**：**e2e 运行期间不得执行 `tingyu/stop-tingyu.bat`，也不得执行任何 `taskkill /IM tingyu.exe`**。该脚本第 4 行是 `taskkill /IM tingyu.exe /F >nul 2>&1`——**按镜像名杀**，会把这台机上**所有** `tingyu.exe` 一起 `TerminateProcess`，包括 `run-e2e.ps1` 自己刚拉起的被测实例；被杀方无任何机会打 `[exit]`/`[panic]`，于是表现为「服务端零日志消失 + `EXIT=0xFFFFFFFF`」。这是目前**唯一已知**能造成「无痕消失」的同机操作，也是 §11.2 那次 `TOTAL=69` 最合理的解释（`run-e2e` 是唯一会同时存在第二个 `tingyu.exe` 实例的路径）。要停服务端只用 `run-e2e.ps1` 自己的收尾逻辑，或按 PID 精确杀（`Stop-Process -Id <pid>`）——**永远不要按名杀**。删 Go 树会顺带移除这个脚本（见 `docs/reference/go-era/go-tree-removal.md` B5）。

---

## 12. 三道闸门：源码纯净度 / UI 真点击 / 包完整性（t67 建，t78·t81 定稿）

HTTP 断言再全，也覆盖不到三件事：**网页里的点击到底成不成**（前端契约、DOM 落点）、**探针自己有没有动被测对象**（wasm 反噬）、**被测的包是不是当前这份**（产物陈旧）。t67 先把前两件装成闸门，t78 把第三件从「mtime 判陈旧」改成内容判据，t81 把纯净度接进默认路径。**分工与判读见 §12.3，第一次接手建议先读那一节。**

- 纯净度：**默认跑**（`-SkipPurity` 可跳），`hits>0` → 直接进 `RESULT: FAIL`。
- UI 真点击：**默认关**，`-UiProbe` 打开，独立结论行 `UIPROBE_RESULT`（失败也让脚本 exit 1）。
- 包完整性：**默认跑**（e2e 的 `check_dist_gate`），硬 FAIL 进 `RESULT`，时间戳只 WARN。

> **`TOTAL` 从此是恒定值（t91）**：`dist` 组的「exe vs dist 新旧」那一行原来是**条件行**（只在 exe 早于 dist 时才出现），于是同一条命令会因「谁先构建」在 `TOTAL=128 / 129` 之间跳，读者得重新判断「是掉断言还是自然少一行」。t91 把它改成**恒定输出**：exe 早于 dist → `WARN`，不早于 → `PASS(exe newer)`，没传 `--exe` → 记一行 `SKIP`；**三个方向都不影响退出码与 `DIST_RESULT`，也永远不参与 `RESULT` 判定**。现在同一份源码 + 同一组开关，`dist` 组恒为 **6 行**，`TOTAL` 与「exe/dist 新旧」无关（仍会随外网状态变 SKIP，那是 §10.11① 的另一回事）。

### 12.1 静态纯净性闸门 `tools/verify/probe_purity_check.py`

把 §10.11 第 4 条「观测会改变被测对象」落成机器判据：`rust/crates/tingyu-web/**` 的 view 宏里**不许**在事件处理闭包与节点上做会反噬 wasm 的操作（`console::log*` 会触发 `__wbindgen_realloc` 的 `assertion failed: old_size > 0`，`get_attribute(..).unwrap()` / `.dyn_into::<HtmlElement>()` 一类同理）。

```powershell
python tools\verify\probe_purity_check.py --root .            # 全量扫描
python tools\verify\probe_purity_check.py --root . --list-handlers   # 打印 168 个处理器位置
```

- 判据：退出码 `0` = 干净（打印 `PURITY|files=50|handlers=168|hits=0` + `PURITY_RESULT: PASS`）；`1` = 有命中，逐条给 `文件:行 类别 片段`；`2` = 扫描器自身出错（不许当成 PASS）。
- 白名单只有 `util.rs`（附理由）；单点临时放行用行内注释 `probe-purity: allow`。
- **自测（证明这闸门会红）**：往 `tracklist.rs` 注入 3 处（花括号体 `console::log_1`、`e.get_attribute("class")`、单表达式 `on:mouseup=|_| console::log_1(..)`）→ 扫描器报 **3 条 HIT**、`PURITY_RESULT: FAIL`、退出码 1；按原始字节写回后 `SHA_BEFORE == SHA_AFTER`（`6401bdf3…507b`），`git diff --stat -- rust` 与注入前逐字节一致，再扫回到 0 命中。
- 实现上踩过的两个坑，写在这里免得后人重踩：`\bconsole::log\b` **匹配不到** `console::log_1(`（右边界失效）→ 用 `console::log\w*`；闭包体定位若按「遇到 `>` 结束」，会把 JSX 标签的 `>` 当成闭包结尾、把后面兄弟节点的处理器一起吞掉（首测时同一处重复报 2 条）→ 改为扫到「深度 0 的换行」为止，行尾是 `,([={.+-&|:?` 再续行。

**t81：接进默认路径（不再需要手动跑）**

```powershell
pwsh -NoProfile -File tools\verify\run-e2e.ps1              # 默认就扫；汇总行 PURITY|files=50|handlers=168|hits=0
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipPurity  # 跳过 → 该行记 SKIP（PURITY|SKIP -skip-purity），RESULT 不受影响
```

- 扫描**只发生一次**：由 python 侧 `check_dist_gate` 调 `probe_purity_check.py`，结果同时写进断言行和 `result.json` 的 `purity{status,files,handlers,hits}`；ps1 只把这个字段格式化成汇总行打印，**不重复扫**。别在 ps1 里再加一次调用——那会得到两份数字，耗时也翻倍。
- `hits>0` 的传导链：`[FAIL] purity PURITY|hits==0  files=…|handlers=…|hits=N；前 3 条：…` → `rep.failed()` 非空 → python `exit 1` → `RESULT: FAIL`；ps1 另把 `$purityFail` 并进最终退出码，双保险。
- **这条闸门会红的证明**（不用碰仓库源码）：`python tools\verify\selftest_purity_gate.py` 把 `tingyu-web/src` 复制到 `%TEMP%` 副本，塞一个伪造 handler（`on:click=move |ev| { ev.target().unwrap().get_attribute("data-row") }`），用**同一份** `check_dist_gate()` 判三次：
  ```
  A clean: purity=PASS failed=False detail=files=50 handlers=168 hits=0
  B poison: purity=FAIL failed=True detail=files=51 handlers=169 hits=1
  C restored: purity=PASS failed=False
  PURITY_GATE_SELFTEST: PASS
  ```
- **与包完整性的互补（一句话）**：纯净度扫的是**源码**（`tingyu-web/src/**`），包完整性扫的是**产物**（`dist/**`）；「源码改了但 dist 没重建」纯净度仍然说得上话，「dist 被换名/构建中断」只有包完整性看得见——两者不能互相替代。

### 12.2 UI 点击探针 `tools/verify/ui_favorite_probe.mjs` + `-UiProbe`

```powershell
# 独立跑（自己起实例也行，脚本只管浏览器）
node tools\verify\ui_favorite_probe.mjs --url http://127.0.0.1:PORT --clicks 10 --json-out out.json

# 全自动：run-e2e.ps1 起服务 → 跑全部 HTTP 断言 → 再跑 UI 探针 → 各自出结论
pwsh -NoProfile -File tools\verify\run-e2e.ps1 -SkipBuild -UiProbe
```

- 三条判据（同时校验**请求条数 + 每条响应码 + 页面状态 + 崩溃栈**）：①`POST /api/favorite` 次数 == 点击数；②**每次响应都是 2xx**；③`aria-pressed` 每次点击都翻转，且结束时收藏总数按点击奇偶变化；④0 条 `old_size > 0` / `panicked at` / `__wbindgen_realloc`。
- 输出 `UIPROBE|PASS|clicks=10 posts=10 codes=200/… flips=10/10 panics=0 favs=0→2 dom=2` + 一行 `UIPROBE|checks|{"posts_equal_clicks":true,…}`（逐条判据留痕，FAIL 时不用回头翻 JSON）；失败时附 `UIPROBE|favbody|post=…`（把**浏览器实际发出的 body** 打印出来，这一段是定位契约错位的关键）。
- **t81 修掉了探针自己的一个计数 bug（重要）**：`favs=` 原来用页面内 `fetch('/api/favorites')` 读总数，但**没带 `Authorization`**——原生 `/api` 认 `Bearer`（`ty_token` cookie 只是登录回执），于是这条恒读 `0`，10 次点击后仍显示 `favs=0→0`，看上去像「POST 都 200 但没落库」。补上 `headers:{Authorization:'Bearer '+localStorage.ty_token}` 后立刻读到 `0→2`，与 DOM 的 `aria-pressed=true` 计数（`dom=2`）对账一致；真机手测同样证实落库：`POST {"on":true,"trackId":…}` → `GET /api/favorites` 出现该曲目 → `{"on":false}` → 列表清空。⇒ 判据由 4 条增至 7 条：`posts_equal_clicks`、`posts_all_2xx`、`aria_flipped_each`、`no_panic`，加 `favs_readable`（两个读数都 ≥0）、`favs_delta_positive`（点完必须变多）、`favs_match_dom`（服务端总数 == 界面按下数）。
- `run-e2e.ps1 -UiProbe` 的语义：**独立结论行** `UIPROBE_RESULT: PASS|FAIL`，**不影响** `RESULT:`（e2e 主判定），但 UI 探针失败会让脚本 `exit 1`；缺 node / 缺脚本 / 无 Chrome 时打印 `UIPROBE|SKIP 原因` 或 `UIPROBE|missing-script`，不静默通过。默认**关**。
- profile / 端口 / 清理按 §11 五条实现：一次性 `%TEMP%\uiprobe-*`、`--remote-debugging-port=0` + `DevToolsActivePort`、`try/finally` 里 `Browser.close()` → PID `taskkill /T /F` → 删目录，删不掉打 `LEAK=`。

**2026-12-15 00:12 首次接入实测（exe `111,435,776 B` / `00:12:39`，`TOTAL=121 PASS=116 FAIL=0 SKIP=5`，`RESULT: PASS`）**

```
UIPROBE|FAIL|clicks=10 posts=10 codes=400/400/400/400/400/400/400/400/400/400 flips=0/10 panics=0 favs=0→0
UIPROBE|favbody|post={"on":true,"trackId":"ded36c74edc14edc"}
UIPROBE_RESULT: FAIL；UIPROBE|cleanup|killed=0 profile=removed
```

**这是一条真实缺陷，不是探针误报**（与 §10.11 第 4 条相反方向：这次是**产品**红、探针绿得没问题）：

| 层 | 事实 | 位置 |
|---|---|---|
| 浏览器实际发出 | `POST /api/favorite {"on":true,"trackId":"…"}` | CDP `Network.requestWillBeSent.request.postData` |
| 服务端只认 | `track_id`（alias `trackGUID`），`trackId` **不是**别名 → 400「缺少 trackGUID」 | `rust/crates/tingyu-server/src/api/collections_api.rs:17-24`、`:48-55` |
| Go 旧版契约 | `TrackID string \`json:"trackId"\``，回包也是 `{"trackId":…}` | `tingyu/api.go:1571`、`:1587` |
| 手测对照 | `{"track_id":…}`→200、`{"trackGUID":…}`→200、`{"trackId":…}`→**400** | 本机实例 curl |
| **归因订正（t77 实证）** | 这 10 条 400 的**直接原因在服务端**：`FavBody` 缺 `trackId` 别名（已开 t76）。~~产物陈旧~~ **不能这么判**——`trunk build` 用 CopyFile 复制 `target/wasm-bindgen/debug/tingyu-web_bg.wasm` 并保留源 mtime，且 `cargo clean -p tingyu-web` 只清 host target、wasm32 产物仍 Fresh 不重跑 bindgen，所以「重建」后 wasm 仍是 `sha256[:16]=95530822EB06C273`、84,529,296 B，与 22:36 的包**逐字节相同**；t77 用同一 exe 打重建后的 dist 是 10/10 200 | t77 复现记录；`rust/crates/tingyu-web/dist` |

修法（都不在验收脚本范围内，已按此报给 captain）：①服务端 `FavBody` 加 `#[serde(alias = "trackId")]`，把 Go 字段名兼容补回来（老前端/第三方脚本按 Go 契约发 `trackId` 本来该成功）——**这是 t76**；②要真正强制重打 wasm，得删 `target/wasm32-*` 或改 `tingyu-web` 源码触发 bindgen，`cargo clean -p` 不算（见上格）。修完再跑本条应转 `UIPROBE|PASS|… codes=200/… flips=10/10`。

**判读提醒**：`-UiProbe` 是**加法**，不改变基线门槛；基线仍然是「`RESULT: PASS` + `TOTAL/PASS/FAIL/SKIP`」，而 UI 探针的结论看 `UIPROBE_RESULT`。两道闸门都不是为了刷绿——它们红的时候，先按 §10.11 分清是「测量方式错」还是「产品错」。

### 12.3 三道闸门的分工：各自拦什么、拦不住什么、什么时候可以 SKIP

这一段是给**下一个接手的人**写的。三件事都容易混成一句「验收过了」，但它们的失败含义完全不同，混着读会得出错误结论（t67 就把它误判成「包旧」，实际是服务端缺字段，见 §10.11 ⑥）。

| 闸门 | 谁在跑 / 怎么开 | 拦什么（真错） | 拦不住什么（盲区） | 可以 SKIP 的情形 | SKIP 时怎么读 |
|---|---|---|---|---|---|
| **源码纯净度** `probe_purity_check.py` | 默认跑；`-SkipPurity` 跳过；python 侧扫一次，ps1 打 `PURITY\|files=…\|handlers=…\|hits=…` | 在 `on:click/input/change…` 的处理闭包里读 DOM（`get_attribute`/`tag_name`/`closest`/`class_name`）、`.dyn_into::<HtmlElement>`、`console::log*`——这些会把 wasm 侧 `__wbindgen_realloc` 打炸（`assertion failed: old_size > 0`），点一下页面就死 | ①不看产物，dist 换名/缺文件它一无所知；②只认那几类调用，`web_sys::window().document()` 之类绕道写法扫不到；③注释里的字样会误报，靠 `mask_code` + 白名单压掉，新写法可能需要扩白名单 | 只想验证产物、不打算碰前端源码时（例如纯 server 改动） | 记录 `PURITY\|SKIP <原因>`；**不要**把它读成「源码干净」——它只是「这次没看」 |
| **UI 真点击** `ui_favorite_probe.mjs` | 默认关；`-UiProbe`（需 node≥20 + Chrome）；独立结论 `UIPROBE_RESULT` | 前端发的 body 与服务端契约错位（t67 的 `trackId` 400）、点击落点没打到按钮、`aria` 不翻转、页面 panic | ①只覆盖「曲目列表里点收藏」这一条链路，播放/搜索/歌单没覆盖；②看不到服务端内部错误，只看到它的响应码；③headless 下 CSS 命中区域与真机有差异 | 无非 Chrome 环境、或无 node；或本轮改的是 server-only 且 §3 的 HTTP 断言已覆盖该端点 | `UIPROBE\|SKIP <原因>` 或 `missing-script`——**不许当成通过**；若需要这条证据，就去装 node/Chrome 或手工按 `docs/ui.md` 点一遍 |
| **包完整性** `dist_freshness.py`（e2e 的 `check_dist_gate`） | 默认跑（随 e2e）；硬 FAIL 进 `RESULT`，时间戳只 WARN | `index.html` 引用的资源缺文件（构建中断/换名/删了没重建）、`build-stamp.json` 的 wasm 哈希与实际 wasm 不符、SRI 与实际字节不符（浏览器会直接拒载） | ①**证明不了 exe 里嵌的就是这份 dist**（`-SkipBuild` 时只 WARN；等 t82 的 `/api/system/web-meta` 才好比对）；②mtime 只是提示，不构成判决；③不检查资源内容是否「新」，只保证自洽 | `--dist` 没传 / 目录不存在；或刻意只跑 HTTP 断言 | `[SKIP] dist 目录参数` 表示**没测**；`WARN` 表示「可能旧但内容自洽」，可继续跑，但 UI 异常时要回头查 dist 是否真的重建过 |

怎么用这一张表，按顺序：

1. **`RESULT: FAIL` 先看是哪一类行红的**。`[FAIL] purity` → 前端源码里有人写了会炸 wasm 的代码，改 `.rs`（别改闸门）。`[FAIL] dist` → 产物残缺/SRI 不符，重建 `trunk build`。`[FAIL]` 出现在 native/subsonic/fnos → 产品行为，按 §5/§10.9 的老路子查。
2. **`UIPROBE_RESULT: FAIL` 不要先怀疑包新旧**。t77 已经证过：`trunk build` 用 CopyFile 复制 wasm 并保留源 mtime，重建后字节与旧包完全相同；真正的原因是服务端 `FavBody` 缺 `trackId` alias。顺序永远是：先看 `UIPROBE|favbody|post=…`（浏览器到底发了什么）→ 再 curl 同一 body 打服务端（收不收）→ 最后才谈产物。
3. **SKIP 必须点名原因**。三条闸门都不许静默通过：纯净度 SKIP 会打 `PURITY|SKIP <reason>`，UI 探针 SKIP 会打 `UIPROBE|SKIP why`，dist SKIP 会打 `dist 目录参数 / build-stamp 缺失（先由引用齐全 + SRI 兜底）`。看到 SKIP 就当作「这一项没证据」，**不要写进报告的 PASS 列**。
4. **三个数字一起读**：`PURITY|hits`（源码污染）、`UIPROBE|flips/posts/panics`（点击链路）、`DIST|fail/warn`（产物自洽）。任何一个非绿，`RESULT: PASS` 都不能当成「网页没问题」。

**t81 的实测锚点**（这三条第一次同时为绿，可作为日后的对照基线）：`tingyu.exe` 111,974,400 B / `2026-12-15 01:39:05`、`TOTAL=128 PASS=122 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（54.9s）、`PURITY|files=50|handlers=168|hits=0`、`UIPROBE|PASS|clicks=10 posts=10 codes=200×10 flips=10/10 panics=0 favs=0→2 dom=2`、`dist` 5 行（`build-stamp.json` 缺失记 SKIP）。
