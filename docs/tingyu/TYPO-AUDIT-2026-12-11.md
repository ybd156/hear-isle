# 听屿 Web 前端 · 排版与字号现状盘点（t17）

- 盘点时间：2026-12-11
- 盘点范围：`tingyu/web/`（`style.css`、`index.html`、`css/*.css`、`js/*.js`）—— **只读，未修改任何文件**
- 交付对象：t18 排版规范、t19 施工、t20 验收
- 行号基准：全部取自当前树，引用格式 文件:行号，行号为 1-based（含空行），与 grep -n 一致
- ⚠️ **行号漂移声明**：js/views-library.js 在本盘点进行期间（13:55:12）被其它成员修改，本报告已按 14:00 时的最新内容复核并修正了全部 6 处引用（原 316/317/319/532/534/535 → 现 **321/322/324/537/539/540**）。js/views-online.js 未被改动，:686 / :1768 复核无误。**t19 施工前请以 grep -n 重新定位，勿直接按行号改动。**

---

## 0. 结论摘要

| # | 结论 | 严重度 |
|---|---|---|
| 1 | `--ly-font` 是死变量：`core.js:195` 写入，全仓 CSS/JS/HTML **零读取** → 设置页「歌词字号 14–28px」滑块完全无效 | **P0** |
| 2 | `--ink-3`（3 处引用）与 `--muted`（2 处引用）**从未定义**，且无 `var()` 回退值 → 颜色属性整体失效，静默继承父色 | **P0** |
| 3 | `--fs-caption: 11px` 是全站出现最多的字号（**85 处引用**），低于 12px 下限 | **P0** |
| 4 | 14 处 sub-12px 硬编码中，**9 处是文本**（含 2 处 9px），3 处是图标按钮（font-size 对 SVG 无效），2 处是死规则 | P0/P1 |
| 5 | 设置页说明文字（`.set-hint` / `.block > .desc`）无自身 `max-width`，在 ≥1600px 视口下每行 **148 汉字**，远超 40 上限 | **P1** |
| 6 | 全站界面字号**没有任何可调入口**（唯一入口「歌词字号」是坏的） | P1 |
| 7 | 密度三档只改 `--row-h` 与 padding，**完全不碰 font-size / line-height**（职责边界天然成立） | 事实 |
| 8 | 定高文本容器（`.drawer-head` 52px / `.modal-head` 48px）当前**不裁切**；`.tracks thead th` 因 `white-space: nowrap` **永不裁切** | 事实（纠偏） |
| 9 | `font-weight: 650` 出现 3 处，非标准字重 → 跨平台字重渲染不一致 | P2 |
| 10 | `letter-spacing` 全部用 em（换档位自动跟随）✔；`line-height` 仅 1 处绝对 px，且落在死规则上 | 事实 |
| 11 | 图标尺寸只由 `--ico-sm/md/lg`（16/20/24px）决定，**与 font-size 无关** → 3 处图标按钮上的 sub-12px font-size 是死声明 | 事实 |
| 12 | 全仓 **0 处 rem / 0 处相对单位 font-size / 0 处 `html{font-size}`** → 计算样式层面无派生小字号，最小值即字面量最小值 **9px** | 事实 |
| 13 | 浏览器通道在本会话被禁用（`WCU_DISABLED_IN_SESSION`），§6 的 200% 缩放结论为**静态推算**，非浏览器实测 | 限制 |

---

## 1. 字号分布

### 1.1 声明总量与分类（复算命令见 §9.1）

| 类别 | 处数 | 占比 |
|---|---:|---:|
| `var(--fs-*)` 令牌引用 | **153** | 75.0% |
| 硬编码纯 px | **48** | 23.5% |
| `clamp()` | **2** | 1.0% |
| `font-size: 0` | **1** | 0.5% |
| **合计** | **204** | 100% |

- 其它单位（`em` / `rem` / `%` / `calc`）在 font-size 中：**0 处**
- `index.html` 内联 style 中的排版属性（font-size / line-height / font-family / letter-spacing / font-weight）：**0 处**
- `js/*.js` 内联 `font-size`：**3 处**（见 §1.5）

**令牌引用分布（153 处）**

| 令牌 | 值（桌面 >820px） | 引用数 |
|---|---|---:|
| `var(--fs-caption)` | 11px | **85** |
| `var(--fs-label)` | 12px | 35 |
| `var(--fs-body)` | 13px | 24 |
| `var(--fs-title)` | 17px | 6 |
| `var(--fs-display)` | 26px | 3 |

**硬编码 px 值分布（48 处）**

| 值 | 处数 | 位置 |
|---|---:|---|
| 13px | 8 | `components.css:569,592`；`views.css:15,394,2478,2506`；`responsive.css:67,152` |
| 11px | 6 | `layout.css:100`；`views.css:2005,2025,2176,2402,2538` |
| 10px | 6 | `components.css:462,655`；`views.css:374,1139,1554,2560` |
| 14px | 5 | `components.css:74`；`views.css:1433,2072,2721`；`responsive.css:206` |
| 19px | 4 | `views.css:1157`；`responsive.css:99,155,178` |
| 12px | 3 | `components.css:257`；`views.css:211,2723` |
| 17px | 2 | `layout.css:67`；`views.css:1046` |
| 22px | 2 | `components.css:221`；`responsive.css:205` |
| 9px | 2 | `components.css:538`；`views.css:364` |
| 40px | 2 | `views.css:130,421` |
| 16px | 2 | `views.css:762`；`responsive.css:159` |
| 28px | 2 | `views.css:1248`；`responsive.css:177` |
| 18px | 2 | `views.css:2717`；`responsive.css:151` |
| 15px | 1 | `layout.css:36` |
| 21px | 1 | `views.css:1175` |

**clamp（2 处）**

| 位置 | 声明 | 说明 |
|---|---|---|
| `views.css:1100` | `clamp(20px, 2vw, 26px)` | `.ly-title` 歌词页标题 |
| `views.css:1213` | `clamp(17px, 1.5vw, 24px)` | `.ly-lines > *` 歌词行 |

> ⚠️ **复现命令陷阱**：`grep -n "font-size:\s*[0-9]"` 抓不到这 2 处 `clamp()`（值以 `c` 开头），会漏报 2 处、把硬编码总数误报成 49。**正确口径为 `font-size:\s*[0-9c]`**（见 §9.1）。

### 1.2 换算后的有效分布（桌面 >820px）

| 档位 | 令牌引用 | 硬编码 | **合计** |
|---|---:|---:|---:|
| 9px | — | 2 | **2** |
| 10px | — | 6 | **6** |
| **11px** | 85 | 6 | **91** |
| 12px | 35 | 3 | **38** |
| 13px | 24 | 8 | **32** |
| 14px | — | 5 | 5 |
| 15px | — | 1 | 1 |
| 16px | — | 2 | 2 |
| 17px | 6 | 2 | 8 |
| 18px | — | 2 | 2 |
| 19px | — | 4 | 4 |
| 21px | — | 1 | 1 |
| 22px | — | 2 | 2 |
| 26px | 3 | — | 3 |
| 28px | — | 2 | 2 |
| 40px | — | 2 | 2 |

**11px 是全站出现最多的字号（91 处），且承担「说明 / 次要信息 / 表头 / 序号」等主力角色。**

### 1.3 sub-12px 逐处清单与三类归属

按 captain 口径分为 **文本 / 图标字形 / 视觉隐藏** 三类。判定依据：图标尺寸只由 `--ico-sm/md/lg`（`tokens.css:117-119` / `:232-234` = 16/20/24px）决定（`base.css:81-89`），`icon()` 产出的 SVG 固定带 `class="ico"`（`core.js:363-364`），**SVG 尺寸与 font-size 无关**。

