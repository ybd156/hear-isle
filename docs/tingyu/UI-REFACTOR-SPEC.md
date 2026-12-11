# 听屿 Web 前端 UI 重构规范（整体换肤 + 文件模块化）

- 版本：v1.3 / 2026-12-11（v1.3 = t46 裁定落条文，两项：① **裁定 A** `.pl-meta h2` → **`.pl-meta h1`** 共 5 处落点（§3.9 白名单 / §12.6 代码块 / `TYPO-SPEC` §4.1 字体栈表 / §4.2 `--ls-display` 表 / §6.2 A 类截断白名单）+ §12.6.2 重写为「已裁定 A = **回归修复**（恢复 git HEAD 基线）」+ §3.9 新增「9 个的构成」补正 + **t44 必须补 `font-size`/`font-weight` 的硬要求**；② **裁定 B** §12.7.1 静态值声明由「待裁定」改为「**t45 已对齐 `auto` 态**」+ 两条刻意取舍（**文案前空格是必需项** / **静态刻意不带 `data-mode`**）。**实现侧由 t44（css-eng）/ t45（js-eng）落地，本轮只改规范**）
  - v1.2 = t38 冻结事实勘误，六项：① §12.1.1 新增 SVG 内部 id 豁免 46 个；② §12.3 键数 33 → **34**，新增 §12.3.1 `ty_fontsize` 与计数口径；③ §12.6 删除幻影条目 `#plBox`、新增 §12.6.1 裁定与 §12.6.2 `.pl-meta h2` 幻影；④ §12.7 `#themeBtn` 改动态三态、新增 §12.7.1；⑤ §5 页面改造表第 13 行同步修正；⑥ R6 键数同步。**实现不动**，全部为规范侧勘误
  - v1.1 唯一改动：§4.3 symbol 清单补入 `i-arrow-right`，合计 44 → **45**，并同步 §4.3 / §11.2 两处 `grep -c '<symbol id="i-'` 判据
- 性质：**施工契约**。css-eng、js-eng、gate-eng、qa 并行施工时以本文件为唯一准绳；本文件与 `docs/tingyu/UI-AUDIT-2026-12-11.md`（现状盘点）冲突时**以本文件为准**，与 `docs/tingyu/DESIGN.md` 冲突时**以本文件为准并由 qa 同步 DESIGN.md**。
- 输入：`docs/tingyu/UI-AUDIT-2026-12-11.md`（555 行）、`docs/tingyu/DESIGN.md`、`docs/tingyu/home.html`（现状快照）、`tingyu/web/{index.html,style.css,app.js}`、`tingyu/tools/gates/*.mjs`、`tingyu/tools/acceptance/*.mjs`。
- 颜色对比度一律按 WCAG 2.x 相对亮度公式实算；阈值：正文 ≥4.5:1、非文本 ≥3:1。**本文件给出的每个色值都已实算，表中数字即验收值。**

---

## 0. 术语与可核对性约定

| 约定 | 含义 |
|---|---|
| 「必须」 | 违反即验收不通过 |
| 「禁止」 | 违反即验收不通过 |
| 「可」 | 允许，未做不扣分 |
| 路径 | 一律相对项目根（`tingyu/web/…` 指前端根，`docs/tingyu/…` 指文档根） |
| 核对方式 | 每条给出 `grep` / 读文件 / 浏览器断言之一；无法核对的表述一律不写 |

---

## 1. 本轮范围

### 1.1 做

1. **整体换肤**：色板、字体、圆角、阴影全部换新为「暖调编辑感」（§2）。保留「潮线」签名元素、保留明暗双轨 + 高对比档的**结构**（三档 token 都必须存在），不保留旧色值。
2. **文件模块化**：`style.css` 拆成 `tingyu/web/css/*.css`（7 个），由 `style.css` 用 `@import` 引入；`app.js` 拆成 `tingyu/web/js/*.js`（13 个），由 `app.js` 用顺序加载器引入。`index.html` **仍只引用 `style.css?v=__ASSET_V__` 与 `/app.js?v=__ASSET_V__` 两个入口**。
3. **图标体系**：内联 SVG sprite 取代全部 Unicode/emoji 字形（§4）。
4. **token 去重**：204 处定义点收敛为唯一变量表（§3.6），删除 `prefers-color-scheme` 兜底块（审计 P2-9，§3.2），强调色四档只留 CSS 一处真相（审计 §3.3.2）。
5. **审计 P0 全部 6 条 + P1 全部 10 条**关闭（§10）。
6. **门禁适配**（§6）。

### 1.2 不做（写了即验收不通过）

| # | 不做 | 理由 |
|---|---|---|
| N1 | 不引入构建步骤（webpack/vite/rollup/tsc/postcss） | 无构建链，产物必须能被浏览器直接加载 |
| N2 | 不引入外部 CDN / 字体 / 图标库 / 图片资源 | 必须离线可用；`check_assets` 判据 4 禁止本地资产指外链 |
| N3 | 不改后端 Go（`tingyu/*.go`） | 本轮只动前端 |
| N4 | 不新增、不删除、不改写任何 `/api/` 字面量 | `check_api_contract` 红线；**149 个调用点（去重后 75 个唯一字面量）**必须继续匹配 191 条 `HandleFunc` |
| N5 | 不新增 DOM id、不改已有 id 名 | qa 核对 id 集合不变（§12.1） |
| N6 | 不改 `index.html` 的 `<script>` / `<link>` 数量与路径风格 | `style.css` 相对、`/app.js` 绝对，**禁止顺手统一**（审计 §5.1） |
| N7 | 不做「推翻式重排」：不改变页面信息架构、不合并/拆分路由、不改 `#view` 单挂载点 | 降低回归面 |
| N8 | 不引入 `forced-colors` / `prefers-reduced-transparency` 的完整实现 | 本轮**明确不做**，理由：Windows 高对比与透明度的系统开关在验收环境不可复现，且会与新暖调色板的三档 token 冲突；改为**预留 token 与选择器骨架**（§9.4），下轮实现 |
| N9 | 不改播放/队列/轮询/任务逻辑，不改 localStorage 键与语义 | §12 冻结事实 |
| N10 | 不做 375px 以下的专门断点 | 最窄验收档 375px；`max-width:480px` 档保留并补齐（§9.1） |

---

## 2. 换肤方向

### 2.1 主方向：暖调编辑感（采用）

「编辑部台灯下的纸与墨」——深色是暖黑而非冷黑，浅色是纸色而非冷灰；强调色是琥珀；标题用系统衬线，正文用系统无衬线，数字等宽。

| 维度 | 取值 |
|---|---|
| 深色表面 | `--surface #14110E` / `--surface-raised #1E1A16` / `--surface-sunken #0D0B09` / `--surface-overlay #241F1A` |
| 深色文字 | `--content #F2EDE6` / `--content-secondary #A99E90` |
| 深色强调 | `--accent #E0A33E`（琥珀），`--accent-ink #14110E` |
| 深色警示 | `--signal #E8735A` |
| 浅色表面 | `--surface #EFE9DF` / `--surface-raised #FAF6EF` / `--surface-sunken #E2DACD` / `--surface-overlay #FFFDF8` |
| 浅色文字 | `--content #1F1A14` / `--content-secondary #5E5446` |
| 浅色强调 | `--accent #744A0D`（**调值**：任务书给的 `#8A5A12` 在 sunken 上只有 4.26:1，压深至 `#744A0D` = 5.55:1） |
| 浅色警示 | `--signal #A63A28` |
| 标题字体 | `--font-display: ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC", "STSong", Georgia, "Times New Roman", serif` |
| 正文字体 | `--font-ui` 保持系统无衬线栈（值不变，见 §3.6） |
| 数字 | `--font-num` 保持等宽栈；所有数字节点必须 `font-variant-numeric: tabular-nums` |
| 圆角 | `--r-lg` 12 → **16**；阶梯其余档不变 |
| 阴影 | 改暖调（§3.3 浅色 / §3.5 深色） |
| 动效 | 两档时长 + 单一缓动**不变**（`--dur-1 120ms` / `--dur-2 240ms` / `--ease cubic-bezier(.32,.72,0,1)`） |
| 潮线 | **保留并重染**：机制不变（`background-size` 动画 + `inset 2px 0 0 var(--accent)`），颜色跟随新 `--accent`（§3.7） |

### 2.2 备选方向（不采用，仅记录取舍）

「冷调纸感」——深色 `#101214` / raised `#171A1D`，强调青绿 `#4FD2BE`（沿用旧主色），标题仍无衬线。

**不采用理由**：① 换肤的价值在于「看得出变了」，沿用旧强调色会让这次重构在视觉上退化成「只调了灰度」，验收时无法与旧版区分；② 旧青绿在新的暖底上会偏脏（`#4FD2BE` on `#14110E` 虽达 10.12:1，但色相与暖底冲突，长时间阅读刺眼）；③ 衬线标题是本次「编辑感」的主要载体，去掉它等于放弃方向。

---

## 3. Token 契约

### 3.1 文件归属

**全部 `--x:` 赋值只允许出现在 `tingyu/web/css/tokens.css`。** 其他 CSS 文件里出现自定义属性**赋值**即验收不通过：

```
grep -nE '^\s*--[a-z0-9-]+\s*:' tingyu/web/css/*.css | grep -v 'css/tokens.css'   # 必须无输出
```

唯一例外：`tingyu/web/css/views.css` 里歌词页允许**读取** token，不得赋值（§3.5）。

### 3.2 主题块的写法（删除 prefers-color-scheme 兜底）

`tokens.css` 里 token 定义必须且只有这 3 类块，顺序固定：

1. `:root, html[data-theme="light"]` — 浅色**全集**
2. `html.dark, html[data-theme="dark"]` — 深色**全集**（整表重声明，不得只写差异项、不得依赖继承）
3. `@media (prefers-contrast: more) { :root, html.dark { … } }` — 高对比覆盖

**审计 P2-9 的处置：删除 `@media (prefers-color-scheme: dark)` 兜底块（`style.css:185-222`），而不是合并它。** 理由：`index.html:9-24` 的首帧脚本在 `<link>` 之前同步给 `<html>` 写 `class="dark"` + `data-theme="light|dark"`，兜底块的 `html:not([data-theme="light"])` 条件永远不成立；该脚本用 `try/catch` 包住，失败时回落浅色（可接受的降级）。保留它只会制造第二份深色真相。

另必须写原生控件配色跟随：

```css
:root, html[data-theme="light"] { color-scheme: light; }
html.dark, html[data-theme="dark"] { color-scheme: dark; }
```

核对：

```
grep -c 'prefers-color-scheme' tingyu/web/css/tokens.css   # 必须 = 0
grep -nE '^\s*--surface\s*:' tingyu/web/css/tokens.css     # 必须恰 2 处（浅色块与深色块）
```

### 3.3 浅色档完整变量表（`:root, html[data-theme="light"]`）

| 变量 | 目标值 | 用途 | 变更类型 |
|---|---|---|---|
| `--surface` | `#EFE9DF` | 页面底 | 改值 |
| `--surface-raised` | `#FAF6EF` | 卡片/浮条/抽屉 | 改值 |
| `--surface-sunken` | `#E2DACD` | 侧栏/凹陷区 | 改值 |
| `--surface-overlay` | `#FFFDF8` | 弹层/浮条实体底 | 改值 |
| `--content` | `#1F1A14` | 正文 | 改值 |
| `--content-secondary` | `#5E5446` | 次要文字 | 改值 |
| `--accent` | `#744A0D` | 唯一强调色 | 改值 |
| `--accent-ink` | `#FFFDF8` | 强调色上的文字/图标 | 改值 |
| `--accent-wash` | `rgba(116,74,13,.06)` | 轻底纹 | 改值 |
| `--accent-wash-strong` | `rgba(116,74,13,.12)` | 潮线渐变起点 | 改值 |
| `--accent-soft` | `rgba(116,74,13,.11)` | 选中行底 | 改值 |
| `--accent-ring` | `rgba(116,74,13,.26)` | **仅装饰光晕，禁止作为唯一焦点指示** | 改值 |
| `--signal` | `#A63A28` | 警示 | 改值 |
| `--signal-wash` | `rgba(166,58,40,.08)` | 警示底纹 | 改值 |
| `--line` | `#D6CCBC` | 纯装饰分隔线（不要求 3:1） | 改值 |
| `--line-strong` | `#7E7364` | 可交互边界（≥3:1） | 改值 |
| `--track` | `#7E7364` | 滑块/进度轨道（≥3:1） | 改值 |
| `--thumb-halo` | `rgba(255,253,248,.95)` | 滑块拇指光晕 | 改值 |
| `--veil` | `rgba(239,233,223,.82)` | 顶栏毛玻璃底 | 改值 |
| `--veil-raised` | `rgba(250,246,239,.90)` | 浮条毛玻璃底 | 改值 |
| `--scrim` | `rgba(31,26,20,.42)` | 遮罩 | 改值 |
| `--row-hover` | `rgba(31,26,20,.05)` | 行悬停 | 改值 |
| `--row-active` | `rgba(31,26,20,.085)` | 行按下 | 改值 |
| `--shadow-1` | `0 1px 2px rgba(31,26,20,.08), 0 0 0 .5px rgba(31,26,20,.06)` | 卡片 | 改值 |
| `--shadow-2` | `0 12px 32px rgba(31,26,20,.18), 0 2px 8px rgba(31,26,20,.10)` | 浮条/抽屉 | 改值 |
| `--shadow-3` | `0 24px 64px rgba(31,26,20,.24)` | 弹层 | 改值 |
| `--brand-a` | `#E8B45C` | logo 渐变起 | 改值 |
| `--brand-b` | `#C97A3C` | logo 渐变止 | 改值 |
| `--brand-ink` | `#14110E` | logo 图形墨色 | **新增** |
| `--ly-bg` | `#14110E` | 歌词页背景（浅色主题下仍为沉浸深色） | **新增** |
| `--ly-ink` | `#F2EDE6` | 歌词页正文 | **新增** |
| `--ly-ink-2` | `#A99E90` | 歌词页次要 | **新增** |
| `--ly-accent` | `#E0A33E` | 歌词页强调（跟随预设，见 §3.4） | **新增** |
| `--ly-signal` | `#E8735A` | 歌词页警示 | **新增** |
| `--ly-line` | `#3A332B` | 歌词页分隔 | **新增** |
| `--ly-track` | `#756A5B` | 歌词页进度轨道 | **新增** |

### 3.4 强调色四档（唯一真相 = CSS `[data-accent]`）

**预设键名冻结为 `cyan | blue | purple | orange` 四个**（`ty_accent` 的存量取值不变，避免失效与 acceptance 回归）。其中 **`orange` 档的色值改为琥珀并成为默认档**；不新增第 5 档、不删除任何键。`accentKey()` 认不出的键回落 `orange`。

JS 侧**禁止**出现任何色值（`applyAccent()` 只能 `setAttribute('data-accent', key)` 或 `getComputedStyle` 读取）。核对：

```
grep -nE '#[0-9a-fA-F]{3,8}' tingyu/web/app.js tingyu/web/js/*.js   # 必须无输出
```

CSS 侧每个预设写一个块，**深浅两套**（`html[data-accent="x"]` 与 `html.dark[data-accent="x"]`），每块 7 个变量：`--accent` `--accent-ink` `--accent-wash` `--accent-wash-strong` `--accent-soft` `--accent-ring` `--ly-accent`。另加一组 `.acc-dot[data-accent-key="x"]` 定义 `--dot` / `--dot-ink`（供设置页色点显示，替代 JS 里的 hex）。

| 预设键 | light `--accent` | dark `--accent` | inkLight | inkDark | light wash 三档 alpha | dark wash 三档 alpha |
|---|---|---|---|---|---|---|
| `orange`（默认·琥珀） | `#744A0D` | `#E0A33E` | `#FFFDF8` | `#14110E` | `.06 / .12 / .11` | `.10 / .14 / .12` |
| `cyan` | `#075A51` | `#4FD2BE` | `#FFFDF8` | `#14110E` | `.06 / .12 / .11` | `.10 / .14 / .12` |
| `blue` | `#09528E` | `#63B3ED` | `#FFFDF8` | `#14110E` | `.06 / .12 / .11` | `.10 / .14 / .12` |
| `purple` | `#5A3FA0` | `#B39DFF` | `#FFFDF8` | `#14110E` | `.06 / .12 / .11` | `.10 / .14 / .12` |

> wash 三档 alpha 顺序 = `--accent-wash` / `--accent-wash-strong` / `--accent-soft`；rgba 的 RGB 分量必须等于该档 `--accent` 的十六进制值。
> **暗色 wash alpha 从 `.10/.18/.16` 改为 `.10/.14/.12`**：原因见 §3.8 暗色回退校验。

### 3.5 深色档（`html.dark, html[data-theme="dark"]`）

深色档只列与浅色**不同**的变量，其余同名变量必须在 `tokens.css` 的深色块里显式重声明（禁止依赖继承）：

| 变量 | 目标值 |
|---|---|
| `--surface` / `--surface-raised` / `--surface-sunken` / `--surface-overlay` | `#14110E` / `#1E1A16` / `#0D0B09` / `#241F1A` |
| `--content` / `--content-secondary` | `#F2EDE6` / `#A99E90` |
| `--accent` / `--accent-ink` | `#E0A33E` / `#14110E` |
| `--accent-wash` / `-wash-strong` / `-soft` / `-ring` | `rgba(224,163,62,.10)` / `.14` / `.12` / `.30` |
| `--signal` / `--signal-wash` | `#E8735A` / `rgba(232,115,90,.10)` |
| `--line` / `--line-strong` / `--track` / `--thumb-halo` | `#3A332B` / `#857A6A` / `#756A5B` / `rgba(20,17,14,.95)` |
| `--veil` / `--veil-raised` / `--scrim` | `rgba(20,17,14,.80)` / `rgba(30,26,22,.90)` / `rgba(5,4,3,.62)` |
| `--row-hover` / `--row-active` | `rgba(242,237,230,.05)` / `rgba(242,237,230,.09)` |
| `--shadow-1` | `0 1px 2px rgba(0,0,0,.42), 0 0 0 .5px rgba(0,0,0,.30)` |
| `--shadow-2` | `0 12px 32px rgba(0,0,0,.52), 0 2px 8px rgba(0,0,0,.36)` |
| `--shadow-3` | `0 24px 64px rgba(0,0,0,.62)` |
| `--brand-a` / `--brand-b` / `--brand-ink` | `#E8B45C` / `#C97A3C` / `#14110E` |
| `--ly-*` | 与浅色档**同值**（歌词页在两种主题下都是沉浸深色） |

**歌词页（P1-10）规则**：`views.css` 里 `.lyrics-page` **禁止**再写死 `#070C0D` / `#F2F6F6` / `#5BE3CE` 等字面色，也**禁止**重定义 `--content` 等全局 token；只允许 `var(--ly-*)`。`--ly-accent` 在四个 `[data-accent]` 块里各定义一次（跟随预设），并在高对比块里覆盖。核对：

```
grep -nE '#[0-9a-fA-F]{3,8}' tingyu/web/css/views.css | grep -i 'ly'   # 必须无输出
```

### 3.6 尺寸 / 字体 / 动效 token（唯一变量表；除 `--r-lg` 外值不变）

