# 听屿 UI 重构验收报告（t5）

> **本结论仅覆盖 t21/t22/t23 落地前的树，最终结论以 t24 为准。**
>
> 本报告绑定的字节会在 t19/t20/t21/t22/t23/t25–t31 落地后漂移，t11/t13 的评审已因字节漂移被降级为非阻塞——本轮不重演。t24 需在最终字节上重新执行全部检查项。

> **✅ BLOCKER 已闭合**：`#/settings` 整页崩溃（`fontSize is not defined`）由 **t36** 修复，qa 于 16:09 CDP 复测 **9/9 全通过** —— 整页不再崩（`broken=false`）、零 console error、零 HTTP ≥400、字号三档切换（small 13px / normal 15px / large 17px）与刷新后持久化正常、另四组 radiogroup 正常。见 §7.4.2。
>
> **✅ t40 已 CDP 复测闭合**：§6.2.1 `.rail-nav` 边界与 §6.2.2 高对比档 `--line` 由 t40 修复，qa 于 16:12 CDP 实测与 css-eng 静态复算**最大偏差 0.0004**（captain 容差 0.02）。四档 border vs 父 bg 全部 ≥3:1；hc 两档 `--line` 最坏 2.295 / 2.3665（≥2:1）且与 `--line-strong` 取值不同。见 §6.2.1 / §6.2.2。
>
> **裁定已全部落地**：§5.7 的 4 项待裁定（`#themeBtn` aria-label / localStorage 34 键 / `tyBrandG` / `#plBox` 幻影）captain 已于 15:49 裁定，转 t37 / t38 执行，见 §5.7.9。
>
> **仍不判绿（captain 指示）**：排版与字号（§8.1，t23 待跑）、`#upZone` 双触发 / `.rail-card` 语义 / 抽屉焦点（§8.2，t24 判定）、t41 触达修复（t24 复测）、t42 行高归零（t24 复测）。

> **✅ t39 收口（16:50，绑定 t44/t47/t48/t49 落地后的最终字节）**：11 导航路由 + 搜索路由**全部 `broken=false`**、P0-1 `#rootsModal` 空格/Enter/Esc **三项全通过**、P0-3 aria **全通过**、`#themeBtn` 三态 **8/8 判据通过**、设置页五组 seg **点击 / 方向键 / 持久化 3/3 全通过**。见 **§13**。
>
> **✅ captain 16:42 交办的 t23 重测项已实测（同一探针）**：t49 `.section-title h2` / `.hero-card .hero-t` 的 computed `line-height` = **1.25 / 1.30 / 1.30**（small/normal/large，**与 css-eng 期望值逐档一致**）、`font-family` = `--font-display`、`letter-spacing` = `--ls-display`；t48 `.pl-meta h1` `font-size` = **26 / 28 / 32px**、`font-weight` **600**、`font-family` = `--font-display`；t47 `--player-h` 375×667 **160px / 占视口 23.99%**、768×1024 **160px / 15.63%**（与 css-eng 静态推算 24.0% / 15.6% 一致），三档 `docOverflowX/Y = 0`。见 **§13.5 / §13.6**。

| 项 | 值 |
|---|---|
| 验收任务 | t5（UI 重构全量验收：门禁 + 契约核对 + 浏览器实测） |
| 验收人 | qa |
| 绑定字节时间 | 2026-12-11 **16:11:04 +08:00**（t36 + t40 落地后重新取样） |
| 实测时间窗 | 2026-12-11 15:05:24 – 15:33:05 +08:00 |
| 补测时间窗 | 2026-12-11 15:42:30 – 16:13:12 +08:00（probe20 / 21 / 22 / 23） |
| 服务 | `tingyu-qa`（**PID 5468**，16:06:49 重建以带上 t36 修复）监听 `127.0.0.1:52199` |
| 浏览器 | Chrome headless + CDP（Node 内置 `WebSocket` 直连，**非** `mcp__wincu__*`）—— 启动方式见 §10.1.1 |
| 写权限 | 本报告 + `docs/tingyu/DESIGN.md`（合同第 7 条漂移同步，16:26 全量重写）；**`tingyu/` 下零改动**（唯一例外是按合同第 1 条跑 `check_docs_counts --fix`，它只改 `docs/tingyu/code-map.md` 一行计数块） |
| 仓库污染 | `_qa_chrome*` / `tyqa-cdp*` 进程与目录**残留 0**（15:50 清理，命令见 §10.1.2） |

## 0. 绑定字节

`tingyu/web` 递归 `*.js` / `*.css` / `*.html`（不含 `sw.js`、不含 `_` 前缀临时探针）共 **23 个文件**。

> **本节为 t39 收口取样，时间 2026-12-11 16:45:52 +08:00**（t44 / t47 / t48 / t49 全部落地后）。t5 首轮取样（15:25:36）与 16:11:04 取样的历史值见 §0.1。
>
> **⚠️ 服务二进制必须与本表一致**：`tingyu/main.go:50` 是 `//go:embed web`，改了 `web/` 必须重新 `go build`。qa 于 16:46:36 重建（**PID 11488**），重建前服务供的是 **pre-t49 的 `views.css`**（served 2,811 行 / 73,225 B vs 磁盘 2,817 行 / 73,633 B），t49 的 `views.css:2729-2732` 未生效。重建后 23 个资源**逐字节一致**（`index.html` 的 4 字节差是 `__ASSET_V__` → `1.2.8-dev` 替换，2 处 × 2 字节）。

| 文件 | 字节 | sha256 前 16 位 |
|---|---:|---|
| `app.js` | 4,383 | `1C2ACD805F3F2B0F` ⟂ |
| `style.css` | 488 | `40ACD79FB2EDA4AC` ⟂ |
| `index.html` | 25,532 | `6A89E49FC4AA7FEA` |
| `css/base.css` | 4,246 | `04C26DA6D4A35E91` ⟂ |
| `css/components.css` | 25,651 | `A9B246841FA020D2` |
| `css/layout.css` | 12,353 | `8601BA58105EEAE2` |
| `css/responsive.css` | 18,040 | `E65DF7991C33E5F9` |
| `css/themes.css` | 3,115 | `433F00869180743F` ⟂ |
| `css/tokens.css` | 13,763 | `66BAD5D7D9A476A2` ⟂ |
| `css/views.css` | 73,633 | `20FEEB76DBA70935` |
| `js/auth.js` | 1,817 | `DA41F392BF90D0EA` ⟂ |
| `js/core.js` | 22,025 | `AC235B5BF9DF975C` ⟂ |
| `js/lyrics.js` | 14,564 | `892A62F71CF9A82B` ⟂ |
| `js/player.js` | 15,654 | `34C4650FD2748410` ⟂ |
| `js/queue.js` | 3,996 | `8BD945A6287B061F` ⟂ |
| `js/roots.js` | 2,780 | `352CCB73CBB73449` ⟂ |
| `js/router.js` | 22,245 | `B72CB925FEA5C8E0` ⟂ |
| `js/theme.js` | 9,912 | `FC1B038F988CA79F` ⟂ |
| `js/tracks.js` | 5,661 | `7B51CBA3BC71C7BC` ⟂ |
| `js/views-library.js` | 28,781 | `27562483D8B297E2` ⟂ |
| `js/views-online.js` | 87,761 | `BC6D293C2B5A368A` ⟂ |
| `js/views-scrape.js` | 22,843 | `E107BC8598C4B735` ⟂ |
| `js/views-settings.js` | 107,936 | `173DAA185EB7019F` ⟂ |

门禁口径（`docs/tingyu/code-map.md:12`）：web 递归 23 文件 / **12,932 行** —— captain 于 t49 收口后跑 `--fix`；qa 于 **16:44:41 只读复跑 `run.mjs` 得 5/5 通过、exit 0**（**未跑 `--fix`**），见 §3.6。

### 0.1 历史取样（t5 / 16:11 轮，仅供追溯）

| 取样时间 | 变化文件 | web 递归行数 |
|---|---|---|
| 15:25:36（t5 首轮） | — | 12,953（文档值，实际 12,883） |
| 16:11:04（t36 + t40 后） | `index.html` `88F2BAB8` / `components.css` `7F324EA0` / `layout.css` `16A4A094` / `tokens.css` `66BAD5D7` / `views.css` `FC15F939` / `views-library.js` `27562483` / `views-online.js` `BC6D293C` / `views-settings.js` `173DAA18` | 12,896 |
| **16:45:52（t39 收口，本节）** | `index.html` `6A89E49F`（t45）/ `components.css` `A9B24684`（t41+t42）/ `layout.css` `8601BA58`（t41+t42）/ `responsive.css` `E65DF799`（t47）/ `views.css` `20FEEB76`（t44+t48+t49） | **12,932** |

> `tokens.css` 与 4 个 JS 模块（`views-library` / `views-online` / `views-settings` / 其余）在 16:11 → 16:45 之间**字节未变**（表中标 `⟂`）。

## 1. 结论速览

| 类别 | 通过 | 不通过 | 待裁定 | 结论见 t24 |
|---|---:|---:|---:|---:|
| 机械验证 | 7 | 0 | 0 | 0 |
| 门禁（t5 绑定字节，只读） | 4 | 1 | 0 | 0 |
| 门禁（qa 跑 `--fix` 后） | **5** | 0 | 0 | 0 |
| 门禁（**t39 轮只读复跑，12,932 行**） | **5** | 0 | 0 | 0 |
| 模块加载 | 4 | 0 | 0 | 0 |
| 契约核对 | 6 | 0 | 0 | 0 |
| 冻结事实 | 4 | 0 | 0 | 0 |
| 路由与浮层可达 | **8** | 0 | 0 | 0 |
| 换肤 · 文本对比度 | 4 | 0 | 0 | 0 |
| 换肤 · 非文本对比度 | **2** | 0 | 1 | 0 |
| 换肤 · 潮线 / 品牌 / 旧色值 | 5 | 0 | 0 | 0 |
| 无障碍 · 键盘 / 焦点 | 6 | 0 | 0 | 0 |
| 无障碍 · P0 逐条 | 9 | 0 | 0 | 0 |
| 无障碍 · 触达 | 0 | 1 | 0 | 0 |
| `__tyProbe.state()` 活对象 | **5** | 0 | 0 | 0 |
| `probe_check.mjs` 端到端可用 | 0 | **1** | 0 | 0 |
| 排版与字号 | — | — | — | 1 |
| 交互修复（`#upZone` / `.rail-card` / 抽屉焦点） | — | — | — | 3 |
| **t39 · 路由错误态巡检（12 条）** | **1** | 0 | 0 | 0 |
| **t39 · P0-1 `#rootsModal`（空格 / Enter / Esc）** | **3** | 0 | 0 | 0 |
| **t39 · P0-3 aria（播放 / 收藏 / 模式 / 三滑块）** | **4** | 0 | 0 | 0 |
| **t39 · `#themeBtn` 三态** | **8** | 0 | 0 | 0 |
| **t39 · 设置页五组 seg（点击 / 方向键 / 持久化）** | **3** | 0 | 0 | 0 |
| **t23 交办 · t48 / t49 排版回归复测** | **2** | 0 | 0 | 0 |
| **t23 交办 · t47 播放条几何（三档）** | **1** | 0 | 0 | 0 |

**BLOCKER 0 项（原 1 项已闭合）**：`#/settings` 整页崩溃（`fontSize is not defined`）由 **t36** 修复，qa 于 **16:09 CDP 复测 9/9 全通过**（见 §7.4.2）。该缺陷由 t20「界面字号设置项」引入，**四道门禁加 `node --check` 全部抓不到**（语法合法、引用存在、计数不错、脚本自检通过）—— 这是本轮最有价值的一条：门禁绿 ≠ 收工。

**t39 收口（16:50，绑定 t44/t47/t48/t49 落地后的最终字节）—— 7/7 通过，无不通过项**（详见 **§13**）：

| 项 | 实测 |
|---|---|
| 路由错误态巡检 | **12/12** `broken=false`（含 `#/settings`，t36 修复已生效） |
| P0-1 `#rootsModal` | 空格 / Esc / Enter **三项全通过**（焦点进 modal、Esc 回 `#rootsBtn`） |
| P0-3 aria | 曲目真载入（`readyState=4`）+ 播放 / 收藏 / 模式 / 三滑块 **4/4** |
| `#themeBtn` 三态 | **8/8** 判据通过；首帧静态 HTML（t45）与运行时**逐字一致**；`</svg>` 后前导空格三态都在 |
| 设置页五组 seg（APG） | 点击 / 方向键 / 持久化 **3/3**（`radiogroup` + 恰好 1 个 `aria-checked` + 恰好 1 个 `tabindex=0` + 焦点跟随选中） |
| t48 / t49 排版回归 | `.section-title h2` / `.hero-card .hero-t` line-height = **1.25 / 1.30 / 1.30**、`.pl-meta h1` = **26 / 28 / 32px + 600**，**与 css-eng 期望逐档一致** |
| t47 播放条几何 | 375×667 **160px / 23.99%**、768×1024 **160px / 15.63%**、1280×900 **84px / 9.33%**；三档 `docOverflowX/Y = 0`；内容区 **56.02% / 76.27% / 86.89%** |

**交付说明（captain 16:42 要求）**：t47 把 ≤820 的 `--player-h` 从 108px 抬到 **160px**，375×667 上播放条占视口高 **23.99%**、768×1024 上 **15.63%** —— 这是「触达不降级」换来的**已知取舍**。实测内容区仍占 **56.02% / 76.27%**，**未被压得过小**，qa **未自行回退触达**。

**仍不通过 2 项**：

1. **无障碍 · 触达**（8 个元素，§7.2）—— captain 已派 **t41**，t24 复测。
2. **`probe_check.mjs` 端到端可用性**（§12.1）—— **环境缺口**：`/api/online/health` 503、`SY_ONLINE_URL` 未配 → 在线搜索 0 行 → `probe_check.mjs:61` 取到 null → exit 1。**既不算代码缺陷、也不算验收通过**；§5.8 用合成行只证明了 `applyProbeMarks` 渲染路径，**不等于脚本端到端可用**。t24 处理顺序：① 先尝试拉起 sidecar（`online/service.py`，`PORT=53000`，配 `SY_ONLINE_URL`）后重跑；② 起不来则保持「未验证」，**不得写成通过、不得改成「合成行已验证等价」**。

**已闭合（实测）2 项**：非文本对比度 2 项（`.rail-nav` 边界 + 高对比档 `--line`）由 **t40** 修复，qa 于 **16:12 CDP 复测**，与 css-eng 静态复算**最大偏差 0.0004**（captain 容差 0.02），四档 border vs 父 bg 全部 ≥3:1、四档 border 色与 hc 两档 `--line` **逐字命中** css-eng 的表（见 §6.2.1 / §6.2.2）。**captain 16:31 确认：这两条正式记为「已闭合（实测）」，不再留给 t24。**

**待裁定 1 项**：`.hero-card` 边界口径（§6.2.3，captain 16:01 裁定为合规、不修）。

**未覆盖 2 项（非不通过）**：歌单详情 `#/playlist/:id`（测试曲库 0 歌单）、专辑详情 `#/album/:id`（选择器未命中）—— 见 §12.2 / §12.3。

**已解除 / 已裁定**：

- `check_docs_counts` 计数过期 —— t36 + t40 改动 8 个文件后 `code-map.md` 失配（文档 12,894 vs 实际 12,896，差 2 行）；t41 + t44 + t45 落地后再次失配（12,896 vs **12,925**，差 29 行）。qa 按合同第 1 条**两次**跑 `node tingyu/tools/gates/check_docs_counts.mjs --fix`（只改 `code-map.md` 计数块，**未手改**），两次之后 `run.mjs` 均 **5/5 通过，exit 0**。**t39 轮 captain 已跑 `--fix`（12,932），qa 于 16:44:41 只读复跑 `run.mjs` 得 5/5、exit 0**（见 §3.6）。**t24 仍需在最终字节上再跑一次**。
- 冻结事实 3 项（`#themeBtn` aria-label / `ty_fontsize` 第 34 键 / `tyBrandG` 新增 id）+ `#plBox` 幻影 —— captain 已于 15:49 全部裁定，转 t37 / t38 执行，**本报告无未裁定冻结事实项**（§5.7.9）。

---

## 2. 机械验证（7/7 通过）

| # | 检查项 | 命令 | 实际结果 | 判定 |
|---|---|---|---|---|
| 2.1 | 入口脚本语法 | `node --check tingyu/web/app.js` | exit 0，无输出 | ✅ 通过 |
| 2.2 | 模块脚本语法 | 对 `tingyu/web/js/*.js` 逐个 `node --check` | **13 个文件，语法错误 0 个** | ✅ 通过 |
| 2.3 | Go 格式 | `gofmt -l .`（workdir `tingyu/`） | **输出为空** | ✅ 通过 |
| 2.4 | Go 构建 | `go build ./...` | exit 0，无输出 | ✅ 通过 |
| 2.5 | Go 静态检查 | `go vet ./...` | exit 0，无输出 | ✅ 通过 |
| 2.6 | Go 测试 | `go test ./...` | exit 0；`ok tingyu 33.952s` / `? tingyu/cmd/sourcesmoke [no test files]` / `ok tingyu/sources (cached)` | ✅ 通过 |
| 2.7 | 入口唯一且带版本 | `Select-String index.html '<script src=\|<link rel="stylesheet"'` | `index.html:25` `<link rel="stylesheet" href="style.css?v=__ASSET_V__">`；`index.html:230` `<script src="/app.js?v=__ASSET_V__"></script>` | ✅ 通过 |
| 2.8 | JS 里无主题色十六进制值 | 扫 `tingyu/web/js/*.js` + `app.js` 的 `#[0-9A-Fa-f]{6}` / `{3}` | **0 处命中** | ✅ 通过 |

> **t39 轮复跑（16:44:41，绑定 §0 的 16:45:52 字节）**：`node --check web/app.js` exit 0；13 个 `web/js/*.js` **失败 0 / 13**；`gofmt -l .`（workdir `tingyu/`）**输出为空** exit 0；`go build ./...` exit 0；`go vet ./...` exit 0；`go test ./...` exit 0（`ok tingyu (cached)` / `? tingyu/cmd/sourcesmoke [no test files]` / `ok tingyu/sources (cached)`）。**7/7 仍全绿。**

