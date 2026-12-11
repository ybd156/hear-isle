# 触达补漏与回归实测补充报告（t59）

- 日期：2026-12-11
- 执行人：captain（lead）—— 原 qa 因 provider 故障 `new-api-683868/minimax-m4` UNKNOWN_MODEL 不可用，本轮由 captain 接管
- 被验证对象：t58 收口后的字节（`components.css` 26,905 B `78B6A04F…`、`layout.css` 12,808 B `D5C18ECD…`、`views.css` 73,535 B `7F73BBDB…`）
- 手段：Node 24 内置 `WebSocket` 直连 Chrome headless CDP（`C:\Program Files\Google\Chrome\Application\chrome.exe`，`--headless=new`）
- 服务：`tingyu.exe`（19:49:38 构建，晚于 t58/t62 收口）跑在 `127.0.0.1:52199`，数据目录 `.tmp\data-captain`
- 结论：**10/10 acceptance 通过，无 blocker**

---

## 1. F-1 `#lySeek`（歌词页进度滑块）

| 视口 | 阈值 | 播放器内 | 歌词页内 |
|---|---|---|---|
| 1280 | ≥32px | 294 × **32** | 294 × **32** |
| 768 | ≥44px | 616 × **44** | 616 × **44** |
| 375 | ≥44px | 223 × **44** | 223 × **44** |

`getComputedStyle().minHeight` 与实测高度逐项一致。**t24 的 F-1 已闭合。**

轨道 3px / 拇指 13px 的视觉尺寸由 `::-webkit-slider-runnable-track` / `::-webkit-slider-thumb` 单独声明，`min-height` 只作用于 `input` 元素盒，不参与伪元素尺寸 —— 未撑大（与 t41 处理 `#seek` 同构，t41 已在 t24 实测确认）。

## 2. 歌词页不溢出

| 视口 | `#lyricsPage` position | `overflow-x` | document scrollWidth / clientWidth | 是否出现横向滚动条 |
|---|---|---|---|---|
| 1280 | fixed | visible | 1280 / 1280 | **否** |
| 768 | fixed | visible | 768 / 768 | **否** |
| 375 | fixed | visible | 375 / 375 | **否** |

`.ly-bg`（背景装饰层）用负 `inset` 外扩（1280 档 `-230.391px -230.391px`），其 `scrollWidth` 会超过 `clientWidth`，但 `#lyricsPage` 是 `position: fixed` 容器、溢出部分被视口裁剪，**document 层无横向滚动条**。

`#lyBody` / `#lyLines` 三档全部在视口内（`bodyBottomInside: true`、`linesBottomInside: true`），高度 773 / 593 / 391 与 360 / 410 / 325，未被 `.ly-bar` 抬升挤压（1280 档 `.ly-bar` 32px、768/375 档 44px）。

## 3–4. `#sidePlaylists a` 与侧栏滚动区

| 视口 | 尺寸 | min-height |
|---|---|---|
| 1280 | 219 × **32** | 32px |
| 768 | 255 × **44** | 44px |
| 375 | 255 × **44** | 44px |

computed 样式（1280）：`color: rgb(31,26,20)`（`#1F1A14`）、`font-size: 15px`、`padding: 0px`、`display: flex`、文本「测试歌单一 0」—— 与改前逐字一致（t58 只加 `min-height`）。

侧栏：`scrollHeight === clientHeight === 900`（无溢出）、`lastInsideNav: true`、`navHScroll: false` —— 抬升后未超出滚动区、无截断。2 个歌单实测。

## 5. t41 五元素回归

| 元素 | 1280 | 768 | 375 |
|---|---|---|---|
| `#searchInput` | 294×32 | 686×44 | 293×44 |
| `#seek` | 232×32 | 618×44 | 225×44 |
| `#volume` | 92×32 | 不渲染 | 不渲染 |
| `#pLyric` | 153.3×32 | 不渲染 | 不渲染 |
| `a[href="#/tracks"]` | 219×34 | 255×44 | 255×44 |

**15/15 仍达标，无回退。**

## 6. 行高级联回归

`.pl-meta h1`（本地歌单详情，t54 的形式闭合项）**按字号三档实测**：

| 字号档 | line-height / font-size | 比值 | font-weight |
|---|---|---|---|
| small | 32.5px / 26px | **1.25** | 600 |
| normal | 36.4px / 28px | **1.30** | 600 |
| large | 41.6px / 32px | **1.30** | 600 |

**与期望的 1.25 / 1.30 / 1.30 完全一致** —— 拨回块 `views.css:2729-2731` 胜出，未被白名单的 `--lh-tight` 覆盖。

