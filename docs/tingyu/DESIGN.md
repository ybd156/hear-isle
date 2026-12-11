# Design System: 听屿 · 私人曲库（Tingyu）

> **同步时间**：2026-12-11 16:25（qa，t5 验收同步）。本文件的漂移项已按落地实现更新。
> **唯一变量表**：`tingyu/web/css/tokens.css`（364 行 / 13,763 B）。全站只有这一个文件允许出现 `--x:` 赋值（`UI-REFACTOR-SPEC.md` §3.1）。
> **样式入口**：`tingyu/web/style.css`（10 行 / 488 B，**只含 7 条 `@import`**，无任何规则）→ `css/{tokens,base,layout,components,views,responsive,themes}.css`。
> **变量规模**：`check_assets` 实测 **1,553 处 `var(--x)` 引用 / 93 个变量名 / 93 个定义**（不是旧文档写的「204 个变量」）。
> **本文档定位**：「设计意图 → 代码值」的单一对照表。**取值以 `tokens.css` 为准**，本文档若与之冲突，以 `tokens.css` 为准。

## 1. Visual Theme & Atmosphere

- **设计模型**：语义色 + 三层表面（surface / raised / sunken）+ 触达下限 + 系统字体 + 单一强调色。
- **氛围**：安静、可听、低噪。**暖米色底**（重构前是冷灰青，已整体换暖），卡片靠**亮度差**浮起而不是靠边框。
- **唯一签名元素**：正在播放的「潮线」（tideline）——行首 2px 强调条 + 从左向右淡出的浅色水带；切歌时 `240ms` 涨满一次。
  - 实现：`tingyu/web/css/components.css:899-906`，全站**唯一一条**规则，覆盖 `.tracks tbody tr.playing` / `.q-item.active` / `.home-song.playing`：`background-image: linear-gradient(90deg, var(--accent-wash-strong) 0%, var(--accent-wash) 38%, transparent 78%); background-repeat: no-repeat; animation: tideline var(--dur-2) var(--ease) both;`
  - `@keyframes tideline`（`components.css:380-383`）：`background-size` 从 `0% 100%` 到 `100% 100%`。
  - 行首强调条：`components.css:387-392` `.tracks tbody tr.playing td:first-child { box-shadow: inset 2px 0 0 var(--accent); color: var(--accent); }`
- **明暗双轨 + 主题三态**：取值 `auto / light / dark` 存 `localStorage['ty_theme']`，首帧前用 `index.html:9-24` 内联脚本定 `data-theme` + `dark` class + `<meta name="theme-color">`，避免先白后黑。**没有任何 `@media (prefers-color-scheme)` 兜底**（`tokens.css:5` 注释自证）。
- **克制**：没有渐变标题、没有大数字 hero、没有编号装饰，其余一律安静。

## 2. Color Palette & Roles

### 2.1 基础两档（`tokens.css:8-130` 浅 / `:147-…` 深）

| role | light | dark |
| :-- | :-- | :-- |
| surface（页面底） | `#EFE9DF` | `#14110E` |
| surface-raised（卡片/表格/分组） | `#FAF6EF` | `#1E1A16` |
| surface-sunken（侧栏/输入框/表头/标签底） | `#E2DACD` | `#0D0B09` |
| surface-overlay（弹层/抽屉/登录卡） | `#FFFDF8` | `#241F1A` |
| content（正文） | `#1F1A14` | `#F2EDE6` |
| content-secondary（次要/元信息） | `#5E5446` | `#A99E90` |
| accent（唯一强调色，**默认档 = orange**） | `#744A0D` | `#E0A33E` |
| accent-ink（强调底上的字） | `#FFFDF8` | `#14110E` |
| signal（警示/破坏性/错误） | `#A63A28` | `#E8735A` |
| line（**仅装饰**） | `#D6CCBC` | `#3A332B` |
| line-strong（**可交互边界**，≥3:1） | `#7E7364` | `#857A6A` |
| track（进度条未播段） | `#7E7364` | `#756A5B` |

