# t5 独立验证记录 — 飞牛音乐（听屿 Tingyu）本地下载四项修复

- 验证时间：2026-12-23 15:00–15:30（Asia/Shanghai）
- 验证人：verifier（独立于 f1/f2/b1/b2 实现者）
- 被测代码：工作区 `D:\Documents\飞牛音乐` 当前工作树（`git diff` 26 个文件，+1468/−54，未提交）
- 验证环境：Windows；`cargo`（D:\AItool\rust）、`trunk 0.22.2`；Node.js 脚本（mock 代理 + API 探针）；UI 由 bcdp 工具提供的真实 Chromium 会话（CDP）驱动，视口 1440×900、390×844 及下载记录页各断点（见反馈 3）
- 证据目录：`.tmp-verify/`（`shots/` 16 张截图、`api-report.txt`、`cargo-test.out`、`trunk.out`、`mock_proxy.mjs`、`verify_api.mjs`、`run/` 隔离库与音频夹具）。**哪些文件是证据、哪些文件不是，见文末 §6「证据来源与不可用证据」。**

## 1. 构建与测试（独立复跑）

| 步骤 | 命令 | 结果 |
|---|---|---|
| 单测 | `cargo test -p tingyu-web -p tingyu-server`（`--no-run` 编译后运行全部测试；耗时 334s） | 全部通过，见下 |
| 前端构建 | `trunk build`（`rust/crates/tingyu-web`） | 成功，产出 `dist/tingyu-web-80e594fbe2945c5a_bg.wasm` + `dist/tingyu-web-93002797536a5d.js`（`trunk.out`：`success`） |
| 服务端构建 | `cargo build -p tingyu-server`（113s） | 成功，产出 `tingyu.exe` |
| UI 视口检查（反馈 3） | bcdp 真实 Chromium 会话内 `Runtime.evaluate` 读取计算样式 + 行盒溢出扫描，并截图（`shots/dl-*.png`） | 通过（1440/1366/1280/1024/900/768/640/390 共 8 个视口有截图；计算样式结果在会话输出中，未单独落盘，见 §6） |

`cargo test` 摘要（`cargo-test.out`）：

```
running 611 tests  -> 604 passed; 0 failed; 7 ignored          (tingyu-core / 库测试)
running 463 tests  -> 458 passed; 0 failed; 5 ignored          (tingyu-server)
running 149 tests  -> 149 passed; 0 failed; 0 ignored          (tingyu-web)
running 2 tests    -> 0 passed; 0 failed; 2 ignored
running 1 test     -> 0 passed; 0 failed; 1 ignored
```

说明：
- `cargo test` 首次尝试直接管道捕获子进程输出被本机安全策略拦截（命名管道 EPERM），改为 `Start-Process` 重定向输出到文件后复跑成功。`cargo-test.exit.txt` 的 `EXIT=` 字段为空（脚本捕获的 `$p.ExitCode` 为空），成功判定依据是 `cargo-test.out` 中 5 段 `test result: ok. … 0 failed` 行；`cargo build` 同理，依据 `cargo-build.err` 末行 `Finished \`dev\` profile [unoptimized + debuginfo] target(s) in 1m 52s` 与 `cargo-build.exit.txt` 的 `ELAPSED_SEC=113`。
- `run/` 下的隔离数据目录用于 API 与 UI 验证，未触碰真实用户库。

## 2. 反馈逐条验证

### 反馈 1：下载歌曲缺少本地标识与「当前歌曲」参数信息 — 通过

