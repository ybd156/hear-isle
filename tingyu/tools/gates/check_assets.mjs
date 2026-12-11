// 门禁 1/3：前端资产与缓存版本
//
// 为什么需要：index.html 用 ?v= 给 style.css / app.js 做缓存击穿。
// 改完前端忘了升版本，用户拿到的是旧 JS，表现成「改了没效果」；
// 引用了不存在的文件则整页白屏。这两条都必须在提交前红。
//
// 判据（任一不满足即 exit 1）：
//   1. index.html 引用的本地 css/js 文件都必须存在；
//   2. 所有 ?v= 必须是同一个值（版本号只有一处真相）；
//   3. app.js / style.css 的引用必须带 ?v=（否则改完必被缓存）；
//   4. 不允许把本地资产指到 http(s):// 外链（离线环境会白屏）。
//   5. ?v= 必须是占位符 __ASSET_V__，由 main.go 的 serveIndex 在出网前替换成
//      appVersion + 构建戳 —— 写死版本号就等于「改完前端还得记着手改」，
//      漏改一次用户拿到的还是旧 JS。
//   6. style.css（及 web/css/*.css）里 @import 的目标文件必须存在——**含裸路径**
//      （`@import "css/tokens.css"` / `@import url(css/tokens.css)`）：CSS 没有包
//      说明符语义，裸路径一律按「相对当前文件目录」解析，写错就是 404 白屏；
//   7. app.js（及 web/js/*.js）里相对路径 import / 脚本引用的目标文件必须存在。
//      模块化后页面靠这些 @import / import 把分片拼起来，缺一个就是整页样式丢失
//      或模块加载失败，而 index.html 的引用检查完全看不到这一层。
//      两者都不得指向 http(s):// 外链。
//      JS 的裸说明符（import 'foo'）是 node_modules 语义，继续跳过，不判红。
//   8. index.html 的入口必须唯一：恰好 1 个 `<script src>` + 恰好 1 个
//      `<link rel="stylesheet">`，且两者都带 `?v=__ASSET_V__`。模块化后分片全部由
//      app.js 的加载器与 style.css 的 @import 拉进来；多一个入口就等于有人绕过
//      加载器直接挂分片（加载顺序、版本、依赖全失控），而现有判据一条都看不到。
//   9. web/js/*.js 里不得再套一层加载器：不得 `createElement('script')`、不得
//      `document.write`、不得 `import()` 动态加载、不得对 script 元素赋 `.src`、
//      不得把 `/js/` 分片路径赋给任何 `.src`。加载器只允许存在于 app.js（不在
//      web/js/ 下），模块里再套一层会让加载顺序与版本戳彻底失控。
//      收窄说明：`audio.src = nextSrc`（换源/播放）、模板字符串里内联的
//      `onerror="…this.src=this.dataset.raw…"`（封面回填兜底）都是合法用法，
//      因此不写「任何 .src 赋值都红」——只在宿主是 script 元素或目标是 /js/ 分片时判红。
//      web/js/ 不存在时本判据直接跳过，不得报错。
//   10. 入口脚本 / 入口样式表必须位于 **web 根**（`app.js` / `/app.js`、`style.css` /
//      `/style.css`）。早先用 `endsWith("app.js")` 找入口，app.js 一挪进 web/js/
//      （引用写成 `/js/app.js`）这道门禁照样绿 —— 与 check_api_contract 的 app.js
//      自检是同一个盲区（t11 F2），会把「入口搬了家」这件事漏给 t5。挪了必须红。
//   11. `var(--x)` 引用必须有定义或回退值（t27）：web 下递归的全部 *.css 与 *.js
//      （含模板字符串与内联 `style="..."`）里的每个 `var(--x)`，要么带显式回退
//      `var(--x, <fallback>)`，要么能在某个 .css 里找到 `--x:` 定义（浅色 / 深色 /
//      高对比多域定义、@media 内定义、局部作用域定义都算）；其余一律红，文案带
//      文件:行号 + 变量名。颜色属性引用未定义变量时浏览器不报错，属性整条失效并
//      静默继承父色（t17 实测 --ink-3 ×3 / --muted ×2），五道门禁全绿也看不到。
//      定义只从 .css 取（JS 里的 setProperty 不算定义来源）；扫前把注释掩成空格
//      （保留换行，行号不漂移），注释里的示例不判红；变量名不是 `--ident` 形状
//      （含模板插值，如 `var(--${x})`）无法静态核验，同样判红，不做静默跳过。
//      t61：收集定义前先把 `var(...)` 整段掩码 —— 回退位置里的 `var(--a, --b: 1)` 不能再
//      被注册成 `--b` 的定义（t43 探针 B5 实证：定义数 92→93，而同文件内无回退、无真实
//      定义的 `var(--t43-b)` 仍然绿）。原注释声称「`--x:` 前面必须是行首空白 / `{` / `;`」，
//      但前缀字符类里的 `\s` 匹配任意空白（含逗号后的空格），守卫对回退位置无效。
//      `node tools/gates/check_assets.mjs --list` 打印全量引用清单与定义映射。
//   12. CSS 语法合法性（t61，最小集）：只扫 .css 文件，逐字符状态机，字符串与未加引号的
//      `url(...)` 内容按不透明处理（属性选择器里的 `"/*"`、`url(data:...)` 里的 `/*`、
//      `content: "*/"` 都不会被误判成注释边界）。
//      12a. 块注释必须配对：未闭合的 `/*`、注释外孤立的 `*/` 都判红；
//      12b. `*/` 之后同一行不得有裸文本：只允许空白、另一个注释，或当前花括号深度下合法的
//          CSS 续写（块内 = 声明 / `@` 规则 / `}` / `;` / `,`；顶层 = `@` 规则 / 含 `{` 的
//          选择器块 / `}` / `;` / `,` / 非声明形状的选择器片段）。
//      t58 首版 apply_patch 的 `-` 段漏列旧块剩余两行，留下「裸文本落在 `*/` 之后」的残行，
//      当时本门禁 exit 0 —— 只查 var() 引用与 @import / 入口查不出语法残行。
//      口径边界（不覆盖，避免过度设计）：同一文件内重复的选择器 + 声明块不判红（t58 的
//      另一形态）；index.html 内联 `<style>` 与 JS 模板里的 CSS 片段不扫；`url(...)` 跨行时
//      只按不透明处理到行尾。
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const WEB = join(ROOT, "web");
const fails = [];
const ok = (name, cond, detail) => {
  if (cond) {
    console.log(`  ok  ${name}`);
    return;
  }
  console.error(`  FAIL ${name}${detail ? " — " + detail : ""}`);
  fails.push(name);
};

