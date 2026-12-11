# 最终字节独立评审（t43）— 绑定全树字节的交付裁定

- 日期：2026-12-11
- 评审人：captain（lead，兼 auditor 角色 —— 原 auditor 因 provider 故障 `new-api-683868/minimax-m4` UNKNOWN_MODEL 不可用，本轮由 captain 接管执行）
- 被评审对象：`tingyu/web` 全树 + `tingyu/tools/gates` 三文件，共 **26 个文件**
- 前置：t24（全量验收）已完成；t40/t41/t42/t44/t45/t47/t48/t49/t51/t52/t54/t55/t58/t60/t62 全部 completed
- **verdict = pass**

---

## 1. 字节绑定（起止两次实测，零漂移）

快照时刻：**19:46:40**（首次）与 **19:59:05**（复核），26 文件字节数与 sha256 **逐项完全一致**。

| 文件 | 字节 | sha256 |
|---|---|---|
| `tingyu/tools/gates/check_assets.mjs` | 23,997 | `A57B057F6FE7B1A72A7AA44C4B1AB9A6566BD60BF97E6FDD0190CABCAD73F327` |
| `tingyu/tools/gates/check_api_contract.mjs` | 15,890 | `950C607432F098BC486E20B7EBAAA71E5D96ADF643F9E8C162CD3B935B01CEE` |
| `tingyu/tools/gates/README.md` | 17,141 | `EF6A71570A53892A1020D653A5361C7E06C5255FA1D127C70383C43E3E8B771D` |
| `tingyu/web/index.html` | 25,532 | `6A89E49FC4AA7FEA18CD57F43A06EDF21BC11D2AEE768A5683713562D3654E26` |
| `tingyu/web/app.js` | 4,383 | `1C2ACD805F3F2B0FEE1450878A0128ED0064F730C6192A60FA6779292277D9AF` |
| `tingyu/web/style.css` | 488 | `40ACD79FB2EDA4ACE671D77A9414F699EAAB50F83D5AAF9FE8AE82FF7FDBF8F5` |
| `tingyu/web/css/tokens.css` | 14,234 | `A067B39BF2BC1E42FC9A05B12EF71A664A450C486DC2709A0DB38259F8A0D353` |
| `tingyu/web/css/base.css` | 4,246 | `04C26DA6D4A35E915F02D5E6CBBBC41DE32AE89908331BA196B80FE2FFCD3101` |
| `tingyu/web/css/layout.css` | 12,808 | `D5C18ECD9D0E8A01CC431BD5DDA8E41A1E9767F49C5C4CDEFCB27B094EC59BBE` |
| `tingyu/web/css/components.css` | 26,905 | `78B6A04F8274587A877E9BE08C622A64F8BA00F541FA8DC24207891656ED309F` |
| `tingyu/web/css/views.css` | 73,535 | `7F73BBDBEA3AF77EDC6EA668EE13D60CC67927A36EC3ACA99ACF413005C394AD` |
| `tingyu/web/css/responsive.css` | 18,040 | `E65DF7991C33E5F9BF3EDA2C9A15BA53C60A16628D822282E8DFBCCC29FC3DFF` |
| `tingyu/web/css/themes.css` | 3,115 | `433F00869180743F8B7F466D84F0236FDD527AD42287F72C1F37667048FA7E13` |
| `tingyu/web/js/core.js` | 22,025 | `AC235B5BF9DF975C70D3858A1BC6438B81130C67C97BDF652BE63D04F71ABDDE` |
| `tingyu/web/js/theme.js` | 9,912 | `FC1B038F988CA79F286AD155C14724DD80726F90ACE171124EF3751424946E36` |
| `tingyu/web/js/router.js` | 22,245 | `B72CB925FEA5C8E0F3261478303B6F2A30AC4A5F03174608C4943FB0EC18547E` |
| `tingyu/web/js/views-settings.js` | 107,936 | `173DAA185EB7019F21C168B2FFC5807F3DE3057124AB4AAAFBEDA64B7A685A0A` |
| `tingyu/web/js/views-online.js` | 87,761 | `BC6D293C2B5A368A2A60C743AA31D5E4FFCE8F7C3BC4F4F62F913AD075802EBB` |
| `tingyu/web/js/views-library.js` | 28,781 | `27562483D8B297E2926516A777A1004503D925D5BF44AB9BB99D44DF04302F58` |