**UI（真 Chromium，mock 在线搜索/歌单 + 真实后端曲库）**
- 在线搜索列表：已下载曲目行出现 `.oas-local` 徽标「本地歌曲」；未下载曲目无徽标。
- 在线歌单详情页（`#/online/pl/pl-t5?source=wy`）：「晴天」行显示「本地歌曲」，未下载行无（`shots/online-playlist-play.png`）。
- 正在播放页（`#/now`）：标题/歌手下方出现 `.wb-m-now-local`「本地歌曲」（title=「本地文件（已下载到磁盘）」）；参数区 `.now-local-info` 8 枚 chip：`格式 WAV / 码率 128 kbps / 采样率 8 kHz · 16 bit · 1 ch / 大小 0.01 MB / 时长 0:01 / 音轨号 1-01 / 年份 2004 / 路径 01.wav`（`shots/now-local-info.png`）。
- 右侧检查器：`.insp-local` 徽标「本地歌曲」（title 同上）。
- 下载记录表：10 条成功行均带 `.wb-dl-meta-local`「本地歌曲」chip；失败行不带（`shots/downloads-local-badge.png`、`shots/dl-1440.png`）。
- 播放底栏来源文字：本地曲目显示「… · 本地歌曲」（虚拟在线曲目显示「… · 网易云」），见反馈 2 实测 `plSub` 前后变化。

**接口（`api-report.txt`，26/26 PASS）**
- `GET /api/track/loc-1001` 带本地参数 + 来源追溯：`sampleRate=8000, bitrate=128, channels=1, size=8318, originSource=wy, originId=1001, path=…\01.wav`。
- `GET /api/downloads` 条目携带 `path/bytes/ok/error/name/singer`（成功样本带 `path`、`bytes`，失败样本带 `error`、`path=""`）。

**代码位点（核对 diff）**：`util.rs:559-583`（`LOCAL_BADGE`、`is_local_track` 以 `path` 为唯一判据、`is_online_track=!is_local_track`）；`play_info.rs:246-285`（`LocalInfoView`）；`views/now.rs:1018-1054`；`inspector.rs:394-400`（`.insp-local`）；`downloads.rs:669-674`（`.wb-dl-meta-local`）；`tracklist.rs:134-164, 287`（来源列「本地歌曲」徽标、已本地曲目不再给下载按钮）；`player_bar.rs:73-89`、`player.rs:447-455`（来源标签改按 `is_local_track`）；`views/online.rs:543-587, 889-950`（`play_online` 本地优先 + 列表 `local` 徽标）。

### 反馈 2：下载完成后播放替换为已下载的本地曲目 — 通过（两条路径）

**路径 A：点播已下载曲目（搜索列表 / 在线歌单）**
- 在线歌单点「晴天」→ 请求序列 `GET /api/online/local?source=wy&id=1001` → `GET /api/stream/loc-1001`（未请求 `/api/online/preview`）。
- `<audio>`：`src=/api/stream/loc-1001, paused=false, readyState=4, dur=0.517125, err=null`；`plTitle=晴天, plSub=周杰伦 · 叶惠美 · 本地歌曲`。

**路径 B：虚拟在线曲目播放中 → 下载完成（轮询）→ 自动换本地**
- mock 状态：`/api/downloads` 为「运行中 1 条」→ 第 2 次轮询翻转为「完成 1 条」；`/api/online/local` 期间由 `null` 变为本地曲目。
- 切换前：`audioSrc=/api/online/preview?source=wy&id=9999&name=未下载的歌&…`，`paused=false, readyState=4`，`plSub=某歌手 · 某专辑 · 网易云`；截图 `shots/online-virtual-play.png`。
- 约 4.6 s 后（空闲 5 s / 活动 2 s 轮询节奏）前端触发 `sync_local_queue`：`GET /api/online/local?source=wy&id=9999&` → 队列替换为本地曲目 → `audioSrc=/api/stream/loc-9999`，`paused=false, readyState=4, err=null, ct=0.29`，`plSub=某歌手 · 某专辑 · 本地歌曲`；截图 `shots/online-dl-swapped.png`。
- 结论：播放不中断、自动切换到本地流，底栏与参数面板同步为本地歌曲。

