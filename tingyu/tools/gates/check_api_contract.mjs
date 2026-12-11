// 门禁 2/3：前端调用的 API 必须在后端注册
//
// 为什么需要：Go 的 mux.Handle("/", spa) 会把未注册的 /api/* 兜成 200+整页 HTML，
// 前端 parse 失败就报「服务端不支持 / 版本过低」。这类 bug 在运行时才暴露，
// 而且现象极具误导性（客户端弹「音乐应用版本过低」）。所以提交前静态比对一次。
//
// 判据：
//   1. web/ 下**递归**所有 .js（app.js 以及模块化后的 web/js/*.js 等子目录）里
//      出现的每个 /api/... 字面量，必须能匹配到一条 HandleFunc 注册；
//   2. 允许 tools/gates/api-allowlist.txt 里逐行登记例外（每行一条，前缀匹配）。
//   3. **app.js 里的 /api/ 字面量必须为 0**（规范 §6.1 已裁定口径，2026-12-11）：
//      原规范把「app.js 里 /api/ = 0」与「总数 = 149 且集合一致」留成二选一，
//      captain 裁定选前者 —— 机械可断言、不绑历史快照（后者会随施工反复变红）。
//      语义是「app.js 的 /api/ 字面量 ⊆ 白名单」，白名单 = tools/gates/appjs-api-allowlist.txt
//      （每行一个字面量 + 理由；文件不存在或为空即零豁免）。
//      ✅ t4 已落地（2026-12-11）：app.js 重写为 74 行加载器、0 处 /api/，本条已转绿
//      （当前树 191 路由 / 149 调用点 / 75 唯一字面量 + 「ok app.js 里 /api/ 字面量为 0」）。
//      ⚠️ t13 F2：**找不到任何 app.js 即 FAIL**。原先 app.js 完全不存在时走
//      `appCalls.length === 0` 分支打印 ok 并 exit 0 —— 删掉 app.js 就「全绿」，是假绿。
//      现在判据 3 的 ok 分支只在「找到 app.js 且其 /api/ 为 0（或全部已豁免）」时成立。
//   4. 红线：禁止把 /api/ 拆成模板片段或字符串拼接（`${base}/api/x`、`'/api' + '/x'`），
//      正则抓不到就等于静默漏检 —— 拆了必须红。
//      ⚠️ 口径澄清（t11 F5 更正）：`` `/api/${x}` `` **主正则抓得到**（字面量从引号起
//      就是 /api/，后半段插值不影响捕获），它不是漏检形态。真正漏检的是**前缀动态**：
//      `` `${base}/api/x` ``、`'/api' + '/x'`、`'/' + 'api/x'`，以及判据 5 的基址常量。
//      别再把 `` `/api/${x}` `` 当反例写进注释/文档 —— 会误导后续施工。
//   5. 红线：禁止用**基址常量**拼路径（t11 F1）。`const API_BASE = '/api'` 之后
//      `API_BASE + '/playlist'`、`` `${API_BASE}/playlist` ``、`'/x' + API_BASE`
//      都能绕过判据 1 的字面量正则 —— t4 抽 API_BASE 正是最自然的写法，必须红。
//      **追踪范围**：同一个文件内 `(const|let|var) IDENT = '/api'` 或 `'/api/'`
//      （字面量恰为 /api 前缀、不含更多路径段）的声明，**声明本身即判红**，
//      并额外标出该标识符的三类拼路径用法（`IDENT + '…'`、`${IDENT}/…`、`'…' + IDENT`）。
//      声明本身判红是刻意的：常量一旦存在，其产出就不可静态核验，且跨文件 import
//      进来的常量在本文件追不到（但导出它的那个文件里的声明一定红）。
//      **不覆盖的形态**（写明，避免误以为全覆盖）：
//        - 跨文件/跨模块传递的基址（`window.API_BASE = '/api'`、对象属性
//          `cfg.base = '/api'`、解构/函数参数传入），本文件没有 const/let/var 声明就追不到；
//        - 变量重赋值、计算属性、别名再赋值（`const B = API_BASE`）；
//        - 字符串里恰好出现同名**标识符**但不在拼接上下文（不判红，避免误伤）。
//      ⚠️ 声明形态的误伤面（t13 F1，**只改口径，不收窄判据**）：`(const|let|var) IDENT = '/api'`
//      这个形状即使出现在**字符串/模板文本**里也会判红（例：帮助文案、代码示例里写出
//      `` const X = '/api' ``）。BASE_DECL 不区分代码与字符串（只有注释被剥离）。
//      规避方式：改写措辞，不要在字符串里写出 `const X = '/api'` 的字面形状。
//      声明本身判红是刻意取舍，不为此收窄 —— 见上面「声明本身判红是刻意的」。
//      红线扫描前会**剥离注释**（块注释 + 行注释，t11 F3）：注释里写反例不得判红。
//      只对红线生效；判据 1 的主扫描不动，保住「149 调用点」这条历史基线。
// 匹配规则：${...} 与 {id} 视为通配一个路径段；字面量是某条路由的前缀也算命中
// （前端常写成 '/api/playlist/' + id 这种拼接）。
// 注意：扫描必须递归。模块化后调用点会散落到 web/js/ 下，只扫 web/ 顶层会让
// 门禁静默变弱（漏扫 = 漏报）。
//
// 实测基线（2026-12-11）：后端 191 条 HandleFunc；前端 149 个调用点（t4 后已下沉到
// web/js/*.js，app.js 为 74 行加载器），去重后 75 个唯一字面量（§11.2 的验收 grep
// 基线是 75 唯一，不是 149）。
// 文件数不在本门禁里硬编码 —— 计数一致性由 check_docs_counts.mjs 负责。
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const fails = [];