| # | 位置 | 选择器 | 值 | 归属 | 判定依据 |
|---|---|---|---:|---|---|
| 1 | `tokens.css:79` / `:199` | `--fs-caption` 令牌 | 11px | **文本** | 85 处引用，覆盖表头/说明/序号/时间戳 |
| 2 | `layout.css:100` | `.nav-item i, .nav-item .ico` | 11px | **图标字形（死声明）** | 实际标记是 `<svg class="ico">`（`index.html:94-95`），尺寸走 `layout.css:105` 的 `--ico-sm`；`<i>` 分支在标记中零命中 |
| 3 | `components.css:462` | `.tag` | 10px | **文本** | `tracks.js:24-25` 渲染格式/来源标签文字 |
| 4 | `components.css:538` | `.chip .cred` | **9px** | **文本** | `views-online.js:281` 渲染「凭据」二字 |
| 5 | `components.css:655` | `.drawer-foot kbd` | 10px | **文本（规则零命中）** | 全仓无 `<kbd>` 标记 → 死规则 |
| 6 | `views.css:364` | `.fmt` | **9px** | **文本（规则零命中）** | 精确类名 `class="… fmt …"` 在 js/html 中 **0 命中** → 死规则 |
| 7 | `views.css:374` | `.probe` | 10px | **文本（条件显示）** | `views-online.js:1085` `<em class="probe">`，`.probe:empty { display:none }`（`views.css:376`）默认隐藏，有值时是文本 |
| 8 | `views.css:1139` | `.ly-bar .ly-fmt` | 10px | **文本** | `index.html:193` `<span class="ly-fmt" id="lyFmt" hidden>`，显示时为格式角标 |
| 9 | `views.css:1554` | `.hs-play` | 10px | **图标字形（死声明）** | `views-library.js:129` 内容只有 `icon('play')` |
| 10 | `views.css:2005` | `.co-idx` | 11px | **文本** | `views-settings.js:56` 渲染 `${i+1}` 序号，`aria-hidden="true"` |
| 11 | `views.css:2025` | `.co-mv` | 11px | **图标字形（死声明）** | `views-settings.js:58,60,1580` 上移/下移按钮，内容为 icon |
| 12 | `views.css:2176` | `.trash-idx` | 11px | **文本** | `views-settings.js:1379` 渲染 `${i+1}` 序号，`aria-hidden="true"` |
| 13 | `views.css:2402` | `.alt-play` | 11px | **图标字形（死声明）** | `views-online.js:1393` 内容只有 `icon('play')` |
| 14 | `views.css:2538` | `.alt-diff` | 11px | **文本** | `views-online.js:1388,1395` 渲染「也偏短」「歌名不同」 |
| 15 | `views.css:2560` | `.meta-lx` | 10px | **文本（规则零命中）** | 精确类名在 js/html 中 **0 命中** → 死规则（且其 `line-height: 14px` 见 §2.2） |

**归属汇总**

| 归属 | 处数 | 是否强制 ≥12px |
|---|---:|---|
| **文本类** | **9**（含 3 处死规则） | **是** |
| 图标字形类（font-size 对 SVG 无效） | 4 | 否，豁免但需逐条列明 |
| 视觉隐藏类 | 1（`responsive.css:183` `font-size: 0`） | 否，豁免 |

**视觉隐藏类说明**：`responsive.css:183` `.online-bar .lbl { font-size: 0 }` 用于在 ≤720px 隐藏 `<label>` 内的「匹配/音质/歌词」文字（`views-online.js:276-278`）。其子元素 `select` 自设 `font-size: var(--fs-label)`（`views.css:315`），**不会继承 0**，控件文字可见 ✔。

### 1.4 12–13px 逐处清单（硬编码 11 处）

| 位置 | 选择器 | 值 | 归属 |
|---|---|---:|---|
| `components.css:257` | `.play-fab` | 12px | 图标字形（死声明） |
| `components.css:569` | `.cover-ph` | 13px | 图形占位 |
| `components.css:592` | `.play-btn` | 13px | 图标字形（死声明） |
| `views.css:15` | `.mini` | 13px | 文本 |
| `views.css:211` | `.dir .ic` | 12px | 图标字形（死声明） |
| `views.css:394` | `.o-cover-ph` | 13px | 图形占位 |
| `views.css:2478` | `.lx-order-no` | 13px | 文本（数字） |
| `views.css:2506` | `.lx-order-btn` | 13px | 文本 |
| `views.css:2723` | `.artist-meta small` | 12px | 文本 |
| `responsive.css:67` | `.nav-item i` | 13px | 图标字形 |
| `responsive.css:152` | `.ly-artist` | 13px | 文本 |

> 另有令牌侧的 12px（`--fs-label`，35 处）与 13px（`--fs-body`，24 处），均已满足下限。

### 1.5 JS 内联 font-size（3 处）

| 位置 | 声明 | 归属 |
|---|---|---|
| `views-library.js:537` | `font-size:12px` | 图标字形（侧栏歌单封面占位 `<span>` 内的 `icon('music')`） |
| `views-library.js:540` | `font-size:12px` | **文本**（「还没有歌单」空态文案） |
| `views-online.js:686` | `font-size:12px` | **文本**（「未入库」状态文案） |

> 三处均为 12px，**恰好在下限上**，换档位时不会跟随（硬编码）→ 见 §8 P1-3。

---

## 2. 行高 / 字距 / 字重

### 2.1 分布

**`line-height`：74 处**

| 值 | 处数 | 说明 |
|---|---:|---|
| `1` | 17 | 按钮 / 图标类，行盒 = 字号 |
| `var(--lh-caption)`（1.45） | 12 | 令牌 |
| `var(--lh-body)`（1.6） | 10 | 令牌 |
| `var(--lh-tight)`（1.32） | 9 | 令牌 |
| `1.4` | 5 | 无单位 |
| `1.5` | 5 | 无单位 |
| `1.3` | 4 | 无单位 |
| `1.35` | 4 | 无单位 |
| `1.45` | 4 | 无单位 |
| `1.25` | 2 | 无单位 |
| `1.6` | 1 | 无单位 |
| **`14px`** | **1** | **绝对值** |

**令牌化率仅 31/74 = 41.9%**，其余 43 处为无单位数值或绝对值。

**`letter-spacing`：20 处**

| 值 | 处数 |
|---|---:|
| `0.01em` | 3 |
| `0.04em` | 3 |
| `var(--ls-caption)`（0.02em） | 3 |
| `var(--ls-display)`（-0.012em） | 3 |
| `-0.01em` | 2 |
| `0.005em` | 2 |
| `-0.006em` | 1 |
| `0.08em` | 1 |
| `0.14em` | 1 |
| `var(--ls-label)`（0.01em） | 1 |

> ✅ **全部 20 处均为 em 相对单位，无绝对 px** → 换字号档位时字距自动跟随，无隐患。

**`font-weight`：58 处**

| 值 | 处数 |
|---|---:|
| `600` | 39 |
| `500` | 11 |
| `400` | 3 |
| **`650`** | **3** |
| `700` | 2 |

### 2.2 绝对值行高（换档位后行盒不跟随）

**仅 1 处**：`views.css:2563` `.meta-lx { line-height: 14px }`

- 该规则**在标记中零命中**（精确类名 `meta-lx` 在 `js/*.js` + `index.html` 中 0 命中）→ **死规则**，当前无实际影响
- 但若 t19 复用该类名，`14px` 绝对行高会在字号档位切换后造成行盒不跟随 → **建议 t19 直接删除该规则或改为 `var(--lh-caption)`**

### 2.3 非标准字重 650（3 处）

| 位置 | 选择器 |
|---|---|
| `views.css:1101` | `.ly-title` |
| `views.css:1222` | `.ly-lines p.on` |
| `views.css:2790` | `.ty-state-title` |

- CSS 允许 1–1000 任意值，但**多数字体只提供 400 / 700 两档**
- `Microsoft YaHei UI` / `Microsoft YaHei` 只有 Regular / Bold → 650 会被映射到 **700**
- `Segoe UI Variable Text`（Win11）支持可变字重 → 渲染为真 **650**
- 结果：**同一份 CSS 在 Win10 与 Win11 上字重不同** → 建议统一到 600 或 700

---

## 3. 字体栈

### 3.1 三个令牌（`tokens.css:67-72` 浅色 / `:188-193` 深色，逐字相同）

```
--font-display: ui-serif, "Songti SC", "Source Han Serif SC", "Noto Serif CJK SC",
                "STSong", Georgia, "Times New Roman", serif;
--font-ui:      -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable Text",
                "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei UI",
                "Microsoft YaHei", "Source Han Sans SC", "Noto Sans CJK SC", sans-serif;
--font-num:     ui-monospace, "SF Mono", "Cascadia Mono", "Roboto Mono", Menlo,
                Consolas, "PingFang SC", monospace;
```

### 3.2 使用点（`font-family` 已是单一来源，零字面量）

| 令牌 | 引用数 | 使用点 |
|---|---:|---|
| `var(--font-num)` | **16** | `base.css:35`（`code, kbd, .num, .mono`）、`components.css:461`（`.tag`）、`components.css:685`（`.q-item .n`）、`views.css:363`（`.fmt`）、`:608`、`:620`、`:655`、`:808`、`:976`、`:1518`（`.hs-idx`）、`:1541`（`.hs-dur`）、`:1653`、`:1693`、`:1806`、`:1838`、`:2477`（`.lx-order-no`） |
| `var(--font-display)` | **2** | 见 §9.3 复算 |
| `var(--font-ui)` | **2** | 见 §9.3 复算 |
| `font-family: inherit` | 4 | `components.css:96`（`textarea`）、`views.css:306`（`.online-bar select`）、`views.css:1720`（`.lx-sw`）、`views.css:2505`（`.lx-order-btn`）—— 均为表单控件，`inherit` 是正确写法 ✔ |

**全仓 `font-family` 字面量：0 处** ✔

### 3.3 Windows 回退链路逐级判定