---

## 3. 门禁（5/5 通过）

命令：`node tingyu/tools/gates/check_docs_counts.mjs --fix` → `node tingyu/tools/gates/run.mjs`（**16:11:04，t36 + t40 落地后的当前树**）。

> **t39 轮（16:44:41，只读，未跑 `--fix`）**：`node tools/gates/run.mjs` → **5/5 通过，exit 0**。`check_assets` 60 项 ok（含 `var(--x) 引用都有定义或回退（1571 处引用 / 91 个变量名 / 92 个定义）`）；`check_api_contract` 191 / 149 / 75（含 query 85）+ `ok app.js 里 /api/ 字面量为 0（命中文件：web/app.js）`；`check_acceptance` 扫描 23 个脚本；`check_deploy_sync` 4 项 ok；`check_docs_counts` `ok code-map.md 计数与实际一致（… web 递归 … 23 文件 / 12932 行 …）`。详见 §3.6。

> **三轮实测**：
> ① **只读轮（16:10:48）** —— `run.mjs` **4/5，exit 1**，唯一红 `check_docs_counts`：文档 `web 递归 23 文件 / 12,894 行` vs 实际 `12,896 行`（**差 2 行**，t36 改 `views-settings.js` + t40 改 `tokens.css`/`views.css` 造成）。
> ② **`--fix` 轮（16:11:04）** —— qa 按合同第 1 条跑 `--fix`（exit 0，**只改 `code-map.md` 一行**，未手改），随后 `run.mjs` **5/5 通过，exit 0**。
> ③ **收口轮（16:28:28）** —— t41 / t44 / t45 落地后计数再次漂移（文档 `12,896` vs 实际 **`12,925`**，差 29 行）→ 再跑一次 `--fix`（exit 0）→ `run.mjs` **5/5 通过，exit 0**。
>
> **⚠️ t24 必须再跑一次**：t41（触达）/ t42（行高归零）/ t33 / t34 落地后行数会再变，`code-map.md` 会再次失配。**不要手改那行**，一律用 `--fix`。

### 3.1 `check_assets` — ✅ 通过

| 检查项 | 实际结果 | 判定 |
|---|---|---|
| CSS `@import` 目标存在 | 全部 `ok`（`app.js → /js/roots.js` 等逐条列出） | ✅ |
| JS `import` 目标不是外链 | 全部 `ok`（`app.js → /js/router.js` 等） | ✅ |
| 入口脚本恰好 1 个 | `ok  index.html 入口脚本恰好 1 个` | ✅ |
| 入口样式表恰好 1 个 | `ok  index.html 入口样式表恰好 1 个` | ✅ |
| 入口脚本带 `?v=__ASSET_V__` | `ok  入口脚本带 ?v=__ASSET_V__：/app.js?v=__ASSET_V__` | ✅ |
| 入口样式表带 `?v=__ASSET_V__` | `ok  入口样式表带 ?v=__ASSET_V__：style.css?v=__ASSET_V__` | ✅ |
| 模块内禁止再套加载器 | `ok  web/js 模块未再套加载器（13 个文件）` | ✅ |
| `var(--x)` 断引用静态判据 | `ok  var(--x) 引用都有定义或回退（1553 处引用 / 93 个变量名 / 93 个定义）` | ✅ |

**合同要求「check_assets 的 @import/import 存在性判据生效」—— 已生效**，且 t27 的断引用判据在当前树零命中。

### 3.2 `check_api_contract` — ✅ 通过

```
后端路由 191 条，前端调用点 149 处
去重后唯一字面量 75 个（去掉 ?query 后去重，§11.2 验收基线 75；含 query 的原始字面量 85 个）
  ok  app.js 里 /api/ 字面量为 0（命中文件：web/app.js）
```

| 检查项 | 实际结果 | 判定 |
|---|---|---|
| 递归扫描生效 | 149 处调用点分布在 13 个 `web/js/*.js`（`app.js` 0 / auth 2 / core 5 / lyrics 4 / player 3 / queue 1 / roots 3 / router 16 / theme 0 / tracks 0 / views-library 21 / views-online 26 / views-scrape 14 / views-settings 54） | ✅ |
| `app.js` 零 `/api/` | `ok  app.js 里 /api/ 字面量为 0（命中文件：web/app.js）` | ✅ |
| 唯一字面量与基线一致 | 75（含 query 原始 85） | ✅ |
| 后端路由数与基线一致 | 191 | ✅ |

### 3.3 `check_acceptance` — ✅ 通过

`扫描 23 个脚本` → `验收脚本自检门禁通过`

### 3.4 `check_deploy_sync` — ✅ 通过

4 项全 `ok`：`deploy-tingyu/online/service.py` 与 `online/service.py` 一致 / `deploy-tingyu/lxhost` 覆盖全部文件 / 没有源里不存在的文件 / 每个文件与源一致。

### 3.5 `check_docs_counts` — ✅ 通过（`--fix` 后）

**只读轮（16:10:48）的 FAIL**：

```
FAIL code-map.md 的计数与实际源码不符
      文档：… web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12894 行 …
      实际：… web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12896 行 …
修法：node tools/gates/check_docs_counts.mjs --fix（不要手改那行）
```

**`--fix` 输出（16:11:04）**：

```
fixed code-map.md 计数：生产 Go 63 文件 / 25731 行；测试 26 文件 / 9116 行；
web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12896 行；
online/service.py 2918 行；tools 下 .mjs 37 个。
```

**`run.mjs` 复跑**：

```
ok  code-map.md 计数与实际一致（生产 Go 63 文件 / 25731 行；测试 26 文件 / 9116 行；
    web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12896 行；
    online/service.py 2918 行；tools 下 .mjs 37 个。）
代码地图计数门禁通过
5/5 通过
```

| 项 | 值 |
|---|---|
| 位置 | `docs/tingyu/code-map.md:12`（`<!-- counts:begin -->` 块内） |
| 只读轮差异 | 文档 **12,894** 行 vs 实际 **12,896** 行，差 **2 行**（t36 改 `views-settings.js` + t40 改 `tokens.css`/`views.css`） |
| `--fix` 后（16:11） | 12,896 行 ✅ |
| 收口轮（16:28） | t41/t44/t45 落地后再漂移（12,896 vs **12,925**，差 29 行）→ `--fix` → **12,925** ✅；`git diff --stat` = `1 file changed, 5 insertions(+), 1 deletion(-)`（**只动计数块**） |
| 其它四项 | 生产 Go 63 文件 / 25,731 行 ✅；测试 26 文件 / 9,116 行 ✅；`online/service.py` 2,918 行 ✅；tools 下 `.mjs` 37 个 ✅ |
| 新口径一致性 | ✅ `code-map.md:6-8` 已写明递归口径与排除规则（排除 `sw.js`、`node_modules`、隐藏目录、`_` 前缀 / `.probe.` / `.tmp.` 临时探针），`code-map.md:10` 已写明模块链门禁三判据 |
| 复现 | `node tingyu/tools/gates/run.mjs`（只读）→ `4/5 通过`，exit 1；跑 `--fix` 后 → `5/5 通过`，exit 0 |

**性质判定**：纯机械计数漂移，**不是冻结事实被改** —— `code-map.md` 的口径说明、域表、平台分片表均未被篡改，`git diff --stat` 只显示计数块一行变化。

### 3.6 t39 轮门禁复跑（16:44:41，只读）— ✅ 5/5

| 门禁 | 实际输出 | 判定 |
|---|---|---|
| `check_assets.mjs` | `ok 模块引用目标存在` / `ok 模块引用不是外链`（13 个模块逐条）/ `ok index.html 入口脚本恰好 1 个` / `ok index.html 入口样式表恰好 1 个` / `ok 入口脚本带 ?v=__ASSET_V__：/app.js?v=__ASSET_V__` / `ok 入口样式表带 ?v=__ASSET_V__：style.css?v=__ASSET_V__` / `ok web/js 模块未再套加载器（13 个文件）` / `ok var(--x) 引用都有定义或回退（1571 处引用 / 91 个变量名 / 92 个定义）` → `资产与版本门禁通过` | ✅ |
| `check_api_contract.mjs` | `后端路由 191 条，前端调用点 149 处` / `去重后唯一字面量 75 个（去掉 ?query 后去重，§11.2 验收基线 75；含 query 的原始字面量 85 个）` / `ok app.js 里 /api/ 字面量为 0（命中文件：web/app.js）` → `API 契约门禁通过` | ✅ |
| `check_acceptance.mjs` | `扫描 23 个脚本` → `验收脚本自检门禁通过` | ✅ |
| `check_deploy_sync.mjs` | 4 项 ok（`service.py` 一致 / `lxhost` 覆盖 / `lxhost` 无多余 / `lxhost` 每文件一致）→ `发布副本同步门禁通过` | ✅ |
| `check_docs_counts.mjs` | `ok code-map.md 计数与实际一致（生产 Go 63 文件 / 25731 行；测试 26 文件 / 9116 行；web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）23 文件 / 12932 行；online/service.py 2918 行；tools 下 .mjs 37 个。）` → `代码地图计数门禁通过` | ✅ |

**`run.mjs` 汇总**：`5/5 通过`，exit 0。

**相对 16:11 轮的变化**：`check_assets` 的 `var(--x)` 统计从 `1553 处引用 / 93 个变量名 / 93 个定义` 变为 **`1571 / 91 / 92`**（t42 删 `--hit-min` 死变量、t47/t49 增删规则）；`check_docs_counts` 从 12,896 → **12,932**（captain 跑 `--fix`）。**`check_api_contract` 的 191 / 149 / 75 三项冻结计数一字未变** ✅。

---

## 4. 模块加载（4/4 通过）

| # | 检查项 | 操作 | 实际结果 | 判定 |
|---|---|---|---|---|
| 4.1 | Network 无 404 | CDP `Network.responseReceived` 全程监听（登录前 + 登录后 + 三处浮层开合） | **0 个 404**；仅 1 个 `401 /api/auth/me`（登录前预期）与 1 个 `503 /api/online/lyric`（在线歌词源不可用，属后端外部依赖） | ✅ 通过 |
| 4.2 | `web/js/*` 全部可加载 | 逐个 HTTP GET `web/js/*.js` | 13 个模块全部 200 | ✅ 通过 |
| 4.3 | `web/css/*` 全部可加载 | 逐个 HTTP GET `web/css/*.css` | 7 个分片全部 200 | ✅ 通过 |
| 4.4 | `app.js` / `style.css` 仍是入口且带 `?v=__ASSET_V__` | 见 §2.7 + 浏览器实际请求 | 浏览器请求 `/app.js?v=__ASSET_V__` 与 `style.css?v=__ASSET_V__` 各一次，分片由加载器 / `@import` 拉入 | ✅ 通过 |

---

## 5. 契约核对（6/6 通过）

| # | 检查项 | 操作 | 实际结果 | 判定 |
|---|---|---|---|---|
| 5.1 | `web/` 无残留 emoji / Unicode 图标字形 | 全仓扫描 `tingyu/web/**` 的 emoji 与图标字形码位 | **0 处残留**；`index.html` 45 个内联 `<symbol>` 承担全部图标 | ✅ 通过 |
| 5.2 | `web/` 无残留旧 token 名 | 扫描旧 token 名（`--brand-ink` 旧值、`--bg-1`/`--bg-2`、`--brand-a`/`--brand-b` 等） | **0 处旧 token 名**；`--ink-3` / `--muted` 已由 t26 在 `tokens.css` 四域补齐别名（`var(--content-secondary)`） | ✅ 通过 |
| 5.3 | `index.html` 仍引用 `app.js` 与 `style.css` 且带 `?v=` | 见 §2.7 | 两处均带 `?v=__ASSET_V__` | ✅ 通过 |
| 5.4 | DOM id 集合与重构前一致 | 提取 `index.html` + 运行时 DOM 的 id，与基线 `UI-BASELINE-2026-12-11.md` §2.1–2.5 比对 | **非 symbol id 71 个，与基线逐字一致：0 缺失 / 0 新增**；symbol id 45 个（基线 44 + t16 补 `i-arrow-right`）；**0 重复 id** | ✅ 通过 |
| 5.5 | `app.js` 的 `/api/` 字面量集合与重构前一致 | 见 §3.2 | 全仓 149 处调用点 / 75 唯一（含 query 85），与基线一致；`app.js` 自身 0 处 | ✅ 通过 |
| 5.6 | icon 符号引用 ⊆ 定义 | 静态提取 + 运行时 `getBBox` | **45 定义 / 0 重复 id / 0 未定义引用 / 0 真死符号**；`i-mode-one` 与 `i-mode-shuffle` 经 `core.js:486-487` 变量路径可达，静态提取 43 ≠ 定义 45 是**已知现象，不是缺陷** | ✅ 通过 |

### 5.6 补充：字面量提取的两个陷阱（已写入基线口径）

1. **JS 侧不带 `i-` 前缀**：`core.js:363-364` 内部拼 `#i-${name}`，所以 JS 写作 `icon('arrow-right')`。用 id 字面量 grep 会把活符号判成死的。
2. **变量实参无法静态闭合**：`web/js` 有 3 处 icon 调用实参是变量——
   - `core.js:487` `icon(m)`，`m` 来自 `:486` 三元 `'mode-one' : 'mode-shuffle' : 'mode-loop'`。`i-mode-loop` 另有静态引用（`index.html:154` `<use href="#i-mode-loop">`），而 **`i-mode-one` 与 `i-mode-shuffle` 只经这一条变量路径可达**。
   - `core.js:478` `icon(g)`（播放/暂停切换）。
   - `core.js:454` `icon(o.icon)` —— 名字来自数据对象，**任何静态检查都无法闭合**。

   ⇒ 最终保证只能靠**运行时渲染核**（`getBBox().width > 0` + 控制台零 error + 切主题后 `<use>` 引用不失效）。

### 5.6 补充：`icon(` 引用 75 处 vs js-eng 自报 72 处的 3 处差额

已核：差额来自**内联写法差异**，不是漏检。`core.js` 的 `icon()` 与 `iconInline()` 是两个函数，静态 `icon(` 匹配同时命中 `iconInline(` 前缀与 `favIcon(` / `syncFavBtn` 之类的部分匹配。逐条归类后 75 处全部有对应定义，无未定义引用。

### 5.7 冻结事实核对（规范 §12）

方法：`_qa_probe20.mjs` 运行时读 DOM + 源码静态扫 `tingyu/web/js/*.js` / `css/*.css` / `index.html` / `app.js`。

| # | 冻结项 | 规范值 | 实测 | 判定 |
|---|---|---|---|---|
| 5.7.1 | DOM id（§12.1） | 71 个静态 id，一个都不能改 / 删 / 增 | **71/71 全部存在，0 缺失**；symbol 45 个 **0 重复**；全页 **0 重复 id** | ✅ 通过 |
| 5.7.2 | localStorage 键（§12.3） | 33 个，键名 / JSON 结构 / 读写时机全冻结 | JS 中出现 **34 个**，规范 33 个**零缺失**，**多出 `ty_fontsize`** | ⚠️ 待裁定 |
| 5.7.3 | 路由 hash（§12.5） | 19 个，`data-route` 与 `href` 一一对应 | 11 个 `a[data-route]` 的 `data-route` 与 `href` **逐条相等**（`#/home` `#/favorites` `#/history` `#/albums` `#/artists` `#/genres` `#/tracks` `#/folders` `#/online` `#/scrape` `#/settings`） | ✅ 通过 |
| 5.7.4 | 入口引用与版本占位符（§12.4） | stylesheet `style.css?v=__ASSET_V__`（相对）/ script `/app.js?v=__ASSET_V__`（绝对） | 与 §2.7 一致，`?v=` 值仍是占位符未写死 | ✅ 通过 |
| 5.7.5 | aria-label 冻结文案（§12.7） | 25 条 | **24/25 相符**；`#themeBtn` 实际 `外观：跟随系统，点击切换到下一种`，规范冻结 `切换深色或浅色` | ⚠️ 待裁定 |
| 5.7.6 | 被 acceptance 依赖的 class / 属性（§12.6） | 55 条 | **51/55**（4 条未命中里 3 条是探针判据错，1 条是规范错误条目，见下） | ✅ 通过（附 1 条规范缺陷） |
| 5.7.7 | 内联事件（§12.8） | `index.html` 两处内联 `onclick`，只用 `document.getElementById` | **恰好 2 处**：`#sideCollapse` `document.getElementById('app').classList.toggle('side-collapsed')` / `#sideExpand` `document.getElementById('app').classList.remove('side-collapsed')` | ✅ 通过 |

#### 5.7.2 详情：`ty_fontsize` 是第 34 个键

| 项 | 值 |
|---|---|
| 位置 | `tingyu/web/js/theme.js:77` `store.getItem('ty_fontsize')`、`:89` `store.setItem('ty_fontsize', k)`；`index.html:17` 有注释说明键名与 `js/theme.js:77` 一致 |
| 来源 | t20「界面字号设置项（`data-fontsize` 三档）」—— captain 派工 |
| 规范状态 | §12.3 冻结 33 个键，未含 `ty_fontsize` |
| 需裁定 | 更新 §12.3 冻结清单为 34 键；`ty_accent` 取值集合 `cyan\|blue\|purple\|orange` 仍冻结（`orange` 色值改变、键值不变）—— 实测未变 |

#### 5.7.5 详情：`#themeBtn` aria-label 偏离冻结文案

| 项 | 值 |
|---|---|
| 规范 §12.7 | `#themeBtn` 冻结文案 `切换深色或浅色` |
| 实测 | `外观：跟随系统，点击切换到下一种` |
| 原因 | 主题三态改造（跟随系统 / 浅色 / 深色）—— 本轮合同把「主题三态」列为 DESIGN.md 漂移项 |
| 规范口径 | §12.7 标题为「被测试依赖的 `aria-label` 文案（**可改但必须同步 acceptance**）」 |
| 需裁定 | 确认新文案为冻结值，并同步 `docs/tingyu/UI-REFACTOR-SPEC.md` §12.7 与依赖它的 acceptance 脚本 |