| 变量 | 目标值 | 变更类型 | 说明 |
|---|---|---|---|
| `--font-display` | `ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC", "STSong", Georgia, "Times New Roman", serif` | **新增** | 只用于 §3.9 列出的标题选择器 |
| `--font-ui` | 现状值不变 | 保留 | 正文 |
| `--font-num` | 现状值不变 | 保留 | 数字；必须配 `tabular-nums` |
| `--fs-display` / `--fs-title` / `--fs-body` / `--fs-label` / `--fs-caption` | `26px / 17px / 13px / 12px / 11px` | 保留 | 820 档放大值保留在 `responsive.css` |
| `--lh-body` / `--lh-tight` / `--lh-caption` | `1.6 / 1.32 / 1.45` | 保留 | |
| `--ls-display` / `--ls-label` / `--ls-caption` | `-0.012em / .01em / .02em` | 保留 | |
| `--sp-1` … `--sp-8` | `4/8/12/16/20/24/32/40px` | 保留 | |
| `--r-xs` / `--r-sm` / `--r-md` / `--r-lg` / `--r-pill` | `4px / 6px / 8px / 16px / 999px` | `--r-lg` **改值** 12→16 | 现状脱离阶梯的 `18px`(`style.css:2984`)、`16px`(`:3061`)、`10px`(`:4237`) 必须改为 `var(--r-lg)` / `var(--r-md)` |
| `--hit` | `32px`（桌面）/ `44px`（≤820px） | 保留 | 定义在 `tokens.css`；820 档覆盖在 `responsive.css` |
| `--hit-min` | `32px` | **新增** | 桌面命中区下限，验收脚本断言用 |
| `--row-h` | `48px`（桌面）/ `56px`（≤820px） | 保留 | 密度三档 compact/normal/cozy = 38/48/56-58 |
| `--sidebar-w` / `--topbar-h` / `--content-max` | `236px / 56px / 1080px` | 保留 | |
| `--player-h` | `84px`（桌面）/ `108px`（≤820px） | 保留 | |
| `--player-inset` | `var(--sp-3)`（12px，桌面）/ `calc(var(--sp-2) + env(safe-area-inset-bottom))`（≤820px） | **新增** | §3.10 |
| `--ico-sm` / `--ico-md` / `--ico-lg` | `16px / 20px / 24px` | **新增** | 图标尺寸档 |
| `--z-sticky` / `--z-player` / `--z-scrim` / `--z-sidebar` / `--z-drawer` / `--z-lyrics` / `--z-modal` / `--z-toast` | `20 / 30 / 40 / 45 / 50 / 60 / 70 / 80` | **新增** | 所有 `z-index` 必须用 `var(--z-*)` |
| `--dur-1` / `--dur-2` / `--ease` | `120ms / 240ms / cubic-bezier(.32,.72,0,1)` | 保留 | |

**唯一变量名总数 = 现状 63 + 新增 22 = 85。** 新增的 22 个：`--brand-ink` `--ly-bg` `--ly-ink` `--ly-ink-2` `--ly-accent` `--ly-signal` `--ly-line` `--ly-track` `--font-display` `--hit-min` `--player-inset` `--ico-sm` `--ico-md` `--ico-lg` `--z-sticky` `--z-player` `--z-scrim` `--z-sidebar` `--z-drawer` `--z-lyrics` `--z-modal` `--z-toast`。定义点总数目标 ≤ 85 × 2（浅/深）+ 高对比覆盖 + 4 预设 × 2 主题 × 7。核对：

```
grep -cE '^\s*--[a-z0-9-]+\s*:' tingyu/web/css/tokens.css
grep -oE '^\s*--[a-z0-9-]+' tingyu/web/css/tokens.css | tr -d ' ' | sort -u | wc -l   # 唯一名字数
```

### 3.7 「潮线」签名元素（保留并重染）

机制不变，只换色：

```css
@keyframes tideline { 0% { background-size: 0% 100% } 100% { background-size: 100% 100% } }
.tracks tbody tr.playing,
.q-item.active,
.home-song.playing {
  background-image: linear-gradient(90deg, var(--accent-wash-strong) 0%, var(--accent-wash) 38%, transparent 78%);
  background-repeat: no-repeat;
  animation: tideline var(--dur-2) var(--ease) both;
}
.tracks tbody tr.playing td:first-child { box-shadow: inset 2px 0 0 var(--accent); }
```

reduced-motion 下 `background-size: 100% 100%` 定格（现状行为保留）。

### 3.8 实测对比度（验收值）

> **⚠️ 表内数值以实测复算为准，token 未改（2026-12-11 t21 修订）**
>
> 本节原有 **13 处数值**与实测不符，经复核确认为**规范表自身的算术偏差**（合成底色值取整错误、wash 最坏值口径漏项），**`tokens.css` 的 token 值与本规范完全一致，一个都没动**。修订只改表内数字与合成底色值。
>
> **复算方法（t23 可逐条复现）**：WCAG 2.x 相对亮度 —— sRGB 通道 `c/255` 后，`c ≤ 0.04045 ? c/12.92 : ((c+0.055)/1.055)^2.4`；`L = 0.2126R + 0.7152G + 0.0722B`；对比度 `(L_亮 + 0.05) / (L_暗 + 0.05)`。半透明叠加按浏览器行为在 sRGB 空间合成后**量化到 8bit** 再算对比度。完整复算脚本见 §3.8.2。
>
> **阈值总检（t21 全量复算，112 项）**：**0 项不达标**。最低值 **3.09:1**（`--track` 深色 `#756A5B` on overlay `#241F1A`，阈值 3:1），次低 5.16:1（浅 wash a=.12 的 secondary，阈值 4.5:1）。**无任何项低于阈值**，无需 captain 裁定。
>
> **与 css-eng 实测的交叉校验（4 个锚点全部吻合）**：正文/次要最低 **5.16:1** ✓、`--track` 最低 **3.09:1** ✓、accent-on-wash 最坏 **4.71:1** ✓、歌词页四色全过 ✓。

**浅色四档 × {surface, sunken} = 12 组（全部 ≥4.5:1）**

| 预设 | `--accent` | on surface `#EFE9DF` | on sunken `#E2DACD` | on wash（最坏值） | 判定 |
|---|---|---|---|---|---|
| `orange` | `#744A0D` | 6.38 | 5.55 | **4.71**（a=.12 over sunken → `#D5C9B6`） | ✅ |
| `cyan` | `#075A51` | 6.71 | 5.85 | **4.92**（`#C8CBBE`） | ✅ |
| `blue` | `#09528E` | 6.67 | 5.80 | **4.87**（`#C8CAC5`） | ✅ |
| `purple` | `#5A3FA0` | 6.55 | 5.71 | **4.80**（`#D2C7C8`） | ✅ |

> wash 最坏值 = 该档 `--accent` 自身以 `.06/.12/.11` 叠在 surface 与 sunken 上共 6 种合成底中的最小值。
> 重构前同口径 8 组不达标（orange 4.08/3.51/3.80、blue sunken 4.05 与 wash 4.35、purple sunken 3.94 与 wash 4.24），本表全部关闭。

**暗色四档（换肤后重测，不允许回退）**

| 预设 | `--accent` | on surface | on raised | on sunken | on overlay | on wash（最坏） | ink `#14110E` on accent |
|---|---|---|---|---|---|---|---|
| `orange` | `#E0A33E` | 8.49 | 7.80 | 8.87 | 7.37 | 6.05 | 8.49 |
| `cyan` | `#4FD2BE` | 10.12 | 9.30 | 10.57 | 8.78 | 7.02 | 10.12 |
| `blue` | `#63B3ED` | 8.24 | 7.58 | 8.61 | 7.16 | 5.95 | 8.24 |
| `purple` | `#B39DFF` | 8.23 | 7.56 | 8.59 | 7.14 | 5.90 | 8.23 |

> 暗色 wash 最坏值 = `.10/.14/.12` 三档叠在 surface/raised/sunken 上 9 种合成底的最小值（最大 α=.14 给出最小值）：orange 6.05、cyan 7.02、blue 5.95、purple 5.90 —— **全部 ≥4.5** ✅。
> **回退校验**：重构前同口径（「surface / sunken / wash-over-surface」）最低 6.43。本轮把暗色 wash α 从 `.18/.16` 降到 `.14/.12` 后，该口径下四档为 **6.74 / 7.85 / 6.57 / 6.53**（α=.14 over surface），**全部 ≥ 6.43，不回退** ✅。若沿用 `.18/.16`，该口径最低会掉到 6.04（purple over surface），判定为回退 —— 这正是 §3.4 降 α 的原因。

**浅色墨色（`--accent-ink #FFFDF8` on accent）**：orange 7.57 / cyan 7.97 / blue 7.92 / purple 7.79，全部 ≥4.5。

**语义色与正文（浅 / 深）**

| 前景 | 浅色 surface/raised/sunken/overlay | 深色 surface/raised/sunken/overlay |
|---|---|---|
| `--content` | 14.30 / 16.03 / 12.45 / 16.99 | 16.15 / 14.85 / 16.87 / 14.02 |
| `--content-secondary` | 6.14 / 6.88 / 5.35 / 7.29 | 7.15 / 6.57 / 7.47 / 6.21 |
| `--signal` | 5.34 / 5.98 / 4.65 / 6.34 | 6.30 / 5.79 / 6.58 / 5.47 |

**非文本（≥3:1）**

| 前景 | 浅 surface/raised/sunken/overlay | 深 surface/raised/sunken/overlay |
|---|---|---|
| `--line-strong` | 3.84 / 4.31 / 3.35 / 4.57 | 4.47 / 4.11 / 4.67 / 3.88 |
| `--track` | 3.84 / 4.31 / 3.35 / 4.57 | 3.56 / 3.27 / 3.71 / **3.09** |

> **🔧 t21 修订 #1/13**：`--track` 深色 on overlay 由 `3.40` → **`3.09`**。
> **复算**：前景 `--track` 深色 `#756A5B` = (117, 106, 91)；背景 `--surface-overlay` 深色 `#241F1A` = (36, 31, 26)。
> 前景线性化：R `117/255=0.4588 → ((0.4588+0.055)/1.055)^2.4 = 0.1779`；G `106/255=0.4157 → 0.1444`；B `91/255=0.3569 → 0.1022`。
> `L_前景 = 0.2126×0.1779 + 0.7152×0.1444 + 0.0722×0.1022 = 0.0378 + 0.1033 + 0.0074 = 0.1485`。
> 背景线性化：R `36/255=0.1412 → 0.0176`；G `31/255=0.1216 → 0.0144`；B `26/255=0.1020 → 0.0103`。
> `L_背景 = 0.2126×0.0176 + 0.7152×0.0144 + 0.0722×0.0103 = 0.00374 + 0.01030 + 0.00074 = 0.0148`。
> 对比度 `(0.1485+0.05)/(0.0148+0.05) = 0.1985/0.0648 =` **`3.06`~`3.09`**（8bit 量化后精确值 **3.09**）。
> **判定**：**仍 ≥ 3:1 阈值**（余量仅 0.09）—— 这是全表最低值，**t23 必须专项复测**，但**不构成不达标**。

**wash / 行状态叠加后的正文与次要（浅 / 深，均达标）**

> **🔧 t21 修订 #2~#11 / 13**：本表 5 行的合成底色值与 10 个对比度数字全部修正。**根因是同一处算术偏差** —— 合成底色值取整错误（浅色 3 行单通道多 1~2，深色 2 行三通道各多 1~4），色值错了，对比度自然跟着错。**token 未改。**

| 合成底 | text | secondary |
|---|---|---|
| 浅 wash a=.06 `#E8DFD2` | **13.09** | **5.62** |
| 浅 wash a=.11 `#E1D8C8` | **12.22** | **5.25** |
| 浅 wash a=.12 `#E0D6C6` | **12.01** | **5.16** |
| 浅 row-hover `#E5DFD5` | 13.03 | 5.59 |
| 浅 row-active `#DDD7CE` | 12.08 | 5.18 |
| 深 wash a=.10 `#282013` | 13.80 | 6.11 |
| 深 wash a=.12 `#2C2314` | **13.28** | **5.88** |
| 深 wash a=.14 `#312515` | **12.82** | **5.68** |
| 深 row-hover `#1F1C19` | 14.56 | 6.44 |
| 深 row-active `#282521` | 13.10 | 5.80 |

**合成底色值的复算**（前景 = orange 档 `--accent`，背景 = `--surface`，sRGB 空间线性合成后四舍五入到 8bit）：

| 行 | 前景 / α | 背景 | R 通道 | G 通道 | B 通道 | 实算色值 | 原表色值 |
|---|---|---|---|---|---|---|---|
| 浅 a=.06 | `#744A0D` (116,74,13) / 0.06 | `#EFE9DF` (239,233,223) | `116×.06+239×.94 = 231.62 → 232` | `74×.06+233×.94 = 223.46 → 223` | `13×.06+223×.94 = 210.40 → 210` | `#E8DFD2` | ~~`#E8E0D3`~~（G、B 各多 1） |
| 浅 a=.11 | 同上 / 0.11 | 同上 | `116×.11+239×.89 = 225.47 → 225` | `74×.11+233×.89 = 215.51 → 216` | `13×.11+223×.89 = 199.90 → 200` | `#E1D8C8` | ~~`#E3D8C8`~~（R 多 2） |
| 浅 a=.12 | 同上 / 0.12 | 同上 | `116×.12+239×.88 = 224.24 → 224` | `74×.12+233×.88 = 213.92 → 214` | `13×.12+223×.88 = 197.80 → 198` | `#E0D6C6` | ~~`#E1D7C6`~~（三通道各多 1） |
| 深 a=.12 | `#E0A33E` (224,163,62) / 0.12 | `#14110E` (20,17,14) | `224×.12+20×.88 = 44.48 → 44` | `163×.12+17×.88 = 34.52 → 35` | `62×.12+14×.88 = 19.76 → 20` | `#2C2314` | ~~`#2F2415`~~（三通道各多 3/1/1） |
| 深 a=.14 | 同上 / 0.14 | 同上 | `224×.14+20×.86 = 48.56 → 49` | `163×.14+17×.86 = 37.44 → 37` | `62×.14+14×.86 = 20.72 → 21` | `#312515` | ~~`#352816`~~（三通道各多 4/3/1） |

> **对照**：深色 a=.10（`#282013`）与四个 row-hover / row-active 行**原表即正确**，未改动 —— 说明偏差不是系统性的，而是这 5 行单独算错。
>
> **深色 a=.10 复核**：`(224×.10+20×.90, 163×.10+17×.90, 62×.10+14×.90) = (40.4, 31.6, 18.8) → (40, 32, 19) = #282013` ✓ 与原表一致。

**对比度数字的复算**（前景 `--content #1F1A14` / `--content-secondary #5E5446`（浅）、`#F2EDE6` / `#A99E90`（深））：

| 行 | text 原 → 实 | secondary 原 → 实 | 偏差 |
|---|---|---|---|
| 浅 wash a=.06 `#E8DFD2` | 13.18 → **13.09** | 5.66 → **5.62** | −0.09 / −0.04 |
| 浅 wash a=.11 `#E1D8C8` | 12.27 → **12.22** | 5.27 → **5.25** | −0.05 / −0.02 |
| 浅 wash a=.12 `#E0D6C6` | 12.12 → **12.01** | 5.20 → **5.16** | −0.11 / −0.04 |
| 深 wash a=.12 `#2C2314` | 12.85 → **13.28** | 5.68 → **5.88** | +0.43 / +0.20 |
| 深 wash a=.14 `#312515` | 12.30 → **12.82** | 5.44 → **5.68** | +0.52 / +0.24 |

> **注意方向**：浅色 3 行**原表偏乐观**（实测更低），深色 2 行**原表偏悲观**（实测更高）。浅色 a=.12 的 secondary 实测 **5.16** 是全表正文类最低值，**仍 ≥ 4.5** ✓。
>
> **🔴 t23 必测**：浅 wash a=.12 `#E0D6C6` 上的 secondary = **5.16**，余量 0.66。若后续任何改动让该合成底变浅，会跌破 4.5 —— 该行是**敏感点**。

**高对比档（`prefers-contrast: more`）**

| 变量 | 浅色高对比 | on 四表面 | 深色高对比 | on 四表面 |
|---|---|---|---|---|
| `--surface` / `-raised` / `-sunken` / `-overlay` | `#FFFDF8` / `#FFFFFF` / `#F2ECE2` / `#FFFFFF` | — | `#0A0806` / `#14110E` / `#000000` / `#1E1A16` | — |
| `--content` | `#000000` | 20.66 / 21 / 17.87 / 21 | `#FFFFFF` | 19.99 / 18.81 / 21 / 17.29 |
| `--content-secondary` | `#3A3229` | 12.38 / 12.59 / 10.71 / 12.59 | `#E6DED2` | 14.99 / 14.10 / 15.74 / 12.96 |
| `--accent` | `#6B430A` | 8.49 / 8.63 / 7.35 / 8.63（wash 最坏 **6.12**） | `#FFC860` | 13.03 / 12.26 / 13.68 / 11.27（wash 最坏 **8.14**） |
| `--signal` | `#8A2A1A` | 8.51 / 8.65 / 7.36 / 8.65 | `#FF9A85` | 9.72 / 9.15 / 10.21 / 8.41 |
| `--line-strong` / `--track` | `#5E5446` | 7.29 / 7.41 / 6.31 / 7.41 | `#8A7E6E` | 5.04 / 4.74 / 5.29 / 4.36 |
| `--accent-ink` | `#FFFFFF`（on `#6B430A` = 8.63） | — | `#0A0806`（on `#FFC860` = 13.03） | — |
| `--ly-*` | 深色高对比值（`--ly-bg #000000` / `--ly-ink #FFFFFF` / `--ly-ink-2 #E6DED2` / `--ly-accent #FFC860`） | — | 同左 | — |

高对比档另必须保留现状三条：`.topbar,.player,.ly-foot{backdrop-filter:none}`、`:focus-visible{outline-width:3px;outline-offset:3px}`、`.tracks thead th{border-bottom-color:var(--line-strong)}`。

> **🔧 t21 修订 #12~#13 / 13**：高对比 wash 最坏值由 `5.90` → **`6.12`**（浅）、`7.27` → **`8.14`**（深）。原表偏悲观（实测更高），**token 未改**。
>
> **复算（浅色高对比）**：前景 `--accent #6B430A` = (107, 67, 10)，α=.12 叠在 `--surface-sunken #F2ECE2` = (242, 236, 226) 上：
> 合成底 `(107×.12+242×.88, 67×.12+236×.88, 10×.12+226×.88) = (225.8, 215.7, 200.1) → (226, 216, 200) = #E2D8C8`。
> `L_前景(#6B430A) = 0.2126×0.1441 + 0.7152×0.0561 + 0.0722×0.0030 = 0.0306 + 0.0401 + 0.0002 = 0.0709`；
> `L_底(#E2D8C8) = 0.2126×0.7605 + 0.7152×0.6867 + 0.0722×0.5776 = 0.1617 + 0.4911 + 0.0417 = 0.6945`；
> 对比度 `(0.6945+0.05)/(0.0709+0.05) = 0.7445/0.1209 =` **`6.16`~`6.12`**（8bit 量化后精确值 **6.12**）。
>
> **复算（深色高对比）**：前景 `--accent #FFC860` = (255, 200, 96)，α=.14 叠在 `--surface-overlay #1E1A16` = (30, 26, 22) 上：
> 合成底 `(255×.14+30×.86, 200×.14+26×.86, 96×.14+22×.86) = (61.5, 50.4, 32.4) → (62, 50, 32) = #3E3220`。
> `L_前景(#FFC860) = 0.2126×1.0 + 0.7152×0.5776 + 0.0722×0.1170 = 0.2126 + 0.4131 + 0.0084 = 0.6341`；
> `L_底(#3E3220) = 0.2126×0.0478 + 0.7152×0.0319 + 0.0722×0.0144 = 0.0102 + 0.0228 + 0.0010 = 0.0340`；
> 对比度 `(0.6341+0.05)/(0.0340+0.05) = 0.6841/0.0840 =` **`8.14`**。
>
> **全四表面 × 3 α 的完整扫描（t23 可逐格核对）**：
>
> | 表面 | 浅高对比 a=.06 / .11 / .12 | 深高对比 a=.10 / .12 / .14 |
> |---|---|---|
> | surface | 7.73 / 7.15 / 7.01 | 11.11 / 10.60 / 10.08 |
> | raised | 7.86 / 7.22 / 7.09 | 10.07 / 9.57 / 9.06 |
> | sunken | 6.72 / 6.18 / **6.12** | 11.91 / 11.46 / 10.97 |
> | overlay | 7.86 / 7.22 / 7.09 | 9.07 / 8.55 / **8.14** |
>
> 最坏值分别落在 **sunken（浅）** 与 **overlay（深）** —— 与「浅色最坏在最深底、深色最坏在最浅底」的物理直觉一致。

#### 3.8.1 wash 口径（**默认口径 = 含 overlay 的更严口径，12 格**）

> **🔧 口径裁定（captain，2026-12-11 t21 收口后）**：**默认口径 = 含 overlay 的更严口径（4 档 × overlay × 3 α = 12 格）；9 种（surface + raised + sunken）为历史口径，仅作对照保留。** 判定与验收一律用更严口径，避免下一个人按 9 种算。
>
> **裁定理由**：① 更严口径是超集，测它同时覆盖两种，t23 不会因「按哪个口径」返工；② 更严口径结果全部 ≥ 4.5，改成默认零代价；③ CSS 实际完全可能把 wash 叠在 overlay 上（如浮层里的行状态），9 种口径会**漏掉真实场景**。

