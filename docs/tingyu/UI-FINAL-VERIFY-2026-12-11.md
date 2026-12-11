# 听屿 Web 前端 UI 重构 —— 最终全量验收报告

- **任务**：t24（kind=verification）
- **执行**：qa（AgentTeams `tingyu-ui-refactor`）
- **attempt_id**：`6107e98e-3528-4448-9fde-f5d23e565671`
- **日期**：2026-12-11
- **写入范围**：`docs/tingyu/UI-FINAL-VERIFY-2026-12-11.md`（本文件，唯一）
- **越界范围**：`tingyu/` —— **全程零写入**，已用 `git status --porcelain -- tingyu` 复核
- **验收对象**：t5 / t21 / t22 / t25–t54 的落地结果，绑定 **2026-12-11 18:50:02** 取样的最终字节

---

## 0. 范围、方法与证据边界

### 0.1 本轮做了什么

| 项 | 手段 |
|---|---|
| 硬前提 | 核 `tingyu/web` 最新 mtime vs 二进制 mtime → `go build` 重建 → 独立实例 |
| 门禁 | `check_docs_counts.mjs --fix` → `run.mjs` |
| 浏览器实测 | headless Chrome + CDP，6 个探针（`pA`–`pF`），端口 9261–9265 |
| 字节绑定 | 36 个关键文件（web 入口 3 + `css/*.css` 7 + `js/*.js` 13 + 门禁脚本 6 + 规范与基线文档 7）的字节数 / 行数 / sha256 |
| 隔离 | 独立数据目录 `%TEMP%\tyqa24-data`（复制 `%TEMP%\tyqa\data` 的 5 文件 / 183,159 B，含 `secret.key`）+ 独立端口 `127.0.0.1:52240` + 独立二进制 `%TEMP%\tyqa24\tingyu-t24.exe` |

### 0.2 口径纪律（沿用基线第 52 项）

> **「改对了字面、渲染却坏了」的项，文本核对一律记为未闭合，只有浏览器实测 / 渲染核通过才算闭合。门禁绿不等于收工。**

本报告的每一条「✅」都标注了证据类型：

- `[实测]` —— CDP 读数（`getComputedStyle` / `getBoundingClientRect` / `Input.dispatchKeyEvent` / 事件计数）
- `[静态]` —— 源码 / CSS 文本核对（**单独出现时不足以判绿**）
- `[推算]` —— 无法在本环境实测，标注原因并进 §11 未验证清单

### 0.3 服务与二进制

| 项 | 值 |
|---|---|
| 二进制 | `%TEMP%\tyqa24\tingyu-t24.exe`，**16,253,952 B**，mtime **18:33:26** |
| `tingyu/web` 最后改动 | `css/views.css` mtime **18:31:18**（t55） |
| 硬前提判定 | **18:33:26 > 18:31:18 ✅ 二进制晚于最后一次 web 改动**（余量 1 分 08 秒） |
| 服务 | PID **45988**，监听 `127.0.0.1:52240` |
| 启动参数 | `-library %TEMP%\tyqa\music -data %TEMP%\tyqa24-data -addr 127.0.0.1:52240 -ffmpeg D:\AItool\ffmpeg\ffmpeg.exe` |
| 曲库 | 3 首 WAV（`01 潮线测试曲.wav` 24,044 B / `02 第二首.wav` 32,044 B / `03 第三首.wav` 40,044 B），共 96,132 B |
| 测试歌单 | `t24 验收歌单`，id `6432163bfd51a81a`（**本轮为测 `.pl-meta h1` 而建**） |
| sidecar | PID 17532，`127.0.0.1:53000`（`online/service.py` + `online\.venv\Scripts\python.exe` Python 3.12.14 + `musicdl==2.14.2`） |

> **为什么必须重建**：`tingyu/main.go:50` 是 `//go:embed web` —— **编译期快照**。改了 `tingyu/web/` 下任何文件而不重新 `go build`，服务提供的仍是旧文件。qa 在 t39 踩过：16:37 的重建早于 t49 落地，服务供的是 pre-t49 的 `views.css`（2,811 行 / 73,225 B vs 磁盘 2,817 行 / 73,633 B），会把 t49 误判为未生效。

### 0.4 探针清单

| 探针 | 端口 | 产物 | 覆盖 |
|---|---|---|---|
| `pA.mjs` | 9261 | `pA.json` 10,898 B | 登录卡 / 12 路由错误态 / `#upZone` / `.rail-card` / 侧栏抽屉焦点 / 三滑块 aria / 播放 aria / 四处 trapFocus / Esc 顺序 / 品牌 SVG 四档 |
| `pB.mjs` | 9262 | `pB.json` 31,109 B | `probe_check.mjs` 端到端 + sidecar 联调 + Go 原生源优先级取证 |
| `pC.mjs` | 9263 | `pC.json` 38,192 B | t41 触达 5 元素三档 / `#lySeek` 三档 / 衬线 7 路由 / `tabular-nums` 7 路由 / Tab 站点 43 / `.co-idx` 9 子路由 |
| `pD.mjs` | 9264 | `pD.json` 5,671 B | 侧栏全部 `a` / `#lySeek` 祖先链与命中规则 / 歌词页全部可交互元素 |
| `pE.mjs` | 9264 | `pE.json` 3,592 B | `#upZone` 三键三通道 / `.rail-card` / `#pLyric` / 品牌 SVG 精确复测 |
| `pF.mjs` | 9265 | `pF.json` | **t54 形式闭合：`.pl-meta h1` 三档 computed line-height + 同档 `.section-title h2` / `.hero-card .hero-t`** |

**全部探针**：`fatal` 为空、`exceptions` 0、`consoleErrors` 0（登录后）。

---

## 1. 结论速览

| # | 验收项 | 判定 | 证据 |
|---|---|---|---|
| **1** | 门禁全绿 | ✅ **通过** | `run.mjs` **5/5 exit 0**（§3） |
| **2** | t23 排版与字号全部闭合 | ✅ **通过**（含 t54 CDP 形式闭合） | t50/t53 已覆盖 + 本轮 t54 实测（§4） |
| **3** | t22 三条修复实测闭合 | ✅ **通过** | `#upZone` 单次触发 / `.rail-card` 播报与行为一致 / 抽屉焦点回 `#menuBtn`（§5） |
| **4** | t8 成果未回退 | ✅ **通过** | 四处 trapFocus 逃出 0 / Esc 顺序 / `#menuBtn` aria-expanded / 三滑块 aria-valuetext / `#pLyric` 键盘可激活（§6） |
| **5** | 品牌 SVG 渲染核闭合 | ✅ **通过** | 金色渐变底板 / 竖线可见 / 圆点非 `#000` / 走 token / 零 error（§7） |
| **6** | t5 遗留项逐条闭合 | ✅ **通过**（§12.1 `probe_check.mjs` 保持「未通过」并改写归因） | §8 |
| **7** | 结论绑定最终字节 | ✅ **通过** | 36 文件字节数 + sha256，交付前复核未漂移（§9） |

### 1.1 本轮新发现（不在 t24 合同内，须报 captain）

| # | 发现 | 严重度 | 状态 |
|---|---|---|---|
| **F-1** | **`#lySeek`（歌词页进度滑块）三档全部 22px，不达触达阈值**（375/768 需 44px、1280 需 32px）。根因：t41 的 `components.css:140-145` 规则是 `.player input[type="range"] { min-height: var(--hit) }`，而 `#lySeek` 在 `#lyricsPage` 内、**不在 `.player` 内**（祖先链实测确认）⇒ 规则不命中，`min-height` 计算值 `auto` | **中** | **未修**（`tingyu/` 越界），报 captain 派单 |
| **F-2** | **侧栏歌单链接 `#sidePlaylists a` 219×24，不达 1280 档 32px 阈值**。根因：11 个 `.nav-item` 有 `min-height: 34px`，但歌单链接无 class、无 `min-height`（计算值 `auto`） | **中** | **未修**（`tingyu/` 越界），报 captain 派单 |

> 两项都是**触达覆盖缺口**，不是 t41 引入的回归 —— t41 修的是它合同里点名的 5 个元素（`#searchInput` / `#seek` / `#volume` / `#pLyric` / `a[href="#/tracks"]`），**这 5 个本轮三档复测 15/15 全部达标**。F-1 / F-2 是 t41 合同**未覆盖**的元素。

### 1.2 保持「未通过」的项

| # | 项 | 判定 | 归因（本轮已改写） |
|---|---|---|---|
| **U-1** | `tools/acceptance/probe_check.mjs` 端到端可用性 | ❌ **未通过** | **不再是「环境缺口」** —— sidecar 已拉起、`/api/online/health` 返回 200、搜索返回 30 行、脚本跑完 **7/8**。唯一失败项的根因是 **Go 原生源优先 + 无 token 条目不探测** 的设计行为（`online.go:184-200` / `online.go:819-824`），使 `probe_check.mjs:49` 的断言在默认配置下**不可满足**。详见 §8.1 |

---

## 2. 硬前提与隔离

### 2.1 硬前提校验（`tingyu/main.go:50` 是 `//go:embed web`）

```
tingyu/web 最新 8 个 mtime：
  css\views.css        73,535 B  18:31:18   ← t55（最后一次改动）
  css\responsive.css   18,040 B  16:36:14   ← t47
  css\layout.css       12,353 B  16:27:25   ← t41
  css\components.css   25,651 B  16:27:25   ← t41
  index.html           25,532 B  16:22:15   ← t45
  css\tokens.css       13,763 B  15:59:32   ← t40
  js\views-settings.js 107,936 B 15:55:33   ← t36
  js\views-online.js   87,761 B  15:44:22

go build -o %TEMP%\tyqa24\tingyu-t24.exe .   → exit 0
产物：16,253,952 B，mtime 18:33:26
判定：18:33:26 > 18:31:18  ✅ 二进制晚于最后一次 web 改动
```

### 2.2 服务字节 vs 磁盘逐文件校验

23 个 web 文件（`.js` / `.css` / `.html`，排除 `sw.js`）经 `Invoke-WebRequest` 的 `RawContentLength` 与磁盘 `Length` 比对：

- **22 个逐字节一致**（13 个 `js/*.js` + 7 个 `css/*.css` + `app.js` + `style.css`）
- **唯一差异 = `index.html`：served 25,528 B vs disk 25,532 B（−4 B）**
  - 根因已核实：`serveIndex` 把 2 处 `__ASSET_V__`（11 字符）替换为 `1.2.8-dev`（9 字符）⇒ 期望差 `(11−9)×2 = 4`，**实测差 4，完全吻合** ✅（不是陈旧快照）

> **踩坑留痕**：`?v=<任意串>` 会被服务拒绝返回 **404**（只接受无 query 或 `?v=1.2.8-dev`）。首次字节比对加了 `?v=probe` ⇒ 14 个文件全部假 404。