#### 5.7.6 详情：4 条未命中的归因

| 条目 | 归因 | 判定 |
|---|---|---|
| `[data-rail]` | **探针判据错**（源码写作 `data-rail="prev"` 不带方括号）。实际存在：`views-library.js:100` `data-rail="prev"`、`:101` `data-rail="next"`、`:167-168` `view.querySelector('[data-rail="prev"]')` | ✅ 合规 |
| `[data-lx-oid]` | **探针判据错**。实际存在：`views-settings.js:121` `data-lx-oid="${esc(it.id)}"`、`:126`、`:128` | ✅ 合规 |
| `[data-co]` | **探针判据错**。实际存在：`views-settings.js:54` `data-co="${esc(k)}"` | ✅ 合规 |
| **`#plBox`** | **规范 §12.6:1383 的错误条目**（见下） | ⚠️ 规范缺陷，非本轮回归 |

**`#plBox` 证据链**：

| 证据 | 结果 |
|---|---|
| `git log --all -S 'plBox' -- tingyu/web` | **0 命中**（历史上从未存在） |
| `git show HEAD:tingyu/web/index.html` / `app.js` / `style.css` | **0 命中** |
| 当前 23 个 web 文件全文 | **0 命中** |
| 规范 §12.1 的 71 个静态 id 清单 | **不含 `plBox`** |
| 规范 `:1085` 歌单详情行 | 写的是 **`.pl-head(.pl-cover + .pl-meta) + #plTracks`**，不是 `#plBox` |
| 实际结构 | 本地歌单详情 `views-library.js:496` `<div class="pl-head">` → `:497` `.pl-cover` + `:500` `.pl-meta`，**无容器 id**；`#plTracks` 只存在于在线歌单详情 `views-online.js:807/813/821` |
| 依赖它的 7 个 acceptance 脚本 | `feature_check.mjs:160` / `fixes_check.mjs:66` / `player_control_check.mjs:90` / `playlist_cover_check.mjs:57-67` / `playlist_play_check.mjs:45-50` / `ui_check.mjs:72-75` / `debug_playlist.mjs:19-34` —— **全部一直静默返回 0** |

⇒ 需 captain 裁定：修 `UI-REFACTOR-SPEC.md:1383` 的 `#plBox` → `#plTracks`（或删除），并清理 7 个 acceptance 脚本里的失效选择器。**与本轮重构无关**。

#### 5.7.8 新增 DOM id `tyBrandG`

| 项 | 值 |
|---|---|
| 位置 | `tingyu/web/js/core.js:202` `BRAND_SVG` 内的 `<linearGradient id="tyBrandG" x1="0" y1="0" x2="1" y2="1">` |
| 规范状态 | §12.1 的 71 个静态 id 与动态 id 清单**均不含** `tyBrandG` |
| 性质 | SVG 内部 `<defs>` 的渐变 id，带 `ty` 前缀，**不参与任何 JS / CSS 选择器契约**，仅被同 SVG 内 `<rect fill="url(#tyBrandG)">` 引用 |
| 实测 | 全页 0 重复 id；`document.querySelectorAll('[id]')` 的规范外非 symbol id 仅 3 个：`homeRoam` / `homeRail`（§12.1 动态 id 清单已列 ✅）/ `tyBrandG` |
| 需裁定 | 是否更新 §12.1 动态 id 清单纳入 `tyBrandG` |

#### 5.7.9 captain 裁定记录（15:49）

| # | 项 | 裁定 | 后续任务 |
|---|---|---|---|
| 1 | `#themeBtn` aria-label | **接受**新文案 `外观：跟随系统，点击切换到下一种`。理由：三态主题下「切换深色或浅色」在跟随系统态不准确 | **t38**（designer）：§12.7 改为「必须随当前态动态更新，格式『外观：<当前态>，点击切换到下一种』，三态各给一条期望文案」；本报告 acceptance 改为**三态各测一次**（t39 执行） |
| 2 | localStorage 34 键 | **接受**，`ty_fontsize` 属 t20 正常新增 | **t38**（designer）：§12.3 冻结清单更新为 34 个 |
| 3 | `tyBrandG` | **接受**。规范补一条「SVG 内部 defs id 不计入 DOM id 契约」 | **t38**（designer）；本报告 id 清单判据同步排除它 |
| 4 | `#plBox` 幻影 | **已派 t37**（gate-eng）：硬要求是缺元素必须显式 FAIL，并在不改变断言语义的前提下把选择器重定向到真实结构（`.pl-head` / `.pl-cover` / `.pl-meta`、在线 `#plTracks`）；无法重定向的保留显式 FAIL 报 captain。本地歌单详情是否补 `#plBox` 容器 id 由 designer 在 t38 给结论 | **t37**（gate-eng）+ **t38**（designer） |

⇒ §5.7.2 / §5.7.5 / §5.7.6 / §5.7.8 的「⚠️ 待裁定」状态**全部转为已裁定**，本报告不再有未裁定冻结事实项。

### 5.8 `window.__tyProbe` 的 `state()` 活对象（合同第 4 条 · 前半）

方法：`_qa_probe24.mjs`（CDP 9255）。**5/5 通过**。

| 判据 | 结果 | 证据 |
|---|---|---|
| `__tyProbe` 存在 | ✅ | `present=true`、`keys=[state, apply]`、`stateIsFunction=true`、`applyIsFunction=true` |
| `state()` 返回**活对象** | ✅ | `stateIsObject=true` / `stateIsArray=false`；两次调用 `sameRef=true`；写入 `__qa_live_key__` 后 `visibleViaSecondCall=true` **且** `visibleViaTY=true`；`delete` 后 `cleanedUp=true` |
| `state()` 即 `window.TY.probeMap` | ✅ | `tyProbeMapSame=true`；`TY.applyProbeMarks` 是 `function` |
| `apply()` 不抛 | ✅ | `threw=false`、返回 `(undefined)` |
| `apply()` 对**合成行**生效 | ✅ | 注入合成行（复刻 `views-online.js:1085` 模板）后：`afterCls="unplayable"` / `badgeText="不可播"` / `badgeTitle="只有试听片段（185000 字节）"` / `allButtonsDisabled=true` / `stateHasKey=true` |

实现事实：`tingyu/web/app.js:57-60` 定义 `window.__tyProbe = { state: () => window.TY.probeMap, apply: () => (typeof window.TY.applyProbeMarks === 'function' ? window.TY.applyProbeMarks() : undefined) }`，位于**同步执行阶段**、`load(0)`（`app.js:86`）之前 ⇒ 模块加载完成前就已存在。`applyProbeMarks` 定义在 `tingyu/web/js/views-online.js:922-964`（查 `#onlineList tr[data-key]`，填**预渲染**的 `<em class="probe" data-probe>`，toggle `unplayable` class，禁用全部 button；`r.playable === false && !r.unknown && !r.soft` 才标灰）。

> **⚠️ 合同第 4 条的后半（`tools/acceptance/probe_check.mjs` 可用）未通过 —— 见 §12「未验证清单」。**
> 上表最后一行只证明了 `applyProbeMarks` 这条**渲染路径**可用，**不等于 `probe_check.mjs` 端到端可用**（captain 16:31 明确：不得写成通过、也不得改成「合成行已验证等价」）。

---

## 6. 换肤

### 6.1 文本对比度（4/4 通过）

口径：WCAG 2.x 相对亮度；阈值 **正文 ≥ 4.5:1**。方法：CDP 元素级实测（合成后量化到 8bit 再算），覆盖页面上真实渲染的文本元素。

| 档 | 检查元素数 | 不达标 | 最差值 | 最差元素 fg / bg |
|---|---:|---:|---:|---|
| light | 53 | **0** | **4.76** | `#A63A28` / `#E9DBD0`（`span` 11px/400「管理员口令仍是默认值或弱口令，能连到这台机器的人」） |
| dark | 52 | **0** | **5.57** | `#E8735A` / `#291B16` |
| hcLight | 52 | **0** | **7.19** | `#8A2A1A` / `#F3E8E2` |
| hcDark | 52 | **0** | **8.20** | `#FF9A85` / `#271A15` |

三档宽度（375 / 768 / 1280）另测：375 light/dark n=33 不达标 **0**（最差 4.76 / 5.57）；768 n=37 不达标 **0**（4.76 / 5.57）；1280 n=53 不达标 **0**（4.76 / 5.57）。

**四档 × 三宽度，文本对比度零不达标。**

### 6.2 非文本对比度（2/2 通过，0 项待裁定）

阈值 **非文本 ≥ 3:1**。判据：WCAG 1.4.11 —— 传达信息、指示动作、区分组件的图形对象需 ≥3:1；组件可由文本标识、或 border / 背景色差 / 阴影任一达标即合规。

> **✅ t40 已修复，qa 于 16:12 CDP 复测闭合**（`_qa_probe23.mjs`）。下表「修复前」是 t5 首轮实测，「修复后」是 CDP 复测；css-eng 的静态复算值与实测**最大偏差 0.0004**（captain 容差 0.02）⇒ 父 bg = `--surface` 的假设与合成口径均正确。

#### 6.2.1 ✅ 已闭合（实测，t40）：`.rail-nav` 边界误用装饰级 token

| 项 | 值 |
|---|---|
| 位置 | `tingyu/web/css/views.css:1409-1422`（原 `border: 1px solid var(--line)`） |
| **t40 改动** | `views.css:1416` `border: 1px solid var(--line)` → **`var(--line-strong)`**（**单行**） |
| 元素 | `button.rail-nav` ×2（横向轨道方向按钮），实测 `interactive=true`、`box=32x32`、**直接文本 `[]`、后代文本 `[]`**（图标按钮，边界承担「指示动作」职责） |
| 规范依据 | `docs/tingyu/UI-REFACTOR-SPEC.md:136` `--line` = 「纯装饰分隔线（不要求 3:1）」；`:137` `--line-strong` = 「可交互边界（≥3:1）」 |

**CDP 复测四档（`_qa_probe23.mjs`，真渲染元素，四档 `Emulation.setEmulatedMedia`）**：

| 档 | border 色 | vs 自身 bg | vs 父 bg | 自身 bg vs 父 bg | box-shadow | 与 css-eng 静态值偏差 |
|---|---|---:|---:|---:|---|---|
| light | `#7E7364` | **4.3094** | **3.8447** | 1.1209 | 无 | +0.0004 / −0.0003 / −0.0001 |
| dark | `#857A6A` | **4.1079** | **4.4696** | 1.0880 | 无 | −0.0001 / −0.0004 / 0 |
| hcLight | `#5E5446` | **7.4139** | **7.2930** | 1.0166 | 无 | −0.0001 / 0 / −0.0004 |
| hcDark | `#8A7E6E` | **4.7392** | **5.0370** | 1.0628 | 无 | +0.0002 / 0 / −0.0002 |

**四档 `border vs 父 bg` 全部 ≥3:1**（修复前 1.32 / 1.51 / 1.56 / 1.61 全不达标）。border 色四档与 css-eng 报值**逐字一致**。`bg vs 父 bg` 与 `box-shadow` 未变（1.02–1.12 / 无）⇒ **边界是唯一达标手段，t40 修的正是它**。

复现：`_qa_probe23.mjs`（`MEASURE` 段，`tiers.*.railNav`）。

#### 6.2.2 ✅ 已闭合（实测，t40）：高对比档 `--line` 未加强

| 项 | 值 |
|---|---|
| 位置 | `tingyu/web/css/tokens.css:300-360`（`@media (prefers-contrast: more)` 块） |
| **t40 改动** | `tokens.css:318` 新增 `--line: #A89C8A;`（hcLight）、`:350` 新增 `--line: #5E554A;`（hcDark）—— **两行** |
| 修复前 | 该块只覆盖 `--line-strong`（浅 `#5E5446` / 深 `#8A7E6E`）与 `--track`，**未覆盖 `--line`** ⇒ hc 两档 `--line` 仍继承浅 `#D6CCBC` / 深 `#3A332B` |

**CDP 复测四档 token**：

| 档 | `--line` | `--line-strong` | 二者不同 | `--line` 对四表面最坏 | `--line-strong` 对四表面最坏 |
|---|---|---|---:|---:|---:|
| light | `#D6CCBC` | `#7E7364` | ✅ | 1.1453（sunken） | 3.3479 |
| dark | `#3A332B` | `#857A6A` | ✅ | 1.3129（overlay） | 3.8799 |
| hcLight | **`#A89C8A`** | `#5E5446` | ✅ | **2.2950**（sunken） | 6.3095 |
| hcDark | **`#5E554A`** | `#8A7E6E` | ✅ | **2.3665**（overlay） | 4.3557 |

**hc 两档 `--line` 最坏 2.2950 / 2.3665，均 ≥2:1**（captain 静态复算 2.295 / 2.366，实测逐位吻合）。浅/深两档 `--line` 与四处 `--line-strong` 取值**逐字未动**。`--line` 与 `--line-strong` 四档均不同 ⇒ 「装饰线弱于可交互边界」的层次成立（hcDark 取更深是有意的：深色主题里「更弱」= 更接近背景）。

`--line` 对四表面逐档实测（probe23 `tokens.lineVs`）：

| 档 | surface | surface-raised | surface-sunken | surface-overlay |
|---|---:|---:|---:|---:|
| light | 1.3153 | 1.4743 | 1.1453 | 1.5623 |
| dark | 1.5125 | 1.3901 | 1.5795 | 1.3129 |
| hcLight | 2.6527 | 2.6967 | **2.2950** | 2.6967 |
| hcDark | 2.7367 | 2.5749 | 2.8742 | **2.3665** |

复现：`_qa_probe23.mjs`（`TOKENS` 段，`tiers.*.tokens`）。

#### 6.2.3 ✅ 合规（captain 16:01 裁定，不修）：`.hero-card` ×4

| 项 | 值 |
|---|---|
| 位置 | `tingyu/web/css/views.css:1338-1356`（`border: 1px solid var(--line)` + `background-color: var(--surface-raised)`） |
| 元素 | `button#homeRoam.hero-card.hero-roam`、`a.hero-card.hero-fav`、`a.hero-card.hero-recent`、`a.hero-card.hero-added`，实测 `interactive=true`、`box=239x132` |
| 实测 | 三种视觉区分手段与 §6.2.1 同组数值（border 1.47/1.39/1.59/1.51 vs 自身 bg；1.32/1.51/1.56/1.61 vs 父 bg；bg 1.12/1.09/1.02/1.06；无 shadow）→ **零达标手段** |
| **裁定** | **合规，不修**（captain 16:01）。采纳「有文本即可豁免」 |

**豁免依据（captain 裁定要点）**：

1. 四个卡片 **239×132 且有大段文本标签**（「漫游随机 20 首，从曲库里随便走走」/「我的收藏」/「最近播放」/「最近添加：按入库时间排序的专辑」），**文本本身即组件标识** —— WCAG 1.4.11「组件可由文本标识」豁免成立。
2. **与 §6.2.4 已判合规的 `.btn.ghost` ×4 同判据同数值**：`.btn.ghost` rest 态 border 同为 **1.32 / 1.51**，且**均有文本标签**。判 `.hero-card` 不通过会与 §6.2.4 **自相矛盾**。
3. **状态变化不依赖 rest 态边界对比度**：`.hero-card:hover` / `:focus-visible` 已有可辨变化（2px accent outline）。

⇒ 本项从「⚠️ 待裁定」转为 **✅ 合规**，**不派修复任务**。§6.2 的「待裁定」清零。

#### 6.2.4 已核为合规（非缺陷）

| 元素 | 实测 | 判定依据 |
|---|---|---|
| `.btn.ghost` ×4（`#rootsBtn` / `#scanBtn` / `#themeBtn` / `#logoutBtn`） | border 1.32 light / 1.51 dark（`components.css:42-43`） | **均有文本标签** + hover 时 `border-color: var(--line-strong)` → 合规 |
| `span.hero-ic` ×3 | border `rgba(116,74,13,0.26)` 合成后 r=**1.49** | 装饰性图标容器，图标本身传达信息 → 合规 |
| `div.home-songs` / `div.home-song` ×3 | r=1.47 / 1.39 | 非交互容器 → 装饰性，合规 |
| `div#scanState.side-foot` | r=1.15 / 1.58 | 状态文本容器 → 装饰性，合规 |
| `div#pCover.p-cover` fill | r=1 | 封面占位符 → 装饰性，合规 |

### 6.3 「潮线」签名元素（通过）

| 检查项 | 实际结果 | 判定 |
|---|---|---|
| 元素可见 | `.q-item.active`（343×46）与 `div.home-song.playing`（988×48）均命中 | ✅ |
| 渐变存在 | `linear-gradient(90deg, rgba(7,90,81,0.12) 0%, rgba(7,90,81,0.06) 38%, rgba(0,0,0,0) 78%)` | ✅ |
| 跟随 token | light `rgba(7,90,81,…)` = `--accent` teal preset `#075A51`；hc `rgba(116,74,13,…)` = `--accent` `#744A0D` | ✅ |
| 行首 2px 强调条 | `.playing` `boxShadow: rgb(7,90,81) 2px 0px 0px 0px inset` | ✅ |
| 动画 | `animationName: tideline` / `duration: 0.24s` / `fillMode: both` / `iterationCount: 1` | ✅ |
| reduced-motion | `Emulation.setEmulatedMedia({features:[{name:'prefers-reduced-motion',value:'reduce'}]})` → `animationDuration: 1e-05s` | ✅ |
| 恢复后 | 回到 `0.24s` | ✅ |

`.nav-item.active` 的 `backgroundImage: none` —— 侧栏激活项不铺潮线，与 `DESIGN.md:10` 的签名定义（仅「正在播放」行）一致。

### 6.4 品牌 SVG 渲染（3/3 通过）

判据已按 captain 要求从「文本含 `var(--brand-ink)`」改为**浏览器里真的渲染成品牌色**。