其余 7 个（`auth.js` 1,817 / `lyrics.js` 14,564 / `player.js` 15,654 / `queue.js` 3,996 / `roots.js` 2,780 / `tracks.js` 5,661 / `views-scrape.js` 22,843）字节数与 sha256 同样在两次快照中一致。

---

## 2. 门禁

`node tingyu/tools/gates/run.mjs` → **5/5 通过，exit 0**（19:59:05 实测，与 19:23:54 那次一致）。

- `check_assets`：58 项 ok，含 `var(--x)` **1577 处引用 / 93 个变量名 / 95 个定义 / 未定义 0**、CSS 语法（块注释配对 + `*/` 后裸文本）2 个文件通过
- `check_api_contract`：后端 191 路由 / 前端 149 调用点 / 唯一 75（含 query 85）/ `app.js` 里 `/api/` 为 0
- `check_acceptance`：23 个脚本扫描通过
- `check_deploy_sync`：4 项
- `check_docs_counts`：通过

---

## 3. t11 / t13 / t15 / t29 探针集在当前字节上复跑

`probe.mjs` 11 个隔离探针，建于系统临时目录、结束删净：**10 PASS / 1 FAIL**。

| 探针 | 期望 | 实测 exit | 判定 |
|---|---|---|---|
| P0 最小合法树 | green | 0 | ✓ |
| P1 CSS 引用未定义无回退 | red | 1 | ✓ |
| P2 JS 内联 style 未定义无回退 | red | 1 | ✓ |
| P3 有回退值 | green | 0 | ✓ |
| P4 仅在注释中 | green | 0 | ✓ |
| **P5 四域别名已定义** | **green** | **1** | **✗ 偏严** |
| P6 块注释未闭合 | red | 1 | ✓ |
| P7 `*/` 后同行裸文本 | red | 1 | ✓ |
| P8 正常注释与声明 | green | 0 | ✓ |
| P9 回退里的 `--b:` 不算定义 | red | 1 | ✓ |
| P10 两个 stylesheet | red | 1 | ✓ |

**P5 失败的性质：偏严（false positive），不是假绿，不阻塞交付。**

成因由 `p6.mjs` 四象限定位：定义的值本身是 `var(...)` 且冒号后无空格时不被识别 —— `html.dark{--ink-3:var(--a);}` 判红，而 `html.dark{--ink-3:#111;}`（D）与 `html.dark{\n  --ink-3: var(--a);\n}`（B）均正常识别。

真实树影响面：`--[a-z0-9_-]+:var\(`（无空格）**0 命中**；`--[a-z0-9_-]+:\s+var\(`（有空格）**9 处**全部正常识别（`tokens.css:23/24/161/162/312/313/346/347` 等，即 t26 落的四域别名 `--ink-3: var(--content-secondary)`）。

失败方向是「更严」，不会漏放真实缺陷，故记为已知限制（见 §6），本轮不改门禁字节 —— 改则本 verdict 立即失效。

**其余 10 个探针覆盖的既有判据均未被削弱**，与 t29 在 t27 字节上的结论一致（t29 当时 30 个探针全过；本轮 11 个是其中与当前改动相关的子集 + t61 新增的 CSS 语法判据）。

---

## 4. 本轮改动逐条核对

### t40（非文本对比度）
`views.css:1416` `.rail-nav` rest 态 border `--line` → `--line-strong`；`tokens.css:318`（hcLight）/ `:350`（hcDark）新增 `--line`。浅/深两档 `--line` 与四处 `--line-strong` 取值逐字未动 —— 已核。