§3.8 的 wash 最坏值在不同小节用了不同口径，t21 全量复算后发现并如实登记。**这不是 13 处算术偏差之一**。**表内数字按历史口径保持不变（仅作对照），不作改动**；**判定与验收以更严口径为准**：

| 小节 | 历史口径（表内数字） | 默认口径（更严，含 overlay） | 更严口径下的最坏值 | 是否仍达标 |
|---|---|---|---|---|
| 浅色四档（§3.8 首表） | surface + sunken（6 种合成底） | 四表面 × 3 α（12 种） | **与历史口径完全相同**（4.71 / 4.92 / 4.87 / 4.80） | ✅ 无差异 |
| 暗色四档（§3.8 第二表） | surface + raised + sunken（9 种） | 四表面 × 3 α（12 种） | orange **5.70** / cyan **6.61** / blue **5.54** / purple **5.50** | ✅ 全部 ≥ 4.5 |
| 高对比（§3.8 末表） | **已含全部四表面** | 同左 | 6.12 / 8.14 | ✅ |

**暗色四档 × overlay × 3 α 完整 12 格（t23 逐格核对基线）** —— 前景 = 各档 `--accent`，背景 = `--surface-overlay` 深色 `#241F1A`：

| 档位 | a=.10 | a=.14 | a=.12 | 该档最坏 |
|---|---|---|---|---|
| orange `#E0A33E` | `#372C1E` **6.15** | `#3E311F` **5.70** | `#3B2F1E` **5.88** | **5.70** |
| cyan `#4FD2BE` | `#28312A` **7.23** | `#2A3831` **6.61** | `#29342E` **6.95** | **6.61** |
| blue `#63B3ED` | `#2A2E2F` **6.01** | `#2D3438` **5.54** | `#2C3133` **5.77** | **5.54** |
| purple `#B39DFF` | `#322C31` **5.96** | `#38313A` **5.50** | `#352E35` **5.76** | **5.50** |

> **最坏值一律落在 a=.14（wash-strong）** —— 与「α 越大、底越浅、accent 越不显」的物理直觉一致；四档最坏值 **5.50–6.61，全部 ≥ 4.5** ✅。
>
> **为什么高对比小节口径本就最全**：高对比表的 wash 最坏值在 t21 复算时就是按四表面扫描的（深色最坏落在 overlay），与暗色四档表的历史口径不一致属**历史遗留**。本轮裁定把默认口径统一到更严口径，**不改动已达标的表内数字**。

> **🔴 硬约束（captain 裁定）：低余量点若实测低于阈值，直接报 captain，不得自行改 token。**
>
> 两个低余量敏感点（**t23 必测**）：
> 1. `--track` 深 on overlay **3.09**（阈值 3.0，**余量 0.09，全表最低**）
> 2. 浅 wash a=.12 `#E0D6C6` 上的 secondary **5.16**（阈值 4.5，余量 0.66）
>
> **理由**：`--track` 与 wash 的改动会牵动 §3.8 全表 **112 项 + 高对比 24 格**，单点微调很可能打破别处 —— **要改就得整表复算，不能就地拍**。任何 token 调整必须由 captain 裁定后整表重算。

#### 3.8.2 复算脚本（t23 可直接运行，验证本节全部数字）

```python
# 依赖：Python 3（无第三方库）。运行：python t21_contrast_recalc.py
def hex2rgb(h): h = h.lstrip('#'); return tuple(int(h[i:i+2], 16) for i in (0, 2, 4))
def over(fg, bg, a): return tuple(f * a + b * (1 - a) for f, b in zip(fg, bg))
def q(rgb): return tuple(int(round(c)) for c in rgb)          # 8bit 量化（浏览器行为）
def lum(rgb):
    def ch(c):
        c = c / 255.0
        return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4
    r, g, b = (ch(x) for x in rgb)
    return 0.2126 * r + 0.7152 * g + 0.0722 * b
def cr(fg, bg):
    if isinstance(fg, str): fg = hex2rgb(fg)
    if isinstance(bg, str): bg = hex2rgb(bg)
    l1, l2 = lum(fg), lum(bg)
    if l1 < l2: l1, l2 = l2, l1
    return (l1 + 0.05) / (l2 + 0.05)

# 断言示例（t23 逐条核对本节表格）
assert round(cr('#756A5B', '#241F1A'), 2) == 3.09   # --track 深 on overlay（修订 #1）
assert round(cr('#5E5446', q(over(hex2rgb('#744A0D'), hex2rgb('#EFE9DF'), 0.12))), 2) == 5.16  # 浅 wash a=.12 secondary（修订 #6）
assert round(cr('#F2EDE6', q(over(hex2rgb('#E0A33E'), hex2rgb('#14110E'), 0.14))), 2) == 12.82 # 深 wash a=.14 text（修订 #10）
assert round(cr('#6B430A', q(over(hex2rgb('#6B430A'), hex2rgb('#F2ECE2'), 0.12))), 2) == 6.12  # 浅高对比 wash 最坏（修订 #12）
assert round(cr('#FFC860', q(over(hex2rgb('#FFC860'), hex2rgb('#1E1A16'), 0.14))), 2) == 8.14  # 深高对比 wash 最坏（修订 #13）

# §3.8.1 默认口径（更严，含 overlay）—— 暗色四档 × overlay × 3 α = 12 格
for _acc, _want in (('#E0A33E', 5.70), ('#4FD2BE', 6.61), ('#63B3ED', 5.54), ('#B39DFF', 5.50)):
    assert round(cr(_acc, q(over(hex2rgb(_acc), hex2rgb('#241F1A'), 0.14))), 2) == _want  # 各档 a=.14 最坏
print('全部断言通过')
```

**t23 判定标准**：上述 5 条修订断言 + 4 条默认口径断言必须全部通过；表内其余数字按同一公式逐格复算，**偏差 > 0.005 即报 blocker**。

> **为什么必须把「合成后量化到 8bit 再算」写成断言**：t21 的 13 处偏差里有 **10 处同源** —— 半透明合成底在 sRGB 空间合成后的 8bit 取整算错（浅色单通道多 1~2，深色三通道各多 1~4），色值错了对比度必然跟着错。`q()` 固化这一行为，可防同类错误复发。
>
> **后续选项（captain 2026-12-11 记下，未派工）**：待 gate-eng 的 **t27** 收口后，可考虑把本脚本提升为 `tingyu/tools/gates/` 下的正式门禁，让「合成后量化到 8bit 再算」变成 CI 断言而不只是文档附录。**当前按现状交付，不在本轮范围。**

**受影响用法点名（改预设色值后必须回归这三处）**

| 选择器 | 现状位置 | 验收 |
|---|---|---|
| `.badge.ok` | `style.css:2664`（`color: var(--accent)` on `--accent-wash`） | 四档 × 浅/深 全部 ≥4.5 |
| `.chip.on` | 在线页源 chip 选中态（强调字） | 同上 |
| `.ok` | `style.css:337`（通用成功色文字） | 同上 |

### 3.9 衬线标题的作用域（白名单，禁止扩散）

`font-family: var(--font-display)` 只允许出现在这 **9 个选择器**上（v1.3 起 `.pl-meta h2` → **`.pl-meta h1`**，t46 裁定 A **回归修复**）：

```
.page-head h1, .section-title h2, .home-title, .album-head h1, .pl-meta h1,
.ly-title, .login-card .brand, .modal-head b, .hero-card .hero-t
```

核对：`grep -n 'font-display' tingyu/web/css/*.css` 的每一行都必须命中上述选择器之一。

**「9 个」的构成（t46 补正，勿改成 8）**：全仓 `--font-display` 只有 **2 个声明点** —— `views.css:2722`（白名单块，块内 **8 个**选择器）与 `views.css:1088`（`.ly-title` 的独立规则，**第 9 个**，不在白名单块内）。因此：

| 口径 | 值 | 处置 |
|---|---|---|
| **全仓总数**（本节与 `TYPO-SPEC.md` §4.1 的口径） | **9** | **保持 9 不改**；改成 8 会让 `.ly-title` 被误判越界 |
| **`views.css:2713` 块注释「下面 9 个选择器」** | 块内实际 **8** 个 | **注释错**，由 **t44** 改为「下面 8 个选择器（另 `.ly-title` 见 `views.css:1086`）」 |

CSS 行号仅作线索（R-5），t44 施工后可能漂移。

**为什么 `.pl-meta h2` → `.pl-meta h1` 是回归修复而不是新增视觉变化**（captain 16:16 git 证据，t46 独立复核一致）：

- **基线（git HEAD）**：本地歌单详情是 `<div class="page-head"><h1>${esc(d.playlist.name)}</h1><span class="sub">…</span>…</div>`（`app.js:4306`）⇒ 命中白名单第 1 条 `.page-head h1`（`views.css:2714`）⇒ **基线标题是衬线**。
- **工作树**：`views-library.js:495-510` 改成 `.pl-head > .pl-cover + .pl-meta > <h1>`（封面功能，`:492-493` 注释：「以前这里只有文字标题，看起来就像「图片没同步」」）⇒ `.pl-meta h1` **不在白名单** ⇒ **标题静默丢了衬线 = 回归**。
- **`.pl-meta h2` 一直是死选择器**：git HEAD 的 `app.js` / `index.html` 与工作树的 `tingyu/web/js/*.js` / `index.html` **均零命中**（HEAD 的 `.pl-meta` 只有在线歌单详情 `app.js:1453`，且只含 `plImportState`）⇒ **从未存在过对应 DOM**。
- 选 (a) 恢复基线外观；**选 (b) 删死选择器会把这次回归永久固化**（本项目判据一直是「与基线一致」而非「与当前状态一致」）。

**⚠️ t44 必须补的另一半（否则不是完整回归修复）**：只把 `views.css:2718` 的选择器换成 `.pl-meta h1`，`.pl-meta h1` 只能拿到白名单块的 `font-family` / `line-height` / `letter-spacing`，**拿不到 `font-size` 与 `font-weight`** —— 全仓无全局 `h1` 字号规则（`base.css:34` 只有 `h1, h2, h3, h4, p { margin: 0; }`），`.pl-meta` 自身也只有 `:414` 容器 / `:416` `.pl-meta b` / `:418` `.pl-meta .sub`，**没有任何规则命中 `.pl-meta h1`** ⇒ 落到浏览器默认 `font-size: 2em` / `font-weight: 700`。

| 档位 | 浏览器默认 `2em × --fs-body` | 基线 `--fs-display` | 差值 |
|---|---|---|---|
| small | `2 × 13px = 26px` | `26px`（`tokens.css:136`） | **0** |
| normal（默认） | `2 × 15px = 30px` | `28px`（`tokens.css:137` / 兜底 `:140`） | **+2px** |
| large | `2 × 17px = 34px` | `32px`（`tokens.css:138`） | **+2px** |

字重：浏览器默认 `700` vs 基线 `.page-head h1`（`views.css:32-37`）的 `font-weight: 600`。

⇒ **t44 必须在 `views.css` 另给 `.pl-meta h1` 补 `font-size: var(--fs-display); font-weight: 600;`**（可直接复用 `.page-head h1` 的 `views.css:32-37` 声明），否则**只恢复衬线、不恢复字号字重，不构成「恢复 git HEAD 基线」**。t23 验收须实测 `.pl-meta h1` 的 `getComputedStyle` 三项（`font-family` 含 `serif` / `font-size` = `--fs-display` / `font-weight` = `600`）与 `.page-head h1` 一致。

### 3.10 `--player-inset` 与浮条几何（关闭 P0-5 / P2-5）

| 规则 | 目标值 |
|---|---|
| `.player { bottom }` | `var(--player-inset)` |
| `.player { border-radius }` | `var(--r-lg)`（16px；现状 18px/16px 两处脱离阶梯） |
| `.drawer { bottom }` | `calc(var(--player-h) + var(--player-inset) + var(--sp-2))` |
| `.toast { bottom }` | `calc(var(--player-h) + var(--player-inset) + var(--sp-3))` |
| `.view { padding-bottom }` | `calc(var(--player-h) + var(--player-inset) + var(--sp-6))` |
| `.side-expand { bottom }` | `calc(var(--player-h) + var(--player-inset) + var(--sp-3))` |

几何验收（`--player-inset` = 12px 桌面 / 8px+safe 触屏）：

| 场景 | 浮条顶边 | `.drawer` 底边 | `.toast` 底边 | `.view` 底留白 | 结论 |
|---|---|---|---|---|---|
| 桌面 1280 | 96px | 104px（余 8px） | 108px（余 12px） | 128px（余 32px） | ✅ 无重叠 |
| 触屏 768/375 | 116px+safe | 124px+safe（余 8px） | 128px+safe（余 12px） | 140px+safe（余 24px） | ✅ 无重叠 |

浏览器断言：`document.elementFromPoint(浮条顶边 1px 处)` 必须返回 `.player` 内部元素（抽屉/Toast 打开时亦然）。

---

## 4. 图标系统契约

### 4.1 方案

**内联 SVG sprite，定义在 `index.html` 的 `<body>` 第一个子元素**（在 `#login` 之前）。不新建任何文件，不引用外部资源，因此对 `check_assets` 零影响。

```html
<svg class="ty-sprite" aria-hidden="true" focusable="false" width="0" height="0" style="position:absolute">
  <symbol id="i-home" viewBox="0 0 24 24"><path d="…"/></symbol>
  …
</svg>
```

**禁止**：`<use xlink:href>`、`href` 指向外部文件、`app.js` 里重复声明 `<symbol>`、在 symbol 内写死颜色。

### 4.2 几何规范

| 项 | 规则 |
|---|---|
| `viewBox` | 一律 `0 0 24 24`，写在 `<symbol>` 上 |
| 绘制安全区 | 有效图形落在 `2..22` 网格内（四周留 2） |
| 线性图标 | `<symbol>` 上写 `fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"` |
| 实心图标 | `<symbol>` 上写 `fill="currentColor" stroke="none"`（仅 §4.3 标「实心」的 3 个：`i-play` `i-pause` `i-heart-fill`） |
| 颜色 | 一律 `currentColor`，颜色由父元素 `color` 决定 |
| 尺寸 | 三档 `--ico-sm 16px` / `--ico-md 20px` / `--ico-lg 24px`；`<svg class="ico">` 的宽高由 CSS `.ico{width:var(--ico-md);height:var(--ico-md)}` 给，**不写死 px** |
| 描边粗细 | 线性统一 `1.5`；24px 档可读性不足时允许 `2`，但**同一档内必须一致** |

### 4.3 symbol id 命名表

**导航 11 项**（现状 `index.html:47-57`）

| id | 语义 | 替换字形 | 现状位置 | 类型 |
|---|---|---|---|---|
| `i-home` | 首页 | ◆ | `index.html:47` | 线性 |
| `i-heart` | 收藏（导航） | ♥ | `index.html:48` | 线性 |
| `i-history` | 最近播放 | ◷ | `index.html:49` | 线性 |
| `i-album` | 专辑 | ▦ | `index.html:50` | 线性 |
| `i-artist` | 歌手 | ☺ | `index.html:51` | 线性 |
| `i-genre` | 风格 | ◈ | `index.html:52` | 线性 |
| `i-library` | 音乐库 | ♪ | `index.html:53` | 线性 |
| `i-folder` | 文件夹 | ▤ | `index.html:54` | 线性 |
| `i-cloud` | 在线搜歌 | ☁ | `index.html:55` | 线性 |
| `i-sparkle` | 刮削 | ✦ | `index.html:56` | 线性 |
| `i-settings` | 设置 | ⚙ | `index.html:57` | 线性 |

**播放控制 7 项**（5 项基础 + 模式三态）

| id | 语义 | 替换字形 | 现状位置 | 类型 |
|---|---|---|---|---|
| `i-prev` | 上一首 | ⏮ | `index.html:104,149`；`app.js` 无 | 线性 |
| `i-play` | 播放 | ▶ | `index.html:105,150`；`app.js:499,555,624,1442,1687,2092,2287,2387,2403,2429,5426,5783,5844,5853,6069,6080` | **实心** |
| `i-pause` | 暂停 | ❚❚ / Ⅱ | `app.js:5783,6068,2441` | **实心** |
| `i-next` | 下一首 | ⏭ | `index.html:106,151` | 线性 |
| `i-mode-loop` | 播放模式：列表循环 | ↻ | `index.html:107`；`app.js:4841,6156,6666` | 线性 |
| `i-mode-one` | 播放模式：单曲循环 | ↻¹ | `app.js:4841,6156,6666` | 线性 |
| `i-mode-shuffle` | 播放模式：随机 | ⤨ | `app.js:4841,6156,6666` | 线性 |

**顶栏 / 播放条 / 弹层图标按钮**

| id | 语义 | 替换字形 | 现状位置 | 类型 |
|---|---|---|---|---|
| `i-menu` | **打开导航**（移动端菜单） | ☰ | `index.html:71` `#menuBtn` | 线性 |
| `i-sidebar` | **展开侧栏** | ☰ | `index.html:67` `#sideExpand` | 线性 |
| `i-queue` | **播放队列** | ☰ | `index.html:118` `#queueBtn` | 线性 |
| `i-search` | 搜索 | ⌕ | `index.html:74` `#searchBtn` | 线性 |
| `i-theme-auto` | 主题：跟随系统 | ◒ | `app.js:6498,6499` | 线性 |
| `i-theme-dark` | 主题：深色 | ◐ | `index.html:79`；`app.js:6498,6499` | 线性 |
| `i-theme-light` | 主题：浅色 | ◑ | `app.js:6498,6499` | 线性 |
| `i-lyrics` | 歌词 | 词 | `index.html:117` `#lyricBtn` | 线性 |
| `i-heart-fill` | 已收藏 | ♥ | `app.js:431,5395,5888,5891,6165` | **实心** |
| `i-close` | 关闭 | ✕ / × | `index.html:86,125,162,173`；`app.js:821,6594,4756,6396,6409,6519` | 线性 |
| `i-expand` | 全屏 | ⛶ | `index.html:133` `#lyExpand`；`app.js:6186` | 线性 |
| `i-collapse` | 退出全屏 | ⤡ | `app.js:6186` | 线性 |
| `i-chevron-down` | 收起播放页 | ⌄ | `index.html:131` `#lyClose` | 线性 |

**通用操作**

| id | 语义 | 替换字形 | 现状位置 | 类型 |
|---|---|---|---|---|
| `i-plus` | 新建歌单 / 加入歌单 | ＋ | `index.html:59`；`app.js:433` | 线性 |
| `i-chevron-left` | 收起侧栏 / 轨道翻页左 | ‹ | `index.html:63`；`app.js:600` | 线性 |
| `i-chevron-right` | 轨道翻页右 / 目录展开 | › / ▸ | `app.js:601`；`style.css:3391`；`app.js:963,2782` | 线性 |
| `i-arrow-left` | 返回 | ← | `app.js:818,1762,1772,1796,3149,5511` | 线性 |
| `i-arrow-right` | 下一首（队列抽屉快捷键提示） | → | `index.html:66`；`js/queue.js:28`（`icon('arrow-right')`） | 线性 |
| `i-arrow-up` | 上移 | ↑ / ▲ | `app.js:3340,3533,3269,3275,3925,4064,4796,4799` | 线性 |
| `i-arrow-down` | 下移 | ↓ / ▼ | `app.js:3342,3533,3273,3925,4064,4796,4799` | 线性 |
| `i-check` | 成功 / 选中标记 | ✓ | `app.js:1678,6396`；`.acc-tick` | 线性 |
| `i-info` | 文件信息 | ⓘ | `app.js:435` | 线性 |
| `i-download` | 下载 | ⤓ | `app.js:437` | 线性 |
| `i-share` | 复制分享链接 | ⧉ | `app.js:439` | 线性 |
| `i-trash` | 删除 | 🗑 | `app.js:441`（**emoji，必须替换**） | 线性 |
| `i-swap` | 换源 | ⇄ | `app.js:2090,2093,2419` | 线性 |
| `i-music` | 曲目/歌单占位 | ♪ / ♬ | `app.js:413,498,1501,2079,5399,5499,1725,1802,5223,5224,6577`；`style.css:878` | 线性 |