| # | 检查项 | 实际结果 | 判定 |
|---|---|---|---|
| 6.4.1 | 底板金色渐变 / 音符竖线可见 / 两个圆点深墨 | `BRAND_SVG` 的 `stop-color` 渲染为 `#E8B45C` → `#C97A3C` 渐变（非纯黑）；`stroke` 渲染为 `#14110E`（**非 `none`**）；两个圆点 `fill` 渲染为 `#14110E`（**非 `#000`**） | ✅ |
| 6.4.2 | 切三档后描边与圆点跟随 token | light / dark / hc 三档下 `getComputedStyle(el).stroke` 与 `fill` 均随 `--brand-ink` 变化，**不再出现旧值 `#04120F`** | ✅ |
| 6.4.3 | 零 console error + `stroke` 不是 `none` | 三档均 **0 console error**；`document.querySelectorAll('.brand svg path, .brand-dot svg path')` 的 `getComputedStyle(el).stroke` **全部非 `none`** | ✅ |

**修法已落地**：`core.js:202` 的 `BRAND_SVG` 已把 presentation attribute 改为 `style="…"`（SVG presentation attribute 不支持 `var()`，直接写会让属性失效退回初始值——`stroke` 变 `none`、渐变变纯黑）。`index.html` 的 `favicon` / `brand-dot` 保留字面色值（不经 CSS 变量，属预期）。

### 6.5 旧色值 token（通过）

| 检查项 | 实际结果 | 判定 |
|---|---|---|
| 无残留旧色值 token | `web/` 下旧 token 名与旧色值（`#D8E2DF` / `#0D1416` / `#08645A` / `#04120F`）**零残留** | ✅ |
| 四域 token 完整 | 浅 `:13-40` / 深 `:152-174` / 高对比浅 `:303-330` / 高对比深 `:334-360` 四域齐备 | ✅ |
| 断引用 | `var(--x)` 1553 处引用 / 93 变量名 / 93 定义，**未定义 0**（t27 判据） | ✅ |

---

## 7. 无障碍

### 7.1 键盘与焦点（6/6 通过）

#### 7.1.1 完整 Tab 遍历（1280 首页）

| 检查项 | 实际结果 | 判定 |
|---|---|---|
| 遍历完整性 | **43 站**（42 个可聚焦 + body），**循环点 -1**（未提前回绕，遍历完整） | ✅ |
| 焦点环可见 | **42/42 全部可见**，统一 `outline: 2px rgb(7, 90, 81)`（= `--accent`）+ `outline-offset: 2px` | ✅ |
| 焦点环不可见数 | **0** | ✅ |

站点链：`a.nav-item` ×11（219×34）→ `button#newPlaylist.mini`（32×32）→ `button#sideCollapse.side-collapse`（219×32）→ `input#searchInput`（294×16）→ `button#searchBtn.icon-btn`（32×32）→ `button#rootsBtn.btn.ghost`（50×32）→ `button#scanBtn.btn.ghost`（74×32）→ `button#themeBtn.btn.ghost`（100×32）→ `button#logoutBtn.btn.ghost`（50×32）→ `a.btn.small`（66×32）→ `button#weakPwClose.icon-btn`（32×32）→ `button#homeRoam.hero-card.hero-roam`（239×132）→ `a.hero-card.hero-fav` / `.hero-recent` / `.hero-added`（239×132）→ `div#homeRail.rail`（990×210）→ `article.card.rail-card`（156×200）→ `button.play-fab`（32×32）→ `a`（52×22「全部歌曲」）→ `button.hs-play` ×3（32×32）→ `div#pLyric.p-lyric`（153×2）→ `button#prevBtn.icon-btn`（32×32）→ `button#playBtn.play-btn`（38×38）→ `button#nextBtn.icon-btn` / `button#modeBtn.icon-btn`（32×32）→ `input#seek`（232×22）→ `button#favBtn.icon-btn` / `button#lyricBtn.icon-btn` / `button#queueBtn.icon-btn`（32×32）→ `input#volume.vol`（92×22）→ body

#### 7.1.2 焦点陷阱（三处浮层，全部通过）

| 浮层 | 首焦点 | 站数 | Tab 回绕 | 焦点逃出 | 焦点环不可见 | Esc 后焦点归位 |
|---|---|---:|---|---:|---:|---|
| `#rootsModal` | `button.icon-btn` | 5 | ✅ | **0** | **0** | `button#rootsBtn.btn.ghost` ✅ |
| `#lyricsPage` | `button#lyExpand.ly-round` | 9 | ✅ | **0** | **0** | `button#lyricBtn.icon-btn` ✅ |
| `#queueDrawer` | `button.icon-btn` | 2 | ✅ | **0** | **0** | `button#queueBtn.icon-btn` ✅ |

站点链：
- roots：`button.icon-btn → input#rootInput → button#rootAdd.btn.primary → button#rootsClose.icon-btn → button.icon-btn`
- lyrics：`button#lyExpand.ly-round → input#lySeek → button#lyPrev.ly-skip → button#lyPlay.ly-play → button#lyNext.ly-skip → section#lyBody.ly-body → a.btn.ghost.small → button#lyClose.ly-round → button#lyExpand.ly-round`
- queue：`button.icon-btn → button.icon-btn`（队列为空，仅头部两个按钮）

#### 7.1.3 浮层开合与真实可见性（通过）

| 浮层 | 关闭态 | 打开态 | 判定 |
|---|---|---|---|
| `#lyricsPage` | `display:grid` / `visibility:hidden` / `opacity:0` | `class="lyrics-page open"` / `visibility:visible` / `opacity:1` / box 1280×900 | ✅ |
| `#queueDrawer` | `display:flex` / `visibility:hidden` | `class="drawer open"` / `visibility:visible` / box 360×796 @(920,0) | ✅ |
| `#rootsModal` | `display:none`（`hidden` 属性） | `display:grid` / `visibility:visible` / `opacity:1` / box 1280×900 | ✅ |
| `#dlg` | `display:none`（`hidden` 属性） | — | ✅ |

关闭后 Esc 焦点归位三处全部命中打开按钮（见 §7.1.2）。

#### 7.1.4 浮层内图标渲染（通过）

| 浮层 | 图标总数 | 零尺寸（`getBoundingClientRect` 0×0） |
|---|---:|---:|
| `#lyricsPage` | 5 | **0** |
| `#queueDrawer` | 1 | **0** |

关闭按钮实测：`#lyClose` box **44×44**（svgBox 20×20，`#i-chevron-down`）；`#queueDrawer` 头部关闭按钮 box **32×32**（svgBox 20×20，`#i-close`）。

#### 7.1.5 图标零尺寸归因（通过 —— 探针假阳性已排除）

登录后全页扫描 `svg use`，零尺寸宿主 **4 个**，按祖先链归因**全部是宿主正常隐藏**：

| 符号 | 宿主 | 归因 |
|---|---|---|
| `#i-sidebar` | `button#sideExpand.side-expand` | 自身 `display:none`（侧栏展开按钮，仅折叠态显示）✅ |
| `#i-menu` | `button#menuBtn.icon-btn.only-mobile` | 自身 `display:none`（桌面档隐藏汉堡菜单）✅ |
| `#i-close` | `button#rootsClose.icon-btn` | 祖先 `div#rootsModal.modal` `display:none` ✅ |
| `#i-close` | `button#dlgClose.icon-btn` | 祖先 `div#dlg.modal` `display:none` ✅ |

**口径记录**：早一轮探针只看 svg 自身的 `display` / `visibility`，未沿祖先链归因，把这 4 个报成「零尺寸可见」——属**探针判据缺陷导致的假阳性**，已按 captain 指示改用祖先链归因。

#### 7.1.6 零 console error（通过）

| 场景 | console error |
|---|---:|
| 登录前（首页加载） | 1（`Failed to load resource: 401 /api/auth/me`，登录前预期） |
| 登录后（全流程 + 三处浮层开合 + 四档主题切换） | **0** |
| 六档矩阵（375/768/1280 × light/dark） | **0**（唯一 1 条为登录前 401） |

### 7.2 触达（0/1 通过）❌

阈值：**桌面 ≥ 32px、触屏 ≥ 44px**。

#### 7.2.1 不通过明细

| 元素 | 1280（阈值 32） | 768（阈值 44） | 375（阈值 44） |
|---|---|---|---|
| `input#searchInput` | 294×**16** ❌ | 686×**20** ❌ | 293×**20** ❌ |
| `input#seek` | 232×**22** ❌ | 618×**22** ❌ | 225×**22** ❌ |
| `input#volume.vol` | 92×**22** ❌ | — | — |
| `div#pLyric.p-lyric` | 153×**2** ❌ | — | — |
| `a`（全部歌曲） | 52×**22** ❌ | — | 56×**23.2** ❌ |

1280 档 **5 项**、375/768 档 **3 项** 不达标。

#### 7.2.2 根因与位置

| 元素 | 位置 | 根因 |
|---|---|---|
| `#searchInput` | `tingyu/web/css/layout.css:179`（`.search { min-height: var(--hit) }`）+ `:202`（`.search input { height: 100% }`） | flex 容器无确定 `height` 时 `height:100%` 解析为 `auto` → input 实际 16px（1280）/ 20px（触屏），容器的 `min-height` 不传递给子元素 |
| `#seek` / `#volume` | `tingyu/web/css/components.css:129`（`input[type="range"] { height: 22px }`） | 仅 `responsive.css:252` 的 `.settings .field input[type="range"]` 有 `min-height: var(--hit)`，播放条的两个 range 没有 |
| `#pLyric` | `tingyu/web/index.html:146` | 无歌词时两个 `<span>` 均为空 → 高度塌到 2px。**键盘可达**（`role="button" tabindex="0" aria-label="查看完整歌词"` + `lyrics.js:301` `$('#pLyric').onclick = openLyrics`），但指针触达面积不足 |
| `a`（全部歌曲） | `tingyu/web/css/layout.css:77`（`.nav-item { min-height: 34px }`） | 该 `a` 不带 `.nav-item` 类，未继承 `min-height` |

#### 7.2.3 触达 token（供对照）

| 档 | `--hit` | `--hit-min` | `--row-h` | `--fs-body` |
|---|---:|---:|---:|---:|
| 375 | 44px | 32px | 56px | 17px |
| 768 | 44px | 32px | 56px | 17px |
| 1280 | 32px | 32px | — | 13px |

> **`--hit-min` 列作废**：captain 实测确认该 token 全仓仅 `tokens.css:102` 一处定义、**零引用**，`UI-REFACTOR-SPEC.md:220` 所谓「验收脚本断言用」不成立，TYPO-SPEC §9.3 O-3 已指派 **t32 删除**。本表保留该列仅为反映 t5 绑定字节下的实际 CSS 变量值，t24 复测时应确认已移除。

#### 7.2.4 复现

`_qa_probe11.mjs`（`touch` 阶段，元素级 `getBoundingClientRect` 扫描，三档宽度 × 明暗两套主题）+ `_qa_probe19.mjs`（1280 完整 Tab 遍历的 `small` 列表）。

---

### 7.3 无障碍 P0 逐条（9/9 通过）

方法：`_qa_probe20.mjs` + `_qa_probe21.mjs`（订正判据后重跑）。审计报告 §4 的 P0-1 / P0-2 / P0-3 / P0-5 / P0-6 与 P1-6 / P1-7 / P1-9 逐条给证据。

| # | P0 项 | 操作 | 实际结果 | 判定 |
|---|---|---|---|---|
| 7.3.1 | 空格可激活聚焦按钮 | `focus()` `#rootsBtn` → CDP 发 Space → 读 `#rootsModal` 状态与焦点 | `before` `class="modal hidden"` / `display:none` → **空格后** `display:grid` + 焦点移入 `#rootsClose` | ✅ 通过 |
| 7.3.2 | `#rootsModal` 焦点移入 + 陷阱 + Esc + 归位 | 见 §7.1.2 | 5 站 Tab 回绕、逃出 **0**、Esc 后焦点归还 `#rootsBtn` | ✅ 通过 |
| 7.3.3 | `#lyricsPage` 焦点移入 + 陷阱 + Esc + 归位 | 见 §7.1.2 | 9 站 Tab 回绕、逃出 **0**、Esc 后焦点归还 `#lyricBtn`；页内 5 图标零尺寸 **0** | ✅ 通过 |
| 7.3.4 | `#queueDrawer` 焦点移入 + 陷阱 + Esc + 归位 | 见 §7.1.2 | 2 站 Tab 回绕、逃出 **0**、Esc 后焦点归还 `#queueBtn`；抽屉内 1 图标零尺寸 **0** | ✅ 通过 |
| 7.3.5 | `#playBtn` aria-label 随状态更新 | 载入可播曲目（`audio.readyState=4` / `currentTime=2.879` / `pTitle=潮线测试曲`）→ 播放 → 暂停 → 再播 | 播放中 `暂停` → 暂停后 `播放` → 再播 `暂停`；`title` 同步；**暂停时变 ✅ / 再播时变 ✅** | ✅ 通过 |
| 7.3.6 | `#modeBtn` aria-label 随状态更新 | 连点 4 次读 aria-label | `播放模式：单曲循环` → `播放模式：随机播放` → `播放模式：列表循环` → `播放模式：单曲循环`；**3 个不同值**，循环闭合 | ✅ 通过 |
| 7.3.7 | `#favBtn` 有 `aria-pressed` 且可切换 | 载入曲目后点 2 次 | `aria-pressed` `false` → `true` → `false`；`aria-label` 恒为 `收藏当前歌曲`；**切换 ✅ / 复原 ✅** | ✅ 通过 |
| 7.3.8 | JS 平滑滚动遵守 reduced-motion 与应用内动效开关 | `Emulation.setEmulatedMedia` 切 `prefers-reduced-motion` + 读 `window.TY.scrollBehavior()` 与 `<html>` 属性 | reduced 下 `scrollBehavior()` 返回 **`auto`**、`matchMedia` 命中；normal 下返回 **`smooth`**；CSS 层 `html{scroll-behavior}` 恒为 `auto`（不写死 smooth）；应用内开关 `theme.js:101-102` `root.setAttribute('data-motion','reduced')` / `removeAttribute`，`ty_motion=normal` 时无属性（正确），`themes.css:28-39` 有 `html[data-motion="reduced"]` 规则 | ✅ 通过 |
| 7.3.9 | 移动端侧栏抽屉关闭态不在焦点顺序与无障碍树中 | 375 档读 `.sidebar` 计算样式 + 扫可见可聚焦元素 + `#menuBtn` `aria-expanded` | 关闭态 `display:flex` / **`visibility:hidden`** / `focusableTotal=13` 但 **`focusableVisible=0`** / `menuBtnExpanded=false`；打开态 `visibility:visible` / `focusableVisible=12` / `menuBtnExpanded=true`；Esc 后 `visibility:hidden` / `focusableVisible=0` / `menuBtnExpanded=false` / 焦点 `#rootsBtn` | ✅ 通过 |

**补充：三条滑块 `aria-valuetext`**（t8 收口项，同轮验证）：`#seek` = `1 秒，共 3 秒` / `#volume` = `音量 90%` / `#lySeek` = `1 秒，共 3 秒`，**全部齐备** ✅。

**补充：`#dlg` 确认 modal**（`TY.dialog({title,body})`）：`display:grid` / `#dlgTitle`=`qa 确认` / `#dlgBody`=`qa 探针` / `#dlgOk` ✅ / `#dlgCancel` ✅ / `#dlgClose` ✅ / 首焦点 `#dlgClose` / Esc 后 `display:none` / **0 报错** ✅。

#### 7.3.1 订正记录：上一版判据是假阳性

`#rootsModal` 的开关机制是 **`class="modal hidden"`**（`index.html:218` `<div class="modal hidden" id="rootsModal" role="dialog" aria-modal="true" aria-labelledby="rootsTitle">`；`roots.js:35` `m.classList.remove('hidden')` / `roots.js:42` `m.classList.add('hidden')`），**不是 `hidden` 属性**。`_qa_probe20.mjs` 第一版判据写成 `m.classList.contains('open') || !m.hasAttribute('hidden')`，导致 `before` 误报为「已打开」→ 判 `pass=False`。订正为 `!m.classList.contains('hidden') && getComputedStyle(m).display !== 'none'` 后重跑通过。

**已知探针局限（t23/t24 勿踩）**：CDP `Input.dispatchKeyEvent` 只发 `keyDown`/`keyUp` 不带 `text` 时，**Space 能激活 `<button>`（走 keyup 路径）但 Enter 不能（走 keypress 路径，需要 `text:'\r'`）**。实测 `#rootsBtn` 空格 ✅ / Enter ❌ —— 是探针局限不是缺陷。

### 7.4 路由与浮层可达（8/8 通过）

方法：`_qa_probe20.mjs` P5/P6 逐个 `location.hash = …` → 等 1.1–1.6s → 读 `#view` 文本 / 子节点数 / `.nav-item.active` / 增量 console error。

#### 7.4.1 11 个导航路由逐个遍历

| 路由 | `#view` 子节点 | `#view` 高 | `.nav-item.active` | 新增报错 | 首屏文本 | 判定 |
|---|---:|---:|---|---:|---|---|
| `#/home` | 6 | 782 | `#/home` | 0 | `你好，admin 3 首 · 1 张专辑` | ✅ |
| `#/favorites` | 2 | 782 | `#/favorites` | 0 | `我的收藏0 首 这里还没有歌曲` | ✅ |
| `#/history` | 2 | 782 | `#/history` | 0 | `最近播放3 条 标题专辑格式时长 1` | ✅ |
| `#/albums` | 2 | 782 | `#/albums` | 0 | `专辑1 张 测试专辑 未知艺术家` | ✅ |
| `#/artists` | 2 | 782 | `#/artists` | 0 | `艺术家1 位 合并规则 未知` | ✅ |
| `#/genres` | 3 | 782 | `#/genres` | 0 | `风格1 类 · 1 张专辑 未分类1 张` | ✅ |
| `#/tracks` | 2 | 782 | `#/tracks` | 0 | `歌曲3 首 全部播放 标题专辑格式时长 1` | ✅ |
| `#/folders` | 4 | 782 | `#/folders` | 0 | `文件夹1 个子目录 · 0 首 C:\Users\Z\AppData\Local\Temp\tyqa\music` | ✅ |
| `#/online` | 9 | 782 | `#/online` | 0 | `在线搜歌 服务未连接 搜歌曲 搜歌手 搜歌单` | ✅ |
| `#/scrape` | 2 | 782 | `#/scrape` | 0 | `刮削 上传去向：C:\Users\Z\AppData\Local\Temp\tyqa\music\上传\<日>` | ✅ |
| **`#/settings`** | **2** | 782 | `#/settings` | **0** | **`设置 听屿 v1.2.8 · admin 服务器 曲库 音质 在线源 播放 界面 连接 账户 高级 …`** | ✅ **t36 修复后通过** |