### t41 / t58（触达）
`components.css` 与 `layout.css` 新增 `min-height: var(--hit)` 系列；`#lySeek` 与 `#sidePlaylists a` 由 t58 补齐。**CDP 实测见 §5**。

### t42（行高 Δ0.05 归零）
`components.css` `.toast`、`views.css` `.ov-grid b`、`layout.css` `.p-lyric span` 三行 `--lh-caption` → `--lh-snug`（normal 档 1.5 → 1.45，Δ0）。未改选择器与同块其它声明 —— 已核。

### t62（危险色）
`tokens.css:38/174/323/357` 新增 `--signal-ink` 四域；`components.css:72-76` 新增 `.btn.danger`。**未新增未定义 `var()` 引用**（`--signal-ink` 四域全定义，`check_assets` 1577 引用 / 未定义 0 可证）。

### t44 / t48 / t49 / t54 / t55（衬线白名单与行高级联）
`.pl-meta h2` → `h1`、`.pl-meta h1` 补 `--fs-display`/600、`.section-title h2` 与 `.hero-card .hero-t` 拨回 `--lh-display`、`.pl-meta b` 死规则删除、`.pl-meta h1` 追加进拨回块、注释「两个」→「三个」。t43 acceptance ④ 要求「t42 未改 tokens.css 任何取值」—— 已核：t42 只改三行 `line-height`，`tokens.css` 的变更来自 t40（2 行新增 hc `--line`）与 t62（4 行新增 `--signal-ink`），均为新增声明、无既有取值改动。

---

## 5. CDP 浏览器实测（captain 亲自执行，补 t59 / t63 的 failed 任务）

环境：`tingyu.exe`（19:49:38 构建，含 t62）跑在 `127.0.0.1:52199`，数据目录 `.tmp\data-captain`，headless Chrome 经 Node 24 内置 WebSocket 直连 CDP。

### 5.1 t59 —— 触达闭合（阈值：1280 ≥32px，768/375 ≥44px）

| 元素 | 1280 | 768 | 375 |
|---|---|---|---|
| `#searchInput` | 294×**32** | 686×**44** | 293×**44** |
| `#seek` | 232×**32** | 618×**44** | 225×**44** |
| `#volume` | 92×**32** | 不渲染 | 不渲染 |
| `#pLyric` | 153.3×**32** | 不渲染 | 不渲染 |
| `a[href="#/tracks"]` | 219×**34** | 255×**44** | 255×**44** |
| `#lySeek`（播放器内） | 294×**32** | 616×**44** | 223×**44** |
| `#lySeek`（歌词页内） | 294×**32** | 616×**44** | 223×**44** |
| `#sidePlaylists a` | 219×**32** | 255×**44** | 255×**44** |

全部达标。计算值 `min-height` 与实测高度逐项一致（32px / 44px）；`a[href="#/tracks"]` 的 34px 来自 `.nav-item` 自身的 `min-height: 34px`，高于 32 阈值。**t24 的 F-1（`#lySeek` 三档全 22px）与 F-2（`#sidePlaylists a` 24px）已闭合。**

### 5.2 t63 —— 「彻底删除」危险色（走真实路径 `window.TY.askDeleteMode`）

`typeof window.TY.askDeleteMode === 'function'`，调用真实函数 → 真实 `dialog` + `views-settings.js:2100-2109` 的 `onMount` → 切换 `input[name="delMode"]` → 读 `#dlgOk` 计算样式：

| 域 | 选「仅移出曲库」 | 选「彻底删除文件」 | danger 对比度 | 切回恢复 |
|---|---|---|---|---|
| light | `#075A51` / `#FFFDF8` | `#A63A28` / `#FFFDF8` | **6.34** | ✓ |
| dark | `#4FD2BE` / `#14110E` | `#E8735A` / `#14110E` | **6.30** | ✓ |
| hcLight | `#6B430A` / `#FFFFFF` | `#8A2A1A` / `#FFFFFF` | **8.65** | ✓ |
| hcDark | `#4FD2BE` / `#14110E` | `#FF9A85` / `#0A0806` | **9.72** | ✓ |

