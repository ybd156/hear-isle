# 选择器交叉审计 · CSS 选择器 vs JS/HTML 实际 markup

- 审计对象：`tingyu/web`（7 个 CSS + `style.css` + `index.html` + 13 个 `js/*.js` + `app.js`）
- 交付物：本文件。**全程对 `tingyu/` 零写入**（只读）。
- 任务：t60（deps t58）。合同要求三类清单分开 + 覆盖口径七类 + 排除项五类 + 处置分级 + 可复算命令。
- 审计时间：2026-12-11 19:22–19:30
- 结论：**发现 2 个真实功能缺陷**（其中 1 个是安全提示完全失效）、**2 处注释说谎**、**16 个死 class / 32 条整条死规则 / 5 条部分死规则 / 2 条复合选择器死规则**、**14 个 markup 有 class 但 CSS 零命中**。

---

## §0 范围 · 方法 · 证据边界

### §0.1 绑定字节（审计基线，19:27:53 取样）

| 文件 | 字节 | mtime | sha256 |
|---|---|---|---|
| `tingyu/web/style.css` | 488 | 13:11:38 | `40ACD79FB2EDA4ACE671D77A9414F699EAAB50F83D5AAF9FE8AE82FF7FDBF8F5` |
| `tingyu/web/css/base.css` | 4,246 | 15:21:46 | `04C26DA6D4A35E915F02D5E6CBBBC41DE32AE89908331BA196B80FE2FFCD3101` |
| `tingyu/web/css/components.css` | 25,745 | **19:19:42** | `E1D82A7F40B52F22058020A645F612549E723B3F3A37EB19E93A5F5D937E04AE` |
| `tingyu/web/css/layout.css` | 12,808 | **19:18:51** | `D5C18ECD9D0E8A01CC431BD5DDA8E41A1E9767F49C5C4CDEFCB27B094EC59BBE` |
| `tingyu/web/css/responsive.css` | 18,040 | 16:36:14 | `E65DF7991C33E5F9BF3EDA2C9A15BA53C60A16628D822282E8DFBCCC29FC3DFF` |
| `tingyu/web/css/themes.css` | 3,115 | 13:07:42 | `433F00869180743F8B7F466D84F0236FDD527AD42287F72C1F37667048FA7E13` |
| `tingyu/web/css/tokens.css` | 13,763 | 15:59:32 | `66BAD5D7D9A476A236CE4349C049F522AEB0F062D250FDF31F25CF7A894B922D` |
| `tingyu/web/css/views.css` | 73,535 | 18:31:18 | `7F73BBDBEA3AF77EDC6EA668EE13D60CC67927A36EC3ACA99ACF413005C394AD` |
| `tingyu/web/index.html` | 25,532 | 16:22:15 | `6A89E49FC4AA7FEA18CD57F43A06EDF21BC11D2AEE768A5683713562D3654E26` |
| `tingyu/web/app.js` | 4,383 | 13:13:55 | `1C2ACD805F3F2B0FEE1450878A0128ED0064F730C6192A60FA6779292277D9AF` |
| `tingyu/web/js/auth.js` | 1,817 | 12:53:34 | `DA41F392BF90D0EAA574258A55D66F512F1942DB36C3B4903B4411E3933C32E4` |
| `tingyu/web/js/core.js` | 22,025 | 14:19:14 | `AC235B5BF9DF975C70D3858A1BC6438B81130C67C97BDF652BE63D04F71ABDDE` |
| `tingyu/web/js/lyrics.js` | 14,564 | 13:29:40 | `892A62F71CF9A82BEEB36ACB8B780E5BDBAB6D10DDD45EF9545C9B64DD3052EF` |
| `tingyu/web/js/player.js` | 15,654 | 13:29:51 | `34C4650FD2748410D6A1726417766A15884F6D17D475D18E7809AAAA5C94D0F2` |
| `tingyu/web/js/queue.js` | 3,996 | 13:29:10 | `8BD945A6287B061F2F5F17D6FBCEE363A9513F9EDD005C77DFF5E7160E71AA8F` |
| `tingyu/web/js/roots.js` | 2,780 | 13:29:21 | `352CCB73CBB73449AC0B15BE47A2D7F19B338DB65856D2563964E93C03BD277C` |
| `tingyu/web/js/router.js` | 22,245 | 13:47:33 | `B72CB925FEA5C8E0F3261478303B6F2A30AC4A5F03174608C4943FB0EC18547E` |
| `tingyu/web/js/theme.js` | 9,912 | 14:34:26 | `FC1B038F988CA79F286AD155C14724DD80726F90ACE171124EF3751424946E36` |
| `tingyu/web/js/tracks.js` | 5,661 | 12:53:34 | `7B51CBA3BC71C7BC91FD8EBE336BAA309DC9CEFDD901CCF5CCBD56F0932A1CA8` |
| `tingyu/web/js/views-library.js` | 28,781 | 15:44:22 | `27562483D8B297E2926516A777A1004503D925D5BF44AB9BB99D44DF04302F58` |
| `tingyu/web/js/views-online.js` | 87,761 | 15:44:22 | `BC6D293C2B5A368A2A60C743AA31D5E4FFCE8F7C3BC4F4F62F913AD075802EBB` |
| `tingyu/web/js/views-scrape.js` | 22,843 | 13:47:33 | `E107BC8598C4B735940907A42EE551571C5520BC3CB4142236AAB200ECBFD995` |
| `tingyu/web/js/views-settings.js` | 107,936 | 15:55:33 | `173DAA185EB7019F21C168B2FFC5807F3DE3057124AB4AAAFBEDA64B7A685A0A` |