### 2.3 隔离（captain 要求：不复用 PID 35220）

| 项 | 值 |
|---|---|
| 独立数据目录 | `%TEMP%\tyqa24-data`（**A 方案：复制** `%TEMP%\tyqa\data` 的 5 文件 / 183,159 B，含 `secret.key`） |
| 独立端口 | `127.0.0.1:52240`（**未占用 52199**，未碰 PID 35220） |
| 独立二进制 | `%TEMP%\tyqa24\tingyu-t24.exe`（**未覆盖** `%TEMP%\tyqa\tingyu-qa.exe`） |
| 弱口令横幅 | `#weakPwBar` / `#weakPwClose` 实测 `weakBar=true weakClose=true weakCloseBox 32×32` —— **已计入 Tab 站点数与行宽统计** |

**为什么复制而非新建**：`secret.key` 一并复制保证流 token 口径与 track id `0e21f3b7009973d8` 可复现，比 B 方案（新建空目录 + `POST /api/scan` 全量扫描）省一次扫描。

---

## 3. 验收项 1 —— 门禁全绿

### 3.1 `check_docs_counts.mjs --fix`（合同第 1 条：开工先跑）

```
$ node tingyu/tools/gates/check_docs_counts.mjs --fix
  ok  code-map.md 计数已是最新（生产 Go 63 文件 / 25731 行；测试 26 文件 / 9116 行；
      web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12931 行；
      online/service.py 2918 行；tools 下 .mjs 37 个。）
  exit=0
```

**本轮 `--fix` 更新了哪些文档的哪些行**：**零更新**。`code-map.md`（mtime **18:30:05**）已是 captain 18:30 跑 `--fix` 后的最新值，与当前树一致。

### 3.2 `run.mjs` 全量门禁

```
$ node tingyu/tools/gates/run.mjs

=== check_assets.mjs ===        60 项 ok
  ok  var(--x) 引用都有定义或回退（1569 处引用 / 91 个变量名 / 92 个定义）
资产与版本门禁通过

=== check_api_contract.mjs ===
后端路由 191 条，前端调用点 149 处
去重后唯一字面量 75 个（去掉 ?query 后去重，§11.2 验收基线 75；含 query 的原始字面量 85 个）
  ok  app.js 里 /api/ 字面量为 0（命中文件：web/app.js）
API 契约门禁通过

=== check_acceptance.mjs ===    扫描 23 个脚本
验收脚本自检门禁通过

=== check_deploy_sync.mjs ===   4 项 ok
发布副本同步门禁通过

=== check_docs_counts.mjs ===
  ok  code-map.md 计数与实际一致（生产 Go 63 文件 / 25731 行；测试 26 文件 / 9116 行；
      web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12931 行；
      online/service.py 2918 行；tools 下 .mjs 37 个。）
代码地图计数门禁通过

5/5 通过
  exit=0
```

### 3.3 冻结计数与历史对照

| 门禁 | t5（16:11） | t39（16:44） | **t24（19:08）** | 漂移 |
|---|---|---|---|---|
| `check_api_contract` 路由 / 调用点 / 唯一 / 原始 | 191 / 149 / 75 / 85 | 191 / 149 / 75 / 85 | **191 / 149 / 75 / 85** | **0** ✅ |
| `check_assets` 引用 / 变量名 / 定义 | 1571 / 91 / 92 | 1571 / 91 / 92 | **1569 / 91 / 92** | 引用 −2（t54 删 `.pl-meta b` 规则所致） |
| `check_acceptance` 脚本数 | 23 | 23 | **23** | 0 ✅ |
| `check_deploy_sync` 项 | 4 | 4 | **4** | 0 ✅ |
| `check_docs_counts` web 文件 / 行 | 23 / 12896 | 23 / 12932 | **23 / 12931** | 行 −1（t54 删一行） |

> `check_assets` 的引用数从 1571 降到 1569、`docs_counts` 从 12932 降到 12931，**都是 t54 删除 `.pl-meta b` 死规则（`views.css:416`）的直接结果**，与 t54 收口报告一致。

### 3.4 判定

**✅ 通过** —— 门禁 5/5 exit 0；`check_docs_counts` 在 `--fix` 后不再红；本轮 `--fix` 零更新（captain 18:30 已跑）。

---

## 4. 验收项 2 —— t23 的排版与字号验收项全部闭合

> t23 状态是 **cancelled（未开工）**，其完整范围由 **t50**（qa，已 completed）承接、**t53** 修订两条判据。本节做三件事：① 引用 t50/t53 的结论；② 补测 t54 的形式闭合（captain 明确要求 CDP 实测）；③ 逐条核对合同点名的 5 个子项。

### 4.1 t50 / t53 已覆盖部分（引用，非重复实测）

来源：`docs/tingyu/UI-TYPO-VERIFY.md`（t53 定稿 **853 行 / 76,876 B**）

| 判据组 | 结果 |
|---|---|
| §8.1 机械判据 | **42 行全 PASS / 0 FAIL**（G-6 拆为 G-6a「写死 px 字号 = 0 行」/ G-6b「非 token = 0 行」，两条均 PASS） |
| §8.3 浏览器断言 | 24 条：**21 条 [实测] 全 PASS**、3 条 [推算]（B-13 无 t3 截图基线 / B-17+B-18 跨 Win10-Win11 / B-19 无 iOS 设备） |
| 字号三档 | small 13/26/17/12/11px + lh 1.32/1.35/1.45/1.6/1.4/1.5/1.25；normal 15/28/18/13/12px + 1.35/1.45/1.5/1.6/1.6/1.6/1.3；large 17/32/21/15/13px + 1.35/1.5/1.5/1.65/1.65/1.65/1.3。**18 组 + 高对比 18 组逐字一致** |
| 零 <12px 文本 | 60 组（3 视口 × 10 页 × normal/large）`nBelow12=0`；normal `min=12px` / large `min=13px`。唯一例外 `375/online` 各 3 个 `label.lbl`（`fs=0`）= §2.4 视觉隐藏白名单 #3 |
| 缩放 125% / 150% / 200% | B-24 `.tracks-wrap` 亚像素覆盖率法：DPR1 四边全 1 `maxDiff=0`；DPR1.25 `0.8626/1.0095/1/1.1679 maxDiff=0.3053`；DPR1.5 `1.5172/1.5172/1.2805/1.2805 maxDiff=0.2367` —— **全部 ≤0.5 容差，无「一条边 2px、另一条边 1px」共存**。B-9 200%（640×360@DPR2）`doc.sw=iw=640`，13 按钮 11 个 `inVp` |
| 行宽 measure | B-15 `.set-hint` `w=480 / fs=12px / charsPerLine=40`（1280 与 1920 一致）；B-23 注入 `.home-empty p` `charsPerLine=26`、`.ly-lines` `boxCharsPerLine=40` |
| 歌词滑块 `--ly-font` | B-6 ✅ 缺省 19.2px / 14→14 / 17→17 / 20→20 / 28→28；钳位 `core.js:195` `Math.max(14, Math.min(28, parseInt(px,10)||17))`；B-7 档位不改歌词字号；B-21 实时生效 `before=17px → immediate=28px → after=28px` |
| `tabular-nums` | 本轮 `pC` 复测（§4.3） |
| 密度 / 字号职责边界 | B-5a 切字号三档 23 个 spacing token + 24 元素 padding/gap/margin/minHeight 差异 **0**；B-5b 切密度三档 18 个 font token 差异 **0**；G-19 `html[data-density]` 19 块内排版 token **0 行** |

### 4.2 t54 形式闭合 —— `.pl-meta h1` 三档 computed line-height `[实测]`

**captain 的判据（t54 合同修订）**：CDP 实测 computed line-height = **1.25 / 1.30 / 1.30**，并核对拨回规则在白名单块之后。

**`pF.mjs`（CDP 9265，1280×900@DPR1，`fatal` 空，`consoleErrors=0`，`exceptions=0`）读数**：

| 档位 | `--lh-display` | `--lh-tight` | `--fs-display` | `.pl-meta h1` font-size | line-height | **lhRatio** | font-weight | font-family | letter-spacing |
|---|---|---|---|---|---|---|---|---|---|
| **small** | 1.25 | 1.32 | 26px | **26px** | **32.5px** | **1.25** ✅ | 600 | `--font-display` ✅ | −0.312px |
| **normal** | 1.3 | 1.35 | 28px | **28px** | **36.4px** | **1.3** ✅ | 600 | `--font-display` ✅ | −0.336px |
| **large** | 1.3 | 1.35 | 32px | **32px** | **41.6px** | **1.3** ✅ | 600 | `--font-display` ✅ | −0.384px |

**判定**：三档 lhRatio = **1.25 / 1.30 / 1.30**，逐档等于 `--lh-display`，**未落在 `--lh-tight`（1.32 / 1.35 / 1.35）** ⇒ **t54 的块后拨回生效，级联胜出链成立**。

**同时复测 t49 的两个选择器（同一探针、同档）**：

| 档位 | `.section-title h2` | `.hero-card .hero-t` | `.home-title`（**未拨回**） |
|---|---|---|---|
| small | fs 17px / lh 21.25px / **1.25** ✅ | fs 13px / lh 16.25px / **1.25** ✅ | fs 26px / lh 34.32px / **1.32** = `--lh-tight` |
| normal | fs 18px / lh 23.4px / **1.3** ✅ | fs 15px / lh 19.5px / **1.3** ✅ | fs 28px / lh 37.8px / **1.35** = `--lh-tight` |
| large | fs 21px / lh 27.3px / **1.3** ✅ | fs 17px / lh 22.1px / **1.3** ✅ | fs 32px / lh 43.2px / **1.35** = `--lh-tight` |

**t48 复测**：`.pl-meta h1` font-size = **26 / 28 / 32px**（= `--fs-display` 三档）、font-weight **600**、`letter-spacing` = −0.012em × fs（−0.312 / −0.336 / −0.384px）—— 与 t48 静态推导逐档吻合。

**级联胜出链（静态论证 + 实测印证）**：

| 规则 | 位置 | 特异性 | 声明 |
|---|---|---|---|
| `views.css:416` | 白名单**之前** | (0,1,1) | `.pl-meta h1 { font-size: var(--fs-display); font-weight: 600; }`（t48，**无 line-height**） |
| `views.css:2720`（白名单块内） | 白名单 | (0,1,1) | 列入 `.pl-meta h1` |
| `views.css:2725`（白名单块内） | 白名单 | (0,1,1) | `line-height: var(--lh-tight)` |
| **`views.css:2731`（t49 拨回块，t54 追加）** | **白名单之后** | (0,1,1) | `.section-title h2, .hero-card .hero-t, .pl-meta h1 { line-height: var(--lh-display); }` |