**`--font-ui`（界面正文）—— Windows 齐备 ✔**

| 顺序 | 字体 | Windows 可用性 |
|---|---|---|
| 1 | `-apple-system` | ✗ macOS |
| 2 | `BlinkMacSystemFont` | ✗ macOS |
| 3 | `"SF Pro Text"` | ✗ macOS |
| 4 | `"Segoe UI Variable Text"` | ✓ Win11 |
| 5 | `"Segoe UI"` | ✓ Win10+ |
| 6 | `"PingFang SC"` | ✗ macOS |
| 7 | `"Hiragino Sans GB"` | ✗ macOS |
| 8 | **`"Microsoft YaHei UI"`** | ✓ **Win10+，CJK 首选** |
| 9 | `"Microsoft YaHei"` | ✓ Win7+ |
| 10 | `"Source Han Sans SC"` | ✗ 需安装 |
| 11 | `"Noto Sans CJK SC"` | ✗ 需安装 |
| 12 | `sans-serif` | ✓ 兜底 |

→ Windows 上拉丁走 Segoe UI、中文走 Microsoft YaHei UI，**栈内已显式覆盖，无缺口** ✔

**`--font-display`（标题衬线）—— Windows 有缺口 ⚠️**

| 顺序 | 字体 | Windows 可用性 |
|---|---|---|
| 1 | `ui-serif` | ⚠ 浏览器实现不一（Chrome 映射到系统 serif） |
| 2 | `"Songti SC"` | ✗ macOS |
| 3 | `"Source Han Serif SC"` | ✗ 需安装 |
| 4 | `"Noto Serif CJK SC"` | ✗ 需安装 |
| 5 | `"STSong"` | ✗ macOS / Office |
| 6 | `Georgia` | ✓ 有，但**无 CJK 字形** |
| 7 | `"Times New Roman"` | ✓ 有，但**无 CJK 字形** |
| 8 | `serif` | ✓ 兜底 → Windows 中文映射到 **SimSun（宋体）** |

→ **中文要走到第 8 级 `serif` 泛型才落地**，中间 5 个 CJK 字体名全是 macOS / 需安装。
→ 后果：① 落地字体由浏览器决定，不可控；② 拉丁用 Times New Roman、中文用 SimSun，是经典的不协调搭配；③ SimSun 在 12–16px 有位图 hinting，在 150% DPR 下发虚。
→ **建议**：在 `"STSong"` 之后、`Georgia` 之前补 `"SimSun", "NSimSun", "Cambria"`。

**`--font-num`（数字等宽）—— 可用但有隐患 ⚠️**

| 顺序 | 字体 | Windows 可用性 |
|---|---|---|
| 1 | `ui-monospace` | ⚠ Chrome 映射到 Consolas / Cascadia Mono |
| 2 | `"SF Mono"` | ✗ macOS |
| 3 | `"Cascadia Mono"` | ✓ Win11 / 终端 |
| 4 | `"Roboto Mono"` | ✗ 需安装 |
| 5 | `Menlo` | ✗ macOS |
| 6 | **`Consolas`** | ✓ **Win Vista+ 全部可用** |
| 7 | `"PingFang SC"` | ✗ macOS |
| 8 | `monospace` | ✓ 兜底 → Courier New + SimSun |

- Windows 上 `Consolas` 必然命中 ✔
- ⚠️ **隐患**：`--font-num` 被用在可能含中文的选择器上（`views.css:608` `.settings .row .k.set-num`、`:620` `.settings .row .v code`、`:808` `.settings .u-val`、`:1806` `.lx-out`、`:1838` `.lx-ta`、`:1653` `.lx-empty code`）。栈中**无任何 CJK 字体**，中文会落到 `monospace` 泛型 → SimSun，与同屏的 Microsoft YaHei 混排不协调。
- ⚠️ `"PingFang SC"`（macOS 字体）出现在等宽栈第 7 位，对 Windows 无意义，属冗余。

### 3.4 双份定义（可合并）

| 令牌组 | 浅色块 | 深色块 | 逐字相同 |
|---|---|---|---|
| 字体 3 个 | `tokens.css:67-72` | `tokens.css:188-193` | ✔ 6 行 0 差异 |
| 字号 5 个 | `tokens.css:75-79` | `tokens.css:195-199` | ✔ 值逐一相同 |
| 行高 3 个 | `tokens.css:80-82` | `tokens.css:200-202` | ✔ |
| 字距 3 个 | `tokens.css:83-85` | `tokens.css:203-205` | ✔ |
| 间距 8 个 | `tokens.css:88-95` | `tokens.css:207-214` | ✔ |
| `--row-h` | `tokens.css:107` | `tokens.css:224` | ✔ 48px |
| `--content-max` | `tokens.css:114` | `tokens.css:230` | ✔ 1080px |
| `--hit` | `tokens.css:105` | `tokens.css:222` | ✔ 32px |
| `--sidebar-w` | `tokens.css:110` | `tokens.css:226` | ✔ 236px |
| `--player-h` | `tokens.css:112` | `tokens.css:228` | ✔ 84px |

> 深色块比浅色块少两行注释（`tokens.css:74`「类型比例（桌面档）」、`:87`「间距：4 的倍数」），导致 `:75` 之后行号整体错位 2 行 —— **引用行号时务必区分浅/深两份**。

**合并建议**：把字体 / 字号 / 行高 / 字距 / 间距 / 尺寸类令牌全部抽到 `:root` 定义一次，两个主题块只覆盖色值。理由：这些令牌在两个主题下**值完全相同**，双份定义纯属冗余，且是「改一处漏一处」的高风险点。

### 3.5 主题相关的排版覆盖

- **唯一断点覆盖**：`responsive.css:42`（`@media (max-width: 820px)`）

  ```css
  :root, html[data-theme="light"], html.dark, html[data-theme="dark"] {
    --fs-display: 24px; --fs-title: 16px; --fs-body: 17px; --fs-label: 15px; --fs-caption: 12px;
    --hit: 44px; --row-h: 56px; --player-h: 108px;
    --player-inset: calc(var(--sp-2) + env(safe-area-inset-bottom));
  }
  ```

  → ≤820px 时 **11px 档被抬到 12px ✔**（移动端恰好合规），但 12px 档被抬到 15px、13px 档抬到 17px。
  → 该行是**单行块**（声明不落在行首），是为满足 §3.1 的 `grep -nE '^\s*--[a-z0-9-]+\s*:'` 机械核对而刻意写成一行 —— **t19 若要拆行必须同步改门禁**。

- `themes.css`：**不定义任何排版令牌**（仅色值）
- **无 `@media (prefers-color-scheme)` 兜底**（`tokens.css:5` 注释声明，主题由 `index.html` 首帧脚本写 `data-theme`）

---

## 4. 阅读块行宽（measure，汉字数）

计算口径：`汉字数 = 容器内容宽度 ÷ 字号`。汉字按 1em 宽计（中文全角字形）。

| # | 阅读块 | 容器约束 | 字号 | 视口 | 内容宽 | **汉字数** | 判定 |
|---|---|---|---|---|---:|---:|---|
| 1 | 设置页说明 `.set-hint` | 继承 `.settings` `max-width:760px`（`views.css:538`），**自身无 max-width** | `--fs-caption` 11px | 1280 | 760 | **69** | ❌ 超 40 |
| 2 | 设置页说明 `.set-hint` | 同上；≥1600px 时 `max-width:none`（`responsive.css:418`） | 11px | 1920 | 1630 | **148** | ❌ 严重超限 |
| 3 | 设置页分组说明 `.block > .desc` | 同上，**自身无 max-width**（`views.css:844-849`） | `--fs-caption` 11px | 1280 | 760 | **69** | ❌ 超 40 |
| 4 | 设置页分组说明 `.block > .desc` | 同上 | 11px | 1920 | 1630 | **148** | ❌ 严重超限 |
| 5 | 设置页说明（移动端） | `.settings { max-width:none }`（`responsive.css:238`） | 11px | 375 | 359 | 32.6 | ✔ |
| 6 | 歌词行 `.ly-lines > *` | `width: min(620px, 100%)`（`views.css:1204`） | `clamp(17px,1.5vw,24px)` → 19.2px | 1280 | 620 | 32.3 | ✔ |
| 7 | 歌词行 | 同上 | 24px（clamp 上限） | ≥1600 | 620 | 25.8 | ✔ |
| 8 | 歌词行 | 同上 | `16px`（`responsive.css:159`） | 820 | 620 | 38.8 | ✔ 临界 |
| 9 | 歌词行 | 同上 | 16px | 375 | 359 | 22.4 | ✔ 偏窄 |
| 10 | 弹窗正文 `.modal-body` | `.modal-card { max-width:520px }`（`components.css:736-740`）− 2×`--sp-4`(16) | `--fs-body` 13px | 桌面 | 488 | 37.5 | ✔ |
| 11 | 弹窗正文 | 同上 | `--fs-body` 17px（≤820px） | ≤820 | 488 | 28.7 | ✔ |
| 12 | 登录卡 `.login-card` | `max-width: 360px`（`views.css:1279-1284`） | 13px | 任意 | 360 | 27.7 | ✔ |
| 13 | 首页空态 `.home-empty p` | `max-width: 44ch`（`views.css:1608-1609`） | `--fs-body` 13px | — | **待实测** | **估 22–24** | ⚠ 见下 |
| 14 | 状态描述 `.ty-state-desc` | `max-width: 46ch`（`views.css:2794-2796`） | `--fs-body` 13px | — | **待实测** | **估 23–25** | ⚠ 见下 |

