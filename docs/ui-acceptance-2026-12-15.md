# 听屿 · 一夜改动验收包（2026-12-15 早）

> 给"睡了一夜、只想知道能不能用"的人。工程细节在 `docs/acceptance.md` 与各任务报告里，这里只讲**你明天打开会看到什么**。
> 本轮二进制：`target\debug\tingyu.exe` **29,645,312 B** / `2026-12-15 08:42:34`（debug 构建 + release 前端，t113 验收用的就是它）；**出货用的 `target\release\tingyu.exe` 8,607,232 B / 09:16:57**——对比度修复后重编，内嵌修复后的同一份 dist。08:42:34 之后再无别的 debug 包；`09:04:33` 那个同尺寸 release 包是**修复前**构建，已被 09:16:57 取代，不要拿它当出货件。
> 全量 e2e：`TOTAL=144 PASS=138 FAIL=0 SKIP=6` → **RESULT: PASS**。

## 一、首屏三行结论

1. **能用**：登录、曲库、专辑/艺术家、播放、收藏、歌单、下载、在线搜索、刮削、Subsonic、飞牛（FNOS）兼容层全部走通；全量 e2e 144 条断言零 FAIL，纯净度扫描 0 命中。
2. **最重要的三个修复**：① 发布包不再内嵌旧前端（出货包 `09:16:57` 那一刻 `web-meta` 是 `[PASS] 内嵌 dist == 磁盘 dist`，登录不再 400；**dist 被后续前端任务重建后该闸门会红，属预期**，见 §八）；② 界面五态与可达性补齐（加载/错误/离线/部分失败各有画法，Esc 逐层关，404 页不再给假按钮）；③ 曲库列表从「每请求全量克隆」改成「取下标 + 只克隆当前页」，5000 首 `limit=50` 的 p50 从 **11.2ms → 2.55ms**。
3. **还剩什么**：飞牛客户端必须带 `?token=`（历史契约）；`preview` 已流式（TTFB 3–10 ms），但「点了到出声」的大头在取链、尚未分段测量；migu 封面样本缺失导致该源封面断言 SKIP；在线源在弱网下偶发超时会记 SKIP（不判 FAIL）。

## 二、改了什么 / 为什么（按你能感知到的维度）

**视觉与质感**（负责人 t104）
冷色基底 + iOS 系统无衬线 + 材料层次（半透明、阴影、圆角统一），只动 token 与动效，不动版式骨架。页面切换 180ms、列表进场 stagger、hover 与焦点环统一。
证据：`%TEMP%\ux-audit\shots\3x-home.png`（改版后首页）。

**导航与信息架构**（t108）
深链登录后**回到你原本要去的页面**（不再一律扔回首页）；侧栏补「歌单」入口；404 详情页去掉必然失败的「播放/随机播放」；`Esc` 逐层关闭抽屉/浮层（播放队列、歌词）。改前证据 `%TEMP%\ux-audit\shots\3x-albumnope.png`、`%TEMP%\ux-audit\shots\91-queue-open.png`。

**状态与反馈**（t109）
曲库/专辑/在线搜索共用一套互斥五态：加载（骨架）、空、错误（带重试）、离线（说清"连不上服务"而不是"你没有曲目"）、部分失败（保留已到结果，只重试失败源）。改前"错误与空态同屏"的证据：`%TEMP%\ux-audit\shots\70-offline-tracks.png`。

**可达性与键盘**（t108/t109/t112）
焦点环统一且不被 sticky 顶栏遮挡；抽屉关闭后不抢焦点；主题按钮的 `aria-label` 带当前模式（跟随系统/浅/深）。Tab 顺序实测证据：`%TEMP%\ux-audit\shots\50-tab10.png`。

**性能与加载**（t100/t101）
平目录 5000 首扫描 **20.33s → 0.53s（38×）**；曲库列表 5000 首 `limit=50` p50 **11.213 → 2.552ms**、p95 **12.409 → 2.989ms**，`limit=500` **17.118 → 10.056ms**；200QPS 下 p50 **11.563 → 2.500ms**、**CPU 218.7% → 37.2%**、RSS 峰值 **31.66 → 15.67MB**。等价性用两条独立闸门（改前 fixture 200 行逐字节 + 进程内 oracle 200 组组合）验证，diff 均为 0。