const htmlPath = join(WEB, "index.html");
if (!existsSync(htmlPath)) {
  console.error(`FAIL 找不到 ${htmlPath}`);
  process.exit(1);
}
const html = readFileSync(htmlPath, "utf8");

const refs = [...html.matchAll(/(?:href|src)\s*=\s*"([^"]+)"/g)].map((m) => m[1]);

ok("index.html 至少引用了一个本地脚本", refs.some((r) => r.endsWith(".js") || r.includes(".js?")));

const local = refs.filter((r) => !/^(https?:)?\/\//.test(r) && !r.startsWith("data:") && !r.startsWith("#"));
for (const ref of local) {
  const file = ref.split("?")[0].split("#")[0];
  ok(`引用的文件存在：${file}`, existsSync(join(WEB, file)), `实际路径 ${join(WEB, file)}`);
}

const versions = new Set();
for (const ref of local) {
  const m = ref.match(/[?&]v=([^&]+)/);
  if (m) versions.add(m[1]);
}
ok("?v= 只有一个版本值", versions.size <= 1, `发现 ${[...versions].join(", ")}`);
ok("?v= 用的是 __ASSET_V__ 占位符", versions.size > 0 && versions.has("__ASSET_V__"),
  `发现 ${[...versions].join(", ") || "(空)"}；占位符由 main.go 的 serveIndex 替换`);

const bare = (ref) => ref.split("?")[0].split("#")[0];
const isRootRef = (ref, name) => {
  const f = bare(ref);
  return f === name || f === `/${name}`;
};
for (const must of ["app.js", "style.css"]) {
  const hit = local.find((r) => isRootRef(r, must));
  ok(`${must} 被引用`, !!hit, `web 根下的 ${must} 没有被 index.html 引用`);
  if (hit) ok(`${must} 带 ?v=`, /[?&]v=/.test(hit), `实际 ${hit}`);
  const nested = local.filter((r) => bare(r).endsWith(`/${must}`) && !isRootRef(r, must));
  ok(`${must} 入口必须位于 web 根`, nested.length === 0,
    `发现子目录入口：${nested.join(" | ")}（入口只能有一个且在 web 根，分片由 app.js 的加载器与 style.css 的 @import 拉进来）`);
}

ok("本地资产没有指向外网", !local.some((r) => /^https?:\/\//.test(r)));

// ---- 模块化引用存在性（@import / import / 脚本 src） ----
const walk = (dir, ext, out = []) => {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const name = e.name;
    if (name === "node_modules" || name.startsWith(".")) continue;
    const p = join(dir, name);
    if (e.isDirectory()) walk(p, ext, out);
    else if (name.endsWith(ext) && name !== "sw.js") out.push(p);
  }
  return out;
};

const rel = (p) => p.slice(WEB.length + 1).replace(/\\/g, "/");

// 把一个模块化引用解析成磁盘路径：相对当前文件目录；`/` 开头相对 web 根。
// bareRelative=true（CSS）：裸路径也按「相对当前文件目录」解析——CSS 没有
//   包说明符语义，浏览器对 `@import "css/tokens.css"` 一律按当前文件解析，
//   放过它就等于写错路径 404 白屏而门禁照样绿（静默跳过）。
// bareRelative=false（JS）：裸说明符（如 "vue"）是 node_modules 语义，继续跳过，
//   改成判红会误伤。
// 返回 null 表示「不检查」；外链单独判。
const resolveSpec = (fromFile, spec, bareRelative = false) => {
  if (/^(https?:)?\/\//.test(spec)) return { external: true, path: spec };
  if (spec.startsWith("/")) return { external: false, path: join(WEB, spec.slice(1)) };
  if (spec.startsWith("./") || spec.startsWith("../")) {
    return { external: false, path: resolve(dirname(fromFile), spec) };
  }
  if (bareRelative) return { external: false, path: resolve(dirname(fromFile), spec) };
  return null;
};

const stripQuery = (s) => s.split("?")[0].split("#")[0];

// CSS：@import "x.css" / @import url("x.css") / @import url(x.css)
const CSS_IMPORT = /@import\s+(?:url\(\s*(?:"([^"]+)"|'([^']+)'|([^)"'\s]+))\s*\)|"([^"]+)"|'([^']+)')/g;
for (const file of walk(WEB, ".css")) {
  const src = readFileSync(file, "utf8");
  for (const m of src.matchAll(CSS_IMPORT)) {
    const spec = stripQuery(m[1] || m[2] || m[3] || m[4] || m[5] || "");
    if (!spec) continue;
    // data: / blob: 不是磁盘文件，无存在性可查（唯一保留的跳过，写明原因）。
    if (/^(data|blob|about):/i.test(spec)) continue;
    const r = resolveSpec(file, spec, true);
    if (!r) continue;
    ok(`@import 目标不是外链：${rel(file)} → ${spec}`, !r.external, `实际 ${spec}`);
    if (!r.external) {
      ok(`@import 目标存在：${rel(file)} → ${spec}`, existsSync(r.path), `实际路径 ${r.path}`);
    }
  }
}

// JS：静态 import / export-from / 动态 import() / 脚本 src 赋值
const JS_SPECS = [
  /(?:^|[\n;])\s*import\s+[^;"'`]*?\s+from\s*["']([^"']+)["']/g,
  /(?:^|[\n;])\s*import\s*["']([^"']+)["']/g,
  /(?:^|[\n;])\s*export\s+[^;"'`]*?\s+from\s*["']([^"']+)["']/g,
  /\bimport\s*\(\s*["']([^"']+)["']\s*\)/g,
  /\.src\s*=\s*["']([^"']+)["']/g,
];
for (const file of walk(WEB, ".js")) {
  const src = readFileSync(file, "utf8");
  for (const re of JS_SPECS) {
    for (const m of src.matchAll(re)) {
      const spec = stripQuery(m[1]);
      if (!spec) continue;
      // 只对会真的去取文件的引用做存在性检查：.js/.mjs/.css/.json 之类的静态资源
      const r = resolveSpec(file, spec);
      if (!r) continue;
      if (!r.external && !/\.(js|mjs|css|json|svg|png|jpe?g|webp|gif|ico|woff2?|ttf)$/i.test(spec)) continue;
      ok(`模块引用不是外链：${rel(file)} → ${spec}`, !r.external, `实际 ${spec}`);
      if (!r.external) {
        ok(`模块引用目标存在：${rel(file)} → ${spec}`, existsSync(r.path), `实际路径 ${r.path}`);
      }
    }
  }
}

// ---- 入口唯一性（模块链 A4） ----
// 只数带 src 的 <script> 与 rel="stylesheet" 的 <link>：index.html 里内联的
// <script>（无 src）与 rel="manifest" / rel="icon" 的 <link> 都不是入口。
const attrsOf = (tagBody) => {
  const out = {};
  for (const m of tagBody.matchAll(/([a-zA-Z_:][-\w:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/g)) {
    out[m[1].toLowerCase()] = m[2] ?? m[3] ?? m[4] ?? "";
  }
  return out;
};
const entryScripts = [...html.matchAll(/<script\b([^>]*)>/gi)]
  .map((m) => attrsOf(m[1]))
  .filter((a) => a.src !== undefined)
  .map((a) => a.src);
const entrySheets = [...html.matchAll(/<link\b([^>]*)>/gi)]
  .map((m) => attrsOf(m[1]))
  .filter((a) => a.href !== undefined && (a.rel || "").toLowerCase().split(/\s+/).includes("stylesheet"))
  .map((a) => a.href);

ok("index.html 入口脚本恰好 1 个", entryScripts.length === 1,
  `实际 ${entryScripts.length} 个：${entryScripts.join(" | ") || "(无)"}`);
ok("index.html 入口样式表恰好 1 个", entrySheets.length === 1,
  `实际 ${entrySheets.length} 个：${entrySheets.join(" | ") || "(无)"}`);
for (const s of entryScripts) {
  ok(`入口脚本带 ?v=__ASSET_V__：${s}`, /[?&]v=__ASSET_V__(?:&|$)/.test(s), `实际 ${s}`);
}
for (const h of entrySheets) {
  ok(`入口样式表带 ?v=__ASSET_V__：${h}`, /[?&]v=__ASSET_V__(?:&|$)/.test(h), `实际 ${h}`);
}

// ---- 模块内禁止再套加载器（模块链 A2） ----
const JSDIR = join(WEB, "js");
// 先剥注释再扫：注释里写 `// createElement('script')` 不该判红。
// 行注释只在前缀是空白/分隔符时剥，字符串里的 "https://" 前面是引号，不会被吃掉。
const stripComments = (s) =>
  s.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[\s;{}()=,])(\/\/[^\n]*)/g, "$1");
const A2_RULES = [
  ["创建 script 元素", /createElement(?:NS)?\s*\(\s*(?:[^,()]+,\s*)?["'`]script["'`]\s*\)/gi],
  ["document.write", /document\.write(?:ln)?\s*\(/g],
  ["动态 import()", /(?<![\w$.])import\s*\(/g],
  // 宿主名里带 script 的 .src 赋值（scriptEl / s.script / document.currentScript 等）
  ["对 script 元素赋 .src", /(?:[A-Za-z_$][\w$]*)?script[\w$]*\.src\s*=(?!=)/gi],
  // 任何把 /js/ 分片路径塞进 .src 的写法（t4 合同的逐条字面量只允许出现在 app.js）
  [".src 指向 /js/ 分片", /\.src\s*=(?!=)[^;\n]*["'`]\/?js\//gi],
];
if (!existsSync(JSDIR)) {
  console.log("  ok  web/js 不存在，跳过模块内加载器判据");
} else {
  const modFiles = walk(JSDIR, ".js");
  if (!modFiles.length) {
    console.log("  ok  web/js 下没有 .js，跳过模块内加载器判据");
  } else {
    let hits = 0;
    for (const file of modFiles) {
      const src = stripComments(readFileSync(file, "utf8"));
      for (const [name, re] of A2_RULES) {
        for (const m of src.matchAll(re)) {
          hits++;
          const line = src.slice(0, m.index).split("\n").length;
          ok(`模块内禁止再套加载器（${name}）：${rel(file)}:${line}`, false,
            `命中 ${m[0].trim().slice(0, 80)}`);
        }
      }
    }
    if (!hits) ok(`web/js 模块未再套加载器（${modFiles.length} 个文件）`, true);
  }
}

// ---- var(--x) 断引用静态判据（t27） ----
const LIST_VARS = process.argv.includes("--list");

// 注释掩码：注释内容换成空格但保留换行，行号不漂移。
// 行注释只在前缀是行首空白 / `; { } ( ) = ,` 时认定，与上面 A2 判据同一套取舍：
// 字符串里的 "https://" 前面是引号或冒号，不会被吃掉。
const maskBlockComments = (s) => s.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));
const maskLineComments = (s) =>
  s.replace(/(^|[\s;{}()=,])(\/\/[^\n]*)/g, (_m, pre, cmt) => pre + cmt.replace(/[^\n]/g, " "));

// 定义：只认 .css。t61：收集前先把 var(...) 整段掩码 —— 回退位置里的 `var(--a, --b: 1)`
// 不能再被注册成 `--b` 的定义（那会让门禁静默变弱）。选「掩码 var(...) 区间」而不是
// 「定义只认 ^ / { / ; 之后」：后者仍会漏掉换行回退 `var(--a,\n  --b: 1)`（`^` multiline
// 允许前导空白时它照样落在行首），掩码则从语义上排除整个 var(...) 区间（含嵌套 var 与
// 字符串里的括号）。掩码保留换行与长度，行号不漂移。
const maskVarCalls = (s) => {
  let out = s;
  for (const m of s.matchAll(/(^|[^\w-])var\s*\(/g)) {
    const open = m.index + m[0].length - 1;
    let depth = 0;
    let quote = null;
    let end = -1;
    for (let i = open; i < s.length; i++) {
      const c = s[i];
      if (quote) {
        if (c === "\\") { i++; continue; }
        if (c === quote) quote = null;
        continue;
      }
      if (c === '"' || c === "'") { quote = c; continue; }
      if (c === "(") depth++;
      else if (c === ")") { depth--; if (depth === 0) { end = i; break; } }
    }
    if (end < 0) continue; // 未闭合：不动，避免误掩码
    out = out.slice(0, m.index) + s.slice(m.index, end + 1).replace(/[^\n]/g, " ") + out.slice(end + 1);
  }
  return out;
};

const varDefs = new Map();
const VAR_DEF = /(^|[{;\s])(--[A-Za-z0-9_-]+)\s*:\s*([^;{}\n]*)/g;
for (const file of walk(WEB, ".css")) {
  const src = maskVarCalls(maskBlockComments(readFileSync(file, "utf8")));
  for (const m of src.matchAll(VAR_DEF)) {
    const line = src.slice(0, m.index).split("\n").length;
    if (!varDefs.has(m[2])) varDefs.set(m[2], []);
    varDefs.get(m[2]).push(`${rel(file)}:${line} = ${m[3].trim().slice(0, 60)}`);
  }
}

// 引用：平衡括号解析，第一个顶层逗号之后算回退值；字符串里的括号/逗号跳过。
const parseVarRef = (src, from) => {
  let depth = 1;
  let quote = null;
  let name = "";
  let commas = 0;
  for (let i = from; i < src.length; i++) {
    const c = src[i];
    if (quote) {
      if (c === "\\") { i++; continue; }
      if (c === quote) quote = null;
      continue;
    }
    if (c === '"' || c === "'") { quote = c; continue; }
    if (c === "(") { depth++; continue; }
    if (c === ")") { depth--; if (depth === 0) break; continue; }
    if (c === "," && depth === 1) { commas++; continue; }
    if (commas === 0) name += c;
  }
  return { name: name.trim(), hasFallback: commas > 0 };
};

const VAR_NAME = /^--[A-Za-z0-9_-]+$/;
const varRefs = [];
for (const file of [...walk(WEB, ".css"), ...walk(WEB, ".js")]) {
  const raw = readFileSync(file, "utf8");
  const src = file.endsWith(".css") ? maskBlockComments(raw) : maskLineComments(maskBlockComments(raw));
  for (const m of src.matchAll(/var\s*\(/g)) {
    const r = parseVarRef(src, m.index + m[0].length);
    const line = src.slice(0, m.index).split("\n").length;
    const status = r.hasFallback
      ? "fallback"
      : !VAR_NAME.test(r.name)
        ? "dynamic"
        : varDefs.has(r.name)
          ? "defined"
          : "undefined";
    varRefs.push({ file: rel(file), line, name: r.name, status });
  }
}

const brokenVarRefs = varRefs.filter((r) => r.status === "undefined" || r.status === "dynamic");
const varRefNames = new Set(varRefs.map((r) => r.name));

if (LIST_VARS) {
  const label = { defined: "已定义", fallback: "带回退", undefined: "未定义", dynamic: "未定义(动态名)" };
  console.log(`  --- var(--x) 引用清单（${varRefs.length} 处 / ${varRefNames.size} 个变量名 / ${varDefs.size} 个定义）---`);
  for (const r of varRefs) console.log(`    ${label[r.status]}  ${r.file}:${r.line}  ${r.name}`);
  console.log("  --- 定义映射（变量名 ← 定义位置 = 值）---");
  for (const [name, sites] of [...varDefs].sort((a, b) => (a[0] < b[0] ? -1 : 1))) {
    console.log(`    ${name}  ← ${sites.join(" ; ")}`);
  }
}

for (const r of brokenVarRefs) {
  ok(`var(--x) 引用必须有定义或回退：${r.file}:${r.line} ${r.name}`, false,
    r.status === "dynamic"
      ? `变量名「${r.name}」不是 --ident 形状（含插值或为空），无法静态核验，按未定义判红`
      : `全仓 .css 里找不到 ${r.name} 的定义，也没有回退值 —— 该属性会静默失效并继承父色`);
}
if (!brokenVarRefs.length) {
  ok(`var(--x) 引用都有定义或回退（${varRefs.length} 处引用 / ${varRefNames.size} 个变量名 / ${varDefs.size} 个定义）`, true);
}

// ---- CSS 语法合法性（t61，最小集） ----
// 逐字符状态机：字符串与未加引号的 url(...) 内容按不透明处理；注释体整段跳过。
// 只在注释闭合处做「同行尾随内容」判定，判定用的形状判断是文本级的（不解析 CSS）。
const DECL_SHAPE = /^(-{2})?[A-Za-z_*][\w-]*\s*:/;
const scanCssSyntax = (file, src) => {
  const issues = [];
  const lineStarts = [0];
  for (let i = 0; i < src.length; i++) if (src[i] === "\n") lineStarts.push(i + 1);
  const lineOf = (idx) => {
    let lo = 0;
    let hi = lineStarts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (lineStarts[mid] <= idx) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  };
  const n = src.length;
  let depth = 0;
  let i = 0;
  while (i < n) {
    const c = src[i];
    if (c === '"' || c === "'") {
      const q = c;
      i++;
      while (i < n) {
        if (src[i] === "\\") { i += 2; continue; }
        if (src[i] === q || src[i] === "\n") { i++; break; }
        i++;
      }
      continue;
    }
    if (c === "u" || c === "U") {
      const m = /^url\s*\(/i.exec(src.slice(i, i + 16));
      if (m) {
        let j = i + m[0].length;
        let q = null;
        while (j < n) {
          const d = src[j];
          if (q) {
            if (d === "\\") { j += 2; continue; }
            if (d === q) q = null;
            j++;
            continue;
          }
          if (d === '"' || d === "'") { q = d; j++; continue; }
          if (d === ")" || d === "\n") { j++; break; }
          j++;
        }
        i = j;
        continue;
      }
    }
    if (c === "/" && src[i + 1] === "*") {
      const start = i;
      const close = src.indexOf("*/", i + 2);
      if (close < 0) {
        issues.push({ line: lineOf(start), kind: "unclosed", detail: "块注释 /* 没有对应的 */" });
        break;
      }
      const tailStart = close + 2;
      const nl = src.indexOf("\n", tailStart);
      const tail = src.slice(tailStart, nl < 0 ? n : nl).trim();
      if (tail && !tail.startsWith("/*") && !tail.startsWith("*/")) {
        const legal =
          tail.startsWith("}") || tail.startsWith(";") || tail.startsWith(",") || tail.startsWith("@") ||
          (depth > 0 ? DECL_SHAPE.test(tail) : tail.includes("{") || !DECL_SHAPE.test(tail));
        if (!legal) {
          issues.push({
            line: lineOf(close),
            kind: "bare-after-comment",
            detail: `*/ 之后同行出现裸文本「${tail.slice(0, 60)}」（当前花括号深度 ${depth}）`,
          });
        }
      }
      i = tailStart;
      continue;
    }
    if (c === "*" && src[i + 1] === "/") {
      issues.push({ line: lineOf(i), kind: "orphan", detail: "注释外出现孤立的 */" });
      i += 2;
      continue;
    }
    if (c === "{") { depth++; i++; continue; }
    if (c === "}") { if (depth > 0) depth--; i++; continue; }
    i++;
  }
  return issues.map((x) => ({ file: rel(file), ...x }));
};

const cssFiles = walk(WEB, ".css");
let cssIssueCount = 0;
for (const file of cssFiles) {
  for (const it of scanCssSyntax(file, readFileSync(file, "utf8"))) {
    cssIssueCount++;
    const name = it.kind === "unclosed"
      ? "CSS 块注释必须闭合"
      : it.kind === "orphan"
        ? "CSS 注释外不得出现孤立 */"
        : "CSS 注释闭合后同行不得有裸文本";
    ok(`${name}：${it.file}:${it.line}`, false, it.detail);
  }
}
if (!cssIssueCount) {
  ok(`CSS 语法：块注释全部配对、*/ 后同行无裸文本（${cssFiles.length} 个 .css）`, true);
}

if (fails.length) {
  console.error(`\n${fails.length} 项未通过（资产/版本门禁）`);
  process.exit(1);
}
console.log("\n资产与版本门禁通过");