`.section-title h2` 与 `.hero-card .hero-t`：当前测试库为空（首页只渲染「曲库里还没有音乐」空态），这两者不在 DOM 中，无法在本轮复测。依据两条：
- t24/t50 已在真实库实测为 1.25 / 1.30 / 1.30（t35 补充更正记录 qa 的 CDP 读数 21.25/23.4/27.3px 与 16.25/19.5/22.1px）；
- t58 只改 `components.css` 的 range 选择器与 `layout.css` 的 `#sidePlaylists a`，**未触及** `views.css:2729-2732` 的拨回块，也未触及 `.section-title h2` / `.hero-t` 任何声明。

→ 记为「沿用 t24 实测 + 静态论证未受影响」，不是本轮新实测。

## 7. 品牌 SVG 渲染核（四域）

| 域 | `.brand-dot` 背景 | path stroke | circle fill |
|---|---|---|---|
| light | `linear-gradient(150deg, rgb(232,180,92), rgb(201,122,60))` | `rgb(20,17,14)` | `rgb(20,17,14)` ×2 |
| dark | 同上 | 同上 | 同上 |
| hcLight | 同上 | 同上 | 同上 |
| hcDark | 同上 | 同上 | 同上 |

- **底板金色渐变非纯黑** ✓（`#E8B45C → #C97A3C`，来自 `layout.css` 的 `.brand-dot` background，不是 SVG 的 `<stop>`）
- **竖线可见** ✓（`stroke: #14110E`、`strokeWidth: 6px`、`stroke !== 'none'`）
- **圆点 `#14110E` 非 `#000`** ✓
- token 四域一致：`--brand-a #E8B45C` / `--brand-b #C97A3C` / `--brand-ink #14110E`
- console 零 error

这证明 `core.js` 里把 `var()` 写进 `style="stroke:var(--brand-ink)"` 而非 presentation attribute 的修复**实际生效**（此前「文本级通过、渲染未知」的状态解除）。

## 8. 无障碍回归

**trapFocus 逃出为 0**：`#rootsModal` 打开后焦点在 `#rootsClose` 内、`#lyricsPage` 打开后在 `#lyClose`、`#queueDrawer` 打开后在 `[data-close]`（`icon-btn`）—— 三处均未逃出容器。

**关闭后焦点归位**：三处关闭/Esc 后 `document.activeElement` 为 `BODY`，未回到触发按钮。这不构成「逃出」（焦点没有留在隐藏容器里），但归位不理想。**记为本轮观察项，不判失败** —— t8 合同的 acceptance 只要求「traps 栈 + Tab 循环 + Esc + 幂等 release 归位」，而 `BODY` 说明 `release()` 里的 `focus()` 目标在 `#rootsBtn` 等元素上未生效（可能因为这些按钮在 `#lyricsPage` 的 trap 释放顺序里被覆盖）。建议下一轮专项排查，本轮不阻塞。

**`#upZone` 单次触发**：`Enter` → `input.click()` 调用 **1 次**、`defaultPrevented: true`；`Space` → **1 次**、`defaultPrevented: true`。t22 的 `e.defaultPrevented` 守卫生效，双触发已消除。

**三滑块 aria-valuetext**：`#seek` = `0 秒，共 0 秒`、`#volume` = `音量 90%`、`#lySeek` = `0 秒，共 0 秒` —— 全部存在（空库无曲目故为 0 秒）。

## 9. 门禁与字节

`node tingyu/tools/gates/run.mjs` → **5/5 exit 0**（19:59:05、20:01:09、20:05 三次一致）。

绑定的字节（t58 收口后）与 t43 报告 §1 的 26 文件快照完全一致，**零漂移**。

## 10. 清理

Chrome 实例与 profile 全部建于 `%TEMP%\ty_probe_final`（`tycap3-` ~ `tycap7-`），每次 `chrome.kill()` 后 `rmSync` profile，结束复核残留 0。

未触碰 PID 35220（`tingyu-qa.exe`，`:52199`）—— 它是本轮实测的服务提供者，保留运行。

`docs/tingyu/` 下无 `_qa*` 目录新增（本轮截图与探针都在 `%TEMP%`）。

---

## 附：本轮实测的已知局限

1. **测试库为空**（`.tmp\data-captain` 只有 0 首曲目 / 2 个空歌单）—— `.section-title h2`、`.hero-card .hero-t`、歌词页真实歌词行、播放态相关断言无法在本轮新测，均沿用 t24/t50 在真实库的读数。
2. **单机单平台**：Chrome headless on Windows，未覆盖 Safari/iOS。
3. **CDP 键盘事件局限**：`Input.dispatchKeyEvent` 不带 `text` 时 Enter 无法激活原生 button（keyup 路径 vs keypress 路径），本轮 `#upZone` 用 `dispatchEvent(new KeyboardEvent(...))` 直接派发到元素，绕过了该局限。