- **兼容别名**：`--ink-3` / `--muted` = `var(--content-secondary)`（`tokens.css:23-24` / `:159-160`）。旧 JS 内联样式仍在用这两个名字，指向既有语义 token、**不新增颜色值**，随本域自动跟随。
- **半透明层**（浅）：`--accent-wash rgba(116,74,13,.06)` / `--accent-wash-strong .12` / `--accent-soft .11` / `--accent-ring .26`；`--signal-wash rgba(166,58,40,.08)`；`--veil rgba(239,233,223,.82)`（顶栏/播放条）；`--veil-raised rgba(250,246,239,.90)`；`--scrim rgba(31,26,20,.42)`；`--row-hover rgba(31,26,20,.05)`；`--row-active rgba(31,26,20,.085)`；`--thumb-halo rgba(255,253,248,.95)`。
- **阴影三层**（浅）：`--shadow-1 0 1px 2px rgba(31,26,20,.08), 0 0 0 .5px rgba(31,26,20,.06)`；`--shadow-2 0 12px 32px rgba(31,26,20,.18), 0 2px 8px rgba(31,26,20,.10)`；`--shadow-3 0 24px 64px rgba(31,26,20,.24)`。
- **品牌标记**：`--brand-a #E8B45C` / `--brand-b #C97A3C` / `--brand-ink #14110E` —— **两档同值、高对比档不覆盖**，仅用于 logo 渐变与图形墨色，**不参与语义色**。
  - 着色方式：`layout.css:41-50` `.brand-dot { background: linear-gradient(150deg, var(--brand-a), var(--brand-b)) }`；`:56` `.brand-dot svg path { stroke: var(--brand-ink) }`；`:57` `.brand-dot svg circle { fill: var(--brand-ink) }`。
  - **⚠️ 实现约束**（`layout.css:54-55` 注释已固化）：SVG presentation attribute（`stroke=` / `fill=` / `stop-color=`）的值按受限 CSS 解析器处理，**不支持 `var()`** —— 写了会被判无效而整条丢弃（`stroke` 退回 `none`、`fill`/`stop-color` 退回 `black`）。因此静态品牌 SVG **不写颜色属性**，改由上面两条 CSS 规则着色；`core.js:202` 的 `BRAND_SVG` 用 `style="stop-color:var(--brand-a)"` 内联样式（style attribute 支持 `var()`）。
- **歌词页**（`tokens.css:61-68`，**两种主题下都是沉浸深色**）：`--ly-bg #14110E` / `--ly-ink #F2EDE6` / `--ly-ink-2 #A99E90` / `--ly-accent #E0A33E`（跟随预设）/ `--ly-signal #E8735A` / `--ly-line #3A332B` / `--ly-track #756A5B`。

### 2.2 强调色四档预设（`tokens.css:253-320`）

| 预设 | light `--accent` | dark `--accent` | `--accent-ink`（light / dark） |
| :-- | :-- | :-- | :-- |
| **orange（默认）** | `#744A0D` | `#E0A33E` | `#FFFDF8` / `#14110E` |
| cyan | `#075A51` | `#4FD2BE` | `#FFFDF8` / `#14110E` |
| blue | `#09528E` | `#63B3ED` | `#FFFDF8` / `#14110E` |
| purple | `#5A3FA0` | `#B39DFF` | `#FFFDF8` / `#14110E` |

- **JS 侧零色值**：`app.js` + `web/js/*.js` 里十六进制色值 **0 处**，旧 `ACCENT_PRESETS` 双写已删除；色点改由 `.acc-dot[data-accent-key="x"]` 的 `--dot` / `--dot-ink` 提供（`tokens.css:328-340`，浅 4 条 + 暗 4 条 = **8 条**）。
- **浅色四档对比度**（qa 实测，WCAG 2.1，门槛 4.5:1）—— **12/12 全通过，最低 5.55:1**：

