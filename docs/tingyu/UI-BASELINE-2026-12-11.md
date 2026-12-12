# 听屿 Web 前端 — 重构前基线快照（2026-12-11）

> 采集人：qa（verifier）。采集时间：2026-12-11 11:56–12:01，**早于 t3/t4 开工**。
> 用途：t5 验收时逐项比对「重构前 vs 重构后」，证明重构没有破坏任何契约。
> 采集方式：直接复制工作树文件到 `%TEMP%\tingyu-baseline\` 后离线扫描；仓库内**未改动任何文件**。

## 0. 口径

- 三个被测文件：`tingyu/web/app.js`、`tingyu/web/style.css`、`tingyu/web/index.html`。
- 「非 ASCII 符号字形」= 码位 > U+007F 且**不属于** CJK 统一表意文字 / CJK 标点 / 全角形式的字符。
  即排除中文正文，只留符号类字符（图标字形、破折号、省略号、箭头、数学符号、圈码等）。
- 字形的「注释内 / 渲染内」判定：**逐行人工核对了示例行**。机器扫描器对 app.js 的注释/字符串切分不可靠
  （app.js 含正则字面量与模板串，手写扫描器终态停在未闭合字符串），因此本表**不提供机器判定的
  「注释内次数」列**，只给总次数 + 示例行号 + 示例行，由 designer / qa 按行号复核。
- **本文件所有行号都是「重构前」坐标**（app.js 6746 行 / style.css 4246 行 / index.html 185 行的状态）。
  模块化拆分后行号必然失效，**验收时按「函数 / 模块 + 符号名」定位，不要死记行号**。
  captain 已同步 js-eng 在 t8 输出里按符号给证据。行号在此仅作「重构前证据」用于比对与溯源。

## 1. 文件与行数

| 文件 | 行数 | 字节 |
|---|---|---|
| `tingyu/web/app.js` | 6746 | 318587 |
| `tingyu/web/style.css` | 4246 | 130993 |
| `tingyu/web/index.html` | 185 | 11079 |

行数与团队任务描述（6746 / 4246 / 185）一致，确认本快照是**重构前**状态。

## 2. DOM id 契约

app.js 通过第 4–5 行的 `const $ = (s, r = document) => r.querySelector(s)` 与
`const $$ = (s, r = document) => Array.from(r.querySelectorAll(s))` 访问 DOM，
**不使用** `getElementById`（全文件 0 处）。因此 id 契约必须按 `$('#x')` / `$$('#x')` 统计。

### 2.1 index.html 静态 id —— 71 个

```
app audio curTime dlg dlgBody dlgCancel dlgClose dlgOk dlgTitle durTime favBtn login loginForm loginHint logoutBtn lyArtist lyBg lyBody lyClose lyCover lyCur lyDur lyExpand lyFmt lyLines lyNext lyPlay lyPrev lyricBtn lyricsPage lyricsPanel lySeek lyTitle menuBtn modeBtn nav newPlaylist nextBtn pCover playBtn player pLyric prevBtn pSub pTitle pw queueBtn queueDrawer queueList rootAdd rootInput rootsBtn rootsClose rootsList rootsModal rootsTitle scanBtn scanState searchBtn searchInput seek sideCollapse sideExpand sidePlaylists themeBtn toast username view volume weakPwBar weakPwClose
```

### 2.2 app.js 引用的 `#id` —— 225 个

```
app audio bkDir bkList bkMeta bkNow bkReload cacheCover cacheDisk cacheHint cachePrune cacheTee cacheTeeClean chartChips chartHead chartSave chartSaveState clearDownloads curTime cvLimit cvStart cvState dlClear dlg dlgBody dlgCancel dlgClose dlgOk dlgPl dlgPlName dlgPlNew dlgTitle durTime favBtn goDownloads homeCardList homeCardsReset homeRail homeRoam login loginForm loginHint logoutAll logoutBtn lxCard lxErr lxFile lxHostStart lxImport lxName lxScript lyArtist lyBg lyBody lyClose lyCover lyCur lyDur lyExpand lyFmt lyLines lyNext lyPlay lyPrev lyricBtn lyricsPage lyricsPanel lySeek lyTitle menuBtn modeBtn moreSrc netCertDL netRecert netRefresh newPlaylist nextBtn onlineLimit onlineList onlineQ onlineScope onlineSearch onlineStatus onlyNote onlyPlayable pCover playBtn plBack plDlAll plFav plImport plImportState plMore plTracks pLyric prevBtn pSub pTitle pw pwNew pwNew2 pwOld pwSave qfmtNote queueBtn queueDrawer queueList rootAdd rootInput rootsBtn rootsClose rootsList rootsModal scanBtn scanState scForce scLast scr-f- scrAll scrCnt scrDry scrGo scrList scrMiss scrNone scrOvr scrQ scrRes scStart scState searchBtn searchInput secNav seek setAccentDots setAddr setAddrSave setAutoHint setAutosave setAutoStart setBitrate setCoverEnrich setCoverOff setCoverState setCrossOff setCrossOrder setCrossReset setDedupe setDeleteMode setDensitySeg setDiagCopy setFilenameRule setForceScan setFormat setInterval setLyFont setLyFontVal setLyricOff setLyricPrefer setMode setMotionSeg setNetProbe setNotify setOnlineBadge setOnlineCheck setOnlyPlayable setPageSize setPane setPreferFormat setPreferSource setPreviewQuality setProbeState setRate setRestart setRestartBox setRootAdd setRootBrowse setRootInput setSaveEnrich setSaveLib setSaveLibMode setScan setScanState setShortClip setShortClipOff setSleep setSleepRemain setSrcLimit setSrcTimeout setThemeSeg setTlsAddr setTrashDays setTrashOn setTrashPurge setTrashReload setUser setUserSave setVol shareList shareReload sidePlaylists themeBtn toast trashList trashMeta umAdd umAdmin umName umNewPw umPw upBar upDir upInput upList upPick upPickDir upProg upTxt upZone userList username view volume weakPwBar weakPwClose
```

### 2.3 由 JS 动态生成、index.html 里没有的 id —— 159 个

这些 id 出现在 app.js 拼出来的 HTML 里（设置页、刮削页、在线源、用户管理、回收站等）。
**模块化最容易踩断的就是这一组**：拆文件时模板串被切断、或模块加载顺序变化导致渲染早于定义。

```
bkDir bkList bkMeta bkNow bkReload cacheCover cacheDisk cacheHint cachePrune cacheTee cacheTeeClean chartChips chartHead chartSave chartSaveState clearDownloads cvLimit cvStart cvState dlClear dlgPl dlgPlName dlgPlNew goDownloads homeCardList homeCardsReset homeRail homeRoam logoutAll lxCard lxErr lxFile lxHostStart lxImport lxName lxScript moreSrc netCertDL netRecert netRefresh onlineLimit onlineList onlineQ onlineScope onlineSearch onlineStatus onlyNote onlyPlayable plBack plDlAll plFav plImport plImportState plMore plTracks pwNew pwNew2 pwOld pwSave qfmtNote scForce scLast scr-f- scrAll scrCnt scrDry scrGo scrList scrMiss scrNone scrOvr scrQ scrRes scStart scState secNav setAccentDots setAddr setAddrSave setAutoHint setAutosave setAutoStart setBitrate setCoverEnrich setCoverOff setCoverState setCrossOff setCrossOrder setCrossReset setDedupe setDeleteMode setDensitySeg setDiagCopy setFilenameRule setForceScan setFormat setInterval setLyFont setLyFontVal setLyricOff setLyricPrefer setMode setMotionSeg setNetProbe setNotify setOnlineBadge setOnlineCheck setOnlyPlayable setPageSize setPane setPreferFormat setPreferSource setPreviewQuality setProbeState setRate setRestart setRestartBox setRootAdd setRootBrowse setRootInput setSaveEnrich setSaveLib setSaveLibMode setScan setScanState setShortClip setShortClipOff setSleep setSleepRemain setSrcLimit setSrcTimeout setThemeSeg setTlsAddr setTrashDays setTrashOn setTrashPurge setTrashReload setUser setUserSave setVol shareList shareReload trashList trashMeta umAdd umAdmin umName umNewPw umPw upBar upDir upInput upList upPick upPickDir upProg upTxt upZone userList
```

### 2.4 index.html 里有、但 app.js 从未引用的 id —— 5 个

```
nav player rootsTitle sideCollapse sideExpand
```

> 备注：这 5 个 id 仍可能被 CSS（`#nav` / `#player` / `#rootsTitle` / `.side-collapse` 相关）或
> index.html 内联 `onclick` 引用，**不能因为 app.js 不引用就删**。
> 其中 `sideCollapse` / `sideExpand` 对应 index.html 第 63 / 67 行的内联 `onclick`。

### 2.5 id 契约的验收口径（captain 裁定）

- **index.html 的静态 71 个 id 必须不变**（无增、无删、无改名）。
- **允许新增「动态创建的 class 元素」（无 id）**。已裁定的具体一处：移动端侧栏遮罩。
  现状是 `.sidebar.open` 用 `box-shadow: 0 0 0 100vmax var(--scrim)`（`style.css:2486`）
  假装遮罩、不是可点击元素；改为 **JS 动态创建 / 移除的 `.scrim` class 元素**
  —— **不写进 index.html、不带 id**。
- **「app.js 引用 `#id` 225 个」在 t8 之后应当仍然成立**。如果 js-eng 给遮罩加了 id，
  那才是真违规（不是「新增元素」豁免能覆盖的）。
- 动态生成的 159 个 id（§2.3）同样不得减少；模块化拆分最容易踩断这一组。

## 3. `/api/` 字面量基线 —— 149 处调用点 / 75 条唯一（去 `?query`）

> **口径（2026-12-11 实测，两个正则交叉验证）**
>
> | 数字 | 含义 | 验收用途 |
> |---|---|---|
> | **149** | 调用点总数 | 按 149 判总调用点数 |
> | **75** | 去掉 `?query` 后去重的唯一字面量 | **§11.2 验收基线，按 75 判** |
> | **85** | 含 query 的原始字面量去重 | 仅作参考，**不是**基线 |
> | **191** | 后端 `HandleFunc` 路由条数 | 契约比对 |
>
> - 门禁正则（引号/反引号包裹的 `/api/…` 片段）与 §11.2 验收 grep（字符类
>   `[A-Za-z0-9_/${}.-]`，**不含 `?`**）实测**计数完全一致：149 / 75**。
> - 但两者**字面量形态有 3 条不同**：§11.2 的字符类不含 `(`，会把
>   `/api/cover/${encodeURIComponent(key)}` 截成 `/api/cover/${encodeURIComponent`。
>   本节清单采用**门禁形态**（完整 `${...}`），因为门禁才是实际执行者；
>   用 §11.2 grep 复核时**计数**仍应得 149 / 75，不要因字符串形态不同判不一致。
> - 另有 **16 处 `/api/` 不属于调用点**（两个正则都不覆盖）：15 处是 `//` 注释，
>   1 处是界面展示文本 `app.js:4202` 的 `REST <code>/api/*</code> · Subsonic <code>/rest/*</code>`。
>   这 16 处**不计入** 149 / 75；模块化后也不应被当成调用点。
>   （旧判据误伤的那段 3971 字符模板**起点在 `app.js:4191`**，但其中的 `/api/` 展示文本在
>   **`app.js:4202`** —— 引用时别把这两个行号混用。）
> - **拆分红线口径**：只判「前缀动态」—— `${base}/api/x`、`'/api' + '/x'`、`'/' + 'api'` 判红；
>   渲染模板里静态出现的 `/api/` **不判红**。重构前基线该红线 **0 命中**。