**视口内容宽计算依据**（`.view` 容器，`layout.css:248-256`）：
`内容宽 = 视口宽 − --sidebar-w(236, tokens.css:110) − 左 padding --sp-7(32) − 右 padding calc(--sp-7 − 10px)(22)`
→ 1280px：1280 − 236 − 32 − 22 = **990px**；1920px：1920 − 236 − 32 − 22 = **1630px**
→ ≤480px 时 `.view { padding-left/right: var(--sp-2) }`（`responsive.css:211`）= 8px

> ⚠️ **`ch` 单位陷阱（需 t19/t20 浏览器实测确认）**：`ch` 是「0」字形的宽度，在中文系统 UI 字体下约 **0.5–0.55em**，**不是 1 个汉字宽**。因此 `max-width: 44ch` 实际约等于 22–24em ≈ **22–24 汉字**，而非 44 汉字 —— 这两条**偏窄**（低于 25 的舒适下限），与第 1–4 条的**过宽**恰好相反。本报告按 0.5–0.55em 估算，**必须在浏览器中实测 `getComputedStyle(el).width` 后才能定稿**。

**其它 max-width（非阅读块，列出以免误判）**

| 位置 | 声明 | 用途 |
|---|---|---|
| `layout.css:370` | `.p-progress { max-width: 520px }` | 进度条 |
| `components.css:790` | `.toast { max-width: min(420px, calc(100vw - 32px)) }` | Toast（≤32 汉字） |
| `views.css:1083` | `.ly-art { max-width: 420px }` | 封面图 |
| `views.css:2484` | `.lx-order-name { max-width: 12em }` | 单行名称列（省略号） |
| `views.css:1263` | `.ly-foot .ly-bar { width: min(720px, 100%) }` | 进度条 |
| `responsive.css:173` | `.album-head .art { max-width: 120px }` | 封面图 |
| `views.css:118` | `.album-head .art { max-width: 180px }` | 封面图 |

---

## 5. 既有可调项

### 5.1 结论：全站界面字号当前**没有任何有效可调入口**

| 入口 | 位置 | 状态 |
|---|---|---|
| **歌词字号滑块** | `views-settings.js:800-801`（`<input type="range" id="setLyFont" min="14" max="28">`）+ `:1635-1638`（事件） | 🔴 **完全无效**（见 §5.2） |
| 列表密度三档 | `views-settings.js:832-834`（`#setDensitySeg`）+ `:1562-1563` | ✅ 有效，但**只改行高与内边距，不改字号** |
| 强调色 / 主题 / 动效 | `views-settings.js:815-848`（界面 → 外观） | ✅ 有效，与字号无关 |
| 界面字号档位 | — | 🔴 **不存在** |

**密度三档的完整作用域（已独立核实，captain 结论成立）**

- CSS：`tokens.css:348-349`（`--row-h` 38/58px）+ `views.css:2740-2763`
- `views.css:2740-2763` 的全部声明为 `min-height` / `height` / `padding-block`，**0 处 font-size、0 处 line-height**
- JS：`theme.js:45-55`（`DENSITY_LABEL` / `densityMode` / `setDensity`，持久化键 `ty_density`）+ `theme.js:170` 首帧应用
- → **「密度管间距、字号档管字号」的职责边界天然成立，t18 可直接采信**

### 5.2 🔴 P0：`--ly-font` 死变量 —— 歌词字号滑块完全无效

**证据链**

| 环节 | 位置 | 内容 |
|---|---|---|
| 写入 | `core.js:195` | `document.documentElement.style.setProperty('--ly-font', v + 'px')` |
| 首帧调用 | `core.js:197` | `setLyFont(lyFont())` |
| 持久化 | `core.js:190,194` | `store.getItem/setItem('ty_ly_font')`，默认 `17` |
| 导出 | `core.js:523,534` | `lyFont` / `setLyFont` 挂到 `window.TY` |
| UI | `views-settings.js:800-801` | `<span>歌词字号 <em id="setLyFontVal">${lyFont()}px</em></span>` + `<input type="range" id="setLyFont" min="14" max="28">` |
| 事件 | `views-settings.js:1635-1638` | `setLyFont(e.target.value)` + 更新 `#setLyFontVal` 文本 |
| **读取** | — | 🔴 **全仓 `var(--ly-font)` 零命中**（CSS / JS / HTML / sw.js 全扫） |

**实际生效的歌词字号**（与滑块无关）

| 位置 | 声明 | 生效范围 |
|---|---|---|
| `views.css:1213` | `.ly-lines > * { font-size: clamp(17px, 1.5vw, 24px) }` | 桌面 |
| `responsive.css:159` | `.ly-lines > * { font-size: 16px }` | ≤820px |
| `views.css:1100` | `.ly-title { font-size: clamp(20px, 2vw, 26px) }` | 歌词页标题 |

**用户可见后果**：拖动滑块 → localStorage 写入 `ty_ly_font`、标签数字变化 → **歌词字号纹丝不动**。这是一个「看起来能调、实际不能调」的功能性缺陷。

**修法（纯 CSS 接线，captain 已派进 t19）**：把 `views.css:1213` 与 `responsive.css:159` 改为引用 `var(--ly-font, 17px)`，并让 `setLyFont` 的钳位范围与滑块的 `min="14" max="28"` 对齐。

> ⚠️ **附带不一致**：`core.js:193` 钳位为 `Math.max(13, Math.min(30, ...))`，而滑块是 `min="14" max="28"`。两者边界不一致（JS 允许 13–30，UI 只给 14–28）。

### 5.3 🔴 P0：断引用 —— `--ink-3` / `--muted` 从未定义

**全量死变量审计结果**（CSS 定义 89 个变量名，`var()` 引用 88 个变量名）

**断引用（引用了但从未定义，且无 `var()` 回退值）**

| 变量 | 引用处 | 上下文 | 后果 |
|---|---|---|---|
| `--ink-3` | `views-library.js:322` | `<span style="color:var(--ink-3)">${icon('arrow-left')}</span>`（艺人别名行的箭头图标） | 颜色属性在计算值阶段失效 → `color` 变为 `unset` → **继承父色** |
| `--ink-3` | `views-library.js:539` | `<span style="color:var(--ink-3)">${p.trackCount}</span>`（侧栏歌单曲目数） | 同上，**数字失去弱化色，与歌单名同色** |
| `--ink-3` | `views-library.js:540` | `<div style="padding:6px 12px;color:var(--ink-3);font-size:12px">还没有歌单</div>` | 同上，空态文案失去弱化色 |
| `--muted` | `views-online.js:686` | `<span style="color:var(--muted);font-size:12px">未入库</span>` | 同上 |
| `--muted` | `views-online.js:1768` | `<span style="color:var(--muted)">${esc(data.path)}</span>`（目录选择器的当前路径） | 同上 |

- 两者都是 **t3 重构前的旧令牌名**（当前令牌体系是 `--content` / `--content-secondary` / `--content-tertiary`）
- **无一处写了回退值** `var(--ink-3, X)` → 属性整体失效，不是「用默认值」而是「继承父值」
- **静默失效**：不报错、不影响布局，只在视觉上失去弱化层级

**死变量（定义了但从未被 `var()` 引用）**

| 变量 | 定义处 | 说明 |
|---|---|---|
| `--hit-min` | `tokens.css:106`、`:223` | 32px，与 `--hit`（`tokens.css:105`/`:222`，同为 32px）重复；`var(--hit)` 引用 **69 处**，`var(--hit-min)` 引用 **0 处** → **纯冗余，建议删除** |
| `--ly-font` | `core.js:195`（JS 写入） | 见 §5.2 |
| `--x` | `base.css:6`、`components.css:6`、`layout.css:5`、`tokens.css:3` | **误报**：来自文件头注释「本文件是全站唯一允许出现 `--x:` 赋值的位置（§3.1）」 |

### 5.4 断点对字号的影响（`responsive.css:42`，≤820px）