| 预设 | on surface `#EFE9DF` | on sunken `#E2DACD` | on accent-wash（叠 surface） |
| :-- | --: | --: | --: |
| orange `#744A0D` | 6.38 | **5.55** | 5.85 |
| cyan `#075A51` | 6.71 | 5.85 | 6.13 |
| blue `#09528E` | 6.67 | 5.80 | 6.09 |
| purple `#5A3FA0` | 6.55 | 5.71 | 6.00 |

- **深色四档回归**（门槛：不得低于重构前 6.43）—— **全通过**：orange 8.49 / 8.87 / 7.27；cyan 10.12 / 10.57 / 8.56；blue 8.24 / 8.61 / 7.11；purple 8.23 / 8.59 / 7.07。

### 2.3 高对比档（`@media (prefers-contrast: more)`，`tokens.css:358-423`）

| role | hcLight | hcDark |
| :-- | :-- | :-- |
| surface | `#FFFDF8` | `#0A0806` |
| surface-raised | `#FFFFFF` | `#14110E` |
| surface-sunken | `#F2ECE2` | `#000000` |
| surface-overlay | `#FFFFFF` | `#1E1A16` |
| content | `#000000` | `#FFFFFF` |
| content-secondary | `#3A3229` | `#E6DED2` |
| accent | `#6B430A` | `#FFC860` |
| accent-ink | `#FFFFFF` | `#0A0806` |
| signal | `#8A2A1A` | `#FF9A85` |
| **line** | **`#A89C8A`** | **`#5E554A`** |
| line-strong | `#5E5446` | `#8A7E6E` |
| track | `#5E5446` | `#8A7E6E` |
| veil / veil-raised | `#FFFDF8` / `#FFFFFF` | `#0A0806` / `#1E1A16` |
| scrim | `rgba(0,0,0,.62)` | `rgba(0,0,0,.72)` |
| ly-bg / ly-ink / ly-ink-2 | `#000000` / `#FFFFFF` / `#E6DED2` | 同 hcLight |
| ly-accent / ly-signal | `#FFC860` / `#FF9A85` | 同 hcLight |
| ly-line / ly-track | `#5E5446` / `#8A7E6E` | `#8A7E6E` / `#8A7E6E` |

- **wash / ring α**：hcLight `.06` / `.12` / `.11` / `.30`；hcDark `.10` / `.14` / `.12` / `.34`。
- **`--line` 在 hc 两档已加强**（t40）：对四表面最坏 **hcLight 2.2950 / hcDark 2.3665**（≥2:1），且与 `--line-strong` 取值不同 —— 装饰线弱于可交互边界的层次成立。**hcDark 取更深是有意的**（深色主题里「更弱」= 更接近背景），按「装饰线弱于可交互边界」判定，不按字面「浅于」。
- **触发方式**：**只能**用 `@media (prefers-contrast: more)`。`.hc` class 与 `data-contrast="more"` 属性**都无效**（`tokens.css` 全仓无此规则）。
- **非 token 规则**（`themes.css:44-51`）：`.topbar, .player, .ly-foot { backdrop-filter: none }`；`:focus-visible { outline-width: 3px; outline-offset: 3px }`；`.tracks thead th { border-bottom-color: var(--line-strong) }`。

### 2.4 对比度硬约束（qa CDP 实测，WCAG 2.1）

**正文（门槛 ≥4.5:1）—— 四档 × 三宽度全部 0 违规**：

| 档 | content / surface | / raised | / sunken | secondary / surface | / sunken | / raised | 该档最差 |
| :-- | --: | --: | --: | --: | --: | --: | --: |
| light | 14.30 | 16.03 | 12.45 | 6.14 | **5.35** | 6.88 | 4.76（`#A63A28` on `#E9DBD0`，弱口令提示） |
| dark | 16.15 | 14.85 | 16.87 | 7.15 | 7.47 | 6.57 | 5.57（`#E8735A` on `#291B16`） |
| hcLight | 20.66 | 21.00 | 17.87 | 12.38 | 10.71 | 12.59 | 7.19（`#8A2A1A` on `#F3E8E2`） |
| hcDark | 19.99 | 18.81 | 21.00 | 14.99 | 15.74 | 14.10 | 8.20（`#FF9A85` on `#271A15`） |

