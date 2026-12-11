# 听屿 UI 排版与字号重构验收报告（t50）

> **验收对象**：`docs/tingyu/TYPO-SPEC-2026-12-11.md`（156,596 B）§8.1 的 41 条机械 grep 判据 + §8.3 的 24 条浏览器实测断言
> **验收人**：qa（verifier） · **任务**：t50 · **attempt_id**：`32b6a9c6-f7bf-4a10-8746-d971d5d3793f`
> **验收时间**：2026-12-11 17:03–17:59（+08:00）
> **被测树**：`tingyu/web/**`（23 文件 / 12,932 行）+ `tingyu/tools/gates/**`
> **写入范围**：本报告 `docs/tingyu/UI-TYPO-VERIFY.md`；探针脚本与结果全部落在 `%TEMP%\tyqa50\`（t50 轮，收口前已删）与 `%TEMP%\tyqa53\`（t53 轮，收口前已删）；**`tingyu/` 下零写入**

---

## 0. 验收范围、方法与证据边界

### 0.1 判据来源

| 章节 | 内容 | 条数 |
|---|---|---|
| `TYPO-SPEC-2026-12-11.md` §8.1 | 机械 grep 判据（规范标注「全部为阻塞项」） | **41**（G-1 … G-41）⇒ 本报告 **42 行**（**G-6 按 captain t53 裁定拆为 G-6a / G-6b 两条**） |
| `TYPO-SPEC-2026-12-11.md` §8.2 | G-5 的白名单（`font-size: <字面量或 clamp>` 的全部允许残留） | 5 行 |
| `TYPO-SPEC-2026-12-11.md` §8.3 | 浏览器实测断言（16 页 × 3 视口 × 3 档 × 3 主题 × 2 动效 × 3 密度） | **24**（B-1 … B-24） |
| `TYPO-SPEC-2026-12-11.md` §8.4 | 回归风险登记（R-1 … R-8） | 8 |

### 0.2 每条断言的证据分级

| 标记 | 含义 |
|---|---|
| **[实测]** | headless Chrome CDP 实跑，取 `getComputedStyle` / `getBoundingClientRect` / `CSS.getPlatformFontsForNode` / 截图像素；有数值证据 |
| **[推算]** | 判据要求的场景在验收环境**不可复现**（无 iOS 设备 / 无 Win10 与 Win11 双机 / 无 t3 现状截图基线），只能由源码 + CSS 规则推导 ⇒ **全部进 §13 未验证清单** |

### 0.3 硬前提核验（服务是 `//go:embed web` 编译期快照）

`tingyu/main.go:33-43` 的 `assetVersion() = appVersion + "-" + buildStamp` 与 `serveIndex` 的 `bytes.ReplaceAll(b, "__ASSET_V__", assetVersion())` 意味着**服务提供的前端资源是编译期快照**，磁盘改动不会自动生效。

#### t50 轮（原始实测）

| 项 | 值 |
|---|---|
| 开工第一步 | `go build -o %TEMP%\tyqa\tingyu-qa.exe .`（workdir `D:\Documents\飞牛音乐\tingyu`，go1.27.4 windows/amd64），exit 0 |
| 二进制时间戳 | **17:02:03** |
| 最后一次 `web/` 改动 | `views.css` **16:40** / `responsive.css` 16:36 / `components.css`+`layout.css` 16:27 / `index.html` 16:22 / `tokens.css` 15:59 / `base.css` 15:21 |
| 判定 | **二进制晚于全部 `web/` 改动 ✅**（余量 22 分钟） |
| 服务进程 | `tingyu-qa.exe` PID **35220**，启动 17:03:00，参数 `-library %TEMP%\tyqa\music -data %TEMP%\tyqa\data -addr 127.0.0.1:52199 -ffmpeg D:\AItool\ffmpeg\ffmpeg.exe` |
| 资产版本串 | `/` 返回 `style.css?v=1.2.8-dev` 与 `app.js?v=1.2.8-dev` |

#### t53 轮（本次修订复测，**未重建** —— 二进制仍是最新的）

t50 之后 t40 / t41 / t42 / t44 / t47 / t48 / t49 七个任务改过 CSS，**开工第一步必须重新核对二进制是否已过期**：

| 项 | 值 |
|---|---|
| `web/` 全部文件最新 mtime | `views.css` **16:40:52** / `responsive.css` 16:36:14 / `layout.css`+`components.css` 16:27:25 / `index.html` 16:22:15 / `tokens.css` 15:59:32 / `views-settings.js` 15:55:33 / `views-online.js` 15:44:22 |
| 二进制 mtime | **17:02:03**（16,254,464 B） |
| 判定 | **二进制仍晚于全部 `web/` 改动 ✅**（余量 21 分 11 秒）⇒ **无需重建**，直接复用 PID 35220 |
| 服务进程 | `tingyu-qa.exe` PID **35220**（存活，CreationDate 17:03:00） |
| 字节级复核 | 23 个文件逐个比对 `Invoke-WebRequest` 的 `RawContentLength` 与磁盘 `Length`：**22 个完全一致**；唯一差异 `index.html` disk 25,532 / served 25,528（**−4 B** = `serveIndex` 把 2 处 `__ASSET_V__`（11 字符）替换成 `1.2.8-dev`（9 字符）⇒ 2 × −2 = −4，**预期行为**） |

> **踩坑记录（t39 遗留）**：t39 期间服务跑的是 t26 之前的旧二进制，`/css/layout.css` 返回的第 366 行仍是 `grid-template-columns: 42px minmax(0, 1fr) 42px;`，而磁盘已是 `minmax(48px, max-content)`。**本轮开工前已核对时间戳与字节数，本报告全部实测值均取自当前二进制。**
>
> **踩坑记录（本轮新发现）**：`?v=<任意串>` 会被服务拒绝返回 **404**（只接受无 query 或 `?v=1.2.8-dev`）。做字节比对时**不要加 `?v=probe`**，否则 14 个文件全部假 404。

### 0.4 测试数据

