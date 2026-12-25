# 听屿 · 改动验收包（2026-12-15 早 + 白天追加）

> 给"只想知道能不能用"的人。工程细节在 `docs/acceptance.md` 与各任务报告里，这里只讲**你打开会看到什么**。
> 文档最后一次更新：**2026-12-15 15:35**（白天又追加了一波 t120–t144，见 §十）。
> 本轮二进制：**`target\release\tingyu.exe` 9,766,912 B / `2026-12-15 15:46:45` / sha256[:16] `3E499EBD6BC97DD8`**——release 构建 + release 前端、**0 条编译 warning**。
> 全量 e2e：**`TOTAL=149 PASS=143 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（67.8s）→ `RESULT: PASS`**；`PURITY|files=55|handlers=207|hits=0`；`cargo test -p tingyu-server` **336 passed / 0 failed**。
> 早上那一轮的 debug 包（29,645,312 B @08:42:34）与 release 包（8,607,232 B @09:16:57）都已被这版取代，别拿它们当出货件。

## 一、首屏三行结论

1. **能用**：登录、曲库、专辑/艺术家、播放、收藏、歌单、下载、在线搜索、刮削、Subsonic、飞牛（FNOS）兼容层全部走通；全量 e2e **149** 条断言零 FAIL，纯净度扫描 0 命中，release 编译 0 warning。
2. **最重要的三个修复**：① 发布包不再内嵌旧前端（`web-meta` 闸门 `[PASS] 内嵌 dist == 磁盘 dist`；**dist 被前端任务重建后该闸门会红，属预期**，见 §八）；② 界面五态与可达性补齐（加载/错误/离线/部分失败各有画法，Esc 逐层关，404 页不再给假按钮，非 admin 只看到播放器）；③ 曲库列表从「每请求全量克隆」改成「取下标 + 只克隆当前页」，5000 首 `limit=50` 的 p50 从 **11.2ms → 2.55ms**。
3. **还剩什么**：飞牛客户端必须带 `?token=`（历史契约）；「点了到出声」的大头在取链、尚未分段测量（传输侧 TTFB 已量到 3–10 ms）；migu 封面样本缺失导致该源封面断言 SKIP；在线源在弱网下偶发超时会记 SKIP（不判 FAIL）；无缝播放的极慢网兜底仍可能多一次整份请求（见 §十）。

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

- **dist 三项**（`trunk build --release`，15:16:52）：`index.html` 14,499 B / sha256[:16] `34FCA1C177530844`；`tingyu-web.js` 54,799 B / `CE6BD94159BC2E7B`；`tingyu-web_bg.wasm` **2,488,915 B** / `1BF1CAB65EA55227`；整包 **19 文件 / 2,781,957 B**。
- **web-meta**（`GET /api/system/web-meta`，Bearer token；`files`/`bytes`/`builtAt` 以实跑为准）：e2e 的 `[PASS] 内嵌 dist == 磁盘 dist（web-meta）` 就是上面三行 sha **逐项相等**的证据——闸门读 `wasmSha/indexSha/jsSha` 与磁盘实物比，任一不等即 FAIL 并打印两侧值。
- **e2e**（`run-e2e.ps1 -SkipBuild -Exe …\release\tingyu.exe`）：`TOTAL=149 PASS=143 FAIL=0 SKIP=6 RETRIED=0 FLAKY_FAIL=0`（67.8s）→ `RESULT: PASS`；`EXE_BYTES=9766912`、`EXE_MTIME=2026-12-15 15:46:45`。
- **purity**：`PURITY|files=55|handlers=207|hits=0`。
- **编译 warning**：`cargo build --release -p tingyu-server` **0 条**（t121 清到 0 后，本轮又出 1 条 `dead_code`：`Library::matches` 只被 `#[cfg(test)]` 调用；已收进 `cfg(test)` 并写明理由，不是 `allow(dead_code)` 糊过去）。
- **体积对照（为什么 exe 从 119 MB 变成 9.8 MB）**：release wasm **2,488,915 B** vs 昨夜 dev 包 **92,309,914 B**——37× 差距来自 debug 符号与未优化代码，不是功能差异；这也是"确实换成了 release 前端"的物证。
- **出货二进制（release profile）**：`target\release\tingyu.exe` **9,766,912 B @15:46:45** / sha256[:16] `3E499EBD6BC97DD8`，内嵌上面那份 dist，`RESULT: PASS`（web-meta 三行 sha 逐项相等）。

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