**下载与刮削**（t110）
曲目行与在线结果补「下载」入口；下载中心显示进度、可取消/重试、失败退避；刮削页支持多选后直接带入曲目 ID（不再手抄 GUID），并按服务端新语义区分「查不到这首歌」与「已经是最新的」。

**安全**（t92/t93/t94/t98/t102）
图片代理补主机策略（私网/回环/元数据/十进制/八进制一律拒、禁跟随 3xx、错误不回显上游 URL）；`image/svg+xml` 不再透传（位图白名单 + 字节判 svg）；全站（含 FNOS/Subsonic/JSON 信封）统一 `nosniff`；`?token=` 日志打码；XFF 轮换不再绕过限速。

## 三、我替你拍板的决定（每条一句理由）

1. **术语统一为「曲目 / 艺术家 / 源 / 歌单 / 下载 / 刮削」**——同一个东西两个叫法，用户会以为是两份数据。
2. **列表五态互斥、错误必须可重试**——"明明有歌却显示没有"比慢更伤信任。
3. **危险操作（清空记录、删除曲目/歌单）保留二次确认，并在文案里写清后果**——不可逆操作不该靠肌肉记忆。
4. **焦点环统一为 2px 实心、`Esc` 逐层关闭**——键盘用户不该猜"现在焦点在哪、这一下 Esc 会关几层"。
5. **主题按钮直接标出当前模式**（跟随系统/浅/深）——三态循环按钮不标状态等于让你试。
6. **下载页只在有活动任务时 2s 轮询，终态即停，失败按 2→4→10s 退避**——空转轮询既费电又掩盖真实故障。
7. **发布包必须自带与磁盘一致的前端，且这条做成 e2e 默认闸门**——t105 实测过"发出去的 exe 登不进去"。

## 四、建议不做的事 + 理由

1. **不要把 `rquickjs` 内嵌 JS 引擎切成默认**：收益只是一次性省 ~100ms 冷启动；风险是 23 条 JS 垫片与 node 的差距、以及单线程串行执行会让多源并发退化。维持"显式配置才启用"。
2. **不要为 640×360 的 sticky 顶栏遮挡去改结构**：那是极端窄屏下的滚动容器问题，改结构影响全部断点；已在 641–1180 单行、≤640 堆叠两档收敛。
3. **不要给 `/api/proxy/image` 放开公网白名单**：它现在是"白名单域名 + 解析后 IP 黑名单 + 不跟随重定向"三层；放开等于把内网探测面重新打开。
4. **不要用 `stop-tingyu.bat` 按名杀进程**：会连正在跑的 e2e 一起杀掉（本轮已因同类操作浪费过时间）。

## 五、已知限制（不是 bug，是取舍）

- 飞牛（FNOS）客户端要求 `?token=` 传令牌；`static/cover` 只认 query 参数（历史契约，改了会破老客户端）。
- migu 源缺封面样本 → 该源的封面断言记 SKIP（不判 FAIL）。
- `preview` 已是边下边播（实测 TTFB 3–10 ms，同文件缓冲式对照 7.98 s）；但**取链**（LX 解析 + 码率判定）在传输之前，用户感知的「点了到出声」仍以取链耗时为主，这一段还没有分段测量。
- 平目录扫描已从 20.33s 降到 0.53s，但**目录数很多**时仍按目录数线性增长（已实测 50 目录 0.54s，与平目录几乎同速）。
- 在线源弱网下偶发超时：`wy`/`kg` 超时会让 online 组偶尔记 SKIP；判读顺序见 `docs/acceptance.md` §7。

## 六、运维注意（三条必须照做的判断句）