| 令牌 | 桌面 >820px | ≤820px | 变化 |
|---|---:|---:|---|
| `--fs-display` | 26px | 24px | −2 |
| `--fs-title` | 17px | 16px | −1 |
| `--fs-body` | 13px | **17px** | **+4** |
| `--fs-label` | 12px | 15px | +3 |
| `--fs-caption` | 11px | **12px** | +1（**移动端恰好合规**） |
| `--hit` | 32px | 44px | 触达补偿 |
| `--row-h` | 48px | 56px | — |
| `--player-h` | 84px | 108px | — |

> 移动端把正文从 13px 抬到 17px 是**正确方向**，但桌面端 13px + 11px 的组合仍低于舒适下限。

---

## 6. 缩放健壮性

### 6.1 前置：两种「缩放」的机制必须分清

| 类型 | 机制 | 对布局的影响 |
|---|---|---|
| **浏览器缩放**（Ctrl +/-，200%） | 等比缩放 CSS px | 布局本身**完全不变**，但**视口的 CSS px 宽度减半** → 触发更窄的媒体查询 |
| **Windows 125% / 150%** | devicePixelRatio 变化 | CSS px 不变 → **布局完全不变**，只影响位图栅格化与发丝线 |

**推论**：「定高容器裁切」只在「视口变窄 → 文本换行增多」时成立；Windows 缩放不会引起裁切。

### 6.2 定高文本容器逐个核算（200% 缩放，1920 物理 → 960 CSS px）

| 容器 | 位置 | 定高 | `nowrap` | 实际内容 | 结论 |
|---|---|---:|---|---|---|
| `.tracks thead th` | `components.css:286-299` | 32px | **是**（`:298`） | 表头文字 | ✅ **永不换行 → 永不裁切**（correction：captain/designer 的假设在此条**不成立**） |
| `.badge` | `components.css:808-818` | 20px | **是**（`:817`） | 状态徽标 | ✅ 永不裁切 |
| `.modal-head` | `components.css:749-758` | 48px | **否** | `#rootsTitle`「曲库目录」4 字（`index.html:209`）、`#dlgTitle`「提示」2 字（`index.html:220`） | ⚠️ 可换行，但当前**不裁切**（阈值见下） |
| `.drawer-head` | `components.css:623-632` | 52px | **否** | 「播放队列」4 字（`index.html:172`），**静态** | ⚠️ 可换行，但当前**不裁切** |
| `.co-idx` | `views.css:1996-2006` | 20px × 20px | **否** | `${i+1}` 序号（`views-settings.js:56`） | ⚠️ 序号 ≥ 1000 时溢出（见下） |

**`.modal-head` 溢出阈值推算**

- 960 CSS px > 820 → 桌面档 → `--fs-body` = 13px，`--lh-body` = 1.6 → 行盒 **20.8px**
- `.modal-card { max-width: 520px }`（`components.css:740`）→ 卡片 520px
- 标题区宽 = 520 − 左 `--sp-4`(16) − 右 `--sp-2`(8) − gap `--sp-2`(8) − `.icon-btn`(`--hit` 32px) = **456px**
- 48px 可容纳 ⌊48 / 20.8⌋ = **2 行**；单行可放 ⌊456 / 13⌋ = **35 汉字**
- **溢出阈值 = 70 汉字**；当前最长标题 4 字 → **余量 66 汉字，不裁切**
- ⚠️ 但 `.modal-head` **无 `overflow: hidden`** → 一旦超过 70 字，标题会**溢出并与 `.modal-body` 重叠**（不是被裁掉，是压上去）

**`.co-idx` 溢出推算**

- `width: 20px; height: 20px; font-size: 11px`（`views.css:1996-2006`）
- 11px 数字宽约 6px/位：1 位 6px / 2 位 12px / 3 位 18px / **4 位 24px > 20px**
- **溢出阈值 = 序号 ≥ 1000**；首页卡片数量上限需 t19 确认（`homeCardsConfig`）

**结论**：当前**没有任何定高文本容器在 200% 缩放下实际裁切**。designer 定位的三个容器中，`.tracks thead th` 因 `nowrap` 结构上不可能裁切；`.drawer-head` / `.modal-head` 有风险但当前标题长度远低于阈值。

### 6.3 定高图形容器（不裁切，列出以免误判）

| 位置 | 选择器 | 定高 | 内容 |
|---|---|---:|---|
| `components.css:419` | `.row-cover` | 32px | 图片 |
| `components.css:585` | `.play-btn` | 38px | 图标 |
| `layout.css:45` | `.brand-dot` | 28px | 图形 |
| `layout.css:301` | `.p-cover` | 48px | 图片 |
| `views.css:383` | `.o-cover` | 34px | 图片 |
| `views.css:413` | `.pl-cover` | 168px | 图片 |
| `views.css:1037` | `.ly-round` | 44px | 图标按钮 |
| `views.css:1148` | `.ly-skip` | 48px | 图标按钮 |
| `views.css:1166` | `.ly-play` | 64px | 图标按钮 |
| `views.css:1397` | `.hero-ic` | 34px | 图标 |
| `views.css:206` | `.dir .ic` | 30px | 图标 |
| `views.css:1731` | `.lx-sw-dot` | 9px | 开关圆点 |

### 6.4 横向溢出风险（200% 缩放的真问题）

**`.view { overflow-x: hidden }`（`layout.css:252`）会静默吞掉横向溢出**，不产生滚动条。

| 风险点 | 位置 | 推算 |
|---|---|---|
| 艺人别名行 `.ar-row` | `views-library.js:319-324` | `.ar-canon { flex:0 0 30%; min-width:110px }` + `.ar-alias { flex:1; min-width:160px }` + 图标 + `gap:6px`。最小宽 = 110 + 160 + 20 + 12 = **302px**。375px 视口下 `.view` 内容宽 = 375 − 8 − 8 = **359px** → 余量仅 **57px**，再加一个控件即溢出被吞 |
| 表格 `.tracks-wrap` | `components.css:271-277` | `overflow: clip`（`:276`）；`overflow-x: auto` 仅在 ≤1100px 生效（`responsive.css:447-452`）。200% 缩放 1920→960 CSS px 会触发 auto ✔；但 **150% Windows 缩放 + 2560 物理 = 1707 CSS px > 1100** → clip 生效，若表格自然宽度超容器则右侧按钮被裁且无滚动。`table-layout: auto; width: 100%`（`components.css:279-284`）会压缩而非溢出 → **风险低，但 t20 需实测在线结果表（5 列）在 1707px 下的表现** |
| 固定 `min-width` ≥100px | CSS 中 **0 处**；JS 内联 **2 处**（`views-library.js:321` 110px、`:319` 160px） | 见上 |

### 6.5 Windows 125% / 150% 的栅格化风险

**1px 发丝线（88 处 `border: 1px` + 2 处 `height: 1px`）**

| 文件 | `border: 1px` | `height: 1px` |
|---|---:|---:|
| `views.css` | 62 | 1（`views.css:2077` `.acc-dot-name`） |
| `components.css` | 16 | 0 |
| `layout.css` | 5 | 0 |
| `responsive.css` | 4 | 0 |
| `themes.css` | 1 | 0 |
| `base.css` | 0 | 1 |
| **合计** | **88** | **2** |

- DPR 1.25 / 1.5 时，1 CSS px = 1.25 / 1.5 设备 px → 浏览器向下取整到 1 设备 px 或抗锯齿成 2 设备 px
- 结果：**同一条 1px 线在 100% / 125% / 150% 下粗细与锐度不一致**，分隔线在 150% 下可能发虚
- 缓解：`border: 1px` 改用 `0.5px`（DPR≥2 时）不解决 1.25/1.5；更稳的做法是接受现状（这是全站 CSS 的通病），或对关键分隔线改用 `box-shadow: inset 0 1px 0` 之类的整设备像素对齐写法

**位图**：封面 `<img>` 走 `object-fit: cover`（如 `views.css:1091`），浏览器会按 DPR 重新栅格化，**不发虚** ✔。`favicon.svg` 是矢量 ✔。

**`text-size-adjust`：全仓 0 处** ⚠️
- Safari / iOS 横屏下浏览器会自动放大文本（默认 `text-size-adjust: auto`），导致与 Chrome 渲染不一致
- 建议在 `base.css` 的 `html` 或 `body` 上补 `-webkit-text-size-adjust: 100%; text-size-adjust: 100%`

### 6.6 本节限制（必须如实记录）

🔴 **浏览器通道在本会话被禁用**（`windows_computer_use_health` 返回 `WCU_DISABLED_IN_SESSION`）。

因此 §6.2–§6.5 的全部结论为 **静态推算 + 算术核算**，**未做浏览器实测**。以下三项必须在 t20 用真实浏览器验证：

1. 200% 缩放下 `.modal-head` / `.drawer-head` 是否真的不裁切（本报告按 960 CSS px 推算）
2. `.tracks-wrap` 在 1707 CSS px（150% Windows + 2560 物理）下是否横向裁切
3. 1px 发丝线在 125% / 150% 下的实际渲染粗细

---

## 7. 数字排版

### 7.1 两套机制的实际覆盖