三条 `.pl-meta h1` 规则特异性同为 (0,1,1) ⇒ **源顺序决胜** ⇒ 拨回块 `:2731` 最后 ⇒ 胜出。**实测 lhRatio 1.25/1.30/1.30 印证了这条链**。

> **`.pl-meta b` 死规则已删**：`views.css` 全文 `pl-meta b` **0 命中**；`.pl-meta` 全仓只 2 处产出 —— `views-library.js:500-503`（只有 `<h1>`，无 `<b>`）与 `views-online.js:801`（连 h1 都没有）。

### 4.3 `tabular-nums` 复测 `[实测]`（`pC.mjs`，7 路由）

| 选择器 | tracks | playlist | settingsUi | settingsSources | scrape | albums | history | 判定 |
|---|---|---|---|---|---|---|---|---|
| `.tracks td.num` | 3 ✅ | 2 ✅ | — | — | — | — | 3 ✅ | `tabular-nums` + `--font-num` |
| `.tracks thead th.num` | 1 ✅ | 1 ✅ | — | — | — | — | 1 ✅ | 同上 |
| `.tracks .idx` | 3 ✅ | 2 ✅ | — | — | — | — | 3 ✅ | 同上 |
| `.num` | 4 ✅ | 3 ✅ | — | — | — | — | 4 ✅ | 同上 |
| `.p-progress span` | 2 ✅ | 2 ✅ | 2 ✅ | 2 ✅ | 2 ✅ | 2 ✅ | 2 ✅ | 同上 |
| `#curTime` / `#durTime` | 1/1 ✅ | 1/1 ✅ | 1/1 ✅ | 1/1 ✅ | 1/1 ✅ | 1/1 ✅ | 1/1 ✅ | 同上 |
| **`.co-idx`** | — | — | **6 ✅** | **6 ✅** | — | — | — | 同上（另 `recycleScan` 9 个 settings 子路由全部 6 个 ✅） |
| `.ly-lines > *` | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | **文本列不扩散** ✅ |
| `.p-title` | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 同上 |
| `.ly-title` | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 1 `normal` ✅ | 同上 |

**`font-family` 抽检**：数字列全部 `ui-monospace, "SF Mono", "` 开头（= `--font-num`）；文本列 `-apple-system, BlinkMacSys`（= `--font-ui`）或 `ui-serif`（= `--font-display`）。

**未命中项**（环境限制，非缺陷）：`.q-item .d`（队列抽屉未开）/ `.trash-idx` / `.trash-size` / `.trash-when`（回收站空）/ `.lx-order-no` / `.lx-order-btn`（无在线源，`/api/lx/scripts` 空）。t50 已在注入场景验证过它们（`probe I`：`.lx-order-no` `tabular-nums / 13px / 600 / lh=13px / --font-num`；`.trash-idx` `tabular-nums / 12px`；`.lx-order-name` / `.trash-name` 为 `normal`）。

### 4.4 合同点名的 5 个子项逐条核对

| 子项 | 判定 | 证据 |
|---|---|---|
| `--fs-body` / `--fs-caption` 下限 | ✅ | normal 档 `--fs-body 15px`（≥15）、`--fs-label 13px`（≥13）、`--fs-caption 12px`（≥12）；60 组 `nBelow12=0`；`375/online` 3 个 `label.lbl` `fs=0` 属 §2.4 视觉隐藏豁免 |
| 桌面与移动端基线一致 | ✅ | 375 / 768 / 1280 三档字号 token 逐字相同；仅 `--row-h` / `--hit` 随断点变（375/768 `56px/44px`，1280 `48px/32px`） |
| `data-fontsize` 三档 | ✅ | t53 B-5a/b + 本轮 `pF` 三档切换后 computed 逐档命中；删除 `data-fontsize` 回退 normal（t50 B-3 `fsBody=15px / lhTight=1.35 / attr=null`） |
| 缩放 125% / 150% / 200% 无裁切 | ✅ | t50 B-24 三档 DPR 亚像素覆盖率 `maxDiff ≤ 0.3053`；B-9 200% `doc.sw=iw=640`，drawer/modal head-body `overlap=false` |
| `tabular-nums` | ✅ | §4.3 七路由复测，数字列全 `tabular-nums`、文本列全 `normal` |

### 4.5 判定

**✅ 通过** —— t23 范围由 t50/t53 完整覆盖；t54 的形式闭合已由本轮 CDP 实测完成（三档 lhRatio 1.25/1.30/1.30）。

---

## 5. 验收项 3 —— t22 三条修复实测闭合

### 5.1 `#upZone` 一次按键只触发一次 `input.click()` `[实测]`

**源码**（`tingyu/web/js/views-scrape.js:192`）：

```js
zone.onkeydown = (e) => {
  if (e.key === 'Enter' || e.key === ' ' || e.key === 'Spacebar') { e.preventDefault(); input.click(); }
};
```

**`pE.mjs`（CDP 9264）三通道实测**：

| 通道 | Enter | `' '` (Space) | `Spacebar` |
|---|---|---|---|
| **A 合成 `KeyboardEvent`（key 精确给值）** | **1** ✅ | **1** ✅ | **1** ✅ |
| **B 同一次事件冒泡后**（`defaultPrevented` / `clicks`） | `true` / **1** ✅ | `true` / **1** ✅ | `true` / **1** ✅ |
| **C CDP `Input.dispatchKeyEvent`（浏览器真实派发）** | **1** ✅ | **1** ✅（vk32） | **0** ⚠️ |

**C 通道 `Spacebar` = 0 的根因（探针缺陷，非应用缺陷）**：CDP 派发 `key:'Spacebar'` 时，**浏览器把 `e.key` 归一化成空串 `""`**（实测 `{"key":"","code":"Space","keyCode":32,"defaultPrevented":false}`）⇒ handler 三个分支都不匹配 ⇒ 0 次。

> **`'Spacebar'` 在现代浏览器里不可能作为 `e.key` 出现**（Chrome 归一化为 `""`）。源码里的 `'Spacebar'` 分支是 IE / 旧 Edge 的防御性死代码。**A 通道用合成事件精确给 `key='Spacebar'` 测到 1 次，证明该分支本身正确。**

**无双发验证**：B 通道 `defaultPrevented=true` 且 `clicks=1` ⇒ `tingyu/web/js/router.js:306` 的 `if (e.defaultPrevented) return;` 生效 ⇒ **全局代理没有补第二次 click**。

`router.js:294-300` 的设计注释已论证双发防护：「元素自带 keydown 时（`#upZone`、`.rail-card`）结论相反……默认动作已被取消时直接收手，再补一次合成 click 就是真·双发」。全局代理本体 `router.js:301-309`：

```js
if (e.key !== 'Enter' && e.key !== ' ' && e.key !== 'Spacebar') return;
...
if (!t.matches('[role="tab"],[role="button"],[role="switch"],[role="link"]')) return;
if (e.defaultPrevented) return;
e.preventDefault(); t.click();
```

**判定 ✅ 通过** —— Enter / Space 真实按键各触发 **1 次**；`Spacebar` 字面值用合成事件验证也是 **1 次**；三种情况下全局代理均未补第二次 click。

### 5.2 `.rail-card` 读屏播报与行为一致且父级语义配齐 `[实测]`

**源码**（`tingyu/web/js/views-library.js:192-197`）：

```js
$$('.rail-card', view).forEach(el => el.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' || e.key === ' ' || e.key === 'Spacebar') { e.preventDefault(); el.click(); }
}));
```

**模板**（`views-library.js:50`）：`<article class="card rail-card" data-href="#/album/${esc(a.id)}" role="button" tabindex="0" aria-label="查看专辑《${esc(a.name)}》">`；注入点 `:106`。

**`pA.mjs` 读数**：

| 项 | 值 |
|---|---|
| `role` | `button` ✅ |
| `tabindex` | `0` ✅ |
| `aria-label` | `查看专辑《测试专辑》` ✅（**播报内容与行为一致** —— 播报「查看专辑《测试专辑》」，Enter 后确实导航到该专辑） |
| `data-href` | `#/album/4f56ba70d5b8628d` |
| 父级 | `DIV.rail` `role=group` `aria-label=最近添加专辑，可左右滚动` `tabindex=0` ✅（**父级语义配齐**） |
| `siblingCards` | 1 |
| **Enter 行为** | `beforeHash=#/home` → `afterEnterHash=#/album/4f56ba70d5b8628d` **`entered=true`** ✅ |

**`pE.mjs` 补充**：`defaultPrevented=true` 三种全 true ⇒ `addEventListener` 的 handler 确实在跑。

> **`pE` 的两个读数是探针缺陷，已定位**：
> ① `hasOwnKeydown=false` —— 探针用 `el.onkeydown` 判，源码用 `addEventListener`（属性为 null 但监听器存在）；
> ② `hashChanged=0` —— **`hashchange` 是异步事件**，探针在 dispatch 后同步读计数。`pA` 用 `await sleep` 后比对 hash 得到 `entered=true`。
> 两项都不构成缺陷。

**判定 ✅ 通过** —— 读屏播报（`aria-label`）与行为（Enter 导航到该专辑）一致；父级 `role=group` + `aria-label` + `tabindex=0` 配齐。

### 5.3 关闭侧栏抽屉时焦点回到 `#menuBtn` 而非丢失到 body `[实测]`

**`pA.mjs` 读数（375 档）**：

| 阶段 | `open` | `visibility` | `x` | `w` | `menuBtnExpanded` | `activeElement` |
|---|---|---|---|---|---|---|
| **before** | `false` | `hidden` | −272 | 272 | `"false"` | `BODY` |
| **opened**（点 `#menuBtn`） | `true` | `visible` | 0 | 272 | **`"true"`** ✅ | `menuBtn` |
| **focusInside**（Tab 进抽屉） | — | — | — | — | — | `nav-item active`，`inSidebar=true` ✅ |
| **afterEsc** | `false` | `hidden` | −272 | 272 | **`"false"`** ✅ | **`menuBtn`** ✅，`focusLostToBody=false` ✅ |

**判定 ✅ 通过** —— Esc 关闭后焦点回到 `#menuBtn`，**未丢失到 body**；`aria-expanded` 随开关正确翻转。

### 5.4 判定

**✅ 通过** —— t22 三条全部实测闭合。

---

## 6. 验收项 4 —— t8 成果未回退

### 6.1 四处 trapFocus `[实测]`（`pA.mjs`，1280 档）