**关键**：`components.css`（19:19:42）与 `layout.css`（19:18:51）已被 t58 改动，本审计在其**之后**取样。t58 落地的两处：
- F-1 `components.css:145-146` `.player input[type="range"], .ly-bar input[type="range"] { min-height: var(--hit); }`
- F-2 `layout.css:143` `#sidePlaylists a { min-height: var(--hit); }`
- `layout.css:135` / `:137` 两条死规则**按 captain 指示保留未删**（见 §4.2）

### §0.2 方法（三遍静态分析）

| 遍 | 脚本 | 输入 | 输出 |
|---|---|---|---|
| 1 | `%TEMP%\tyqa60\selaudit.mjs` | 7 CSS + `style.css` + 13 JS + `index.html` | CSS 选择器 class/id 集合 vs markup class 集合，双向差集 |
| 2 | `%TEMP%\tyqa60\ruleaudit.mjs` | 第 1 遍 JSON | 规则级可达性：整条规则死 / 规则内部分选择器死 |
| 3 | `%TEMP%\tyqa60\idaudit.mjs` | 同上 | CSS id 存活 + 含 ≥2 class 的复合选择器清单 + 绑定字节 |

**CSS 侧提取**：剥 `/* */` 注释（保留换行以保行号）→ 正则 `([^{}]+)\{` 取 `{` 之前的部分 → 从中抽 `.class` / `#id`。跳过 `@media` / `@supports` 外壳（它们自身不是选择器，但**内层规则照常计入**）。

**markup 侧提取（合同七类口径，逐类覆盖）**：