**接口（`api-report.txt`）**
- `GET /api/online/local`：`wy/1001→loc-1001`、`tx/2002→loc-2002`、`netease/12345→loc-12345`（同源同 id 兜底）、`wy/9999→track:null`。
- `GET /api/online/preview`：本地副本 200 返回 8318 字节、`Range: bytes=0-99` → 206 + `Content-Range: bytes 0-99/8318`、`HEAD` → 200 + `Content-Length: 8318`；未下载的 `wy/9999` 走在线链路（负控，返回上游错误而非误报本地）。
- `/api/stream/loc-1001` 200 / Range 206 正常。

**代码位点**：`playback.rs`（`local_for_online_pair` 含同源同 id 兜底、`stream` 先本地、扫库竞态 150ms×30 轮询）；`online_api.rs`（`/api/online/local`、`online_preview` 本地优先）；`app.rs`（下载轮询三处 `sync_local_queue`）；`logic/online.rs:179`；`views/online.rs:543-587`（`play_online` 先查 `/api/online/local`，带请求序号防连点乱序）。

### 反馈 3：下载记录表格样式 — 通过（附 1 处窄屏小瑕疵）

- 真 Chromium 在 1440/1366/1280/1024/900/768/640/390 共 8 个视口下截取下载记录页（`shots/dl-*.png` 8 张），并在 bcdp 会话内用 `Runtime.evaluate` 读取计算样式 + 行盒溢出扫描（结果见 bcdp 会话输出，未单独落盘；见 §6）：
  - `th/td` 左右内边距恢复（`padding` 来自 `wb-tables.css` 第 3 节，选择器 `.ty-shell .tracks.wb-h-table.wb-dl-table …` 权重 0,5,2 压过 `ios.css` 的 `.tracks-wrap:not([data-kind]) …`）；
  - 表头 `thead` 在窄屏不再被 `ios.css` 的 `.tracks thead{display:none}` 隐藏（显式 `display:block`）；
  - 列宽弹性轨道；失败行有底色（`shots/dl-1440.png` 中「关于夏天…」「凌晨四点…」两行为浅红底）；
  - 表格无横向溢出页面（滚动容器内滚动）。
- 截图：`shots/dl-1440.png`（桌面：表头/列对齐/本地歌曲 chip/失败行底色正常）、`shots/dl-390.png`（窄屏：表头「歌曲 / 状态」可见，行内徽标换行正常）；其余 6 张（`dl-1024/1280/1366/640/768/900.png`）为各断点留存截图。
- `dist/css/wb-tables.css` 与源 `assets/css/wb-tables.css` SHA256 一致：2026-12-23 复核两处均为 `9E86625E1DE69A6C0AE7865B41120A8E61FC8659C49CB8B3979111364C20FC85`。
- **小瑕疵（不阻塞，低 severity）**：390 px 宽下失败/成功行的来源 chip（「网易云」「酷狗」）在 `wb-h-meta` 弹性布局中被裁成单字（截图中可见「网」「酷」）。属 `≤640` 断点下 `.wb-h-meta` 列宽偏紧，建议 f2 后续微调（如 390 宽隐藏源 chip 或允许整枚换行）。

### 反馈 4：在线歌单本地优先 — 通过

**UI 路径（真 Chromium）**
- 在线歌单详情页两行（晴天=已下载，未下载的歌=未下载）：行文本与 `.oas-local` 徽标正确（已下载行有「本地歌曲」）。
- 点已下载行「晴天」→ `/api/online/local?source=wy&id=1001` → `/api/stream/loc-1001`，播放成功（`shots/online-playlist-play.png`）。
- 搜索页点已下载行同样先 `online/local` 再走本地流（`shots/online-search.png`、`online-search-play.png`）。

**接口矩阵（`api-report.txt`，26/26 PASS，含负控）**

