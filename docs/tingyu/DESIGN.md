# Design System: 听屿 · 私人曲库（Tingyu）

> 来源：`D:\Documents\飞牛音乐\tingyu\web\style.css`（120,746 B，204 个变量）实读对照。
> 本文件按 taste-design 的 7 节结构产出，用作「设计意图 → 代码值」的单一对照表。

## 1. Visual Theme & Atmosphere

- **设计模型**：Apple HIG 语义色 + 三层表面（surface / raised / sunken）+ 44pt 触达 + 系统字体 + 单一强调色。
- **氛围**：安静、可听、低噪。冷灰青底色（chroma≈3，极低饱和），卡片靠**亮度差**浮起而不是靠边框。
- **唯一签名元素**：正在播放的「潮线」（tideline）——行首 2px 强调条 + 从左向右淡出的浅色水带；切歌时 `240ms` 涨满一次（`@keyframes tideline`，`animation: tideline var(--dur-2) var(--ease) both`）。
- **明暗双轨**：同一结构两套色值。取值 `auto / dark / light` 存 localStorage，首帧前用内联脚本定 `theme-color`，避免先白后黑。
- **克制**：没有渐变标题、没有大数字 hero、没有编号装饰，其余一律安静。

## 2. Color Palette & Roles

| role | light | dark |
| :-- | :-- | :-- |
| surface（页面底） | `#D8E2DF` L\*=89.1 | `#0D1416` L\*=5.8 |
| surface-raised（卡片/表格/分组） | `#F0F5F3` L\*=96.1 | `#172023` L\*=11.5 |
| surface-sunken（侧栏/输入框/表头/标签底） | `#C6D3D0` L\*=83.5 | `#060B0C` L\*=2.8 |
| surface-overlay（弹层/抽屉/登录卡） | `#FDFEFD` L\*=99.6 | `#1F2A2D` L\*=16.2 |
| content（正文） | `#121C1B` | `#E8EFEE` |
| content-secondary（次要/元信息） | `#43534F` | `#9EACA9` |
| accent（唯一强调色） | `#08645A` | `#4FD2BE` |
| accent-ink（强调底上的字） | `#FFFFFF` | `#04120F` |
| signal（警示/破坏性/错误） | `#9E3629` | `#FF9E93` |
| line（仅装饰） | `#BFCDCA`（1.24:1） | — |
| line-strong（可交互边界，≥3:1） | `#677773`（3.55 / 3.05） | `#6A7A76`（4.13） |
| track（进度条未播段） | `#AABCB9` | — |

- **强调色家族**：`--accent-wash` `rgba(8,100,90,.06)`、`--accent-wash-strong` `.12`、`--accent-soft` `.11`（整块命中的控件，如单选卡片）、`--accent-ring` `.26`；`--signal-wash` `rgba(158,54,41,.08)`。
- **半透明层**：`--veil` `rgba(216,226,223,.82)`（顶栏/播放条）、`--veil-raised` `rgba(250,253,252,.90)`、`--scrim` `rgba(9,16,15,.42)`、`--row-hover` `rgba(18,28,27,.05)`、`--row-active` `rgba(18,28,27,.085)`、`--thumb-halo` `rgba(253,254,253,.95)`。
- **品牌标记**：`--brand-a #37D6BB` / `--brand-b #4C8DFF` —— 仅用于 logo 渐变，**不参与语义色**。
- **歌词页**：固定深底 `#070C0D`（不随主题），正文 `#F2F6F6`、次要 62% 白、强调 `#5BE3CE`。
- **对比度硬约束（实测值，WCAG 2.1）**：正文 /surface 13.14、/raised 15.78、/sunken 11.29；次要最低 5.26；强调最低 4.57；白字 / 强调底 7.05；`#9E3629` /surface 5.26。`--line` 与 `--track` 是对页面底的 1.24 / 1.50 —— **纯装饰，不承载信息**。
- **阴影两层**：`--shadow-1 0 1px 2px rgba(12,24,22,.07), 0 0 0 .5px rgba(12,24,22,.05)`、`--shadow-2 0 12px 32px rgba(12,24,22,.16), 0 2px 8px rgba(12,24,22,.09)`、`--shadow-3 0 24px 64px rgba(12,24,22,.22)`。

## 3. Typography Rules