| 类别 | 覆盖方式 |
|---|---|
| 静态 `class="…"` | `/\bclass\s*=\s*(["'`])/` + 引号配对扫描 |
| 模板串 `` class=`…` `` | 同上（第三种引号） |
| `className = "…"` | `/\bclassName\s*=\s*(["'`])/` |
| `classList.add/remove/toggle/contains('x')` | 单独正则 |
| `innerHTML` 拼接 | 拼接结果里的 `class="…"` 由第 1/2 类自然命中 |
| 内联 `style` | 不产生 class，但 §5 逐条标注了「全走内联 style」的项 |
| 动态 `data-*` 属性选择器 | CSS 侧已含（`[data-rail]` / `[data-lx-oid]` / `[data-accent-key]` 等） |

**两个 tokenizer 缺陷（已修，过程留痕）**：

1. **朴素正则被内层引号截断**：`class="chip scr-mchip${scrMissFilter === key ? ' on' : ''}"` —— `[^"'']*` 会在第一个 `'` 处停下，把 `key`（比较操作数）误当 class。改用**引号配对状态机**，跳过 `${…}` 内部。
2. **比较操作数被误提取**：`class="tab ${tab === 'song' ? 'on' : ''}"` —— `'song'` 是 `data-tab` 的值不是 class。修法：`${…}` 内只取**非比较运算右操作数**的引号串（前置 `===`/`!==`/`==`/`!=` 的跳过）。修正前反向清单 19 个，修正后 **14 个**（去掉 `song`/`artist`/`pl`/`chart`/`dl` 五个假阳性）。

**行号 bug（已修）**：`lineOf(m.index)` 给出的是「上一条规则 `}` 之后」的位置，跨行选择器会偏早。修法：`selStart(m) = m.index + (m[1].length - m[1].replace(/^\s+/,'').length)`。修正前 `layout.css:133/135`（错），修正后 `layout.css:135/137`（已用 `Get-Content` 逐行复核）。

### §0.3 排除项（防止把活规则判死）

| 排除项 | 本审计的处理 |
|---|---|
| JS 运行时动态加的 class | 全仓 `createElement` + `className`/`classList` 只有 3 处（`queue.js:26-27` `drawer-foot`、`views-online.js:1184-1185` `meta-lx`、`views-settings.js:148`/`:1101` 无 class），**均已计入**。**`.scrim` 是唯一被注释声称动态创建但实际零创建点**的 —— 见 §6.2 |
| 伪类 / 伪元素 | CSS 侧原样保留（`:hover` / `:focus-within` / `::before` / `:empty` / `:not()`），不因伪类判死 |
| JS 注入的 style | 不产生 class；§5 标注「全走内联 style」 |
| SVG symbol 内部元素 | `index.html:30-76` 的 45 个 `<symbol id="i-*">` 不带 class，天然不参与 |
| `@media` 条件分支 | 外壳跳过、**内层规则照常计入**（`responsive.css` 的 4 个媒体查询内规则全部纳入） |
| `check_assets` 已校验的 `@import` / 入口 | **不重复审计**。`check_assets.mjs` 已覆盖：`style.css` 7 条 `@import` 目标存在、模块引用不是外链、`index.html` 入口脚本恰好 1 个 / 样式表恰好 1 个、入口带 `?v=__ASSET_V__`、`web/js` 13 个模块未再套加载器、`var(--x)` 引用都有定义或回退（**1570 处引用 / 91 个变量名 / 92 个定义**）、CSS 块注释全部配对（8 个 `.css`）。本审计只查**选择器可达性**，不查 `@import` 链与变量定义 |

**审计期间的非 qa 改动**：`tingyu/tools/gates/check_assets.mjs` 于 **19:29:21** 被改动（**非 qa**，qa 全程只读）。本报告 §0.1 绑定表**不含**门禁脚本，故不受影响；但 `check_assets` 的 `var(--x)` 引用计数由 captain 18:30 报的 1569 变为当前 **1570**，差异来自该脚本自身改动，**不是** `tingyu/web` 变化。

### §0.4 证据边界

- **纯静态**。未起浏览器、未做 CDP 实测。§4.2 的 263 条复合选择器**需 DOM 核**，本轮只静态确认 2 条。
- 「markup 有 class 但 CSS 零命中」**不等于**缺陷 —— 可能是 JS 钩子。§5 逐条判定了「钩子 / 需视觉确认 / 真实缺陷」。
- `views-online.js` 的榜单/在线源相关项在测试环境**无法视觉确认**（`/api/online/*` 503，sidecar 未配置）。

---

## §1 结论速览

| 项 | 数量 | 判定 |
|---|---|---|
| CSS 规则总数（排除 `@` 规则） | **926** | — |
| CSS 选择器总数（逗号展开） | **1039** | — |
| CSS 选择器 class / id | **374 / 7** | 7 个 id **全部存活** |
| markup class（严格 class 上下文） | **372** | — |
| ① 死 class（CSS 有 / markup 无） | **16** | 见 §3 |
| ②-A 整条规则死 | **32** | 见 §3.2 |
| ②-B 规则内部分选择器死 | **5 条规则 / 5 个死选择器** | 见 §4.1 |
| ②-C 复合选择器死（class 全活但组合不成立） | **2 条已确认** / 263 条待 DOM 核 | 见 §4.2 |
| ③ 反向：markup 有 class / CSS 零命中 | **14** | 见 §5 |
| **真实功能缺陷** | **2** | 见 §6 |
| **注释说谎** | **2** | 见 §7 |
| 门禁 `run.mjs` | 见 §11 | — |

**一句话**：死代码量可观但**无一处影响渲染正确性**；真正的问题是两个「markup 写了 class、CSS 里没有对应规则」的**反向缺陷** —— 其中 `danger` 让「彻底删除」的危险色提示**完全失效**。

---

## §2 覆盖口径自检（合同第 1 条）

| 合同要求的覆盖类别 | 本审计是否覆盖 | 证据 |
|---|---|---|
| 静态 `class="…"` | ✅ | `selaudit.mjs` 第 1 类正则 |
| 模板串 `` class=`…` `` | ✅ | 同上，第三种引号 |
| `className =` | ✅ | 独立正则 |
| `classList.add/remove/toggle/contains` | ✅ | 独立正则，命中 `core.js:93` / `views-settings.js:2105`（`danger`）等 |
| `innerHTML` 拼接 | ✅ | 拼接串里的 `class="…"` 由第 1/2 类命中 |
| 内联 `style` | ✅ | §5 标注「全走内联 style」的 3 项（`ar-row`/`ar-canon`/`ar-alias`） |
| 动态 `data-*` 属性选择器 | ✅ | CSS 侧含 `[data-rail]`/`[data-lx-oid]`/`[data-accent-key]`/`[data-kind]`/`[data-density]`/`[data-fontsize]`/`[data-motion]` 等 |

**已确认样本逐条复核（合同第 4 条）**：

| 样本 | 结论 |
|---|---|
| `layout.css:135` `.playlists .nav-item` | **死规则，确认**（见 §4.2） |
| `layout.css:137` `.playlists .nav-item.active` | **死规则，确认** |
| t19 删的 `responsive.css:67 .nav-item i` | 已不在仓库（`Select-String` 零命中） |
| t19 删的 `views.css:364 .fmt` | 已不在仓库（`.fmt` 零命中，与 t50 的 G-23 一致） |
| t26 删的 `views.css:1512 .home-song:focus-visible` | 已不在仓库 |
| t54 删的 `.pl-meta b` | 已不在仓库（`pl-meta b` 零命中，与 t24 一致） |

---

## §3 ① 死规则：CSS 有 / markup 无

### §3.1 16 个死 class

| class | CSS 位置 | 成因 |
|---|---|---|
| `block` | `responsive.css:112` / `views.css:819` | 设置页「概览块」重构后残留 |
| `checkline` | `views.css:663` | 设置页勾选行重构后残留 |
| `desc` | `views.css:833` / `:841` | 只作为 `.block > .desc` 出现，父级已死 |
| `hero` | `responsive.css:89` / `views.css:69` | **旧「索引带」设计残留**，markup 已改 `hero-card` / `hero-grid` |
| `lg` | `base.css:95` | `.ico.lg` 尺寸档无人用 |
| `ly-foot` | `themes.css:45` / `views.css:1237` | **歌词页脚重构残留**，现 `ly-bar`/`ly-ctrl` 直接挂在 `.lyrics-page` 下 |
| `mono` | `base.css:41` | 通用等宽工具类无人用（`.num` 在用） |
| `no-lyric` | `views.css:1212` | 「无歌词降级」样式，JS 从未加这个 class |
| `ov-grid` | `views.css:846` | 概览网格，父级 `.overview` 已死 |
| `overview` | `views.css:844` | 概览容器，markup 已改 `.set-card` |
| `pick-row` | `views.css:942` | **注释声称换源弹窗仍在用，实际零命中**（见 §7.2） |
| `scrim` | `components.css:913` | **注释声称 router.js 动态创建，实际零创建点**（见 §7.1） |
| `set-sub` | `views.css:1851` | 设置页子区块，markup 已改 `.set-more` |
| `sr-only` | `base.css:71` | 标准 a11y 工具类，全仓无人用 |
| `stat` | `responsive.css:90` / `views.css:78` | 只作为 `.hero .stat` 出现，父级已死 |
| `track-row` | `views.css:2736` / `:2748` | 密度块残留，实际用 `.tracks tbody tr` |

### §3.2 32 条整条死规则（规则内**所有**选择器都含死 class）

```
base.css:71         .sr-only
base.css:95         .ico.lg
components.css:913  .scrim
components.css:922  .scrim.open
responsive.css:89   .hero
responsive.css:90   .hero .stat
responsive.css:91   .hero .stat:nth-child(3)
responsive.css:92   .hero .stat:nth-child(n + 3)
responsive.css:112  .block
views.css:69        .hero
views.css:78        .hero .stat
views.css:87        .hero .stat:first-child
views.css:89        .hero .stat b
views.css:96        .hero .stat span
views.css:663       .settings .checkline
views.css:819       .block
views.css:826       .block > h3
views.css:833       .block > .desc
views.css:841       .block > h3 + :not(.desc)
views.css:844       .overview
views.css:846       .ov-grid
views.css:852       .ov-grid > div
views.css:854       .ov-grid span
views.css:856       .ov-grid b
views.css:942       .pick-row
views.css:950       .pick-row:hover
views.css:1212      .ly-lines p.no-lyric
views.css:1237      .ly-foot
views.css:1247      .ly-foot .ly-bar
views.css:1254      .ly-foot .ly-ctrl
views.css:1851      .set-sub
views.css:1857      .set-sub .set-sec-title
```

**按簇归并（5 簇）**：

| 簇 | 规则数 | 位置 | 成因 |
|---|---|---|---|
| **A. `.hero` / `.hero .stat`** | 9 | `views.css:69,78,87,89,96` + `responsive.css:89,90,91,92` | 旧「索引带」设计。`views.css:68` 注释「曲库概览：反『大数字 + 渐变 hero』——改成一条安静的索引带」；markup 实际用 `hero-card`（`views-library.js:64/68/72/76`）+ `hero-grid`（`:92`）+ `hero-ic`/`hero-txt`/`hero-t`/`hero-s`/`hero-roam`/`hero-fav`/`hero-recent`/`hero-added`。**`.hero-card` 有自己的规则**（`views.css:1339-1358` 等），所以渲染不缺样式 |
| **B. `.block` / `.overview` / `.ov-grid` / `.desc`** | 10 | `views.css:819,826,833,841,844,846,852,854,856` + `responsive.css:112` | 设置页概览块。markup 已改 `.set-card` / `.set-more` |
| **C. `.ly-foot`** | 3 | `views.css:1237,1247,1254` | 歌词页脚。`index.html:186-213` 实际结构是 `.lyrics-page` → `.ly-bar`(`:200`) → `.ly-ctrl`(`:206`) → `.ly-body`(`:212`) → `.ly-lines`(`:213`)，**无 `.ly-foot`**。`.ly-bar` 有自己的活规则（`views.css:1108` / `responsive.css:152`），所以布局不缺 |
| **D. `.set-sub`** | 2 | `views.css:1851,1857` | 设置页子区块 |
| **E. 零散** | 8 | `base.css:71,95` / `components.css:913,922` / `views.css:663,942,950,1212` | 见 §3.1 |

**关键结论**：这 32 条死规则**没有一条导致渲染缺样式** —— 每个簇的活规则（`.hero-card` / `.set-card` / `.ly-bar` / `.set-more`）都在，删除死规则是**纯清理**，不改任何像素。

---

## §4 ② 死声明

### §4.1 5 条规则内部分选择器死（同一规则里还有活选择器）

| 位置 | 规则 | 死选择器 | 活选择器 |
|---|---|---|---|
| `base.css:41` | `code, kbd, .num, .mono { font-family: var(--font-num); }` | `.mono` | `code` , `kbd` , `.num` |
| `themes.css:45` | `.topbar, .player, .ly-foot { … }` | `.ly-foot` | `.topbar` , `.player` |
| `views.css:2735` | `html[data-density="compact"] .home-song, html[data-density="compact"] .track-row { min-height: calc(var(--row-h) - 8px); }` | `… .track-row` | `… .home-song` |
| `views.css:2747` | `html[data-density="cozy"] .home-song, html[data-density="cozy"] .track-row { min-height: calc(var(--row-h) + 6px); }` | `… .track-row` | `… .home-song` |
| `views.css:2816` | `.stat b, .ly-bar span, .kv b, .row .k, .pager span { font-variant-numeric: tabular-nums; }` | `.stat b` | `.ly-bar span` , `.kv b` , `.row .k` , `.pager span` |

**注意 `views.css:2735` / `:2747`**：密度块的 compact/cozy 两档对 `.track-row` 设了 `min-height`，但实际行是 `.tracks tbody tr`（`views.css:2738` / `:2750` 用 `height`）。所以**密度档对「非表格行」完全无效** —— 只有 `.home-song` 生效。这是死声明，**不是**缺陷（`.tracks tbody tr` 有自己的规则）。

### §4.2 复合选择器死（class 各自都活，但组合永不成立）

**已确认 2 条**：

| 位置 | 选择器 | 为什么永不匹配 |
|---|---|---|
| `layout.css:135` | `.playlists .nav-item { color: var(--content-secondary); }` | `views-library.js:531-539` 生成的 `#sidePlaylists` 链接**完全没有 class**，全走内联 style（`style="display:flex;align-items:center;gap:8px"`）。`.nav-item`（`layout.css:77-91`）与 `responsive.css:66` 的 `min-height: var(--hit)` **都没落到它们身上** |
| `layout.css:137` | `.playlists .nav-item.active { color: var(--content); }` | 同上；且链接无 `.active` 机制 |

**captain 已明令这两条不得顺手删**（留统一处置）。t58 已在 `layout.css:143` 用 `#sidePlaylists a { min-height: var(--hit); }` 补触达，**没有**改 JS 加 `class="nav-item"`（那会连带继承 padding / border-radius / font-size / cursor / transition，属视觉变更）。

**待 DOM 核 263 条**：`idaudit.mjs` 列出全部含 ≥2 个 class 的选择器（`base.css:93` … `views.css:2813`）。本轮**未做** DOM 核（需 CDP 遍历 12 路由 + 4 浮层，对每条跑 `document.querySelectorAll(sel).length`）。方法见 §9.1。

---

## §5 ③ 反向清单：markup 有 class / CSS 零命中（14 个）

| class | markup 位置 | 判定 |
|---|---|---|
| **`danger`** | `core.js:93`（remove）/ `views-settings.js:2105`（toggle） | **🔴 真实功能缺陷** —— 见 §6.1 |
| `ap` | `views-scrape.js:365` `<span class="ap">${ap}</span>` | **🟡 需视觉确认** —— 见 §6.2 |
| `sk` | `views-scrape.js:366` `<span class="sk">${esc(sk)}</span>` | **🟡 需视觉确认** —— 见 §6.2 |
| `cd` | `views-scrape.js:368` `<span class="cd">候选：…</span>` | **🟡 需视觉确认** —— 见 §6.2 |
| `chart-title` | `views-online.js:177` `<div class="chart-title"><b>…</b><span class="sub">…</span><button … style="margin-left:auto">` | **🟡 需视觉确认** —— `margin-left:auto` 在非 flex 容器内无效，按钮不会右对齐。榜单 tab 需在线服务（测试环境 503） |
| `chart-head` | `views-online.js:294` `<div class="chart-head" id="chartHead">` | 🟢 JS 钩子（`id="chartHead"` 由 JS 填充），容器本身无需样式 |
| `ar-row` | `views-library.js:319` `<div class="ar-row" style="display:flex;gap:6px;align-items:center;margin-bottom:6px">` | 🟢 **全走内联 style**，class 是钩子。注：t50 曾记「`.ar-row` 在 DOM 与 CSS 都不存在」—— **DOM 侧结论错**，它存在于艺术家合并规则面板（t50 未打开该面板） |
| `ar-canon` | `views-library.js:320` `<input class="ar-canon" … style="flex:0 0 30%;min-width:110px">` | 🟢 同上 |
| `ar-alias` | `views-library.js:323` `<input class="ar-alias" … style="flex:1;min-width:160px">` | 🟢 同上 |
| `field-col` | `views-settings.js:823` `<div class="field field-col"><span>强调色</span>` | 🟡 需视觉确认 —— `.field` 有样式（`views.css:619`），`.field-col` 修饰符缺失。需确认强调色行是否需要列布局 |
| `lx-sw-txt` | `views-settings.js:196` `<span class="lx-sw-txt">${on ? '已启用' : '未启用'}</span>` | 🟢 继承 `.lx-sw`（`views.css:1708`），无需独立样式 |
| `lx-test-btn` | `views-settings.js:208` `<button class="btn small lx-test-btn" …>` | 🟢 `.btn.small` 有样式（`components.css:60`），`.lx-test-btn` 是 `data-lx-test` 钩子 |
| `only-playable` | `views-online.js:283` `<span class="chip only-playable ${…'on'}" id="onlyPlayable">` | 🟢 `.chip` + `.chip.on` 有样式（`components.css:532`），修饰符是钩子 |
| `qfmt` | `views-online.js:288` `<span class="chip qfmt ${…'on'}" data-qfmt="${v}">` | 🟢 同上 |

**统计**：14 个里 **1 个真实缺陷** + **5 个需视觉确认** + **8 个 JS 钩子（无需样式）**。

---

## §6 真实功能缺陷（2 个）

### §6.1 🔴 `danger` —— 「彻底删除」的危险色提示完全失效

**markup 侧**：
- `tingyu/web/js/views-settings.js:2101-2108`：
  ```js
  // 选中「彻底删除」时把确定按钮标成危险色，让人再看一眼
  const ok = $('#dlgOk');
  const sync = () => {
    const on = el.querySelector('input[name="delMode"]:checked');
    ok.classList.toggle('danger', !!(on && on.value === 'purge'));
  };
  el.querySelectorAll('input[name="delMode"]').forEach(r => r.addEventListener('change', sync));
  sync();
  ```
- `tingyu/web/js/core.js:93`：`okBtn.classList.remove('danger');`（每次开 dialog 先清）

**CSS 侧**：**全仓零 `.danger` 规则**。`Select-String -Pattern 'danger'` 在 7 个 CSS 里只有 4 处命中，**全部是 `.set-danger`**（`views.css:761`/`:763`/`:765`/`:770`）—— 那是设置页危险区块的容器类，与 dialog 主按钮无关。

**后果**：用户在「删除曲目」dialog 里选「彻底删除文件（彻底删除，不可恢复）」，**「确定」按钮的外观与选「仅移出曲库」时完全一致**。JS 注释里写的「让人再看一眼」这个安全提示**从未生效过**。

**为什么不是死代码**：它不是「CSS 有、markup 无」的清理项，而是**反向缺陷** —— JS 主动加 class，CSS 没接。删掉 JS 那段等于删掉一个（未生效的）设计意图；补一条 `.btn.danger` 才是修复。

**建议**（**本轮必须修**，但本任务不改代码）：加一条 `.btn.danger { background: var(--signal); color: var(--signal-ink); }`（token 名需 css-eng 确认，`--signal` 已存在于 `tokens.css`，`--signal-ink` 需核）。**注意**：这会改变 dialog 主按钮在 purge 模式下的视觉，属**功能性修复不是纯清理**，必须走 t59/t43 的字节重绑。

### §6.2 🟡 `.ap` / `.sk` / `.cd` —— 刮削结果标签无样式（与 `.er` 不一致）

**markup 侧**（`tingyu/web/js/views-scrape.js:364-368`）：
```js
<span class="nm">${esc(r.title || r.id || '')}${r.artist ? ' · ' + esc(r.artist) : ''}</span>
${ap ? `<span class="ap">${ap}</span>` : ''}
${sk ? `<span class="sk">${esc(sk)}</span>` : ''}
${er ? `<span class="er">${esc(er)}</span>` : ''}
${r.candidate ? `<span class="cd">候选：${esc(r.candidate)}${candSrc ? ' · 来自 ' + esc(candSrc) : ''}</span>` : ''}
```

**CSS 侧**（`views.css:2675-2687`）：
```css
.scr-res { … }
.scr-res.ok  { border-left-color: var(--accent); }
.scr-res.bad { border-left-color: var(--signal); }
.scr-res .nm { color: var(--content); font-size: var(--fs-label); }
.scr-res .er { color: var(--signal); }        ← 只有 .er 有颜色
```

⇒ `.ap`（专辑）/ `.sk`（风格）/ `.cd`（候选）**零规则**，继承 `.scr-res` 的默认文本样式，而同行的 `.er`（错误）是 `--signal` 红色。

**判定**：需视觉确认（刮削页需先跑一次刮削才有结果行）。**不是**阻断性缺陷 —— 三个标签可读，只是与 `.er` 的视觉层级不一致。**交付后第二轮**。

---

## §7 注释说谎（2 处）

### §7.1 `components.css:912` —— 声称 `.scrim` 由 router.js 动态创建

```css
/* 侧栏遮罩：由 router.js 动态创建/移除，不写进 index.html（§7.11） */
.scrim { position: fixed; inset: 0; z-index: var(--z-scrim); background: var(--scrim); opacity: 0; … }
.scrim.open { opacity: 1; }
```

**核实**：
- `Select-String -Pattern 'scrim' -CaseSensitive:$false` 在 13 个 JS 里 **零命中**
- 全仓 `createElement` + `className`/`classList` 只有 3 处，**都不是 scrim**：`queue.js:26-27`（`drawer-foot`）、`views-online.js:1184-1185`（`meta-lx`）、`views-settings.js:148`/`:1101`（无 className）
- `router.js:347-348` 的注释说明了**实际**机制：「遮罩不是独立元素（`.sidebar.open` 用 `box-shadow` 铺满 100vmax），所以『点遮罩』等价于点在侧栏与菜单按钮之外的任何地方。」

⇒ **`.scrim` / `.scrim.open` 是死规则，`components.css:912` 的注释描述了一个已不存在的机制**。附带影响：`--z-scrim`（`tokens.css:119`）成为**孤儿 token**（唯一引用就是这条死规则；`--scrim` 本身仍被 `components.css:731` 的 `.modal` 用着，**不是**孤儿）。

**建议**：删除 `components.css:913-922` + 修 `components.css:912` 注释 + 删 `tokens.css:119` 的 `--z-scrim`。**交付后第二轮**（改字节需重绑）。

### §7.2 `views.css:879-880` —— 声称换源弹窗仍用 `class="pick pick-row"`

```css
/* … .pick-row，于是单选退回浏览器默认小圆点、说明文字被挤成两行。这里把 .pick 写成
   基础行，.pick-row 退化成「紧凑候选行」修饰符（换源弹窗仍是 class="pick pick-row"）。 */
```

**核实**：全仓唯一 `class="pick"` 是 `views-settings.js:2090` `<label class="pick">`（删除模式单选），**无 `pick-row`**。

⇒ **`.pick-row` / `.pick-row:hover`（`views.css:942`/`:950`）是死规则，注释描述的「换源弹窗」已不存在**。

**建议**：删除 `views.css:942-950` + 修 `views.css:879-880` 注释。**交付后第二轮**。

---

## §8 处置分级建议（**本任务不动手改代码**）

### §8.1 本轮必须修（功能性缺陷）

| # | 项 | 位置 | 理由 |
|---|---|---|---|
| 1 | `danger` 危险色缺失 | 需新增 `.btn.danger` 规则（建议 `components.css` 或 `views.css`） | 安全提示完全失效；`views-settings.js:2101` 的设计意图从未实现。**改的是像素（purge 模式下主按钮变色），必须走 t59/t43 字节重绑** |

### §8.2 交付后第二轮（纯清理，零像素变化）

| # | 簇 | 规则数 | 位置 |
|---|---|---|---|
| 2 | A. `.hero` / `.hero .stat` | 9 | `views.css:69,78,87,89,96` + `responsive.css:89,90,91,92` |
| 3 | B. `.block` / `.overview` / `.ov-grid` / `.desc` | 10 | `views.css:819,826,833,841,844,846,852,854,856` + `responsive.css:112` |
| 4 | C. `.ly-foot` | 3 | `views.css:1237,1247,1254` |
| 5 | D. `.set-sub` | 2 | `views.css:1851,1857` |
| 6 | E1. `.scrim` + 孤儿 token `--z-scrim` | 2 + 1 token | `components.css:913,922` + `tokens.css:119` |
| 7 | E2. `.pick-row` | 2 | `views.css:942,950` |
| 8 | E3. `.settings .checkline` | 1 | `views.css:663` |
| 9 | E4. `.ly-lines p.no-lyric` | 1 | `views.css:1212` |
| 10 | E5. `.ico.lg` | 1 | `base.css:95` |
| 11 | ②-B 摘除 5 个死选择器 | 5 | `base.css:41` 去 `.mono`；`themes.css:45` 去 `.ly-foot`；`views.css:2735`/`:2747` 去 `.track-row`；`views.css:2816` 去 `.stat b` |
| 12 | ②-C 删 2 条死规则 | 2 | `layout.css:135,137`（**captain 已明令留到本轮统一处置**） |
| 13 | 修 2 处说谎注释 | 2 | `components.css:912` / `views.css:879-880` |

**合计**：**32 条整条死规则 + 5 个死选择器 + 2 条复合死规则 + 1 个孤儿 token + 2 处注释** = 42 处编辑点，**零像素变化**。

### §8.3 记为已知限制（不建议动）

| # | 项 | 理由 |
|---|---|---|
| 14 | `.sr-only`（`base.css:71`） | 标准 a11y 工具类。删掉后将来加 sr-only 元素要重新实现。**留着** |
| 15 | 8 个 JS 钩子类（`chart-head` / `ar-row` / `ar-canon` / `ar-alias` / `lx-sw-txt` / `lx-test-btn` / `only-playable` / `qfmt`） | class 承担 JS 选择 / 状态标记职责，样式由父级或 `.chip`/`.btn` 承担。**不是缺陷** |
| 16 | 263 条复合选择器未 DOM 核 | 需 CDP 全路由遍历。方法见 §9.1 |
| 17 | `ar-row` / `ar-canon` / `ar-alias` 全走内联 style | 建议后续把内联 style 收进 CSS（可维护性），但**不是缺陷** |

### §8.4 需视觉确认后再定级（5 项）

| # | 项 | 位置 | 确认方式 |
|---|---|---|---|
| 18 | `.ap` / `.sk` / `.cd` 无样式 | `views-scrape.js:365,366,368` | 跑一次刮削，截图 `#/scrape` 结果行 |
| 19 | `.chart-title` 缺 flex（`margin-left:auto` 失效） | `views-online.js:177` | 需在线服务就绪（当前 503） |
| 20 | `.field-col` 修饰符缺失 | `views-settings.js:823` | 截图 `#/settings/ui` 强调色行 |

---

## §9 未验证清单

### §9.1 263 条复合选择器的 DOM 核（方法已定，本轮未做）

对 `idaudit.mjs` 输出的 265 条含 ≥2 class 的选择器，逐条在 CDP 里跑：

```js
// 遍历 12 路由 + 4 浮层（#rootsModal / #lyricsPage / #queueDrawer / #dlg）
// 每条选择器记录命中数；命中 0 且非 @media 条件分支 ⇒ 死
const sel = /* 从 idaudit 输出取 */;
const n = document.querySelectorAll(sel).length;
```

**必须排除**：伪类（`:hover` / `:focus-within` / `:focus-visible`）—— 静态 DOM 命中 0 不代表死；需改用 `sel.replace(/:(hover|focus-within|focus-visible)/g,'')` 再测。

**已静态确认的 2 条**（§4.2）不需重测。

### §9.2 无法在本环境验证

| 项 | 原因 |
|---|---|
| `.chart-title` / `.chart-head` 视觉 | `/api/online/*` 503，sidecar 未配置 |
| `.ap` / `.sk` / `.cd` 视觉 | 需先跑刮削产生结果行 |
| 死规则删除后的零像素变化 | 需删除后重跑 t24/t50 的全部 CDP 断言（**t54 教训：删死规则会让 verdict 过期**） |

---

## §10 可复算命令

### §10.1 三遍审计（Node，零依赖）

```powershell
$t = "$env:TEMP\tyqa60"
node "$t\selaudit.mjs"  'D:\Documents\飞牛音乐' "$t\selaudit.json"   # ① 死 class + ③ 反向清单
node "$t\ruleaudit.mjs" 'D:\Documents\飞牛音乐' "$t\selaudit.json" "$t\ruleaudit.json"  # ② 规则级
node "$t\idaudit.mjs"   'D:\Documents\飞牛音乐'                      # CSS id 存活 + 265 条复合选择器 + 绑定字节
```

脚本位置：`C:\Users\Z\AppData\Local\Temp\tyqa60\{selaudit,ruleaudit,idaudit}.mjs`（系统临时目录，不入库）。

### §10.2 单点复核（PowerShell）

```powershell
$root='D:\Documents\飞牛音乐'

# 死 class 16 个：CSS 有 / markup 无
@('block','checkline','desc','hero','lg','ly-foot','mono','no-lyric','ov-grid','overview','pick-row','scrim','set-sub','sr-only','stat','track-row') |
  ForEach-Object { "{0,-12} {1}" -f $_, (Select-String -Path "$root\tingyu\web\css\*.css","$root\tingyu\web\style.css" -Pattern ("\."+$_+"(?![\w-])")).Count }

# danger 缺陷：CSS 零 .danger 规则（只有 .set-danger）
Select-String -Path "$root\tingyu\web\css\*.css" -Pattern 'danger'
#   → 4 处命中，全部是 views.css:761/763/765/770 的 .set-danger

# scrim 注释说谎：JS 零命中
Select-String -Path "$root\tingyu\web\js\*.js" -Pattern 'scrim' -CaseSensitive:$false
#   → 零命中

# pick-row 注释说谎：全仓唯一 class="pick" 无 pick-row
Select-String -Path "$root\tingyu\web\js\*.js","$root\tingyu\web\index.html" -Pattern 'pick-row|class="pick'
#   → views-settings.js:2090 <label class="pick">（无 pick-row）

# layout.css:135/137 死规则（captain 明令保留）
Get-Content "$root\tingyu\web\css\layout.css" | Select-Object -Skip 130 -First 16

# 门禁
node "$root\tingyu\tools\gates\run.mjs"
```

### §10.3 关键源码位置速查

| 事实 | 位置 |
|---|---|
| `danger` toggle | `tingyu/web/js/views-settings.js:2105`（注释 `:2101`） |
| `danger` remove | `tingyu/web/js/core.js:93` |
| `.set-danger`（唯一 danger 相关 CSS） | `tingyu/web/css/views.css:761,763,765,770` |
| `.scr-res .er` 有色 / `.ap` `.sk` `.cd` 无 | `tingyu/web/css/views.css:2685-2687` vs `tingyu/web/js/views-scrape.js:365,366,368` |
| `.scrim` 死规则 + 说谎注释 | `tingyu/web/css/components.css:912-922` |
| 实际遮罩机制 | `tingyu/web/js/router.js:347-348`（`.sidebar.open` box-shadow） |
| 孤儿 token `--z-scrim` | `tingyu/web/css/tokens.css:119` |
| `.pick-row` 死规则 + 说谎注释 | `tingyu/web/css/views.css:879-880,942,950` |
| `#sidePlaylists` 链接无 class | `tingyu/web/js/views-library.js:531-539` |
| t58 F-2 修法 | `tingyu/web/css/layout.css:143` `#sidePlaylists a { min-height: var(--hit); }` |
| t58 F-1 修法 | `tingyu/web/css/components.css:145-146` |
| `.hero` 死 / `.hero-card` 活 | `tingyu/web/css/views.css:69-101` vs `:1339-1358` + `tingyu/web/js/views-library.js:64-92` |
| `.ly-foot` 死 / `.ly-bar` 活 | `tingyu/web/css/views.css:1237-1254` vs `:1108` + `responsive.css:152` + `tingyu/web/index.html:200` |

---

## §11 写入范围与清理

### §11.1 写入范围

| 路径 | 动作 |
|---|---|
| `docs/tingyu/SELECTOR-AUDIT-2026-12-11.md` | **新建**（本文件，唯一写入） |
| `tingyu/**` | **零写入**（全程只读，`git status --porcelain -- tingyu` 无 qa 贡献） |
| `%TEMP%\tyqa60\{selaudit,ruleaudit,idaudit}.mjs` + `.json` | 系统临时目录，不入库 |

### §11.2 清理

本轮**未起浏览器、未起服务**，无 chrome 进程、无 profile 目录。`%TEMP%\tyqa60` 待 t60 收口时删除。

### §11.3 交付前自核（19:32:06 实跑）

| 核项 | 命令 | 结果 |
|---|---|---|
| `tingyu/` 零写入 | `Get-ChildItem tingyu -Recurse -File \| ? { $_.LastWriteTime -gt '2026-12-11 19:21' }` | **仅 1 个文件**：`tingyu/tools/gates/check_assets.mjs`（19:29:21，**非 qa 改动**，qa 全程只读）。`tingyu/web/**` **零改动** ✅ |
| 绑定字节未漂移 | 复核 `components.css` / `layout.css` / `views.css` / `index.html` | 25,745 B `E1D82A7F…` / 12,808 B `D5C18ECD…` / 73,535 B `7F73BBDB…` / 25,532 B `6A89E49F…` —— **与 §0.1 逐字一致** ✅ |
| 计数可复算 | 重跑 `selaudit.mjs` + `ruleaudit.mjs` + `idaudit.mjs` | 374 / 7 / 372 / 926 / 1039 / 16 / 32 / 5 / 14 —— **与 §1 逐字一致** ✅ |
| 门禁 | `node tingyu/tools/gates/run.mjs` | **5/5 exit 0** ✅（`check_assets` 1570 引用 / 91 变量名 / 92 定义；`check_api_contract` 191 / 149 / 75 / 85；`check_acceptance` 23 脚本；`check_deploy_sync` 4 项；`check_docs_counts` 生产 Go 63 文件 / 25731 行、测试 26 文件 / 9116 行、web 递归 23 文件 / **12938** 行、`online/service.py` 2918 行、tools 下 `.mjs` 37 个） |
| 报告本体 | `Get-Item` | 33,229 B / 504 行（补 §0.3 `check_assets` 排除项与本节后） |

### §11.3 与其他任务的关系

- **t58**（css-eng）：F-1/F-2 已落地（`components.css` 19:19:42 / `layout.css` 19:18:51）。本审计在 t58 **之后**取样，两条死规则 `layout.css:135/137` 按 captain 指示**未删**，已在 §4.2 / §8.2 记入统一处置清单。
- **t59**（qa，deps t58）：CDP 实测 F-1/F-2。**本审计不改任何代码，不影响 t59**。
- **t43**（auditor）：重新绑定当前字节。本审计的 §0.1 绑定表可作交叉校验。
- **t24**：本审计发现的 `danger` 缺陷**不在** t24 的 7 条 acceptance 内（t24 验的是 t22 三条 / t8 未回退 / 品牌 SVG / 排版），属**新发现**。