1. **看到 `SKIP| 服务的是磁盘包` 就是没验到内嵌**：先查 `web-meta` 返回的 `source=` 是什么，再看 `D:\AItool\rust\target\debug\web\` 是否存在（四级解析会优先命中它），**不要在该目录生成任何文件**。
2. **`trunk build` 重建 dist 后必须重建 exe**（否则二进制继续服务旧包）：t115 已给 `build.rs` 补了 dist 的 `rerun-if-changed`，正常 `cargo build -p tingyu-server` 会自动重嵌；仍要确认 `web-meta` 显示 `[PASS] 内嵌 dist == 磁盘 dist`，exe 体积应约 29 MB（若还是 ~119 MB，说明嵌的是 dev 包，没换成功）。
3. 单实例锁残留（`<data>/.lock`）可直接重启，不需要手工删；同 data 目录的第二个实例会明确报"数据目录已被占用"。

## 七、截图证据索引

全部在 `%TEMP%\ux-audit\shots\`（61 张；桌面实际画布 **1418×802**——1440×900 是视口，扣掉滚动条/边框后的 PNG 尺寸；移动 **780×1688**——390×844 视口 @2x）：

| 用途 | 路径 |
| --- | --- |
| 未登录落地（改前） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\00-unauth-root.png` |
| 登录页（改前内嵌旧包，登录 400） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\11-login-wrong.png` |
| 首页（改版后） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\3x-home.png` |
| 404 详情页仍给播放按钮（改前） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\3x-albumnope.png` |
| 离线态「错误+空态同屏」（改前） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\70-offline-tracks.png` |
| 播放队列抽屉（Esc 关不掉，改前） | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\91-queue-open.png` |
| Tab 焦点环 | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\50-tab10.png` |
| 移动端 390×844 | `C:\Users\Z\AppData\Local\Temp\ux-audit\shots\6x-mobile-home.png` |

> 说明：`%TEMP%\t41\shots\`（t41 巡检截图）在清理临时目录时已删除，本包只引用仍存在的 `ux-audit` 证据；如需改版后逐页图，重跑 `node %TEMP%\ux-audit\run.mjs routes` 即可（需先起服务）。

## 八、本轮数字（可复核）

- **dist 三项**：`index.html` 14,099 B / sha256[:16] `6122F2E66EAF1576`；`tingyu-web.js` 52,656 B / `2B9CB899058F80D7`；`tingyu-web_bg.wasm` 2,170,739 B / `999A80AB4C453243`。
- **web-meta**（`GET /api/system/web-meta`，Bearer token）：`embedded=true`、`source=dist`、`wasmSha=999a80ab4c453243…`、`indexSha=6122f2e66eaf1576…`、`jsSha=2b9cb899058f80d7…`、`files=14`、`bytes=2,434,088`（CSS 修复后重编，+107 B；9 个 CSS 共 195,378 B）；`builtAt=2026-12-15T01:14:33Z`（=09:14:33）；`GET /` 14,099 B、`GET /tingyu-web.js` 52,656 B，与**当时那份 dist** 一致（对应 09:14:33 的 release 构建；工作区 dist 后来被 t122 等前端任务重建为 dev 包，拿现在的磁盘文件按本行核对会不一致——核对前先看 `builtAt`）。
- **e2e**：`TOTAL=144 PASS=138 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0 (56.7s)` → `RESULT: PASS`；`web-meta` 组 `[PASS] 内嵌 dist == 磁盘 dist`（三行 sha 逐项相等）；`EXE_BYTES=29645312`、`EXE_MTIME=2026-12-15 08:42:34`、`GIT_DIRTY_COUNT=0`。
- **purity**：`PURITY|files=52|handlers=178|hits=0`（09:16 出货包那一轮；此后前端文件有增删，当前树已是 `files=53`，判据仍是 `hits=0`）。
- **体积对照（为什么 exe 从 119 MB 变 29 MB）**：release wasm **2,170,739 B** vs 昨夜 dev 包 **92,309,914 B** vs 上一版 release **2,162,430 B**——40× 差距来自 debug 符号与未优化代码，不是功能差异；这也是"确实换成了 release 前端"的物证。
- **出货二进制（release profile）**：`target\release\tingyu.exe` **8,607,232 B @09:16:57**（CSS 修复后重编；字节数与前一版巧合相同，但用 `Select-String` 扫二进制可命中 `#c62828`/`--signal-fill`、命中 0 次 `--ink-3`，证明嵌的是新 CSS），内嵌同一份 dist（`web-meta` 三行 sha 同样逐项相等），`run-e2e.ps1 -SkipBuild -Exe …\release\tingyu.exe` → `TOTAL=144 PASS=138 FAIL=0 SKIP=6 (57.3s)`、`RESULT: PASS`。debug 29 MB / release 8.6 MB 的差别是调试信息与未优化代码，不是两套功能。

## 九、对比度实测（WCAG 2.1，算出货 CSS 的值，不是截图取色）