**`--font-num`（等宽字体）：16 处引用** —— 位置见 §3.2

**`font-variant-numeric: tabular-nums`：11 处**

| 位置 | 选择器 |
|---|---|
| `base.css:38` | `code, kbd, .num, .mono`（`.num` 在 `base.css:35` 同时有 `--font-num`） |
| `components.css:921` | `.q-item .d, .tracks .idx` |
| `layout.css:413` | `.p-progress span` |
| `views.css:1129` | `.ly-bar span` |
| `views.css:2006` | `.co-idx` |
| `views.css:2141` | `.trash-meta` |
| `views.css:2177` | `.trash-idx` |
| `views.css:2197` | `.bk-when` |
| `views.css:2284` | `.um-date` |
| `views.css:2361` | `.sh-hits` |
| `views.css:2598` | `.up-txt` |
| `views.css:2612` | `.up-item .sz` |
| `views.css:2822` | `.stat b, .ly-bar span, .kv b, .row .k, .pager span` |

### 7.2 交叉覆盖缺口

| 场景 | 位置 | `--font-num` | `tabular-nums` | 对齐是否成立 | 备注 |
|---|---|---|---|---|---|
| 首页歌曲序号 `.hs-idx` | `views.css:1515` | ✅ | ❌ | ✅（等宽字体天然等宽） | — |
| 首页歌曲时长 `.hs-dur` | `views.css:1532,1541` | ✅ | ❌ | ✅（同上） | — |
| 列表序号 `.tracks .idx` | `components.css:349` | ❌ | ✅ | ✅ | 字形走 UI 字体 |
| 队列时长 `.q-item .d` | `components.css:709` | ❌ | ✅ | ✅ | 字形走 UI 字体 |
| 播放条时间 `.p-progress span` | `layout.css:373` | ❌ | ✅ | ✅ | 字形走 UI 字体 |
| `.co-idx` / `.trash-idx` / `.trash-meta` / `.bk-when` / `.um-date` / `.sh-hits` / `.up-txt` / `.up-item .sz` | 见 §7.1 | ❌ | ✅ | ✅ | 字形走 UI 字体 |
| 格式角标 `.fmt` | `views.css:361` | ✅ | ❌ | —（非列对齐） | 死规则 |
| 洛雪序号 `.lx-order-no` | `views.css:2474` | ✅ | ❌ | —（单个数字） | — |

**结论**

- ✅ **数字对齐在所有场景下都成立**（`tabular-nums` 与等宽字体任一即可保证）
- ⚠️ **字形风格不统一**：11 处走 UI 字体（`tabular-nums`），16 处走等宽字体（`--font-num`）→ 同屏可能出现两种数字字形（如播放条时间用 UI 字体、歌词页时间用 UI 字体、而 `.hs-dur` 用等宽字体）
- 建议 t18 统一：要么全站数字一律 `--font-num`（视觉更「数据感」），要么一律 `tabular-nums`（视觉更克制）

### 7.3 🔴 数字溢出：播放条时间列宽不足

**证据链**

| 环节 | 位置 | 内容 |
|---|---|---|
| 时长格式化 | `core.js:125-129` | `fmtDur(sec)`：≥60 分钟返回 `${h}:${mm}:${ss}`（**7–8 字符**），否则 `${m}:${ss}`（4–5 字符） |
| 使用点 | `lyrics.js:63`、`player.js:325` | `$('#curTime').textContent = fmtDur(audio.currentTime)` |
| 列宽 | `layout.css:366` | `.p-progress { grid-template-columns: 42px minmax(0, 1fr) 42px }` |
| 窄屏列宽 | `responsive.css:210` | ≤480px：`grid-template-columns: 34px minmax(0, 1fr) 34px` |
| 字号 | `layout.css:374` | `.p-progress span { font-size: var(--fs-caption) }` = 11px |
| 溢出处理 | `layout.css:373-377` | **无 `overflow` / `text-overflow` / `white-space`** |

**推算**

- 11px 数字约 6.1px/字符（`tabular-nums`）：`1:23:45` ≈ 7 × 6.1 = **42.7px > 42px**
- ≤480px 时列宽 34px：`1:23:45` 42.7px **> 34px**，溢出 8.7px
- 后果：时长 ≥ 1 小时的曲目，**时间文字会压到进度条上**（无省略号、无裁切，直接重叠）

**修法**：列宽改 `max-content` 或 `minmax(52px, max-content)`，或给 `span` 加 `white-space: nowrap` + 列宽按 `ch` 计算。

---

## 8. 缺口清单（P0 / P1 / P2）

### P0 —— 阻断级（功能失效或合规红线）

#### P0-1 `歌词字号` 滑块完全无效（死变量 `--ly-font`）

- **现状证据**：`core.js:195` 写 `--ly-font`，全仓 `var(--ly-font)` **零读取**；实际字号是 `views.css:1213 clamp(17px,1.5vw,24px)` 与 `responsive.css:159 16px`；UI 在 `views-settings.js:800-801,1635-1638`
- **建议改法**：`views.css:1213` → `font-size: var(--ly-font, clamp(17px, 1.5vw, 24px))`；`responsive.css:159` → `font-size: var(--ly-font, 16px)`；同时把 `core.js:193` 钳位从 `13–30` 改为 `14–28` 与滑块对齐
- **验收方式**：浏览器中拖动滑块到 28px → 歌词行 `getComputedStyle(...).fontSize` 从 17px 变为 28px；刷新后仍为 28px；拖到 14px 变为 14px
- **注意**：`--ly-font` 是 JS 写在 `<html>` 上的内联属性，`responsive.css:159` 的 16px 若写在媒体查询里会**覆盖** `html` 内联？不会 —— 内联 style 优先级高于样式表，所以 `var(--ly-font)` 一旦有值就会赢。**但这意味着滑块在移动端也会覆盖 16px**，需 t18 明确移动端是否允许 14–28 全域

#### P0-2 断引用 `--ink-3` / `--muted` 导致 5 处颜色静默失效

- **现状证据**：`views-library.js:322,534,535`（`--ink-3`）、`views-online.js:686,1768`（`--muted`）；全仓无定义、无回退值
- **建议改法**：替换为当前令牌 `--content-tertiary`（或 t18 指定的弱化色令牌），并加 `var(X, fallback)` 防御
- **验收方式**：浏览器中 `getComputedStyle(el).color` 在这 5 处应等于弱化色而非父色；侧栏歌单曲目数应明显弱于歌单名
- **门禁建议**：新增「JS 内联 `var(--x)` 必须能在 CSS 中找到定义」的静态门禁，防止同类问题复发

#### P0-3 `--fs-caption: 11px` 低于 12px 下限，影响 85 处

- **现状证据**：`tokens.css:79`（浅）/ `:199`（深）；85 处 `var(--fs-caption)` 引用；承担表头 / 说明 / 序号 / 时间戳 / 徽标等主力角色
- **建议改法**：t18 的 `small` 档保持 11px（现状回归基线），`normal` 档（新默认）抬到 **12px**，`large` 档 13px
- **验收方式**：切换到 `normal` 档后，全站无任何元素 `getComputedStyle(...).fontSize < 12px`（图标字形与 `font-size:0` 豁免，见 §1.3）

#### P0-4 9 处 sub-12px 文本字面量

- **现状证据**：见 §1.3 表格中的「文本」类 9 处（`components.css:462` 10px、`:538` **9px**、`:655` 10px、`views.css:364` **9px**、`:374` 10px、`:1139` 10px、`:2005` 11px、`:2176` 11px、`:2538` 11px、`:2560` 10px）
- **建议改法**：`normal` / `large` 档下全部抬到 ≥12px；`small` 档保留现状（回归基线）。其中 `components.css:655` / `views.css:364` / `views.css:2560` 三处是**死规则**，建议直接删除而非改值
- **验收方式**：同 P0-3

### P1 —— 重要（体验或规范偏差）

#### P1-1 设置页说明文字行宽严重超标（148 汉字）

- **现状证据**：`.set-hint`（`views.css:739-744`）与 `.block > .desc`（`views.css:844-849`）**均无 `max-width`**；继承 `.settings { max-width: 760px }`（`views.css:538`）；≥1600px 时 `responsive.css:418` 改为 `none` → 1920px 视口下内容宽 1630px → **148 汉字**
- **建议改法**：给这两个选择器加 `max-width: 40em`（按字号自适应，11px 时 440px ≈ 40 汉字），或统一加 `max-width: min(40em, 100%)`
- **验收方式**：1920px 视口下 `.set-hint` 的 `getComputedStyle(...).width` ≤ 440px；行内汉字数 ≤ 40
- **注意**：不要用 `ch` 单位（见 P1-2）

#### P1-2 `ch` 单位在中文下实际只有约 22–24 汉字（偏窄）