```
/api/
/api/album/
/api/albums
/api/artist/
/api/artists
/api/artists/rules
/api/auth/login
/api/auth/logout-all
/api/auth/me
/api/auth/pw
/api/auth/username
/api/autostart
/api/backup
/api/backup/restore
/api/cache/prune
/api/cache/stats
/api/cache/tee/clean
/api/cover/${encodeURIComponent(key)}
/api/covers/enrich
/api/favorite
/api/favorites
/api/folders
/api/fs/dirs
/api/history
/api/library/roots
/api/lx/host/start
/api/lx/order
/api/lx/scripts
/api/lx/scripts/
/api/lyric/
/api/net
/api/net/cert
/api/net/cert.pem
/api/net/listen
/api/online/alternatives
/api/online/artists
/api/online/chart
/api/online/charts
/api/online/download
/api/online/downloads
/api/online/enrich
/api/online/health
/api/online/lyric
/api/online/meta
/api/online/playlist
/api/online/playlist/favorite
/api/online/playlist/import
/api/online/playlist/import/
/api/online/playlist/search
/api/online/preview
/api/online/probe
/api/online/resolve
/api/online/search
/api/online/search/stream
/api/playlist/
/api/playlist/${encodeURIComponent(pid)}/tracks
/api/playlists
/api/proxy/image
/api/scan
/api/scrape
/api/search
/api/settings
/api/share
/api/share/
/api/stats
/api/stream/${encodeURIComponent(id)}
/api/system/restart
/api/track/
/api/tracks
/api/trash
/api/trash/purge
/api/trash/restore
/api/upload
/api/users
/api/users/
```

> 对照：重构前 `check_api_contract` 报「后端路由 191 条，前端调用点 149 处」。
> 149 处调用点由 75 条不同字面量（去 query）展开而来。
>
> **t4 之后的验收方向已反转**（t10 裁定）：`app.js` 里**未豁免**的 `/api/` 字面量必须为 **0**
> （豁免只能来自 `tools/gates/appjs-api-allowlist.txt`，且该文件当前**不存在**），
> 调用下沉到 `js/core.js` 的 `api()` 与各视图模块；
> `web/**/*.js` 的**并集**必须仍等于本节 75 条 / 149 处。
> 模块化后 `check_api_contract` 必须**递归扫描 `web/js/*.js`**，否则调用点数会假性下降。
>
> ⚠️ t10 的门禁改动已经 t11（auditor）独立评审 **verdict=pass**；t12（gate-eng，kind=repair，
> F1–F6）已完成并经 captain 实跑复核（191 / 149 / 75 不变、红线零命中、唯一 FAIL 带
> 「（命中文件：web/app.js）」）。详见 §7 与 §B。
> 但本节的 149 / 75 / 85 / 191 是对**重构前源码**的实测，与门禁实现无关，可独立成立。

## 4. 样式 token 基线

### 4.1 自定义属性（`--*`）—— 63 个

```
--accent --accent-ink --accent-ring --accent-soft --accent-wash --accent-wash-strong --brand-a --brand-b --content --content-max --content-secondary --dur-1 --dur-2 --ease --font-num --font-ui --fs-body --fs-caption --fs-display --fs-label --fs-title --hit --lh-body --lh-caption --lh-tight --line --line-strong --ls-caption --ls-display --ls-label --player-h --r-lg --r-md --r-pill --r-sm --r-xs --row-active --row-h --row-hover --scrim --shadow-1 --shadow-2 --shadow-3 --sidebar-w --signal --signal-wash --sp-1 --sp-2 --sp-3 --sp-4 --sp-5 --sp-6 --sp-7 --sp-8 --surface --surface-overlay --surface-raised --surface-sunken --thumb-halo --topbar-h --track --veil --veil-raised
```

### 4.2 十六进制色值 —— 56 个

```
#000 #04120f #04121c #04211c #055349 #060b0c #070c0d #08645a #0b63a8 #0d1416 #12072b #121c1b #172023 #1f2a2d #1f7a5a #232e30 #241202 #2e3d39 #35423f #37d6bb #43534f #4c8dff #4f5e5a #4fd2be #5be3ce #63b3ed #677773 #6a7a76 #6a7a77 #6b4fbb #6fdfcd #7c8c88 #85291f #8a9995 #93a39f #999 #9a5b18 #9e3629 #9eaca9 #aabcb9 #b39dff #bfcdca #c6d1ce #c6d3d0 #d8e2df #e3e3e3 #e8efee #eee #f0a45c #f0f5f3 #f2f6f6 #fdfefd #ff9e93 #ffbdb5 #fff #ffffff
```

> 换肤验收判据：重构后 `web/css/*.css` 里**不应再出现**已被新 token 取代的旧色值；
> 新色板必须在深色 / 浅色 / 高对比三档下实测对比度（正文 ≥4.5:1、非文本 ≥3:1）。

## 5. 非 ASCII 符号字形全表 —— 98 种 / 487 处

### 5.1 按文件汇总

| 文件 | 种类 | 出现次数 |
|---|---|---|
| `app.js` | 56 | 341 |
| `index.html` | 25 | 32 |
| `style.css` | 17 | 114 |
| **合计** | **98** | **487** |

### 5.2 表 A — 界面图标字形（必须替换为 SVG symbol）· 71 种 / 155 处

这些字形承担**图标职能**（导航项、播放控制、收藏、删除、排序箭头、主题指示、状态勾叉等），
或出现在 `content:` 里被渲染。重构后 `web/` 下应**零残留**。