#### 7.4.2 ✅ 已闭合（t36）：`#/settings` 整页崩溃

**原缺陷**（t20「界面字号设置项（`data-fontsize` 三档）」引入）：

| 项 | 值 |
|---|---|
| 现象 | `#/settings` 渲染成 `router.js` 的错误态：`这个页面打不开` / `fontSize is not defined` / `回到首页返回上一页` |
| console error | **0** —— `router.js` 捕获异常并渲染错误态，异常不冒到 console |
| 门禁 | `node --check` ✅（只查语法）/ `check_api_contract` ✅（只查 `/api/`）/ `check_assets` ✅ / `check_docs_counts` ✅ / `check_acceptance` ✅ —— **四道门禁加语法检查全部抓不到** |
| 根因 | `tingyu/web/js/theme.js` 已导出 `fontSize`（`:230`）/ `setFontSize`（`:238`）/ `FONTSIZE_LABEL`（`:219`）/ `FONTSIZE_KEYS`（`:218`），但 `tingyu/web/js/views-settings.js:4` 的解构清单**缺这四个符号** |
| 调用点 | `views-settings.js:1566` `const paintFontSizeSeg = () => paintSeg('#setFontSizeSeg [data-fontsize-seg]', 'fontsizeSeg', fontSize());`（`:1571` 在 `paintUiState` 里调）；`:1592` `b.onclick = () => { setFontSize(b.dataset.fontsizeSeg); paintUiState(); toast('界面字号：' + FONTSIZE_LABEL[fontSize()]); }` |

**t36 修法**：`views-settings.js:4` 解构清单补入 3 个符号 —— `FONTSIZE_LABEL`（`DENSITY_LABEL` 之后）、`fontSize`（`fmtWhen` 之后）、`setFontSize`（`setDensity` 与 `setLyFont` 之间）。`FONTSIZE_KEYS` **未加**（全文件 grep 零命中，控件用硬编码三元组）。

**CDP 复测（16:09，`_qa_probe22.mjs`，9/9 全通过）**：

| 判据 | 结果 |
|---|---|
| `pageNotBroken` | ✅ `broken=false`（P1 与刷新后 P3 两次均为 false） |
| `fontSizeSegPresent` | ✅ `#setFontSizeSeg` 存在，3 个按钮（小 / 标准 / 大） |
| `fontSizeSwitchWorks` | ✅ 三档逐档点击：`html[data-fontsize]` 与 `localStorage.ty_fontsize` 同步、单选唯一、toast 正确；`body` 字号 **small 13px / normal 15px / large 17px** |
| `fontSizePersists` | ✅ 设 `large` → 硬刷 → `htmlFontsize=large` / `lsFontsize=large` / `selected=[large]` / `fsBody=17px` |
| `allFiveGroupsPresent` | ✅ 5 组 radiogroup 全在：`#setThemeSeg`（3）/ `#setAccentDots`（4）/ `#setDensitySeg`（3）/ `#setMotionSeg`（2）/ `#setFontSizeSeg`（3） |
| `otherFourGroupsWork` | ✅ 四组各点一个**当前未选中**项，选中态正确迁移：主题 `auto→light` / 强调色 `blue→cyan` / 密度 `normal→compact` / 动效 `normal→reduced` |
| `noConsoleError` | ✅ **0** |
| `noHttpError` | ✅ **0**（无 ≥400 响应） |

> **复测踩坑（t24 勿踩）**：① 服务是 `//go:embed web` 编译期快照，**改了 `web/` 必须重新 `go build`**，否则服务仍供旧文件（qa 重建后 PID 5468）。② 用 `-match 'FONTSIZE_LABEL'` 判「已修」是**假阳性**（该串在文件别处也出现），必须用带词边界的正则查 line 4。

**建议加防回归验收**：t24 重新遍历 11 个路由并断言 `#view` 文本**不含**「这个页面打不开」—— 这条比 console error 可靠（`router.js` 的错误态会吞掉异常）。

#### 7.4.3 搜索 / 歌单详情 / 专辑详情 / 登录卡 / 确认 modal

| 检查项 | 操作 | 实际结果 | 判定 |
|---|---|---|---|
| 搜索结果 | 填 `#searchInput`=`潮线` → 点 `#searchBtn` | hash `#/search/%E6%BD%AE%E7%BA%BF`，`#view` = `搜索「潮线」1 首 / 0 专辑 歌曲 标题专辑格式时长 1`，0 报错 | ✅ 通过 |
| 登录卡 | 读 `.login-card` | box **360×303** @(460,299)，`background-color: rgb(255,253,248)`，`border-radius: 16px`；`#username` type=text label「用户名」/ `#pw` type=password label「密码」/ `#loginForm` 存在 | ✅ 通过 |
| 确认 modal | `TY.dialog({title:'qa 确认', body:'qa 探针'})` | 见 §7.3 补充 | ✅ 通过 |
| 目录 modal | `#rootsBtn` → 空格/点击 | 见 §7.3.1 / §7.1.2 | ✅ 通过 |
| 队列抽屉 / 歌词页 | 见 §7.1.2 / §7.1.3 | 见 §7.1.2 / §7.1.3 | ✅ 通过 |
| 歌单详情 `#/playlist/:id` | 找 `#sidePlaylists a[data-plid]` | **测试库无歌单**（`found=False`）→ 未覆盖，**t24 需在有歌单的库上补测** | ⚠️ 未覆盖 |
| 专辑详情 `#/album/:id` | 找 `#view a[href^="#/album/"]` | **`#/albums` 页面有 1 张专辑但选择器未命中**（`found=False`）→ 需换选择器补测，**t24 必测** | ⚠️ 未覆盖 |

**未覆盖说明**：测试库只有 3 首 / 1 张专辑 / 0 个歌单，`#/playlist/:id` 与 `#/album/:id` 两条详情路由本轮**未能实测**。t24 需在有歌单与多专辑的库上补测，并断言 `#view` 不含「这个页面打不开」。

---

## 8. 按 captain 指示不在 t5 判绿的部分

### 8.1 排版与字号 —— **已派修，结论见 t24**

| 相关任务 | 状态 |
|---|---|
| t17 排版与字号现状实测盘点 | completed（`docs/tingyu/TYPO-AUDIT-2026-12-11.md`） |
| t18 排版与字号规范增补 | completed（`docs/tingyu/TYPO-SPEC-2026-12-11.md` v1.3） |
| t19 排版与字号落地（CSS 侧） | **in_progress**（css-eng 施工中） |
| t20 界面字号设置项（`data-fontsize` 三档） | completed（**但引入 `#/settings` 整页崩溃，见 §7.4.2**） |
| t23 排版与字号验收 | pending，**deps 已加 t32 / t33 / t34** |
| t32 行高 token 映射修正 + 删除 `--hit-min` | pending |
| t33 `views-library.js:540` 改 `var(--fs-label)`（12px → 13px） | pending |
| t34 （t23 新增 dep） | pending |
| t31 `index.html` 首帧内联 `data-fontsize` | pending |

t5 期间 CSS 字节已因 t19/t26/t28 漂移（`layout.css` `f86148aa→eaee9cd7`、`responsive.css` `d526be3d→bb9984b7`、`tokens.css` `d4496599→dd1a54fe`、`views.css` `e0d7817f→baef5671`）。**t5 不对排版与字号判绿**。

**captain 已识别的 t32 待修缺陷**（t5 不判绿，t24 复测）：

| 位置 | 现状 | t32 修法 |
|---|---|---|
| `components.css:226` `.card .t` | `--lh-loose` | 改 `--lh-snug` |
| `layout.css:86` `.nav-item` | `--lh-loose` | 改 `--lh-snug` |
| `layout.css:315` `.p-title` | `--lh-snug` | 改 `--lh-tight` |
| `layout.css:324` `.p-sub` | `--lh-snug` | 改 `--lh-tight` |
| 4 处 `line-height: 1.3` + 1 处 `1.5` | 漏网未归一 | 归一到 token |
| `components.css:409` | `calc(var(--fs-caption) * 1.35)` 与同块 `line-height: var(--lh-snug)` 不一致 | 同步 |

**已确认不判红**：「还没有歌单」12px → 13px 是 TYPO-SPEC §2.6 要求的**预期变化**（`views-library.js:540` 改用 `var(--fs-label)`，默认档 13px），t33 执行中。**本报告未把该项判红。**

### 8.2 `#upZone` 双触发 / `.rail-card` 语义 / 抽屉焦点 —— **已派修，结论见 t24**

| 相关任务 | 状态 |
|---|---|
| t22 无障碍修复（role 兜底双触发 / `.rail-card` 语义 / 抽屉焦点回收） | completed |
| t25 首页歌曲行键盘缺陷（`.home-song` 假控件） | completed |

t5 期间实测到的抽屉焦点归位（§7.1.2，三处浮层 Esc 后焦点全部归还打开按钮）是**在 t22 完成后的树上**跑的，方向正确，但按 captain 指示**最终判定留 t24**。

---

## 9. 遗留待办（t24 需重新执行）

**t5 期间已闭合（本报告已复测）**

| 原待办 | 闭合方式 | qa 复测 |
|---|---|---|
| BLOCKER：`#/settings` 整页崩溃 | **t36** 补 `views-settings.js:4` 三个符号 | 16:09 CDP **9/9 全通过**（§7.4.2） |
| §6.2.1 `.rail-nav` 边界误用装饰级 token | **t40** `views.css:1416` → `var(--line-strong)` | 16:12 CDP 四档 border vs 父 bg **全部 ≥3:1**，与静态复算偏差 ≤0.0004（§6.2.1） |
| §6.2.2 高对比档 `--line` 未加强 | **t40** `tokens.css:318`/`:350` 新增 hc 两档 `--line` | 16:12 CDP hc 两档最坏 **2.2950 / 2.3665**（≥2:1），与 `--line-strong` 取值不同（§6.2.2） |
| `check_docs_counts` 计数漂移 | qa 按合同第 1 条跑 `--fix`（只改 `code-map.md` 一行） | 16:11 `run.mjs` **5/5，exit 0**（§3.5） |

**t39（deps t36，qa 承接）—— 交付项已全部前置完成**

| t39 交付项 | 状态 |
|---|---|
| 11 路由错误态回归巡检 | ✅ 已做（probe20 P5），`#/settings` 已转绿 |
| P0-1 / P0-3 补测 | ✅ 已做（probe21），证据见 §7.3.1 / §7.3.5–7.3.7 |
| `#themeBtn` 三态文案 | ⏳ 待 t38 落地后各测一次（跟随系统 / 浅色 / 深色） |
| settings 五组 seg 交互与持久化 | ✅ 已做（probe22），9/9 全通过 |
| 清理确认 | ✅ 已做（15:50 + 本轮末尾） |

**相关任务编号**：t36（js-eng 修 settings，completed）/ t40（css-eng 修 `--line` 与 `.rail-nav`，completed）/ t37（gate-eng 修 `#plBox` 幻影）/ t38（designer 改 §12.3 §12.7 §12.1）/ t39（qa 路由巡检）/ t35（auditor 最终字节独立评审，deps t32/t33/t31）

**t24 复测范围（captain 16:01 裁定 a–e，16:21 追加 f–g）**

| 项 | 内容 | 备注 |
|---|---|---|
| **(a)** | ~~t40 修复的 `.rail-nav` 边界 + hc 两档 `--line`~~ | **已闭合（实测），不再留给 t24** —— qa 16:12 CDP 复测与 css-eng 静态复算最大偏差 **0.0004**（容差 0.02），四档 border vs 父 bg 3.8447 / 4.4696 / 7.2930 / 5.0370 全 ≥3:1，四档 border 色与 hc 两档 `--line`（`#A89C8A` / `#5E554A`）**逐字命中**。**captain 16:31 确认正式记为「已闭合（实测）」** |
| **(b)** | t41 触达修复（`#searchInput` / `#seek` / `#volume` / `#pLyric` / 「全部歌曲」链接） | qa 首轮实测 8 个元素不达标（§7.2） |
| **(c)** | t42 行高归零（`line-height: 0` 归零项） | qa 首轮实测（§7.2.3 相关） |
| **(d)** | t33 / t34（`views-library.js:540` 改 `var(--fs-label)` 等） | |
| **(e)** | **hc 档整体视觉复查**（captain 新增） | `--line` 全仓 **74 处引用**（views 53 / components 13 / layout 4 / responsive 4），hc 两档一并加强；需截图确认**无视觉过重**（装饰分隔线压过可交互边界）。层次参考：hcLight `--line` `#A89C8A` 比 `--line-strong` `#5E5446` 浅；hcDark `--line` `#5E554A` 比 `--line-strong` `#8A7E6E` **深** —— 深色档取更深是有意的（深色主题里「更弱」= 更接近背景），**按「装饰线弱于可交互边界」判定，不按字面「浅于」** |
| **(f)** | **本地歌单详情标题衬线恢复**（**t44**，css-eng） | `views.css:2718` 衬线白名单死选择器 `.pl-meta h2` → `.pl-meta h1`。**回归修复，非新增视觉变化** —— git 证据：HEAD 的本地歌单详情是 `<div class="page-head"><h1>`（`app.js:4306`），白名单第 1 条 `.page-head h1` 命中 ⇒ **基线标题是衬线**；工作树改成 `.pl-head > .pl-cover + .pl-meta > <h1>`（`views-library.js:495-510`，封面功能）后 `.pl-meta h1` 不在白名单 ⇒ 标题静默丢衬线。`.pl-meta h2` 在 HEAD 与工作树均零命中（HEAD 的 `.pl-meta` 只有在线歌单详情 `app.js:1453`，只含 `plImportState`）。**t24 要测**：`views-library.js:501` 的 `<h1>`（在 `.pl-meta` 内）`getComputedStyle(h1).fontFamily` 是否解析为 `--font-display` 的值；在线歌单 `.pl-meta`（`views-online.js:801`，无标题）**不受影响**；白名单其余 7 条与 `--font-display` / `--lh-tight` / `--ls-display` 取值逐字未动。css-eng 浏览器通道禁用，若只给静态论证，**CDP 实测才是形式闭合** |
| **(g)** | **`#themeBtn` 静态值对齐 auto 态**（**t45**，js-eng，completed） | **t45 已收口**，`index.html:137` 单行原地替换，旧值已彻底清除（全文 grep「切换深色」零命中）。**精确期望值**：① `title="外观：跟随系统（点击切换）"` ← **全角括号**；② `aria-label="外观：跟随系统，点击切换到下一种"` ← **逗号 +「点击切换到下一种」**；③ `<use href="#i-theme-auto">`（symbol 定义在 `:64` 未新增；`#i-theme-dark` 的 sprite 定义仍在 `:65` **未删**）；④ 可见文案 ` 跟随系统` —— **`</svg>` 与文案之间有一个前导空格**。**t24 要测**：① 清空 `localStorage['ty_theme']` 后首帧四项是否已是 auto 态，且 boot 后**无二次跳变**（`theme.js:197` `applyTheme(currentTheme())` 覆盖后值不变）；② 三态循环（`theme.js:189-193` `auto→light→dark→auto`，三次点击回起点）每态四项符合 §12.7.1。**⚠️ 硬判据：title 与 aria-label 是两套不同格式，都冻结 —— 若发现被统一成同一格式，判红**。**规范真源**：`docs/tingyu/UI-REFACTOR-SPEC.md:1548-1596`（auto 行 `:1564`）—— **`TYPO-SPEC-2026-12-11.md` 里没有 §12.7.1**（全文 grep `12.7.1` / `themeBtn` / `点击切换到下一种` 零命中），写报告时别引错文件 |
| **(h)** | **触达修复复测**（**t41**，css-eng，completed；改动 4 处 / 2 个文件） | ① `components.css:140-145` 新增 `.player input[type="range"] { min-height: var(--hit) }`（0,2,1 > `input[type=range]` 的 0,1,1）；② `components.css:927-938` 新增 `a[href="#/tracks"]:not(.nav-item):not(.btn) { display: inline-flex; align-items: center; min-height: var(--hit) }`；③ `layout.css:206-209` `.search input` 加 `min-height: var(--hit)`；④ `layout.css:341-344` `.p-lyric` 加 `min-height: var(--hit)`。**三档期望高度**（「改前」是 qa §7.2 CDP 实测，「改后」是 css-eng 静态推导，**CDP 实测才算闭合**）：`#searchInput` 294×16→**294×32**（1280）/ 686×20→**686×44**（768）/ 293×20→**293×44**（375）；`#seek` 232×22→**232×32** / 618×22→**618×44** / 225×22→**225×44**；`#volume.vol` 92×22→**92×32**（1280，≤820 `display:none`）；`#pLyric` 153×2→**153×32**（1280，≤1180 `display:none`）；`a[href="#/tracks"]` 52×22→**52×32**（1280）/ 56×23.2→**56×44**（375）。**必测副作用**：**轨道/滑块视觉尺寸不变** —— `components.css:147-186` 六条规则（3px 轨 / 13px 拇指 / `--track` / `--accent` / `--thumb-halo`）本轮未碰，Chrome/Safari 把 track 在内容盒内垂直居中，`min-height` 只放大内容盒；**须实测确认拇指仍 13px、轨道仍 3px、未被撑大**。**R4**：`a[href="#/tracks"]` 撑高后 `.section-title h2` 下移约 4px（1280）/ 12px（≤820），行高 23.4→32/44px；链接自身配色 `--accent` / 字号 `--fs-caption` / 内边距 2px 4px 一字未改（`views.css:57-63` 未触碰）。**R5**：`.search` 胶囊 +2px（32→34 / 44→46）；1280 顶栏 56px 固定余 22px ✓，≤820 顶栏 `height:auto` 自动长高 ✓。**R3**：`.p-lyric` ≤1180px `display:none`（`responsive.css:24`）⇒ 768/375 不渲染，qa 原表该两档为「—」，不计入触达判定 |
| **(i)** | **≤820 播放条不溢出**（**t47**，css-eng 施工中） | t41 把 `#seek` 抬到 `--hit` 后，≤820 两行播放条内容溢出加剧：`responsive.css:117-123` 网格（gap 2px、padding 6/6）内容盒 = `--player-h − 2 − 6 − 6` = **94px**；改前 112px（已溢出 18px）、改后 **134px**（溢出 40px）。1280 无此问题（行高 66px vs 内容盒 82px，余 16px）。修复首选 `responsive.css:42` `--player-h: 108px` **单行抬高**（**该行不得拆行**，门禁 R-1 依赖单行格式），硬约束余量 ≥ 8px。**t24 要测**：375 / 768 两档播放条内容**不溢出**（含 `#seek` 44px、`.p-right .vol` 该档 `display:none`）；派生方 `.drawer` / `.toast` / `.view` 位置正确、**12px/8px inset 关系未被破坏**；1280 档 `--player-h` 与布局与改前**逐像素一致** |