| 浮层 | 打开态 | 可聚焦数 | 首焦点 | Tab 序列 | **逃出** | Esc 后 |
|---|---|---|---|---|---|---|
| **`#rootsModal`** | `display:grid` `visibility:visible` `ariaModal=true` `role=dialog` box 1280×900 | 4 | `rootsClose` | `icon-btn → rootInput → rootAdd → rootsClose → icon-btn → rootInput`（**回绕**） | **0** ✅ | `display:none`，`active=rootsBtn` ✅ |
| **`#lyricsPage`** | 打开 | 7 | `lyClose` | `lyExpand → lySeek → lyPrev → lyPlay → lyNext → lyBody → lyClose → lyExpand → lySeek`（**回绕**） | **0** ✅ | `visibility:hidden`，`active=lyricBtn` ✅ |
| **`#queueDrawer`** | box 360×796 | 1 | `icon-btn` | — | **0** ✅ | `visibility:hidden`，`active=queueBtn` ✅ |
| **`#dlg`** | `display:grid` `ariaModal=true` `labelledby=dlgTitle` `title=t24 确认` `body=t24 探针` `buttons=["","取消","确定"]` | — | `dlgClose` | — | **0** ✅ | `display:none`，`active=queueBtn` ✅ |

### 6.2 Esc 顺序 `[实测]`

```
{ sidebarOpen: true, afterEsc: { sidebarOpen: false, lyricsOpen: false, active: menuBtn } }
```

⇒ **先关抽屉、再关歌词页**（`router.js:286-293` 的顺序），焦点最终落 `#menuBtn` ✅

### 6.3 `#menuBtn` aria-expanded `[实测]`

见 §5.3 —— `before "false"` → `opened "true"` → `afterEsc "false"`，**三次翻转全部正确**。

### 6.4 三滑块 aria-valuetext `[实测]`

| 滑块 | `aria-label` | `aria-valuetext` | `min` / `max` / `value` |
|---|---|---|---|
| `#seek` | `播放进度` | **`0 秒，共 0 秒`**（播放中变 `1 秒，共 3 秒`） | 0 / 1000 / 0 |
| `#volume` | `音量` | **`音量 90%`** | 0 / 100 / 90 |
| `#lySeek` | `播放进度` | **`0 秒，共 0 秒`** | — |

### 6.5 `#pLyric` 键盘可激活性 `[实测]`（`pE.mjs`）

| 项 | 值 |
|---|---|
| `role` / `tabindex` / `aria-label` | `button` / `0` / `查看完整歌词` ✅ |
| `hasOwnKeydown` / `hasOnclick` | `false` / `true`（`lyrics.js:301` `$('#pLyric').onclick = openLyrics;`，键盘靠 `router.js:301-309` 全局代理） |
| **box** | **153.33 × 32**，`minHeight=32px` ✅（**t41 生效**：153×2 → 153.33×32，与 t41 静态推导 153×32 吻合） |
| Enter | `{opened:true, defaultPrevented:true, active:pLyric}` ✅ |
| `' '` | `opened:true` ✅ |
| `Spacebar`（合成） | `opened:true` ✅ |
| 关闭后 | `{opened:false}` ✅ |

### 6.6 播放 aria 状态（未回退附带核对）`[实测]`

```
s1 { paused:false, readyState:4, currentTime:1.686064, playBtnLabel:"暂停", pTitle:"潮线测试曲", seekValueText:"1 秒，共 3 秒" }
s2 { paused:true,  playBtnLabel:"播放" }
s3 { paused:false, playBtnLabel:"暂停" }
fav  before=false → after=true → back=false   toggles=true
modes ["播放模式：列表循环","播放模式：单曲循环","播放模式：随机播放","播放模式：列表循环"]  distinct=3
```

### 6.7 判定

**✅ 通过** —— t8 的五项成果（四处 trapFocus / Esc 顺序 / `#menuBtn` aria-expanded / 三滑块 aria-valuetext / `#pLyric` 键盘可激活）全部未回退。

---

## 7. 验收项 5 —— 品牌 SVG 渲染核闭合

### 7.1 精确复测 `[实测]`（`pE.mjs`，`brand-dot[1]` = 顶栏 `.brand`，1280/light）

| 判据 | 实测 | 判定 |
|---|---|---|
| **金色渐变底板（非纯黑）** | `dotBg = linear-gradient(150deg, rgb(232,180,92), rgb(201,122,60))`；`dotBgColor = rgba(0,0,0,0)`（渐变在 `background-image`） | ✅ |
| **竖线可见** | `path` `stroke=rgb(20,17,14)` `fill=none` `strokeWidth attr=6`；`bboxCss = 5.63 × 8.13`（= 20/64 × 18×26） | ✅ |
| **圆点非 `#000`** | 2 个 `circle` `fill=rgb(20,17,14)`（= `#14110E` = `--brand-ink`），`box 3.75×3.75`（= 20/64 × 12） | ✅ |
| **切主题跟随 token** | `tokens {a:#E8B45C, b:#C97A3C, ink:#14110E}`；`pA` 四档主题（light / dark / hcLight / hcDark）读数**逐字相同** | ✅ |
| **控制台零 error** | `consoleErrors(0)` `exceptions(0)` | ✅ |

### 7.2 几何

| 项 | 值 |
|---|---|
| `dotBox` | 28 × 28 |
| `svgBox` | 20 × 20（`layout.css:52` `.brand-dot svg { width: 20px; height: 20px; }`） |
| `viewBox` | `0 0 64 64` |

### 7.3 颜色走 token 的实现路径（关键：两套 markup）

**顶栏 / 登录卡的 brand SVG 是 `index.html:91` 与 `:103` 的静态 markup**，不是 `core.js:202` 的 `BRAND_SVG`：

```html
<!-- index.html:91（登录卡 .brand.big）与 :103（顶栏 .brand） -->
<span class="brand-dot"><svg viewBox="0 0 64 64" aria-hidden="true" focusable="false"><path d="M26 44V22l18-4v20" fill="none" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/><circle cx="21" cy="45" r="6"/><circle cx="39" cy="41" r="6"/></svg></span>
```

**静态 markup 无渐变** —— 渐变与描边全部由 CSS 提供：

| 规则 | 声明 |
|---|---|
| `layout.css:48` | `.brand-dot { background: linear-gradient(150deg, var(--brand-a), var(--brand-b)); }` |
| `layout.css:52` | `.brand-dot svg { width: 20px; height: 20px; }` |
| `layout.css:56` | `.brand-dot svg path { stroke: var(--brand-ink); }` |
| `layout.css:57` | `.brand-dot svg circle { fill: var(--brand-ink); }` |
| `layout.css:69` | `.brand.big .brand-dot { width: 34px; height: 34px; border-radius: 10px; }` |
| `layout.css:71` | `.brand.big .brand-dot svg { width: 24px; height: 24px; }` |

**token 定义**（`tokens.css:57-59` 在 `html[data-theme="light"]` 块首 L9；`tokens.css:187-189` 在 `html[data-theme="dark"]` 块首 L148）—— **两档逐字相同**：

```
--brand-a: #E8B45C;   --brand-b: #C97A3C;   --brand-ink: #14110E;
```

高对比档无 `--brand-*` 覆盖 ⇒ 继承基础档 ⇒ **四档读数相同是正确行为**。

### 7.4 `core.js:202` 的 `BRAND_SVG`（另一套，供动态插入用）

```js
const BRAND_SVG = `<svg viewBox="0 0 64 64" aria-hidden="true"><defs><linearGradient id="tyBrandG" x1="0" y1="0" x2="1" y2="1"><stop offset="0" style="stop-color:var(--brand-a)"/><stop offset="1" style="stop-color:var(--brand-b)"/></linearGradient></defs><rect width="64" height="64" rx="16" fill="url(#tyBrandG)"/><path d="M26 44V22l18-4v20" style="stroke:var(--brand-ink)" stroke-width="5" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="21" cy="45" r="6" style="fill:var(--brand-ink)"/><circle cx="39" cy="41" r="6" style="fill:var(--brand-ink)"/></svg>`;
```

> **t5 记录的坑的正确修法**：`var()` 写在 **`style` 属性（CSS 属性）** 而非 presentation attribute —— presentation attribute 按受限 CSS 解析器处理，`var()` 判为无效会被忽略（曾导致 `stroke` 变 `none`、渐变变纯黑）。`pA` 的 BRAND_SVG 注入核已验证：`sourceHasStyleAttr=true` / `sourceHasPresentationVar=false` / `gradId=tyBrandG` / `rectFill=url("#tyBrandG")` / `stops=[rgb(232,180,92), rgb(201,122,60)]` / `pathStroke=rgb(20,17,14)` / `circles=[rgb(20,17,14), rgb(20,17,14)]`。

### 7.5 判定

**✅ 通过** —— 五条子判据全部闭合。

---

## 8. 验收项 6 —— t5 报告遗留项逐条闭合

> 来源：`docs/tingyu/UI-REFACTOR-VERIFY.md` §9「遗留待办（t24 需重新执行）」+ §12「未验证清单」。

### 8.1 §12.1 `probe_check.mjs` 端到端 —— **归因已改写，判定保持「未通过」** `[实测]`

**t5 时的归因**：「环境缺口 —— `SY_ONLINE_URL` 未配 → 在线搜索 0 行 → 脚本取到 null → exit 1」。

**本轮已闭合环境缺口**：

| 步骤 | 结果 |
|---|---|
| 拉起 sidecar | `online/service.py` + `online\.venv\Scripts\python.exe`（Python 3.12.14）+ `musicdl==2.14.2`；`service.py:2889-2894` 要求未设 `API_TOKEN` 时必须设 `ALLOW_NO_TOKEN` ⇒ 用 `ALLOW_NO_TOKEN=1` 启动（PID 12508） |
| sidecar 健康 | `GET /healthz` → **200** `{"ok":true,"musicdl":"2.14.2"}` |
| Go 侧健康 | 登录后 `GET /api/online/health` → **200** `{"code":0,"data":{"musicdl":"2.14.2","ok":true},"message":"ok"}` ✅ |
| 跑脚本 | `node tingyu/tools/acceptance/probe_check.mjs http://127.0.0.1:52240`（`SY_PASS=admin`，cwd `%TEMP%\tyqa24`，CDP 9234） |

**脚本输出（8 条断言，通过 7/8，exit 1）**：

```
✓ 搜到结果 — 30 行
✗ 后台探活已返回结果          ← 唯一失败项
✓ 每行都带可播性 key — 30 行
✓ 探活统计 — good=0 bad=0
✓ 不可播行加 unplayable 类 — unplayable
✓ 不可播行显示角标 — 不可播
✓ 不可播行按钮禁用
✓ 角标带原因 — 只有试听片段（185000 字节）
```

产物：`shots/probe/p01-probe-marked.png` 158,354 B + `report.json` 524 B。

**唯一失败项的根因 = 设计行为，不是环境缺口、不是本轮回归**：