**非文本（门槛 ≥3:1）**：

| 档 | accent / surface | accent / sunken | signal / surface | line-strong / surface | track / surface | **line / surface** |
| :-- | --: | --: | --: | --: | --: | --: |
| light | 6.38 | 5.55 | 5.34 | 3.84 | 3.84 | **1.32** |
| dark | 8.49 | 8.87 | 6.30 | 4.47 | **3.56** | **1.51** |
| hcLight | 8.49 | 7.35 | 8.51 | 7.29 | 7.29 | **2.65**（t40 后） |
| hcDark | 13.03 | 13.68 | 9.72 | 5.04 | 5.04 | **2.74**（t40 后） |

- **`--line` 全档 < 3:1 是设计意图**：`UI-REFACTOR-SPEC.md:136` 定义 `--line` = 「纯装饰分隔线（不要求 3:1）」、`:137` `--line-strong` = 「可交互边界（≥3:1）」。全仓 74 处 `var(--line)` 引用（views 53 / components 13 / layout 4 / responsive 4），**交互控件边界一律用 `--line-strong`**。
- **品牌标记**：brand-ink / brand-a **9.96**、brand-ink / brand-b **5.67** ✅（四档相同）。brand-a / brand-b 对 surface：深色 9.96 / 5.67 ✅、深色 HC 10.58 / 6.03 ✅、**浅色 1.56 / 2.75**、**浅色 HC 1.86 / 3.26** —— 属 logotype 豁免范围（WCAG 1.4.3 / 1.4.11 对 logo 无对比度要求）。

## 3. Typography Rules

- **字体栈（系统字体，离线可用）**：
  - `--font-ui: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable Text", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei UI", "Microsoft YaHei", "Source Han Sans SC", "Noto Sans CJK SC", sans-serif`
  - `--font-display`（**标题衬线**，本轮新增）：`ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC", "STSong", "SimSun", "NSimSun", "Cambria", Georgia, "Times New Roman", serif`
  - `--font-num: ui-monospace, "SF Mono", "Cascadia Mono", "Roboto Mono", Menlo, Consolas, "PingFang SC", "Microsoft YaHei UI", monospace`；`font-variant-numeric: tabular-nums` 施于时间列、`.q-item .d`、`.kv b`、`.row .k`、`.tracks .idx`、`.pager span`。
- **字号三档**（`html[data-fontsize]`，`tokens.css:136-140`；**兜底 `html:not([data-fontsize])` = normal**，必须排在三档块之后）：

| 档 | `--fs-display` | `--fs-title` | `--fs-body` | `--fs-label` | `--fs-caption` | `--lh-body` | `--lh-tight` | `--lh-caption` | `--lh-snug` | `--lh-loose` | `--lh-display` | `--lh-prose` |
| :-- | --: | --: | --: | --: | --: | --: | --: | --: | --: | --: | --: | --: |
| small（兼容旧版） | 26px | 17px | 13px | 12px | 11px | 1.6 | 1.32 | 1.45 | 1.35 | 1.4 | 1.25 | 1.5 |
| **normal（默认）** | 28px | 18px | 15px | 13px | 12px | 1.6 | 1.35 | 1.5 | 1.45 | 1.6 | 1.3 | 1.6 |
| large | 32px | 21px | 17px | 15px | 13px | 1.65 | 1.35 | 1.5 | 1.5 | 1.65 | 1.3 | 1.65 |

- **字距**：`--ls-display -0.012em` / `--ls-label 0.01em` / `--ls-caption 0.02em`（三档不变，留在 `:root`）。
- **窄屏覆盖**：`responsive.css` 在 ≤820px 把 `--fs-body` 提到 **17px**（触屏可读性）。
- **标题衬线白名单**（`views.css` 起，含 `.page-head h1` / `.pl-meta h1` 等 8 条）—— `.pl-meta h1` 由 t44 恢复（本地歌单详情标题回归衬线）。