- **现状证据**：`views.css:1609` `.home-empty p { max-width: 44ch }`、`views.css:2796` `.ty-state-desc { max-width: 46ch }`
- **问题**：`ch` = 「0」字形宽 ≈ 0.5–0.55em，**不是 1 汉字宽** → 44ch ≈ 22–24 汉字，低于 25 的舒适下限
- **建议改法**：改为 `max-width: 26em`（≈26 汉字）或 `max-width: 640px`（13px 时 49 汉字，需再收）
- **验收方式**：浏览器实测 `getComputedStyle(el).width` 与实际换行位置，确认单行 25–40 汉字
- **🔴 本条为估算值，必须在浏览器中实测后才能定稿**

#### P1-3 JS 内联 `font-size:12px` 不跟随字号档位

- **现状证据**：`views-library.js:537,535`、`views-online.js:686`
- **建议改法**：改为 `font-size: var(--fs-caption)`（12px 档起）或 `var(--fs-label)`
- **验收方式**：切换字号档位后这 3 处文字同步变化

#### P1-4 播放条时间列宽不足，长曲目时间溢出

- **现状证据**：见 §7.3（`layout.css:366` 42px / `responsive.css:210` 34px vs `core.js:128` 的 `h:mm:ss` 42.7px）
- **建议改法**：`grid-template-columns: max-content minmax(0, 1fr) max-content`（并给 `span` 加 `white-space: nowrap`）
- **验收方式**：播放一首 ≥60 分钟的音频（或把 `audio.currentTime` 设为 3700），`#curTime` 不与进度条重叠；≤480px 视口同样成立

#### P1-5 全站界面字号无任何可调入口

- **现状证据**：设置页「界面 → 外观」（`views-settings.js:812-860`）只有主题 / 强调色 / 密度 / 动效 / 首页卡片，**无字号控件**；唯一相关的「歌词字号」是坏的（P0-1）
- **建议改法**：t18 的 `ty_fontsize`（small / normal / large）落地为设置页三档分段控件，持久化键 `ty_fontsize`，缺省与非法值回落 `normal`
- **验收方式**：设置页出现字号三档；切换后全站 `--fs-*` 令牌值变化并持久化；刷新后保持

#### P1-6 `--font-display` 在 Windows 上中文回退到泛型 `serif`

- **现状证据**：`tokens.css:67`/`:188` 的栈中，5 个 CJK 字体名全是 macOS 或需安装；`Georgia` / `Times New Roman` 无 CJK 字形 → 中文落到第 8 级 `serif` → SimSun
- **建议改法**：在 `"STSong"` 之后、`Georgia` 之前补 `"SimSun", "NSimSun", "Cambria"`
- **验收方式**：Windows 上 `document.fonts.check('13px "SimSun"')` 为 true；标题中文实际渲染字体为 SimSun 而非浏览器默认

#### P1-7 `--font-num` 栈无 CJK 字体，含中文的选择器会混排不协调

- **现状证据**：`tokens.css:71-72`；使用点 `views.css:608,620,808,1806,1838,1653` 可能含中文
- **建议改法**：在 `Consolas` 之后补 `"Microsoft YaHei UI"`，或对这些选择器改用 `--font-ui` + `tabular-nums`
- **验收方式**：设置页「系统信息」等含中文的等宽区域，中文与数字字体协调

### P2 —— 建议（一致性 / 清洁度）

#### P2-1 `font-weight: 650` 跨平台字重不一致

- **现状证据**：`views.css:1101`（`.ly-title`）、`:1222`（`.ly-lines p.on`）、`:2790`（`.ty-state-title`）
- **建议改法**：统一到 `600` 或 `700`
- **验收方式**：Win10 与 Win11 上同一元素 `getComputedStyle(...).fontWeight` 归一化后一致

#### P2-2 排版令牌在浅/深两块重复定义

- **现状证据**：§3.4 表格（字体 6 行 + 字号 5 + 行高 3 + 字距 3 + 间距 8 + 尺寸 5，值逐一相同）
- **建议改法**：抽到 `:root` 定义一次，两个主题块只覆盖色值
- **验收方式**：门禁 `grep -nE '^\s*--[a-z0-9-]+\s*:' tokens.css` 核对令牌定义位置；浅/深两块不再出现排版令牌
- **注意**：深色块比浅色块少 2 行注释，**改行号时必须同步核对引用点**

#### P2-3 `--hit-min` 是纯冗余死变量

- **现状证据**：`tokens.css:106`、`:223`（32px），与 `--hit`（`:105`、`:222`，32px）同值；`var(--hit)` 69 处、`var(--hit-min)` **0 处**
- **建议改法**：删除 `--hit-min`
- **验收方式**：全仓 `var(--hit-min)` 零命中；门禁变量表同步

#### P2-4 三处死 CSS 规则（sub-12px）

- **现状证据**：`components.css:649-657` `.drawer-foot kbd`（10px，全仓无 `<kbd>`）、`views.css:361-372` `.fmt`（9px，精确类名 0 命中）、`views.css:2553-2566` `.meta-lx`（10px + `line-height: 14px` 绝对值，精确类名 0 命中）
- **建议改法**：删除（若 t19 复用需先确认）
- **验收方式**：全仓 `class="… fmt …"` / `meta-lx` / `<kbd` 零命中

#### P2-5 图标按钮上的 sub-12px font-size 是死声明

- **现状证据**：`layout.css:100`（`.nav-item .ico` 11px）、`views.css:1554`（`.hs-play` 10px）、`:2025`（`.co-mv` 11px）、`:2402`（`.alt-play` 11px）—— 全部只含 SVG，尺寸由 `--ico-sm/md/lg` 决定
- **建议改法**：删除这些 font-size 声明（图标尺寸已有 token 控制）
- **验收方式**：删除后图标渲染尺寸不变

#### P2-6 数字字形风格不统一（11 处 UI 字体 vs 16 处等宽）

- **现状证据**：见 §7.2 交叉覆盖表
- **建议改法**：t18 统一为「全站数字一律 `--font-num`」或「一律 `tabular-nums`」
- **验收方式**：同屏不再出现两种数字字形

#### P2-7 未设置 `text-size-adjust`

- **现状证据**：全仓 0 处
- **建议改法**：`base.css` 的 `html` 上补 `-webkit-text-size-adjust: 100%; text-size-adjust: 100%`
- **验收方式**：iOS Safari 横屏下正文字号不自动放大

#### P2-8 1px 发丝线在 125% / 150% DPR 下粗细不一致

- **现状证据**：88 处 `border: 1px` + 2 处 `height: 1px`（见 §6.5）
- **建议改法**：接受现状（全站通病）；若要修，关键分隔线改用整设备像素对齐写法
- **验收方式**：125% / 150% 下截图对比分隔线锐度

#### P2-9 `--font-num` 栈中 `"PingFang SC"` 对 Windows 无意义

- **现状证据**：`tokens.css:72` / `:193`
- **建议改法**：删除或替换为 `"Microsoft YaHei UI"`
- **验收方式**：栈中每个字体名在至少一个目标平台可用

---

## 9. 复算命令（Windows PowerShell，只读）

### 9.1 字号声明总数与分类

```powershell
$web = 'D:\Documents\飞牛音乐\tingyu\web'
$all = @()
foreach ($f in (Get-ChildItem "$web\css" -File -Filter *.css) + (Get-Item "$web\style.css") + (Get-Item "$web\index.html")) {
  $c = Get-Content $f.FullName; $n = 0
  foreach ($l in $c) { $n++
    foreach ($m in [regex]::Matches($l, 'font-size:\s*([^;]+);')) {
      $all += [pscustomobject]@{ File=$f.Name; Line=$n; Val=$m.Groups[1].Value.Trim() } } }
}
"总数 = $($all.Count)"
"var(--fs-*) = " + @($all | ? { $_.Val -like 'var(--fs-*' }).Count
"纯 px      = " + @($all | ? { $_.Val -match '^\d+(\.\d+)?px$' }).Count
"clamp()    = " + @($all | ? { $_.Val -like 'clamp(*' }).Count
"0          = " + @($all | ? { $_.Val -eq '0' }).Count
"其他单位   = " + @($all | ? { $_.Val -notmatch '^(var\(--fs-|\d+(\.\d+)?px$|clamp\(|0$)' }).Count
$all | ? { $_.Val -like 'var(--fs-*' } | Group-Object Val | Sort-Object Count -Descending | % { "  $($_.Name)  $($_.Count)" }
```

**预期输出**：`总数 = 204` / `var(--fs-*) = 153` / `纯 px = 48` / `clamp() = 2` / `0 = 1` / `其他单位 = 0`；var 分布 `caption 85 / label 35 / body 24 / title 6 / display 3`

**等价 grep（注意必须带 `c` 才能抓到 clamp）**