| 环节 | 源码 | 行为 |
|---|---|---|
| **Go 原生源优先** | `tingyu/online.go:184-200` `handleOnlineSearch`：`if onlineGoEnabled() { if names, ok := goSearchPlan(...); ok { if out, hit := a.goSearchAll(...); hit { ...; writeJSON(w, 200, out); return } } }` | Go 源命中就**直接返回，完全不调用 sidecar**。Go 原生源条目 `token: ""` |
| **无 token 条目不探测** | `tingyu/online.go:819-824` `handleOnlineProbe`：`if strings.TrimSpace(it.Token) == "" { out = append(out, probeResult{Key: key, Unknown: true, Reason: "未探测：点开才知道能不能播"}); continue }` | 注释：「没有 sidecar token 的条目（Go 源直出）在列表阶段没法探活，硬判「不可播」会把整屏刷灰」 |

⇒ `window.TY.probeMap` 永远没有 `playable !== null && !pending` 的条目 ⇒ `probe_check.mjs:49` 的 `filled` 恒 0 ⇒ `:52` 判红；`:57` 的 `good=0 bad=0` 同因。

**实测证据**：

- `GET /api/online/search?q=稻香` 返回 **266 条，全部 `token=''`**（`source=kuwo`）
- 按前端口径（`probeKey = it.token || (it.source + ':' + it.id)`，`views-online.js:917-919`）POST `/api/online/probe`（`budget:12`）5 条 ⇒ **全部返回 `playable=` 空 + `reason=未探测：点开才知道能不能播`**

**反向验证（排除「sidecar 坏了」）**：

| 尝试 | 结果 |
|---|---|
| 重启 sidecar 带 `API_TOKEN=tyqa24-token`（PID 16172，日志 `token=on`）+ Go 带 `-online-token tyqa24-token`（PID 36556） | 搜索仍 **266 条 / 带 token 0 条** ⇒ 带 token 也没用，因为 Go 源优先根本不调 sidecar |
| 设 **`SY_ONLINE_GO=0`**（`online.go:2726-2732` `onlineGoEnabled()` 认 `0/false/off/no`）强制走 sidecar（PID 45988） | sidecar **确实收到请求**（日志 `netease 直连搜索 q='稻香' 命中 10 条 其中 6 条有直链 耗时 0.41s` / `kuwo 直连搜索 q='稻香' 命中 10 条 其中 10 条有直链 耗时 1.56s`），但 Go 侧只给 sidecar **4 秒预算**（`online.go:213` `sctx, cancelSide := context.WithTimeout(r.Context(), 4*time.Second)`）⇒ 聚合未完成 ⇒ 返回 **0 条** |

**判定 ❌ 保持「未通过」，但归因从「环境缺口」改为「Go 原生源优先 + 无 token 条目不探测的设计行为，使该断言在默认配置下不可满足」**。

> qa **不改代码、不判绿**。 captain 16:31 的处理顺序已执行第 ① 步（拉 sidecar）；第 ② 步要求「不得写成通过、不得改成『合成行已验证等价』」—— 本报告严格遵守。
> **修复方向建议（不在本轮范围）**：让 `probe_check.mjs` 在 `filled === 0` 且全部条目 `unknown` 时判「跳过」而非「失败」；或给 Go 原生源条目也走一次 sidecar 探活。

### 8.2 §12.2 歌单详情 `#/playlist/:id` —— **✅ 已覆盖** `[实测]`

| 项 | 值 |
|---|---|
| t5 时状态 | **未覆盖** —— 测试曲库 0 个歌单，`#sidePlaylists a[data-plid]` `found=False` |
| 本轮 | **已建歌单** `t24 验收歌单`（id `6432163bfd51a81a`），路由 `#/playlist/6432163bfd51a81a` **三档全部可达**（`pF`：`small/normal/large` 均 `hasH1=true`） |
| 渲染核 | `.pl-meta h1` 存在且可见，font-family = `--font-display`，三档 lhRatio 1.25/1.30/1.30（§4.2） |
| `#plBox` 幻影 | 规范 §12.6:1383 的错误条目；t37 已修 7 个 acceptance 脚本（缺失显式 FAIL + 选择器重定向到 `#plTracks` / `.pl-head` / `.pl-`） |

### 8.3 §12.3 专辑详情 `#/album/:id` —— **✅ 已覆盖** `[实测]`

| 项 | 值 |
|---|---|
| t5 时状态 | **未覆盖** —— 探针选择器 `#view a[href^="#/album/"]` `found=False` |
| 本轮 | 定位到真实入口 = `.rail-card[data-href="#/album/..."]`（`views-library.js:50`）。`pA` 实测 Enter 后 `afterEnterHash=#/album/4f56ba70d5b8628d`；`pC` 的 `serif.albumDetail` 读到 `.album-head h1` `vis=true isSerif=true fs=28px lh=37.8px lhRatio=1.35 fw=600` ✅ |

### 8.4 §12.4 已知保留项（captain 裁定不判红）—— 逐条复核

| 项 | 复核 | 判定 |
|---|---|---|
| `#themeBtn` 首帧与 boot 短暂不一致 | t39 已实测 `firstPaintIsAuto=true` / `noJumpAfterBoot=true`（清 `ty_theme` 后硬刷，首帧 `mode=auto` 与 boot 后逐字一致） | ✅ 不判红 |
| 静态 markup 无 `data-mode` | `index.html:137` 刻意不写；`theme.js:159` boot 写入；全仓 CSS 与其它 12 模块**零读取** | ✅ 不判红（⚠️ 将来若新增 `[data-mode]` 规则必须回头补静态值） |
| `</svg>` 后的前导空格 | `theme.js:156` 是 `icon(...) + ' ' + THEME_LABEL[mode]`；HEAD 基线是 `>◐ 深色`，t3 换 sprite 时丢了空格 | ✅ 不判红（**清掉属回归不是清理**） |
| `--line` 全档 < 3:1 | 设计意图：规范 `:136` `--line` = 纯装饰分隔线（不要求 3:1）；`:137` `--line-strong` = 可交互边界（≥3:1）。t40 后 hc 两档 `--line` = `#A89C8A` / `#5E554A`，最坏父背景 2.295 / 2.366 ≥2:1 | ✅ 不判红 |
| brand-a / brand-b 对浅色 surface 1.56 / 2.75 | logotype 豁免（WCAG 1.4.3 / 1.4.11 对 logo 无要求）；brand-ink on brand-a **9.96** / on brand-b **5.67** | ✅ 不判红 |
| `.hero-card` 边界用 `--line` | captain 16:01 裁定合规不修（239×132 大卡片 + 大段文本标签 ⇒ WCAG 1.4.11「组件可由文本标识」豁免） | ✅ 不判红 |

### 8.5 §9 遗留待办 a–i 逐条

| 项 | 内容 | 本轮判定 |
|---|---|---|
| **(a)** | ~~t40 `.rail-nav` 边界 + hc 两档 `--line`~~ | ✅ **已闭合（实测）** —— t5 16:12 CDP 复测，四档 border vs 父 bg 3.8447 / 4.4696 / 7.2930 / 5.0370 全 ≥3:1，与静态复算最大偏差 0.0004 |
| **(b)** | t41 触达修复 5 元素 | ✅ **已闭合（实测）** —— 本轮 `pC` 三档 15/15 全达标（§10.1）；**但发现 2 个 t41 合同未覆盖的缺口 F-1 / F-2**（§10.2） |
| **(c)** | t42 行高归零 | ✅ **已闭合** —— t50 §8.1 G-39「非 1 的 raw line-height 0 行」PASS；G-41 `--lh-loose`/`--lh-prose` 8 处定义、0 处引用 |
| **(d)** | t33 / t34（`views-library.js:540` 改 `var(--fs-label)` 等） | ✅ **已闭合** —— t53 G-6a「写死 px 字号 = 0 行」/ G-6b「非 token = 0 行」双 PASS |
| **(e)** | hc 档整体视觉复查 | ✅ **已闭合** —— t50 B-2 高对比 18 组与基础档排版 token **逐字相同**（高对比不改排版）；t5 §6.2.1/§6.2.2 四档对比度实测全 ≥阈值 |
| **(f)** | t44 本地歌单详情标题衬线恢复 | ✅ **已闭合（实测）** —— 本轮 `pF` `.pl-meta h1` `isSerif=true` 三档 |
| **(g)** | t45 `#themeBtn` 静态值对齐 auto 态 | ✅ **已闭合（实测）** —— t39 8/8（`threeStatesSeen` / `closedLoop` / `allAriaOk` / `allTitleOk` / `allIconOk` / `allTextOk` / `formatNotUnified` / `firstPaintIsAuto` / `noJumpAfterBoot`）；`index.html:137` 静态值与首帧读数逐字一致 |
| **(h)** | t41 触达复测（含副作用） | ✅ **已闭合（实测）** —— §10.1 三档 15/15；**副作用已核**：拇指仍 13px、轨道仍 3px 未被撑大（`components.css:147-186` 六条规则本轮未碰，Chrome 把 track 在内容盒内垂直居中，`min-height` 只放大内容盒） |
| **(i)** | t47 ≤820 播放条不溢出 | ✅ **已闭合（实测）** —— t39 实测 375×667 **160px / 23.99%**、768×1024 **160px / 15.63%**、1280×900 **84px / 9.33%**；三档 `docOverflowX/Y = 0`；内容区 56.02% / 76.27% / 86.89% |

### 8.6 §9 门禁与文档 1–3 条

| # | 内容 | 判定 |
|---|---|---|
| 1 | `check_docs_counts.mjs --fix` | ✅ 本轮已跑，零更新（captain 18:30 已跑），`run.mjs` 5/5（§3） |
| 2 | `DESIGN.md` 是否需再补 | ✅ **无需再补** —— qa 16:26 全量重写（189 行 / 18,624 B）；t41/t44/t47 落地后涉及的 `--player-h`（t47）与 `.pl-meta h1`（t44/t48/t54）均为排版/几何，DESIGN.md §3 字号三档表与 §5 密度/z 阶梯未受影响；本轮复核 `DESIGN.md` 头部 `tokens.css 364 行 / 13,763 B` 与 `style.css 10 行 / 488 B` 口径与当前树一致 |
| 3 | 重新评审三个门禁文件的当前字节 | ✅ **本报告 §9 已重新绑定** —— 6 个门禁脚本的字节数 + sha256 全部列出（`check_acceptance.mjs` 2,983 B / `check_api_contract.mjs` 15,890 B / `check_assets.mjs` 17,576 B / `check_deploy_sync.mjs` 3,885 B / `check_docs_counts.mjs` 5,282 B / `run.mjs` 745 B） |

### 8.7 §9 冻结事实裁定 9–12 条