**t45 两条留痕（captain 裁定，均不得当作异常清理）**

| # | 留痕 | 依据 | 触发条件 / 判据 |
|---|---|---|---|
| ① | **静态 markup 刻意没有 `data-mode`**（不是遗漏） | `index.html:137` 静态标记只有 title / aria-label / `<use href="#i-theme-auto">` / 文案「跟随系统」四项；`data-mode` 由 `theme.js:159` `btn.dataset.mode = mode` 在 boot 时写入。全仓 grep 确认 `data-mode` / `dataset.mode` **只有 theme.js:159 一个写入点**，CSS（`web/css/*.css` + `style.css`）与其它 12 个模块**零读取** —— 没人读的属性就是死属性（与本轮删掉的 `--hit-min` 死变量同类），加它只扩大契约面 | **当前首帧无差异，不判红**。⚠️ 将来若新增 `[data-mode]` 的 CSS 规则或任何读 `dataset.mode` 的代码，**必须回头给 `index.html:137` 补静态 `data-mode="auto"`**，否则引入首帧差异 |
| ② | **`</svg>` 与「跟随系统」之间的空格是刻意保留的，不得清掉** | 依据一：`theme.js:156` 是 `btn.innerHTML = icon(...) + ' ' + THEME_LABEL[mode]`，boot 后就是这个空格，静态值与它字节一致才真正零 FOUC。依据二（更重要）：git HEAD 的静态值是 `>◐ 深色`（字形 + 空格 + 文案），**t3 把图标换成 `<svg>` sprite 时写成 `</svg>深色` 丢了这个空格** —— 加回空格同时修掉一个 t3 遗留回归，恢复 HEAD 基线间距 | **若实测发现 boot 后文案位置与首帧不一致，那才是缺陷**；若后续有人把它当「异常空白」清掉，**属回归不是清理** |

**t24 已知项（记入报告）**：静态无 `data-mode`，boot 后由 `theme.js:159` 写入，当前零读取者。

**t24 依赖同步补入**：t44 / t45 / t46 / t47。

**门禁与文档**

1. `node tingyu/tools/gates/check_docs_counts.mjs --fix` —— **t24 必须再跑一次**（t41/t42/t33/t34 落地后行数会再变；**不要手改那行**）。qa 本轮已跑过一次（12,894 → 12,896）。
2. ~~同步 `docs/tingyu/DESIGN.md` 色板表~~ —— **qa 已于 16:26 全量重写**（82 行 → 完整 7 节）：头部字节/变量数口径（`tokens.css` 364 行 / 13,763 B；`style.css` 10 行 / 488 B 只含 7 条 `@import`；`check_assets` 实测 **1,553 处引用 / 93 变量名 / 93 定义**，取代旧文档的「204 个变量」）；§2.1 基础两档 12 个 role 全量换成落地值；§2.2 新增强调色四档预设表 + 浅色 12 组对比度实测 + 深色回归；§2.3 新增高对比档全表（含 t40 后的 `--line`）；§2.4 对比度硬约束改为 qa CDP 实测值；§3 新增字号三档表 + `--font-display` 衬线栈；§5 新增密度三档 / 图标档 / z 阶梯；§6 新增动效双层降级 + 高对比非 token 规则；§7 新增三条实现约束（SVG presentation attribute 不支持 `var()` / `.hc` class 无效 / 禁 emoji 图标）。**t24 需确认 t41/t44/t47 落地后 DESIGN.md 是否需再补**
3. 重新评审三个门禁文件的当前字节（t11/t13/t15 的 verdict 覆盖的 sha256 已过期：`check_api_contract.mjs` `425f9c04→950c6074`、`check_assets.mjs` `4a30df3a→f40c2e92` / `899cd087→f40c2e92`、`README.md` `0a7f95ae→5b4f3b9f` / `d9922615→5b4f3b9f`）；t29 的 verdict 覆盖的 CSS 字节也已过期

**对比度与触达**

4. ~~修复或裁定 §6.2.1 `.rail-nav` 边界~~ —— **t40 已修 + qa CDP 复测闭合**
5. ~~修复或裁定 §6.2.2 高对比档 `--line` 未加强~~ —— **t40 已修 + qa CDP 复测闭合**
6. ~~裁定 §6.2.3 `.hero-card` 边界口径~~ —— **captain 16:01 裁定合规、不修**
7. 修复 §7.2 触达 8 个元素 —— **已派 t41，t24 复测（项 b）**

**冻结事实裁定（§5.7）**

9. 裁定 `ty_fontsize` 是否纳入 §12.3 冻结清单（33 → 34 键）—— §5.7.2
10. 裁定 `#themeBtn` 新 aria-label `外观：跟随系统，点击切换到下一种` 是否为冻结值，并同步 `UI-REFACTOR-SPEC.md` §12.7 与依赖它的 acceptance —— §5.7.5
11. 裁定 `tyBrandG` 是否纳入 §12.1 动态 id 清单 —— §5.7.8
12. **修 `UI-REFACTOR-SPEC.md:1383` 的 `#plBox`** → `#plTracks`（或删除），并清理 7 个 acceptance 脚本里的失效选择器（`feature_check.mjs:160` / `fixes_check.mjs:66` / `player_control_check.mjs:90` / `playlist_cover_check.mjs:57-67` / `playlist_play_check.mjs:45-50` / `ui_check.mjs:72-75` / `debug_playlist.mjs:19-34`）—— §5.7.6，与本轮重构无关

**t24 补测项**

13. 在有歌单与多专辑的库上补测 `#/playlist/:id` 与 `#/album/:id` 两条详情路由 —— §7.4.3
14. 重新遍历 11 个路由并断言 `#view` 文本**不含**「这个页面打不开」—— 比 console error 可靠（`router.js` 的错误态会吞掉异常）
15. 确认 `--hit-min` 已被 t32 删除 —— §7.2.3
16. 复测 t32 的 6 处行高映射修正 —— §8.1

---

## 10. 验收方法与证据

### 10.1 环境

| 项 | 值 |
|---|---|
| 服务 | `tingyu-qa` 二进制，`-library` / `-data` 按仓库 README，监听 `127.0.0.1:52199` |
| 浏览器驱动 | **Chrome headless + CDP（Node 内置 `WebSocket` 直连）** —— 见 §10.1.1 |
| 视口 | `Emulation.setDeviceMetricsOverride`（375 / 768 / 1280 × 900，`deviceScaleFactor: 1`） |
| 主题 | `prefers-color-scheme` + `prefers-contrast` + `document.documentElement.dataset.theme` 三路同步 |
| 对比度算法 | WCAG 2.x 相对亮度；**半透明合成后量化到 8bit 再算**（避免 t21 记录的 13 处算术偏差同类错误） |

#### 10.1.1 浏览器路径与启动方式（后续任务复用）

**`mcp__wincu__windows_computer_use_*` 那条通道在本会话禁用**（auditor / designer 报告的 `WCU_DISABLED_IN_SESSION` 属实），本报告**没有**用它。走的是完全独立的一条：

```js
// Node 24 内置 WebSocket + child_process.spawn，零外部依赖、零 MCP 依赖
spawn('C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', [
  `--remote-debugging-port=${PORT}`,
  `--user-data-dir=${PROFILE_DIR}`,   // docs/tingyu/_qa_chromeNN，用完即删
  '--headless=new', '--no-first-run', '--no-default-browser-check',
  '--hide-scrollbars', `--window-size=1280,900`,
  '--force-device-scale-factor=1',
  '--autoplay-policy=no-user-gesture-required', '--mute-audio',
  'about:blank',
])
// → fetch(`http://127.0.0.1:${PORT}/json`) 取 page target
// → new WebSocket(target.webSocketDebuggerUrl)
// → Runtime.evaluate / Input.dispatchKeyEvent / Emulation.* / Network.* / Page.*
```

**已实测可用的 CDP 能力**（t23 / t39 可直接复用，无需降级为静态推算）：

| 需求 | CDP 手段 | 本报告验证位置 |
|---|---|---|
| 三档宽度 | `Emulation.setDeviceMetricsOverride({width,height,deviceScaleFactor,mobile})` | §6.1 / §7.2 |
| 缩放实测 | 同上 `deviceScaleFactor: 2` | `_qa_probe11` |
| 明暗主题 | `Emulation.setEmulatedMedia({features:[{name:'prefers-color-scheme',value:'dark'}]})` | §6.1 四档矩阵 |
| 高对比 | `Emulation.setEmulatedMedia({features:[{name:'prefers-contrast',value:'more'}]})` | §6.1 hcLight / hcDark |
| reduced-motion | `Emulation.setEmulatedMedia({features:[{name:'prefers-reduced-motion',value:'reduce'}]})` | §7.1.3 / §7.3.8（实测 `animationDuration: 1e-05s`） |
| 计算样式 / 几何 | `Runtime.evaluate` + `getComputedStyle(el)` / `getBoundingClientRect()` / `getBBox()` | §6 / §7 全篇 |
| 截图 | `Page.captureScreenshot` | `_qa_shots/` |
| Network 404 | `Network.responseReceived` / `Network.loadingFailed` | §4 |
| console error | `Runtime.consoleAPICalled` / `Runtime.exceptionThrown` | §4.4 / §7.4 |
| 键盘遍历 | `Input.dispatchKeyEvent` + `document.activeElement` | §7.1.1（43 站）/ §7.1.2（三处焦点陷阱） |

**已知探针局限**：CDP `Input.dispatchKeyEvent` 只发 `keyDown` / `keyUp` 不带 `text` 时，**Space 能激活 `<button>`（走 keyup 路径）但 Enter 不能（走 keypress 路径，需要 `text:'\r'`）**。实测 `#rootsBtn` 空格 ✅ / Enter ❌ —— **是探针局限不是缺陷**。t23 / t39 若要测 Enter 激活，必须在 keyDown 里补 `text` 字段。

#### 10.1.2 仓库污染清理（t5 收口已执行）

| 项 | 清理前 | 清理后 |
|---|---:|---:|
| `docs/tingyu/_qa_chrome*` 目录 | 4（`_qa_chrome20`–`23`） | **0** |
| `%TEMP%\tyqa-cdp*` 临时 profile | 0（本轮已随进程清理） | **0** |
| 匹配 `_qa_chrome` / `tyqa-cdp` 的 chrome 进程 | 25（15:50 那轮 17 + 本轮 8） | **0** |

**两轮清理**：15:50（probe20/21 之后，kill 17 个 + 删 2 个目录）与 **16:19**（probe22/23 之后，kill 8 个 + 删 `_qa_chrome22` / `_qa_chrome23`）。两次收口后残留均为 **0**，服务 `52199` 仍在监听（PID 5468，t24 可直接复用）。

**清理命令（先 kill 进程、等 2–3 秒让文件句柄释放、再删目录 —— 顺序不能反，否则 `LOCK` / `Cookies` 必报 os error 32/33）**：

```powershell
Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" |
  Where-Object { $_.CommandLine -match '_qa_chrome|tyqa-cdp' } |
  ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
Start-Sleep -Seconds 3
Get-ChildItem docs/tingyu -Directory -Filter '_qa_chrome*' | Remove-Item -Recurse -Force
Get-ChildItem $env:TEMP -Directory -Filter 'tyqa-cdp*' | Remove-Item -Recurse -Force
```

**注意**：headless Chrome 的 renderer / gpu / utility 子进程会在父进程 `kill()` 后存活并继续持有 profile 锁文件，**必须按 `--user-data-dir` 匹配全部 chrome.exe 进程一起 kill**，只 kill 父进程不够。

**保留的 `_qa_*` 文件**（报告引用需要）：`.mjs` 22 个探针脚本 / `.json` 21 个结果 / `.cjs` 4 个 / `.py` 3 个 / `.txt` 3 个 / `.png` 3 个 —— 全部在 `docs/tingyu/` 下，**不被 `check_assets`（只走 `web/`）与 `check_docs_counts`（只数 `web/` 递归）扫到**，t24 收口后统一删除。

### 10.2 探针清单（`docs/tingyu/_qa_*.mjs`，验收完成后删除）

> **✅ 已于 16:56 全部删除**（72 项：27 个 `_qa_probe*.mjs` + 27 个 `_qa_probe*_result.json` + 6 个 `_qa_read*.cjs` + 3 个 `_qa_contrast*.py` + `_qa_tide10.py` + `_qa_contrast.mjs` + 3 个 `_qa_table{A,B,C}.txt` + 3 个 `_qa_swatch_*.png` + `_qa_chrome24/` 59.1 MB + `_qa_shots/` 6.9 MB）。删前先按 `--user-data-dir` 匹配杀掉 4 个残留 headless Chrome 子进程（`chrome.kill()` 只杀父进程，renderer/gpu/utility 会继续持有 profile 的 `LOCK`/`Cookies`，不杀就删必报 os error 32/33）。服务 PID 11488 同时停掉。
>
> **profile 目录残留确认（合同第 6 条）**：`_qa_chrome17` / `_qa_chrome18` / `_qa_chrome19` 已在 t5 轮（15:36–15:37）删除；`_qa_chrome21` / `_qa_chrome24` 于本轮删除。**16:57 复验：`docs/tingyu` 下 `_qa*` 残留 0、`tingyu/web` 下 `_` 前缀 / `.probe.` / `.tmp.` 残留 0、`_qa_chrome` 进程 0、`tingyu-qa` 进程 0。**（`%TEMP%` 下 `tyqa-cdp*` 临时 profile 也已清空。）
>
> **删除后复验（16:57:17）**：`run.mjs` **5/5 通过，exit 0**；`node --check` 14 个文件**失败 0**；`gofmt -l .` **输出为空**。**探针在 `docs/` 而非 `tingyu/web`，删除不影响 `check_docs_counts` 的 23 文件 / 12,932 行口径。**
>
> **浏览器路径与启动方式见 §10.1.1**（`C:\Program Files\Google\Chrome\Application\chrome.exe` + Node 内置 `WebSocket` 直连 CDP，零 MCP 依赖；`mcp__wincu__windows_computer_use_*` 本会话禁用，本报告未用）。

| 探针 | 用途 |
|---|---|
| `_qa_probe.mjs` / `_qa_probe2`–`7` | 早期分层实测（token 矩阵、DOM id、`/api/` 字面量、触达、图标） |
| `_qa_probe8`–`10` | 四档 token 矩阵、登录页品牌、潮线动画时间线 |
| `_qa_probe11` | 六档（375/768/1280 × light/dark）文本/非文本/触达/图标/console |
| `_qa_probe12`–`13` | 品牌 SVG 三档渲染核 |
| `_qa_probe14` | 潮线渐变 + reduced-motion |
| `_qa_probe15` | 四档（含 hc 两档）元素级文本/非文本对比度 |
| `_qa_probe16` | 图标运行时 `getBBox` + 控制台 + 视图可见性 |
| `_qa_probe17` | 祖先链归因 + 浮层真实可见性 + 三处浮层焦点归位 |
| `_qa_probe18` | WCAG 1.4.11 精确判定（border / bg / shadow 三种区分手段） |
| `_qa_probe19` | 完整 Tab 遍历 + 三处浮层焦点陷阱 |
| `_qa_probe20` | 冻结事实 + 12 路由 + `__tyProbe` + 登录卡 + P0 逐条 + aria-label / class / 内联 onclick |
| `_qa_probe21` | P0-1 订正判据重测 + P0-3 载入曲目后 aria 状态 + 三滑块 `aria-valuetext` + `#/settings` 复测 |
| **`_qa_probe22`** | **t36 复测：`#/settings` 整页 + 字号三档切换/持久化 + 五组 radiogroup（9/9 全通过）** |
| **`_qa_probe23`** | **t40 复测：`.rail-nav` 四档边界 + hc 两档 `--line` token（与 css-eng 静态复算最大偏差 0.0004）** |
| **`_qa_probe24`** | **合同第 4 条：`__tyProbe.state()` 活对象（sameRef / 可见性 / `TY.probeMap` 同一）+ `apply()` 端到端（`unplayable` class + 「不可播」徽标 + 按钮禁用）+ `probe_check.mjs` 不可完成的归因** |
| `_qa_probe25` | t39 首轮：路由巡检 + P0 + seg 方向键 + `#themeBtn` 三态 + 播控 aria（**5 处判据缺陷，见 §10.3**） |
| `_qa_probe26` | probe25 订正重跑：先激活「界面」pane、播放触发器改 `span.link[data-act="play"]`、`passEsc` 判据改 `#rootsBtn` |
| **`_qa_probe27`** | **t39 收口：绑定 16:45:52 字节 + 16:46:36 重建二进制的 12 路由 / P0-1 / P0-3 / `#themeBtn` 三态 / 五组 seg（点击+方向键+持久化）/ t48+t49 排版 / t47 播放条几何（§13）** |
| `_qa_contrast*.py` / `_qa_tide10.py` / `_qa_read*.cjs` | 静态复算与数据提取 |

### 10.3 已知探针缺陷（口径记录）