| 入口 | 已下载（wy/1001） | 未下载（wy/9999）负控 |
|---|---|---|
| `GET /api/online/local` | → 本地 `loc-1001`（01.wav, wav, 8k, 128k） | `track: null` |
| `GET /api/online/preview` | 本地字节 200 / Range 206 / HEAD 200 | 走在线链路，返回上游不可播错误（400） |
| 飞牛 compat `playlist/detail`（虚拟曲目） | `guid=loc-1001` + 本地 audioSpec（wav, 01.wav, bitDepth 16, 1ch） | 保持虚拟 `on…` flac（不误标本地） |
| 飞牛 compat `playlist/detail` 同源同 id 兜底（netease/12345） | `guid=loc-12345`（02.wav） | — |
| 飞牛 compat `track/playlist-detail/list` | `loc-1001`、`loc-12345`；`9999` 保持虚拟 | 同左 |
| 飞牛 compat `track/audio-info` | `guid=loc-1001`、`streamUrl=/music/api/v1/track/stream?guid=loc-1001…` | `guid=on…`（虚拟 flac） |
| 飞牛 compat `track/metadata` | `trackGuid=loc-1001, format=wav` | — |
| 飞牛 compat `track/stream` | 200 本地字节 8318；Range → 206 `bytes 0-99/8318` | 不输出本地字节（走在线，返回上游错误 JSON） |
| `GET /api/stream/<local id>` | 200 / Range 206 | — |
| `GET /api/stream/online:wy:1001`（虚拟 id） | 404（虚拟 id 不再走 stream，前端已走 local 结果） | — |

覆盖：飞牛 compat 普通歌单 + 榜单/虚拟歌单（`collection.rs`、`track.rs` prefer_local）、核心 `playback.rs`、Web API `online_api.rs`、`core_backend.rs annotate_local_items`（`/api/online/search` 返回 `local/localPath/localId`）。

## 3. 未覆盖项 / 说明

1. **真实外网在线源**：本次未连接真实网易云/酷狗/QQ 源解析直链；在线侧用 mock 数据与「未下载」负控替代。真实源链路（LX 脚本/换链失败）未端到端验证。
2. **真实下载落盘全流程**：未在 UI 里发起真实下载任务（需要真实在线源）；下载完成状态由 mock 驱动轮询，后端下载器本身由单测覆盖（server 458 passed）。
3. **真实浏览器登录/管理员之外账号、除 1440/390 外的逐视口目检**：1366–640 等其余 6 个断点仅做计算样式/溢出扫描与截图留存，未逐张人工目检。
4. **飞牛 fnOS 客户端本身**：compat 接口用 curl/Node 探针直调验证，未在 fnOS App 里点播。
5. **iOS/Safari 与 Firefox**：仅在 Chromium 验证；`ios.css` 的规则影响按源码阅读 + 真 Chromium 计算样式核对，未在 Safari/iOS 实机验证。
6. **数据隔离**：UI 验证的下载记录/歌单来自 `.tmp-verify/run` 下的隔离数据库（12 条记录、4 个歌单为验证夹具），未改动用户真实库。

## 4. 复现步骤（摘要）

1. 构建：`cargo build -p tingyu-server`；`cargo test -p tingyu-web -p tingyu-server`；`trunk build`（tingyu-web）。
2. 夹具：`python .tmp-verify/make_run_fixture.py` 生成 `.tmp-verify/run`（库 + 01/02/03.wav）。
3. 起服务：`tingyu.exe --data .tmp-verify/run --port 8790`（隔离数据）；`node .tmp-verify/mock_proxy.mjs`（127.0.0.1:8791 静态 dist + mock 在线接口/下载状态）。
4. API 探针：`node .tmp-verify/verify_api.mjs` → `.tmp-verify/api-report.txt`（26/26 PASS）。
5. UI：通过 bcdp 工具提供的真实 Chromium 会话（CDP）访问 `http://127.0.0.1:8791/?qa=on#/downloads`、`#/online`、`#/online/pl/pl-t5?source=wy`、`#/now`；截图见 `.tmp-verify/shots/`（共 16 张）。注意：仓库内自写的独立 Node 探针 `.tmp-verify/ui_probe.mjs` 未能附着 Chrome（`ui.out` / `ui-report.md` 为 FATAL 记录），**不**作为 UI 证据；见 §6。
   - mock 控制面：`/__mock/phase?p=0|1|2`、`/__mock/reset`、`/__mock/seed?queue=`、`/__mock/state`。