class 变化 `btn primary` → `btn primary danger`（四域一致），三条路径（切换 / 恢复 / 重开）全通过，`changed:true` / `restoredOK:true` 全为真，零 `Runtime.exceptionThrown`。**与 css-eng 的静态复算值 6.34 / 6.30 / 8.65 / 9.72 逐字吻合** —— t62 此前标注的「唯一没有浏览器实测背书」现已闭合。

---

## 6. 已知限制（如实登记，不掩盖）

### 6.1 门禁偏严 1 项（本轮新发现）
`check_assets.mjs` 的 `VAR_DEF` 不识别「定义值本身是 `var(...)` 且冒号后无空格」的形态（`--x:var(--y)` 紧邻）。真实树 0 命中，失败方向为更严，不产生假绿。修它需改门禁字节 → 本 verdict 失效，故留待下一轮。

### 6.2 t29 已登记的 7 条 low（本轮未改，全部仍「真实树 0 命中」）
F1 `var(--a, --b: 1)` 的 `--b` 被误当定义（假绿方向）；F2 CSS `//` 行注释里的 `--x:` 被当定义（假绿）；F3 `myvar(--nope)` 误红（偏严）；F4 字符串里的 `var(--nope)` 判红（偏严，真实树 24 处「引号内含 var(」全是属性选择器非误伤）；F5 `walk` 不排除 `_` 开头 / `.probe.` / `.tmp.`（与 `check_api_contract` 口径分叉）；F6 `README.md` 曾写 `core.js:195`（实际 `:197`，t61 已一并更新）；F7 `api-allowlist.txt` 纯前缀无边界。

### 6.3 t29 的 F1 与本轮 P5 合并说明
两者同属「定义/引用扫描的字符串与上下文感知不足」，但方向相反：F1/F2 是假绿（更危险），P5 是偏严（安全）。**F1/F2 至今真实树 0 命中，未造成实际漏检。**

---

## 7. 未验证清单（不计入通过项）

1. **真实设备跨平台字体回退**：`CSS.getPlatformFontsForNode` 只能在单机测（qa 在 t50 实测 h1 → SimSun、时间列 → Cascadia Mono、歌词 → Segoe UI Semibold + Microsoft YaHei UI），Win10 ↔ Win11 的 `font-weight: 600/650` 映射差异未在同一台机器上对比。
2. **iOS / Safari 端**：无设备，`-webkit-` 前缀规则与 `backdrop-filter` 表现未实测。
3. **`prefers-reduced-transparency` 与 `forced-colors`**：Chrome 不支持 `prefers-reduced-transparency` 模拟；`forced-colors` 未做视觉核查。
4. **触屏真实命中体验**：CDP 只测 `getBoundingClientRect` 高度，未做真机手指命中测试。
5. **`--signal-ink` 四域在极端缩放（200%）下的表现**：未测。

---

## 8. 结论

当前 26 个文件的字节已完整评审，两次快照零漂移，门禁 5/5，探针集 10/11（1 项偏严且真实树 0 命中），本轮 t40/t41/t42/t58/t60/t62 的改动逐条核对通过，t59/t63 由 CDP 真机实测闭合。

**本评审覆盖当前全树字节，可作为最终交付字节。** t11 / t13 / t15 / t29 / t5 / t24 / t35 / t50 的过期 verdict 由本评审取代。

交付后的下一轮（非本轮阻塞项）：§6.1 的 P5 偏严修复、§6.2 的 F1/F2 假绿修复、`t56`（`check_acceptance` 判据补强 + Chrome 清理兜底）与 `t57`（其评审）。