| 字形 | 码位 | 文件 | 次数 | 示例行号 | 示例行（截断） |
|---|---|---|---|---|---|
| `▶` | U+25B6 | app.js | 16 | 499 | `${kind === 'album' ? '<button class="play-fab" data-act="playalbum" data-id="${esc(item.id)}">▶<` |
| `×` | U+00D7 | app.js | 9 | 454 | `// 而且长度×首曲 id 的组合几乎是无限的，pageState 只增不删会一路泄漏。` |
| `♪` | U+266A | app.js | 7 | 413 | `<td class="idx">${playing ? '♪' : i + 1}</td>` |
| `←` | U+2190 | app.js | 6 | 818 | `<span style="color:#7b8794">←</span>` |
| `↻` | U+21BB | app.js | 6 | 4841 | `$('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';` |
| `✓` | U+2713 | app.js | 6 | 1678 | `<td class="idx">${it.ok ? '✓' : '✕'}</td>` |
| `▲` | U+25B2 | app.js | 5 | 3269 | `title="拖拽或用 ▲▼ 调整 ${esc(CROSS_LABEL[k])} 的位置">` |
| `▼` | U+25BC | app.js | 5 | 3269 | `title="拖拽或用 ▲▼ 调整 ${esc(CROSS_LABEL[k])} 的位置">` |
| `♡` | U+2661 | app.js | 5 | 431 | `aria-label="${fav ? '取消收藏' : '收藏'}：${esc(t.title)}" aria-pressed="${fav ? 'true' : 'false'}">${f` |
| `♥` | U+2665 | app.js | 5 | 431 | `aria-label="${fav ? '取消收藏' : '收藏'}：${esc(t.title)}" aria-pressed="${fav ? 'true' : 'false'}">${f` |
| `♬` | U+266C | app.js | 5 | 1725 | `onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.displa` |
| `❚` | U+275A | app.js | 4 | 5783 | `const g = audio.paused ? '▶' : '❚❚';` |
| `¹` | U+00B9 | app.js | 3 | 4841 | `$('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';` |
| `↑` | U+2191 | app.js | 3 | 2777 | `${data.parent ? '<a data-go="${esc(data.parent)}">↑ 上一级</a>' : ''}` |
| `⇄` | U+21C4 | app.js | 3 | 2090 | `<button class="icon-btn" data-act="oalt" ${attrs(it)} title="换源试听">⇄</button>` |
| `⤨` | U+2928 | app.js | 3 | 4841 | `$('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';` |
| `↓` | U+2193 | app.js | 2 | 3342 | `data-lx-oid="${esc(it.id)}" title="下移" aria-label="下移 ${esc(it.name)}"${i === items.length - 1 ?` |
| `▸` | U+25B8 | app.js | 2 | 963 | `<span class="ic">▸</span>` |
| `‹` | U+2039 | app.js | 1 | 600 | `<button class="rail-nav" type="button" data-rail="prev" aria-label="上一屏专辑" aria-disabled="true" ` |
| `›` | U+203A | app.js | 1 | 601 | `<button class="rail-nav" type="button" data-rail="next" aria-label="下一屏专辑" aria-disabled="false"` |
| `Ⅱ` | U+2161 | app.js | 1 | 2441 | `btn.textContent = 'Ⅱ';` |
| `①` | U+2460 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `②` | U+2461 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `③` | U+2462 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `④` | U+2463 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑤` | U+2464 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑥` | U+2465 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑦` | U+2466 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑧` | U+2467 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑨` | U+2468 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑩` | U+2469 | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑪` | U+246A | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `⑫` | U+246B | app.js | 1 | 3330 | `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` |
| `ⓘ` | U+24D8 | app.js | 1 | 435 | `aria-label="文件信息：${esc(t.title)}">ⓘ</button>` |
| `◐` | U+25D0 | app.js | 1 | 6499 | `: mode === 'light' ? '◐ ' + THEME_LABEL[mode] : '◒ ' + THEME_LABEL[mode];` |
| `◑` | U+25D1 | app.js | 1 | 6498 | `btn.textContent = mode === 'dark' ? '◑ ' + THEME_LABEL[mode]` |
| `◒` | U+25D2 | app.js | 1 | 6499 | `: mode === 'light' ? '◐ ' + THEME_LABEL[mode] : '◒ ' + THEME_LABEL[mode];` |
| `☺` | U+263A | app.js | 1 | 498 | `${coverSrc ? '<img loading="lazy" src="${coverSrc}" alt="">' : '<div class="ph">${kind === 'arti` |
| `⛶` | U+26F6 | app.js | 1 | 6186 | `if (b) b.textContent = document.fullscreenElement ? '⤡' : '⛶';` |
| `✕` | U+2715 | app.js | 1 | 1678 | `<td class="idx">${it.ok ? '✓' : '✕'}</td>` |
| `⤓` | U+2913 | app.js | 1 | 437 | `aria-label="下载：${esc(t.title)}">⤓</button>` |
| `⤡` | U+2921 | app.js | 1 | 6186 | `if (b) b.textContent = document.fullscreenElement ? '⤡' : '⛶';` |
| `⧉` | U+29C9 | app.js | 1 | 439 | `aria-label="复制分享链接：${esc(t.title)}">⧉</button>` |
| `🗑` | U+1F5D1 | app.js | 1 | 441 | `aria-label="删除：${esc(t.title)}">🗑</button>` |
| `×` | U+00D7 | index.html | 3 | 125 | `<div class="drawer-head"><b>播放队列</b><button class="icon-btn" data-close type="button" title="关闭"` |
| `☰` | U+2630 | index.html | 3 | 67 | `onclick="document.getElementById('app').classList.remove('side-collapsed')">☰</button>` |
| `⏭` | U+23ED | index.html | 2 | 106 | `<button class="icon-btn" id="nextBtn" type="button" title="下一首" aria-label="下一首">⏭</button>` |
| `⏮` | U+23EE | index.html | 2 | 104 | `<button class="icon-btn" id="prevBtn" type="button" title="上一首" aria-label="上一首">⏮</button>` |
| `▶` | U+25B6 | index.html | 2 | 105 | `<button class="play-btn" id="playBtn" type="button" title="播放" aria-label="播放">▶</button>` |
| `‹` | U+2039 | index.html | 1 | 63 | `onclick="document.getElementById('app').classList.toggle('side-collapsed')">‹ 收起</button>` |
| `↻` | U+21BB | index.html | 1 | 107 | `<button class="icon-btn" id="modeBtn" type="button" title="播放模式" aria-label="播放模式">↻</button>` |
| `⌄` | U+2304 | index.html | 1 | 131 | `<button class="ly-round" id="lyClose" type="button" title="收起播放页" aria-label="收起播放页">⌄</button>` |
| `⌕` | U+2315 | index.html | 1 | 74 | `<button class="icon-btn" id="searchBtn" type="button" title="搜索" aria-label="搜索">⌕</button>` |
| `▤` | U+25A4 | index.html | 1 | 54 | `<a href="#/folders" data-route="#/folders" class="nav-item"><i aria-hidden="true">▤</i>文件夹</a>` |
| `▦` | U+25A6 | index.html | 1 | 50 | `<a href="#/albums" data-route="#/albums" class="nav-item"><i aria-hidden="true">▦</i>专辑</a>` |
| `◆` | U+25C6 | index.html | 1 | 47 | `<a href="#/home" data-route="#/home" class="nav-item"><i aria-hidden="true">◆</i>首页</a>` |
| `◈` | U+25C8 | index.html | 1 | 52 | `<a href="#/genres" data-route="#/genres" class="nav-item"><i aria-hidden="true">◈</i>风格</a>` |
| `◐` | U+25D0 | index.html | 1 | 79 | `<button class="btn ghost" id="themeBtn" type="button" title="切换深色 / 浅色" aria-label="切换深色或浅色">◐ 深` |
| `◷` | U+25F7 | index.html | 1 | 49 | `<a href="#/history" data-route="#/history" class="nav-item"><i aria-hidden="true">◷</i>最近播放</a>` |
| `☁` | U+2601 | index.html | 1 | 55 | `<a href="#/online" data-route="#/online" class="nav-item"><i aria-hidden="true">☁</i>在线搜歌</a>` |
| `☺` | U+263A | index.html | 1 | 51 | `<a href="#/artists" data-route="#/artists" class="nav-item"><i aria-hidden="true">☺</i>歌手</a>` |
| `♡` | U+2661 | index.html | 1 | 116 | `<button class="icon-btn" id="favBtn" type="button" title="收藏" aria-label="收藏当前歌曲">♡</button>` |
| `♥` | U+2665 | index.html | 1 | 48 | `<a href="#/favorites" data-route="#/favorites" class="nav-item"><i aria-hidden="true">♥</i>收藏</a` |
| `♪` | U+266A | index.html | 1 | 53 | `<a href="#/tracks" data-route="#/tracks" class="nav-item"><i aria-hidden="true">♪</i>音乐库</a>` |
| `⚙` | U+2699 | index.html | 1 | 57 | `<a href="#/settings" data-route="#/settings" class="nav-item"><i aria-hidden="true">⚙</i>设置</a>` |
| `⛶` | U+26F6 | index.html | 1 | 133 | `<button class="ly-round" id="lyExpand" type="button" title="全屏" aria-label="全屏显示">⛶</button>` |
| `✕` | U+2715 | index.html | 1 | 86 | `<button class="icon-btn" id="weakPwClose" type="button" aria-label="关闭这条提示" title="本次先不提醒">✕</bu` |
| `✦` | U+2726 | index.html | 1 | 56 | `<a href="#/scrape" data-route="#/scrape" class="nav-item"><i aria-hidden="true">✦</i>刮削</a>` |
| `▸` | U+25B8 | style.css | 1 | 3391 | `content: "▸";` |
| `▾` | U+25BE | style.css | 1 | 3395 | `.set-more[open] > summary::before { content: "▾"; }` |
| `♪` | U+266A | style.css | 1 | 878 | `content: "♪";` |

### 5.3 表 B — 界面文案里的排版符号（保留，不要替换）· 7 种 / 214 处

这些是中文文案中的分隔符 / 破折号 / 省略号 / 占位符，不是图标。

| 字形 | 码位 | 文件 | 次数 | 示例行号 | 示例行（截断） |
|---|---|---|---|---|---|
| `·` | U+00B7 | app.js | 77 | 383 | `// 一行技术参数：格式 · 位深/采样率 · 码率(或"无损") · 大小` |
| `—` | U+2014 | app.js | 56 | 194 | `// 只认 coverKey 的话，虚拟曲目在库里的每一行都是灰占位——用户看到的就是「封面没同步」。` |
| `…` | U+2026 | app.js | 46 | 211 | `// 服务端已经拼好的媒体地址（/api/cover/…、/api/proxy/image?…）：<img> 发不出` |
| `→` | U+2192 | app.js | 30 | 536 | `<p>先在「设置 → 曲库目录」里添加一个存放音乐的目录，扫描完成后，最近添加的专辑和歌曲会出现在这里。</p>` |
| `–` | U+2013 | app.js | 3 | 5163 | `if (!confirm('重启 tingyu 服务？\n当前页面会断开约 2–5 秒，之后会自动重连。')) return;` |
| `≤` | U+2264 | app.js | 1 | 2842 | `<div class="set-hint">mp3 / flac / m4a / aac / wav / ogg / ape / wma / dsf / aiff，可顺带传 lrc 与封面图；单文件 ≤ 1 GB，同名不覆盖</div>` |
| `·` | U+00B7 | index.html | 1 | 8 | `<title>听屿 · 私人曲库</title>` |

### 5.4 表 C — 仅出现在注释里（保留，不影响渲染）· 20 种 / 118 处

| 字形 | 码位 | 文件 | 次数 | 示例行号 | 示例行（截断） |
|---|---|---|---|---|---|
| `≥` | U+2265 | app.js | 2 | 3332 | `// 一个音乐源一行「优先顺序」：序号 + 脚本名 + 上移/下移（触屏 ≥28×28，见 style.css）` |
| `±` | U+00B1 | app.js | 1 | 4529 | `// to 为数字：±1 表示上移/下移一格；为字符串表示拖到某个源的位置` |
| `÷` | U+00F7 | app.js | 1 | 2170 | `// 时长给后端按「体积 ÷ 时长」估码率：拿不到码率的条目全靠它才有一档音质` |
| `“` | U+201C | app.js | 1 | 1619 | `// 只等 done 才存会导致回来时“结果没了”。` |
| `”` | U+201D | app.js | 1 | 1619 | `// 只等 done 才存会导致回来时“结果没了”。` |
| `≈` | U+2248 | app.js | 1 | 1874 | `// 源站没给封面时退到第一首的封面（网易/QQ 歌单封面≈首曲封面）。` |
| `—` | U+2014 | style.css | 77 | 2 | `听屿 · 私人曲库 — 视觉与交互层` |
| `→` | U+2192 | style.css | 9 | 14 | `浅色 页面底 #D8E2DF L*=89.1 → 卡片 #F0F5F3 L*=96.1（Δ7.0）` |
| `≥` | U+2265 | style.css | 6 | 67 | `/* 分隔与控件描边（--line 仅装饰；--line-strong 用于可交互边界，≥3:1） */` |
| `Δ` | U+0394 | style.css | 4 | 14 | `浅色 页面底 #D8E2DF L*=89.1 → 卡片 #F0F5F3 L*=96.1（Δ7.0）` |
| `≤` | U+2264 | style.css | 3 | 2585 | `≤820 那一档给的是 96px 并排，放到 720 以下中文标题会被挤成两三行，不如竖排。 */` |
| `×` | U+00D7 | style.css | 2 | 868 | `max-width: 180px;          /* 列宽 180px 时正好 180×180；1024 以下列变窄时跟着缩 */` |
| `≈` | U+2248 | style.css | 2 | 33 | `歌词页（固定深色）#070C0D：正文 #F2F6F6 18.07 / 次要 62% 白 ≈7.18 / 强调 #5BE3CE 12.48` |
| `✓` | U+2713 | style.css | 2 | 3538 | `/* 选中态：底色 + 描边 + 前缀 ✓，不只靠颜色 */` |
| `·` | U+00B7 | style.css | 1 | 2 | `听屿 · 私人曲库 — 视觉与交互层` |
| `–` | U+2013 | style.css | 1 | 1861 | `主控列固定 280–340，右列给到 1.9fr —— 只有左右两侧占掉的宽度相近，` |
| `…` | U+2026 | style.css | 1 | 2731 | `内容避让不写魔法数：.view 底部的 calc(var(--player-h) + …) 已经 ≥` |
| `①` | U+2460 | style.css | 1 | 143 | `① html.dark / html[data-theme="dark"] —— index.html 内联脚本在首帧前写入，` |
| `②` | U+2461 | style.css | 1 | 145 | `② @media (prefers-color-scheme: dark) —— 脚本没跑起来（禁 JS / 隐私模式）时的兜底。` |
| `☰` | U+2630 | style.css | 1 | 3054 | `.side-collapse { display: none; }   /* 抽屉式侧栏用顶部 ☰ 开合 */` |

### 5.5 五个必须提醒 designer / css-eng / js-eng 的坑

1. **`–`（U+2013 en dash）出现在一条正则里**：`app.js:5668`
   `const sep = n.match(/\s+[-–—]\s+/);` —— 歌手名清洗逻辑依赖它。
   **删掉这个字符会静默改变文件名解析结果**，不会报错。表 A/B 的「保留」结论对它成立。
2. **`←`（U+2190）横跨两类**：`app.js:818`（`<span style="color:#7b8794">←</span>`，纯图标）、
   `1762 / 1772 / 1796`（`← 返回`，图标+文字）、`3149`（文本分隔符）、
   `5511`（`<kbd>←</kbd>` 键位说明）。**只有前 4 处该换成 symbol**，后 2 处是文案。
   本表按「图标」归类，行号已给出，替换时必须逐行判断。
3. **`×`（U+00D7）同样横跨两类，且表 A 给出的首个行号 454 是注释，容易误导**。逐行结论：
   - 图标用法（要换成 symbol）：`app.js:821`（`data-ardel` 删条目）、`3725`（移除目录）、
     `6594`（`data-delroot` 移除根目录）；`index.html:125 / 162 / 173`（队列抽屉与两个 modal 的关闭按钮）。
   - 文案用法（保留）：`app.js:3979`（倍速下拉 `${v}×`）、`4881`（`播放速度 ×`）。
   - 注释用法（保留）：`app.js:454 / 2043 / 2139 / 3332`；`style.css:868`。
4. **`¹`（U+00B9）与 `↻` 绑定**：`app.js:4841 / 6156 / 6666` 三处都是
   `'↻¹'`（单曲循环），另有 `'⤨'`（随机）与 `'↻'`（列表循环）。
   替换成 symbol 时要保持「三种模式视觉上可区分」，不能三个都变成同一个循环箭头。
5. **`①②…⑫`（U+2460–U+246B）在 `app.js:3330` 是一个常量串**：
   `const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';` —— 用于在线源优先顺序的序号。
   它是**编号**不是图标；若改为 SVG/CSS 计数器，必须保证 1–12 全部可用。

> 补充：`≤`（U+2264）在 `app.js:2842` 是渲染文案「单文件 ≤ 1 GB」，**不是注释**，
> 已从表 C 移入表 B。表 C 只保留经逐行确认确实只在注释里出现的字形。

## 6. 机械验证基线（重构前）

| 命令 | 工作目录 | 结果 |
|---|---|---|
| `node --check web/app.js` | `tingyu/` | exit 0 |
| `go build ./...` | `tingyu/` | exit 0 |
| `go vet ./...` | `tingyu/` | exit 0 |
| `gofmt -l .` | `tingyu/` | 输出为空 |

## 7. 门禁基线

- 采集时（11:56）`node tools/gates/run.mjs` = **4/5**，`check_docs_counts` FAIL。
  原因：gate-eng 当时正在 t6 中途，新口径（web 递归 `*.js/*.css/*.html`）已生效，
  而 `docs/tingyu/code-map.md` 仍是旧口径。**非代码缺陷**。
- 采集后 captain 复核 t6 完成：`node tingyu/tools/gates/run.mjs` = **5/5，exit 0**
  （资产与版本 / API 契约 191 路由·149 调用点 / 验收脚本自检 23 个 / 发布副本同步 / 代码地图计数）。
  gate-eng 的自证临时探针已删净，`web/` 只剩 `app.js` / `favicon.svg` / `index.html` /
  `manifest.json` / `style.css` 五个文件。
- **t7 亦已完成**（captain 复核仍 5/5、exit 0）：`check_assets` 现在对 CSS `@import` 的
  **裸路径**也校验存在性；JS 裸说明符继续跳过。
- **t12 亦已完成**（captain 实跑复核 + qa 独立复跑，2026-12-11 12:51）：`check_api_contract`
  → 191 / 149 / 75 不变、红线零命中，唯一 FAIL 带「（命中文件：web/app.js）」；
  `check_assets` 新增「入口脚本 / 入口样式表必须位于 **web 根**」（`check_assets.mjs:35-38,82-92`），
  `/js/app.js` 这类子目录入口**判红** —— 与 `check_api_contract` 的 app.js 自检是同一盲区（F2）；
  `tools/gates` 下为 5 个 `.mjs`（`check_acceptance` / `check_api_contract` / `check_assets` /
  `check_deploy_sync` / `check_docs_counts`）+ `README.md` + `run.mjs`；
  两份白名单（`api-allowlist.txt` / `appjs-api-allowlist.txt`）**均不存在** = 零豁免；
  自证探针目录 `%TEMP%\tingyu-probe-t12` 已删净。
  **qa 独立复跑记录**（不只信报告）：
  - `node tingyu/tools/gates/check_api_contract.mjs` → exit 1，输出
    `FAIL app.js 里 /api/ 字面量 实际 149 处（t4 模块化完成后应转绿）……（命中文件：web/app.js）`；
  - 源码核对：`check_api_contract.mjs:225` = `const isAppJs = (file) => file === "web/app.js" || file.endsWith("/app.js");`（基名匹配）；
    `:95` = `BASE_DECL` 基址常量声明正则；`:133-151` = 基址常量声明 + 三类拼路径红线；
    `:84-87` = 红线扫描前剥离注释；`:196` = 「先报红线：零调用、零路由早退不得吞掉红线诊断」；
    `:160` = 两份白名单语法统一（每行 `值 [可选的 # 理由]`，整行 `#` 为注释）。
- t5 验收时的门禁目标：**5/5**，且必须做「空树自证」——把 `tools/gates/*.mjs` 复制进空树跑，
  确认仍会红（否则门禁是空转绿灯）。
- 交叉引用：缺口清单与实测数据见审计 `docs/tingyu/UI-AUDIT-2026-12-11.md`
  （555 行 / 62,421 B；P0 6 条 / P1 10 条 / P2 12 条；§6.1 对比度实算、§6.2 断点矩阵、
  §6.3 命中区实测、§6.4 浮条遮挡几何）。本基线文档只负责「重构前契约快照」，
  不重复审计的缺口分析。

## 7.1 t5 验收清单（captain 已确认的口径，合同修订 2 次在案）

> **前置依赖**：t3（css-eng）+ **t8（js-eng 无障碍 P0 批次）** + **t16（designer，规范 symbol 数 44→45）** 全部完成。
> **t4（js-eng 视图层重构）已 completed**；t6、t7、t9、t10、t12（gate-eng）已完成。
> t7 让 `check_assets` 对 CSS `@import` 的**裸路径**也校验存在性（JS 裸说明符继续跳过）。
> ⚠️ **门禁当前不是 5/5**：qa 13:21 实测 `node tingyu/tools/gates/run.mjs` = **4/5**，
> 唯一红是 `check_docs_counts`（web 递归 23 文件 / 文档 12665 行 vs 实际 12671 行）—— **归 t3 跑 `--fix`**。
> t5 的验收目标仍是 **5/5 全绿**，仍红即不通过。
> **门禁裁判字节以 t15 为准**（t15 已 pass、0 findings，qa 已核 sha256，见 §K 第 48 项）；
> t11 的 verdict=pass 只覆盖 t10 当时的字节，t13 评审的是更早的字节 —— **t5 引用 t15 那一版**。

### A. 机械验证（逐条记录命令与输出）

1. `node --check tingyu/web/app.js`
2. **每个 `web/js/*.js` 单独 `node --check`**，全部 exit 0（不能只查 app.js）
3. `go build ./...`、`go vet ./...`、`gofmt -l .`（应为空）、`go test ./...`（均在 `tingyu/` 下）
4. `node tingyu/tools/gates/check_docs_counts.mjs --fix` 后 `node tingyu/tools/gates/run.mjs` 必须 5/5
   —— 由 qa 统一收口（css-eng / js-eng 已被告知不要跑 `--fix`），并把更新了哪些文档行写进报告

### B. 门禁真实性（模块化后仍有效）

5. `check_api_contract` 递归扫描 `web/js/*.js` 生效 —— 自证：临时改错某模块路径 / 删掉某个 `/api/` 调用点，门禁必须红。
   **t12 后新增判据（qa 已在源码核对）**：
   - 红线诊断前移到零调用早退之前（`check_api_contract.mjs:196`）—— **零调用时仍输出红线结果**，红线不被早退吞掉（F3 / F4 已关闭）；
   - 红线扫描前**剥离注释**（`:84-87`）：块注释全抹；行注释仅在前缀为行首空白或 `; { } ( ) = ,` 时认定（不吃字符串里的 `https://`）—— 注释里写反例**不判红**；
   - `app.js` 零 `/api/` 按**基名**匹配（`:225` `file === "web/app.js" || file.endsWith("/app.js")`），FAIL 文案带「（命中文件：…）」（`:236`）—— F2 假绿已堵。
6. `check_docs_counts` 新口径与 `docs/tingyu/code-map.md` 一致
7. `check_assets` 的 `@import` / `import` / `.src` 存在性判据生效，**含裸路径 `@import`**（t7）
   —— 自证：临时把某个模块路径改错，`check_assets.mjs` 必须红；改回后恢复。
   **t12 新增**（`check_assets.mjs:35-38,82-92`）：**入口脚本 / 入口样式表必须位于 web 根**
   （`app.js` / `/app.js`、`style.css` / `/style.css`）；`/js/app.js` 这类子目录入口**判红**
   —— 早先用 `endsWith("app.js")` 找入口，app.js 一挪进 `web/js/` 这道门禁照样绿，与
   `check_api_contract` 是同一个盲区（F2）。另有入口唯一性（`:193-196`：恰好 1 个 `<script src>` +
   恰好 1 个样式表）与 `?v=__ASSET_V__` 判据（`:198-201`）。
8. **模块清单必须是字面量数组**，每个 `.src` 目标都能被 `check_assets` 看见

### C. 契约核对

9. `web/` 下无残留 emoji / Unicode 图标字形（对照本文件 §5.2 表 A，71 种 / 155 处）
10. 无残留旧 token 名（对照 §4.1 / §4.2）
11. `index.html` 仍引用 `app.js` 与 `style.css` 且带 `?v=__ASSET_V__`
12. DOM id 集合与重构前一致（对照 §2.1 / §2.2 / §2.3 / §2.4）
13. **API 调用下沉**（方向已反转，对照 §3）：`app.js` 里未豁免的 `/api/` 字面量 = **0**；
    `web/**/*.js` 并集仍为 **75 条唯一（去 query）/ 149 处调用点**；拆分红线 0 命中。
    —— 注意：**不是**「app.js 集合与重构前一致」，t10 已把 `app.js` 必须为 0 做成门禁自检。
14. **`window.__tyProbe` 的 `state()` 仍返回活对象**，且 `tools/acceptance/probe_check.mjs` 可用

### D. 模块加载与启动时序

15. 浏览器 Network 无 404；`web/js/*` 与 `web/css/*` 全部可加载
16. `app.js` 与 `style.css` 仍是入口且带 `?v=__ASSET_V__`
17. **boot 完成前 `#app` 不显示**（无未接线闪烁）
18. **`window.__tyProbe` 在模块加载完成之前就已存在**

### E. 换肤

19. 新色板在深色 / 浅色 / 高对比三档下对比度达标（正文 ≥4.5:1、非文本 ≥3:1，**给实测值**）
20. 「潮线」签名元素可见
21. 无残留旧色值 token
22. **JS 里无主题色十六进制值**（换肤追加项）
23. **JS 里无 `[data-accent]` 色值双写，且浅色四档在 surface / sunken / wash 三种底色上作为文字 ≥4.5:1**
    （t4 第 5 条加严）。验收两半：
    - **唯一来源**：强调色预设的色值只能来自 CSS 的 `[data-accent]` 变量，JS 不得自带色值。
      重构前是**双写**：`app.js:6357-6362` 的 `ACCENT_PRESETS`
      （`cyan light #08645A / dark #4FD2BE`、`blue #0B63A8 / #63B3ED`、
      `purple #6B4FBB / #B39DFF`、`orange #9A5B18 / #F0A45C`，各带 `inkLight` / `inkDark`）
      与 `style.css:3309-3359` 的 `html[data-accent=…]` / `html.dark[data-accent=…]` 兜底块
      （浅色 blue/purple/orange + 暗色四档；浅色 cyan 走 `:root` 默认）。
      验收：grep `app.js` / `web/js/*.js` 不得再出现 `#08645A` `#4FD2BE` `#0B63A8` `#63B3ED`
      `#6B4FBB` `#B39DFF` `#9A5B18` `#F0A45C` `#04120F` `#04121C` `#12072B` `#241202`。
    - **对比度**：浅色四档 × {surface, sunken, wash} 共 12 组，全部 ≥4.5:1。
      重构前实测（审计 §6.1 / P1-2）—— **8 组不达标**：

      | 档位 | on `--surface` | on `--surface-sunken` | on `accent-wash` |
      |---|---|---|---|
      | cyan（默认） | 达标 | 4.57 | 4.89 |
      | blue `#0B63A8` | 达标 | **4.05** | **4.35** |
      | purple `#6B4FBB` | 达标 | **3.94** | **4.24** |
      | orange `#9A5B18` | **4.08** | **3.51** | **3.80** |

      暗色四档重构前全部 ≥6.43，达标（换肤后须重新实测确认没有回退）。
      受影响用法：`.badge.ok`（`style.css:2664` `color: var(--accent)` on `--accent-wash`）、
      `.chip.on`、`.ok`（`style.css:337`）等「强调色文字」。
      审计建议的压深值：blue `#0A5A9A`、purple `#5F44A8`、orange `#8A4E12`；
      designer（t2）实测调值为浅色强调 `#8A5A12→#7E520F`、紫 `#6346AE`、蓝 `#0A5A9B`。
      **两组数字不可混用**：审计那组是**对旧色板的 surface / sunken / wash 底色算出来的**，
      换肤后底色全变，**该组数字作废**。
    - **判定基准（captain 裁定）**：四档色值**以 t2 规范落盘值为唯一准绳**。已要求 designer 在规范里落死：
      ① 四档 × {light, dark, inkLight, inkDark} 全部 **12 个最终色值**；
      ② 浅色 12 组对比度实测表（全部 ≥4.5:1）；
      ③ 暗色四档重测值（**不得低于重构前的 6.43**）；
      ④ 点名受影响用法：`.badge.ok`（`style.css:2664`）、`.chip.on`、`.ok`（`style.css:337`）。
    - **降级规则**：如果 t2 最终**没有**落死这四档色值，第 23 项判「**无法判定**」并退回 designer 补规范，
      **不要判红** —— 那是规范缺口，不是实现缺陷。t5 报告里必须写明 12 组实测值。

### F. 无障碍验收（审计 §4 的 P0 全部关闭 + t8 扩展的 P1-6 / P1-9，逐条给证据）

24. **P0-1 空格可激活聚焦按钮**：Tab 聚焦「扫描」按钮按空格应触发扫描而非播放；
    聚焦播放按钮按空格只触发播放一次（不双触发）。
    现状根因：`app.js:6555-6561` 全局 `keydown` 只排除 `input, textarea, select, [contenteditable]`，
    命中 `e.code === 'Space'` 时无条件 `preventDefault()` + `click()` 播放按钮；
    `app.js:6204-6211` 的角色兜底在 `:6208` 明确跳过原生 `BUTTON/A/INPUT`，无第二条空格通道。
25. **P0-2 `#rootsModal`**：打开后连按 Tab 焦点始终在 `#rootsModal` 内循环；Esc 关闭；
    关闭后 `document.activeElement.id === 'rootsBtn'`。现状根因：`index.html:160` 已声明
    `role="dialog" aria-modal="true" aria-labelledby="rootsTitle"`，但 `app.js:6610-6618`
    `bindRootsModal()` 只做 `.hidden` 切换 + 关闭按钮 + 遮罩点击关闭，全文无焦点处理；
    `app.js:6199-6202` 的 Esc 只关歌词页，`dialog()` 的陷阱只绑 `#dlg`。
26. **P0-3 `#lyricsPage`**：打开后 `document.activeElement` 为 `#lyClose`；Tab 循环不逃出 `#lyricsPage`；
    Esc 关闭后焦点回到 `#lyricBtn`。现状根因：`openLyrics()`（`app.js:5788-5816`）无任何 `.focus()`，
    `closeLyrics()`（`app.js:5818-5822`）只移除类。
27. **P0-4 移动端侧栏抽屉关闭态不在焦点顺序与无障碍树中**：375px 视口下 Tab 序列从 `#menuBtn`
    出发不应进入侧栏任何链接；读屏虚拟光标不列出侧栏导航。现状根因：`style.css:2474-2483`
    的 820 档抽屉只用 `transform: translateX(-100%)` 隐藏，无 `visibility: hidden` /
    `pointer-events: none` / `inert`（对比队列抽屉 `style.css:1986-1990` 与歌词页 `2098-2100` 都正确用了 `visibility: hidden`）。
28. **P0-5 队列抽屉不遮挡浮条播放条**：1280 / 768 / 375 三档下打开队列抽屉，播放条完整可见、
    进度条与主控按钮无遮挡；`document.elementFromPoint` 在播放条顶边 1px 处返回 `.player` 内部元素。
    现状根因：`.drawer { bottom: var(--player-h) }`（`style.css:1978`）按贴底播放条计算，
    而播放条已在 `2978-2989` 浮条化（`bottom: var(--sp-3)` + `height: var(--player-h)` = 顶边 96px，
    抽屉底边 84px，重叠 12px；820 档重叠 8px），且抽屉 `z-index: 50`（`:1979`）高于播放条 `z-index: 30`（`:1858`）。
29. **P0-6 `#playBtn` / `#modeBtn` 的 aria-label 随状态更新、`#favBtn` 有 aria-pressed**：
    播放中读屏聚焦播放键播报「暂停」；切换模式后播报「播放模式：单曲循环」；
    收藏后 `#favBtn` 的 `aria-pressed="true"`。现状根因：`index.html:105 / 107 / 116` 三处
    `aria-label` 固定；`app.js:6068-6069`、`6080`、`4841`、`6156`、`6666`、`5395`、`5888`、`5891`
    只改 `textContent`；对比行内收藏按钮 `app.js:431` 是正确实现（aria-label 随状态 + aria-pressed）。
30. **P1-6（t8 扩展）移动端侧栏抽屉：遮罩点击关闭 + Esc 关闭 + `#menuBtn` 的 `aria-expanded` 随开合切换**。
    验收：375px 下点遮罩关闭；Esc 关闭；`#menuBtn` 的 `aria-expanded` 随开合切换（并建议补 `aria-controls="nav"`）。
    现状根因：`app.js:6552` `$('#menuBtn').onclick = () => $('.sidebar').classList.toggle('open')`
    只有开关；遮罩是 `.sidebar.open` 的 `box-shadow: 0 0 0 100vmax var(--scrim)`（`style.css:2486`），
    **不是可点击元素**，点遮罩不会关闭；Esc 无处理；`index.html:71` 的 `#menuBtn` 只有
    `aria-label="展开导航"`，无 `aria-expanded` / `aria-controls`。
    **实现口径（captain 裁定）**：遮罩改为 **JS 动态创建 / 移除的 `.scrim` class 元素**，
    **不写进 index.html、不带 id**。因此它**不计入** id 契约（见 §2.5）——
    但如果 js-eng 给它加了 id，那是真违规。
    注意与第 27 项（P0-4）联动：关闭态既要退出焦点顺序，也要能被遮罩/Esc 打开-关闭闭环。
31. **P1-9（t8 扩展）进度 / 音量滑块有 `aria-valuetext`**。
    验收：读屏聚焦进度条播报「播放进度，2 分 30 秒，共 4 分 10 秒」；音量播报「音量 90%」。
    现状根因：`index.html:111` `#seek`（`min=0 max=1000` 千分比）、`index.html:119` `#volume`（0-100）、
    `index.html:151` `#lySeek`（千分比）都只有 `aria-label`，读屏会把 `#seek` 念成
    「播放进度，滑块，500」而不是「2:30」。
    必须同步设置 `aria-valuetext` 的坐标（captain 指定）：`app.js:5427`、`5604`、`6131`、`6145`、`5767`
    —— 模块化拆分后这些行号会变，验收时按「函数/模块」定位而非死记行号。

### G. 浏览器实测

32. 375 / 768 / 1280 三档宽度 × 明暗两套主题 + 高对比 + `prefers-reduced-motion`
33. 歌词页、队列抽屉、两个 modal、登录卡
34. 触达：桌面 ≥32px、触屏 ≥44px
35. 键盘 Tab 焦点遍历与焦点环可见

### H. 文档同步（`docs/**` 在 qa 写入范围）

36. 同步更新 `docs/tingyu/DESIGN.md` 的漂移项，使文档与重构后的实现一致。
    对照来源：审计 `docs/tingyu/UI-AUDIT-2026-12-11.md` §3.4「与 DESIGN.md 的偏差」（D1–D15）。
    captain 点名的七项对应关系：

    | 漂移项 | 审计编号 | DESIGN.md 现状 | 实测（重构前） |
    |---|---|---|---|
    | 文件字节数 | D1 | `style.css` 120,746 B（`DESIGN.md:3`） | **130,993 B**（+10,247 B） |
    | 变量数口径 | D2 | 「204 个变量」（`DESIGN.md:3`） | 204 处定义 / **63 个唯一 token** |
    | 强调色四档预设 | D3 | 「accent（唯一强调色）」`#08645A` / `#4FD2BE`（`DESIGN.md:24`） | 另有 cyan/blue/purple/orange 四档，浅暗各一套（`app.js:6357-6362`、`style.css:3309-3359`） |
    | 密度三档 | D7 | 未记录 | `html[data-density]` compact/normal/cozy，行高 38/48/56-58（`style.css:3711-3727`、`app.js:6423-6434`） |
    | 动效开关 | D8 | 仅记录 `prefers-reduced-motion`（`DESIGN.md:6` 节） | 另有应用内开关 `html[data-motion="reduced"]`（`style.css:3731-3737`、`app.js:6439-6445`） |
    | 主题三态 | D9 | 未记录三态 | `auto`/`dark`/`light` + `ty_theme` 持久化（`index.html:9-24`、`app.js:6488-6537`） |
    | 播放条浮条化 | D4 | 「固定播放条 `--player-h 84px`」 | 已改浮条 `bottom: var(--sp-3)`、`border-radius: 18px`、`box-shadow: var(--shadow-2)`（`style.css:2978-2989`；820 档 `3060-3063` 为 16px） |

    > 注意：重构后这些实测值会**再次变化**（模块化拆分、换肤、token 合并）。
    > 因此本表记录的是「重构前实测值」，同步 DESIGN.md 时必须以**重构后重新实测**的值为准，
    > 并在报告里注明哪些数字因重构而变。

**事实更新**：`tingyu/web/` 下**没有 `sw.js`**，不需要查预缓存清单。

### I. 门禁盲区的人工核对（t11 findings F1 / F2，captain 裁定）

> t11（auditor）对 t10 门禁的独立评审 **verdict=pass**（7 条 acceptance 逐条通过：
> 未削弱既有判据、红线对真实代码零误伤、白名单三态正确），但附 6 条 findings，
> 已派 **t12**（gate-eng，kind=repair，F1–F6）修复 —— **t12 已 completed**，
> captain 实跑复核（191 / 149 / 75 不变、红线零命中、唯一 FAIL 带「（命中文件：web/app.js）」），
> qa 亦独立复跑确认（记录见 §7）。
> **captain 明确：§I 三条人工核对继续有效** —— F1 的「不覆盖形态」是**判据边界**，
> 不是「已修好」。下面 37、38 的盲区门禁侧已堵，但 t5 仍要 grep + 浏览器实测双重确认。
> **t15（auditor，kind=review）已 pass、0 findings，评审起止 sha256 一致** —— 裁判字节见 §K 第 48 项，
> **t5 引用 t15 这一版，不要用 t13 的**。
> t13 曾把本节两项列为评审范围：①第 37 项的**判据对象分叉**（app.js 若搬到 `web/js/app.js`，
> `check_assets` 红但 `check_api_contract` 仍按基名判零 `/api/`）；②第 38 项 F1 的**激进判据**
> 「`(const|let|var) IDENT = '/api'` 声明本身即判红」的误伤面（须独立复现真实树零命中，
> 且不与 t4「149 处字面量逐字搬行、每个调用点引号起即完整」的既定设计冲突）。
> t15 以 **0 findings** 收口；但按 captain 要求，**副作用记录与 6 类不覆盖形态一律保留** ——
> t5 复核时 `check_assets` 与 `check_api_contract` **两者同看**，且仍要跑第 38 项的 3 条兜底 grep。

37. **`app.js` 必须仍在 `tingyu/web/app.js`**（F2）—— **t12 已修，但 t5 仍要亲眼确认路径**。
    - **已修**：`check_api_contract` 改为**基名**匹配（`:225` `file === "web/app.js" || file.endsWith("/app.js")`），
      FAIL 文案带「（命中文件：web/app.js）」（`:236`），F2 假绿已堵；
      `check_assets` 新增「入口脚本 / 入口样式表必须位于 **web 根**」（`check_assets.mjs:35-38,82-92`），
      `/js/app.js` **判红**。
    - **仍需人工**：t5 要在浏览器 Network 里亲眼确认入口请求是 `/app.js?v=__ASSET_V__`
      与 `/style.css?v=__ASSET_V__`（**不是** `/js/app.js`），并确认 `web/js/*` 分片由 app.js
      的加载器拉进来、不是 `index.html` 直接引（`check_assets.mjs:29` 亦禁止把 `/js/` 分片路径赋给任何 `.src`）。
    - ⚠️ **基名匹配的副作用**：若 app.js 搬到 `web/js/app.js`，`check_assets` 会红，但
      `check_api_contract` **仍会**对那个文件做「零 `/api/`」判定 —— 两道门禁的判据对象此时**不一致**，
      复核时必须两者同时看，不能只看一道绿。

38. **`web/**/*.js` 里不得存在基址常量拼接**（F1）—— **t12 已修，但「不覆盖形态」仍需 grep 兜底**。
    - **已修**（`check_api_contract.mjs:94-95,133-151`）：**基址常量声明本身即判红**
      （`BASE_DECL` = `(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(["'\`])\/api\/?\2`），
      并额外标出该标识符的**三类拼路径用法**：`IDENT + '…'`、`` `${IDENT}/…` ``、`'…' + IDENT`。
      追踪范围：同一文件内的声明 + 同文件内的拼路径用法。
    - **不覆盖形态（判据边界，不是「已修好」）**—— captain 明确 t5 仍要 grep 确认 `web/**/*.js`
      里没有跨文件基址传递，共 6 类：
      1. 跨文件 / 跨模块传递的基址（`export const API_BASE = '/api'` 被别的模块 `import`）；
      2. `window.API_BASE = '/api'`;
      3. 对象属性 `cfg.base = '/api'`;
      4. 解构 / 函数参数传入（`function api(base = '/api')`、`const { base } = cfg`）;
      5. 变量重赋值与别名（`const B = API_BASE`、`let b; b = API_BASE`）;
      6. 不在拼接上下文的同名标识符。
    - **t5 兜底 grep**（大小写不敏感，覆盖上述 6 类）：

      ```powershell
      # 1) 任何赋值目标 = '/api' 或 '/api/'（含 window./对象属性/参数默认值/解构）
      rg -n -i "=\s*['\"``]/api/?['\"``]" tingyu/web --glob '*.js'
      # 2) 所有疑似基址标识符的定义与传递点
      rg -n -i "\b(api_?base|base_?url|apiRoot|API_PREFIX)\b" tingyu/web --glob '*.js'
      # 3) 导出 / 导入 / 参数传递
      rg -n -i "(export|import)\s[^;]*(api_?base|base_?url)" tingyu/web --glob '*.js'
      ```

      命中即**人工判读**：确实把 `/api` 拆成了基址常量 → 判红；纯字符串 / 注释 / 展示文案 → 放过。
    - **门禁生效自证**：往 `web/js/` 临时丢一个含 `const API_BASE = '/api'; fetch(API_BASE + '/x')`
      的模块，`check_api_contract` **必须红**（t12 后应转红）；验证完删净并确认 `tools/gates` 与 `web/` 无残留。

39. **计数仍为 149 调用点 / 75 唯一**（§11.2 只比计数，不做字符串 diff ——
    3 条 `encodeURIComponent` 形态差异是已知现象，见 §3 口径说明）。
    t12 复核后仍为 **191 路由 / 149 调用点 / 75 唯一**，红线零命中。
    ⚠️ `check_api_contract` 递归扫描 `web/**/*.js`（排除 `sw.js` 与探针名，`:79`），
    因此模块化后调用点总数**应守恒为 149**；若 t4 把一次调用拆成「拼接 + 调用」两处，计数可能上升 ——
    记录实际输出，不预设。




### J. 跨任务一致性（t3 / t4 并行，接口靠人工对齐 —— 最可能静默失败的地方）

> captain 指出：下面几项**没有任何门禁会变红** —— id 不匹配、色点退回 `var(--accent)`、
> 描边写死色值，全都能一路绿灯通过。t5 必须人工 grep + 浏览器实测双重确认。
>
> **现状（qa 2026-12-11 13:30 实测，t4 已收口 / t3 仍在施工）**：
> `index.html` **45 个** `<symbol id="i-*">`（captain 13:33 裁定改规范为 45，见第 40 项）；
> `web/js/*.js` + `app.js` 共 **71 处**图标调用（`icon(` 67 + `iconInline(` 4，见第 53 项）；
> `tokens.css:328-340` 已有 **8 条** `.acc-dot` 规则（4 浅 + 4 暗，暗色用 `html.dark` 与
> `html[data-theme="dark"]` 双选择器）；JS **零处**内联写 `--dot` / `--accent`；
> `views.css:2766-2819` 已有 `.ty-state*` 全套；`core.js:200` 的 BRAND_SVG 已改成内联 `style="…var(--brand-*)"`
> （写法正确，但 **captain 13:27 改判：文本通过 ≠ 渲染通过，仍记未闭合待渲染核**）；
> **但 `index.html:80` 与 `index.html:92` 仍硬编码 `#04120f`（各 3 处，共 6 处）** —— 第 42 项**未闭合**。
>
> （历史快照 12:47–12:48：0 个 `<symbol>`、0 处 `TY.icon`、`layout.css:90,100` 2 条 `.nav-item .ico` 规则先到、
> `tokens.css:327-330` 仅 4 条暗色 `.acc-dot`、`app.js` 3 处内联 `--dot`、`.ty-state` 0 处、
> `#04120f` 硬编码在 3 个文件 —— 均已被上表取代。）

40. **图标 id 对齐**：`index.html` 里 `<symbol id="i-*">` **= 45 个**（⚠️ 原冻结值 44，
    **captain 13:33 裁定改规范为 45、t5 依赖已加 t16，不要按 44 判红** —— 详见本项「现状」），
    且 js-eng 引用的每个 `i-*` id 都在这 45 个里（**引用集合 ⊆ 定义集合 —— 这才是主判据**）。
    **id 不匹配不会让任何门禁变红**；实测要求图标**实际显示**，不是空白 / 方块 / 退回字形。
    规范原列的 44 个 id（机械提取自 `docs/tingyu/UI-REFACTOR-SPEC.md` §4.3，提取 44 / 去重 44；
    **t16 会把它改成 45，补入 `i-arrow-right`**）：

    ```
    i-album i-arrow-down i-arrow-left i-arrow-up i-artist i-check i-chevron-down i-chevron-left
    i-chevron-right i-close i-cloud i-collapse i-download i-expand i-folder i-genre i-heart
    i-heart-fill i-history i-home i-info i-library i-lyrics i-menu i-mode-loop i-mode-one
    i-mode-shuffle i-music i-next i-pause i-play i-plus i-prev i-queue i-search i-settings
    i-share i-sidebar i-sparkle i-swap i-theme-auto i-theme-dark i-theme-light i-trash
    ```

    规范自带判据：`grep -c '<symbol id="i-' tingyu/web/index.html` 必须 = 44（`UI-REFACTOR-SPEC.md:510,1105`）
    —— ⚠️ **该冻结值已被 captain 13:33 裁定改为 45（t16 落地），t5 按 45 判**。
    三处语义不同的 ☰ 分别命名 `i-menu` / `i-sidebar` / `i-queue`，**禁止共用 id**。
    **现状（13:30 实测，qa 独立核）**：
    - ✅ **定义数 45（captain 13:33 裁定：改规范、不改实现）** —— 多出的 **`i-arrow-right`**
      （`index.html:66`）用于 `queue.js:28` 队列抽屉键盘提示 `Shift + ← / → 上一首/下一首` 的 `→`。
      规范 §4.3 原 44 清单（`UI-REFACTOR-SPEC.md:461`「合计 44 个：导航 11 + 播放控制 7 +
      顶栏/播放条/弹层 13 + 通用操作 13」）有 `i-arrow-left` / `i-arrow-up` / `i-arrow-down`
      **独缺 right —— 清单笔误，不是设计决定**。已派 **t16（designer）** 改规范为 45
      （含 `:510` 与 `:1105` 两条 `grep -c '<symbol id="i-' … = 44` 自检判据同步改 45），
      **t5 依赖已加 t16** —— t5 **不要按 44 的旧冻结值判红**。
      **这一项门禁抓不到**（`check_assets` 只查引用存在性，不查 symbol 数量）。
    - **t5 的 symbol 判据（captain 13:33 定的口径）**：
      ① 计数按 **45**（t16 落地后规范同步）；
      ② **主判据是「引用集合 ⊆ 定义集合 + 0 重复 id + 0 死符号」，不是数字本身**
         —— 冻结的 44 只是派生量，权威判据是集合关系；
      ③ 渲染核：`getBBox().width > 0`，**另加**切主题后 `<use>` 引用不失效、控制台零 error。
    - ✅ **「引用集合 ⊆ 定义集合」静态已核、闭合**（此前记为「机器未核」，现已核完）：
      45 个定义 / **0 重复 id**；`index.html` 里 **26 个静态 `<use href="#i-*">`** 全部命中定义；
      JS 侧 **21 个字面量实参**（`icon(` / `iconInline(` / `favIcon(` 的首参）全部命中定义；
      另有 **4 个非字面量引用**经三元表达式传入，已逐个人工确认 ——
      `i-collapse` @ `lyrics.js:317`（`icon(document.fullscreenElement ? 'collapse' : 'expand')`）、
      `i-heart-fill` @ `core.js:464`（`favIcon = (on) => icon(on ? 'heart-fill' : 'heart')`）、
      `i-mode-one` / `i-mode-shuffle` @ `core.js:483`（`S.mode` 三元）。
      **死符号 0 个**（45 个全部有引用）。
    - ⚠️ 按**第 52 项新口径**，静态闭合 ≠ 渲染闭合：t5 仍要在浏览器里确认每个 `<use>` **实际渲染**
      （建议 `getBBox().width > 0`），不是空白 / 方块 / 退回字形。

41. **强调色色点**：`app.js` 不得再往内联样式写色（现状 3 处：`app.js:4042` 模板内联
    `style="--dot:..."`、`app.js:6402-6403` `setProperty('--dot' / '--dot-ink')`），
    改由 `html[data-accent]` + `.acc-dot[data-accent-key="x"]` 的 `--dot` / `--dot-ink` 提供；
    不补则色点退回 `var(--accent)`。t5 要看**色点颜色与选中态正确**。
    **现状（13:22 实测）**：**已闭合** ✅ ——
    `tokens.css:328-331` 浅色档 4 条（orange `#744A0D` / cyan `#075A51` / blue `#09528E` / purple `#5A3FA0`，
    `--dot-ink: #FFFDF8`）+ `tokens.css:333-340` 暗色档 4 条（`#E0A33E` / `#4FD2BE` / `#63B3ED` / `#B39DFF`，
    `--dot-ink: #14110E`，`html.dark` 与 `html[data-theme="dark"]` 双选择器），共 **8 条**；
    JS 侧 `--dot` / `--accent` 内联写 **0 处**（原 3 处已清零）。
    t5 仍要**明暗两档实测色点颜色与选中态**（`.acc-dot.on` 在 `views.css:2067`）。

42. **空态 / 错误态 + brand 描边**：`.ty-state*` 样式与 `--brand-ink` token 由 css-eng 补
    （`--brand-ink` 已在 `tokens.css:55,178` = `#14110E`；`.ty-state*` 目前 **0 处**）；
    **BRAND_SVG 描边不再写死 `#04120f`，改走 token**。
    **现状（13:30 实测；captain 13:27 已对本项改判）**：
    - ⚠️ **qa 此前的 ✅ 是错的，captain 已改判**：把 `core.js` 的 BRAND_SVG 记成「已改走 `var(--brand-ink)`」
      属于**文本级通过，实际是渲染回归**。SVG **presentation attribute**（`stop-color=` / `stroke=` / `fill=`）
      的值按**受限 CSS 解析器**处理，**不支持 `var()`** → 判为无效 → 属性被忽略 → 退回初始值：
      `stroke` → `none`（**音符竖线消失**）、`fill` → `black`（**圆点纯黑**）、
      `stop-color` → `black`（**渐变底板从 `#E8B45C→#C97A3C` 变纯黑**）。
    - 现状：`core.js:200` 的 BRAND_SVG **已改成内联 `style="..."`**
      （`style="stop-color:var(--brand-a)"` ×2 / `style="stroke:var(--brand-ink)"` /
      `style="fill:var(--brand-ink)"` ×2）—— 内联 style 走完整 CSS 解析、支持 `var()`，**写法正确**；
      **但按第 52 项口径，文本对了不等于渲染对了，本项仍记「未闭合，待渲染核」**。
    - ✅ `.ty-state*` 已补（`views.css:2766-2819`，含 `.ty-state-error` 的 `role="alert"` 语义）。
    - ❌ **`index.html:80`（brand-dot）与 `index.html:92`（brand）仍硬编码 `#04120f`，
      各 3 处（1 处 stroke + 2 处 circle fill），共 6 处** —— captain 已派 css-eng 修，
      并明确要求**不要**改成 `stroke="var(--brand-ink)"`（会踩同一个坑），必须走 `style=` 或 class。
    - ✅ 三个 token 齐备：`tokens.css:53-55` 与 `tokens.css:176-178` ——
      `--brand-a: #E8B45C` / `--brand-b: #C97A3C` / `--brand-ink: #14110E`。
      `layout.css:48` 的 `linear-gradient(150deg, var(--brand-a), var(--brand-b))` 是 **CSS 属性**，
      支持 `var()`，**不受此坑影响**。
    - **t5 判据（captain 13:27 定的三条，必须浏览器实测，不得用 grep 代替）**：
      ① 登录页与顶栏的 brand 标记：底板是**金色渐变**（不是纯黑）、音符竖线**可见**、
         两个圆点是 `#14110E` 深墨（不是纯黑 `#000`）；
      ② 切浅色 / 暗色 / 高对比三档后，brand 描边与圆点**跟随 token 变化**（不再出现旧值 `#04120F`）；
      ③ 页面**零 console error**，且
         `document.querySelectorAll('.brand svg path, .brand-dot svg path')` 的
         `getComputedStyle(el).stroke` **不是 `none`**。

43. **12 色值 grep 必须大小写不敏感**：原 `app.js:229` 的 BRAND_SVG 用的是**小写** `#04120f`，
    而 `app.js:6358` 的 `ACCENT_PRESETS` 用的是**大写** `#04120F` —— 大小写敏感 grep 会静默漏检。
    **现状（13:22 实测）**：`core.js` 侧已清零（BRAND_SVG 走 `var(--brand-ink)`）；
    大小写不敏感 grep `#04120f` 在 `web/` 下仍命中 **2 行 / 6 处**，全部在 `index.html:80,92`（见第 42 项）。
    **t5 的 12 色值 grep 一律加 `-i` / `(?i)`** —— 本项预警成立且已实际发生。

### K. t4 收口后的现状预备核对（qa 2026-12-11 13:21–13:23 实测；**非验收结论**，t5 仍要重跑）

> t4（js-eng）已 completed。captain 通报：t4 收口阶段用 **vm 加载期冒烟测试**抓到 3 条运行期缺陷，
> **`node --check` 与三道门禁全部抓不到**，只有真正执行代码才会暴露 —— 列为 t5 **必测回归项**。
> captain 另给 t4 自测结论作为判据基线（不必重推、直接核）；qa 已独立核过其中可机械核的部分。

44. **【必测】theme.js 的 ACCENT_KEYS TDZ 崩溃**：`applyTheme` 在模块加载期就会调 `applyAccent`，
    而 `ACCENT_KEYS` / `ACCENT_NAMES` 原先声明在文件末尾 ⇒ 首帧
    `ReferenceError: Cannot access 'ACCENT_KEYS' before initialization`，**整站起不来**。
    已上移到 `theme.js:6-11`（qa 已核：`:10-11` 声明；`:13` `accentKey`、`:22` `applyAccent`、
    `:42` `applyTheme` 内调用、`:126` 模块加载期 `applyAccent(accentKey())` —— 声明确在所有使用点之前）。
    **回归点**：硬刷新后**首帧不能有任何 console error**，主题与强调色正常生效。

45. **【必测】theme.js 悬空片段**：原 `applyAccent` 替换没覆盖干净，旧 `app.js:6396` 的注释行与
    `app.js:6409` 的 `insertAdjacentHTML` 语句被留在新函数体之外，模块一加载就
    `ReferenceError: b is not defined`。已删除。**回归点**：同上，重点看**设置页强调色切换**。

46. **【必测】三个跨模块可变量双轨不同步**：原先在属主模块里是局部 `let`、同时经 `Object.assign`
    导出快照，别的模块读到的永远是初始值。已改为 `TY.state` 真身（`seekDragging` 属主 `player.js`；
    `onlyPlayable` 与 `autoSavePreview` 属主 `views-online.js`；21 处引用全改）。
    **回归点**：① **拖动进度条时不被自动切歌打断**；② 在线搜歌「只播可播」过滤真的生效；
    ③ 预览自动保存真的写盘。

47. **门禁现状（qa 13:21 实测）**：
    - `node tingyu/tools/gates/check_api_contract.mjs` → **exit 0**：
      `后端路由 191 条，前端调用点 149 处` / `去重后唯一字面量 75 个` /
      `ok app.js 里 /api/ 字面量为 0（命中文件：web/app.js）` —— t4 的 API 下沉**已生效**，
      149 / 75 守恒成立（§3 口径）。
    - `check_assets` **全绿**：13 条模块引用存在（`core` / `auth` / `theme` / `tracks` / `player` /
      `queue` / `lyrics` / `views-library` / `views-online` / `views-scrape` / `views-settings` /
      `roots` / `router`）、7 条 `@import` 存在（`css/{tokens,base,layout,components,views,responsive,themes}.css`）、
      入口脚本 `/app.js?v=__ASSET_V__` 与入口样式表 `style.css?v=__ASSET_V__` **各恰好 1 个**、
      `app.js 入口必须位于 web 根` / `style.css 入口必须位于 web 根` 均 ok、
      `web/js 模块未再套加载器（13 个文件）` ok。
    - `node tingyu/tools/gates/run.mjs` → **4/5**，唯一红是 `check_docs_counts`：
      文档 `web 递归 23 文件 / 12665 行` vs 实际 `23 文件 / 12671 行`（差 6 行）。
      修法 `node tools/gates/check_docs_counts.mjs --fix`（**归 t3 跑，qa 不跑 `--fix`**）。t5 目标仍是 **5/5**。

48. **门禁裁判字节（t15 已 pass、0 findings；qa 已核 sha256 与 captain 给的一致）**：

    | 文件 | sha256 |
    |---|---|
    | `check_api_contract.mjs` | `950c607432f098bc486e20b7ebbaaa71e5d96adf643f9e8c162cd3b935b01cee` |
    | `check_assets.mjs` | `899cd087f27c56f0190288e8bcf28faa78d3d3419fe549160c3bdb0c96f0089d` |
    | `README.md` | `d9922615d60cf8b14ec40dbe232d40f86f8feb719ec90176ef5a1dd1a7d1c642` |

    **t5 引用这一版，不要用 t13 的**（t13 评审的是更早的字节）。

49. **拆分口径（qa 13:21 实测，与 t4 自测一致）**：经典脚本 + `window.TY` 命名空间 + `app.js` 串行加载器
    （**不是 ESM**）；`app.js` 6746 行 → **87 行**装配器；**13 个模块合计 7,150 行**
    （`views-settings.js` 2080 / `views-online.js` 1891 / `views-library.js` 560 / `core.js` 504 /
    `views-scrape.js` 459 / `router.js` 414 / `player.js` 397 / `lyrics.js` 336 / `theme.js` 197 /
    `tracks.js` 95 / `queue.js` 81 / `auth.js` 75 / `roots.js` 61）；全部 JS 合计 7,237 行。
    t4 自测称 196 个导出函数 + 181 个顶层函数已在 vm 冒烟里逐个调用过 —— **t5 不重推，按第 44–46 项实测回归**。

50. **对比度判据基线（t4 自测，qa 未重算）**：WCAG 2.1，surface `#EFE9DF` / sunken `#E2DACD` / wash = accent@6%：
    orange `#744A0D` **6.38 / 5.55 / 5.83**、cyan `#075A51` **6.71 / 5.85 / 6.11**、
    blue `#09528E` **6.67 / 5.80 / 6.08**、purple `#5A3FA0` **6.55 / 5.71 / 6.01** ——
    12 组全 ≥4.5:1，最低 **5.55:1**。色值唯一来源 `css/tokens.css:253-320`
    （`html[data-accent=…]` 浅色 253-288 + `html.dark[data-accent=…]` 暗色 289-320），
    JS 只 `setAttribute('data-accent', k)`，**不写内联 `--accent*`**（qa 已核：JS 侧 `--accent` / `--dot` 内联写 **0 处**）。
    ⚠️ t5 仍要**独立复算**，并在**高对比档**（`tokens.css:362-363` `--accent: #6B430A` / `:391-392` `--accent: #FFC860`）下实测。

51. **DOM id 预备核对（qa 13:23 实测）**：`index.html` 静态 id **115 个** = 基线 §2.1 的 **71 个全部仍在
    （0 删除 / 0 改名）** + **45 个** `<symbol id="i-*">`（sprite）。`index.html` 185 行 → **231 行**
    （+46 行为 sprite 定义）。§2.5 口径「静态 71 个 id 必须不变」**当前成立**；
    t5 仍要核 §2.2 的 225 个 `#id` 引用与 §2.3 的 159 个动态 id 未减少。

52. **口径修正（captain 13:27 裁定，适用于本基线全部条目）**：**「改对了字面、渲染却坏了」的项，
    文本核对一律记为未闭合，只有渲染核过才算闭合。** 这与 §I 的「门禁绿不等于收工」是同一条纪律：
    - 门禁 / grep / 静态计数只能证明「字面写对了」，不能证明「浏览器里画对了」；
    - SVG presentation attribute 不支持 `var()`（第 42 项）、CSS 变量未定义时静默失效、
      `<use>` 指向不存在的 symbol 时静默空白、`stop-color` 退回 `black` —— **这四类都没有任何报错**；
    - 因此本基线里凡是标 ✅ 的**静态**结论，t5 一律要再过一遍**渲染实测**才能判闭合；
    - 报告里必须写清「静态核」与「渲染核」两种状态，**不得混用**。
    ⚠️ 本项是本次重构最贵的一条教训：第 42 项 qa 先记了 ✅，captain 用一次 grep + 一次 SVG 规范推理就推翻。

53. **`icon(` 计数差额已核（qa 报 75 vs js-eng 自报 72）**：**两个数都不对，真实调用点是 71**。
    - qa 此前报的 **75** 是**裸子串** `icon(` 计数，把 `favIcon(` ×3 与 `setPlayIcon(` ×5 也算进去了
      （`favIcon`：`core.js:464` / `router.js` / `tracks.js` 各 1 处；`setPlayIcon`：`lyrics.js` 1 处 +
      `player.js` 4 处）；
    - 精确计数（正则 `(?<![\w$])icon\(`，排除 `favIcon` / `setPlayIcon`）：
      **`icon(` = 67 处**（views-online 18 / views-settings 11 / tracks 9 / views-library 9 /
      theme 5 / views-scrape 5 / core 4 / queue 3 / lyrics 1 / player 1 / roots 1）
      + **`iconInline(` = 4 处**（views-library 2 / views-online 2）= **71 处**；
    - js-eng 自报 **72**，与 qa 实测 **71 差 1** —— **captain 13:33 裁定：以 71 为准，不追 js-eng 的 72**
      （大概率是把 `core.js:363` / `:366` 的**定义行** `const icon = (name, cls) =>` 计入了）。
      判据仍是「引用 ⊆ 定义」+ 渲染核。
    - 顺带记录实现细节：`core.js:363-367` 的 `icon()` / `iconInline()` 都产出
      `<svg class="ico" aria-hidden="true" focusable="false"><use href="#i-${name}"></use></svg>`；
      `iconInline()` 刻意用**不带引号的属性**（注释在 `core.js:365`），因为它要嵌进
      `onerror="..."` 属性值里（`views-library.js:492` / `views-online.js:723`）。
      ⚠️ 这 4 处 `window.TY.iconInline('music')` 是**内联事件处理器属性**，若将来上严格 CSP
      （禁 `unsafe-inline`）会全部失效 —— **captain 13:33 裁定：本轮只记录不动，不列入验收**，
    但已作为**将来项**固定在 **§9**，不随本轮收口消失。

54. **【t16 收口 · 判据加严】icon 符号「引用 ⊆ 定义」只能靠运行时渲染核闭合，静态提取会漏判**
    - **t16 已收口**（designer 只改 `docs/tingyu/UI-REFACTOR-SPEC.md`，1282 → 1287 行 / 89,398 → 92,454 B，v1.0 → v1.1）：
      §4.3 `:451` 新增 `i-arrow-right`、`:462` 合计 44→45（通用操作 13→14）、
      `:515` 与 `:1110` 两条 grep 判据 44→45。
      **归组与 captain 任务描述不同**：captain 写「归入导航组」，designer 放进了**通用操作组** ——
      理由是 `i-arrow-left` / `i-arrow-up` / `i-arrow-down` 实际都在通用操作组（§4.3 表头 `:443`），
      且 `index.html:66` 的 `i-arrow-right` 正夹在 `:65 i-arrow-left` 与 `:67 i-arrow-up` 之间。
      **captain 13:38 认可此判断**（强行放导航组会让清单与 index.html 物理顺序、组内计数双重不符）。
    - **陷阱一（designer 已写进规范 §4.3）**：JS 侧写作 `icon('arrow-right')` **不带 `i-` 前缀**
      （`core.js:363-364` 内部拼 `#i-${name}`）—— 用 id 字面量 grep 会把**活符号判成死的**。
    - **陷阱二（captain 13:38 新发现：字面量提取同样不够）**：`web/js` 有 3 处 icon 调用的实参是**变量** ——
      - `core.js:487` `b.innerHTML = icon(m)`，`m` 来自 `core.js:486`
        `S.mode === 'single' ? 'mode-one' : S.mode === 'shuffle' ? 'mode-shuffle' : 'mode-loop'`。
        其中 `i-mode-loop` 另有静态引用（`index.html:154` `<use href="#i-mode-loop">`），
        而 **`i-mode-one` 与 `i-mode-shuffle` 只经这一条变量路径可达** ——
        纯字面量 + `<use>` 提取会把这两个**误判为死符号**（captain 第一遍就是这么误判的：
        defined=45 / usedUnique=43 / 疑似死符号 2 个）。
      - `core.js:478` `el.innerHTML = icon(g)`，`g` 来自 `core.js:475` `paused ? 'play' : 'pause'`。
      - `core.js:454` `${icon(o.icon)}` —— 名字来自**数据对象**，**任何静态检查都无法闭合**。
      - qa 13:39 复核：以上行号**全部无误**；另 `core.js:467`
        `favIcon = (on) => icon(on ? 'heart-fill' : 'heart')` 同属变量路径。
        （qa 此前口头记的 `core.js:464` / `:483` **有误**，以本行为准。）
    - ⇒ **「引用 ⊆ 定义」的最终保证只能是运行时渲染核**：`getBBox().width > 0` + 控制台零 error
      + 切主题后 `<use>` 引用不失效。
    - **【已知现象 · 不是缺陷】静态提取 43 ≠ 定义 45**：字面量 / `<use>` 提取**只能证明 43 个符号被显式引用**；
      `i-mode-one` 与 `i-mode-shuffle` 经 `core.js:486-487` 变量路径可达，**勿按死符号判红**。
    - captain 13:38 复算结论：**45 定义 / 0 重复 id / 0 未定义引用 / 0 真死符号**。

## 7.2 t8（无障碍 P0）浏览器实测项 —— qa 独立核对已落定

> **背景**：t8 已于 13:35 收口（js-eng 报 7 条 acceptance 全 passed、4 条 verify 全绿）。
> t8 只动了 `web/js` 下 7 个文件：`core` / `router` / `queue` / `roots` / `lyrics` / `player` / `views-library`；
> `app.js`、`index.html`、`style.css`、`css/`、`tools/gates`、Go 代码**零改动**。
> captain 13:35 下发 8 条 t5 浏览器实测项；qa 13:37–13:39 逐条静态核对，结论如下。
> ⚠️ 按第 52 项口径：**以下全部是「静态核」，渲染核一律未做**（留到 t5 浏览器实测）。

55. **【必测 · 真实双触发】`#upZone` 上传热区上 Enter/Space 会调两次 `input.click()`**
    - `views-scrape.js:42` `<div class="dropzone" id="upZone" tabindex="0" role="button" aria-label="上传音乐文件">`
      带**静态显式 `role="button"`**，且**自带**两个监听器：
      - `views-scrape.js:190` `zone.onkeydown = (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); input.click(); } }`
      - `views-scrape.js:189` `zone.onclick = (e) => { if (e.target === zone || e.target.classList.contains('dz-main')) input.click(); }`
    - 全局兜底 `router.js:290-296`（`document` keydown 冒泡，匹配
      `[role="tab"],[role="button"],[role="switch"],[role="link"]`，动作是 `e.preventDefault(); t.click();`）
      **会再触发一次 `zone.onclick`** ⇒ 一次按键里 `input.click()` 被调**两次**。
    - **关键原理**：`e.preventDefault()` 只能顶掉**浏览器默认动作**，**顶不掉其它 JS 监听器** ——
      所以 `router.js:286-289` 的注释（只对「无自带 keydown 的原生元素」成立）在这里**不适用**。
    - 附带缺口：`zone.onkeydown` 只认 `'Enter'` 与 `' '`，全局兜底还认 `'Spacebar'`。
    - **浏览器实测要判什么**：浏览器可能合并第二次 `input.click()`（表现为无异常），
      也可能开两个文件选择器或关掉后重开 —— **必须实测确认用户可见症状**，再决定是否算缺陷。

56. **【必测 · captain 第 1 条的前提不成立】`views-scrape.js:298` 不存在双触发**
    - `a11yToggles` 定义 `core.js:333-346`（`.tabs`→`role="tablist"`、`.tab`→`role="tab"`+`tabindex=0`+`aria-selected`、
      `.chip`→`role="button"`+`tabindex=0`+`aria-pressed`），导出 `core.js:501`；
      **全仓只有一处调用：`views-online.js:298` `a11yToggles(view)`** —— `views-scrape.js` **从不调用**。
    - 因此 `views-scrape.js:298` 的 `<button type="button" class="chip scr-mchip…">`（原生按钮）
      **拿不到显式 `role="button"`**，全局兜底**不会**命中它 ⇒ **无双触发**。
    - views-online 里的 `.chip` 全是 `<span>`（`views-online.js:145,272,281,282,283,286,288`）与
      `<div class="chips">` 容器，**非原生、无自带 keydown**；该文件唯一的 Enter 处理在
      `views-online.js:385`（`#onlineQ` 搜索框）⇒ **单次触发**。
    - `#pLyric`（`index.html:146` `<div class="p-lyric" id="pLyric" role="button" tabindex="0" aria-label="查看完整歌词">`）
      **无自带 keydown**，只有 `lyrics.js:301` `$('#pLyric').onclick = openLyrics;` ⇒ **单次触发**
      （t8 之前该元素键盘完全不可激活，t8 修好了）。

57. **焦点陷阱栈（4 处 `trapFocus`）已核**
    - 定义 `core.js:400`、导出 `core.js:549`；复用点：
      `core.js:113`（`dialog()`，`initial: 'input,select'`，`defer: 50`）、
      `roots.js:37`（`#rootsModal`）、
      `lyrics.js:277`（`#lyricsPage`，`initial: '#lyClose'`，`defer: 60`）、
      `queue.js:80`（`#queueDrawer`，`initial: '[data-close]'`，`defer: 60`）。
    - 浏览器实测：四个容器打开后 Tab / Shift+Tab 应在容器内循环，不应跑到背景元素。

58. **Esc 关闭顺序已核**：`router.js:278-285` 的 document keydown ——
    `inEditable(e.target)` 早退 → `.sidebar.open` 则 `closeSidebar()` → 否则 `closeLyrics()`；
    歌词页自己的 Esc 由其 `trapFocus` 接管。

59. **Space 劫持守卫**：`ACTIVATABLE_SEL` 实际在 **`router.js:345`**（captain 报 351，**偏 6 行**），
    用于 `router.js:350` 命中即 return；值为
    `'button,a[href],[role="button"],[role="tab"],[role="switch"],[role="link"],summary'`。
    另有 `router.js:348` 的 `input, textarea, select, [contenteditable]` 早退。

60. **`#menuBtn` 的 `aria-expanded` 同步已核**
    - `index.html:118` `<button class="icon-btn only-mobile" id="menuBtn" type="button" title="菜单"
      aria-label="打开导航" aria-expanded="false" aria-controls="nav">`；
    - `router.js:268-270` `syncMenuBtn(open)` 写 `aria-expanded`；
      `router.js:276` 初始化 `syncMenuBtn(false)`；`router.js:328-332` `#menuBtn.onclick` 开合时同步；
    - `router.js:339` `if (e.target.closest('.sidebar, #menuBtn')) return;` —— 点外部关闭侧栏抽屉。

61. **三个滑块的 `aria-valuetext` 已核（三滑块 × 三时机全覆盖）**
    - 定义 `core.js:389-390` `syncSeekAria(el, cur, dur)` → `"${ariaTime(cur)}，共 ${ariaTime(dur)}"`；
      `core.js:393` `syncVolAria` → `"音量 N%"`；导出 `core.js:544`。
    - 开场：`router.js:374-376`（`#volume` / `#seek` / `#lySeek`）+ `player.js:191`；
      timeupdate：`player.js:327`（`#seek`）、`lyrics.js:67`（`#seek`）、`lyrics.js:242`（`#lySeek`）；
      input：`player.js:343-345`（`#seek`）、`player.js:347`（`#volume`）、`lyrics.js:322-324`（`#lySeek`）。

62. **`prefers-reduced-motion` 已核（0 处硬编码平滑）**
    - `core.js:375` `motionOK`、`:381` `scrollBehavior = () => (motionOK() ? 'smooth' : 'auto')`、
      `:382` `smooth(el)`；导出 `core.js:525,532`。
    - 调用点全部走 `scrollBehavior()`：`lyrics.js:119`、`router.js:201`、`views-library.js:164`。
    - 机械核：`web/js` 下 `behavior: 'smooth'` 硬编码 **0 处**。
    - 浏览器实测：开启「减少动态效果」后，进度跳转 / 歌词滚动 / 路由滚动应立即到位而非动画。

63. **BRAND_SVG 渲染核 —— 保持「未闭合」**（见第 42 项与 captain 13:27 改判）
    - `core.js:200` 的写法已改为内联 `style="stop-color:var(--brand-a)"` ×2 /
      `style="stroke:var(--brand-ink)"` / `style="fill:var(--brand-ink)"` ×2
      （`fill="none"` 与 `fill="url(#tyBrandG)"` 保留为 attribute）—— **写法正确**，
      但按第 52 项口径**仍记未闭合**，须浏览器实测三条：①底板金色渐变（不是纯黑）、音符竖线可见、
      两圆点 `#14110E`；②切浅/暗/高对比三档后跟随 token；③零 console error 且
      `getComputedStyle(el).stroke !== 'none'`。
    - 另注：`web/js` 下 `="var(` 出现 **0 处**（无其它同类 SVG attribute 踩坑）。

64. **【qa 独立发现 · 非双触发】`.rail-card` 的 `role="listitem"` 语义问题**
    - `views-library.js:48` `<article class="card rail-card" data-href="…" role="listitem" tabindex="0">`；
      自带 keydown `views-library.js:185-190`（`preventDefault()` + `el.click()`），
      且 `role="listitem"` **不在**全局兜底选择器里 ⇒ **单次触发，无双触发**。
    - 但 `role="listitem"` + `tabindex="0"` 对一个行为等同**链接**的卡片是语义问题：
      读屏会播报「列表项」而非按钮/链接，且 `role="listitem"` 要求父级有 `role="list"`。
      **本轮只记录，是否要修由 captain 裁定**（t8 未覆盖此项）。

## 8. 服务启动参数（浏览器实测用）

`tingyu/main.go` 第 159–178 行：

| 参数 | 默认值 | 说明 |
|---|---|---|
| `-library` | `/music` | 音乐库目录，多个用 `;` 分隔 |
| `-data` | `/data` | 数据目录（索引/封面/歌词） |
| `-addr` | `:52100` | 监听地址 |
| `-user` / `-pass` | `admin` / `admin` | 管理员账号 |
| `-base-path` | 空 | 反代子路径前缀 |
| ~~`-tls-cert` / `-tls-key` / `-tls-addr`~~ | — | 2026-12-13 移除：TLS 交给外部反向代理，程序只监听明文 HTTP |
| `-online-url` / `-online-token` | 空 | musicdl sidecar |
| `-scan-interval` | `0` | 自动扫描间隔，0 = 关闭 |

环境变量同名：`SY_LIBRARY` / `SY_DATA` / `SY_ADDR` / `SY_ADMIN_USER` / `SY_ADMIN_PASS` 等。

## 9. 本基线的已知局限

- 字形的「注释内 / 渲染内」没有可靠的机器判定（见 §0），表 A/B/C 的分类基于**示例行人工核对**，
  同一字形在不同行可能跨类（`←` 即是）。替换前请按给出的行号逐处确认。
- 本快照只覆盖 `app.js` / `style.css` / `index.html` 三个文件。
  `web/` 下另有 `favicon.svg`、`manifest.json`（本次未纳入基线）；
  **`web/` 下没有 `sw.js`**，不需要核对预缓存清单。
- **【将来项 · 不属本轮验收】CSP 与内联事件处理器**：`views-library.js:492`、`views-online.js:723`
  的 `onerror="..."` 属性里内联调用了 `window.TY.iconInline('music')`（共 4 处）。
  `iconInline()`（`core.js:366-367`）刻意用**不带引号的属性**就是为了塞进属性值（注释在 `core.js:365`）。
  将来若上严格 CSP（禁 `unsafe-inline`）这 4 处会全部失效 ——
  **captain 13:33 裁定：本轮只记录不动**，留待 CSP 收紧时处理，**不随本轮收口消失**。