## 5. 结论

四项反馈均通过独立验证；无阻塞问题。唯一非阻塞发现：390 px 窄屏下载记录行来源 chip 被截成单字（反馈 3 的遗留微调项，已记录供 f2 参考）。证据构成：构建/单测（`cargo-test.out`、`trunk.out`）、API 矩阵含负控（`api-report.txt` 26/26）、真实 Chromium 会话 UI（`shots/` 16 张截图 + 会话内计算样式读数）。局限见 §3 与 §6。

## 6. 证据来源与不可用证据（2026-12-23 复核）

**真实可用证据（本次验证实际产出并已核对内容）**

| 证据 | 内容 / 来源 | 用途 |
|---|---|---|
| `shots/` 16 张 PNG | bcdp 工具提供的真实 Chromium 会话（CDP）截图：`dl-1024/1280/1366/1440/390/640/768/900.png`、`downloads-local-badge.png`、`now-local-info.png`、`online-dl-swapped.png`、`online-playlist-play.png`、`online-search-play.png`、`online-search.png`、`online-virtual-play.png`、`smoke.png` | 反馈 1/2/3/4 的 UI 与样式证据 |
| bcdp 会话输出（未落盘） | 同一真实 Chromium 会话内 `Runtime.evaluate` 读取的 `getComputedStyle`、行盒溢出、`<audio>` 状态、网络请求序列（`/api/online/local`、`/api/stream/...`） | 反馈 2/3/4 的数值与行为判据 |
| `api-report.txt` + `api.out` | `node .tmp-verify/verify_api.mjs` 对隔离服务（`run/`）与 mock 代理的 26 项 HTTP 断言，`SUMMARY 26/26 passed` | 反馈 1/2/4 的接口矩阵（含负控） |
| `cargo-test.out` | `cargo test -p tingyu-web -p tingyu-server -p tingyu-core --offline` 输出，5 段 `test result: ok. … 0 failed` | §1 单测 |
| `trunk.out` | `trunk build` 输出（`success`），dist 产物 `tingyu-web-80e594fbe2945c5a_bg.wasm` / `tingyu-web-93002797536a5d.js` 已由 `dist/index.html` 引用 | §1 前端构建 |
| `cargo-build.err` / `cargo-build.exit.txt` | 末行 `Finished \`dev\` profile … in 1m 52s`；`ELAPSED_SEC=113`（`EXIT=` 字段为空） | §1 服务端构建 |
| `mock_proxy.mjs`、`verify_api.mjs`、`make_run_fixture.py`、`run/` | 验证夹具与探针脚本、隔离库与 01/02/03.wav | §4 复现 |

**不可用 / 非证据文件（保留在 `.tmp-verify/` 仅作过程记录，不得引用为验证结果）**

- `wb-ver.out`：21 字节，内容仅为 `wasm-bindgen 0.2.130`（`wb-ver.err` 为空），是工具版本输出，**不是**任何视口的静态级联求值结果。本次验证**不存在**「静态级联求值器 / 17 或 15 个视口」的产物或结论；此前记录中相关表述已删除。
- `ui.out`（246 字节）、`ui-report.md`（259 字节）：内容为 `FATAL Error: cannot attach chrome at Cdp.connect (ui_probe.mjs:67)`，即仓库内自写 Node 探针 `ui_probe.mjs` 未能附着 Chrome，未产出任何 UI 数据。UI 证据全部来自上表的 bcdp 真实 Chromium 会话，与 `ui_probe.mjs` 无关。
- `cargo-test.log`（7 字节，`EXIT=`）、`trunk-ver.out`（`trunk 0.22.2` 版本行）：非结果文件，仅过程记录。

**未落盘项**：bcdp 会话内的计算样式 / 溢出扫描 / 网络序列读数仅存在于会话输出中，未写成文件；如需复核请以 `shots/` 截图与 `api-report.txt` 为准，或按 §4 复跑。