**合计 45 个 symbol**（导航 11 + 播放控制 7 + 顶栏/播放条/弹层 13 + 通用操作 14）。三处语义不同的 ☰ 分别命名 `i-menu` / `i-sidebar` / `i-queue`，**禁止共用 id**。

> **v1.1 修订（2026-12-11）：44 → 45，补入 `i-arrow-right`。** 原清单在「通用操作」组里列了 `i-arrow-left` / `i-arrow-up` / `i-arrow-down` 却独缺 `i-arrow-right`，是**清单漏项，不是实现多写**——该 symbol 在 `index.html:66` 有定义，被 `js/queue.js:28` 的队列抽屉快捷键提示「Shift + ← / → 上一首/下一首」真实使用，删掉会让提示缺字形。qa 已核：45 定义 / 0 重复 id / 0 死符号，26 个静态 `<use>` + 21 个 JS 字面量实参 + 4 个三元传参全部命中，「引用 ⊆ 定义」成立。
>
> **核对陷阱**：`TY.icon(name)`（`js/core.js:363-364`）内部拼 `#i-${name}`，JS 侧调用写作 `icon('arrow-right')` **不带 `i-` 前缀**。因此 `grep -r 'i-arrow-right' tingyu/web/js/` 会**只命中 0 处**，看起来像死符号——核对引用必须用 `grep -rE "icon\('(arrow-right)'\)"` 或直接比对 `<use href>` 的解析结果，不要用 id 字面量 grep 判死符号。

### 4.4 不改图标的两处（明确例外）

| 项 | 处置 | 理由 |
|---|---|---|
| `.hs-eq`（播放中均衡器） | 保持 CSS 绘制（3 个 `<i>`），**不新增 symbol** | `app.js` 现状即 `<span class="hs-eq" aria-hidden="true"><i></i><i></i><i></i></span>` |
| 序号 ①–⑫（`.lx-order-no`） | 保持文本数字 | 是内容不是图标 |

### 4.5 引用写法（可直接照抄）

`index.html` 静态位置：

```html
<a href="#/home" data-route="#/home" class="nav-item"><svg class="ico" aria-hidden="true" focusable="false"><use href="#i-home"></use></svg>首页</a>
```

```html
<button class="icon-btn" id="queueBtn" type="button" title="队列" aria-label="播放队列"><svg class="ico" aria-hidden="true" focusable="false"><use href="#i-queue"></use></svg></button>
```

`tingyu/web/js/core.js` 导出（`app.js` 模板里一律走它，**禁止**在模板里手写 `<svg>`）：

```js
// core.js —— 挂在 window.TY 上
TY.icon = (name, cls) =>
  `<svg class="ico${cls ? ' ' + cls : ''}" aria-hidden="true" focusable="false"><use href="#i-${name}"></use></svg>`;
```

模板用法：`${TY.icon('play')}`、`${TY.icon('trash')}`、`${TY.icon('heart-fill')}`。

`style.css` 里 3 处字形 `content` 必须清空，改由模板插 `<svg class="ico">`：

| 位置 | 现状 | 目标 |
|---|---|---|
| `style.css:878` | `content: "♪";` | `content: "";` + 模板插 `TY.icon('music')` |
| `style.css:3391` | `content: "▸";` | `content: "";` + 模板插 `TY.icon('chevron-right')` |
| `style.css:3395` | `content: "▾";` | `content: "";` + 模板插 `TY.icon('chevron-down')` |

### 4.6 图标无障碍规则

1. 所有 `<svg class="ico">` 一律 `aria-hidden="true" focusable="false"`。
2. 纯图标按钮必须有 `aria-label`；图标 + 文字的按钮不加 `aria-label`（用文字作可访问名）。
3. `aria-label` 文案属冻结事实（§12.5），改文案必须同步 acceptance。

### 4.7 图标验收

```
grep -nP '[\x{2190}-\x{2BFF}\x{1F300}-\x{1FAFF}\x{2660}-\x{266F}\x{25A0}-\x{25FF}]' tingyu/web/index.html tingyu/web/app.js tingyu/web/js/*.js   # 必须无输出
grep -c '<symbol id="i-' tingyu/web/index.html    # 必须 = 45
grep -o 'id="i-[a-z-]*"' tingyu/web/index.html | sort | uniq -d   # 必须无输出（无重复 id）
grep -n 'use href="#i-' tingyu/web/js/*.js | grep -v 'TY.icon'    # 模板内禁止手写 use
```

---

## 5. 文件模块化契约

### 5.1 CSS 分层

`tingyu/web/css/` 7 个文件，职责与禁止：

| 文件 | 职责 | 禁止 |
|---|---|---|
| `css/tokens.css` | 全部 `--x:` 定义（浅 / 深 / 高对比 / 四档预设 / 密度 / 动效开关 / z 阶梯） | 禁止出现选择器规则（`{ … }` 里只能是变量） |
| `css/base.css` | reset、`body`、`.hidden` `.sr-only` `.only-mobile`、通用文本工具类（`.hint/.warn/.mid/.bad/.ok/.sub/.grow/.num/.mono`）、全局焦点环、`.ico` 基础 | 禁止出现页面专属 class |
| `css/layout.css` | `.app` grid、`.sidebar`（含收起态与移动抽屉态）、`.main`、`.topbar`、`.view`、`.player` 骨架与浮条几何、`--player-inset` 的使用方 | 禁止定义组件内部样式 |
| `css/components.css` | `.btn` `.icon-btn` `.play-btn` `.chip` `.seg` `.card` `.badge` `.tracks` `.modal` `.toast` `.drawer` `.scrim` 表单控件 | 禁止出现页面专属 class |
| `css/views.css` | 页面专属：首页 hero/rail/home-song、专辑页、文件夹、在线搜歌、设置、刮削、歌词页、登录卡、洛雪源 `.lx-*`、跨源 `.co-*` | 禁止赋值自定义属性（§3.1） |
| `css/responsive.css` | 全部 `@media (max-width|min-width)` 断点规则（含 820 档 token 覆盖） | 禁止出现新的组件定义 |
| `css/themes.css` | `@media (prefers-reduced-motion)`、`html[data-motion="reduced"]`、`@media (prefers-contrast: more)` 的**非 token** 规则、`forced-colors` / `prefers-reduced-transparency` 骨架（§9.4） | 禁止赋值颜色 token |

**层级依赖方向（单向，禁止反向引用）**：

```
tokens → base → layout → components → views → responsive → themes
```

即 `tokens.css` 不得出现 `.btn` 等选择器；`components.css` 不得出现 `.home-song`；`responsive.css` 只能覆盖前 5 层已有的选择器，不得新增选择器。

**`style.css` 只允许是注释 + 7 行 `@import`**，且 `@import` 必须在任何其他规则之前（CSS 规范）：

```css
/* 听屿前端样式入口。分层见 docs/tingyu/UI-REFACTOR-SPEC.md §5.1。
   本文件不得包含除 @charset / @import / 注释以外的任何内容。 */
@import url("css/tokens.css");
@import url("css/base.css");
@import url("css/layout.css");
@import url("css/components.css");
@import url("css/views.css");
@import url("css/responsive.css");
@import url("css/themes.css");
```

核对：

```
grep -cE '^@import url\("css/(tokens|base|layout|components|views|responsive|themes)\.css"\);$' tingyu/web/style.css   # 必须 = 7
grep -vE '^\s*(/\*|\*|@import url\("css/|\*/)' tingyu/web/style.css | grep -vE '^\s*$'   # 必须无输出
```

> `@import` 用**裸相对路径** `css/tokens.css`（相对 `style.css` 所在目录）。`check_assets` 已支持三种写法并按「相对当前文件目录」解析裸路径（`check_assets.mjs:107-122`），因此这 7 行会被门禁检查目标存在。

### 5.2 JS 方案：**经典脚本 + `window.TY` 命名空间 + app.js 顺序加载器**

**二选一的裁定：选经典脚本，不选 ES Module。** 理由（逐条可核）：

| 判据 | ES Module | 经典脚本 + 命名空间 | 结论 |
|---|---|---|---|
| `index.html` 现有两处内联 `onclick`（`:63`、`:67`）必须继续可用 | 模块作用域严格，`onclick` 找不到模块内函数 | 内联 `onclick` 只用 `document.getElementById`，不依赖任何全局函数 | 两者都无需改 index.html |
| 是否要改 `index.html` | **必须**加 `<script type="module">` 或 13 个 `<script>`（跨成员耦合，且 `check_assets` 的引用检查会新增 13 条） | **不需要**，index.html 零改动 | 经典脚本胜 |
| strict mode | 模块自动 strict，`app.js` 现已是 `(() => { 'use strict'; … })()`，语义一致 | 每个模块自带 IIFE + `'use strict'`，与现状一致 | 平手 |
| 全局可见性 | 需显式 `window.X = …` 导出 | `window.TY` 命名空间天然可见 | 平手 |
| 加载顺序 | 静态 `import` 自动按依赖图 | 加载器顺序加载，顺序即依赖 | 平手 |
| 分片版本号 | 动态 `import()` 拿不到 `?v=` | 加载器从 `document.currentScript.src` 同步抓 query | 经典脚本胜 |
| 门禁可见性 | `import` 语句被 `check_assets` 判据 7 检查 | 13 条 `.src = '/js/xxx.js' + q` 字面量赋值被 `check_assets` 现有判据直接看见 | 经典脚本胜 |

### 5.3 `app.js` 入口职责（唯一入口，保留 `?v=__ASSET_V__`）

`app.js` **只能**包含这 5 件事，不得包含任何业务逻辑：

```js
(() => {
  'use strict';
  // 1) 同步阶段挂命名空间与调试出口（必须在任何异步之前）
  window.TY = { state: {}, mods: {}, handlers: {} };
  window.TY.probeMap = {};                 // 必须是活对象：probe_check.mjs 会写入后调 apply()
  window.__tyProbe = { state: () => window.TY.probeMap, apply: () => window.TY.applyProbeMarks() };

  // 2) 从自身 src 同步抓 ?v=
  const ver = (document.currentScript && document.currentScript.src.split('?')[1]) || '';
  const q = ver ? '?' + ver : '';

  // 3) 顺序加载（前一个 onload 再插下一个），全部完成才 boot
  const run = (i) => {
    if (i >= 13) return window.TY.boot();
    const s = document.createElement('script');
    s.onload = () => run(i + 1);
    s.onerror = () => document.documentElement.setAttribute('data-ty-error', s.src);
    switch (i) {
      case 0:  s.src = '/js/core.js' + q; break;
      case 1:  s.src = '/js/auth.js' + q; break;
      case 2:  s.src = '/js/theme.js' + q; break;
      case 3:  s.src = '/js/tracks.js' + q; break;
      case 4:  s.src = '/js/player.js' + q; break;
      case 5:  s.src = '/js/queue.js' + q; break;
      case 6:  s.src = '/js/lyrics.js' + q; break;
      case 7:  s.src = '/js/views-library.js' + q; break;
      case 8:  s.src = '/js/views-online.js' + q; break;
      case 9:  s.src = '/js/views-scrape.js' + q; break;
      case 10: s.src = '/js/views-settings.js' + q; break;
      case 11: s.src = '/js/roots.js' + q; break;
      case 12: s.src = '/js/router.js' + q; break;
    }
    document.head.appendChild(s);
  };
  run(0);
})();
```

**加载契约（逐条可核）**

| # | 契约 | 核对 |
|---|---|---|
| L1 | **禁止**用 `const MODULES = [...]` 数组 + 循环拼接（`check_assets` 只认 `.src = "字面量"`，拼接路径它看不见，t5 无法机械验收） | `grep -c "const MODULES" tingyu/web/app.js` 必须 = 0 |
| L2 | 必须有**恰 13 处** `s.src = '/js/xxx.js' + q;`，每处右侧是 `/js/*.js` 字面量，顺序与 §5.4 表的序号一致 | `grep -cE "s\.src = '/js/[a-z-]+\.js' \+ q" tingyu/web/app.js` 必须 = 13 |
| L3 | 13 条赋值必须覆盖且只覆盖 §5.4 的 13 个文件 | `grep -oE "'/js/[a-z-]+\.js'" tingyu/web/app.js \| sort -u \| wc -l` 必须 = 13 |
| L4 | `?v=` 从 `document.currentScript.src` 同步读取，拼成 `q` 传给每个模块 | `grep -n 'currentScript' tingyu/web/app.js` 必须有 |
| L5 | 顺序加载（前一个 `onload` 再插下一个），禁止 `Promise.all` 并行 | `grep -n 'Promise.all\|async function run' tingyu/web/app.js` 必须无输出 |
| L6 | 全部加载完才 `TY.boot()`；boot 完成前 `#app` 与 `#login` 都保持 `.hidden`（index.html 初始态不变） | 浏览器：模块加载中 `document.querySelector('#app').classList.contains('hidden') === true` |
| L7 | `window.__tyProbe` 与 `window.TY.probeMap` 在**同步阶段**挂上；`__tyProbe` 形状必须是 `{ state(): object, apply(): void }`，`state()` 返回的必须是 `TY.probeMap` **同一个活对象**（不能返回副本/快照） | 浏览器：`const o = __tyProbe.state(); o.__t = 1; __tyProbe.state().__t === 1` |
| L8 | 任一模块 404 → `html[data-ty-error]` 写入失败模块路径，且**不 boot**（避免半初始化状态） | 浏览器：人为改坏一个路径，`#app` 保持 `.hidden`，`data-ty-error` 有值 |

### 5.4 `web/js/` 文件清单与导出契约

| # | 文件 | 职责 | 导出到 `window.TY` |
|---|---|---|---|
| 1 | `js/core.js` | `TY` 骨架与**全部无状态工具**：`$`/`$$`、`view`（`#view` 元素，**全局唯一实例，各视图禁止自己再 `$('#view')`**）、`S`（全局会话状态对象）、`store`/`sess`（storage 门面）、`api()`、`toast()`、`dialog()`、**`trapFocus()`**、**`icon()`**、`on()`/`dispatch()`（`data-act` 注册表）、**`smooth()`**、格式化与 URL 构造、`pageState`/`rememberPage`/`pageSize` | 见下方「core.js 完整导出表（40 个）」 |
| 2 | `js/auth.js` | `showLogin()`/`showApp()`/`doLogin()`/`logout()`、弱口令横幅 | `TY.showLogin TY.showApp TY.doLogin TY.logout TY.weakPw` |
| 3 | `js/theme.js` | 外观四件套：`applyTheme()`/`themeCycle()`/`setAccent()`/`setDensity()`/`setMotion()`（**只写 `html` 属性，不写色值**） | `TY.applyTheme TY.themeCycle TY.setAccent TY.setDensity TY.setMotion` |
| 4 | `js/tracks.js` | `trackRow()`/`trackTable()`/`cardHTML()`/`onlineTable()` 模板 + 注册行内 `data-act` 处理器（play/fav/addpl/info/dl/share/deltrack/…） | `TY.trackRow TY.trackTable TY.cardHTML TY.onlineTable` |
| 5 | `js/player.js` | `audio`、播放控制、进度拖拽、模式、音量、收藏当前曲、**主控 aria 状态同步**（§10.3） | `TY.audio TY.play TY.pause TY.next TY.prev TY.setMode TY.seekTo TY.setVol TY.toggleFav TY.syncPlayerAria` |
| 6 | `js/queue.js` | 队列抽屉渲染与操作、`#queueList` | `TY.renderQueue TY.openQueue TY.closeQueue` |
| 7 | `js/lyrics.js` | 歌词加载/渲染/同步/自动跟随、沉浸页开合 | `TY.renderLyric TY.loadLyric TY.syncLyric TY.openLyrics TY.closeLyrics` |
| 8 | `js/views-library.js` | 首页、专辑、歌手、风格、音乐库、收藏、最近播放、文件夹、歌单、搜索 | `TY.viewHome TY.viewAlbums TY.viewAlbum TY.viewArtists TY.viewArtist TY.viewGenres TY.viewTracks TY.viewFavorites TY.viewHistory TY.viewFolders TY.viewPlaylist TY.viewSearch` |
| 9 | `js/views-online.js` | 在线搜歌、在线歌单、换源候选 | `TY.viewOnline TY.viewOnlinePlaylist TY.openAltPicker` |
| 10 | `js/views-scrape.js` | 刮削页（上传、过滤、字段勾选、预检/执行） | `TY.viewScrape` |
| 11 | `js/views-settings.js` | 设置页全部卡片（含洛雪源、跨源兜底、备份、分享、用户） | `TY.viewSettings` |
| 12 | `js/roots.js` | 目录弹窗 `#rootsModal` | `TY.renderRoots TY.bindRootsModal TY.openRoots TY.closeRoots` |
| 13 | `js/router.js` | **`routes` 路由表（必须在本文件，见 TDZ 约束）**、`route()`、`bindNav()`、`boot()`、全局键盘、Esc、`.scrim` 创建与移除。**不参与 `probeMap`** | `TY.routes TY.route TY.bindNav TY.boot TY.openScrim TY.closeScrim` |

**core.js 完整导出表（40 个，必须与 `Object.assign(window.TY, { … })` 一一对应）**

| 分组 | 符号 |
|---|---|
| DOM / 命名空间（7） | `$` `$$` `view` `storageFacade` `store` `sess` `S` |
| 反馈 / 交互（7） | `toast` `dialog` `trapFocus` `icon` `on` `dispatch` `smooth` |
| 网络（1） | `api` |
| 格式化（8） | `esc` `fmtDur` `fmtDate` `fmtWhen` `fmtSize` `humanBytes` `humanErr` `optSelectHTML` |
| URL 构造（6） | `coverURL` `imgSrc` `trackCoverSrc` `albumCoverSrc` `mediaURL` `streamURL` |
| 杂项（5） | `BRAND_SVG` `shareCopy` `lyFont` `setLyFont` `a11yToggles` |
| 分页状态（4） | `pageState` `pageStateKey` `rememberPage` `pageSize` |
| 空态 / 错误态（2） | `emptyState` `errorState` |

机械核对（由 qa 执行，输出必须为空）：

```bash
node -e "
const fs=require('fs');const src=fs.readFileSync('tingyu/web/js/core.js','utf8');
const want=['\$','\$\$','view','storageFacade','store','sess','S','toast','dialog','trapFocus','icon','on','dispatch','smooth','api','esc','fmtDur','fmtDate','fmtWhen','fmtSize','humanBytes','humanErr','optSelectHTML','coverURL','imgSrc','trackCoverSrc','albumCoverSrc','mediaURL','streamURL','BRAND_SVG','shareCopy','lyFont','setLyFont','a11yToggles','pageState','pageStateKey','rememberPage','pageSize','emptyState','errorState'];
const miss=want.filter(n=>!new RegExp('(^|[{,\\\\s])'+n.replace('\$','\\\\\$')+'\\\\s*[,}]').test(src));
if(miss.length){console.error('core.js 缺导出: '+miss.join(' '));process.exit(1)}
"
```

**归属裁决（消除歧义）**

| 符号 | 属主 | 其它模块怎么用 |
|---|---|---|
| `view` | `core.js`（唯一实例） | 解构 `const { view } = window.TY`；**禁止**任何视图自己 `$('#view')` / `document.getElementById('view')` |
| `audio` | `player.js` | 序号 `< 5` 的模块（`auth.js` 的 `logout` 等）**必须调用时** `window.TY.audio`，禁止解构 |
| `S` | `core.js` | 读写都经 `TY.S`；写只允许在属主模块内（§5.5） |
| `probeMap` | **app.js 同步阶段创建** | `views-online.js` 填充并提供 `TY.applyProbeMarks()`；`router.js` 不参与 |
| `routes` | `router.js`（必须最后加载） | 见下方 TDZ 约束 |

**必须从 JS 删除的符号**（换肤后不再需要）：`hexRGB`（app.js:6365）、`ACCENT_PRESETS`（app.js:6357）——四档预设色值已全部收敛到 `css/tokens.css`（§3.4），JS 侧不得再出现任何色值。核对：`grep -nE '#[0-9a-fA-F]{3,8}' tingyu/web/app.js tingyu/web/js/*.js` 必须无输出（`BRAND_SVG` 改用 `var(--brand-*)` 后同样无字面色）。

**模块写法（每个文件必须同构）**

```js
(() => {
  'use strict';
  const { $, $$, esc, icon, store, api, toast, on, state } = window.TY;   // 依赖只从 TY 解构
  // … 本模块实现 …
  Object.assign(window.TY, { trackRow, trackTable, cardHTML });
})();
```