- **字体栈（系统字体，离线可用）**：`--font-ui: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable Text", "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei UI", "Microsoft YaHei", "Source Han Sans SC", "Noto Sans CJK SC", sans-serif`。
- **数字表**：`--font-num: ui-monospace, "SF Mono", "Cascadia Mono", "Roboto Mono", Menlo, Consolas, ...`；`font-variant-numeric: tabular-nums` 施于 `.q-item .d`、`.kv b`、`.row .k`、`.tracks .idx`、`.pager span`。
- **阶梯（桌面 / 紧凑）**：`--fs-display 26px / 24px`（页面主标题）、`--fs-title 17px / 16px`（区块标题）、`--fs-body 13px / 17px`（正文）、`--fs-label 12px / 15px`（按钮·导航·控件）、`--fs-caption 11px / 12px`（元信息，最小档，仅非关键信息）。
- **行高**：`--lh-body 1.6`（中文正文）、`--lh-tight 1.32`、`--lh-caption 1.45`。
- **字距**：`--ls-display -0.012em`、`--ls-label 0.01em`、`--ls-caption 0.02em`。

## 4. Component Stylings

- **`.btn`**：高 `--hit`、圆角 `--r-sm`、`background: var(--surface-sunken)`；`hover` → `--row-active`，`active` → `--row-hover`，`disabled` → `opacity .4`。
  - `.btn.ghost`：透明底 + `--line` 边框，hover 时边框升到 `--line-strong`。
  - `.btn.primary`：`--accent` 底 + `--accent-ink` 字，hover `filter: brightness(1.06)`、active `brightness(.96)`（不换色）。
  - `.btn.small`：26px / `--r-xs` / `--fs-caption`。
- **`.card`**：`--surface-raised` + `--r-lg` + `--shadow-1`；封面 `img` 撑满、`object-fit: cover`；hover 时封面升到 `--shadow-2`，`.play-fab` 由 `opacity:0 / translateY(6px)` 变为 `1 / 0`（`:hover` 与 `:focus-within` 同权）。
- **`.tracks` 表格**：序号列用 tabular 数字；操作列按钮间距压到 2px，避免列宽抖动。
- **`.chip`**：pill 形、`--line` 边框，hover 边框 `--line-strong` 且文字转 `--content`；`.chip.on` 用 `--accent-soft` 底 + 强调字；`.chip.more` 虚线边框 + 次要字。
- **`.settings .row`**：键值两列，`--line` 分隔，`:last-child` 去掉下边线。
- **固定播放条**：`--player-h 84px`（紧凑 108px）；主内容 `padding: var(--sp-6) var(--sp-7) calc(var(--player-h) + var(--sp-8))`，保证不被遮挡。

## 5. Layout Principles

- **三区骨架**：`--sidebar-w 236px` / `--topbar-h 56px` / 固定 `--player-h 84px`。
- **内容宽**：`--content-max 1080px` 居中；主区水平内边距 `--sp-7`。
- **间距阶梯**：`--sp-1..8 = 4 / 8 / 12 / 16 / 20 / 24 / 32 / 40`，**只允许用阶梯值**。
- **圆角阶梯**：`--r-xs 4` / `--r-sm 6` / `--r-md 8` / `--r-lg 12` / `--r-pill 999`。
- **触达**：`--hit 32px`（桌面）/ `44px`（触屏，所有可点区域 ≥ 44）。

## 6. Motion & Interaction

- **两档时长**：`--dur-1 120ms`（状态反馈）、`--dur-2 240ms`（进入 / 潮线）。
- **单一缓动**：`--ease cubic-bezier(0.32, 0.72, 0, 1)`，出场不回弹。
- **只动** `opacity / transform / box-shadow / filter`，不动 layout 属性。
- **降级分支**：`prefers-reduced-motion` 下动画转瞬时；`prefers-contrast` 下提高 `--line` / `--line-strong`。

## 7. Anti-Patterns (Banned)

- 纯 `#000` / `#FFF` 作底或正文。
- 多强调色并存、渐变文字、彩虹徽章。
- 阴影超过两层、或高饱和发光。
- 用边框承担层级（层级必须靠亮度差）。
- 大数字 hero、编号装饰、居中英雄段落。
- 绕过 `--sp-*` / `--r-*` / `--fs-*` 阶梯写任意 px。
- 用 `--line` 承载交互边界（对比不足，必须 `--line-strong`）。
- 中文正文行高 < 1.5，或正文小于 `--fs-body`。