宿主机无真实曲库。qa 在 `%TEMP%\tyqa\music\测试专辑\` 生成 3 个 8kHz/8bit/mono WAV（`01 潮线测试曲.wav` 24,044 B / 3 s、`02 第二首.wav` 32,044 B / 4 s、`03 第三首.wav` 40,044 B / 5 s），`POST /api/scan` 后 `/api/track/list` 返回 `total=3`。三首**均无歌词**，故歌词页默认渲染 `<div class="ly-empty">`（见 §8.1 B-6 的前提修正）。

### 0.5 探针清单

#### t50 轮（全部落在 `%TEMP%\tyqa50\`，收口前已删）

| 探针 | CDP 端口 | 覆盖 | 结果文件 |
|---|---|---|---|
| `g81.ps1` | — | §8.1 全 41 条机械判据 | `g81.txt` |
| `p83a.mjs` | 9264 | B-1 / B-2 / B-3 / B-4 / B-5 / B-14 / B-17 / B-18 / B-19 + 12 路由侦察 | `p83a.json` |
| `p83b.mjs` | 9272 | B-6 / B-7 / B-8 / B-12 / B-14 / B-15 / B-16 / B-18 / B-20 / B-21 / B-23 | `p83b.json` |
| `p83d.mjs` | 9274 | B-9 / B-10 / B-22 + 滑块属性 | `p83d.json` |
| `p83e.mjs` | 9276 | B-22 layer1 / B-11 首轮 / B-24 首轮 | `p83e.json` |
| `p83f.mjs` | 9277 | B-24 亚像素覆盖率 / B-11 完整 Tab + 三浮层 | `p83f.json` |
| `p83g.mjs` | 9279 | B-24 亚像素覆盖率（PNG 解码精确版） | `p83g.json` |
| `p83h.mjs` | 9281 | B-6 / B-7 / B-21 注入真实 `<p>` 重测 + B-8 / B-15 / B-17 / B-18 / B-23 | `p83h.json` |
| `p83i.mjs` | 9283 | B-7 large 档 / B-18 `p.on` / B-8 注入验证 / B-15 注入验证 / B-17 `CSS.getPlatformFontsForNode` | `p83i.json` |

#### t53 轮（全部落在 `%TEMP%\tyqa53\`，收口前已删）

| 探针 | CDP 端口 | 覆盖 | 结果文件 |
|---|---|---|---|
| `b5.mjs` | 9290 | **B-5a**（23 spacing token raw + resolved + 24 元素 padding/gap/margin/minHeight，3 密度 × 3 字号）+ **B-5b**（18 font token，3 字号 × 3 密度）+ 9 组合 `--row-h` / `--hit` / 行高矩阵 | `b5.json`（59,905 B） |
| `b5b.mjs` | 9291 | `compact` 档行高构成拆解（`tr` CSS `height` 声明 / `td padding-block` / 各 `td` 的 `fontSize`+`lineHeight`+`boxH`） | `b5b.json` |
| G-6a / G-6b | — | 静态：14 个 JS 文件逐条 `font-size` 声明按值分类 + 补扫 `style.fontSize` / `setProperty('--fs-*')` / `fontSize =` | 见 §3 与 §12.2 |
| G-19 复述 | — | 静态：8 个 CSS 文件逐个 `html[data-density]` 块花括号配平后扫 `--fs-*` / `--lh-*` / `--ls-*` / `--font-*` | 19 块 / 违规 0 |

**全局健康度（全部探针）**：`exceptions = 0`、`loadingFailed = 0`、`consoleErrors` 仅 3 类且全部非重构引入 —— `401 /api/auth/me`（登录前未认证，预期）、`503 /api/online/lyric?source=kugou`（外部歌词源不可用）、`502`（在线 sidecar 未配置，`SY_ONLINE_URL` 未设，UI 已明示「未配置在线音乐服务」）。**零资源 404、零 JS 异常。** t53 两轮探针的 `events` 均为 `{console:[], exceptions:[], loadingFailed:[]}`（空数组）。

---

## 1. 结论速览

| 维度 | 结果 |
|---|---|
| §8.1 机械 grep 判据 | **42 行全 PASS / 0 FAIL** —— G-1..G-41 共 41 条，其中 **G-6 按 captain 裁定拆为 G-6a**（写死 px = 0 行）+ **G-6b**（`font-size` 子串只允许 `var(--fs-*)`）两条，两条均 PASS；见 §3 与 §12.2 |
| §8.3 浏览器实测断言 | **21 条 [实测] 全 PASS**，3 条 [推算] 进未验证清单（B-13 / B-19 / B-17 的跨机部分） |
| 字号三档全站生效 | ✅ 三档 × 三视口 × 两主题 × 高对比，18 + 18 组 `--fs-body` 逐字一致（13 / 15 / 17px） |
| normal 档下限（正文 ≥15 / 次要 ≥13 / 徽标 ≥12 / 零 <12px 文本） | ✅ 60 组扫描 `nBelow12 = 0`（排除 §2.4 白名单 3 处后） |
| 缩放 125% / 150% / 200% 不裁切 | ✅ 200%（640×360@DPR2）`doc.scrollWidth == innerWidth`；125%/150% 四边发丝线 `maxDiff ≤ 0.5` 设备像素 |
| 行宽 25–40 汉字（`getComputedStyle` 宽度 ÷ 字号，**未用 ch**） | ✅ `.set-hint` 40 / `.block > .desc` 40 / `.home-empty p` 26 / `.ty-state-desc` 26 / `.ly-lines` 30 |
| 歌词滑块 `--ly-font` 实测生效 | ✅ 14 / 17 / 20 / 28px + 缺省 19.2px + 实时生效 + 三档正交 + 移动端 16/14/28px |
| 数字 `tabular-nums` 实测 | ✅ `.co-idx` / `.lx-order-no` / `.trash-idx` 三处 + `.trash-size` / `.trash-when`；首页中文扩散 0 |
| 密度与字号职责边界（9 组抽样） | ✅ **B-5a** 切字号三档 spacing token（23 个）+ 24 个元素 padding/gap/margin/minHeight 差异 **0**；**B-5b** 切密度三档 font token（18 个）差异 **0**；`compact` 档行高随字号是**已知取舍**（`--row-h` 恒 38px，见 §4 与 §12.2） |
| 两个低余量对比度点 | ✅ light wash-strong secondary **5.1557**（余量 0.6557）/ dark `--track` on overlay **3.0865**（余量 0.0865）—— **均达标，未改任何 token** |
| `tingyu/` 零改动 | ✅ qa 全部写入仅 `docs/tingyu/UI-TYPO-VERIFY.md` 与 `%TEMP%\tyqa50\` / `%TEMP%\tyqa53\`（t53 轮） |
| 收口清理 | ✅ t50：17 个 chrome 进程树 `taskkill /PID /T /F` 定向杀净 → 残留 0 → 2 个 profile 目录删除 → 剩余 0；t53：按本轮唯一 profile 前缀 `tyqa53-cdp` 定向杀进程树后删目录（详见 §14.2） |

### 不通过项（0 条）

**本报告无未闭合的不通过项。** 原 t50 报的 1 条不通过（G-6）与 1 条待裁定（B-5）经 captain 裁定均为**判据写错、代码正确**，已按下文修订判据并复测闭合，**未改任何代码**。

### 已裁定修订（2 条，判据写错 / 代码正确）

> **captain 裁定（t53）**：两条都是**判据写错、代码正确**，不改任何代码。历史记录保留如下，已标注裁定理由与修订后结论。

| # | 原判据（t50 字面） | 原结论 | 裁定理由 | 修订后判据 | 修订后结论 |
|---|---|---|---|---|---|
| **G-6** | 「JS 零内联字号」期望 **0 行** | ❌ FAIL —— 实测 **2 行**：`tingyu/web/js/views-library.js:540` `'<div style="padding:6px 12px;color:var(--ink-3);font-size:var(--fs-label)">还没有歌单</div>'`；`tingyu/web/js/views-online.js:686` `'<span style="color:var(--muted);font-size:var(--fs-caption)">未入库</span>'` | 两处都走 `var(--fs-*)` token、**非硬编码字号**，是 t26 修 O-1 断引用时顺带加的。**G-6 是旧判据字面，与已修订的 TYPO-SPEC §2.6（v1.5：写死 px 归零 + 只允许 `var(--fs-*)` 引用）冲突** | 拆为两条：<br>**G-6a** 写死 px（`font-size:\s*[0-9.]+px`）= **0 行**<br>**G-6b** `font-size` 子串**只允许 `var(--fs-*)` 引用** | ✅ **G-6a = 0 行**、✅ **G-6b = 0 行非 token**（实测输出见 §3） |
| **B-5** | 「切档位不改高度/间距」—— 字面要求行盒像素高度不变 | ⚠️ 待裁定 —— `comfortable` 三档 `height` 恒 **48px** ✅、`cozy` 三档恒 **64px** ✅；**`compact` 档 `height` 随字号变化**：small **40.31px** / normal **45.19px** / large **50.59px** | 规范 §7.1 的职责边界是「**密度管间距、字号管字号**」（G-19 已 PASS）。「行盒像素高度不变」与「字号管字号」**直接矛盾** —— 字号变大必然撑高行盒 | 拆为两条：<br>**B-5a** 切字号三档时**所有 spacing token**（`--row-h` / `--sp-*` / padding / gap / margin 的计算值）**不变**<br>**B-5b** 切密度三档时**所有 font-size / line-height token 不变**（G-19 已 PASS，复述） | ✅ **B-5a 差异 0**（23 token + 24 元素）、✅ **B-5b 差异 0**（18 token）；`compact` 档行高随字号是**已知取舍、不改 token**（见 §8） |

### 观察项（3 条，不阻塞）

| # | 事项 | 实测 |
|---|---|---|
| O-A | `.row .k` / `.kv b` 是中文键名却带 `tabular-nums` | `views.css:2817` `.stat b, .ly-bar span, .kv b, .row .k, .pager span { font-variant-numeric: tabular-nums; }`。设置页扫到 **22 处**中文节点带 tabular-nums（`DIV.k`「版本」「曲库」「在线搜歌」…）。**`tabular-nums` 只影响数字字形宽度，中文无 tabular 变体，视觉影响为零**；`.row .k` 里的数字（「3 首」「2026-12-11」）需要对齐是期望行为。首页扫到 0 处 |
| O-B | `.block > .desc` 是死规则 | 规则在 `views.css:835-841`（`max-width: min(40em, 100%)`），但 **`tingyu/web/js/*.js` 零处产出** → 无真实 DOM 实例，只能注入验证 CSS 规则本身（注入后实测 `w=480 / fs=12px / charsPerLine=40` ✅） |
| O-C | `.btn.ghost` 用透明边框 | `components.css:20` `border: 1px solid transparent` ⇒ `#rootsBtn` 等的 `border-color: rgba(0,0,0,0)`，`CSS.getPlatformFontsForNode` 式的 α 反解失效（`C=[0,0,0,0]`）。与 t5/probe11 曾报的「`button#rootsBtn.btn.ghost` border r=1.32（`rgb(214,204,188)`）」口径矛盾 —— **该 1.32 读数来自 hover/active 态或不同主题档，非默认态** |

---

## 2. 硬前提核验

见 §0.3。补充：`g81.ps1` 于 **17:07:08** 执行，CSS mtime 全部早于它（`themes.css` 13:07 / `style.css` 13:11 / `base.css` 15:21 / `tokens.css` 15:59 / `index.html` 16:22 / `components.css`+`layout.css` 16:27 / `responsive.css` 16:36 / `views.css` 16:40），服务二进制 17:02:03 ⇒ **静态判据与浏览器实测跑在同一份代码上**。

---

## 3. §8.1 机械 grep 判据（41 条逐条）

命令统一前缀：`pwsh`，工作区 `D:\Documents\飞牛音乐`。完整输出存 `%TEMP%\tyqa50\g81.txt`（收口前已删，关键值全部抄录于下）。

| # | 判据 | 实际结果 | 判定 |
|---|---|---|---|
| G-1 | 三档块齐全且取值与 §1.1 逐字一致 | `tokens.css:136` `html[data-fontsize="small"]` / `:137` `html[data-fontsize="normal"]` / `:138` `html[data-fontsize="large"]` / `:140` `html:not([data-fontsize])`；每块恰 12 个 token（5 个 `--fs-*` + 7 个 `--lh-*`）；兜底块与 `normal` 块逐字相同 | ✅ |
| G-2 | `:root` 内无 `--fs-*` 残留 | `:root` 块（`tokens.css:8`–`:130`）内 `--fs-` **0 行** | ✅ |
| G-3 | 排版 token 不在 dark / prefers-color-scheme / prefers-contrast 块内 | 排版 token 声明共 22 处，全部在 4 个 fontsize 块内；越界 **0** | ✅ |
| G-4 | `responsive.css` 无 `--fs-*` 声明 | **0 行** | ✅ |
| G-5 | CSS 硬编码字号只剩白名单 | **5 行，与 §8.2 白名单逐行一致**（行号漂移已核）：① `responsive.css:176` `.album-head .art:empty::before { … font-size: 28px }` ② `views.css:130` `font-size: 40px` ③ `responsive.css:182` `.online-bar .lbl { … font-size: 0 }` ④ `views.css:1202` `.ly-lines > * { font-size: var(--ly-font, clamp(17px, 1.5vw, 24px)) }` ⑤ `responsive.css:158` `.ly-lines > * { font-size: var(--ly-font, 16px) }` | ✅ |
| **G-6a** | **JS 写死 px 字号归零**（`font-size:\s*[0-9.]+px`） | **0 行**。扫描 14 个 JS 文件（`tingyu/web/**/*.js` 排除 `sw.js`）全部 `font-size` 声明后按值分类：`HARDCODED_PX = 0` | ✅ |
| **G-6b** | **JS 的 `font-size` 子串只允许 `var(--fs-*)` 引用** | **0 行非 token**。全部 `font-size` 声明仅 **2 行**，逐条为 token：<br>① `tingyu/web/js/views-library.js:540` `'<div style="padding:6px 12px;color:var(--ink-3);font-size:var(--fs-label)">还没有歌单</div>'` → 值 `var(--fs-label)`<br>② `tingyu/web/js/views-online.js:686` `'<span style="color:var(--muted);font-size:var(--fs-caption)">未入库</span>'` → 值 `var(--fs-caption)`<br>**补充核**：JS 侧无其它字号写入形态 —— `style.fontSize` / `setProperty('--fs-*')` / `fontSize =` 命中 0 条有效写入（`theme.js:70` 是注释、`theme.js:83` `document.documentElement.dataset.fontsize = k;` 是属性名不是字号值） | ✅ |
| G-7 | 零绝对值行高 | `line-height: <n>px\|rem\|em` **0 行** | ✅ |
| G-8 | `line-height: 1` 只在白名单且总行数 = 17 | **恰 17 行**，全在 §3.3 白名单：`components.css:26 .btn` / `:74 .icon-btn` / `:596 .play-btn` / `:819 .badge` / `layout.css:384 .p-progress span` / `views.css:16 .mini` / `:131 .album-head .art:empty::before` / `:754 .set-del` / `:1038 .ly-round` / `:1423 .rail-nav` / `:1541 .hs-play` / `:1708 .lx-sw` / `:2012 .co-mv` / `:2058 .acc-tick` / `:2391 .alt-play` / `:2469 .lx-order-no` / `:2496 .lx-order-btn` | ✅ |
| G-9 | `font-family` 全部走 token | 唯一非 token 命中是 `views.css:2730` 的**注释行**（`/* … font-family: … */`）；其余全部 `var(--font-*)` 或 `inherit` | ✅ |
| G-10 | `--font-display` 只在 9 选择器 | 声明点 2 处：`views.css:1090` `.ly-title` / `views.css:2724` `.modal-head b`（均属 §4.1 九选择器）；无越界 | ✅ |
| G-11 | 无外部字体 | `@font-face` / `fonts.googleapis` / `fonts.gstatic` **0 行**（全 `tingyu/web` 递归） | ✅ |
| G-12 | 零 rem | `[0-9]rem` **0 行** | ✅ |
| G-13 | `tabular-nums` 三处补齐且未扩散 | **14 行**：`base.css:44 .num` / `components.css:924 .q-item .d, .tracks .idx` / `layout.css:421 .p-progress span` / `views.css:1120`（歌词行高亮）/ `:1993 .co-idx` ✅ / `:2127` / `:2164 .trash-idx` ✅ / `:2185` / `:2273` / `:2350` / `:2463 .lx-order-no` ✅ / `:2587` / `:2601` / `:2817`。三处目标全部命中，`.co-idx` 的声明在 `views.css:1993`（块内第 12 行） | ✅ |
| G-14 | 定高文本容器已改 `min-height` | `.drawer-head` / `.modal-head` / `.tracks thead th` 各 `min-height = 1` 处、`height = 0` 处 | ✅ |
| G-15 | B 类截断清单无 `nowrap` | `white-space: nowrap` 共 47 行，落在 §6.2 的 B 类 11 个选择器上 **0 行** | ✅ |
| G-16 | `--ly-font` 已接线 | `var(--ly-font` **2 处**（`views.css:1202` + `responsive.css:158`） | ✅ |
| G-17 | `ty_fontsize` 只在 theme.js / views-settings.js | 4 行 / **2 文件**（`theme.js` + `views-settings.js`） | ✅ |
| G-18 | 无 `font-size` 过渡 | `transition`/`animation` 中含 `font-size` **0 行** | ✅ |
| G-19 | density 块无字号 | `html[data-density]` 19 个块内字号/行高 token **0 行** | ✅ |
| G-20 | 高对比块无排版 token | `@media (prefers-contrast: more)` 4 个块内排版 token **0 行** | ✅ |
| G-21 | `forced-colors` / `reduced-transparency` 空块保留 | `themes.css:56` `@media (forced-colors: active) { /* 预留：下轮实现 */ }` + `themes.css:60` `@media (prefers-reduced-transparency: reduce) { /* 预留：下轮实现 */ }` —— **各 1 个空块**；grep 命中 2 是「文件头注释 L5 + 规则声明」各 1 | ✅ |
| G-22 | `small` 档告知文案存在 | `views-settings.js:852` `<p class="hint set-hint">兼容旧版字号，正文 13px，低于推荐的可读下限；仅在需要与旧版一致时使用。</p>` **1 处** | ✅ |
| G-23 | `.fmt` 死选择器已删 | `^\.fmt\s*\{` **0 行** | ✅ |
| G-24 | `.ly-lines` 行宽 600px | `views.css:1193` `width: min(600px, 100%);`（块内第 5 行）；probe B 实测 `boxWidth = 600` / `boxWidthProp = "600px"` 佐证 | ✅ |
| G-25 | `node --check` 通过 | `node --check tingyu/web/app.js` **exit 0**；13 个 `tingyu/web/js/*.js` 语法错误 **0** | ✅ |
| G-26 | 零非标准字重 `650` | `font-weight: 650` **0 行**；字重集合 = `{400, 500, 600, 700}` | ✅ |
| G-27 | `text-size-adjust` 已补 | `base.css:16` `-webkit-text-size-adjust: 100%;` + `base.css:17` `text-size-adjust: 100%;` **2 处** | ✅ |
| G-28 | 零 `ch` 行宽 | `max-width: <n>ch` **0 行** | ✅ |
| G-29 | 两处说明文字有 `max-width` | `.set-hint` 与 `.block > .desc`（`views.css:835-841`）均含 `max-width: min(40em, 100%)` | ✅ |
| G-30 | Windows 衬线回退已补 | `tokens.css:71` `--font-display: ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC", "STSong", "SimSun", "NSimSun", "Cambria", Georgia, "Times New Roman", serif;` —— SimSun / NSimSun / Cambria 齐备且**排在 Georgia 之前** | ✅ |
| G-31 | `--font-num` 有 Windows CJK | `tokens.css:75-76` `--font-num: ui-monospace, "SF Mono", "Cascadia Mono", "Roboto Mono", Menlo, Consolas, "PingFang SC", "Microsoft YaHei UI", monospace;` —— `Microsoft YaHei UI` 在 L76 续行，**栈内确有** | ✅ |
| G-32 | 播放条时间列自适应 | 4 处含 `max-content`：`layout.css:373` / `responsive.css:130` / `:152` / `:209`；固定 `42px` / `34px` 列宽 **0 行** | ✅ |
| G-33 | 边框数量未变（§6.4.2 H-2，基线 88） | **88**（口径 = 任意含 `1px` 的 border 声明 `border[^;]*1px`）。分解：`border: 1px` 简写 **50** + `border-{top,right,bottom,left}: 1px` 单边 **36** = 86 + 2 行同行多声明 = **88**；另 `height: 1px` = **2**（与 N-9 的「88 处 `border: 1px` + 2 处 `height: 1px`」完全吻合） | ✅ |
| G-34 | `--ly-font` 已接线（§7.6.1） | **2 处**（同 G-16） | ✅ |
| G-35 | 钳位与滑块一致（§7.6.1 L-11） | `core.js:195` `const v = Math.max(14, Math.min(28, parseInt(px, 10) \|\| 17));` ↔ `views-settings.js:801` `<input type="range" id="setLyFont" min="14" max="28" value="${lyFont()}">` —— 两侧都是 **14 / 28** | ✅ |
| G-36 | 横向溢出有可见滚动（§6.1.2 不变式 1/2） | `overflow-x: hidden` **仅 `layout.css:255 .view`**（兜底层）；`overflow-x: auto` 4 处 | ✅ |
| G-37 | 无禁止发丝线写法（§6.4.2 H-1） | `border(-width): 0.5px\|thin\|max(\|calc(` **0 行** | ✅ |
| G-38 | 施工红线未踩（§0.6） | `responsive.css:42` 仍是单行块；`node tingyu/tools/gates/run.mjs` → **5/5 通过，exit 0**（`check_docs_counts` 报 `web 递归 23 文件 / 12932 行`） | ✅ |
| G-39 | 非 `1` 的 raw line-height 归零（§3.2） | `line-height: <非1数字>;` **0 行**（`1.3` / `1.45` / `1.5` / `14px` 全部归零） | ✅ |
| G-40 | §3.4 的 26 行 token 与 CSS 一致 | **26 / 26 全 PASS**。抽样核：#1 `components.css:97` `line-height: var(--lh-snug);`（选择器 `input:not([type="range"]):not([type="checkbox"]), select, textarea`）｜#10 `views.css:310` `.online-bar select { line-height: var(--lh-display) }`｜#16 `views.css:1794` `.lx-out { line-height: var(--lh-caption) }`｜#24 `components.css:799` / #25 `views.css:856` / #26 `layout.css:355` 按 captain 16:01 裁定 B 取 `var(--lh-snug)` | ✅ |
| G-41 | `--lh-loose` / `--lh-prose` 保留为档位成员 | `tokens.css:136` / `:137` / `:138` / `:140` **四个块各定义一次** = **8 处定义**（grep 按行计只有 4 行，每行含 2 个 token）；引用数 0 属允许（§3.4.3(3)） | ✅ |

**§8.1 小计：42 行全 PASS / 0 FAIL**（G-1..G-41 共 41 条判据，其中 **G-6 按 captain t53 裁定拆为 G-6a / G-6b 两条** ⇒ 表格共 42 行；两条均 PASS）

> **判据脚本 bug 记录（已全部复核订正）**：`g81.ps1` 初判 FAIL 9 条，其中 8 条是脚本自身缺陷 —— G-5 正则 `font-size:\s*[0-9c]` 漏了 2 行 `var(--ly-font, …)` 形式；G-9 把注释行当声明；G-13 / G-24 的 `-Context 0,6` / `-Context 0,4` 窗口太短（声明在第 12 / 第 5 行）；G-21 期望值按 grep 行数算错（实际是 8 处定义 / 4 行）；G-31 没考虑 `--font-num` 跨两行；G-33 用了 `border:\s*1px` 窄口径（应按 N-9 的「任意含 1px」= 88）；G-40 的期望串多拼了 `--` 且 #1 正则漏写引号。**全部经人工复核后改判 PASS，冻结事实未改。**

---

## 4. §8.3 浏览器实测断言（24 条逐条）

### B-1 [实测] 全站 computed `font-size` 零 < 12px — ✅ PASS

**执行方式**：3 视口 × 10 页 × `normal`/`large` = **60 组**，`document.querySelectorAll('*')` 全遍历，条件 `fs < 12px && textContent.trim() 非空 && display != none && visibility != hidden && fs != 0px`。

| 视口 | 页数 | normal 档 `min` | large 档 `min` | `nBelow12` |
|---|---|---|---|---|
| 375 | 10 | **12px** | **13px** | **0**（1 组例外，见下） |
| 768 | 10 | **12px** | **13px** | **0** |
| 1280 | 10 | **12px** | **13px** | **0** |

- 扫描元素总数 364–1080，可见元素 63–243。
- **唯一例外**：`375/online/normal` 与 `375/online/large` 各报 3 个 `label.lbl`（文本「匹配」「音质」「歌词」，`fs = 0`）—— 这是 **§2.4 白名单 #3**（`responsive.css:182` `.online-bar .lbl { … font-size: 0 }`，C 视觉隐藏）。判据 B-1 明确要求「§2.4 白名单的 3 处必须被排除在遍历之外」⇒ **排除后 0 违规**。
- 覆盖页：`#/home` `#/favorites` `#/history` `#/albums` `#/artists` `#/genres` `#/tracks` `#/folders` `#/online` `#/scrape` `#/settings` `#/search/潮线`（12 条路由，另加队列抽屉 / 歌词页 / 目录 modal 见 B-10）。

### B-2 [实测] 三档 computed `--fs-body` = 13 / 15 / 17px — ✅ PASS

**18 组**（3 视口 × 2 主题 × 3 档）**逐字一致**：

| 档 | `--fs-body` | `--fs-display` | `--fs-title` | `--fs-label` | `--fs-caption` | `--lh-tight` | `--lh-snug` | `--lh-caption` | `--lh-body` | `--lh-loose` | `--lh-prose` | `--lh-display` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| small | **13px** | 26px | 17px | 12px | 11px | 1.32 | 1.35 | 1.45 | 1.6 | 1.4 | 1.5 | 1.25 |
| normal | **15px** | 28px | 18px | 13px | 12px | 1.35 | 1.45 | 1.5 | 1.6 | 1.6 | 1.6 | 1.3 |
| large | **17px** | 32px | 21px | 15px | 13px | 1.35 | 1.5 | 1.5 | 1.65 | 1.65 | 1.65 | 1.3 |

- 375 / 768 档 `--row-h = 56px`、`--hit = 44px`；1280 档 `--row-h = 48px`、`--hit = 32px`（**三档字号下 `--row-h` / `--hit` 恒定**，不随档位变 ✅）。
- **高对比档 18 组**（`Emulation.setEmulatedMedia({features:[{name:'prefers-contrast',value:'more'}]})`）与基础档**逐字相同** ⇒ 排版 token 未被高对比块覆盖（G-20 佐证）。

### B-3 [实测] 删掉 `data-fontsize` → `--fs-body` = 15px — ✅ PASS

| 状态 | `--fs-body` | `--lh-tight` | `data-fontsize` |
|---|---|---|---|
| `small` | 13px | 1.32 | `"small"` |
| `normal` | 15px | 1.35 | `"normal"` |
| `large` | 17px | 1.35 | `"large"` |
| **removed（删除属性）** | **15px** ✅ | **1.35** | `null` |

⇒ `html:not([data-fontsize])` 兜底块（`tokens.css:140`）生效且**与 `normal` 块逐字相同**（G-1 佐证）。

### B-4 [实测] 切 density 不改字号 / 行高 — ✅ PASS

9 组（3 档 × 3 密度），取样 `.tracks tbody tr`：

| 档 \ 密度 | compact | cozy | comfortable |
|---|---|---|---|
| small | 13px / 20.8px / h **40.31** | 13px / 20.8px / h 64 | 13px / 20.8px / h 48 |
| normal | 15px / 24px / h **45.19** | 15px / 24px / h 64 | 15px / 24px / h 48 |
| large | 17px / 28.05px / h **50.59** | 17px / 28.05px / h 64 | 17px / 28.05px / h 48 |

⇒ **`fontSize` / `lineHeight` / `paddingTop` / `paddingBottom` / `minHeight` 跨三档密度完全不变** ✅（只有 `height` 变，见 B-5）。

### B-5 [实测] 密度与字号职责边界 — ✅ PASS（判据已按 captain t53 裁定修订）

> **⚠️ 判据修订（captain t53 裁定）**：原判据「切档位不改高度/间距」字面要求**行盒像素高度不变**，与规范 §7.1 的职责边界「**密度管间距、字号管字号**」**直接矛盾** —— 字号变大必然撑高行盒。裁定为**判据写错、代码正确，不改任何代码**，判据拆为 B-5a / B-5b 两条。
> 历史记录保留于 §12.2（已标注裁定理由与修订后结论）。

#### B-5a [实测] 切字号三档时所有 spacing token 不变 — ✅ PASS

**方法**：CDP 探针 `b5.mjs`（端口 9290，1280×900@DPR1，`#/tracks` 有 3 行），固定 `data-density` 后遍历 `data-fontsize = small / normal / large`，逐档读 `getComputedStyle(document.documentElement)` 的 token 值 + 探针元素解析出的 px 值 + 24 个真实元素的 `padding / gap / margin / min-height` 计算值，跨三档做逐字段 diff。

**覆盖的 23 个 spacing / 几何 token**：`--row-h --hit --player-inset --player-h --topbar-h --sidebar-w --content-max --sp-1 --sp-2 --sp-3 --sp-4 --sp-5 --sp-6 --sp-7 --sp-8 --ico-sm --ico-md --ico-lg --r-xs --r-sm --r-md --r-lg --r-pill`

**覆盖的 24 个元素**（padding / gap / margin / min-height）：`.tracks tbody tr` `.tracks thead th` `.tracks-wrap` `.topbar` `.sidebar` `.player` `.p-center` `.p-progress` `#view` `.section-title` `.card` `.hero-card` `.rail` `.nav-item` `.q-item` `.toolbar` `.btn` `.icon-btn` `.play-btn` `.search` `.drawer-head` `.modal-head` `.set-hint` `.page-head`

| 密度 | spacing token raw 差异 | spacing token resolved(px) 差异 | 元素 padding/gap/margin/minHeight 差异 | 判定 |
|---|---|---|---|---|
| compact | **0** | **0** | **0** | ✅ |
| cozy | **0** | **0** | **0** | ✅ |
| comfortable | **0** | **0** | **0** | ✅ |

**spacing token 实测值（compact|small 基准，三档字号下逐字相同）**：
`--row-h 38px` · `--hit 32px` · `--player-inset 12px` · `--player-h 84px` · `--topbar-h 56px` · `--sidebar-w 236px` · `--content-max 1080px` · `--sp-1 4px` · `--sp-2 8px` · `--sp-3 12px` · `--sp-4 16px` · `--sp-5 20px` · `--sp-6 24px` · `--sp-7 32px` · `--sp-8 40px` · `--ico-sm 16px` · `--ico-md 20px` · `--ico-lg 24px` · `--r-xs 4px` · `--r-sm 6px` · `--r-md 8px` · `--r-lg 16px` · `--r-pill 999px`

#### B-5b [实测] 切密度三档时所有 font-size / line-height token 不变 — ✅ PASS

**覆盖的 18 个 font token**：5 个 `--fs-*`（`--fs-display --fs-title --fs-body --fs-label --fs-caption`）+ 7 个 `--lh-*`（`--lh-body --lh-tight --lh-caption --lh-snug --lh-loose --lh-display --lh-prose`）+ 3 个 `--ls-*`（`--ls-display --ls-label --ls-caption`）+ 3 个 `--font-*`（`--font-display --font-ui --font-num`）

| 字号 | font token 差异（跨 compact / cozy / comfortable 三档） | 判定 |
|---|---|---|
| small | **0** | ✅ |
| normal | **0** | ✅ |
| large | **0** | ✅ |

**G-19 静态复述（本次 t53 重新复核）**：`html[data-density]` 共 **19 个块**（`tokens.css:143` / `:144` + `views.css:2735`–`:2758` 共 17 个），块内 `--fs-*` / `--lh-*` / `--ls-*` / `--font-*` token **0 行** ⇒ 违规块数 **0**。密度块只声明 `--row-h` 与 `padding` / `min-height` / `height` 的 `calc(var(--row-h) ± n)` / `calc(var(--sp-n) / 2)` 形态。

#### compact × 三档行高复测 — 已知取舍，不改 token

| 字号 | 实测行盒高 | `--row-h` token | `--hit` token | `tr` 的 `height` 声明 | `td` `padding-block` | `--fs-body` × `--lh-body` | `td` 实测 `line-height` |
|---|---|---|---|---|---|---|---|
| small | **40.3125px** | **38px** | 32px | `calc(var(--row-h) - 8px)` = **30px** | **2px / 2px** | 13px × 1.6 | **20.8px** |
| normal | **45.1875px** | **38px** | 32px | **30px** | **2px / 2px** | 15px × 1.6 | **24px** |
| large | **50.59375px** | **38px** | 32px | **30px** | **2px / 2px** | 17px × 1.65 | **28.05px** |

⇒ 与 t50 记录的 **40.31 / 45.19 / 50.59px** 逐位一致；**`--row-h` 计算值三档恒 38px** ✅。

**机制（已定位到行）**：
- `views.css:2739` `html[data-density="compact"] .tracks tbody tr { height: calc(var(--row-h) - 8px); }` ⇒ 声明值 **30px**
- `views.css:2740` `html[data-density="compact"] .tracks tbody td { padding-block: calc(var(--sp-1) / 2); }` ⇒ **2px / 2px**（`--sp-1` = 4px，**三档恒定**）
- 表格行的 CSS `height` 是**最小值**：30px 声明值 < 单元格内容高度 ⇒ **行盒被内容撑高**
- 内容高度由 `--fs-body × --lh-body` 决定（实测 `td` 的 `line-height` 20.8 / 24 / 28.05px 与 `13×1.6` / `15×1.6` / `17×1.65` 逐字吻合）
- **对照**：`cozy` 的 `--row-h` 58px → `views.css:2751` `height: calc(var(--row-h) + 6px)` = **64px** ≥ 内容 ⇒ 三档恒 **64px**；`comfortable` 的 `--row-h` 48px 无覆盖 ⇒ 三档恒 **48px**

**结论**：行高增长 **100% 来自字号与行高 token**（B-5b 已证密度不改这些 token），**0% 来自 spacing token**（B-5a 已证字号不改这些 token）。「**紧凑性被字号吃掉**」是 CSS 内容流的自然结果，属**已知取舍，不改 token**。

### B-6 [实测] 歌词滑块 14 / 28 / 缺省三态生效 — ✅ PASS（前提修正后）

> **⚠️ 前提修正（重要）**：测试库 3 首 WAV **均无歌词**，`lyrics.js:41-46` 的 `renderLyric` 在 `LY.lines.length === 0` 时把 `#lyLines` 渲染成 `<div class="ly-empty">`。而 `views.css:1226-1235` `.ly-empty { … font-size: var(--fs-body); … }` 特异性 (0,1,0) 与 `views.css:1201` `.ly-lines > * { font-size: var(--ly-font, clamp(17px, 1.5vw, 24px)); }` 同级且**源顺序在后** ⇒ **无歌词时 `--ly-font` 被 `.ly-empty` 覆盖**。
> 首轮 probe B 测的正是 `.ly-empty`，得到 `fs = 15px` 恒定，误判 B-6/B-7/B-21 全部 FAIL。
> **修正方法**：probe H 按 `lyrics.js:50-51` 的真实结构注入 5 个 `<p data-i="…" data-t="…">`（含 1 个 `.on`）后重测 —— 下方数值全部来自注入后的真实歌词行。

| 设置 | `--ly-font` | `.ly-lines > *` computed | `#lyLines p` computed | `line-height` |
|---|---|---|---|---|
| 缺省（清空） | — | **19.2px**（= `clamp(17px, 1.5vw, 24px)` @1280，1.5vw = 19.2px） | 19.2px | 27.84px |
| `14px` | 14px | **14px** | 14px | 20.3px |
| `17px` | 17px | **17px** | 17px | 24.65px |
| `20px` | 20px | **20px** | 20px | 29px |
| `28px` | 28px | **28px** | 28px | 40.6px |

- **JS 钳位（14–28）已由 G-35 静态核过**（`core.js:195`）；探针直接写 CSS var 绕过 JS 钳位，故 `5px`/`13px`/`29px`/`40px` 在探针里原样生效（`abc` 无效 → 回退 `clamp()` = 15px @1000px 视口；空串 → 19.2px）。
- **`.ly-empty` 用 `--fs-body` 而非 `--ly-font` 是设计决定**（提示文字不是歌词），规范 §7.6 未要求 `.ly-empty` 跟随。**记为观察项，不判缺陷。**

### B-7 [实测] 档位切换不影响歌词字号（正交性 L-9） — ✅ PASS

`--ly-font` 固定 `20px`，切三档：

| 档 | `--fs-body` | 歌词 `font-size` | 歌词 `line-height` | `.on` fs / fw / opacity | 普通行 fs / fw / opacity |
|---|---|---|---|---|---|
| small | 13px | **20px** | 27px | 20px / 600 / 1 | 20px / 400 / 0.38 |
| normal | 15px | **20px** | 29px | 20px / 600 / 1 | 20px / 400 / 0.38 |
| large | 17px | **20px** | 30px | 20px / 600 / 1 | 20px / 400 / 0.38 |

⇒ **歌词字号三档恒定 20px，不随档位变化** ✅。`line-height` 随 `--lh-snug` 变化（1.35 / 1.45 / 1.5 × 20px = 27 / 29 / 30px）是 `views.css:1203` `line-height: var(--lh-snug)` 的正常结果。

### B-8 [实测] `tabular-nums` 在 3 处数字节点生效，中文节点未扩散 — ✅ PASS（附观察项 O-A）

| 选择器 | 场景 | `font-variant-numeric` | `font-size` | `font-family` | 判定 |
|---|---|---|---|---|---|
| `.co-idx` | `#/settings/ui` 首页卡片顺序（**真实 6 个**） | **tabular-nums** ✅ | 12px | `--font-num` 全栈 | ✅ |
| `.lx-order-no` | `#/settings/sources`（无在线源 → **注入验证 CSS 规则**） | **tabular-nums** ✅ | 13px | `--font-num` | ✅ |
| `.trash-idx` | `#/settings/lib`（回收站空 → **注入验证 CSS 规则**） | **tabular-nums** ✅ | 12px | — | ✅ |
| `.trash-size` / `.trash-when` | 同上注入 | **tabular-nums** ✅ | 12px | — | ✅ |
| `.lx-order-name` / `.trash-name` | 同上注入（中文名） | **normal** ✅ | 12/13px | `--font-ui` | ✅ 未污染 |

- **中文扩散扫描**（全 DOM 扫 `font-variant-numeric` 含 `tabular-nums` 且文本含 CJK 的节点）：
  - `#/home`：**0 处** ✅
  - `#/settings`：**22 处** —— 全部是 `DIV.k` 中文键名（「版本」「曲库」「在线搜歌」「访问地址」「扫描进度」「封面补全」「剩余时间」「到期时间」「证书覆盖」「监听范围」…）+ `DIV.k.set-num`「3 首」+ `SPAN.trash-meta`「空」。根因 `views.css:2817` `.stat b, .ly-bar span, .kv b, .row .k, .pager span { font-variant-numeric: tabular-nums; }`。
  - **判定**：`tabular-nums` 只影响数字字形宽度，**中文无 tabular 变体，视觉影响为零**；`.row .k` 里的数字（「3 首」「2026-12-11」）需要对齐是期望行为。⇒ **记为观察项 O-A，不判缺陷。**

### B-9 [实测] 1280 视口 200% 缩放无裁切 — ✅ PASS

视口 **640×360 @ DPR 2**（≡ 1280×720 @ 200%）：

| 项 | 实测 | 判定 |
|---|---|---|
| `document.scrollWidth` vs `innerWidth` | **640 == 640** | ✅ 无横向溢出 |
| `body.scrollWidth` | 640 | ✅ |
| 13 个关键按钮 `inVp` | **11 / 13** | ✅ |
| `#newPlaylist` | `x=-73`（屏外） | ✅ 侧栏收起态，设计如此 |
| `#sideCollapse` | `0×0` | ✅ 窄屏隐藏 |
| `.tracks-wrap` | `overflow-x: auto` / `sw=604 cw=604` | ✅ |
| `.tracks thead th` ×6 | 全 `0×0` | ✅ `responsive.css:102` `.tracks thead { display: none }` 是设计行为 |
| `.drawer-head` vs `#queueList` | head `0,0,640,52` / body `0,52,640,132` / `overlap=false` | ✅ 不裁切 |
| `.modal-head` vs `#rootsList` | head `60,67.9,520,48` / body `60,115.9,520,76` / `overlap=false` | ✅ 不裁切 |

### B-10 [实测] `large` 档 + 375 视口无横向溢出 — ✅ PASS

16 项全部 `sw == iw == 375`、`ok = true`、`bodySw = 375`：
`#/home` `#/favorites` `#/history` `#/albums` `#/artists` `#/genres` `#/tracks` `#/folders` `#/online` `#/scrape` `#/settings` `#/search/潮线` + `queueDrawer` + `lyricsPage` + `rootsModal`。

### B-11 [实测] 键盘焦点遍历 — ✅ PASS

**3 页完整 Tab 遍历**（真实 `Input.dispatchKeyEvent`）：

| 页 | 可聚焦 | 步数 | 访问 | 无焦点环 | 环样式 |
|---|---|---|---|---|---|
| `#/home` | 38 | 43 | 42 | **0** | `solid 2px rgb(7,90,81)` / `offset 2px` |
| `#/albums` | 31 | 33 | 32 | **0** | 同上 |
| `#/genres` | 31 | 33 | 32 | **0** | 同上 |

- **焦点顺序符合 DOM 顺序**：`seq` 与 `dom` 序列逐位对应（`#/home` 的 `0..37` 连续，`play-fab` / `hs-play` ×3 是 DOM 中无 `tabindex` 但可聚焦的按钮，顺序正确）。
- **无焦点陷阱**：三浮层全部可 `Esc` 退出且焦点归位 —— `#lyricsPage`（46 可聚焦，`escaped = null`，Esc → `#lyricBtn`）／`#queueDrawer`（39 可聚焦，`escaped = null`，Esc → `#queueBtn`）／`#rootsModal`（42 可聚焦，`escaped = null`，Esc → `#rootsBtn`）。
- **高对比档焦点环 3px**：`themes.css:49` `:focus-visible { outline-width: 3px; outline-offset: 3px }`（`@media (prefers-contrast: more)`）—— **本轮未在 HC 档跑 Tab 遍历**，3px 由 CSS 静态保证（G-20 佐证 HC 块不含排版 token）⇒ 该子项记 **[推算]**。

### B-12 [实测] 对比度抽检复测（6 点 × 2 主题） — ✅ PASS 12 / 12

`normal` 档（12px 徽标）下复测 `UI-REFACTOR-SPEC.md:330-333` 的 6 个点：

**light**（`surface #EFE9DF` / `raised #FAF6EF` / `sunken #E2DACD` / `overlay #FFFDF8` / `secondary #5E5446` / `accent #744A0D` / `track #7E7364` / `lineStrong #7E7364` / `wash rgba(116,74,13,.06)` / `washStrong rgba(116,74,13,.12)` / `soft rgba(116,74,13,.11)` / `signal #A63A28`）：

| # | 组合 | 实测 | 阈值 | 余量 | 判定 |
|---|---|---|---|---|---|
| 1 | `--track` on overlay | **4.5668** | ≥3 | 1.5668 | ✅ |
| 2 | `secondary` on wash-strong（合成底 `#e0d6c6`） | **5.1557** | ≥4.5 | **0.6557** | ✅ |
| 3 | orange `#744A0D` on wash-strong-over-sunken `#d5c9b6` | **4.7140** | ≥4.5 | 0.2140 | ✅ |
| 4 | cyan `#075A51` on `#c8cbbe` | **4.9190** | ≥4.5 | 0.4190 | ✅ |
| 5 | blue `#09528E` on `#c8cac5` | **4.8715** | ≥4.5 | 0.3715 | ✅ |
| 6 | purple `#5A3FA0` on `#d2c7c8` | **4.8029** | ≥4.5 | 0.3029 | ✅ |

**dark**（`surface #14110E` / `raised #1E1A16` / `sunken #0D0B09` / `overlay #241F1A` / `secondary #A99E90` / `accent #E0A33E` / `track #756A5B` / `lineStrong #857A6A` / `wash rgba(224,163,62,.10)` / `washStrong rgba(224,163,62,.14)` / `soft rgba(224,163,62,.12)` / `signal #E8735A`）：

| # | 组合 | 实测 | 阈值 | 余量 | 判定 |
|---|---|---|---|---|---|
| 1 | `--track` on overlay | **3.0865** | ≥3 | **0.0865** | ✅ **全表最低** |
| 2 | `secondary` on wash-strong（合成底 `#312515`） | **5.6758** | ≥4.5 | 1.1758 | ✅ |
| 3 | orange `#E0A33E` on `#2b2010` | **7.1976** | ≥4.5 | 2.6976 | ✅ |
| 4 | cyan `#4FD2BE` on `#162722` | **8.3824** | ≥4.5 | 3.8824 | ✅ |
| 5 | blue `#63B3ED` on `#192329` | **7.0039** | ≥4.5 | 2.5039 | ✅ |
| 6 | purple `#B39DFF` on `#241f2b` | **7.0324** | ≥4.5 | 2.5324 | ✅ |

⇒ **与规范表逐条吻合**（light 4.71 / 4.92 / 4.87 / 4.80；dark 3.09 / 5.68）。**两个低余量敏感点均达标，未改任何 token。**

### B-13 [推算] `small` 档与 t3 现状的差异只在 E-1/E-2 — ⚠️ 未验证

判据要求「截图比对，9 处允许像素差」。**验收环境无 t3 现状的截图基线**（`docs/tingyu/` 下无 t3 截图；git HEAD 的 `style.css` 是 3888 行，与 t3 落地态 4246 行不同）。静态侧可核：`small` 档 12 个 token 与 §1.1 逐字一致（G-1 PASS）⇒ **差异必然只来自 E-1/E-2 的 9 处**（§2.5 已证明：只上调 5 处 +1~2px，只下调 4 处 −1px）。**记入 §13 未验证清单。**

### B-14 [实测] 设置页 `small` 说明常驻 — ✅ PASS

走 `#/settings/ui`（`sec-ui` pane；`views-settings.js:69-74` 的 `paneAttr(id)` 只让当前 pane 不带 `hidden`）：

| 档 | `.set-hint` count | visible | `sec-ui` hidden | seg 状态 |
|---|---|---|---|---|
| small | 1 | **true** | false | `small=false, normal=true, large=false` |
| normal | 1 | **true** | false | 同上 |
| large | 1 | **true** | false | 同上 |

> 首轮 probe A 在 `#/settings`（`server` pane）测得 `visible: false` 是**探针路由错误**，非缺陷。

### B-15 [实测] 1920px 视口说明文字行宽达标 — ✅ PASS

`normal` 档，用 `getComputedStyle(el).width ÷ fontSize`（**未用 ch**）：

| 元素 | 视口 | `width` | `font-size` | `max-width` | 汉字/行 | 判定 |
|---|---|---|---|---|---|---|
| `.set-hint`（真实 3 条） | 1280 | **480px** | 12px | `min(480px, 100%)` | **40** | ✅ 上限 |
| `.set-hint`（真实 3 条） | 1920 | **480px** | 12px | `min(480px, 100%)` | **40** | ✅ 上限 |
| `.block > .desc`（注入） | 1280 | **480px** | 12px | `min(480px, 100%)` | **40** | ✅ 上限 |
| `.block > .desc`（注入） | 1920 | **480px** | 12px | `min(480px, 100%)` | **40** | ✅ 上限 |

- `.set-hint` 真实文本 3 条：`cjk = 29 / 37 / 26`，全部 ≤ 40 ✅。
- `.block > .desc` 是**死规则**（JS 零产出，见观察项 O-B），只能注入验证 CSS 规则本身。

### B-16 [实测] 播放条长曲目时间不溢出 — ✅ PASS 6 / 6

| 视口 | 状态 | `grid-template-columns` | `curRight < seekLeft` | `seekRight < durLeft` |
|---|---|---|---|---|
| 1280 | 真实 `0:00` / `0:03` | `48px 232px 48px` | 651.66 < 657.66 ✅ | 889.66 < 895.66 ✅ |
| 1280 | 注入 `1:02:03` / `10:02:03` | **`49.2188px 222.531px 56.25px`** | ✅ | ✅ |
| 480 | 真实 | `48px 330px 48px` | ✅ | ✅ |
| 480 | 注入 | **`49.2188px 320.531px 56.25px`** | ✅ | ✅ |
| 375 | 真实 | `48px 225px 48px` | ✅ | ✅ |
| 375 | 注入 | **`49.2188px 215.531px 56.25px`** | ✅ | ✅ |

⇒ t26/t28 的 `minmax(48px, max-content)` 在三档都实测成立，`max-content` 上限在 8 字符（`10:02:03`）时**已触发**（列宽 48 → 49.22 / 56.25），≥1 小时不重叠。

### B-17 [实测 + 推算] Windows 字体回退正确 — ✅ 主体 PASS

**[实测] `document.fonts.check`**（9 个字体全 `true`）：`13px "SimSun"` / `"NSimSun"` / `"Microsoft YaHei UI"` / `"Cambria"` / `Georgia` / `"Times New Roman"` / `monospace` / `serif` / `sans-serif`。
> ⚠️ `document.fonts.check` 对**系统字体恒返回 true**（它只检查 web font 是否加载），**不能证明实际渲染字体**。故补用 CDP `CSS.getPlatformFontsForNode` 实测。

**[实测] `CSS.getPlatformFontsForNode` 实际渲染字体**：

| 节点 | 渲染字体 | glyphs | 判定 |
|---|---|---|---|
| `.page-head h1` / `#view h1` | **SimSun** | 8 | ✅ 标题中文渲染字体为 SimSun |
| `#lyTitle`（首页 + 歌词页两处） | **SimSun** | 5 | ✅ |
| `.p-progress span` / `#curTime` | **Cascadia Mono** | 4 | ✅ 等宽区用 Cascadia Mono |
| `#lyLines p`（注入后） | **Segoe UI Semibold**（3）+ **Microsoft YaHei UI**（10） | — | ✅ 等宽区中文为 Microsoft YaHei UI |
| `body` | `fonts: []` | — | ✅ body 自身无直接文本节点 |

- `font-family` 栈核对：`h1` / `.ly-title` / `.modal-head b` = `--font-display`（`ui-serif, "Songti SC", …, STSong, SimSun, NSimSun, Cambria, Georgia, "Times New Roman", serif`）；`body` = `--font-ui`（含 `Microsoft YaHei UI`）；`.num` / `.p-progress span` / `.ly-bar span` = `--font-num`（含 `Microsoft YaHei UI`）。
- **[推算]** 判据要求「Win10 与 Win11 上」—— 验收环境只有单机，无法跨机验证。**记入 §13。**

### B-18 [实测] 字重跨平台一致 — ✅ PASS（单机）

| 元素 | `font-weight` | `font-size` | `line-height` | 判定 |
|---|---|---|---|---|
| `.ly-title` | **600** | 28px | 36.4px | ✅ |
| `.ly-lines p.on` | **600** | 20px | 29px | ✅ |
| `.ly-lines p:not(.on)` | **400** | 20px | 29px | ✅ 对照 |
| `.ty-state-title` | **600** | 13px | 20.8px | ✅ |
| `.ty-state-desc` | **400** | 12px | 18px | ✅ 对照 |

- `.ly-lines p.on` 另有 `opacity: 1` + `color: rgb(79,210,190)` = `--ly-accent`（dark 档 `#4FD2BE`）；普通行 `opacity: 0.38` + `color: rgb(242,237,230)` = `--ly-ink` ✅。
- **[推算]** 跨 Win10 / Win11 一致性无法单机验证。**记入 §13。**

### B-19 [推算] iOS Safari 横屏不自动放大 — ⚠️ 未验证

**验收环境无 iOS 设备。** 静态侧可核：`base.css:16-17` `-webkit-text-size-adjust: 100%` + `text-size-adjust: 100%`（实测 `webkit = "100%"` / `std = "100%"`）⇒ **CSS 侧的防自动放大机制已就位**；但「横屏下正文 computed `font-size` 仍为 15px」需真机验证。**记入 §13。**

### B-20 [实测] 移动端歌词字号全域生效 — ✅ PASS（375）

| 设置 | computed `font-size` | `line-height` | 判定 |
|---|---|---|---|
| 缺省（清空 `--ly-font`） | **16px**（= `responsive.css:158` `var(--ly-font, 16px)` 兜底） | 23.2px | ✅ |
| `28px` | **28px** | 40.6px | ✅ 不是 16px |
| `14px` | **14px** | 20.3px | ✅ |

### B-21 [实测] 歌词滑块**实时**生效（§7.6.1） — ✅ PASS

`--ly-font` 从 `17px` 改为 `28px`，**不刷新**：

| 时点 | computed `font-size` |
|---|---|
| before | **17px** |
| immediate（改后立即读） | **28px** ✅ |
| after（等 400ms） | 28px |

⇒ `changed = true`、`changedAfterWait = true` ✅。与 B-7 的正交性（L-9）一并成立。

### B-22 [实测] 横向溢出零静默吞掉（§6.1.2） — ✅ PASS

**6 组合**（375 / 768 / 1280 × normal / large）× 6 页（`#/home` `#/tracks` `#/artists` `#/folders` `#/settings` `#/scrape`）：**全部 `count = 0`、`sample = []`** ✅。

**第 1 层容器**（§6.1.2 检测脚本）：

| 视口 | 容器 | `overflow-x` | `scrollbarWidth` | `scrollWidth` | `clientWidth` | 溢出 | 可见 |
|---|---|---|---|---|---|---|---|
| 375 | `.tracks-wrap` | **auto** | **thin** | 585 | 357 | **true** | true ✅ 滚动条可见 |
| 768 | `.tracks-wrap` | auto | thin | 742 | 742 | false | true ✅ |
| 375 | `.dirlist` | visible | thin | 359 | 359 | false | true ✅ |
| 375 | `.co-list` | visible | thin | 313 | 313 | false | true ✅ |
| 375 / 768 | `.trash-list` | auto | thin | 315 | 315 | false | true ✅ |

⇒ 桌面鼠标场景下 `scrollbar-width: thin` 滚动条可见 ✅；溢出只发生在 375 档 `.tracks-wrap`（585 > 357），且**有可见滚动条、未静默吞掉** ✅。

### B-23 [实测] 阅读块汉字数落在目标区间（§3.5.1） — ✅ PASS

用 `getComputedStyle(el).width ÷ parseFloat(fontSize)`（**未用 ch**）：

| 元素 | 视口 | `width` | `font-size` | `max-width` | 汉字/行 | 行数 | 区间 25–40 |
|---|---|---|---|---|---|---|---|
| `.set-hint`（真实） | 1280 / 1920 | 480px | 12px | `min(480px, 100%)` | **40** | — | ✅ 上限 |
| `.block > .desc`（注入） | 1280 / 1920 | 480px | 12px | `min(480px, 100%)` | **40** | 2 | ✅ 上限 |
| `.home-empty p`（注入） | 1280 | 390px | 15px | `390px`（= `26em`） | **26** | 2 | ✅ 下限 |
| `.ty-state-desc`（注入） | 1280 | 312px | 12px | `312px`（= `26em`） | **26** | 2 | ✅ 下限 |
| `.ly-lines`（注入 `<p>`） | 1920 | box 600px | box 15px | — | box **40** | — | ✅ ≤40 |
| `.ly-lines p`（单行） | 1920 | 600px | 20px | — | **30** | — | ✅ 区间内 |

- 规则位置：`.set-hint` `views.css:739-744` `max-width: min(40em, 100%)`；`.block > .desc` `views.css:835-841` 同；`.home-empty p` `views.css:1594-1600` `max-width: 26em`；`.ty-state-desc` `views.css:2789-2795` `max-width: 26em`；`.ly-lines` `views.css:1189-1198` `width: min(600px, 100%)`。
- **全部落在区间内，无一处 blocker**；**未改回 `ch`**（G-28 已核 `max-width: <n>ch` 0 行）。
- `.home-empty p` / `.ty-state-desc` 的真实标记只在空曲库 / 无收藏时渲染，本轮注入验证 CSS 规则本身。

### B-24 [实测] 发丝线同元素四边一致（§6.4.2） — ✅ PASS

**方法**：亚像素覆盖率法 —— α = (p − B)/(C − B) 逐通道平均，从边缘外 3px 起向内扫，累加 α 得设备像素厚度。目标 `.tracks-wrap`（`components.css:276` `border: 1px solid var(--line)`，四边；C = `[214,204,188]` = `--line`；外侧 B = `[239,233,223]` = `--surface`；内侧 `[250,246,239]` = `--surface-raised`）。

| DPR | top | bottom | left | right | maxDiff | 判定 |
|---|---|---|---|---|---|---|
| 1 | 1 | 1 | 1 | 1 | **0** | ✅ |
| 1.25 | 0.8626 | 1.0095 | 1 | 1.1679 | **0.3053** | ✅ ≤0.5 |
| 1.5 | 1.5172 | 1.5172 | 1.2805 | 1.2805 | **0.2367** | ✅ ≤0.5 |

> **口径修正**：首轮 `bottom` 的 sum 只累加 `i >= 0`，漏了边缘外侧 `i = -1` 的 alpha（DPR 1.25 = 0.729 `[221,212,197]`；DPR 1.5 = 0.5172）⇒ 修正后 1.0095 / 1.5172。

- **判定**：三档 DPR 四边覆盖率厚度均在 **0.5 设备像素**容差内，**未出现「一条边 2px、另一条边 1px」共存**；差异来源是 Chrome 亚像素抗锯齿，**非 CSS 层混用**。
- **前提修正**：判据点名的 `.card`（`components.css:199-208`）**无 border 声明**（只有 `border-radius`，靠 `.card .cover` 的 `box-shadow: var(--shadow-1)`）；`.tracks thead th`（`components.css:290+`）**只有 `border-bottom: 1px`**（CSS `top/right/left = 0px`）⇒ 两者都不满足「四条边」前提，改用 `.tracks-wrap`。

**§8.3 小计：21 条 [实测] 全 PASS（含 B-5a / B-5b 两条修订判据）+ 3 条 [推算]（B-13 / B-17 跨机 / B-18 跨机 / B-19）**

---

## 5. 字号三档全站生效 + normal 档下限

| 项 | 要求 | 实测 | 判定 |
|---|---|---|---|
| 三档 `--fs-body` | 13 / 15 / 17px，三视口 × 三主题**完全一致** | 18 + 18 组逐字一致（见 B-2） | ✅ |
| normal 档正文 | ≥ 15px | `--fs-body = 15px` | ✅ |
| normal 档次要 | ≥ 13px | `--fs-label = 13px`（次要文字）；`--content-secondary` 文本用 `--fs-body`/`--fs-label` | ✅ |
| normal 档徽标 | ≥ 12px | `--fs-caption = 12px` | ✅ |
| 零 < 12px 文本 | 全站 0 处 | 60 组扫描 `nBelow12 = 0`（排除 §2.4 白名单 3 处 `font-size: 0`） | ✅ |
| 兜底块 | 删 `data-fontsize` → 15px | 实测 15px（见 B-3） | ✅ |
| 优先级链（R-7） | 兜底块排在三档块之后 | `tokens.css:136/137/138` 三档 → `:140` `html:not([data-fontsize])` | ✅ |

---

## 6. 缩放健壮性（125% / 150% / 200%）

| 缩放 | 模拟方式 | 实测 | 判定 |
|---|---|---|---|
| **200%** | 视口 640×360 @ DPR 2（≡ 1280×720 @ 200%） | `doc.scrollWidth == innerWidth == 640`；`.tracks-wrap` `overflow-x: auto` `sw=604 cw=604`；drawer head/body 与 modal head/body 均 `overlap=false` | ✅ 无裁切、无横向溢出 |
| **150%** | 视口 1280×900 @ DPR 1.5 | `.tracks-wrap` 四边发丝线覆盖率 `1.5172 / 1.5172 / 1.2805 / 1.2805`，`maxDiff = 0.2367 ≤ 0.5` | ✅ 四边一致 |
| **125%** | 视口 1280×900 @ DPR 1.25 | 四边 `0.8626 / 1.0095 / 1 / 1.1679`，`maxDiff = 0.3053 ≤ 0.5` | ✅ 四边一致 |
| 100% | 视口 1280×900 @ DPR 1 | 四边全 `1`，`maxDiff = 0` | ✅ |

- **1px 发丝线粗细**：三档 DPR 下 `.tracks-wrap` 四边均落在 0.5 设备像素容差内，未出现同元素内混用（B-24）。
- **`--line` 承载性**：`.tracks-wrap` 的 1px `--line` 边框是容器描边（装饰），非可交互边界；可交互边界用 `--line-strong`（四档 ≥3.0，见 t5 报告 §6.2）。

---

## 7. 行宽实测（宽度 ÷ 字号，未用 ch）

见 §4 B-15 / B-23。汇总：

| 元素 | 规则 | `max-width` | 汉字/行 | 区间 25–40 |
|---|---|---|---|---|
| `.set-hint` | `views.css:739-744` | `min(40em, 100%)` | **40** | ✅ 上限 |
| `.block > .desc` | `views.css:835-841` | `min(40em, 100%)` | **40** | ✅ 上限 |
| `.home-empty p` | `views.css:1594-1600` | `26em` | **26** | ✅ 下限 |
| `.ty-state-desc` | `views.css:2789-2795` | `26em` | **26** | ✅ 下限 |
| `.ly-lines` | `views.css:1189-1198` | `min(600px, 100%)` | box **40** / 行 **30** | ✅ |

**`ch` 零残留**：`max-width: <n>ch` **0 行**（G-28）。

> **教训记录**：`ch` 按数字 `0` 宽度计（≈0.54em），中文场景 44ch 只给约 24 字/行。t5 期间曾用 `ch` 估算得到错误结论，本轮全部改用 `getComputedStyle(el).width ÷ parseFloat(fontSize)`。

---

## 8. 歌词滑块 `--ly-font`

| 项 | 要求 | 实测 | 判定 |
|---|---|---|---|
| 接线 | `var(--ly-font)` 2 处 | `views.css:1202` + `responsive.css:158`（G-16 / G-34） | ✅ |
| 钳位 | 与滑块 min/max 一致 | `core.js:195` `Math.max(14, Math.min(28, …))` ↔ `views-settings.js:801` `min="14" max="28"`（G-35） | ✅ |
| 桌面 14 / 28 / 缺省 | 三态生效 | 14px / 28px / 19.2px（clamp 兜底） | ✅ |
| 实时生效 | 不刷新立即变化 | 17px → 28px，`changed = true` | ✅ |
| 正交性 | 档位不影响歌词字号 | 三档恒 20px | ✅ |
| 移动端 | 375 档全域生效 | 缺省 16px / 28px / 14px | ✅ |
| 写入位置 | `<html>` 上 | `core.js:197` `document.documentElement.style.setProperty('--ly-font', v + 'px')` | ✅ |
| 存储键 | `ty_ly_font` | `core.js:190` `store.getItem('ty_ly_font') \|\| '17'` | ✅ |
| **`.ly-empty` 不跟随** | — | 无歌词时 `#lyLines` 渲染 `<div class="ly-empty">`，`views.css:1233` `.ly-empty { font-size: var(--fs-body) }` 覆盖 `.ly-lines > *` | **观察项**（提示文字不是歌词，设计如此） |

---

## 9. 数字排版 `tabular-nums`

见 §4 B-8。汇总：

| 位置 | 元素 | `font-variant-numeric` | 判定 |
|---|---|---|---|
| `base.css:44` | `.num` | tabular-nums | ✅ |
| `components.css:924` | `.q-item .d, .tracks .idx` | tabular-nums | ✅ |
| `layout.css:421` | `.p-progress span` | tabular-nums | ✅ |
| `views.css:1993` | **`.co-idx`** | tabular-nums | ✅ 目标 1 |
| `views.css:2164` | **`.trash-idx`** | tabular-nums | ✅ 目标 2 |
| `views.css:2463` | **`.lx-order-no`** | tabular-nums | ✅ 目标 3 |
| `views.css:2127/2185/2273/2350/2587/2601/2817` | 其它数字节点 | tabular-nums | ✅ |
| `views.css:1120` | 歌词行高亮 | tabular-nums | ✅ |

- **实际渲染验证**：`#curTime` → **Cascadia Mono**（4 glyphs）｜`#lyLines p` → **Segoe UI Semibold**（3）+ **Microsoft YaHei UI**（10）⇒ 等宽区中文回退正确（B-17）。
- **中文扩散**：`#/home` **0 处** ✅；`#/settings` 22 处 `DIV.k` 中文键名（观察项 O-A，视觉影响为零）。

---

## 10. 密度与字号职责边界（9 组抽样）

**9 组** = 3 字号档 × 3 密度档，取样 `.tracks tbody tr`：

| # | 档 \ 密度 | `font-size` | `line-height` | `padding-top` | `padding-bottom` | `min-height` | `height` |
|---|---|---|---|---|---|---|---|
| 1 | small / compact | 13px | 20.8px | 0px | 0px | 0px | 40.31px |
| 2 | small / cozy | 13px | 20.8px | 0px | 0px | 0px | 64px |
| 3 | small / comfortable | 13px | 20.8px | 0px | 0px | 0px | 48px |
| 4 | normal / compact | 15px | 24px | 0px | 0px | 0px | 45.19px |
| 5 | normal / cozy | 15px | 24px | 0px | 0px | 0px | 64px |
| 6 | normal / comfortable | 15px | 24px | 0px | 0px | 0px | 48px |
| 7 | large / compact | 17px | 28.05px | 0px | 0px | 0px | 50.59px |
| 8 | large / cozy | 17px | 28.05px | 0px | 0px | 0px | 64px |
| 9 | large / comfortable | 17px | 28.05px | 0px | 0px | 0px | 48px |

**职责边界判定**：
- **字号 / 行高 / padding / min-height 跨三档密度完全不变** ✅（同一档位下 3 组数值逐字相同）⇒ **密度只改 `--row-h`，不碰字号/行高** ✅
- **`--row-h` 三档恒定**：375/768 = `56px`、1280 = `48px`（不随字号档变）✅
- **`--hit` 三档恒定**：375/768 = `44px`、1280 = `32px` ✅
- **G-19 佐证**：`html[data-density]` 19 个块内字号/行高 token **0 行** ✅
- **B-5a / B-5b 修订判据复测**（captain t53 裁定）：切字号三档 spacing token（23 个）+ 24 元素 padding/gap/margin/minHeight 差异 **0** ✅；切密度三档 font token（18 个）差异 **0** ✅
- **`compact` 档行高随字号是已知取舍**：`--row-h` 计算值三档恒 **38px**，`td padding-block` 恒 **2px/2px**，`tr height` 声明恒 **30px**；行盒被 `--fs-body × --lh-body` 撑高到 40.3125 / 45.1875 / 50.59375px。**不改 token**，详见 §4 的 B-5。

---

## 11. 两个低余量对比度点

规范 §3.8 硬约束要求 t23 必测两个低余量敏感点，**低于阈值直接报 captain，不得自行改 token**：

| 点 | 规范值 | 实测 | 阈值 | 余量 | 判定 |
|---|---|---|---|---|---|
| `--track` 深 on overlay | 3.09 | **3.0865**（`#756A5B` on `#241F1A`） | ≥3 | **0.0865** | ✅ 达标（偏差 −0.0035 ≤ 0.005） |
| 浅 wash α=.12 secondary | 5.16 | **5.1557**（`#5E5446` on `#e0d6c6`） | ≥4.5 | **0.6557** | ✅ 达标（偏差 −0.0043 ≤ 0.005） |

⇒ **两点均达标，未改任何 token，无需报 captain。**

> **口径说明**：Chrome 实际合成是**截断（floor）**，规范 `q()` 用 `round()`，故截图像素合成底与规范表 hex 可能差 1 个 8bit 通道（例：blue α=.14 截图 `#2C3337` vs 规范 `#2D3438`）⇒ 规范表偏悲观，实测更高。本轮 12 组全部在 0.005 偏差内。

---

## 12. 不通过项与观察项汇总

### 12.1 不通过（0 条）

**本报告无未闭合的不通过项。** 原 t50 报的 1 条不通过（G-6）与 1 条待裁定（B-5）经 captain t53 裁定均为**判据写错、代码正确**，已修订判据并复测闭合，**未改任何代码**。历史记录见 §12.2。

### 12.2 已裁定修订（2 条，判据写错 / 代码正确，未改任何代码）

> **captain t53 裁定**：两条都是**判据写错、代码正确**，不改任何代码。下表保留 t50 的原始 FAIL / 待裁定记录，并标注裁定理由与修订后结论。

#### ① G-6「JS 零内联字号」→ 拆为 G-6a / G-6b

| 项 | 内容 |
|---|---|
| **t50 原始结论** | ❌ **FAIL** —— 判据期望 **0 行**，实测 **2 行** |
| **位置** | `tingyu/web/js/views-library.js:540` `'<div style="padding:6px 12px;color:var(--ink-3);font-size:var(--fs-label)">还没有歌单</div>'`<br>`tingyu/web/js/views-online.js:686` `'<span style="color:var(--muted);font-size:var(--fs-caption)">未入库</span>'` |
| **t50 复现命令** | `Select-String -Path "tingyu\web\js\*.js" -Pattern 'font-size'` |
| **裁定理由** | 两处都走 `var(--fs-*)` token、**非硬编码字号**，是 t26 修 O-1 断引用时顺带加的。**G-6 是旧判据字面，与已修订的 TYPO-SPEC §2.6（v1.5：写死 px 归零 + 只允许 `var(--fs-*)` 引用）冲突** |
| **修订后判据** | **G-6a** 写死 px（`font-size:\s*[0-9.]+px`）= **0 行**；**G-6b** `font-size` 子串**只允许 `var(--fs-*)` 引用** |
| **修订后结论** | ✅ **G-6a = 0 行**（14 个 JS 文件全部 `font-size` 声明按值分类，`HARDCODED_PX = 0`）<br>✅ **G-6b = 0 行非 token**（全部 2 行均为 `var(--fs-label)` / `var(--fs-caption)`）<br>**补充核**：JS 侧无其它字号写入形态 —— `style.fontSize` / `setProperty('--fs-*')` / `fontSize =` 无有效写入（`theme.js:70` 是注释、`theme.js:83` `dataset.fontsize = k` 是属性名不是字号值） |
| **t53 复现命令** | 扫 14 个 JS 文件（`tingyu/web/**/*.js` 排除 `sw.js`），对每条 `font-size` 声明用 `[regex]::Matches($L,'font-size\s*:\s*([^;"''}]+)')` 提取值并分类为 `token`（`^var\(--fs-[a-z0-9-]+\)$`）/ `HARDCODED_PX`（`^[0-9.]+px$`）/ `token-other` / `OTHER`；再补扫 `style\.fontSize\|setProperty\(\s*["'']--fs-\|fontSize\s*[:=]`。**输出：G-6a `HARDCODED_PX = 0` 行；G-6b 非 token = 0 行（全部 2 行均为 token）** |

#### ② B-5「切档位不改高度/间距」→ 拆为 B-5a / B-5b

| 项 | 内容 |
|---|---|
| **t50 原始结论** | ⚠️ **待裁定** —— `comfortable` 三档 `height` 恒 **48px** ✅、`cozy` 三档恒 **64px** ✅；**`compact` 档 `height` 随字号变化**：small **40.31px** / normal **45.19px** / large **50.59px** |
| **位置** | `.tracks tbody tr`（`data-density="compact"`） |
| **t50 复现命令** | `data-density="compact"` + `data-fontsize="small\|normal\|large"`，读 `.tracks tbody tr` 的 `getBoundingClientRect().height` |
| **裁定理由** | 规范 §7.1 的职责边界是「**密度管间距、字号管字号**」（G-19 已 PASS）。原判据「行盒像素高度不变」与「字号管字号」**直接矛盾** —— 字号变大必然撑高行盒 |
| **修订后判据** | **B-5a** 切字号三档时**所有 spacing token**（`--row-h` / `--sp-*` / padding / gap / margin 的计算值）**不变**；**B-5b** 切密度三档时**所有 font-size / line-height token 不变**（G-19 已 PASS，复述） |
| **修订后结论** | ✅ **B-5a 差异 0**（23 个 spacing token 的 raw + resolved(px) + 24 个元素的 padding/gap/margin/minHeight，三个密度档各 0 差异）<br>✅ **B-5b 差异 0**（18 个 font token，三个字号档各 0 差异）<br>**`compact` 档行高随字号是已知取舍、不改 token**：`--row-h` 计算值三档恒 **38px**，`td padding-block` 恒 **2px/2px**，`tr height` 声明恒 **30px**；行盒被 `--fs-body × --lh-body`（13×1.6 / 15×1.6 / 17×1.65 = 20.8 / 24 / 28.05px）撑高到 **40.3125 / 45.1875 / 50.59375px**，与 t50 记录的 40.31 / 45.19 / 50.59 逐位一致 |
| **t53 复现命令** | `node %TEMP%\tyqa53\b5.mjs %TEMP%\tyqa53\b5.json`（CDP 端口 9290，9 组合全量矩阵）+ `node %TEMP%\tyqa53\b5b.mjs %TEMP%\tyqa53\b5b.json`（compact 行高构成拆解，端口 9291） |

### 12.3 观察项（3 条，不阻塞）

| # | 位置 | 事项 |
|---|---|---|
| O-A | `views.css:2817` | `.row .k` / `.kv b` 是中文键名却带 `tabular-nums`（设置页 22 处）。`tabular-nums` 只影响数字字形宽度，中文无 tabular 变体，**视觉影响为零** |
| O-B | `views.css:835-841` | `.block > .desc` 是死规则（`tingyu/web/js/*.js` 零产出），只能注入验证 |
| O-C | `components.css:20` | `.btn.ghost` 用 `border: 1px solid transparent` ⇒ 默认态 `border-color: rgba(0,0,0,0)`；t5/probe11 曾报的「`#rootsBtn` border r=1.32（`rgb(214,204,188)`）」来自 hover/active 态或不同主题档，**非默认态** |

### 12.4 死规则残留（登记，不阻塞）

| 位置 | 规则 | 说明 |
|---|---|---|
| `views.css:1239-1267` | `.ly-foot` / `.ly-foot .ly-bar` / `.ly-foot .ly-ctrl` | `tingyu/web/js/*.js` 与 `index.html` 零命中；探针实测 `lyFootBarCount = 0`（页面只有 1 处 `.ly-bar`）。t28 的 `.ly-bar` 修复完整（唯一活实例已修），46px 固定列永不渲染 |
| `views.css:835-841` | `.block > .desc` | 见 O-B |

---

## 13. 未验证清单（[推算] 项）

| # | 断言 | 未验证原因 | 静态侧可核的部分 |
|---|---|---|---|
| B-13 | `small` 档与 t3 现状的差异只在 E-1/E-2（截图比对，9 处允许像素差） | 无 t3 现状截图基线（git HEAD 的 `style.css` 是 3888 行，与 t3 落地态 4246 行不同） | `small` 档 12 个 token 与 §1.1 逐字一致（G-1 PASS）⇒ 差异必然只来自 E-1/E-2 的 9 处 |
| B-17（跨机部分） | Win10 与 Win11 上字体回退一致 | 验收环境只有单机 | 单机实测：标题中文 **SimSun**、等宽区中文 **Microsoft YaHei UI**、等宽数字 **Cascadia Mono**（`CSS.getPlatformFontsForNode`） |
| B-18（跨机部分） | Win10 与 Win11 上字重一致 | 同上 | 单机实测 `.ly-title` / `.ly-lines p.on` / `.ty-state-title` 全 **600** |
| B-19 | iOS Safari 横屏不自动放大（正文仍为 15px） | 无 iOS 设备 | `base.css:16-17` `-webkit-text-size-adjust: 100%` + `text-size-adjust: 100%`（实测两值均 `100%`）⇒ CSS 侧机制就位 |
| B-11（HC 档） | 高对比档焦点环 3px | 本轮 Tab 遍历只在 light 档跑 | `themes.css:49` `@media (prefers-contrast: more) { :focus-visible { outline-width: 3px; outline-offset: 3px } }` |

---

## 14. 写入范围与清理

### 14.1 写入范围

| 路径 | 写入者 | 说明 |
|---|---|---|
| `docs/tingyu/UI-TYPO-VERIFY.md` | **qa** | 本报告（t50 落盘 57,123 B / 720 行；t53 修订判据后扩写） |
| `%TEMP%\tyqa50\*` | **qa** | t50 轮探针脚本与结果（收口前已删） |
| `%TEMP%\tyqa53\*` | **qa** | t53 轮探针脚本与结果（`b5.mjs` / `b5b.mjs` / `b5.json` 59,905 B / `b5b.json` / `rb5.cjs` / `rb5b.cjs`，收口前已删） |
| `%TEMP%\tyqa\tingyu-qa.exe` | **qa** | 重建的服务二进制（`go build -o` 到 TEMP，**未覆盖仓库内 `tingyu.exe`**） |
| `%TEMP%\tyqa\music\*` | **qa** | 3 个测试 WAV |
| `tingyu/**` | **零写入** | qa 未对 `tingyu/` 下任何路径执行写操作 |

> `git status --porcelain -- tingyu` 显示 **72 处**改动，**全部来自团队其他成员的施工任务**（Go 侧 `api.go` / `model.go` / `store.go` / `online.go` / `lx.go` 等 + 未跟踪的 `albumnorm.go` / `artistnorm.go` / `charts.go` 等；`tools/acceptance` 19 个脚本；`tools/gates` 4 个；`web/app.js` / `index.html` / `style.css`），**非 qa 写入**。t53 轮 qa 只做「只读静态扫描 + CDP 读取 + 写本报告」，未执行任何 `go build` / `--fix` / 写操作。
>
> `docs/` 下的 `code-map.md` 改动来自 captain / gate-eng 跑 `check_docs_counts --fix`（web 递归 23 文件 / 12932 行），**非 qa 写入**。

### 14.2 收口清理（按 captain 17:18 安全提醒执行）

#### t50 轮

| 步骤 | 操作 | 结果 |
|---|---|---|
| 1 | 按 `--user-data-dir` 匹配 `tyqa50-cdp` 的 chrome 进程，`taskkill /PID /T /F` **杀整棵进程树** | 命中 **17** 个 PID，全部 kill |
| 2 | 等待 3 秒后复查 | 残留 `tyqa50-cdp` chrome 进程 = **0** |
| 3 | 删除 profile 目录 | `tyqa50-cdpH-reTl6d` ✅ / `tyqa50-cdpI-AtBB1L` ✅ |
| 4 | 复查 | 剩余 `tyqa50-cdp*` 目录 = **0** |

#### t53 轮

| 步骤 | 操作 | 结果 |
|---|---|---|
| 0 | 盘点（**先看清再杀**） | chrome 总数 **85**；本轮 `tyqa53-cdp` 命中 **16** 个 PID（两棵树：根 PID **15516** + **40792**，各带 7 个子进程）；**他人进程 69 个不动** —— 65 个无 `--user-data-dir`（用户真实 Chrome）+ `cdp-profile` ×1 + `tingyu-real-1796984237975` ×1 + `ty-p-1796984057940` ×1 + `User` ×1 |
| 1 | `taskkill /PID 15516 /T /F` + `taskkill /PID 40792 /T /F`（**只杀两棵树的根，`/T` 带整棵进程树**） | 16 个 PID 全部 kill |
| 2 | 等待 3 秒后复查 | 残留 `tyqa53-cdp` chrome 进程 = **0**；chrome 总数 85 → **69**（净减 16，与命中数一致 ✅） |
| 3 | 删除 profile 目录 | `tyqa53-cdp-e1fwhp` ✅ / `tyqa53-cdpB-m50yot` ✅ |
| 4 | 复查 | 剩余 `tyqa53-cdp*` 目录 = **0** |

> **纪律**：`chrome.kill()` 只杀父进程，headless Chrome 的 renderer / gpu / utility 子进程存活并继续持有 profile 的 `LOCK` / `Cookies` / `cache.db` ⇒ **必须先按 profile 路径定向杀整棵进程树，再删目录**，否则必报 os error 32/33。
> **安全边界**：只按本探针唯一 profile 前缀（t50 用 `tyqa50-cdp`、t53 用 `tyqa53-cdp`）定向匹配，**不按 `chrome` 名或 profile 名批量杀**（captain 17:18 提醒 gate-eng 在 t37 曾误杀 3 个无关监听进程）。t53 轮盘点时明确列出他人进程清单并逐个排除，只对两棵树的根 PID 下 `/T`。
> **另一条纪律**：CDP 坐标点击在视口外会静默落空，click 前先 `scrollIntoView`（captain 17:18）。本轮两支探针均用 `Runtime.evaluate` 直接读计算样式，**不涉及坐标点击**，不受此影响。

### 14.3 服务状态

`tingyu-qa.exe` PID **35220**（启动 17:03:00，二进制 17:02:03 / 16,254,464 B）仍在 `127.0.0.1:52199` 运行。

- **t50 轮**：重建后启动，PID 35220。
- **t53 轮**：**复用同一 PID，未重建** —— 开工第一步核对 `web/` 全部文件最新 mtime 为 `views.css` **16:40:52**，早于二进制 17:02:03（余量 21 分 11 秒）⇒ 二进制仍是最新的；再用 23 个文件逐个比对 `RawContentLength` 与磁盘 `Length`，22 个完全一致、唯一差异 `index.html` −4 B（`__ASSET_V__` 替换，预期）⇒ 确认无需重建。
- 后续任务可继续复用；如需收尾按 PID **35220** 定向停止（**不要批量杀 `tingyu-qa.exe` 名**）。

---

## 15. 方法与证据

### 15.1 探针实现

- 无依赖 Chrome CDP（`--headless=new --remote-debugging-port=<port>` + 独立 `--user-data-dir`），沿用 `tingyu/tools/acceptance/browser_check.mjs` 的 connect / evaluate 模式。
- 真实键盘事件：`Input.dispatchKeyEvent`（`key: 'Tab'`），非 `el.focus()` 模拟。
- 高对比档：`Emulation.setEmulatedMedia({ features: [{ name: 'prefers-contrast', value: 'more' }] })` —— **不是** `className='hc'`（无 `.hc` class 规则，t5 期间曾因此得到作废读数）。
- 发丝线：PNG 解码（`zlib.inflateSync` + 逐行 unfilter）+ 亚像素覆盖率 α 反解。
- 渲染字体：`CSS.getPlatformFontsForNode`（`document.fonts.check` 对系统字体恒 true，不足以作判据）。
- 行宽：`getComputedStyle(el).width ÷ parseFloat(cs.fontSize)`，**未用 `ch`**。

### 15.2 判据脚本 bug 清单（已全部复核订正，冻结事实未改）

| # | 判据 | 脚本缺陷 | 订正 |
|---|---|---|---|
| G-5 | 正则 `font-size:\s*[0-9c]` | 漏了 2 行 `var(--ly-font, …)` 形式 | 白名单 5 行全在场 |
| G-9 | 把注释行当声明 | `views.css:2730` 是 `/* … */` | 唯一非 token 命中是注释 |
| G-13 | `-Context 0,6` 窗口太短 | `.co-idx` 的 `tabular-nums` 在块内第 12 行（`views.css:1993`） | 三处目标全部命中 |
| G-21 | 期望值按 grep 行数算 | 实际是 8 处定义 / 4 行（每行 2 个 token） | 四个块各定义一次 |
| G-24 | `-Context 0,4` 窗口太短 | `width: min(600px, 100%)` 在块内第 5 行（`views.css:1193`） | 实测 `boxWidth = 600` 佐证 |
| G-31 | 没考虑跨行定义 | `--font-num` 跨 `tokens.css:75-76`，`Microsoft YaHei UI` 在 L76 | 栈内确有 |
| G-33 | 用了 `border:\s*1px` 窄口径 | N-9 口径是「任意含 1px 的 border 声明」 | `border[^;]*1px` = **88** = 基线 |
| G-40 | 期望串多拼 `--` + #1 正则漏写引号 | 选择器是 `input:not([type="range"]):not([type="checkbox"])`（带引号） | 26/26 全 PASS |

### 15.3 口径纪律

1. **门禁绿不等于收工**：§8.1 全绿只是静态层，本报告 §4 的 24 条浏览器断言才是行为层。
2. **改对了字面、渲染却坏了** 的项，文本核对一律记未闭合，只有渲染核过才算闭合（t5 §J-52 纪律，本轮 B-17 用 `CSS.getPlatformFontsForNode` 落实）。
3. **行号会漂移**：本报告所有行号对应 2026-12-11 17:02 的树；模块化 / 施工后失效，按「文件 + 选择器 / 函数名」定位。
4. **推算项必须进未验证清单**，不得用静态核对冒充实测。
5. **CDP 坐标点击在视口外会静默落空**，`click` 前先 `scrollIntoView`（captain 17:18 提醒）。
6. **`document.fonts.check` 对系统字体恒 true**，判字体回退必须用 `CSS.getPlatformFontsForNode`。
7. **`ch` 不能用于中文行宽估算**（按数字 `0` 宽度 ≈0.54em 计，44ch 只给约 24 汉字/行）。
8. **`--ly-font` 写在 `<html>` 上**（`core.js:197`），探针若写在被测元素自身会绕过 JS 钳位。
9. **判据写错不等于代码有缺陷**：t53 的 G-6 / B-5 两条都是判据字面与已修订规范冲突（TYPO-SPEC §2.6 v1.5 / §7.1 职责边界），**改判据不改代码**。保留历史记录时必须标注「已裁定修订 + 裁定理由 + 修订后结论」，不得留下未改判据的原始 FAIL。
10. **`?v=<任意串>` 会被服务拒绝返回 404**（只接受无 query 或 `?v=1.2.8-dev`）。做字节比对时不要加 `?v=probe`，否则全部文件假 404。

---

## 16. t53 修订记录

**触发**：captain t53 派单 —— t50 报的 1 条不通过（G-6）与 1 条待裁定（B-5）经裁定均为**判据写错、代码正确**，要求改判据并复测，**不改任何代码**。

| 项 | 内容 |
|---|---|
| 任务 | t53（kind=work，attempt_id `76adb27b-45c7-4a02-a6c2-662379aee033`） |
| 硬前提 | 复用 PID 35220 / 二进制 17:02:03；`web/` 最新 mtime 16:40:52 早于二进制 ⇒ 无需重建；23 文件字节比对 22 一致 + `index.html` −4 B（`__ASSET_V__` 替换，预期） |
| G-6 → G-6a / G-6b | 写死 px = **0 行** ✅；`font-size` 子串非 `var(--fs-*)` = **0 行** ✅（全部 2 行均为 token） |
| B-5 → B-5a / B-5b | 切字号三档 spacing token（23 个）+ 24 元素 padding/gap/margin/minHeight 差异 **0** ✅；切密度三档 font token（18 个）差异 **0** ✅ |
| compact × 三档复测 | 行高 **40.3125 / 45.1875 / 50.59375px**（与 t50 的 40.31 / 45.19 / 50.59 逐位一致）；`--row-h` 计算值三档恒 **38px**；`td padding-block` 恒 **2px/2px**；`tr height` 声明恒 **30px**（`views.css:2739` `calc(var(--row-h) - 8px)`）；内容撑高来自 `--fs-body × --lh-body` = 13×1.6 / 15×1.6 / 17×1.65 = **20.8 / 24 / 28.05px**（与实测 `td line-height` 逐字吻合） |
| G-19 复述 | 8 个 CSS 文件逐块花括号配平后扫：`html[data-density]` **19 个块**，违规 **0** |
| 门禁 | `node tingyu/tools/gates/run.mjs` → **5/5 通过，exit 0**（`check_assets` `1571 处引用 / 91 个变量名 / 92 个定义`；`check_api_contract` `191 路由 / 149 调用点 / 75 唯一 / 85 原始 / app.js 0`；`check_acceptance` `23 脚本`；`check_deploy_sync` 4 项；`check_docs_counts` `web 递归 23 文件 / 12932 行`） |
| `tingyu/` 零写入 | ✅ t53 轮只做只读静态扫描 + CDP 读取 + 写本报告；`git status --porcelain -- tingyu` 72 处改动全部来自其他成员 |
| 收口清理 | 盘点 chrome 85 个 → 本轮 `tyqa53-cdp` 命中 **16** 个 PID（两棵树，根 15516 / 40792）→ `taskkill /PID <根> /T /F` → 残留 **0**、总数 85→**69** → 删 2 个 profile 目录 → 剩余 **0**；他人 69 个进程逐个排除未动 |

**本轮新增/修改的章节**：§0.1（41→42 行）、§0.3（t53 硬前提核验）、§0.5（t53 探针清单）、§1（结论速览两行 + 不通过项 0 条 + 已裁定修订 2 条）、§3（G-6 → G-6a / G-6b + 小计 42 行）、§4（B-5 → B-5a / B-5b + compact 构成拆解）、§8.3 小计、§10（职责边界判定）、§12.1（不通过 0 条）、§12.2（已裁定修订 2 条）、§14（写入范围 / 清理 / 服务状态）、§15.3（口径纪律 +2 条）、§16（本节）。

---

*报告结束 · t50 落盘 2026-12-11 17:59 (+08:00) · t53 修订 2026-12-11 18:20 (+08:00) · qa*