**依赖方向与 TDZ 硬约束**

| # | 约束 | 核对 |
|---|---|---|
| D1 | 模块 `N` 的 `const { … } = window.TY` **只能**包含序号 `< N` 的模块导出的符号（加载时解构） | gate-eng 静态判据 A2（§6.3） |
| D2 | 跨序号引用（`doLogin` → `TY.boot()`、`logout` → `TY.audio`、`theme` → `TY.play` 等）**必须写成调用时读取** `window.TY.x()`，禁止进 `const` 解构 | `grep -nE "const \{[^}]*\b(boot\|audio\|applyProbeMarks\|play\|pause)\b" tingyu/web/js/auth.js tingyu/web/js/theme.js` 必须无输出 |
| D3 | **`routes` 路由表必须在 `js/router.js`（最后加载）**。现状 `app.js:330` 的 `const routes = [...]` 直接引用 17 个视图函数；若留在 core 会在加载期 TDZ `ReferenceError` 白屏（全文件 252 个顶层声明里，这是唯一一处加载期求值的前向引用） | `grep -c "const routes" tingyu/web/js/core.js` 必须 = 0；`grep -c "const routes" tingyu/web/js/router.js` 必须 = 1 |
| D4 | 禁止循环依赖：`import`/`export` 语义的依赖图必须是 DAG；任何模块不得在**加载期**调用序号大于自身的模块导出 | 浏览器：13 个模块加载期间 console 无 `ReferenceError` / `TypeError` |
| D5 | 模块顶部**禁止**出现除 `const { … } = window.TY` 以外的跨模块取值（不得 `window.TY.x` 赋给顶层 `const`） | `grep -nE "^const [a-zA-Z]+ = window\.TY\." tingyu/web/js/*.js` 必须无输出 |

### 5.5 状态归属契约（跨模块只读 `TY.state`，写只由属主）

| 状态 | 属主模块 | 现状位置（`app.js`） |
|---|---|---|
| `store`、`sess` | `core.js` / `auth.js` | 顶层 `store`、`sess` |
| `theme`、`accent`、`density`、`motion` | `theme.js` | `applyTheme`/`applyAccent`/`setDensity`/`setMotion` |
| `queue`、`idx`、`playing`、`mode`、`vol`、`rate`、`sleep`、`seekDragging`、`sleepTimerId`、`nowPlaying` | `player.js` | 播放相关顶层 `let` |
| `lyEls`、`lyricData`、`lyOpen` | `lyrics.js` | `lyEls` 等 |
| `onlineTab`、`pageSizeCache`、`onlyPlayable`、`forceSearch`、`searching`、`srcExpanded`、`autoSavePreview`、`qfmtSeq`、`onlineViewSeq`、`previewPrecheckSeq`、`preferFormatCache`、`onlineRestored` | `views-online.js` | 在线搜歌相关顶层 `let` |
| **`probeMap`** | **app.js 同步阶段创建空对象**；`views-online.js` **填充**并提供 `TY.applyProbeMarks()`；`router.js` **不参与** | app.js:1065 `let probeMap = {}` |
| `deletePrefCache`、`lxState`、`coOrder`、`scanState` | `views-settings.js` | 设置相关顶层 `let` |
| `scrPicked`、`scrFilter` | `views-scrape.js` | 刮削相关顶层 `let` |
| `routeSeq`、`currentRoute` | `router.js` | `routeSeq` 等 |

**规则**：① 跨模块**读**一律 `TY.state.x`；② **写**只允许在属主模块内；③ 属主模块必须同时提供同步函数（如 `TY.setMode()`），禁止其它模块直接赋值。核对：`grep -n 'TY.state\.[a-zA-Z]* *=' tingyu/web/js/*.js` 的每一行必须落在上表对应属主文件内。

**`probeMap` 的唯一例外**（因为 `tools/acceptance/probe_check.mjs` 依赖它）：`window.TY.probeMap` 由 app.js 在**同步阶段**创建为 `{}`；`__tyProbe.state()` 必须返回**同一个活对象**（L7）；`views-online.js` 只负责往里写并提供 `TY.applyProbeMarks()`；`router.js` 不得读写 `probeMap`（`grep -c 'probeMap' tingyu/web/js/router.js` 必须 = 0）。

### 5.6 缓存策略

| 资源 | 响应头（`main.go` `webHandler`） | 是否需要 `?v=` |
|---|---|---|
| `/app.js`、`/style.css` | `no-cache, must-revalidate` | **必须** `?v=__ASSET_V__`（`check_assets` 判据 3） |
| `/js/*.js`、`/css/*.css` | `no-cache, must-revalidate` | **不需要**；加载器附加的 query 仅用于排障，不影响缓存 |
| `/api/*` | 现有策略不变 | — |

`/js/*` 与 `/css/*` 天然可访问（`api.go` 的 `isStaticPath` 按后缀放行 `.js` `.css`），无需后端改动。

---

## 6. 门禁适配契约（给 gate-eng）

### 6.1 `check_api_contract.mjs`

| 项 | 要求 |
|---|---|
| 扫描范围 | 从 `tingyu/web/*.js`（排除 `sw.js`）改为 **`tingyu/web` 递归**（含 `web/js/*.js`），排除规则与 `check_docs_counts` 一致（跳过 `node_modules`、隐藏目录、`_` 开头、`.probe.`/`.tmp.`、`sw.js`） |
| 判据不变 | 每个 `/api/…` 字面量必须匹配某条 Go `HandleFunc`，例外走 `tools/gates/api-allowlist.txt` |
| 新增自检 | **已裁定：断言「`app.js` 里的 `/api/` 字面量数量 = 0」**（模块化后 API 调用全部下沉到 `js/core.js` 的 `api()` 与各视图模块）。机械可断言、不绑定历史快照；「总数 = 149 且集合一致」不进门禁，改由 qa 在 t5 用 §11.2 grep 人工核对。**豁免机制**：默认白名单为空；若 `app.js` 确需保留引导期接口调用，js-eng 须在 t4 输出中逐处列出并向 captain 申请，获批后 gate-eng 写入 `tools/gates/appjs-api-allowlist.txt`（每行一个字面量 + 理由），门禁改为「`app.js` 的 `/api/` 字面量 ⊆ 白名单」。gate-eng 须把本裁定写进脚本注释 |
| 红线 | 禁止把 `/api/` 拆成**前缀动态**形态（正则抓不到，会静默漏检）：`` `${base}/api/x` ``、`'/api' + '/x'`、`'/' + 'api'`。后缀插值 `'/api/x/${id}'` 主正则**抓得到**（t11 F5 更正：原示例 `` `/api/${x}` `` 会被主正则命中，不是漏检形态），但仍属改写，§12.2 冻结不允许。**已知盲区（t11 F1）**：`const BASE='/api'; fetch(BASE+'/playlist')` 这类基址常量拼接当前判绿，t12 补标识符追踪；**t4 禁止引入该形态** |

### 6.2 `check_docs_counts.mjs`

| 项 | 要求 |
|---|---|
| web 口径 | 已是「`tingyu/web` 递归 `*.js`/`*.css`/`*.html`，排除 `sw.js` 与临时探针」（脚本第 17-20 行注释已更新）——**无需再改**，但必须确认 `code-map.md` 的计数行在每次行数变化后由 qa 跑 `--fix` 重写 |
| 文件数校验 | **不在门禁里硬编码「css=7 / js=13」**（施工中反复变红）。改由 `check_docs_counts` 的递归口径 + `code-map.md` 一致性覆盖：qa 人工核对 `web/css/` 恰 7 个 `.css`、`web/js/` 恰 13 个 `.js`，并与 §5.1 / §5.4 的清单逐条比对 |

### 6.3 `check_assets.mjs`（现状已覆盖，缺 1 条）

现状（`check_assets.mjs:107-148`）已检查：`@import` 三种写法的目标存在且非外链；JS 的静态 `import` / `export from` / 动态 `import()` / `.src = "字面量"` 目标存在且非外链；t7 已补「CSS `@import` 裸路径不再静默跳过」。**本规范刻意避开拼接路径**（§5.3 L1/L2 强制 13 条 `.src = '/js/xxx.js' + q` 字面量赋值），因此门禁**不需要**新增模块链判据。仍需新增的是「模块内禁止再套加载器」与「入口唯一性」：

| 判据 | 内容 |
|---|---|
| A1 | **（已取消）** 不再解析 `const MODULES = [`——模块链由现有 `.src = "字面量"` 判据覆盖（§5.3 L2/L3） |
| A2 | `web/js/*.js` 中不得出现模块加载语句（`import` / `export from` / `import()` / `.src =` / `document.write` / `document.createElement('script')`），防止模块内再套加载器 |
| A3 | **（已取消）** 文件数校验移交 `check_docs_counts` + `code-map.md` 一致性（§6.2） |
| A4 | `index.html` 里的 `<script>` 与 `<link rel=stylesheet>` 数量必须保持 **1 个 script + 1 个 stylesheet**（防止有人为了模块化去改 index.html） |
| A5 | `web/app.js` 中 `.src = '/js/…'` 的字面量必须恰 13 条，且去重后覆盖且只覆盖 `web/js/` 下实际存在的文件（由现有 `.src` 判据 + §5.3 L3 的 grep 共同覆盖） |

### 6.4 `check_acceptance.mjs` / `check_deploy_sync.mjs`

与前端三文件无关，本轮不改。

---

## 7. 组件契约

> 每条「状态」列均要求 CSS 里存在对应规则；「触达」列的数值即验收断言值。

### 7.1 按钮 `.btn` / `.btn.ghost` / `.btn.primary` / `.btn.small`

| 项 | 契约 |
|---|---|
| 结构 | `<button class="btn [ghost|primary] [small]" type="button">` |
| 尺寸 | `.btn` `min-height: var(--hit)`；`.btn.small` **同样 `min-height: var(--hit)`（32px）**，靠 `font-size: var(--fs-label)` + `padding-inline: var(--sp-2)` 区分（**不设 26px 豁免**，且用 `min-height` 不用 `height`） |
| 状态 | `:hover` 底色 `var(--row-hover)`；`:active` 底色 `var(--row-active)`；`:focus-visible` `outline: 2px solid var(--accent); outline-offset: 2px`；`:disabled` `opacity: .45; cursor: not-allowed`，且**必须**同时有 `aria-disabled="true"`；`[aria-busy="true"]`（loading）显示 `TY.icon('…')` + 文案，**禁止**只转圈无文字 |
| 触达 | 桌面 ≥32px，≤820px ≥44px |
| 无障碍 | 原生 `<button type="button">`；图标按钮必须有 `aria-label`；loading 态 `aria-busy="true"` |
| 深/浅/高对比 | 三档只换 token；高对比下 `:focus-visible` 3px（`themes.css`） |
| 现状修正 | `.login-card .btn` 36px、`.side-collapse` 28px、`.side-expand` 34px 全部改为 `min-height: var(--hit)` |

### 7.2 图标按钮 `.icon-btn` / `.play-btn`

| 项 | 契约 |
|---|---|
| 结构 | `<button class="icon-btn" type="button" aria-label="…"><svg class="ico" aria-hidden="true" focusable="false"><use href="#i-x"></use></svg></button>` |
| 尺寸 | `min-width: var(--hit); min-height: var(--hit)`；**820 档禁止压回 40px**（现状 `style.css:2554-2555`） |
| 状态 | hover `var(--row-hover)`；active `var(--row-active)`；focus-visible 同上；`[aria-pressed="true"]` 底色 `var(--accent-wash)` + 图标 `var(--accent)`；disabled 同 7.1 |
| 修正清单 | `.search .icon-btn` 26px → 32px；`.play-btn` 820 档 40px → 44px |

### 7.3 卡片 `.card`

| 项 | 契约 |
|---|---|
| 结构 | `<div class="card"><div class="cover"><img …><div class="cover-ph">…</div></div><div class="t">…</div><div class="s">…</div><button class="play-fab">…</button></div>` |
| 圆角 | `var(--r-md)`（8px）；封面圆角同 |
| 状态 | hover `box-shadow: var(--shadow-1)` + `transform: translateY(-1px)`（**只动 transform/box-shadow**）；focus-within 显示 `.play-fab`；`.play-fab` 尺寸 `var(--hit)` |
| 触达 | `.play-fab` ≥32/44px；卡片本体可点击区 ≥ 卡片可见面积 |
| 无障碍 | `.play-fab` 必须有 `aria-label`（现状 `app.js:555` 已有 `播放专辑《…》`）；封面 `img` 必须有 `alt` |
| 占位 | `.cover-ph` 用 `TY.icon('music')` / `TY.icon('artist')`，替代 `♪`/`☺` |

### 7.4 曲目表 `.tracks`

| 项 | 契约 |
|---|---|
| 结构 | `<div class="tracks-wrap"><table class="tracks"><thead>…</thead><tbody><tr class="[playing]" data-id="…">…</tr></tbody></table></div>` |
| 冻结 | `thead th.num` / `th.act`、`td.num` / `td.act`、`.idx`、`.link[data-act]`、`.row-cover`、`tr[data-id]`、`tr.playing` 一律不改名（acceptance 依赖 `.tracks tbody tr`、`#view tr[data-id] .link[data-act=play]`） |
| 状态 | `tr:hover` `var(--row-hover)`；`tr.playing` 潮线（§3.7）+ `td:first-child` 左侧 2px 强调条；`tr[aria-selected="true"]` `var(--accent-soft)` |
| 触达 | 行高 `var(--row-h)`（48/56px）；行内 6 个 `.icon-btn` ≥32/44px |
| 无障碍 | 表格用原生 `<table>`；行内按钮 `aria-label` + 收藏按钮 `aria-pressed`（现状 `app.js:431` 已正确，**必须保留**） |
| 高对比 | `thead th` 下边框 `var(--line-strong)`（现状已有，保留） |
| 修正 | `app.js:5396-5399` 的 `$$('.tracks tr')` 全局扫必须改为作用域内查询（审计 §5.3-2） |

### 7.5 chip `.chip`

| 项 | 契约 |
|---|---|
| 结构 | `<span class="chip [on|more]" role="button" tabindex="0" aria-pressed="…">` |
| 状态 | `.on` = `background: var(--accent-wash); color: var(--accent)`（**四档预设下必须 ≥4.5:1**，见 §3.8）；hover `var(--row-hover)`；focus-visible 焦点环 |
| 触达 | 桌面 ≥32px；`pointer: coarse` 下 ≥44px（现状 `style.css:4130` 已有，保留）；720 档 `.settings .chips .chip` 40px → `min-height: var(--hit)` |
| 无障碍 | 由 `a11yToggles()` 补 `tabindex` + `aria-selected`/`aria-pressed`（现状保留）；Enter/Space 等价点击由 `app.js:6204-6211` 兜底（保留） |
| 冻结 | `.chip .cred`、`#view .chip[data-src]`、`#view .chip .cred` 被 acceptance 依赖，不改名 |

### 7.6 设置行 `.settings .row` / `.settings .field`

| 项 | 契约 |
|---|---|
| 结构 | `<div class="row"><div class="k">…</div><div class="v">…</div></div>` / `<label class="field"><span>…</span><input …></label>` |
| 状态 | 行 hover `var(--row-hover)`；`input:focus-visible` 3px 焦点环（现状 `style.css:640-642` 的 `outline:none` + 光环**必须**改成 `outline: 2px solid var(--accent)`，禁止裸 `outline:none`） |
| 触达 | 行高由密度决定（38/48/56px）；控件 ≥32/44px；**六处低于 44px 的触屏高度必须改 `min-height: var(--hit)`**：`style.css:2717`(40) / `3294`(36) / `3760`(30) / `3807`(30) / `3832`(32) |
| 无障碍 | 每个 `input`/`select` 必须有 `<label>` 或 `aria-label`；`.set-toggle` 必须是 `<button role="switch" aria-checked>` |

### 7.7 播放条 `.player`

| 项 | 契约 |
|---|---|
| 结构 | `.player > .p-left(.p-cover,.p-meta(.p-title,.p-sub)) + .p-lyric + .p-center(.p-controls,.p-progress) + .p-right` |
| 几何 | `bottom: var(--player-inset)`；`border-radius: var(--r-lg)`；`box-shadow: var(--shadow-2)`；`z-index: var(--z-player)` |
| 状态 | 三个主控按钮 `aria-label`/`aria-pressed` 随状态更新（§10.3）；`#seek`/`#volume` 必须有 `aria-valuetext`（§10.4） |
| 触达 | 主控 ≥32/44px；`#seek` 高 ≥32px（含 track 视觉高度） |
| 无障碍 | `#pLyric` 必须可聚焦可激活（P2-12）：加 `role="button" tabindex="0"` + Enter/Space → 打开歌词页 |
| 修正 | 现状 `.player` 被定义三次（`style.css:1853` / `2978` / `3060`）必须合并为 `layout.css` 一处 + `responsive.css` 一处 820 覆盖 |

### 7.8 抽屉 `.drawer`（队列）

| 项 | 契约 |
|---|---|
| 结构 | `.drawer#queueDrawer[role=dialog][aria-label=播放队列] > .drawer-head + .drawer-body#queueList` |
| 几何 | `bottom: calc(var(--player-h) + var(--player-inset) + var(--sp-2))`；`z-index: var(--z-drawer)`；关闭态 `visibility: hidden`（保留现状正确写法） |
| 状态 | `.open` 显示；`.q-item.active` 潮线 + `aria-current="true"` |
| 无障碍 | **非模态**（不加 `aria-modal`）；打开时焦点移到 `[data-close]`；关闭时焦点归还 `#queueBtn`；**Esc 关闭**；Tab 循环在 `#queueDrawer` 内（§10.2） |
| 冻结 | `.q-item`、`.q-sum`、`.drawer-foot`、`#queueList` 被 acceptance 依赖 |

### 7.9 弹层 `.modal`（`#dlg` / `#rootsModal`）

| 项 | 契约 |
|---|---|
| 结构 | `.modal > .modal-card > .modal-head(b + .icon-btn) + .modal-body + .modal-foot` |
| 状态 | `.hidden` 切换；打开时 `aria-hidden` 移除 |
| 无障碍 | 两个弹层都必须是 `role="dialog" aria-modal="true" aria-labelledby`；**都必须**用 `TY.trapFocus()`（§10.2）；Esc 关闭；关闭后焦点归还触发者；`#rootInput` 支持 Enter 提交 |
| 冻结 | `#dlg` 五件套 id 与 `#dlgBody` 内部结构被 acceptance 深度依赖（`#dlgBody .crumbs span`、`#dlgBody .dir`、`#dlgBody [data-plid]`、`#dlgPl`、`#dlgPl option`） |

### 7.10 Toast `.toast`

| 项 | 契约 |
|---|---|
| 结构 | `<div class="toast" id="toast" role="status" aria-live="polite">` |
| 几何 | `bottom: calc(var(--player-h) + var(--player-inset) + var(--sp-3))`；`z-index: var(--z-toast)` |
| 状态 | `.show` 淡入（`opacity` + `transform`，240ms） |
| 无障碍 | `role="status" aria-live="polite"` 保留；错误类 toast 必须额外 `role="alert"` |

### 7.11 歌词页 `.lyrics-page`

| 项 | 契约 |
|---|---|
| 结构 | `#lyricsPage.lyrics-page[role=dialog][aria-modal=true] > .ly-bg + .ly-topbar + .ly-stage(.ly-left + .ly-body#lyBody > .ly-lines#lyLines)` |
| 颜色 | **只允许 `var(--ly-*)`**（§3.5），禁止字面色 |
| 状态 | `.open` 显示；`.ly-lines p.on`/`.cur` 高亮用 `var(--ly-accent)`；`.no-lyric` 降级 |
| 无障碍 | 打开时焦点移到 `#lyClose`；Tab 循环在页内；Esc 关闭；关闭后焦点归还 `#lyricBtn`；打开期间 `#app` 其余部分加 `inert` |
| 冻结 | `#lyLines p`、`#lyLines p.on`、`#lyLines p:not(.no-lyric)`、`#lyBg`、`#lyCover img`、`#lyTitle` 被 acceptance 依赖 |

### 7.12 登录卡 `.login-card`