function goRoutes() {
  const routes = [];
  for (const f of readdirSync(ROOT)) {
    if (!f.endsWith(".go") || f.endsWith("_test.go")) continue;
    const src = readFileSync(join(ROOT, f), "utf8");
    for (const m of src.matchAll(/HandleFunc\(\s*"((?:[A-Z]+ )?\/[^"]*)"/g)) {
      const raw = m[1];
      const path = raw.includes(" ") ? raw.split(" ")[1] : raw;
      routes.push({ file: f, path });
    }
  }
  return routes;
}

// 递归收集 web/ 下所有 .js（跳过 sw.js、node_modules 与隐藏目录）。
// 排除规则与 check_docs_counts.mjs 保持一致：sw.js（Service Worker）、node_modules、
// 隐藏目录，以及临时探针（文件名以 `_` 开头或含 `.probe.` / `.tmp.`）。
const isProbeName = (name) => name.startsWith("_") || name.includes(".probe.") || name.includes(".tmp.");
function walkJs(dir, base, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const name = e.name;
    if (name === "node_modules" || name.startsWith(".")) continue;
    const abs = join(dir, name);
    const rel = base ? `${base}/${name}` : name;
    if (e.isDirectory()) walkJs(abs, rel, out);
    else if (name.endsWith(".js") && name !== "sw.js" && !isProbeName(name)) out.push({ abs, rel });
  }
  return out;
}

// 把注释抹成空格（保持长度与换行，行号不漂移）。**只用于红线扫描**。
// 保守启发式，避免误吃字符串里的 "//"：
//   - 块注释 /* … */：无条件抹掉（字符串里出现 "/*" 极罕见）；
//   - 行注释 //：只有前面是行首空白或 ; { } ( ) = , 之一才认定
//     （"https://" 前面是 ':'、字符串里的 "//" 前面是引号，都不会被吃掉）。
function maskComments(src) {
  const block = src.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));
  return block.replace(/(^|[\s;{}()=,])(\/\/[^\n]*)/g, (m, p1) => p1 + " ".repeat(m.length - p1.length));
}