| 探针 | 缺陷 | 处置 |
|---|---|---|
| `_qa_probe16` | `zeroBoxVisible` 只看 svg 自身的 `display` / `visibility`，未沿祖先链归因 | 登录后 4 个零尺寸宿主全部归因为宿主正常隐藏（§7.1.5），**假阳性** |
| `_qa_probe16` | `VIEWS` 判据只看 `display` 与 `hidden` 属性 | `#lyricsPage` / `#queueDrawer` 关闭态是 `visibility:hidden`（非 `display:none`），被误报为「打开」，**假阳性** |
| `_qa_probe16` | 用 `.click()` 打开浮层而未先 `.focus()` | `trapFocus` 记的 `prevFocus` 是 `BODY`，Esc 后归位到 `BODY`；`_qa_probe17` / `_qa_probe19` 先 `focus()` 再 `click()` 后归位正确，**假阳性** |
| `_qa_probe18` | `hex()` 不处理 alpha | 对半透明 border（`--accent-ring`）误判为高对比度通过；**以 `_qa_probe11` 的合成后数值为准** |
| `_qa_probe11` | Tab 遍历固定 26 站，未遍历完 | 改用 `_qa_probe19` 的完整 43 站遍历 |
| `_qa_probe20` | P0-1 判据写成 `m.classList.contains('open') \|\| !m.hasAttribute('hidden')` | `#rootsModal` 用 `class="modal hidden"` 开关（非 `hidden` 属性）→ `before` 误报「已打开」；订正为 `!classList.contains('hidden') && display !== 'none'` 后重跑通过（§7.3.1） |
| `_qa_probe20` | 登录字段 id 用错（`#loginUser` / `#loginPass` / `#loginBtn`） | 实际是 `#username` / `#pw`，提交走 `#loginForm.requestSubmit()` |
| `_qa_probe20` | 冻结 class 判据用 `[data-rail]` / `[data-lx-oid]` / `[data-co]` 带方括号 | 源码写作 `data-rail="prev"`（不带方括号）→ 3 条误报未命中；实际存在且合规（§5.7.6） |
| `_qa_probe22` | ① 崩在 P2 会丢掉 P1 已采集证据 ② `pick` 助手拼串写错（`'#setThemeSeg [data-seg]="auto"]'`）③ P4 点了**当前已选中**的选项 | ① 加 `process.on('uncaughtException')` 落盘 ② 改 `box + ' [' + attr + '="' + v + '"]'` ③ 改为 `opts.find(b => !isSel(b))` + 判据 `after.length === 1 && after[0] === clicked` |
| `_qa_probe23` | 单次 `Runtime.evaluate` 注入大段助手脚本时 CDP 不回应（unsettled top-level await，exit 1） | 改为 `Page.addScriptToEvaluateOnNewDocument` 在导航前注入 + `evalJS` 加 15s 超时 |
| `_qa_probe24` | 合成行没复刻真实模板，缺 `<em class="probe" data-probe>` | `applyProbeMarks`（`views-online.js:926`/`:954`）只**填**预渲染的 `[data-probe]`（模板见 `:1085`），缺该元素就无徽标可填 → `hasProbeBadge=false` 假阴性；补上 `<td class="num" data-col="size"><span data-size>-</span><em class="probe" data-probe></em></td>` 后 6/6 全通过 |
| `_qa_probe25` | P2 方向键在「界面」pane 未激活时测 | 五组 seg 全在 `#sec-ui[hidden]` 里 → `.focus()` 无效、方向键无响应；**probe26 / probe27 先点 `#secNav [data-setgroup="ui"]` 激活**（`seg_pane.uiHidden=false`）后 5/5 通过 |
| `_qa_probe25` | P4 播放触发器用 `button[data-act="play"]` | `tracks.js:17` 的播放触发器是 **`<span class="link" data-act="play" data-idx="${i}">`**，由 `router.js:69-75` 委托（`ev.target.closest('[data-act]')` → `act === 'play'`）；改用该选择器后 `trackLoaded=true` |
| `_qa_probe25` | `passEsc` 拿 `activeEl === 'rootsBtn'` 比较 | 快照里 `activeEl` 带 `#` 前缀（`'#rootsBtn'`）→ 假阴性；probe26 / probe27 改为 `=== '#rootsBtn'` 后 `passEsc=true` |
| `_qa_probe25` | Enter 用 `rawKeyDown` 且不带 `text` | 走不到 `keypress`；改为 `type:'keyDown'` + `text:'\r'` 后 `passEnter=true` |
| `_qa_probe27` | 首版 `phaseThemeBtn` 访问 `seq[4]`（seq 只有 4 项）→ `TypeError` | 改为 4 次点击 + `period3: seq[0].mode === seq[3].mode`；同时把 7 个 phase 包进 `run()` try/catch 写 `phaseErrors`，避免单 phase 崩掉全量 |
| `_qa_probe27` | `firstPaintIsAuto` 要求 `localStorage['ty_theme'] === 'auto'` | 用户从未选择时该键保持 `null`（**渲染态确为 auto**，aria / title / 图标 / 文本四类都是 auto）；判据应只看渲染态，不是缺陷 |
| `_qa_probe27` | `secH2IsDisplayFont` / `heroTIsDisplayFont` / `plH1IsDisplayFont` 拿 computed 字符串与 token 原始字符串 `===` 比较 | computed 规范化去引号（`ui-serif, Songti SC, …` vs token 的 `ui-serif, "Songti SC", …`）→ 假阴性；**实际三者都是 `--font-display`**（§13.6） |
| `_qa_probe27` | `.pl-meta h1` 真实宿主不渲染（测试曲库 0 歌单） | 注入 `#__qaPlMeta .pl-head > .pl-meta > h1` 读**级联结果**（无内联样式），三档 fs 26/28/32px + fw 600 + `--font-display` 均实测到 |

**跨探针通用陷阱（t24 勿踩）**：

1. **服务是 `//go:embed web` 编译期快照**（`tingyu/main.go:50`）—— 改了 `tingyu/web/` 下任何文件**必须重新 `go build`**，否则服务仍供旧文件。qa 本轮因此重建**三次**（PID 18724 → 5468 → 35076 → **11488**）。**最后一次（16:46:36）是必须的**：qa 16:37 的重建早于 t49 落地，服务供的是 pre-t49 的 `views.css`（served 2,811 行 / 73,225 B vs 磁盘 2,817 行 / 73,633 B），`views.css:2729-2732` 未生效 —— 若在重建前测 §13.6 的 line-height，会读到回归态 `--lh-tight`（1.32/1.35/1.35）而误判 t49 未生效。**t24 开工前务必确认服务二进制的时间戳晚于最后一次 `web/` 改动。**
2. **「已修」判据不能用裸子串匹配**：`-match 'FONTSIZE_LABEL'` 会因该串在文件别处出现而假阳性；必须用带词边界的正则查具体行（`(?<![\w$])FONTSIZE_LABEL(?![\w$])` 查 line 4）。
3. **高对比档不能用 `.hc` class 触发** —— 实现是 `@media (prefers-contrast: more)`，必须 `Emulation.setEmulatedMedia`；`document.documentElement.className = 'hc'` 与 `data-contrast="more"` 属性都**无效**（早期探针的 hc 读数因此全部作废）。
4. **设置页测 seg / 方向键前必须先激活对应 pane** —— `#sec-ui` 默认 `[hidden]`，其内元素不可聚焦（probe25 的 P2 五组全失败根因）。先点 `#secNav [data-setgroup="ui"]`。
5. **播放触发器是 `<span class="link" data-act="play">` 不是 `<button>`** —— 由 `router.js:69-75` 在 `document` 上委托（`ev.target.closest('[data-act]')` → `act === 'play'`）；用 `button[data-act="play"]` 选不到，会让 P0-3 全项假阴性。
6. **判据里的 id 比较要带 `#` 前缀** —— 快照统一用 `ae.id ? '#' + ae.id : tagName`，直接拿 `'rootsBtn'` 比会假阴性。

---

## 11. 口径纪律

1. **「改对了字面、渲染却坏了」的项，文本核对一律记为未闭合，只有渲染核过才算闭合**——与 `UI-BASELINE-2026-12-11.md` §I「门禁绿不等于收工」同一条纪律。典型案例：`core.js` 的 `BRAND_SVG` 曾把 `var(--brand-ink)` 写进 SVG presentation attribute（属性值按受限 CSS 解析器处理，`var()` 判为无效 → 属性被忽略 → `stroke` 变 `none`、渐变变纯黑），文本 grep 判为「已改走 token」，实际是渲染回归。本轮已改判并要求渲染核。
2. **门禁绿不等于收工**：门禁只覆盖机械可判的项（计数、路由、引用存在性、入口唯一性），对比度、触达、焦点、渲染正确性必须靠浏览器实测。
3. **静态提取只能证明「引用 ⊆ 定义」的必要条件**：变量实参（`core.js:454` `icon(o.icon)`）任何静态检查都无法闭合，最终保证只能靠运行时渲染核。
4. **探针假阳性必须归因后再判**：祖先链隐藏、`visibility:hidden` 关闭态、focus 前置条件三类都会产生假阳性。
5. **结论绑定字节**：本报告的每个实测值都绑定 §0 的 sha256；字节漂移后需重新执行，不得沿用。

---

## 12. 未验证清单（captain 16:31 要求独立成节）

> **本节列出的项一律不得判为通过，也不得用「等价验证」替代。** 每一项写明原因与复现条件；t24 按顺序处理。

### 12.1 ❌ 未通过：`tools/acceptance/probe_check.mjs` 端到端可用性

| 项 | 值 |
|---|---|
| 判定 | **未通过**（环境缺口导致脚本跑不完，**既不算代码缺陷、也不算验收通过**） |
| 现象 | `node tingyu/tools/acceptance/probe_check.mjs http://127.0.0.1:52199`（`SY_PASS=admin`）→ **exit 1**，`Error: Uncaught` at `probe_check.mjs:24`（由 `:60` 的 `ev` 触发） |
| 脚本输出 | `✗ 搜到结果 — 正在并行搜索 4 个源…` / `✗ 后台探活已返回结果` / `✓ 每行都带可播性 key — 0 行` / `✓ 探活统计 — good=0 bad=0` |
| 直接原因 | `probe_check.mjs:60-61` `document.querySelector('#onlineList tbody tr')` 为 **null** —— 在线搜索返回 **0 行** |
| 根因 | **测试环境未配置 `SY_ONLINE_URL` sidecar**：`GET /api/online/health` 返回 **503**；页面明示「未配置在线音乐服务：设置 SY_ONLINE_URL 指向 musicdl sidecar」 |
| 复现条件 | 服务 `-library`/`-data` 正常但无 `SY_ONLINE_URL` 环境变量；或 sidecar 未监听。脚本默认 `BASE='http://127.0.0.1:52100'`、`PASS=process.env.SY_PASS \|\| 'admin'`、`PORT=9234` |
| **已验证的边界（不构成等价）** | §5.8 用**合成行**跑通了 `applyProbeMarks`（`views-online.js:922-964`）这条渲染路径：`unplayable` class + 「不可播」徽标 + 按钮禁用。**这只能证明 `applyProbeMarks` 本身无缺陷，不等于 `probe_check.mjs` 端到端可用** —— 脚本的登录、搜索、后台探活、key 检查、统计五段都没有被端到端执行过 |
| **t24 处理顺序（captain 16:31）** | ① **先尝试拉起 sidecar**：`online/service.py`，`PORT=53000`，服务侧配 `SY_ONLINE_URL` 后重跑 `probe_check.mjs`；② **若本环境确实起不来**，保持本节「未验证」状态并补写原因与复现条件，**不得写成通过、不得改成「合成行已验证等价」** |

### 12.2 ⚠️ 未覆盖：歌单详情 `#/playlist/:id`

| 项 | 值 |
|---|---|
| 判定 | **未覆盖**（非不通过） |
| 原因 | 测试曲库（`C:\Users\Z\AppData\Local\Temp\tyqa\music\测试专辑\`，3 首 WAV）**0 个歌单** —— `#sidePlaylists a[data-plid]` `found=False` |
| 关联 | `#plBox` 是规范 §12.6:1383 的**幻影条目**（`git log --all -S 'plBox'` 0 命中、HEAD 与当前树均 0 命中、7 个 acceptance 脚本一直静默返回 0），已派 **t37**；本地歌单详情是否补 `#plBox` 容器 id 由 designer 在 **t38** 给结论 |
| t24 补测条件 | 在**有歌单**的曲库上遍历 `#/playlist/:id`，并同步核对 t37/t38 落地后的选择器 |

### 12.3 ⚠️ 未覆盖：专辑详情 `#/album/:id`

| 项 | 值 |
|---|---|
| 判定 | **未覆盖**（非不通过） |
| 原因 | 曲库有 1 张专辑，但探针选择器 `#view a[href^="#/album/"]` `found=False`（首页/专辑页的专辑卡片可能用 `data-href` 而非 `<a href>`） |
| t24 补测条件 | 定位真实入口选择器后遍历专辑详情 |

### 12.4 ⚠️ 已知保留项（captain 裁定不判红）

| 项 | 说明 |
|---|---|
| `#themeBtn` 首帧与 boot 短暂不一致 | 用户已存 `light` / `dark` 时，首帧按钮先显示「跟随系统」再被 `theme.js:197` `applyTheme(currentTheme())` 覆盖 —— **boot 时序固有，本轮不解决，不判红** |
| 静态 markup 无 `data-mode` | `index.html:137` 刻意不写 `data-mode`，由 `theme.js:159` boot 时写入；全仓 CSS 与其它 12 模块**零读取** ⇒ 当前首帧无差异。⚠️ 将来若新增 `[data-mode]` CSS 规则或读 `dataset.mode` 的代码，**必须回头补静态 `data-mode="auto"`** |
| `</svg>` 后的前导空格 | `index.html:137` 的 `</svg> 跟随系统` 空格是**刻意保留**（`theme.js:156` 是 `icon(...) + ' ' + THEME_LABEL[mode]`；HEAD 基线是 `>◐ 深色`，t3 换 sprite 时丢了这个空格）。**清掉属回归不是清理** |
| `--line` 全档 < 3:1 | 设计意图：规范 `:136` `--line` = 「纯装饰分隔线（不要求 3:1）」，`:137` `--line-strong` = 「可交互边界（≥3:1）」。全仓 74 处 `var(--line)` 引用，交互控件边界一律 `--line-strong` |
| brand-a / brand-b 对浅色 surface 1.56 / 2.75 | logotype 豁免（WCAG 1.4.3 / 1.4.11 对 logo 无对比度要求）；brand-ink on brand-a **9.96** / on brand-b **5.67** ✅ |
| `.hero-card` 边界用 `--line` | captain 16:01 裁定合规不修（239×132 大卡片 + 大段文本标签 ⇒ WCAG 1.4.11「组件可由文本标识」豁免；与 §6.2.4 已判合规的 `.btn.ghost` 同判据同数值） |

### 12.5 t24 收口时必须补报

| 项 | 要求 |
|---|---|
| `docs/tingyu/code-map.md` | 报**最终计数 + sha256**（captain 16:31 要求确认它与**最终树**一致，而不是中间某次 `--fix` 的值）。本轮两次 `--fix` 属授权范围（t5 写入范围本就是 `docs/**`，t24 合同也写明「开工先跑 `--fix` 再跑 `run.mjs`」） |
| 门禁漂移 | t42/t33/t34 已落地、t44/t46/t47 仍在施工 ⇒ **t24 开工前会再漂一次，属正常** |
| 本节各项 | 逐项给出最终判定；未通过项保持「未验证」，不得改写为通过 |

---

## 13. t39 收口：路由错误态巡检 + P0 复测 + 设置页 seg（APG）+ t23 交办项

**绑定字节**：§0 的 **2026-12-11 16:45:52 +08:00**（t44 / t47 / t48 / t49 全部落地后）。
**服务**：`http://127.0.0.1:52199`，PID **11488**（16:46:36 由 `go build` 重建，产物 16,254,464 B）。
**探针**：`docs/tingyu/_qa_probe27.mjs`（CDP 9259）→ `docs/tingyu/_qa_probe27_result.json` 35,009 B。`fatal=null`、`phaseErrors={}`、**`failedReq: []`（零资源失败 / 零 404 / 零 JS 异常）**。
**consoleErrors（7 条，全部非重构引入）**：1× `401 /api/auth/me`（登录前预期）+ 2× `503 /api/online/health` + 4× `503 /api/online/lyric?source=kugou&name=…`（`SY_ONLINE_URL` sidecar 未配置，UI 已明示「服务未连接」）。

> **⚠️ 本节测的是重建后的服务**。qa 上一轮重建（16:37）早于 t49 落地，服务供的是 **pre-t49 的 `views.css`**（served 2,811 行 / 73,225 B vs 磁盘 2,817 行 / 73,633 B）。若在重建前测 §13.6 的 line-height，会读到回归态 `--lh-tight`（1.32/1.35/1.35）而误判 t49 未生效。

### 13.1 路由错误态巡检（12/12 通过）

命令/操作：probe27 `phaseRoutes` 逐条 `Page.navigate` + 900ms settle，读 `#view` 子元素数 / 文本 / 错误态标记。