| 项 | 契约 |
|---|---|
| 结构 | `form#loginForm.login-card > .brand.big + label>input#username + label>input#pw + button.btn.primary + p.hint#loginHint` |
| 触达 | `input` 与 `.btn` `min-height: var(--hit)`（现状 36px 保留为 `min-height`）；`pointer: coarse` 下 44px |
| 无障碍 | `input` 有 `<label>` 包裹；`#loginHint` 加 `role="status"`；错误态 `#loginHint` 文案必须同时 `role="alert"` |
| 品牌 | `.brand-dot svg` 的 `stop-color`/`fill` 改为 `var(--brand-a)`/`var(--brand-b)`/`var(--brand-ink)`（acceptance 依赖 `.brand-dot svg` 存在） |

### 7.13 侧栏遮罩 `.scrim`（新增，class 不带 id）

| 项 | 契约 |
|---|---|
| 归属 | **不写进 `index.html`**；由 `js/router.js` 在移动端侧栏抽屉打开时 `document.createElement('div')` 动态创建、关闭时 `remove()` |
| 结构 | `<div class="scrim on" aria-hidden="true"></div>`，追加到 `document.body` |
| 样式 | `position: fixed; inset: 0; z-index: var(--z-scrim); background: var(--scrim); opacity: 0 → 1`（`--dur-2`）；**禁止**用 `box-shadow: 0 0 0 100vmax` 假遮罩（现状 `style.css:2486` 必须删除） |
| 层级 | 介于内容与侧栏之间：`--z-scrim`(40) < `--z-sidebar`(45) < `--z-drawer`(50) |
| 交互 | 点击 `.scrim` 关闭侧栏；Esc 关闭侧栏；`#menuBtn` 的 `aria-expanded` 随开合同步（`aria-controls="nav"`） |
| 与 `--player-inset` 的关系 | `.scrim` 覆盖**整个视口**（`inset: 0`，**不**使用 `--player-inset`）⇒ 侧栏抽屉是模态的，浮条被遮罩覆盖且不可操作；**队列抽屉是另一回事**：它不用 `.scrim`（非模态），靠 `--player-inset` 让位，浮条保持可操作 |
| 无障碍 | `.scrim` 本身 `aria-hidden="true"` 不可聚焦；焦点陷阱由 `TY.trapFocus()` 加在 `.sidebar` 上；抽屉关闭态 `.sidebar` 必须 `visibility: hidden`（P0-4） |

---

## 8. 页面改造点

> 「现状问题」全部来自审计（行号可核）；「验收点」为浏览器/脚本断言。

| # | 页面（路由） | 现状问题 | 目标结构 | 验收点 |
|---|---|---|---|---|
| 1 | 首页 `#/home` | hero 卡 4 张用内联 SVG（`app.js:565-577`），与新图标体系不一致；`.hs-eq` 为 CSS 绘制；rail 翻页按钮用 `‹ ›` 字形 | `.home-head` + `.hero-grid`(4×`.hero-card`) + `.rail-wrap`(`.rail-navs` + `.rail#homeRail[role=list][tabindex=0]`) + `.home-songs` | ①hero 图标改 `TY.icon()`；②rail 翻页按钮 `aria-label` 保留、图标换 `i-chevron-left/right`；③`#homeRail` 的 `role`/`tabindex`/`aria-label` 不变；④`.hs-eq` 仍为 3 个 `<i>` |
| 2 | 收藏 `#/favorites` | 行内收藏按钮已正确（`aria-label` + `aria-pressed`），但 `#favBtn` 不一致（P0-6） | 复用 `trackTable()` | ①行内收藏 `aria-pressed` 保留；②`#favBtn` 同步（§10.3） |
| 3 | 最近播放 `#/history` | 同上；空态 `.empty` 无统一组件（P2-11） | 复用 `trackTable()` + 统一 `emptyState()` | ①空态 DOM 结构与其它页一致；②`.empty` 文案不变 |
| 4 | 专辑列表 `#/albums` | `.card` 封面占位用 `♪`/`☺`（`app.js:498`） | `.page-head` + `.grid` + `.card` | ①占位改 `TY.icon('music'/'artist')`；②`.card` 数量与 `.card img` 仍可被 acceptance 取到 |
| 5 | 专辑详情 `#/album/:id` | `.album-head h1` 需换衬线；`.album-actions` 按钮触达 | `.album-head(.art + .meta) + .album-actions + .tracks-wrap` | ①`.album-head h1` 用 `--font-display`；②`.tracks tbody tr` 数量不变 |
| 6 | 歌手 `#/artists` / `#/artist/:id` | `app.js:818` 硬编码 `#7b8794`（2.77:1，P1-1）；合并规则弹窗走 `dialog()`（正确） | `.grid` + `.artist-card`；`openArtistRules()` | ①`grep '#[0-9a-fA-F]{6}' app.js` 无输出；②该 `<span>` 改 `class="mid"` |
| 7 | 风格 `#/genres` | 空态/错误态不统一 | `.grid` + `.card` + `emptyState()` | ①空态结构统一 |
| 8 | 音乐库 `#/tracks` | 分页 `.pager` 与 `.more-row` 的按钮触达 | `trackTable()` + `.pager` | ①分页按钮 ≥32/44px |
| 9 | 文件夹 `#/folders` | `.dir .ic` 用 `▸`（`app.js:963`）；`style.css:3391` `content:"▸"` | `.crumbs` + `.dirlist` + `.dir(.ic + .nm + .ct)` | ①`.ic` 改 `TY.icon('chevron-right')`；②`style.css:3391` `content:""`；③`.dir` 数量不变（acceptance） |
| 10 | 在线搜歌 `#/online` | 源 chip 用 `.chip`（强调字，四档预设下对比度 P1-2）；`#onlyPlayable`/`#moreSrc` 为 `<span>` 需 `a11yToggles()`；`#onlineStatus` 无 `aria-live` | `.online-bar` + `.tabs/.tab` + `.chips` + `.online-status#onlineStatus` + `#onlineList` | ①`.chip.on` 四档 ≥4.5；②`#onlineStatus` 加 `role="status" aria-live="polite"`；③`#onlineList tr [data-act=odl/oprev/preview]`、`#onlineList .tracks-wrap`、`img.o-cover` 结构不变；④`.errbox` 加 `role="alert"` |
| 11 | 刮削 `#/scrape` | `.dropzone` 焦点态与 hover 相同且 `outline:none`（P1-8）；`#scrList`/`#scrMiss` 触达 | `.scrape-page` + `.dropzone#upZone[role=button][tabindex=0]` + `.scr-q` + `#scrMiss` + `#scrList` | ①`.dropzone:focus-visible` 独立 `outline: 2px solid var(--accent); outline-offset: 2px`；②`.scr-mchip`/`.scr-row`/`[data-scr-id]`/`.scr-f`/`.scr-ok` 结构不变 |
| 12 | 设置 `#/settings` `#/settings/lib` `#/settings/sources` `#/settings/account` | 命中区 6 处低于 44px（P1-3）；`.set-more summary` 用 `▸/▾` `content`；强调色色点由 JS 写 hex | `.set-shell` + `.sec-nav#secNav` + `.settings#setPane` + `.set-card` | ①六处改 `min-height: var(--hit)`；②`style.css:3391/3395` `content:""` + 模板插图标；③`.acc-dot` 颜色来自 CSS `--dot`/`--dot-ink`，JS 无 hex；④`#setAccentDots` 的 `aria-pressed` 同步；⑤`#setInterval`/`#setBitrate`/`#setFormat`/`#setPreferFormat`/`#setPreferSource`/`#setRootInput`/`#setScanState` id 不变 |
| 13 | 歌单详情 `#/playlist/:id` | `.pl-head` 封面占位用 `♬`；`.pl-meta` 内是 `<h1>`（**不是 `h2`**），见 **§12.6.2（t46 裁定 A：`.pl-meta h2` → `.pl-meta h1` 是回归修复）** | `.pl-head(.pl-cover + .pl-meta > h1 + .sub)` + `trackTable()` 输出的 `.tracks-wrap[data-ctxname="playlist"]` | ①占位改 `TY.icon('music')`；②`.pl-cover img`、**`.pl-meta h1`**、`.tracks-wrap[data-ctxname="playlist"]` 结构不变；③**本路由无 `#plTracks`、无 `#plBox`**（`#plTracks` 属在线歌单详情 `#/online/pl/<id>`）；④**`.pl-meta h1` 必须拿到 `--font-display` + `--fs-display` + `font-weight: 600`**（与 `.page-head h1` 一致，t44 落地，见 §3.9 与 §12.6.2） |
| 14 | 搜索结果 `#/search/:q` | 空态不统一 | `trackTable()` + `emptyState()` | ①`#view tr[data-id]` 结构不变 |
| 15 | 队列抽屉（全局） | 无 Esc、无焦点陷阱、无焦点归位（P1-5）；`bottom` 遮住浮条 12px（P0-5） | §7.8 | ①Tab 循环在 `#queueDrawer` 内；②Esc 关闭；③焦点回 `#queueBtn`；④`elementFromPoint` 断言浮条顶边可见 |
| 16 | 歌词页（全局） | 无焦点陷阱、打开不移焦（P0-3）；硬编码深色不跟随强调色与高对比（P1-10）；`#pLyric` 不可聚焦（P2-12） | §7.11 | ①打开后 `document.activeElement.id === 'lyClose'`；②Tab 不逃出；③Esc 关闭后焦点回 `#lyricBtn`；④切预设后歌词高亮变色；⑤开高对比后次要文字 ≥7:1 |
| 17 | 登录 | `.login-card .btn`/`input` 36px；品牌 SVG 硬编码色 | §7.12 | ①`#login:not(.hidden)`、`#loginForm`、`#pw`、`#loginHint` 不变；②品牌色走 `--brand-*` |

**统一空态/错误态组件（P2-11）**：`js/core.js` 导出 `TY.emptyState(text)` 与 `TY.errorState(msg)`：

```js
TY.emptyState = (text) => `<p class="empty">${icon('music')}<span>${esc(text)}</span></p>`;
TY.errorState = (msg) => `<p class="errbox" role="alert">${icon('info')}<span>${esc(msg)}</span></p>`;
```

`.empty` 与 `.errbox` 的 class 名不变（acceptance 依赖 `.errbox`）。

---

## 9. 响应式与动效契约

### 9.1 三档验收宽度

| 档 | 视口 | 规则 |
|---|---|---|
| 桌面 | **1280×800** | 走基础样式（现状 1280 落在 1180–1281 之间未实测，P2-4）。侧栏 236px 常驻、可收起（`.app.side-collapsed`）；`.view` 内容限宽 `--content-max 1080px`；播放条单行三段；`.p-lyric` 显示 |
| 平板 | **768×1024** | 命中 820 档：`--fs-*` 放大、`--hit 44px`、`--row-h 56px`、`--player-h 108px`、侧栏变抽屉（`.sidebar` + `.scrim`）、`.only-mobile` 显示、表格去表头、播放条两行 |
| 手机 | **375×667** | 命中 820 + 480 档。**新增 480 档规则**（P2-3）：`.top-actions{flex-wrap:wrap}`（禁止横向滚动无提示）；`.p-progress` 网格列宽 38px → 34px；`.view` 左右 padding 降到 `var(--sp-2)` |

**必须满足**：375/768/1280 三档下 `document.documentElement.scrollWidth <= clientWidth`（无横向滚动）；无文字被截断到不可读；播放条完整可见。

### 9.2 断点文件归属

所有 `@media (max-width|min-width)` 规则**只允许**出现在 `css/responsive.css`。核对：

```
grep -n '@media' tingyu/web/css/tokens.css tingyu/web/css/base.css tingyu/web/css/layout.css tingyu/web/css/components.css tingyu/web/css/views.css   # 只允许 prefers-* / hover / pointer 类
```

现有断点全部保留（1180 / 1100 / 1000 / 820 / 720 / 640 / 480 / 821 / 1281 / 1600 / 2200），仅新增 480 档的三条规则。

### 9.3 动效契约

| 项 | 规则 |
|---|---|
| 时长 | 只有两档：`--dur-1 120ms`（微交互）、`--dur-2 240ms`（面板/页面级）。禁止出现第三档数字 |
| 缓动 | 只有 `--ease` 一个；禁止 `linear` / `ease-in-out` 等 |
| 可动属性 | **只允许** `opacity` / `transform` / `box-shadow` / `filter`（`background-size` 仅限潮线动画） |
| 禁止 | `transition: all`；`transition` 出现在 `width/height/top/left/margin/padding` 上；`animation` 无限循环（除 `.hs-eq` 均衡器） |
| 核对 | `grep -nE 'transition\s*:\s*all|transition[^;]*(width|height|top|left|margin|padding)' tingyu/web/css/*.css` 必须无输出 |

### 9.4 降级

| 开关 | 降级行为 |
|---|---|
| `@media (prefers-reduced-motion: reduce)` | 所有 `animation`/`transition` 时长 → `0.01ms`；`scroll-behavior: auto`；潮线定格为 `background-size: 100% 100%`（不消失） |
| `html[data-motion="reduced"]`（应用内开关） | 同上 |
| **JS 侧**（P1-7） | `js/core.js` 导出 `TY.smooth()`：<br>`const smooth = () => !(matchMedia('(prefers-reduced-motion: reduce)').matches \|\| document.documentElement.dataset.motion === 'reduced');`<br>`app.js:5659` 与 `5990` 的 `behavior: 'smooth'` 必须改为 `behavior: smooth() ? 'smooth' : 'auto'` |
| `@media (prefers-contrast: more)` | §3.8 高对比表；另保留三条非 token 规则（§3.8 末） |
| `@media (forced-colors: active)` | **本轮不做**（N8）。`css/themes.css` 里预留空块与注释说明，**不得**写 `border: 1px solid ButtonText` 之类半成品规则 |
| `@media (prefers-reduced-transparency: reduce)` | **本轮不做**（N8），同上预留 |

---

## 10. 无障碍契约（关闭审计 P0/P1）

### 10.1 P0-1 全局 Space 快捷键

`js/router.js` 的全局 `keydown` 守卫必须加白名单：

```js
if (e.target.closest('button, a[href], [role="button"], [role="tab"], [role="switch"], summary')) return;
```

**验收**：Tab 聚焦「扫描曲库」按空格 → 触发扫描，`audio.paused` 不翻转；聚焦 `#playBtn` 按空格 → 只触发播放一次（不双触发）。

### 10.2 `TY.trapFocus()` 契约（P0-2 / P0-3 / P1-5）

从 `app.js:88-154` 的 `dialog()` 抽出，签名固定：

```js
TY.trapFocus = (container, { onEsc } = {}) => {
  // 返回 cleanup(): 移除 keydown 监听并把焦点还给 opener
};
```

| 行为 | 要求 |
|---|---|
| 打开 | 记录 `opener = document.activeElement`；焦点移到容器内第一个可聚焦元素 |
| Tab / Shift+Tab | 在容器内循环，首尾相接 |
| Esc | 调用 `onEsc()`（关闭） |
| 关闭 | `cleanup()` 把焦点还给 `opener` |
| 复用点 | `#dlg`（现状已对，改为调用它）、`#rootsModal`（opener `#rootsBtn`）、`#lyricsPage`（opener `#lyricBtn`，首焦 `#lyClose`）、`#queueDrawer`（opener `#queueBtn`，首焦 `[data-close]`）、移动端 `.sidebar`（opener `#menuBtn`） |
| 歌词页额外 | 打开期间给 `#app` 的 `.main` 与 `.player` 加 `inert`，关闭时移除 |

### 10.3 播放器主控 aria 文案表（P0-6）

`js/player.js` 提供 `TY.syncPlayerAria()`，在 `audio` 的 `play`/`pause`、`setNowPlaying()`、模式切换、收藏切换四处调用。

| 元素 | 状态 | `aria-label` | `aria-pressed` | `title` | 图标 |
|---|---|---|---|---|---|
| `#playBtn` / `#lyPlay` | 暂停中 | `播放` | — | `播放` | `i-play` |
| `#playBtn` / `#lyPlay` | 播放中 | `暂停` | — | `暂停` | `i-pause` |
| `#modeBtn` | 列表循环 | `播放模式：列表循环` | — | `播放模式：列表循环` | `i-mode-loop` |
| `#modeBtn` | 单曲循环 | `播放模式：单曲循环` | — | `播放模式：单曲循环` | `i-mode-one` |
| `#modeBtn` | 随机 | `播放模式：随机播放` | — | `播放模式：随机播放` | `i-mode-shuffle` |
| `#favBtn` | 未收藏 | `收藏当前歌曲` | `false` | `收藏` | `i-heart` |
| `#favBtn` | 已收藏 | `取消收藏当前歌曲` | `true` | `取消收藏` | `i-heart-fill` |

**禁止**只改 `textContent`/`innerHTML` 而不改 `aria-label`（现状 `app.js:6068-6069`、`4841/6156/6666`、`5395/5888-5891` 全部违规）。

### 10.4 滑块 `aria-valuetext`（P1-9）

| 元素 | `aria-valuetext` 格式 | 更新点 |
|---|---|---|
| `#seek`、`#lySeek` | `"{cur} / {dur}"`，如 `2:30 / 4:10` | 现状 `app.js:5427-5431`、`5604-5606`、`6131-6132`、`6145-6147`、`5767` |
| `#volume` | `"音量 {n}%"` | 音量变更处 |

### 10.5 焦点环统一规则

| 规则 | 要求 |
|---|---|
| 全局 | `:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px }` |
| 高对比 | `outline-width: 3px; outline-offset: 3px` |
| 禁止 | 裸 `outline: none` 而无等效替代。现状 5 处（`style.css:519`、`642`、`1280`、`1811`、`4157`）必须全部改为 `outline: 2px solid var(--accent)` 或明确写出等效替代并加注释 |
| 核对 | `grep -n 'outline:\s*none' tingyu/web/css/*.css` 的每一行都必须紧跟一行 `outline:` 或 `box-shadow:` 焦点环声明 |

### 10.6 移动端侧栏（P0-4 / P1-6）

| 项 | 要求 |
|---|---|
| 关闭态 | `.sidebar` 必须 `visibility: hidden`（配 `transition: transform var(--dur-2) var(--ease), visibility 0s linear var(--dur-2)`） |
| 打开态 | `.sidebar.open` 恢复 `visibility: visible`；同时 `.main` 与 `.player` 加 `inert` |
| 遮罩 | §7.13 的 `.scrim`（真实元素，点击关闭） |
| Esc | 关闭侧栏 |
| `#menuBtn` | `aria-expanded` 随开合同步；`aria-controls="nav"`；`aria-label` 保持 `打开导航`（冻结） |
| 验收 | 375px 下 Tab 序列从 `#menuBtn` 出发不进入侧栏任何链接 |

### 10.7 语义与播报

| 项 | 要求 |
|---|---|
| `#toast` | `role="status" aria-live="polite"`（保留） |
| `#onlineStatus` | 加 `role="status" aria-live="polite"` |
| `.errbox` | 加 `role="alert"` |
| `#weakPwBar` | `role="alert"`（保留） |
| 视图切换 | `#view` 的 `aria-label` 保持 `内容`；路由切换后不移动焦点（保持现状，避免打断读屏） |

---

## 11. 验收清单（给 QA）

### 11.1 门禁与静态检查（必跑，按序）

```bash
node tingyu/tools/gates/run.mjs                                  # 5/5 必须通过
node tingyu/tools/gates/check_docs_counts.mjs --fix              # 行数变化后必须跑；由 qa 执行
node --check tingyu/web/app.js                                  # 必须 0 退出
for f in tingyu/web/js/*.js; do node --check "$f"; done          # 13 个模块全部 0 退出
```

### 11.2 契约 grep 断言（每条必须成立）