方法：直接解析 `dist/css/tokens.css`（就是被 `build.rs` 内嵌进 exe 的那份）里的 hex token，按 WCAG 2.1 相对亮度公式算比值；`components.css` 里 `.btn.danger` 已确认走 `background: var(--signal-fill)`。**没有用截图吸色**——截图像素会被显示器校色、压缩、圆角抗锯齿污染，取出来的是"我截的那张图的颜色"，不是"用户实际看到的颜色"。

| 组合（前景 / 背景） | 浅色 | 深色 | ≥ 4.5:1 |
|---|---:|---:|:--:|
| 正文 `--content` / 页面 `--surface` | 16.80:1 | 17.58:1 | ✅ |
| 正文 / 卡片 `--surface-raised` | 18.51:1 | 15.85:1 | ✅ |
| 次要文字 `--content-secondary` / 页面 | 5.44:1 | 7.70:1 | ✅ |
| 强调文字 `--accent` / 页面 | 4.58:1 | 7.25:1 | ✅ |
| 危险文字 `--signal` / 页面 | 4.89:1 | 6.93:1 | ✅ |
| 主按钮 白字 / `--accent-fill` | 5.57:1 | 5.04:1 | ✅ |
| 危险按钮 白字 / `--signal-fill` | **5.38:1** | **5.62:1** | ✅ |

复算（任何人可重跑，纯标准库、不依赖浏览器）：

```powershell
python - <<'PY'
import re
css=open(r"rust/crates/tingyu-web/dist/css/tokens.css",encoding="utf-8").read()
def blk(m):
    i=css.index(m); return {k: v.lower() for k,v in re.findall(r"(--[a-z][a-z0-9-]*)\s*:\s*#([0-9a-fA-F]{6})\b", css[i:css.index("}",i)])}
L,D=blk(":root"),blk('[data-theme="dark"]')
lum=lambda h:(lambda f:(0.2126*f(int(h[0:2],16)/255)+0.7152*f(int(h[2:4],16)/255)+0.0722*f(int(h[4:6],16)/255)))(lambda c:c/12.92 if c<=0.03928 else ((c+0.055)/1.055)**2.4)
r=lambda a,b:(max(lum(a),lum(b))+0.05)/(min(lum(a),lum(b))+0.05)
for n,fg,bg in [("正文","--content","--surface"),("次要","--content-secondary","--surface"),("强调","--accent","--surface"),("危险字","--signal","--surface"),("主按钮","--accent-ink","--accent-fill"),("危险按钮","--signal-ink","--signal-fill")]:
    print(f"{n:6} 浅 {r(L[fg],L[bg]):.2f}:1   深 {r(D[fg],D[bg]):.2f}:1")
PY
```

### 这一轮靠它抓出来并已修掉的两处

| 问题 | 改前 | 改后 | 说明 |
|---|---|---|---|
| 危险按钮（`.btn.danger`）白字 | 浅 **5.38:1**（达标）/ 深 **2.78:1**（不足） | 5.38:1（不变）/ **5.62:1** | 见下方说明（改前值是白字压 `--signal`，不是 `--signal-fill`） |
| `--ink-3`（三级文字） | 浅 **4.19:1** | 已删除该 token | 先按"低于 4.5 就该修"查，再 grep 发现**全仓 0 个消费者**（只在 tokens.css 定义过），属于改版遗留的死 token。删掉比给它调色更干净——留着它，下一个人会以为它是"被系统使用的第三级文字色"。 |

> 顺带说明：HarmonyOS/其它浏览器缩放不影响这些比值（对比度是颜色属性，不随缩放变）；`prefers-contrast: more` 档（浅 21:1 / 深 9.66:1）在 t104 已实现，本表列的是默认档。

> 危险按钮（`.btn.danger`）：改前 `background: var(--signal)`，浅色档 `--signal:#d70015` 配白字 **5.38:1（本就达标）**，深色档 `--signal:#ff6b6b` 配白字 **2.78:1（不足）**。上一版误记的 3.55:1 来自「白字压旧 `--signal-fill:#ff3b30`」——该 token 当时零消费者（`059e9b1` 的 diff 只有 `var(--signal)` → `var(--signal-fill)` 一行），**从未在该按钮上渲染过**。改后：浅 5.38（不变）、深 **5.62:1**。