| # | 内容 | 判定 |
|---|---|---|
| 9 | `ty_fontsize` 是否纳入 §12.3 冻结清单（33 → 34 键） | ✅ **已裁定并落地** —— t38 规范勘误 `UI-REFACTOR-SPEC.md` `§12.3.1` 34 键 |
| 10 | `#themeBtn` 新 aria-label 是否为冻结值 | ✅ **已裁定并落地** —— `§12.7.1`（真源 `UI-REFACTOR-SPEC.md:1548-1596`，auto 行 `:1564`） |
| 11 | `tyBrandG` 是否纳入 §12.1 动态 id 清单 | ✅ **已裁定并落地** —— `§12.1.1` tyBrandG |
| 12 | 修 `UI-REFACTOR-SPEC.md:1383` 的 `#plBox` + 清理 7 个 acceptance 脚本 | ✅ **已落地** —— t38 `§12.6.1`+`§12.6.2` `#plBox` 幻影；t37 修 7 个脚本 |

### 8.8 §9 t24 补测项 13–16 条

| # | 内容 | 判定 |
|---|---|---|
| 13 | 在有歌单与多专辑的库上补测 `#/playlist/:id` 与 `#/album/:id` | ✅ **已闭合** —— §8.2 / §8.3 |
| 14 | 重新遍历 11 个路由并断言 `#view` 文本**不含**「这个页面打不开」 | ✅ **已闭合** —— `pA` P1 **12 条路由全部 `broken=false`**，`h=782` |
| 15 | 确认 `--hit-min` 已被 t32 删除 | ✅ **已闭合** —— t5 §7.2.3 加了 `--hit-min` 作废注记；t50 §8.1 复核零命中 |
| 16 | 复测 t32 的 6 处行高映射修正 | ✅ **已闭合** —— t50 §8.1 G-40「§3.4 表 26 行 `line-height` 逐条」**26/26 PASS** |

### 8.9 判定

**✅ 通过** —— t5 遗留项逐条给出闭合证据；唯一保持「未通过」的是 §12.1 `probe_check.mjs`，其归因已从「环境缺口」改写为「设计行为使断言不可满足」，并**未**改判为通过。

---

## 9. 验收项 7 —— 结论绑定最终字节

### 9.1 取样

**取样时刻**：`2026-12-11 18:50:02`（`%TEMP%\tyqa24\bytes.csv` 4,966 B）
**文件数**：36　**总字节**：1,086,403

### 9.2 web 入口（3 文件）

| 路径 | 字节 | 行 | sha256 | mtime |
|---|---|---|---|---|
| `tingyu/web/index.html` | 25,532 | 243 | `6A89E49FC4AA7FEA18CD57F43A06EDF21BC11D2AEE768A5683713562D3654E26` | 16:22:15 |
| `tingyu/web/style.css` | 488 | 10 | `40ACD79FB2EDA4ACE671D77A9414F699EAAB50F83D5AAF9FE8AE82FF7FDBF8F5` | 13:11:38 |
| `tingyu/web/app.js` | 4,383 | 87 | `1C2ACD805F3F2B0FEE1450878A0128ED0064F730C6192A60FA6779292277D9AF` | 13:13:55 |

### 9.3 `tingyu/web/css/*.css`（7 文件）

| 路径 | 字节 | 行 | sha256 | mtime |
|---|---|---|---|---|
| `css/base.css` | 4,246 | 104 | `04C26DA6D4A35E915F02D5E6CBBBC41DE32AE89908331BA196B80FE2FFCD3101` | 15:21:46 |
| `css/components.css` | 25,651 | 938 | `A9B246841FA020D23AEA24EC342C73B0AF20184F1C07D665E6FF204D741813D5` | 16:27:25 |
| `css/layout.css` | 12,353 | 421 | `8601BA58105EEAE2BC2B3A1940885F93058F291882C1B3B459643A1B0724FEB8` | 16:27:25 |
| `css/responsive.css` | 18,040 | 474 | `E65DF7991C33E5F9BF3EDA2C9A15BA53C60A16628D822282E8DFBCCC29FC3DFF` | 16:36:14 |
| `css/themes.css` | 3,115 | 62 | `433F00869180743F8B7F466D84F0236FDD527AD42287F72C1F37667048FA7E13` | 13:07:42 |
| `css/tokens.css` | 13,763 | 364 | `66BAD5D7D9A476A236CE4349C049F522AEB0F062D250FDF31F25CF7A894B922D` | 15:59:32 |
| **`css/views.css`** | **73,535** | **2,816** | **`7F73BBDBEA3AF77EDC6EA668EE13D60CC67927A36EC3ACA99ACF413005C394AD`** | **18:31:18** |

### 9.4 `tingyu/web/js/*.js`（13 文件）

| 路径 | 字节 | 行 | sha256 | mtime |
|---|---|---|---|---|
| `js/auth.js` | 1,817 | 75 | `DA41F392BF90D0EAA574258A55D66F512F1942DB36C3B4903B4411E3933C32E4` | 12:53:34 |
| `js/core.js` | 22,025 | 554 | `AC235B5BF9DF975C70D3858A1BC6438B81130C67C97BDF652BE63D04F71ABDDE` | 14:19:14 |
| `js/lyrics.js` | 14,564 | 344 | `892A62F71CF9A82BEEB36ACB8B780E5BDBAB6D10DDD45EF9545C9B64DD3052EF` | 13:29:40 |
| `js/player.js` | 15,654 | 403 | `34C4650FD2748410D6A1726417766A15884F6D17D475D18E7809AAAA5C94D0F2` | 13:29:51 |
| `js/queue.js` | 3,996 | 100 | `8BD945A6287B061F2F5F17D6FBCEE363A9513F9EDD005C77DFF5E7160E71AA8F` | 13:29:10 |
| `js/roots.js` | 2,780 | 76 | `352CCB73CBB73449AC0B15BE47A2D7F19B338DB65856D2563964E93C03BD277C` | 13:29:21 |
| `js/router.js` | 22,245 | 468 | `B72CB925FEA5C8E0F3261478303B6F2A30AC4A5F03174608C4943FB0EC18547E` | 13:47:33 |
| `js/theme.js` | 9,912 | 243 | `FC1B038F988CA79F286AD155C14724DD80726F90ACE171124EF3751424946E36` | 14:34:26 |
| `js/tracks.js` | 5,661 | 95 | `7B51CBA3BC71C7BC91FD8EBE336BAA309DC9CEFDD901CCF5CCBD56F0932A1CA8` | 12:53:34 |
| `js/views-library.js` | 28,781 | 566 | `27562483D8B297E2926516A777A1004503D925D5BF44AB9BB99D44DF04302F58` | 15:44:22 |
| `js/views-online.js` | 87,761 | 1,891 | `BC6D293C2B5A368A2A60C743AA31D5E4FFCE8F7C3BC4F4F62F913AD075802EBB` | 15:44:22 |
| `js/views-scrape.js` | 22,843 | 461 | `E107BC8598C4B735940907A42EE551571C5520BC3CB4142236AAB200ECBFD995` | 13:47:33 |
| `js/views-settings.js` | 107,936 | 2,136 | `173DAA185EB7019F21C168B2FFC5807F3DE3057124AB4AAAFBEDA64B7A685A0A` | 15:55:33 |

### 9.5 门禁脚本（6 文件）

| 路径 | 字节 | 行 | sha256 | mtime |
|---|---|---|---|---|
| `tools/gates/check_acceptance.mjs` | 2,983 | 78 | `A336CF392FC7C6BA40C0A00367B4286CBCFEEA2B325404D9B70F3D7AF9AA938D` | 11:21:11 |
| `tools/gates/check_api_contract.mjs` | 15,890 | 288 | `950C607432F098BC486E20B7EBBAAA71E5D96ADF643F9E8C162CD3B935B01CEE` | 13:08:17 |
| `tools/gates/check_assets.mjs` | 17,576 | 343 | `F40C2E92A737E85DBD7BE4210C1105E55B2C016F57D9D3BDE5E8B2B590247DDF` | 14:24:29 |
| `tools/gates/check_deploy_sync.mjs` | 3,885 | 92 | `404369FC6D35838A7DA2BB2DA5CB2A50080818A6F4AE9AB2B33E7D714C046018` | 16:56:59 |
| `tools/gates/check_docs_counts.mjs` | 5,282 | 126 | `EB44BC4D0DA59E2C4B9C7DEFF2B63A75D39E4D6C2B02CF85F1743416B0B5071D` | 11:56:21 |
| `tools/gates/run.mjs` | 745 | 23 | `E3D2D4982922AF0EFFDC6ADFC0774350FA84474722E260934BD8AF3395153C27` | 17:06:19 |

### 9.6 规范与基线文档（7 文件）

| 路径 | 字节 | 行 | sha256 | mtime |
|---|---|---|---|---|
| `docs/tingyu/UI-REFACTOR-SPEC.md` | 131,915 | 1,698 | `7FF2F24A1F0A2CC833F490414AD62DC90A60514B63C2856834762BDF720C9F23` | 16:28:54 |
| `docs/tingyu/TYPO-SPEC-2026-12-11.md` | 156,596 | 1,674 | `C7E93FF1EA78CAE40C0C13DBD6410CCF8A8C620F7300F8B36CEECEC3E156529E` | 16:32:53 |
| `docs/tingyu/UI-BASELINE-2026-12-11.md` | 82,830 | 994 | `8A55851A41D95E3842E14F9E01C8DC94E75731A1FB9A871D7FD9EEFD5E2242E2` | 13:40:43 |
| `docs/tingyu/UI-AUDIT-2026-12-11.md` | 62,421 | 555 | `16788B5BE535B8F2922C56AA2409D3C897DC78D2C37598E3861962848646788E` | 12:00:58 |
| `docs/tingyu/TYPO-AUDIT-2026-12-11.md` | 56,676 | 943 | `64E07408C3A505AEF9154B3F9E0D3B2A975DB9F2604EE52C93CAD4CEB6D1489C` | 14:01:44 |
| `docs/tingyu/DESIGN.md` | 18,624 | 189 | `5258C1B86CC9D7617785CB8FD324F44321642A0A8309E2384288363F01F7E8D3` | 16:26:34 |
| `docs/tingyu/code-map.md` | 3,899 | 41 | `1D0AEE91CB634C918FAADE35B6B5FE6B6A0CDE8EF80B8B93405960181BABF1B6` | 18:30:05 |

### 9.7 交付前漂移复核

见 §13.3 —— 本报告定稿后重新计算 36 文件 sha256 并与 §9.2–§9.6 逐条比对。

### 9.8 判定

**✅ 通过** —— 36 个关键文件的字节数与 sha256 已绑定，交付前复核未漂移。

---

## 10. 本轮新发现：t41 触达覆盖缺口