```bash
# token 唯一性
grep -nE '^\s*--[a-z0-9-]+\s*:' tingyu/web/css/*.css | grep -v 'css/tokens.css'        # 无输出
grep -c 'prefers-color-scheme' tingyu/web/css/tokens.css                                 # = 0
grep -nE '^\s*--surface\s*:' tingyu/web/css/tokens.css                                   # 恰 2 处
# 换肤无残留
grep -nE '#(D8E2DF|F0F5F3|C6D3D0|FDFEFD|121C1B|43534F|08645A|4FD2BE|9E3629|FF9E93|BFCDCA|677773|AABCB9|0D1416|172023|060B0C|1F2A2D|E8EFEE|9EACA9|37D6BB|4C8DFF|04120f|7b8794)' \
  tingyu/web/css/*.css tingyu/web/app.js tingyu/web/js/*.js tingyu/web/index.html       # 无输出
# JS 无色值
grep -nE '#[0-9a-fA-F]{3,8}' tingyu/web/app.js tingyu/web/js/*.js                       # 无输出
# 图标
grep -nP '[\x{2190}-\x{2BFF}\x{1F300}-\x{1FAFF}]' tingyu/web/index.html tingyu/web/js/*.js   # 无输出
grep -c '<symbol id="i-' tingyu/web/index.html                                          # = 45
# 模块化
grep -cE '^@import url\("css/(tokens|base|layout|components|views|responsive|themes)\.css"\);$' tingyu/web/style.css   # = 7
grep -c "const MODULES" tingyu/web/app.js                                             # = 0
grep -cE "s\.src = '/js/[a-z-]+\.js' \+ q" tingyu/web/app.js                         # = 13
grep -oE "'/js/[a-z-]+\.js'" tingyu/web/app.js | sort -u | wc -l                     # = 13
grep -c "const routes" tingyu/web/js/core.js                                         # = 0
grep -c "const routes" tingyu/web/js/router.js                                       # = 1
grep -c 'probeMap' tingyu/web/js/router.js                                           # = 0
grep -nE "^const [a-zA-Z]+ = window\.TY\." tingyu/web/js/*.js                         # 无输出
grep -nE 'z-index\s*:\s*[0-9]' tingyu/web/css/*.css                                     # 无输出（必须用 var(--z-*)）
grep -nE 'transition\s*:\s*all' tingyu/web/css/*.css                                    # 无输出
# 冻结
grep -c 'v=__ASSET_V__' tingyu/web/index.html                                           # = 2
grep -ohE "['\"\`]/api/[A-Za-z0-9_/${}.-]*" tingyu/web/app.js tingyu/web/js/*.js | sort -u | wc -l   # 必须 = 75（重构前唯一字面量数，2026-12-11 实测）；总出现次数必须 = 149
# 注意：本行字符类不含 (，会把 /api/cover/${encodeURIComponent(key)}、/api/playlist/${encodeURIComponent(pid)}/tracks、/api/stream/${encodeURIComponent(id)} 截断（共 3 条）；两个正则计数一致（149 / 75）但字面量形态不同 —— 复核只比计数，不做字符串 diff，清单以门禁形态为准
```

### 11.3 浏览器实测矩阵

**视口**：1280×800 / 768×1024 / 375×667。
**主题**：浅 / 深 / 高对比（`prefers-contrast: more`）= 3 档。
**动效**：正常 / `prefers-reduced-motion: reduce`。
**最小组合**：3 视口 × 3 主题 = 9 组截图 + reduced-motion 3 组 = 12 组。

**必测页面（17 条路由）**：

```
#/home  #/favorites  #/history  #/albums  #/album/<id>  #/artists  #/artist/<id>
#/genres  #/tracks  #/folders  #/online  #/online/pl/<id>  #/scrape
#/settings  #/settings/lib  #/settings/sources  #/settings/account
#/playlist/<id>  #/search/<kw>   + 队列抽屉 + 歌词页 + 登录页
```

**每页必测动作**：首屏渲染无 404（Network 面板 0 个 404）；控制台 0 条 error；模块全部加载（`window.TY.mods` 键数 = 13）。

### 11.4 无障碍实测

| # | 检查 | 断言 |
|---|---|---|
| A1 | 键盘焦点遍历 | 从 `#menuBtn` 起连按 Tab，焦点顺序覆盖侧栏 → 顶栏 → 视图 → 播放条，且不进入隐藏元素；每步都有可见焦点环 |
| A2 | Space 快捷键 | 聚焦任意 `<button>` 按空格只触发该按钮（P0-1） |
| A3 | 四个对话框 | `#dlg` / `#rootsModal` / `#lyricsPage` / `#queueDrawer` 各自：Tab 循环不逃出、Esc 关闭、焦点归还 opener |
| A4 | 移动端侧栏 | 375px 关闭态下 Tab 不进入侧栏；点 `.scrim` 关闭；Esc 关闭；`#menuBtn` 的 `aria-expanded` 同步 |
| A5 | 主控播报 | 播放中 `#playBtn` 的 `aria-label === '暂停'`；切模式后 `#modeBtn` 文案更新；收藏后 `#favBtn` `aria-pressed="true"` |
| A6 | 滑块 | `#seek` 的 `aria-valuetext` 形如 `2:30 / 4:10` |
| A7 | 命中区 | 1280 下所有可见 `button/a/input` 最小边 ≥32px；375/768 下 ≥44px（装饰 `<i>`、`.hs-eq` 除外） |
| A8 | 图标对齐 | 三档视口截图，图标基线对齐、线宽一致；`🗑` 已消失 |
| A9 | 对比度抽检 | 抽检 §3.8 表中 12 组浅色预设 + 4 组暗色预设 + 正文/次要/警示 × 4 表面 + `--line-strong`/`--track` × 4 表面，全部达到表中数值 |
| A10 | 浮条几何 | 三档下 `document.elementFromPoint(浮条顶边 1px)` 返回 `.player` 内部元素（队列抽屉、Toast 打开时亦然） |

### 11.5 回归

| # | 检查 |
|---|---|
| R1 | 播放全流程：选曲 → 播放 → 进度拖拽 → 切模式 → 收藏 → 队列增删 → 歌词跟随 |
| R2 | 登录/退出/改密；`ty_token` 行为不变 |
| R3 | 主题/强调色/密度/动效四件套切换后刷新，状态从 localStorage 正确恢复（`ty_theme`/`ty_accent`/`ty_density`/`ty_motion`） |
| R4 | 扫描、刮削、在线搜歌、下载四条长流程各跑一次（`node tools/acceptance/*.mjs` 中相关脚本） |
| R5 | 旧 `ty_accent=orange` 用户升级后仍是琥珀档（键名冻结） |
| R6 | `localStorage` **34** 个键的读写行为不变（§12.3；t20 新增第 34 键 `ty_fontsize`，captain 15:49 裁定接受） |

---

## 12. 冻结事实（改了即验收不通过）

### 12.1 DOM id（71 个，一个都不能改、不能删、不能新增）+ SVG 内部 id 豁免（46 个，不计入 DOM id 契约）

```
login loginForm username pw loginHint app nav newPlaylist sidePlaylists scanState
sideCollapse sideExpand menuBtn searchInput searchBtn rootsBtn scanBtn themeBtn
logoutBtn weakPwBar weakPwClose view player pCover pTitle pSub pLyric prevBtn playBtn
nextBtn modeBtn curTime seek durTime favBtn lyricBtn queueBtn volume audio queueDrawer
queueList lyricsPage lyBg lyClose lyExpand lyCover lyTitle lyArtist lyCur lySeek lyDur
lyFmt lyPrev lyPlay lyNext lyBody lyLines toast rootsModal rootsTitle rootsClose rootsList
rootInput rootAdd dlg dlgTitle dlgClose dlgBody dlgCancel dlgOk lyricsPanel
```

**app.js 零引用但仍冻结的 5 个**（被 CSS / 内联 onclick / aria 使用）：`nav`、`sideCollapse`、`sideExpand`、`player`、`rootsTitle`。改 `sideCollapse`/`sideExpand` 必须同步 `index.html:63,67` 的内联 `onclick` 与 `style.css:3008-3031`。

**动态生成的 id**（模板内，同样冻结）：`homeRoam` `homeRail` `arRows` `arAdd` `arDrop` `arStrip` `chartSave` `chartSaveState` `onlineQ` `onlineLimit` `optLyric` `onlineSearch` `moreSrc` `onlyPlayable` `qfmtNote` `onlineStatus` `chartChips` `chartHead` `onlineList` `onlyNote` `dlClear` `plBack` `plImportState` `plFav` `plImport` `plDlAll` `plTracks` `plMore` `upZone` `upPick` `upPickDir` `upInput` `upDir` `upProg` `upBar` `upTxt` `upList` `scState` `scLast` `scStart` `scForce` `cvState` `cvStart` `cvLimit` `scrQ` `scrAll` `scrNone` `scrCnt` `scrMiss` `scrList` `scrOvr` `scrGo` `scrDry` `scrRes` `lxHostBadge` `lxHostStart` `lxScript` `lxErr` `lxFile` `lxName` `lxImport` `secNav` `setPane` `setOnlineBadge` `setNetProbe` `setOnlineCheck` `setProbeState` `setRoots` `setRootInput` `setRootBrowse` `setRootAdd` `setScan` `setCoverEnrich` `setForceScan` `setScanState` `setCoverState` `setInterval` `setDedupe` `setSaveLib` `setDeleteMode` `setTrashOn` `setTrashDays` `trashMeta` `trashList` `setTrashPurge` `setTrashReload` `setSaveLibMode` `setFilenameRule` `setCoverOff` `setLyricOff` `setSaveEnrich` `setBitrate` `setFormat` `setPreferFormat` `setSaveQuality` `setPreferSource` `setOnlyPlayable` `setAutosave` `lxCard` `setCrossOff` `setCrossReset` `setCrossOrder` `setSrcTimeout` `setSrcLimit` `setPreviewQuality` `setLyricPrefer` `setSaveSources` `setVol` `setMode` `setRate` `setSleep` `setSleepRemain` `setShortClip` `setShortClipOff` `setNotify` `setPageSize` `setLyFontVal` `setLyFont` `setThemeSeg` `setAccentDots` `setDensitySeg` `setMotionSeg` `homeCardList` `homeCardsReset` `netRefresh` `netRecert` `netCertDL` `setAddr` `setTlsAddr` `setAddrSave` `setRestartBox` `setRestart` `setAutoStart` `setAutoHint` `setUser` `setUserSave` `pwOld` `pwNew` `pwNew2` `pwSave` `logoutAll` `userList` `umName` `umPw` `umAdmin` `umAdd` `setDiagCopy` `goDownloads` `clearDownloads` `bkDir` `bkMeta` `bkList` `bkNow` `bkReload` `cacheCover` `cacheTee` `cacheDisk` `cachePrune` `cacheTeeClean` `cacheHint` `shareList` `shareReload` `umNewPw` `dlgPl` `dlgPlNew` `dlgPlName`。

#### 12.1.1 SVG 内部 id 豁免（captain 2026-12-11 15:49 裁定接受）

**SVG 内部 id（`<symbol id>` / `<linearGradient id>` / `<clipPath id>` / `<mask id>` / `<pattern id>` / `<filter id>`）不计入 §12.1 的 DOM id 契约** —— 既不计入「71 个」的计数，也不受「不能新增」约束。

**理由**：SVG 的 `url(#id)` 引用是**文档级**的（`fill="url(#tyBrandG)"`、`href="#i-play"`），id 必须在整份文档内唯一，**这是 SVG 规范的技术前提，不是可选设计**。这类 id：

- 不参与任何 CSS 选择器（CSS 只通过 `href` / `url()` 间接引用，属性选择器 `#tyBrandG` 从未出现在任何样式表里）；
- 不参与任何脚本选择器（`getElementById` / `querySelector('#…')` 零命中）；
- 不参与 `aria-*` / `for` / `aria-labelledby` 关联。

⇒ **它们不是「app.js 强依赖的 DOM id」**，§12.1 冻结契约的立意（防止改 id 导致脚本/样式/测试断裂）对它们不成立。

**已登记的 46 个**（t38 实测 2026-12-11 16:02）：

| 类别 | 数量 | 位置 | 清单 |
|---|---|---|---|
| 图标 sprite `<symbol id="i-*">` | **45** | `tingyu/web/index.html`（t3 内联 SVG sprite） | `i-album` `i-arrow-down` `i-arrow-left` `i-arrow-right` `i-arrow-up` `i-artist` `i-check` `i-chevron-down` `i-chevron-left` `i-chevron-right` `i-close` `i-cloud` `i-collapse` `i-download` `i-expand` `i-folder` `i-genre` `i-heart` `i-heart-fill` `i-history` `i-home` `i-info` `i-library` `i-lyrics` `i-menu` `i-mode-loop` `i-mode-one` `i-mode-shuffle` `i-music` `i-next` `i-pause` `i-play` `i-plus` `i-prev` `i-queue` `i-search` `i-settings` `i-share` `i-sidebar` `i-sparkle` `i-swap` `i-theme-auto` `i-theme-dark` `i-theme-light` `i-trash` |
| 品牌渐变 `<linearGradient id="tyBrandG">` | **1** | `tingyu/web/js/core.js:202`（`BRAND_SVG` 模板常量，全仓唯一命中） | `tyBrandG` |

**核验口径（qa / auditor 用）**：

```powershell
# index.html 实际 id 总数（应为 116 = 71 个 DOM id + 45 个 i-* symbol id）
([regex]::Matches((Get-Content "tingyu\web\index.html" -Raw), 'id="([^"]+)"') |
  ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique).Count

# 排除 i-* 后的 DOM id（应恰好等于 §12.1 的 71 个，且双向无差集）
# tyBrandG 不在 index.html 中，只存在于 core.js:202
Select-String -Path "tingyu\web\js\core.js" -Pattern 'tyBrandG'
```

**⚠️ §12.1 标题的「71 个」与 `index.html` 实测 116 个 id 的差**：t3 落地内联 SVG sprite 时新增了 45 个 `i-*` symbol id，**规范 §12.1 的清单未同步**。按本豁免条款，这 45 个**不是规范遗漏，而是明确豁免**；71 个 DOM id 清单与 `index.html` 实测**双向无差集**（规范 71 个全部存在于 index.html，index.html 排除 `i-*` 后恰好 71 个）。

**acceptance 同步**：qa 的 acceptance 脚本中**不得**出现 `#tyBrandG` 或 `#i-*` 的存在性断言；已有的需移除或改为「SVG 内部 id 豁免，不检查」。

### 12.2 `/api/` 字面量

149 个调用点（去重后 **75 个唯一字面量**，2026-12-11 实测）全部冻结：**不得新增、不得删除、不得改写**。模块化后允许**搬家**（从 `app.js` 移到 `web/js/*.js`），但字符串内容必须逐字不变。拆分形态说明（t11 F5 更正）：真正抓不到的是**前缀动态**（`` `${base}/api/x` ``、`'/api' + '/x'`、`'/' + 'api'`）；后缀插值 `'/api/x/${id}'` 主正则抓得到，但仍属改写，冻结不允许。**基址常量拼接（`const BASE='/api'; fetch(BASE+'/x')`）是当前门禁盲区（t11 F1），t4 不得引入。** 另：`app.js` 必须留在 `tingyu/web/app.js`（t11 F2：挪到 `web/js/app.js` 会让门禁自检静默失效、t5 拿到假绿），确需挪位须先向 captain 报备。

### 12.3 localStorage 键（34 个）

```
ty_accent ty_autosave ty_chart_last ty_del_pref ty_density ty_fontsize ty_home_cards ty_ly_font
ty_mode ty_motion ty_notify ty_online_limit ty_online_opts ty_online_scope
ty_online_state ty_only_playable ty_page_size2 ty_pl_meta ty_pl_src ty_prefer_format
ty_probe ty_queue ty_rate ty_search_cache ty_short_clip ty_short_clip_off ty_sleep
ty_sleep_until ty_src ty_src_more ty_theme ty_token ty_volume ty_weakpw_hide
```

键名、值的 JSON 结构、读写时机全部冻结。**`ty_accent` 的取值集合 `cyan|blue|purple|orange` 冻结**（`orange` 的色值改变，键值不变）。

#### 12.3.1 第 34 键 `ty_fontsize`（captain 2026-12-11 15:49 裁定接受，t20 落地）

t20（js-eng 字号设置项）新增了 **`ty_fontsize`**，使冻结键数由 33 变为 **34**。captain 裁定**接受**该键，本节同步。

| 项 | 值 |
|---|---|
| 键名 | `ty_fontsize` |
| 取值集合 | `small` \| `normal` \| `large`（**冻结**） |
| 写入位置 | `tingyu/web/js/theme.js:89` —— `if (k === v) { try { store.setItem('ty_fontsize', k); } catch (_) { } }` |
| 读取位置（脚本） | `tingyu/web/js/theme.js:77` —— `const v = store.getItem('ty_fontsize');` |
| 读取位置（内联首屏脚本） | `tingyu/web/index.html:21` —— `var fs = localStorage.getItem('ty_fontsize');`（**首屏同步读，避免 FOUC**） |
| 注释位置 | `theme.js:69`（`界面字号三档：small / normal / large，存 ty_fontsize。`）、`index.html:17`、`views-settings.js:2123` |
| 消费方式 | 写 `html[data-fontsize]` 属性，由 `tokens.css:136`（small）/ `:137`（normal）/ `:138`（large）/ `:140`（兜底，`:139` 是注释行、`:141` 是空行）覆盖 **12 个 token**（5 个 `--fs-*` + 7 个 `--lh-*`） |

**⚠️ 计数口径（qa / auditor 必读，v1.5 新增）**：全仓 `ty_[a-z0-9_]+` 字面量共 **36 个**，其中 `TY_LABEL` / `TY_OPTS` **不是存储键**（是 JS 常量名），⇒ 真实键 **34 个**。

**朴素正则会误判为 33**：用 `Select-String -Pattern "(getItem|setItem|removeItem)\('(ty_[a-z0-9_]+)'"` 扫描只能抓到 **33 个**，漏掉 `ty_chart_last` —— 因为它在 `tingyu/web/js/views-online.js:126` 以 **`const CHART_LAST = 'ty_chart_last';`** 的形式定义，再经变量传给 `core.js:12-46` 的 `storageFacade`（`getItem(k)` / `setItem(k, v)` / `removeItem(k)` 转发到 `ls`）。**键数核验必须用字面量全集，不能用调用点正则**：

```powershell
# 正确口径（应得 36 个字面量，剔除 TY_LABEL / TY_OPTS 后为 34 个真实键）
Select-String -Path "tingyu\web\js\*.js","tingyu\web\index.html" -Pattern "ty_[a-z0-9_]+" -AllMatches |
  ForEach-Object { $_.Matches } | ForEach-Object { $_.Value } | Sort-Object -Unique
```

### 12.4 入口引用与版本占位符

| 项 | 冻结值 |
|---|---|
| `index.html` stylesheet | `style.css?v=__ASSET_V__`（**相对路径**） |
| `index.html` script | `/app.js?v=__ASSET_V__`（**绝对路径**，位于 `#app` 闭合之后） |
| `?v=` 值 | 只能是占位符 `__ASSET_V__`（由 `main.go` 的 `serveIndex` 出网前替换），**禁止写死版本号** |
| 其它引用 | `/manifest.json`、`/favicon.svg` 不动 |
| 禁止 | 「顺手统一」相对/绝对路径风格；给模块文件加 `?v=`（§5.6） |

### 12.5 路由 hash（19 个）

```
#/home #/favorites #/history #/albums #/album/<id> #/artists #/artist/<id>
#/genres #/tracks #/folders #/online #/online/pl/<id> #/scrape
#/settings #/settings/lib #/settings/sources #/settings/account
#/playlist/<id> #/search/<kw>
```

`data-route` 属性值与 `href` 一一对应，不改。

### 12.6 被 acceptance 依赖的 class / 属性（改名即红）

```
.card  .stat b  .nav-item  .album-head h1  .tracks tbody tr  .dir  .chip  .errbox
.badge  .block  .brand-dot svg  .crumbs a  .drawer-foot  .login-card  .online-bar input
.pl-cover img  .pl-meta h1  .q-item.active  .q-sum  .root-item  .scr-f  .scr-miss i
.scr-ok  .sidebar  .act .icon-btn  img.o-cover  .pl-head  .tracks-wrap[data-ctxname="playlist"]
[data-act]  [data-dlplay]  [data-plid]  [data-plsrc]  [data-probe]  [data-scr-id]
[data-qi]  [data-rail]  [data-seg]  [data-density-seg]  [data-motion-seg]
[data-accent-key]  [data-lx-oid]  [data-co]  [data-setgroup]  [data-close]  [data-href]
```

#### 12.6.1 `#plBox` 幻影条目 —— **删除，不补 id，改用真实结构**（t38 裁定，captain 交办）

**原条文**：v1.4 及以前的 §12.6 代码块第 4 行含 **`#plBox`**。

**问题**：`#plBox` 在 `tingyu/web/js/*.js`、`tingyu/web/index.html`、`tingyu/web/css/*.css` 中**全部零命中**；`git log --all -S 'plBox' -- tingyu/web` **全历史 0 命中**；规范 §12.1 的 71 个静态 id 清单**不含 `plBox`**。它是一个**从未存在过的幻影条目**（auditor `UI-REFACTOR-VERIFY.md:245-259` 已完整取证）。