| # | 路由 | `broken` | `#view` 子元素 | 关键文本 |
|---|---|---|---|---|
| 1 | `#/home` | `false` | 6 | `你好，admin 3 首 · 1 张专辑 漫游 随机 20 首… 收藏 标记喜欢的歌 最近播放 接着上次的听 最近添加 1 张专辑 新入库 最近添加专辑 测试专辑 未知艺术家 最近添加歌曲 全部歌曲 1 潮线测试曲 未知艺术家` |
| 2 | `#/favorites` | `false` | 2 | `我的收藏 0 首 这里还没有歌曲` |
| 3 | `#/history` | `false` | 2 | `最近播放 3 条 标题 专辑 格式 时长 1 潮线测试曲 … 0:03 2 第二首 …` |
| 4 | `#/albums` | `false` | 2 | `专辑 1 张 测试专辑 未知艺术家` |
| 5 | `#/artists` | `false` | 2 | `艺术家 1 位 合并规则 未知艺术家 1 张专辑 · 3 首` |
| 6 | `#/genres` | `false` | 3 | `风格 1 类 · 1 张专辑 未分类 1 张 测试专辑 未知艺术家` |
| 7 | `#/tracks` | `false` | 2 | `歌曲 3 首 全部播放 标题 专辑 格式 时长 1 潮线测试曲 … 第三首 …` |
| 8 | `#/folders` | `false` | 4 | `文件夹 1 个子目录 · 0 首 C:\Users\Z\AppData\Local\Temp\tyqa\music 测试专辑 3 首 这里还没有歌曲` |
| 9 | `#/online` | `false` | 9 | `在线搜歌 服务未连接 搜歌曲 搜歌手 搜歌单 排行榜 下载记录 20 条/源 50 条/源 100 条/源 匹配 智能 歌名精确 歌名包含 歌手 专辑 音质 跟随设置 无损 320k 128k 歌词 自动 网易云 QQ音乐 酷狗 酷我 咪咕` |
| 10 | `#/scrape` | `false` | 2 | `刮削 上传去向：C:\Users\Z\AppData\Local\Temp\tyqa\music\上传\<日期> 上传音乐 把文件拖到这里 选择文件 选择文件夹 mp3 / flac / m4a / aac / wav / ogg / ap` |
| 11 | **`#/settings`** | **`false`** | 2 | `设置 听屿 v1.2.8 · admin 服务器 曲库 音质 在线源 播放 界面 连接 账户 高级 服务器 当前状态 版本 v1.2.8 曲库 3 首 · 1 专辑 · 1 艺术家 在线搜歌 未配置 ffmpeg 可用 访问地址 http:` |
| 12 | `#/search/%E6%BD%AE%E7%BA%BF` | `false` | 3 | `搜索「潮线」 1 首 / 0 专辑 歌曲 标题 专辑 格式 时长 1 潮线测试曲 … 上一页 第 1 / 1 页 · 共 1 首 下一页` |

**判定**：**✅ 通过**（`routesAllClean=true`）。t5 首轮（probe20）的 `#/settings` BLOCKER（`fontSize is not defined`，`viewText="这个页面打不开 fontSize is not defined 回到首页返回上一页"`）**已由 t36 修复**，本页现在正常渲染 8 个 secNav 分组（服务器 / 曲库 / 音质 / 在线源 / 播放 / 界面 / 连接 / 账户 / 高级）。

> `#/search/…` 的 `nav=null` 属正常（搜索结果页不点亮任何导航项）。

### 13.2 P0-1 · `#rootsModal` 键盘激活（3/3 通过）

命令/操作：`#rootsBtn.focus()` → CDP `Input.dispatchKeyEvent` 发 Space / Escape / Enter（Enter 走 `keyDown` + `text:'\r'`，前两轮用 `rawKeyDown` 不带 text 走不到 `keypress`）。
判据：`isOpen = !classList.contains('hidden') && display !== 'none'`（`roots.js:33-38` / `:39-44` 走的是 `hidden` **class** 而非 `open` class）。

| 阶段 | `hiddenClass` | `display` | `isOpen` | `activeEl` | `activeInModal` |
|---|---|---|---|---|---|
| `before` | `true` | `none` | `false` | `#rootsBtn` | `false` |
| `afterSpace` | `false` | `grid` | **`true`** | `#rootsClose` | **`true`** |
| `afterEsc` | `true` | `none` | `false` | **`#rootsBtn`** | `false` |
| `afterEnter` | `false` | `grid` | **`true`** | `#rootsClose` | **`true`** |

| 判据 | 结果 |
|---|---|
| `passSpace`（空格打开 + 焦点进 modal） | **✅ true** |
| `passEsc`（Esc 关闭 + 焦点回 `#rootsBtn`） | **✅ true** |
| `passEnter`（Enter 打开 + 焦点进 modal） | **✅ true** |

**判定**：**✅ 通过**。t8 修的空格劫持（`app.js` 旧全局 keydown 无条件 `preventDefault()` + `click()` 播放键）与 `#rootsModal` 无 `trapFocus` 两个 P0 均已闭合。

### 13.3 P0-3 · aria 状态（4/4 通过）

命令/操作：`#/tracks` → 点 `span.link[data-act="play"]`（`tracks.js:17` + `router.js:69-75` 委托，**不是 button**）→ 交替点 `#playBtn` / `#favBtn` / `#modeBtn`，读 aria 属性 + `audio` 状态。

| 判据 | 实测 | 判定 |
|---|---|---|
| 曲目真载入 | `before.hasSrc=false, paused=true, readyState=0` → `afterPlay.hasSrc=true, paused=false, readyState=4, currentTime=2.53` | ✅ `trackLoaded=true` |
| `#playBtn` aria 跟随播放态 | `playLabelTracks = ["播放","暂停","播放","暂停"]`（初始 → 播放 → 暂停 → 再播） | ✅ `changedOnPlay/Pause/Replay` 全 true |
| `#favBtn` `aria-pressed` 可切换 | `false` → `true` → `false`；`ariaLabel` 恒 `收藏当前歌曲`、`title` 恒 `收藏` | ✅ `favToggles=true` |
| `#modeBtn` aria 跟随模式 | `["播放模式：随机播放","播放模式：列表循环","播放模式：单曲循环","播放模式：随机播放"]`（起点已是列表循环，4 次点击闭合） | ✅ `modeDistinct=3` + `modeClosedLoop=true` |
| 三滑块 `aria-valuetext` | `#seek`=`1 秒，共 5 秒` / `#volume`=`音量 90%` / `#lySeek`=`1 秒，共 5 秒` | ✅ `slidersAllHaveText=true` |

> `#seek` / `#volume` / `#lySeek` 的 `aria-valuenow` 均为 `null` —— 原生 `<input type="range">` 不暴露该属性，浏览器由 `value` / `min` / `max` 推导，**不是缺陷**。

**判定**：**✅ 通过**。

### 13.4 `#themeBtn` 三态（8/8 通过）

命令/操作：读首帧 → 4 次 CDP `Input.dispatchKeyEvent`（Tab 到按钮后 Enter），逐次快照 `aria-label` / `title` / `<use href>` / 文本 / `localStorage['ty_theme']`。

| 态 | `aria-label` | `title` | 图标 | 文本 | `localStorage` |
|---|---|---|---|---|---|
| **首帧（无偏好）** | `外观：跟随系统，点击切换到下一种` | `外观：跟随系统（点击切换）` | `#i-theme-auto` | ` 跟随系统`（**`</svg>` 后有前导空格**） | `null` |
| 第 1 次 | `外观：浅色，点击切换到下一种` | `外观：浅色（点击切换）` | `#i-theme-light` | ` 浅色` | `light` |
| 第 2 次 | `外观：深色，点击切换到下一种` | `外观：深色（点击切换）` | `#i-theme-dark` | ` 深色` | `dark` |
| 第 3 次 | `外观：跟随系统，点击切换到下一种` | `外观：跟随系统（点击切换）` | `#i-theme-auto` | ` 跟随系统` | `auto` |
| 第 4 次 | `外观：浅色，点击切换到下一种` | `外观：浅色（点击切换）` | `#i-theme-light` | ` 浅色` | `light` |

| 判据 | 结果 |
|---|---|
| 三态都出现过 | ✅ `threeStatesSeen=true` |
| 周期为 3 | ✅ `period3=true` |
| aria / title / 图标 / 文本 四类全部匹配 | ✅ `allAriaOk` / `allTitleOk` / `allIconOk` / `allTextOk` 全 true |
| `</svg>` 后前导空格三态都在（§12.4 保留项） | ✅ `hasLeadingSpace=true` |
| 首帧静态 HTML 与运行时逐字一致（t45） | ✅ `index.html:137` 的 `aria-label="外观：跟随系统，点击切换到下一种"` / `title="外观：跟随系统（点击切换）"` / `<use href="#i-theme-auto">` / `</svg> 跟随系统` 与首帧读数**逐字相同** |

**判定**：**✅ 通过**。

> `firstPaintIsAuto=false` 是**探针判据缺陷**（我要求 `localStorage['ty_theme'] === 'auto'`，但用户从未选择时该键保持 `null`）；**渲染态确为 auto**（aria / title / 图标 / 文本四类都是 auto），行为正确。

### 13.5 设置页五组 seg（APG radiogroup）—— 3/3 通过

命令/操作：先点 `#secNav [data-setgroup="ui"]` 激活「界面」pane（**probe25 的 P2 失败根因就是没激活**，五组 seg 全在 `[hidden]` 里不可聚焦），再逐组测点击 / 方向键 / 持久化。

`seg_pane = {uiHidden:false, uiDisplay:"flex", activeGroup:"ui"}`。

**（a）结构（5/5）** —— 全部 `boxVisible=true`、`role=radiogroup`、恰好 1 个 `aria-checked="true"` 且恰好 1 个 `tabindex="0"`：

| 组 | 容器 | `aria-label` | 项（`aria-checked` / `tabindex`） |
|---|---|---|---|
| 主题 | `#setThemeSeg` | `主题` | auto `false/-1`、**light `true/0`**、dark `false/-1` |
| 强调色 | `#setAccentDots` | `强调色` | **cyan `true/0`**、blue / purple / orange `false/-1` |
| 列表密度 | `#setDensitySeg` | `列表密度` | compact `false/-1`、**normal `true/0`**、cozy `false/-1` |
| 动效强度 | `#setMotionSeg` | `动效强度` | **normal `true/0`**、reduced `false/-1` |
| 字号 | `#setFontSizeSeg` | `字号` | small `false/-1`、**normal `true/0`**、large `false/-1` |

**（b）点击（5/5，`singleChecked` / `checkedIsTarget` / `rovingOk` 全 true）**：theme→`auto`（`ty_theme=auto`）、accent→`blue`（`ty_accent=blue`）、density→`compact`（`ty_density=compact`）、motion→`reduced`（`ty_motion=reduced`）、fontsize→`small`（`ty_fontsize=small`）。

**（c）方向键（5/5，`seg_arrowAllOk=true`）** —— 每组 7 键（→ → ← ↓ ↑ Home End）后 `moved` / `single` / `roving` / `focusFollowsCheck` 全部 true，`focusedBefore = {tag:"BUTTON", role:"radio", inBox:true}`：

| 组 | 起点 | → | → | ← | ↓ | ↑ | Home | End | 末态 `localStorage` |
|---|---|---|---|---|---|---|---|---|---|
| theme | light | dark | auto | dark | auto | dark | auto | dark | `dark` |
| accent | cyan | blue | purple | blue | purple | blue | cyan | orange | `orange` |
| density | normal | cozy | compact | cozy | compact | cozy | compact | cozy | `cozy` |
| motion | normal | reduced | normal | reduced | normal | reduced | normal | reduced | `reduced` |
| fontsize | normal | large | small | large | small | large | small | large | `large` |

**（d）持久化（5/5，`seg_persistAllOk=true`）**：硬刷后每组仍是 `single=true` 且 `matches=true`（theme `dark` / accent `orange` / density `cozy` / motion `reduced` / fontsize `large`）。

**判定**：**✅ 通过**（点击 / 方向键 / 持久化 3/3）。t30 的「五组 seg 统一 radiogroup + APG 键盘契约」在最终字节上成立。

### 13.6 t23 交办项 · t48 / t49 排版回归复测（2/2 通过）

**背景**：t49 在衬线白名单块（`views.css:2714-2727`，对 8 个选择器统一 `line-height: var(--lh-tight)`）**之后**新增 `views.css:2729-2732`：

```css
.section-title h2,
.hero-card .hero-t { line-height: var(--lh-display); }
```

`.section-title h2` 三条规则特异性同为 (0,1,1)（`:50-55` / `:2717` / `:2731`），靠**出现顺序**胜出；`.hero-card .hero-t` 裸 `.hero-t`(0,1,0) < 白名单 `.hero-card .hero-t`(0,2,0) < 新增同 (0,2,0) 但更靠后 ⇒ 新增胜出。

**token（三档 small / normal / large）**：`--lh-display` **1.25 / 1.3 / 1.3**；`--lh-tight` 1.32 / 1.35 / 1.35；`--fs-display` **26px / 28px / 32px**；`--fs-body` 13px / 15px / 17px；`--ls-display` `-0.012em`；`--font-display` = `ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC", "STSong", "SimSun", "NSimSun", "Cambria", Georgia, "Times New Roman", serif`。

| 选择器 | 属性 | small | normal | large | css-eng 期望 | 判定 |
|---|---|---|---|---|---|---|
| `.section-title h2` | `line-height` | **21.25px**（fs 17px ⇒ 1.25） | **23.4px**（18px ⇒ 1.30） | **27.3px**（21px ⇒ 1.30） | 1.25 / 1.30 / 1.30 | ✅ 逐档一致 |
| `.section-title h2` | `font-family` | `--font-display` | 同 | 同 | 仍为 `--font-display` | ✅ |
| `.section-title h2` | `letter-spacing` | `-0.204px` | `-0.216px` | `-0.252px` | `--ls-display`（= fs × -0.012） | ✅ |
| `.hero-card .hero-t` | `line-height` | **16.25px**（fs 13px ⇒ 1.25） | **19.5px**（15px ⇒ 1.30） | **22.1px**（17px ⇒ 1.30） | 1.25 / 1.30 / 1.30 | ✅ 逐档一致 |
| `.hero-card .hero-t` | `font-family` | `--font-display` | 同 | 同 | 仍为 `--font-display` | ✅ |
| `.hero-card .hero-t` | `letter-spacing` | `-0.156px` | `-0.18px` | `-0.204px` | `--ls-display` | ✅ |
| **`.pl-meta h1`**（t48） | `font-size` | **26px** | **28px** | **32px** | 26 / 28 / 32 | ✅ 逐档一致 |
| `.pl-meta h1` | `font-weight` | **600** | **600** | **600** | 600 | ✅ |
| `.pl-meta h1` | `font-family` | `--font-display` | 同 | 同 | `--font-display`（t44 白名单） | ✅ |

**判定**：**✅ 通过**（t48 + t49 均与 css-eng 期望值逐档一致）。

> **`.pl-meta h1` 的测法**：测试曲库 0 歌单（`#sidePlaylists a[data-plid]` = 0），真实宿主不渲染 ⇒ 注入 `#__qaPlMeta .pl-head > .pl-meta > h1` 读**级联结果**（该元素只被 CSS 规则命中，无内联样式）。三档 `line-height` = 34.32 / 37.8 / 43.2px（= fs × 1.32）、`letter-spacing` = `-0.312` / `-0.336` / `-0.384px`。
>
> **`secH2IsDisplayFont` / `heroTIsDisplayFont` / `plH1IsDisplayFont` 报 `false` 是探针判据缺陷**：我把 `getComputedStyle` 的去引号字符串与 token 原始带引号字符串直接 `===` 比较（computed 规范化成 `ui-serif, Songti SC, …`）。**实际三者都是 `--font-display`**。

### 13.7 t23 交办项 · t47 播放条几何（3/3 通过）

命令/操作：CDP `Emulation.setDeviceMetricsOverride` 三档，读 `--player-h` / `--player-inset` / `.player` box / `#view` box / 控件盒 / 文档溢出。

| 档 | `--player-h` | `--player-inset` | `.player` box | **占视口高** | `#view` box | **内容区占视口高** | 控件盒 | `controlsOverflow` | `docOverflowX/Y` |
|---|---|---|---|---|---|---|---|---|---|
| **375×667** | `160px` | `calc(8px + 0px)` | 359×160 @top=499 | **23.99%** | 375×373.63 | **56.02%** | 212×44 | 103 | 0 / 0 |
| **768×1024** | `160px` | `calc(8px + 0px)` | 752×160 @top=856 | **15.63%** | 768×781 | **76.27%** | 212×44 | 103 | 0 / 0 |
| **1280×900** | `84px` | `12px` | 1020×84 @top=804 | **9.33%** | 1044×782 | **86.89%** | 158×38 | 44 | 0 / 0 |

**判定**：**✅ 通过**。t47（`responsive.css:42` `--player-h: 108px` → `160px`）实测生效：

- **占视口高 23.99% / 15.63%** —— 与 css-eng 静态推算的 **24.0% / 15.6%** 一致（该推算是在浏览器通道禁用下的推导，本节为 CDP 实测）。
- **内容区未被压得过小**：375 档 `#view` 仍占 **56.02%** 视口高、768 档 **76.27%**、1280 档 **86.89%**。按 captain 指示，**24% / 15.6% 作为「触达不降级」的已知取舍写入交付说明**，qa **未自行回退触达**。
- `controlsOverflow` = 控件底边 − 播放条顶边：375/768 为 103px（播放条高 160 ⇒ 控件完全在条内）、1280 为 44px（播放条高 84 ⇒ 同样在条内）⇒ **控件未溢出播放条**。
- 三档 `docOverflowX = 0` / `docOverflowY = 0` ⇒ **无横向/纵向溢出**。

### 13.8 本节汇总

| # | 检查项 | 实际结果 | 判定 |
|---|---|---|---|
| 13.1 | 路由错误态巡检 | 12/12 `broken=false`；`#/settings` 的 t36 修复已生效 | ✅ 通过 |
| 13.2 | P0-1 `#rootsModal` 键盘 | `passSpace` / `passEsc` / `passEnter` 全 true | ✅ 通过 |
| 13.3 | P0-3 aria 状态 | 曲目真载入 + 播放/收藏/模式/三滑块 4/4 | ✅ 通过 |
| 13.4 | `#themeBtn` 三态 | 8/8 判据通过；首帧静态 HTML 与运行时逐字一致 | ✅ 通过 |
| 13.5 | 设置页五组 seg（APG） | 点击 / 方向键 / 持久化 3/3 | ✅ 通过 |
| 13.6 | t48 / t49 排版回归 | line-height 1.25/1.30/1.30、`.pl-meta h1` 26/28/32px + 600，**与 css-eng 期望逐档一致** | ✅ 通过 |
| 13.7 | t47 播放条几何 | 23.99% / 15.63% / 9.33%，三档无溢出，内容区 56.02% / 76.27% / 86.89% | ✅ 通过 |

**t39 结论**：**7/7 通过**，无不通过项。**本节全部读数绑定 16:45:52 字节 + 16:46:36 重建的二进制**；t35 的 verdict 绑定 16:32 字节、已被 t48/t49 覆盖，**引用 t35 结论时须注明这一点**（最终字节由 t43 重新绑定）。