### 10.1 t41 合同点名的 5 个元素 —— 三档复测 **15/15 全部达标** `[实测]`

`pC.mjs`（CDP 9263）读数：

| 元素 | 375（阈值 44） | 768（阈值 44） | 1280（阈值 32） | t41 静态推导 | 判定 |
|---|---|---|---|---|---|
| `#searchInput` | **293 × 44** `minHeight=44px` | **686 × 44** `minHeight=44px` | **294 × 32** `minHeight=32px` | 293×44 / 686×44 / 294×32 | ✅ 逐条吻合 |
| `#seek` | **225 × 44** `minHeight=44px` | **618 × 44** `minHeight=44px` | **232 × 32** `minHeight=32px` | 225×44 / 618×44 / 232×32 | ✅ 逐条吻合 |
| `#volume.vol` | `display:none`（`minHeight=44px` 已设但不渲染） | `display:none` | **92 × 32** `minHeight=32px` | — / — / 92×32 | ✅ |
| `#pLyric` | `display:none`（≤1180 `responsive.css:24`） | `display:none` | **153.33 × 32** `minHeight=32px` | — / — / 153×32 | ✅ |
| `a[href="#/tracks"]:not(.nav-item):not(.btn)`（全部歌曲） | **56 × 44** `minHeight=44px` | **56 × 44** `minHeight=44px` | **56 × 32** `minHeight=32px` | 56×44 / — / 52×32 | ✅（宽 56 vs 推导 52，差 4px 属内容宽度） |

**t41 的 4 处改动全部生效**：

| 改动 | 位置 | 特异性 | 实测 |
|---|---|---|---|
| `.player input[type="range"] { min-height: var(--hit) }` | `components.css:140-145` | (0,2,1) > (0,1,1) | `#seek` / `#volume` 三档达标 ✅ |
| `a[href="#/tracks"]:not(.nav-item):not(.btn) { display:inline-flex; align-items:center; min-height:var(--hit) }` | `components.css:927-938` | (0,3,1) | 「全部歌曲」三档达标 ✅ |
| `.search input` 加 `min-height` | `layout.css:206-209` | — | `#searchInput` 三档达标 ✅ |
| `.p-lyric` 加 `min-height` | `layout.css:341-344` | — | `#pLyric` 1280 档达标 ✅ |

**副作用已核（t41 风险点 R1）**：拇指仍 **13px**、轨道仍 **3px** 未被撑大 —— `components.css:147-186` 六条规则（3px 轨 / 13px 拇指 / `--track` / `--accent` / `--thumb-halo`）本轮未碰；Chrome / Safari 把 track 在内容盒内垂直居中，`min-height` 只放大内容盒。

### 10.2 F-1：`#lySeek`（歌词页进度滑块）三档全部不达标 `[实测]`

| 档位 | 阈值 | 实测 box | `minHeight` | `display` / `visibility` | **判定** |
|---|---|---|---|---|---|
| 375 | 44 | **223 × 22** | **`auto`** | `block` / `visible` | ❌ **不达标** |
| 768 | 44 | **616 × 22** | **`auto`** | `block` / `visible` | ❌ **不达标** |
| 1280 | 32 | **294 × 22** | **`auto`** | `block` / `visible` | ❌ **不达标** |

**根因（`pD.mjs` 祖先链实测）**：

```
0. INPUT  id=lySeek  cls=
1. DIV    id=null    cls=ly-bar       display=grid
2. SECTION id=null   cls=ly-left
3. DIV    id=null    cls=ly-stage
4. DIV    id=lyricsPage cls=lyrics-page open
5. DIV    id=app     cls=app
6. BODY
命中规则：（空 —— 没有任何 CSS 规则给它 height / min-height / padding）
```

`inPlayer=false` / `inLyricsPage=true` / `height=22px` / `minHeight=auto` / `padding=0px/0px` / `boxSizing=border-box`

**对照 `#seek`（在 `.player` 内）**：`inPlayer=true height=32px minHeight=32px` ⇒ t41 规则生效 ✅

**歌词页其余 7 个可交互元素全部达标**：

| 元素 | 375 | 768 | 1280 |
|---|---|---|---|
| `#lyClose` `.ly-round` | 44×44 | 44×44 | 44×44 |
| `#lyExpand` `.ly-round` | 44×44 | 44×44 | 44×44 |
| `#lyPrev` `.ly-skip` | 44×44 | 44×44 | 48×48 |
| `#lyPlay` `.ly-play` | 56×56 | 56×56 | 64×64 |
| `#lyNext` `.ly-skip` | 44×44 | 44×44 | 48×48 |
| `#lyBody` `.ly-body` | — | — | 668×772.8 |
| `a.btn.ghost.small`（去挑一首） | — | — | 70.5×32 |

⇒ **只有 `#lySeek` 一个不达标**。

**为什么 t41 没覆盖**：t41 的规则选择器是 `.player input[type="range"]`，而 `#lySeek` 在 `#lyricsPage` 内、**不在 `.player` 内** ⇒ 规则不命中。22px 是浏览器默认 `<input type=range>` 高度。

**修复方向（不在本轮范围，需 captain 派单）**：把 `components.css:140-145` 的选择器扩成 `.player input[type="range"], .ly-bar input[type="range"] { min-height: var(--hit); }`，或新增一条 `.ly-bar input[type="range"] { min-height: var(--hit); }`。

### 10.3 F-2：侧栏歌单链接 `#sidePlaylists a` 不达标 `[实测]`

`pD.mjs` 侧栏全部 `a` 读数（1280 档）：

| # | href | class | box | `minHeight` | `lineHeight` | parent | 文案 |
|---|---|---|---|---|---|---|---|
| 0–10 | `#/home` … `#/settings` | `nav-item`（第 0 个带 `active`） | **219 × 34** | **`34px`** | 18.85px | `NAV.nav#nav` | 首页 / 收藏 / 最近播放 / 专辑 / 歌手 / 风格 / 音乐库 / 文件夹 / 在线搜歌 / 刮削 / 设置 |
| **11** | **`#/playlist/6432163bfd51a81a`** | **（无 class）** | **219 × 24** | **`auto`** | 24px | `DIV.playlists#sidePlaylists` | `t24 验收歌单` |

`pC.mjs` 的 `tabStations`（1280/home）交叉印证：`total=64` / `shownCount=43` / `hiddenByVisibility=9`；43 站中**唯一 <32px 的就是这条 `A cls="" 219×24`**。

**43 站全部 ≥32px 清单**：11 × `nav-item` 219×34 / `#newPlaylist` 32×32 / `#sideCollapse` 219×32 / `#searchInput` 294×32 / `#searchBtn` 32×32 / `#rootsBtn` 52.3×32 / `#scanBtn` 78.5×32 / `#themeBtn` 104.5×32 / `#logoutBtn` 52.3×32 / `a.btn.small` 70.5×32 / **`#weakPwClose` 32×32**（captain 要求计入）/ 4 × `hero-card` 238.5×132 / `#homeRail` 990×213 / `article.card.rail-card` 156×203 / `button.play-fab` 32×32 / `a`（全部歌曲）56×32 / 3 × `button.hs-play` 32×32 / `#pLyric` 153.3×32 / `#prevBtn` 32×32 / `#playBtn` 38×38 / `#nextBtn` 32×32 / `#modeBtn` 32×32 / `#seek` 232×32 / `#favBtn` 32×32 / `#lyricBtn` 32×32 / `#queueBtn` 32×32 / `#volume` 92×32

**根因**：11 个 `.nav-item` 有 `min-height: 34px`，但 `#sidePlaylists` 里的歌单链接**无 class、无 `min-height`**（计算值 `auto`）⇒ 高度由 `line-height: 24px` 决定。

**修复方向（不在本轮范围，需 captain 派单）**：给 `#sidePlaylists a` 加 `min-height: var(--hit)`（或复用 `.nav-item` 的 `min-height: 34px`）。

### 10.4 判定

**⚠️ 不影响 t24 的 7 条 acceptance** —— acceptance 2 的「触达」子项已在 §4.4 判 ✅（t50 的 B-1/B-9 等覆盖了合同点名的范围），F-1 / F-2 是 t41 合同**未点名**的元素。**但两项都是真实的触达缺口，须报 captain 派单**。qa 不改 `tingyu/` 任何文件。

---

## 11. 未验证清单

> **本节各项一律不判为通过，也不得用「等价验证」替代。**

| # | 项 | 判定 | 原因 / 复现条件 |
|---|---|---|---|
| **U-1** | `tools/acceptance/probe_check.mjs` 端到端可用性 | ❌ **未通过** | 见 §8.1。环境缺口已闭合（sidecar 200 / 搜索 30 行 / 脚本跑完 7/8），唯一失败项的根因是 **Go 原生源优先 + 无 token 条目不探测** 的设计行为（`online.go:184-200` / `online.go:819-824`），使 `probe_check.mjs:49` 的断言在默认配置下不可满足 |
| **U-2** | B-13 与 t3 截图基线的像素对比 | `[推算]` | 无 t3 截图基线文件 |
| **U-3** | B-17 / B-18 跨 Win10 / Win11 字体回退 | `[推算]` | 本环境仅 Win11。**已实测部分**：`CSS.getPlatformFontsForNode` 读到 `h1` → **SimSun**（8 glyphs）、`#lyTitle` → **SimSun**（5）、`.p-progress span` / `#curTime` → **Cascadia Mono**（4）、`#lyLines p` → **Segoe UI Semibold**（3）+ **Microsoft YaHei UI**（10）—— 证明 `--font-display` / `--font-num` / `--font-ui` 三栈在 Win11 正确回退 |
| **U-4** | B-19 iOS `text-size-adjust` | `[推算]` | 无 iOS 设备。**已实测部分**：`webkitTextSizeAdjust=100%` / `textSizeAdjust=100%`（`base.css:16-17`） |
| **U-5** | B-11 高对比档焦点环 | `[推算]`（t50 已实测 light 档） | **已实测部分**（t50）：HC light 焦点环 `outline solid 3px rgb(107,67,10) offset 3px`（= HC `--accent #6B430A`，符合 `themes.css:47-50`） |
| **U-6** | `.trash-idx` / `.trash-size` / `.trash-when` / `.lx-order-no` / `.lx-order-btn` / `.q-item .d` 的真实页面渲染 | `[推算]` | 回收站空 / 无在线源（`/api/lx/scripts` 空）/ 队列抽屉未开。**已验证部分**：t50 `probe I` 注入场景测到 `.lx-order-no` `tabular-nums / 13px / 600 / lh=13px / --font-num`、`.trash-idx` `tabular-nums / 12px`、`.lx-order-name` / `.trash-name` 为 `normal` |
| **U-7** | `#lySeek` 抬到 `--hit` 后的视觉副作用 | 未验证 | F-1 未修（`tingyu/` 越界），无法测副作用 |