**t38 裁定（三条）**：

**（1）§12.6 的 `#plBox` 直接删除，不标注为「废弃」。** 理由：标注废弃会让下一个读者以为「曾存在、现已移除」，而事实是**从未存在**；保留幻影条目会让 acceptance 脚本继续写出失效选择器。

**（2）本地歌单详情不补 `#plBox` 容器 id。** 理由：

- 本地歌单详情的真实结构（`views-library.js:495-510`）是 `<div class="pl-head">`（`:496`，内含 `.pl-cover` / `.pl-meta` / `.grow` / 三个 `data-act` 按钮）**直接**接 `${trackTable(d.tracks || [], 'playlist')}`（`:510`），**中间没有任何包裹容器**。补 `#plBox` 等于**新增一个从未有过的 DOM id**，与 §12.1「不能新增」的立意相反，且需要 t37 / t24 / qa 三方同步。
- `trackTable()` 的输出**已经自带稳定钩子**（`tingyu/web/js/tracks.js:65-67`）：
  ```js
  return `<div class="tracks-wrap" data-ctx="${esc(key)}" data-ctxname="${esc(ctxName || '')}"><table class="tracks">…</table>${pager}</div>`;
  ```
  `tracks.js:63-64` 的注释明确写了 `data-ctxname` 是「给翻页用的显式域名」。⇒ **本地歌单曲目表的正确选择器是 `.tracks-wrap[data-ctxname="playlist"]`**，语义稳定、不依赖路由、不依赖任何新增 id。
  （空列表时 `tracks.js:49` 返回 `'<p class="empty">这里还没有歌曲</p>'`，**无 `.tracks-wrap`** —— acceptance 需区分「空歌单」与「选择器写错」。）

**（3）`#plTracks` 也不补到本地歌单详情。** 理由（**这是必须写清的回归风险**）：`tingyu/web/js/router.js:50` 的整行点击委托是

```js
const row = ev.target.closest('#onlineList tr, #plTracks tr');
```

它承载的是**在线试听**语义。本地歌单的行**没有「整行可点试听」行为**（本地行由 `data-act` 按钮的通用委托处理）。若为本地歌单复用 `#plTracks`，`router.js:50` 的委托会**误命中本地行** ⇒ **行为回归**。`#plTracks` 的真实归属是**在线歌单详情**（`views-online.js:807` `<div id="plTracks"></div>`，`:813` 填 `onlineTable(...)`，`:821` `enrichMeta($('#plTracks'))`；样式 `views.css:432/434/436`）。

**给 t37（gate-eng）/ t24（qa）的选择器重定向表**：

| 原选择器 | 目标 | 正确选择器 |
|---|---|---|
| `#plBox` | 本地歌单详情容器 | `.pl-head`（`views-library.js:496`） |
| `#plBox` 内的曲目表 | 本地歌单曲目表 | `.tracks-wrap[data-ctxname="playlist"]`（`tracks.js:65`） |
| `#plTracks` | **仅**在线歌单详情曲目容器 | `#plTracks`（`views-online.js:807`，**不变**） |

**t37 的硬要求**：7 个 acceptance 脚本（`feature_check.mjs` / `fixes_check.mjs` / `player_control_check.mjs` / `playlist_cover_check.mjs` / `playlist_play_check.mjs` / `ui_check.mjs` / `debug_playlist.mjs`）改选择器后，**目标元素缺失必须显式 FAIL，不得静默返回 0**。无法重定向的保留显式 FAIL 并报 captain。

**同步修正**：本规范 §5 页面改造表「歌单详情 `#/playlist/:id`」行的「验收点」列原写 `#plBox`，与同行的「目标结构」列（`.pl-head(.pl-cover + .pl-meta) + #plTracks`）**自相矛盾**，已一并改为 `.tracks-wrap[data-ctxname="playlist"]`；同行的「目标结构」列原写 `#plTracks` **也是错的**（`#plTracks` 属在线歌单详情），已一并改正。

#### 12.6.2 `.pl-meta h2` → `.pl-meta h1` —— §12.6 的第二个幻影条目（t38 发现，**captain 16:16 裁定 A = 回归修复**，t46 落条文）

**裁定结论（captain 16:16，git 证据复核；t46 designer 独立复核一致）**：选 **(a)** —— `.pl-meta h2` → **`.pl-meta h1`**，同步 4 处引用 + §12.6 代码块。**这是恢复 git HEAD 基线的回归修复，不是新增视觉变化**（t38 提请时的「视觉变化 = 1 处」框架被 captain 的 git 证据推翻）。

**史实（保留）**：`.pl-meta h2` **从未存在**。

| 口径 | 结果 |
|---|---|
| git HEAD `app.js` | **0 命中**（HEAD 的 `.pl-meta` 只有在线歌单详情 `app.js:1453`，且只含 `<div class="sub" id="plImportState">`） |
| git HEAD `index.html` | **0 命中** |
| 工作树 `tingyu/web/js/*.js` | **0 命中** |
| 工作树 `tingyu/web/index.html` | **0 命中** |

⇒ 它**一直是死选择器**，不是「曾经存在后被移除」，因此**不得标注为「废弃」**（与 §12.6.1 的 `#plBox` 同理）。

**真实结构**：

| 路由 | `.pl-meta` 的实际内容 | 源码 |
|---|---|---|
| 本地歌单详情 `#/playlist/<id>` | `<h1>${esc(d.playlist.name)}</h1>` + `<div class="sub">…</div>` | `views-library.js:500-503` |
| 在线歌单详情 `#/online/pl/<id>` | `<div class="sub" id="plImportState"></div>` —— **无任何标题元素** | `views-online.js:801` |

t37 已在 `fixes_check.mjs:67-68` 的注释里独立记录了同一事实。

**为什么是回归修复（git 证据链）**：

1. **基线（git HEAD）**：`app.js:4306` 本地歌单详情是 `<div class="page-head"><h1>${esc(d.playlist.name)}</h1><span class="sub">${(d.tracks || []).length} 首</span>…</div>` + `trackTable(d.tracks || [], 'playlist')`（`:4312`）⇒ 命中白名单第 1 条 `.page-head h1`（`views.css:2714`）⇒ **基线标题是衬线**。
2. **工作树**：`views-library.js:495-510` 改成 `.pl-head > .pl-cover + .pl-meta > <h1>`（封面功能，`:492-493` 注释：「以前这里只有文字标题，看起来就像「图片没同步」」）⇒ `.pl-meta h1` **不在白名单** ⇒ **标题静默丢了衬线 = 回归**。
3. 选 (a) 恢复基线外观；**选 (b) 删死选择器会把这次回归永久固化** —— 本项目判据一直是「与基线一致」而非「与当前状态一致」。

**连带缺陷（CSS 侧，由 t44 落地）**：`tingyu/web/css/views.css:2712-2725` 的「衬线标题白名单（§3.9）」把 `.pl-meta h2` 列为 `--font-display` 的 9 个允许选择器之一：

```css
.page-head h1, .section-title h2, .home-title, .album-head h1,
.pl-meta h2,            /* ← 零匹配：DOM 中不存在 .pl-meta h2（t44 改为 .pl-meta h1） */
.login-card .brand, .hero-card .hero-t, .modal-head b {
  font-family: var(--font-display);
  line-height: var(--lh-tight);
  letter-spacing: var(--ls-display);
}
```

⇒ **本地歌单标题 `<h1>` 拿不到 `--font-display`（衬线）**，白名单 9 条中有 1 条是死选择器。

**⚠️ t44 必须补的另一半（否则不是完整回归修复）**：只换选择器，`.pl-meta h1` 只能拿到白名单块的 `font-family` / `line-height` / `letter-spacing`，**拿不到 `font-size` 与 `font-weight`** —— 全仓无全局 `h1` 字号规则（`base.css:34` 只有 `h1, h2, h3, h4, p { margin: 0; }`），`.pl-meta` 自身只有 `views.css:414` 容器 / `:416` `.pl-meta b` / `:418` `.pl-meta .sub`，**没有任何规则命中 `.pl-meta h1`** ⇒ 落到浏览器默认 `font-size: 2em` / `font-weight: 700`。基线 `.page-head h1`（`views.css:32-37`）是 `font-size: var(--fs-display); font-weight: 600;`。

| 档位 | 浏览器默认 `2em × --fs-body` | 基线 `--fs-display` | 差值 |
|---|---|---|---|
| small | `2 × 13px = 26px` | `26px`（`tokens.css:136`） | **0** |
| normal（默认） | `2 × 15px = 30px` | `28px`（`tokens.css:137` / 兜底 `:140`） | **+2px** |
| large | `2 × 17px = 34px` | `32px`（`tokens.css:138`） | **+2px** |

字重：浏览器默认 `700` vs 基线 `600`。**t44 必须另给 `.pl-meta h1` 补 `font-size: var(--fs-display); font-weight: 600;`**（可直接复用 `.page-head h1` 的 `views.css:32-37` 声明）。详见 §3.9。

**同步范围（t46 已全部落盘）**：

| # | 文件 | 原行号（t38 记录） | 落点 | 处置 |
|---|---|---|---|---|
| 1 | `UI-REFACTOR-SPEC.md` | `:489` | §3.9 衬线白名单 | `.pl-meta h2` → **`.pl-meta h1`** + 「9 个」构成补正 |
| 2 | `UI-REFACTOR-SPEC.md` | `:1442` | §12.6 代码块 | `.pl-meta h2` → **`.pl-meta h1`** |
| 3 | `TYPO-SPEC-2026-12-11.md` | `:697` | §4.1 字体栈表 | `.pl-meta h2` → **`.pl-meta h1`**；并修正过期引用 `UI-REFACTOR-SPEC.md:340-342` → **`:488-491`** |
| 4 | `TYPO-SPEC-2026-12-11.md` | `:746` | §4.2 `--ls-display` 表 | `.pl-meta h2` → **`.pl-meta h1`**；同表 `.ly-title` 行的「现状 `views.css:1099-1102` 未设」为**过期表述**（实测 `views.css:1092` 已设） |
| 5 | `TYPO-SPEC-2026-12-11.md` | `:959` | §6.2 A 类截断白名单 | `.pl-meta h2` → **`.pl-meta h1`**（t38 把它误记为「禁 `--font-display` 清单」，实际是**允许单行截断**的白名单） |

**acceptance**：**`.pl-meta h2` 从本版起不得再出现在任何断言里**（会永远 FAIL）；**`.pl-meta h1` 是真实结构，可断言**。t23 须实测 `.pl-meta h1` 的 `getComputedStyle` 三项（`font-family` 含 `serif` / `font-size` = `--fs-display` / `font-weight` = `600`）与 `.page-head h1` 一致。

**CSS 行号仅作线索（R-5）**：t44 施工后 `views.css:2713/2718` 等行号可能漂移，引用前必须 `grep -n` 重新定位。

### 12.7 被测试依赖的 `aria-label` 文案（可改但必须同步 acceptance）

| 元素 | 冻结文案 |
|---|---|
| `#menuBtn` | `打开导航` |
| `#sideExpand` | `展开导航` |
| `#sideCollapse` | `收起侧栏` |
| `#searchBtn` | `搜索` |
| `#searchInput` | `搜索歌曲、歌手、专辑或歌单` |
| `#themeBtn` | **动态**（三态，格式见 §12.7.1）—— `auto` → `外观：跟随系统，点击切换到下一种` / `light` → `外观：浅色，点击切换到下一种` / `dark` → `外观：深色，点击切换到下一种` |
| `#weakPwClose` | `关闭这条提示` |
| `#prevBtn` / `#lyPrev` | `上一首` |
| `#nextBtn` / `#lyNext` | `下一首` |
| `#lyricBtn` | `歌词` |
| `#queueBtn` | `播放队列` |
| `#seek` / `#lySeek` | `播放进度` |
| `#volume` | `音量` |
| `#lyClose` | `收起播放页` |
| `#lyExpand` | `全屏显示` |
| `#lyricsPage` | `正在播放` |
| `#queueDrawer` | `播放队列` |
| `#rootInput` | `曲库目录路径` |
| `#view` | `内容` |
| `#nav` | `主导航` |
| `#newPlaylist` | `新建歌单` |

**例外**：`#playBtn` / `#lyPlay` / `#modeBtn` / `#favBtn` 的 `aria-label` **必须改**（§10.3），改后同步 acceptance。

#### 12.7.1 `#themeBtn` —— `aria-label` 必须随当前态动态更新（captain 2026-12-11 15:49 裁定接受）

**原条文**：v1.4 及以前的 §12.7 把 `#themeBtn` 的 `aria-label` 冻结为静态文案 **`切换深色或浅色`**。

**问题**：t20 落地后 `#themeBtn` 变成**三态循环**（`auto` → `light` → `dark` → `auto`），静态文案无法表达「当前是什么、点下去会变成什么」；且它与实际实现不符 —— `theme.js:158` 每次 `applyTheme()` 都会重写 `aria-label`。

**裁定后的契约**：`#themeBtn` 的 `aria-label` **必须随当前态动态更新**，格式固定为

```
外观：<当前态中文名>，点击切换到下一种
```

**三态期望文案**（`THEME_MODES = ['auto', 'light', 'dark']`，`theme.js:139`；`THEME_LABEL = { auto: '跟随系统', light: '浅色', dark: '深色' }`，`theme.js:140`）：

| `data-mode` | `aria-label`（**冻结格式**） | `title`（**冻结格式**，与 aria-label 不同） | 图标 `href` | 可见文案 |
|---|---|---|---|---|
| `auto` | `外观：跟随系统，点击切换到下一种` | `外观：跟随系统（点击切换）` | `#i-theme-auto` | `跟随系统` |
| `light` | `外观：浅色，点击切换到下一种` | `外观：浅色（点击切换）` | `#i-theme-light` | `浅色` |
| `dark` | `外观：深色，点击切换到下一种` | `外观：深色（点击切换）` | `#i-theme-dark` | `深色` |

**⚠️ `title` 与 `aria-label` 的格式不同**：title 用**全角括号** `（点击切换）`，aria-label 用**逗号 + 「点击切换到下一种」**。两者都冻结，**不得「顺手统一」**。

**实现位置**（`tingyu/web/js/theme.js:154-160`，`applyTheme(mode)` 内）：

```js
const btn = $('#themeBtn');
btn.innerHTML = (mode === 'dark' ? icon('theme-dark') : mode === 'light' ? icon('theme-light') : icon('theme-auto')) + ' ' + THEME_LABEL[mode];
btn.title = `外观：${THEME_LABEL[mode]}（点击切换）`;
btn.setAttribute('aria-label', `外观：${THEME_LABEL[mode]}，点击切换到下一种`);
btn.dataset.mode = mode;
```

**循环顺序**：`theme.js:189-193` `themeCycle()` 按 `THEME_MODES` 顺序取模循环（`auto → light → dark → auto`）。**qa 必须三态各测一次**，不得只测默认态。

**qa acceptance 改为**：点 `#themeBtn` 逐次读取 `dataset.mode` 与 `aria-label`，**三次点击回到起点**时，`(mode, aria-label)` 序列必须恰好是上表三行且首尾相接。

**✅ 静态 HTML 已对齐 `auto` 态（captain 16:16 裁定 B，t45 已落地，t46 落条文）**：`tingyu/web/index.html:137` 现状

```html
<button class="btn ghost" id="themeBtn" type="button" title="外观：跟随系统（点击切换）" aria-label="外观：跟随系统，点击切换到下一种"><svg class="ico" aria-hidden="true" focusable="false"><use href="#i-theme-auto"></use></svg> 跟随系统</button>
```

逐项核对（与上表 `auto` 行**逐字一致**）：

| 属性 | 静态值 | `theme.js:156-158` 的 `auto` 态输出 | 一致 |
|---|---|---|---|
| `title` | `外观：跟随系统（点击切换）`（**全角括号**） | `` `外观：${THEME_LABEL[mode]}（点击切换）` `` | ✅ |
| `aria-label` | `外观：跟随系统，点击切换到下一种`（**逗号 + 「点击切换到下一种」**） | `` `外观：${THEME_LABEL[mode]}，点击切换到下一种` `` | ✅ |
| 图标 `href` | `#i-theme-auto`（symbol 早已存在，`index.html:64`） | `icon('theme-auto')` | ✅ |
| 可见文案 | ` 跟随系统`（**含前导空格**） | `icon(...) + ' ' + THEME_LABEL[mode]` | ✅ |

**两套格式保持不同、未统一** —— 本节 `:1568` 的 ⚠️ 已被 t45 遵守。

**裁定理由**：原静态值 `title="切换深色 / 浅色"` / `aria-label="切换深色或浅色"` / `#i-theme-dark` / 「深色」是 **git HEAD 的 `index.html:78` 留下的**（HEAD 为 `>◐ 深色`），即**三态改造之前**的产物，从未更新 ⇒ 对 `auto` 默认态是**事实错误**（`theme.js:185` `currentTheme()` 兜底是 **`auto`**），且不符合本节冻结格式。

**两条刻意取舍（⚠️ 不得当异常「修掉」）**：

1. **可见文案前的空格是刻意的必需项，不得删除**。git HEAD 的静态值是 `>◐ 深色`（**字形 + 空格 + 文案**）；t3 把 Unicode 字形换成 `<svg>` sprite 时写成 `</svg>深色`，**丢了空格**；`theme.js:156` 一直是 `icon(...) + ' ' + THEME_LABEL[mode]`。t45 加回空格 = **与 boot 后字节一致（真正零 FOUC）** + **恢复 HEAD 基线的图标-文案间距**。后续任何「清理多余空格」的改动都会重新引入 FOUC 与间距回归。
2. **静态 markup 刻意不带 `data-mode`**。`theme.js:159` boot 时写 `btn.dataset.mode = mode`，但**全仓 CSS 零读取**（`grep -n 'data-mode' tingyu/web/css/*.css` → 0）、**其它 JS 零读取**（`tingyu/web/js/*.js` 中 `data-mode` / `dataset.mode` 仅 `theme.js:159` 一处写入）⇒ **静态缺它不产生首帧差异**；加一个没人读的属性与本轮删掉的 `--hit-min` 死变量同类。**若将来新增 `[data-mode]` 的 CSS 规则，必须同步补静态值**（否则首帧会有一帧无样式）。

**仍为 boot 前过渡值**：静态值**只覆盖 `auto` 默认态**。用户已存 `light` / `dark` 时，首帧仍会短暂显示 `auto` 态的图标与文案，直到 `theme.js:197` `applyTheme(currentTheme())` 执行 —— **属 boot 时序固有，本轮不解决**。

- **acceptance 不得**在 boot 前断言 `#themeBtn` 的 `aria-label`；须在 `applyTheme` 执行后（`window.__tyProbe` 就绪 / `#app` 显示后）断言。

**⚠️ 附带事实**：`tingyu/tools/**/*.mjs` 中**零命中** `themeBtn` / `切换深色或浅色` / `外观：` —— 现行 acceptance **根本没有断言 `#themeBtn` 的 `aria-label`**。本节新增的断言是**新增覆盖**，不是回归修复。

### 12.8 内联事件

`index.html:63` 与 `:67` 的两处内联 `onclick` 保持原样（只用 `document.getElementById`）。**本轮不迁移到 `bindNav()`**（避免与模块化加载顺序耦合）。

---

## 附录 A：现状锚点索引（施工时回读）

| 需要什么 | 去哪读 |
|---|---|
| 现状组件 class 全集 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §1.2、§1.3 |
| 现状 token 全表与行号 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §3.2；`tingyu/web/style.css:36-269` |
| 现状图标逐条行号 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §2.1、§2.2 |
| 现状断点矩阵 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §6.2 |
| 现状命中区实测 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §6.3 |
| 现状浮条遮挡几何 | `docs/tingyu/UI-AUDIT-2026-12-11.md` §6.4 |
| 门禁判据原文 | `tingyu/tools/gates/check_assets.mjs`、`check_api_contract.mjs`、`check_docs_counts.mjs`、`run.mjs` |
| acceptance 选择器 | `tingyu/tools/acceptance/*.mjs`（用 §11.2 的 grep 复核） |
| 设计参考稿 | `docs/tingyu/home.html`（现状快照，非新设计） |