## 4. Component Stylings

- **`.btn`**：高 `--hit`、圆角 `--r-sm`、`background: var(--surface-sunken)`；`hover` → `--row-active`，`active` → `--row-hover`，`disabled` → `opacity .4`。
  - `.btn.ghost`：透明底 + `--line` 边框（**有文本标签，按 WCAG 1.4.11「组件可由文本标识」豁免**），hover 时边框升到 `--line-strong`。
  - `.btn.primary`：`--accent` 底 + `--accent-ink` 字，hover `filter: brightness(1.06)`、active `brightness(.96)`（不换色）。
  - `.btn.small`：26px / `--r-xs` / `--fs-caption`。
- **`.card`**：`--surface-raised` + `--r-lg`（**16px**）+ `--shadow-1`；封面 `img` 撑满、`object-fit: cover`；hover 时封面升到 `--shadow-2`，`.play-fab` 由 `opacity:0 / translateY(6px)` 变为 `1 / 0`（`:hover` 与 `:focus-within` 同权）。
- **`.tracks` 表格**：序号列用 tabular 数字；操作列按钮间距压到 2px，避免列宽抖动。≤1100px 横向滚动、≤820px 隐藏表头（`responsive.css:102` `.tracks thead { display: none }`，**设计行为**）。
- **`.chip`**：pill 形、`--line` 边框，hover 边框 `--line-strong` 且文字转 `--content`；`.chip.on` 用 `--accent-soft` 底 + 强调字；`.chip.more` 虚线边框 + 次要字。
- **`.rail-nav`**（横向轨道方向按钮，图标按钮**无文本**）：border **必须 `--line-strong`**（t40 修复；四档 border vs 父 bg 3.84 / 4.47 / 7.29 / 5.04，全部 ≥3:1）。
- **`.hero-card`**：239×132 大卡片 + 大段文本标签 ⇒ 边界用 `--line`（captain 16:01 裁定合规，WCAG 1.4.11「组件可由文本标识」豁免）。
- **`.settings .row`**：键值两列，`--line` 分隔，`:last-child` 去掉下边线。
- **设置页五组 radiogroup**（t30 统一为 `role="radio"` + `aria-checked` + APG 键盘契约）：`#setThemeSeg`（3）/ `#setAccentDots`（4）/ `#setDensitySeg`（3）/ `#setMotionSeg`（2）/ `#setFontSizeSeg`（3）。
- **空态 / 错误态**：`.ty-state*` 全套（`views.css:2766-2819`，含 `.ty-state-error` 的 `role="alert"`）。
- **图标**：45 个 `<symbol id="i-*">` sprite（`index.html:30-76`），全部 `fill="none" stroke="currentColor"` 或 `fill="currentColor" stroke="none"`，**无硬编码色值**；`icon()` / `iconInline()` 产出 `<svg class="ico" aria-hidden="true" focusable="false"><use href="#i-${name}"></use></svg>`（`core.js:363-367`）。
- **固定播放条（浮条化）**：`--player-h 84px` / `--player-inset var(--sp-3)`；播放条是**浮条**（`z-index: var(--z-player) = 30`），主内容 `padding-bottom` 保证不被遮挡。**⚠️ 抽屉底边按贴底算（`.drawer { bottom: var(--player-h) }`）会与浮条重叠 8–12px**，已派 t22 处理。

## 5. Layout Principles