// 基址常量声明：字面量恰为 /api 或 /api/（不含更多路径段）。
const BASE_DECL = /(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(["'`])\/api\/?\2/g;

function frontPaths() {
  const web = join(ROOT, "web");
  if (!existsSync(web)) {
    console.error(`FAIL 找不到 ${web}`);
    process.exit(1);
  }
  const out = [];
  const splitHits = [];
  const files = [];
  for (const f of walkJs(web, "")) {
    files.push(`web/${f.rel}`);
    const src = readFileSync(f.abs, "utf8");
    const re = /["'`](\/api\/[^"'`\s]*)["'`]/g;
    for (const m of src.matchAll(re)) {
      const lit = m[1];
      const line = src.slice(0, m.index).split("\n").length;
      out.push({ file: `web/${f.rel}`, line, path: lit });
    }
    const code = maskComments(src);
    const lineOf = (idx) => src.slice(0, idx).split("\n").length;

    // ---- 红线：/api/ 被拆进模板片段 / 字符串拼接，正则抓不到 ----
    // 合法：字面量从引号起就是 /api/…（含 `/api/${x}`、`/api/x/${id}` 这种后半段插值
    // —— 它们主正则抓得到，不属于漏检形态）。
    // 违规（前缀被拆开，上面的正则一条都抓不到，等于静默放行）：
    //   `${base}/api/x`（插值紧接 /api/）  `'/api' + '/x'`  `'/' + 'api/x'`
    // 只盯「插值/引号紧接 /api/」这种前缀动态的形态：大段 HTML 模板里静态出现的
    // /api/ 不是拆分，不判红（否则会误伤渲染模板）。
    for (const m of code.matchAll(/\$\{[^}`]*\}\s*\/api\//g)) {
      const line = lineOf(m.index);
      splitHits.push({ file: `web/${f.rel}`, line, text: m[0].replace(/\s+/g, " ").slice(0, 80) });
    }
    for (const m of code.matchAll(/["'`]\/api["'`]\s*\+|["'`]\/["'`]\s*\+\s*["'`]api/g)) {
      const line = lineOf(m.index);
      splitHits.push({ file: `web/${f.rel}`, line, text: m[0].replace(/\s+/g, " ").slice(0, 80) });
    }

    // ---- 红线：基址常量拼路径（t11 F1） ----
    for (const d of code.matchAll(BASE_DECL)) {
      const id = d[1];
      const dLine = lineOf(d.index);
      splitHits.push({
        file: `web/${f.rel}`,
        line: dLine,
        text: `基址常量声明 ${d[0].replace(/\s+/g, " ").slice(0, 60)}`,
      });
      const uses = [
        new RegExp(`(?<![\\w$.])${id}(?![\\w$])\\s*\\+\\s*["'\`]`, "g"),
        new RegExp(`\\$\\{\\s*${id}\\s*\\}\\s*\\/`, "g"),
        new RegExp(`["'\`]\\s*\\+\\s*${id}(?![\\w$])`, "g"),
      ];
      for (const re of uses) {
        for (const m of code.matchAll(re)) {
          splitHits.push({
            file: `web/${f.rel}`,
            line: lineOf(m.index),
            text: `基址常量 ${id} 参与拼路径：${m[0].replace(/\s+/g, " ").slice(0, 60)}`,
          });
        }
      }
    }
  }
  return { calls: out, splitHits, files };
}

// 两份白名单语法统一（t11 F6）：每行 `值 [可选的 # 理由]`，整行以 # 开头为注释。
// api-allowlist.txt（判据 2 的例外，前缀匹配）与 appjs-api-allowlist.txt（判据 3 的
// 豁免，整串精确匹配）共用同一个解析器 —— 同一目录不允许两套语法。
// 兼容：原来只有纯前缀的 api-allowlist.txt 条目照旧生效（值 = 第一个空白前 token）。
function parseAllowList(p) {
  const out = [];
  if (!existsSync(p)) return out;
  for (const raw of readFileSync(p, "utf8").split("\n")) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const value = line.split(/\s+/)[0];
    const reason = line.slice(value.length).trim().replace(/^#\s*/, "");
    out.push({ value, reason });
  }
  return out;
}
const allowPath = join(ROOT, "tools/gates/api-allowlist.txt");
const allow = parseAllowList(allowPath).map((e) => e.value);

const segs = (p) => p.split("?")[0].replace(/\/+$/, "").split("/").filter(Boolean);
const norm = (s) => (/^\$\{.*\}$/.test(s) || /^\{.*\}$/.test(s) || s === "*" ? "*" : s);

function matches(lit, route) {
  const a = segs(lit).map(norm);
  const b = segs(route).map(norm);
  for (let i = 0; i < a.length; i++) {
    if (i >= b.length) return false;
    if (a[i] !== "*" && b[i] !== "*" && a[i] !== b[i]) return false;
  }
  return true;
}

const routes = goRoutes();
const { calls, splitHits, files } = frontPaths();

// ---- 红线：拆成模板片段 / 拼接 / 基址常量 ----
// 先报红线（t11 F4）：零调用、零路由早退不得吞掉红线诊断 —— 有命中照样 FAIL。
for (const h of splitHits) {
  console.error(`  FAIL ${h.file}:${h.line} 把 /api/ 拆进了模板片段/拼接（正则抓不到，会静默漏检）：${h.text}`);
  fails.push(`${h.file}:${h.line} 拆分 /api/`);
}

console.log(`后端路由 ${routes.length} 条，前端调用点 ${calls.length} 处`);
// §11.2 的验收 grep 基线按「去掉 ?query 之后的字面量」去重（2026-12-11 实测 = 75）。
const uniqRaw = new Set(calls.map((c) => c.path));
const uniqNoQuery = new Set(calls.map((c) => c.path.split("?")[0]));
console.log(
  `去重后唯一字面量 ${uniqNoQuery.size} 个（去掉 ?query 后去重，§11.2 验收基线 75；含 query 的原始字面量 ${uniqRaw.size} 个）`
);

// 零路由 / 零调用仍然是 FAIL（exit 1），但不再早退 —— 否则上面的红线诊断会被吞掉。
if (!routes.length) {
  console.error("  FAIL 没有解析到任何 HandleFunc 路由（Go 源码缺失或注册方式已变）");
  fails.push("零路由");
}
if (!calls.length) {
  console.error("  FAIL web/ 下没有解析到任何 /api/ 调用（前端文件缺失或已改结构）");
  fails.push("零调用");
}

// ---- app.js 里 /api/ 字面量必须为 0（白名单 ⊆ 语义） ----
// t11 F2：按**基名**识别 app.js —— web/app.js 与 web/js/app.js 都算。
// 早先用精确路径 `c.file === "web/app.js"`，app.js 一挪进 web/js/ 自检就静默报
// 「为 0」并整体 exit 0（假绿）。入口位置本身由 check_assets 把关（入口脚本必须
// 位于 web 根），这里只负责「凡是 app.js 都不许留 /api/ 字面量」。
// t13 F2：app.js **完全不存在**时同样不得报 ok —— `appCalls.length === 0` 既可能是
// 「app.js 干净」也可能是「根本没有 app.js」，必须靠文件列表区分，否则删掉 app.js 就全绿。
const isAppJs = (file) => file === "web/app.js" || file.endsWith("/app.js");
const appAllowPath = join(ROOT, "tools/gates/appjs-api-allowlist.txt");
const appAllow = new Map(parseAllowList(appAllowPath).map((e) => [e.value, e.reason]));
const appJsFiles = files.filter(isAppJs);
const appCalls = calls.filter((c) => isAppJs(c.file));
const appViolations = appCalls.filter((c) => !appAllow.has(c.path));
if (!appJsFiles.length) {
  console.error(
    "  FAIL web/ 下找不到任何 app.js（web/app.js 与 web/js/app.js 都不存在）" +
      " —— 判据「app.js 里 /api/ 必须为 0」无从成立，删掉入口脚本会让本门禁假绿"
  );
  fails.push("找不到任何 app.js");
} else if (appViolations.length) {
  const exempted = appCalls.length - appViolations.length;
  const hitFiles = [...new Set(appCalls.map((c) => c.file))].join("、");
  console.error(
    `  FAIL app.js 里 /api/ 字面量 实际 ${appViolations.length} 处` +
      (exempted ? `；另有 ${exempted} 处已由 tools/gates/appjs-api-allowlist.txt 豁免` : "") +
      ` —— 规范 §6.1 裁定：app.js 内 /api/ 必须为 0，调用下沉到 js/core.js 的 api() 与各视图模块` +
      `（命中文件：${hitFiles}）`
  );
  fails.push("app.js 仍有未豁免的 /api/ 字面量");
} else {
  console.log(
    appCalls.length
      ? `  ok  app.js 的 ${appCalls.length} 处 /api/ 字面量全部已豁免（tools/gates/appjs-api-allowlist.txt）`
      : `  ok  app.js 里 /api/ 字面量为 0（命中文件：${appJsFiles.join("、")}）`
  );
}

if (routes.length) {
  const seen = new Set();
  for (const c of calls) {
    const key = c.path;
    if (seen.has(key)) continue;
    seen.add(key);
    if (allow.some((p) => c.path.startsWith(p))) continue;
    if (routes.some((r) => matches(c.path, r.path))) continue;
    console.error(`  FAIL ${c.file}:${c.line} 调用了未注册的 ${c.path}`);
    fails.push(c.path);
  }
}

if (fails.length) {
  if (fails.some((f) => f.startsWith("/api/"))) {
    console.error("\n有前端调用点在后端找不到路由（运行时会被 SPA 兜成 HTML）");
  }
  console.error(`\n${fails.length} 项未通过（API 契约门禁）`);
  process.exit(1);
}
console.log("\nAPI 契约门禁通过");