## 十、白天追加的一波（t120–t144，按你能感知到的顺序）

| 你会看到什么 | 依据 | 备注 |
|---|---|---|
| 未登录只剩登录页；非 admin 只有播放器（设置/日志/刮削/下载管理全部不进导航） | t120 | admin 入口按 `/api/auth/me` 的 `admin` 判定，不是猜用户名 |
| 封面缺失时有占位图，不再出现破图 | t120 | 播放条、列表、抽屉三处统一 |
| 列表有骨架屏、错误可重试、离线有专门文案 | t109 / t120 | 五态单点判定在 `components/state_view.rs` |
| 歌词双行 + ±0.5s 手动对齐（记住上次） | t123 | 点任意行 = seek（已抵消偏移） |
| 搜索框记住最近 10 次，空结果给「到在线源搜」 | t123 | 拼音首字母未做：服务端无拼音索引，属另一波 |
| 移动端播放条从 19% 视口降到 12.3%，触控目标 44px | t125 | 桌面布局未动 |
| 睡眠定时（15/30/60/90 分钟 / 本曲结束） | t129 | 不持久化：跨刷新残留会让人「不知道为什么没声音」 |
| 首页三段：最近播放 / 最常听 / 继续听；admin 多一块系统状态 | t129 | 非 admin 不拉 `/api/system/metrics`，`document.hidden` 期间零请求 |
| 下载中心：全部暂停/继续、并发 1–8、限速、「已暂停」标签；设置页可导出/导入曲库 | t135 | 导出走 `fetch`+Blob（不把 token 放进 URL）；导入 32 MB 上限、replace 需再勾确认 |
| 设置页按「找东西的顺序」重排，每页一句说明；填错的字段当场红边 + 服务端原话 | t144 | 危险操作（强制重扫/全量重扫）先确认并写清后果 |
| 切歌更快：限速 200KB/s 下 gap 472–482ms → **263–274ms** | t142 | 预取改 Blob；不限速场景 6–14ms → 22–28ms，**轻微回退但仍在几十毫秒级** |

### 这一波留下的已知限制（不是 bug，是取舍）

1. **极慢网仍可能多一次整份请求**：Blob 未就绪时 `swap` 会退回让元素自取流（本轮实测 `fallback=0` 未触发）。所以是"把概率压到极低"，不是数学消除。
2. **iOS/Safari 未上真机**：双 `<audio>` + Blob 交接在 iOS 的媒体策略下可能表现不同（Chrome/Edge 已验）。
3. **拼音首字母搜索**只有"搜得到"路径存在（`pinyin_initials.txt` + `TrackInitials`），前端未做索引侧 UI。
4. **migu 封面**缺样本，该源封面断言长期 SKIP；**kuwo 按 id 取封面**是 404（源站能力，非缺陷）。
5. **`preview` TTFB 3–10ms 只是传输段**；"点了到出声"的大头在取链（LX 解析 + 码率判定），尚未分段测量。

### 运维注意（新增三条）

1. **同一数据目录只能起一个实例**：第二实例会 `exit=2` 并打 `[exit] 数据目录已被另一个听屿实例占用：…（pid=…，监听 …）`。锁随进程释放，`.lock` 残留不用删。
2. **`-log` 收的是文件路径，不是日志级别**：写成 `-log error` 会在当前目录生成一个名叫 `error` 的日志文件（这坑真踩过，仓库根出现过同名散文件）。
3. **代理只放行直链白名单**：`/api/proxy/image` 默认只接受 `onlineDirectHosts` 里的主机，且解析后落在回环/私网/链路本地一律 400——这是刻意的，不是配置没生效。

> 危险按钮（`.btn.danger`）：改前 `background: var(--signal)`，浅色档 `--signal:#d70015` 配白字 **5.38:1（本就达标）**，深色档 `--signal:#ff6b6b` 配白字 **2.78:1（不足）**。上一版误记的 3.55:1 来自「白字压旧 `--signal-fill:#ff3b30`」——该 token 当时零消费者（`059e9b1` 的 diff 只有 `var(--signal)` → `var(--signal-fill)` 一行），**从未在该按钮上渲染过**。改后：浅 5.38（不变）、深 **5.62:1**。