- **三区骨架**：`--sidebar-w 236px` / `--topbar-h 56px` / 播放条 `--player-h 84px`。
- **内容宽**：`--content-max 1080px` 居中；主区水平内边距 `--sp-7`。
- **间距阶梯**：`--sp-1..8 = 4 / 8 / 12 / 16 / 20 / 24 / 32 / 40`，**只允许用阶梯值**。
- **圆角阶梯**：`--r-xs 4` / `--r-sm 6` / `--r-md 8` / **`--r-lg 16`** / `--r-pill 999`。
- **触达**：`--hit 32px`（桌面）/ **44px**（触屏，≤820px）。`--hit-min` 已作废（不再作为下限）。
- **行高 / 密度三档**：`--row-h` 默认 **48px**；`html[data-density="compact"]` **38px** / `html[data-density="cozy"]` **58px**（`tokens.css:143-144`）。窄屏默认 **56px**。
- **图标尺寸档**：`--ico-sm 16px` / `--ico-md 20px` / `--ico-lg 24px`。
- **层级阶梯**（所有 `z-index` 必须用这些变量）：`--z-sticky 20` / `--z-player 30` / `--z-scrim 40` / `--z-sidebar 45` / `--z-drawer 50` / `--z-lyrics 60` / `--z-modal 70` / `--z-toast 80`。

## 6. Motion & Interaction

- **两档时长**：`--dur-1 120ms`（状态反馈）、`--dur-2 240ms`（进入 / 潮线）。
- **单一缓动**：`--ease cubic-bezier(0.32, 0.72, 0, 1)`，出场不回弹。
- **只动** `opacity / transform / box-shadow / filter`，不动 layout 属性。
- **降级分支（两层）**：
  1. **系统层** `@media (prefers-reduced-motion: reduce)`（`themes.css:13-24`）：`animation-duration` / `transition-duration` 压到 `0.01ms !important`、`animation-iteration-count: 1`、`scroll-behavior: auto`，并把 `.tracks tbody tr.playing, .q-item.active` 的 `background-size` 定格 `100% 100%`。
  2. **应用内动效开关** `html[data-motion="reduced"]`（`themes.css:28-39`，作用域限定 `body` 后代）：同规则。开关值存 `localStorage['ty_motion']`，`normal` 时**不写**该属性（`theme.js:101-102`）。
  - **JS 层**：`core.js:375` `motionOK()` / `:381` `scrollBehavior()` / `:382` `smooth(el)`；全仓 `behavior: 'smooth'` 硬编码 **0 处**。
- **高对比**：`@media (prefers-contrast: more)`（`themes.css:44-51`）关掉 `.topbar/.player/.ly-foot` 的 `backdrop-filter`、`:focus-visible` 改 `outline-width: 3px; outline-offset: 3px`、`.tracks thead th` 描边改 `--line-strong`。
- **预留未做**：`forced-colors` / `prefers-reduced-transparency`（`themes.css:56-62`）是**空块**，注释写明「本轮不做，N8」。
- **焦点环**：默认 `outline: 2px var(--accent)` + `outline-offset: 2px`（qa 实测 43 站 Tab 遍历**全部可见**）。

## 7. Anti-Patterns (Banned)

- 纯 `#000` / `#FFF` 作底或正文（**例外**：高对比档 `--content #000000` / `#FFFFFF` 与 `--surface-raised #FFFFFF` 是规范冻结值）。
- 多强调色并存、渐变文字、彩虹徽章。
- 阴影超过三层、或高饱和发光。
- 用边框承担层级（层级必须靠亮度差）。
- 大数字 hero、编号装饰、居中英雄段落。
- 绕过 `--sp-*` / `--r-*` / `--fs-*` 阶梯写任意 px。
- **用 `--line` 承载交互边界**（对比不足，必须 `--line-strong`）—— 无文本标签的图标按钮尤其。
- 中文正文行高 < 1.5，或正文小于 `--fs-body`。
- **在 SVG presentation attribute 里写 `var()`**（`stroke=` / `fill=` / `stop-color=` 不支持，会被判无效而整条丢弃）—— 一律改用 `style="..."` 或 CSS 规则。
- **用 `.hc` class 或 `data-contrast` 属性触发高对比**（实现是 `@media (prefers-contrast: more)`，两者均无效）。
- **emoji / Unicode 图标字形**：结构图标一律用 sprite `<symbol>`；`tingyu/web` 下渲染出来的图标字形 = **0 处**。