```bash
grep -nE 'font-size:\s*[0-9c]' tingyu/web/css/*.css tingyu/web/style.css | wc -l   # = 51
grep -nE 'font-size:\s*[0-9]'  tingyu/web/css/*.css tingyu/web/style.css | wc -l   # = 49  ← 漏 2 处 clamp
```

### 9.2 死变量 / 断引用全量审计

```powershell
$web = 'D:\Documents\飞牛音乐\tingyu\web'
$defs = @{}; $refs = @{}
$files = @(Get-ChildItem "$web\css" -File -Filter *.css) + @(Get-Item "$web\style.css") + @(Get-Item "$web\index.html") + @(Get-ChildItem "$web\js" -File -Filter *.js)
foreach ($f in $files) {
  $c = Get-Content $f.FullName; $n = 0
  foreach ($l in $c) { $n++
    foreach ($m in [regex]::Matches($l, '(?<![-\w])(--[a-zA-Z0-9_-]+)\s*:')) {
      $k=$m.Groups[1].Value; if (-not $defs.ContainsKey($k)) { $defs[$k]=@() }
      $defs[$k] += "$($f.Name):$n" }
    foreach ($m in [regex]::Matches($l, 'var\(\s*(--[a-zA-Z0-9_-]+)')) {
      $k=$m.Groups[1].Value; if (-not $refs.ContainsKey($k)) { $refs[$k]=@() }
      $refs[$k] += "$($f.Name):$n" }
    foreach ($m in [regex]::Matches($l, "setProperty\(\s*'(--[a-zA-Z0-9_-]+)'")) {
      $k=$m.Groups[1].Value; if (-not $defs.ContainsKey($k)) { $defs[$k]=@() }
      $defs[$k] += "$($f.Name):$n [JS写入]" } } }
"定义变量数 = $($defs.Count)   引用变量数 = $($refs.Count)"
"--- 断引用 ---"; $refs.Keys | ? { -not $defs.ContainsKey($_) } | Sort-Object | % { "  $_  ($($refs[$_].Count) 处): $($refs[$_] -join ', ')" }
"--- 死变量 ---"; $defs.Keys | ? { -not $refs.ContainsKey($_) } | Sort-Object | % { "  $_  ($($defs[$_].Count) 处): $($defs[$_] -join ', ')" }
```

**预期输出**：`定义变量数 = 89   引用变量数 = 88`；断引用 `--ink-3`（3 处）、`--muted`（2 处）；死变量 `--hit-min`（2 处）、`--ly-font`（1 处，JS 写入）、`--x`（5 处，**注释误报**）

### 9.3 `--ly-font` 零读取确认

```bash
grep -rn 'var(--ly-font)' tingyu/web/ ; echo "exit=$?"   # 期望 exit=1（零命中）
grep -rn -- '--ly-font' tingyu/web/                       # 期望只有 core.js:195 一行
```

### 9.4 排版属性分布

```powershell
$web = 'D:\Documents\飞牛音乐\tingyu\web'
function Get-Prop($prop) {
  $rows = @()
  foreach ($f in (Get-ChildItem "$web\css" -File -Filter *.css) + (Get-Item "$web\style.css")) {
    $c = Get-Content $f.FullName; $n = 0; $sel = ''
    foreach ($l in $c) { $n++
      if ($l -match '^([^{}]+)\{') { $sel = $Matches[1].Trim() }
      foreach ($m in [regex]::Matches($l, ($prop + '\s*:\s*([^;]+);'))) {
        $rows += [pscustomobject]@{ File=$f.Name; Line=$n; Val=$m.Groups[1].Value.Trim(); Sel=$sel } } } }
  return $rows }
foreach ($p in @('line-height','letter-spacing','font-weight')) {
  $r = Get-Prop $p; "===== $p : $($r.Count) 处 ====="
  $r | Group-Object Val | Sort-Object Count -Descending | % { "  {0,-24} {1,3}" -f $_.Name, $_.Count } }
"===== line-height 绝对 px ====="
Get-Prop 'line-height' | ? { $_.Val -match 'px$' } | % { "  $($_.File):$($_.Line)  $($_.Val)  sel=$($_.Sel)" }
```

**预期输出**：`line-height` 74 处（`1` ×17、`var(--lh-caption)` ×12、`var(--lh-body)` ×10、`var(--lh-tight)` ×9、`1.4` ×5、`1.5` ×5、`1.3` ×4、`1.35` ×4、`1.45` ×4、`1.25` ×2、`1.6` ×1、`14px` ×1）；`letter-spacing` 20 处全部 em；`font-weight` 58 处（600×39 / 500×11 / 400×3 / **650×3** / 700×2）；绝对 px 行高**仅 `views.css:2563 .meta-lx`**

### 9.5 定高容器 nowrap 判定

```powershell
$web = 'D:\Documents\飞牛音乐\tingyu\web\css'
foreach ($r in @(@('components.css',289,'.tracks thead th',32), @('components.css',629,'.drawer-head',52),
                 @('components.css',755,'.modal-head',48), @('components.css',811,'.badge',20),
                 @('views.css',2001,'.co-idx',20))) {
  $c = Get-Content (Join-Path $web $r[0]); $e = $r[1]
  while ($e -lt $c.Count -and $c[$e] -notmatch '\}') { $e++ }
  $body = ($c[($r[1]-1)..$e] -join ' ')
  $nw = if ($body -match 'white-space:\s*nowrap') { 'nowrap=是 → 永不换行' } else { 'nowrap=否 → 可换行' }
  "{0}:{1}  {2,-22} h={3}px  {4}" -f $r[0], $r[1], $r[2], $r[3], $nw }
```

**预期输出**：`components.css:289 .tracks thead th` nowrap=是；`:629 .drawer-head` 否；`:755 .modal-head` 否；`:811 .badge` 是；`views.css:2001 .co-idx` 否

### 9.6 密度规则不碰字号确认

```bash
sed -n '2740,2763p' tingyu/web/css/views.css | grep -cE 'font-size|line-height'   # 期望 0
```

### 9.7 1px 发丝线计数

```powershell
foreach ($f in Get-ChildItem 'D:\Documents\飞牛音乐\tingyu\web\css' -File -Filter *.css) {
  $c = Get-Content $f.FullName
  "{0,-18} border-1px={1,3}  height:1px={2,2}" -f $f.Name,
    ($c | Select-String 'border[^;]*:\s*1px').Count, ($c | Select-String 'height:\s*1px').Count }
```

**预期输出**：views 62/1、components 16/0、layout 5/0、responsive 4/0、themes 1/0、base 0/1、tokens 0/0 → **合计 88 / 2**

---

## 10. 与 t18 / t19 / t20 的交接

### 给 t18（排版规范）

1. `small` = 现状回归基线（`--fs-caption` 保持 11px），`normal` = 新默认（`--fs-caption` 12px），`large` = 舒适档（13px）—— 与 designer 已定口径一致
2. **新增令牌**：`ty_fontsize` 持久化键、缺省与非法值回落 `normal`
3. **删除**：`.meta-lx` / `.fmt` / `.drawer-foot kbd` 三条死规则；`--hit-min` 死变量；4 处图标按钮上的死 font-size
4. **必须实测后定稿**：P1-2 的 `ch` 单位实际宽度（44ch / 46ch 到底等于多少汉字）
5. **行宽上限建议用 `em` 不用 `ch`**：中文场景下 `ch` ≈ 0.5em，会导致行宽只有预期的一半

### 给 t19（施工）

1. **P0-1 接线**：`views.css:1213` + `responsive.css:159` 改引用 `var(--ly-font, …)`；`core.js:193` 钳位对齐滑块 14–28
2. **P0-2 断引用**：5 处 `--ink-3` / `--muted` 替换为现行令牌
3. **P1-4 时间列宽**：`layout.css:366` + `responsive.css:210` 改 `max-content`
4. **P2-2 令牌合并**：排版令牌抽到 `:root`；**深色块比浅色块少 2 行注释，改动时必须同步核对所有引用行号**
5. **门禁注意**：`responsive.css:42` 是刻意写成的**单行块**（为满足 §3.1 的 `grep -nE '^\s*--[a-z0-9-]+\s*:'` 机械核对），**拆行会触发门禁红**

### 给 t20（验收）

必须用真实浏览器验证（本报告 §6 全部为静态推算，浏览器通道被禁用）：

1. 200% 缩放（1920 物理 → 960 CSS px）：`.modal-head` / `.drawer-head` 是否裁切
2. 150% Windows + 2560 物理（1707 CSS px）：`.tracks-wrap` 是否横向裁切
3. `ch` 单位实际宽度：`.home-empty p` / `.ty-state-desc` 的 `getComputedStyle().width` 与实际汉字数
4. 1px 发丝线在 125% / 150% 下的渲染粗细
5. P0-1 滑块接线后歌词字号是否真的跟随
6. P0-3 / P0-4 落地后：全站 `getComputedStyle(el).fontSize < 12px` 的元素清单（图标字形与 `font-size:0` 豁免）