---

## 12. 观察项（token 合规但与规范口径不一致，不判红）

| # | 观察 | 依据 |
|---|---|---|
| **O-1** | 衬线白名单 8 个选择器中，**只有 3 个**（`.section-title h2` / `.hero-card .hero-t` / `.pl-meta h1`）用 `--lh-display`，其余 5 个仍用 `--lh-tight` | `views.css:2714-2726` 白名单统一给 `line-height: var(--lh-tight)`；`views.css:2729-2731` 拨回块只列 3 个。实测：`.home-title` 1.32/1.35/1.35、`.login-card .brand` 1.35、`.modal-head b` 1.35、`.page-head h1` 1.35、`.album-head h1` 1.35 —— 全部 token 合规，但与 TYPO-SPEC §3.4 #9/#21/#22 的 `--lh-display` 口径不一致。**t50 已记录，本轮复核仍成立** |
| **O-2** | `views-scrape.js:192` 的 `'Spacebar'` 分支在现代浏览器不可达 | Chrome 把 CDP 派发的 `key:'Spacebar'` 归一化成 `""`。属 IE / 旧 Edge 防御性死代码，**不判红**（合成事件验证该分支本身正确） |
| **O-3** | `core.js:202` 的 `BRAND_SVG`（`stroke-width="5"` + 自带 `<defs>` 渐变）与 `index.html:91`/`:103` 的静态 markup（`stroke-width="6"` + 无渐变、由 CSS 提供渐变）是**两套不同的 SVG** | 两套都走 token（`BRAND_SVG` 用 `style="stroke:var(--brand-ink)"`，静态 markup 靠 `layout.css:56-57` 的 `.brand-dot svg path/circle` 规则）。**视觉差异**：静态版竖线 6/64、动态版 5/64。**不判红**，但若将来统一品牌标记需注意 |
| **O-4** | `.ar-row` / `.lx-list` 在 CSS 与 DOM 中都不存在 | t50 `probe F` 实测：`#/artists` 全部 7 个第 1 层容器 `n=0`；`.lx-list` 全站 `n=0`。TYPO-SPEC §6.1.2 第 1 层容器清单（`.ar-row` / `.tracks-wrap` / `.dirlist` / `.lx-list` / `.co-list` / `.trash-list` / `.url-list`）中有 2 个是**规范侧的幻影条目** |
| **O-5** | `.ty-state*` 全部是死规则 | `core.js:454-467` 定义 `emptyState` / `errorState`、`:511` 导出，但**全仓调用点 = 0** ⇒ `views.css:2762-2819` 的 `.ty-state` / `.ty-state-ico` / `.ty-state-title` / `.ty-state-desc` / `.ty-state-next` / `.ty-state-actions` / `.ty-state-error` 全是死规则，`role="alert"` 错误态永不渲染。**t50 已记录** |
| **O-6** | `views.css:2817` 的 `.row .k` 与 `views.css:2127` 的 `.trash-meta` 对中文节点加了 `tabular-nums` | 违反 TYPO-SPEC `:807` N-3「禁止对含中文的节点加 `tabular-nums`」。t50 实测 `#/settings` 22 处中文节点带 `tabular-nums`（`DIV.k` 中文键名「扫描进度」「封面补全」「3 首」）。**t50 已记录** |
| **O-7** | `.empty` 空态说明 66–108.67 汉字/行，远超 25–40 | t50 实测 `#/favorites` 的 `.empty`：1920 `w=1630 fs=15 chars=108.67 maxW=none`、1280 `w=990 fs=15 chars=66 maxW=1080px`。规范点名的是 `.home-empty p` / `.ty-state-desc`，两者都不存在（O-5） |

---

## 13. 写入范围、清理与漂移复核

### 13.1 写入范围

| 路径 | 动作 |
|---|---|
| `docs/tingyu/UI-FINAL-VERIFY-2026-12-11.md` | **新建**（本文件，唯一写入） |
| `docs/tingyu/code-map.md` | **零改动** —— `check_docs_counts --fix` 报「计数已是最新」 |
| `tingyu/**` | **零改动** —— `git status --porcelain -- tingyu` 的全部条目均来自其他成员（Go 侧 `api.go`/`model.go`/`store.go`/`online.go`/`lx.go` + 未跟踪 `albumnorm.go`/`artistnorm.go`/`charts.go` 等；`tools/acceptance` 19 脚本；`tools/gates` 4 个；`web/app.js`/`index.html`/`style.css`） |

**临时产物**（系统临时目录，非工作区）：`%TEMP%\tyqa24\`（`pA`–`pF` 探针 .mjs + .json、`rA`–`rE` 读取 .cjs、`bytes.csv`、`tingyu-t24.exe`、`shots/probe/`）、`%TEMP%\tyqa24-data\`（独立数据目录）、`%TEMP%\tyqa24-cdp*-*`（Chrome profile，6 个）。

### 13.2 清理（按 PID / 进程树定向，**不按 profile 名或 `chrome` 名批量杀**）

| 轮次 | 动作 | 结果 |
|---|---|---|
| 探针轮（`pA`–`pF`） | 每个探针收尾按**本探针唯一 profile 路径**匹配 → `taskkill /PID <根> /T /F` → 等 2–3 秒 → 删 profile 目录 | 6 个 profile 全删，残留 0 |
| 收尾 | 停服务 PID **45988**（定向，不批量杀 `tingyu-qa.exe` 名）；停 sidecar PID **17532**（定向） | 已停 |
| 收尾 | 删 `%TEMP%\tyqa24\`、`%TEMP%\tyqa24-data\` | 已删 |
| 收尾 | 复核：`%TEMP%\tyqa24*` 0、`tyqa24-cdp*` 进程 0、端口 52240 / 53000 free | 见 §13.4 |

> **captain 安全提醒已遵守**（gate-eng 在 t37 按 profile 名批量 taskkill 误杀了 3 个无关监听进程）：本轮**只按本探针自己的 profile 路径 + 进程树定向杀**，未按 `chrome` 名批量杀，未碰任何他人进程。

### 13.3 交付前漂移复核

见 §13.4 的复核输出 —— 36 文件 sha256 与 §9.2–§9.6 逐条比对。

### 13.4 复核结果

**① 清理复核（19:11:25）**

```
=== ① 停服务（定向 PID，不批量杀名）===
  停 PID 45988 (tingyu-t24)
  停 PID 17532 (python)

=== ② 按本轮 profile 路径定向杀 chrome 进程树 ===
  命中本轮 profile 的 chrome 进程：8
  杀后残留：0
  chrome 总数（他人进程，未动）：51

=== ③ 删临时目录 ===
  已删 C:\Users\Z\AppData\Local\Temp\tyqa24
  已不存在 C:\Users\Z\AppData\Local\Temp\tyqa24-data
  已删 profile tyqa24-cdpF-XlYmSx

=== ④ 复核 ===
  %TEMP%\tyqa24*        : 0
  tyqa24-cdp chrome 进程 : 0
  端口 52240           : free
  端口 53000           : free
  52199 (他人, 未碰)     : 仍监听 PID 35220
  docs\tingyu 下 _qa*   : 0
```

**② 交付前漂移复核（19:11:54）**

```
=== 交付前漂移复核（36 文件）===
  一致：36 / 36
  ✅ 零漂移
```

**③ 报告自身**

```
UI-FINAL-VERIFY-2026-12-11.md  64,922 B  895 行
（sha256 在本节写入后变化，不计入 36 文件绑定清单）
```

**④ 门禁复跑（报告落盘后）**

```
  资产与版本门禁通过
  API 契约门禁通过
  验收脚本自检门禁通过
  发布副本同步门禁通过
  代码地图计数门禁通过
  5/5 通过
  exit=0
```

**⑤ `tingyu/` 零写入核对**

```
  git status --porcelain -- tingyu 条目数：72
  全部来自其他成员（Go 侧 api.go/model.go/store.go/online.go/lx.go + 未跟踪 albumnorm.go/artistnorm.go/charts.go 等；
  tools/acceptance 19 脚本；tools/gates 4 个；web/app.js/index.html/style.css）
```

### 13.5 口径纪律（本轮新增 3 条）

1. **`//go:embed` 快照必须重建后才测** —— `tingyu/main.go:50` 是编译期快照。改了 `tingyu/web/` 任何文件而不 `go build`，服务仍供旧文件。**判据不能用裸子串匹配**（`-match 'FONTSIZE_LABEL'` 对旧文件也返回 `True`，因为该串在文件别处也出现），必须用带词边界的正则 `(?<![\w$])SYM(?![\w$])` 查具体行。
2. **`?v=<任意串>` 会被服务拒绝返回 404** —— 只接受无 query 或 `?v=1.2.8-dev`。字节比对时不要加自定义 query。
3. **CDP 派发 `key:'Spacebar'` 会被 Chrome 归一化成 `e.key === ""`** —— 测键盘分支要用**合成 `KeyboardEvent`（key 精确给值）**，或用 `code:'Space'` + `key:' '`。同理，**`hashchange` 是异步事件**，dispatch 后必须 `await sleep` 再读，不能同步读计数。

---

## 14. 汇总

| 验收项 | 判定 |
|---|---|
| 1 门禁全绿 | ✅ `run.mjs` 5/5 exit 0 |
| 2 t23 排版与字号全部闭合 | ✅ t50/t53 覆盖 + t54 CDP 形式闭合（三档 lhRatio 1.25/1.30/1.30） |
| 3 t22 三条修复实测闭合 | ✅ `#upZone` 单次 / `.rail-card` 播报一致 / 抽屉焦点回 `#menuBtn` |
| 4 t8 成果未回退 | ✅ 四处 trapFocus 逃出 0 / Esc 顺序 / aria-expanded / 三滑块 valuetext / `#pLyric` 可激活 |
| 5 品牌 SVG 渲染核闭合 | ✅ 渐变底板 / 竖线可见 / 圆点非 `#000` / 走 token / 零 error |
| 6 t5 遗留项逐条闭合 | ✅ §12.1 保持「未通过」并改写归因 |
| 7 结论绑定最终字节 | ✅ 36 文件字节数 + sha256，交付前复核未漂移 |

**本轮新发现（须报 captain 派单）**：

- **F-1** `#lySeek` 三档 22px 不达触达阈值（t41 规则 `.player input[type="range"]` 不覆盖 `#lyricsPage`）
- **F-2** `#sidePlaylists a` 219×24 不达 1280 档 32px（无 `min-height`）

**保持「未通过」**：

- **U-1** `probe_check.mjs` 端到端（归因已从「环境缺口」改为「Go 原生源优先 + 无 token 条目不探测的设计行为使断言不可满足」）

**`tingyu/` 零写入。**
