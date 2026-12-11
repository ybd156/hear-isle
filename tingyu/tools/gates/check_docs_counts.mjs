// 门禁 5/5：代码地图里的计数必须与实际源码一致
//
// 为什么需要：docs/tingyu/code-map.md 顶部曾写「生产 49 个文件 / 18205 行」，
// 而同期实际是 55 个文件 / 18k+ 行 —— 文档里的数字没人重算，就一直错下去，
// 且错得看不出来（读文档的人不会去 wc）。
//
// 机制：code-map.md 里有一对标记包住计数行：
//   <!-- counts:begin -->
//   生产 Go 55 文件 / 18118 行；…
//   <!-- counts:end -->
// 本门禁重算同一套口径并逐字比对；数字对不上就红。
// 漂移时**不要手改**，跑 `node tools/gates/check_docs_counts.mjs --fix` 重写该行。
//
// 口径（写死在这里，改口径要同步改文档措辞）：
//   生产 Go   = tingyu/*.go 去掉 *_test.go          → 文件数 / 总行数
//   测试 Go   = tingyu/*_test.go                    → 文件数 / 总行数
//   web       = tingyu/web 下**递归**的 *.js / *.css / *.html → 文件数 / 总行数
//               排除规则（写死）：sw.js（Service Worker，不属于应用打包体）、
//               node_modules 与隐藏目录、临时探针文件（文件名以 `_` 开头，
//               或含 `.probe.` / `.tmp.`）。
//               —— 模块化后 app.js/style.css 会拆成 web/js/*.js、web/css/*.css，
//               只数那三个文件会让 code-map.md 的数字变成假数。
//   sidecar   = online/service.py
//   tools     = tingyu/tools 下递归的 *.mjs
// 行数定义：以换行符分隔的行数；文件末尾没有换行也算一行。
import { readFileSync, writeFileSync, readdirSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../.."); // tingyu\
const REPO = resolve(ROOT, "..");
const DOC = join(REPO, "docs", "tingyu", "code-map.md");
const FIX = process.argv.includes("--fix");

const countLines = (p) => {
  const s = readFileSync(p, "utf8");
  if (s.length === 0) return 0;
  let n = 0;
  for (let i = 0; i < s.length; i++) if (s.charCodeAt(i) === 10) n++;
  return s.charCodeAt(s.length - 1) === 10 ? n : n + 1;
};

const listFiles = (dir, filter, out = []) => {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const name = e.name;
    if (name === "node_modules" || name.startsWith(".")) continue;
    const p = join(dir, name);
    if (e.isDirectory()) listFiles(p, filter, out);
    else if (filter(name)) out.push(p);
  }
  return out;
};

// 临时探针与 Service Worker 不计入 web 口径。
const isWebProbe = (n) => n.startsWith("_") || n.includes(".probe.") || n.includes(".tmp.");
const webFilter = (n) =>
  (n.endsWith(".js") || n.endsWith(".css") || n.endsWith(".html")) && n !== "sw.js" && !isWebProbe(n);

const goFiles = readdirSync(ROOT).filter((f) => f.endsWith(".go"));
const prod = goFiles.filter((f) => !f.endsWith("_test.go"));
const test = goFiles.filter((f) => f.endsWith("_test.go"));
const sum = (paths) => paths.reduce((a, p) => a + countLines(p), 0);

const WEB_DIR = join(ROOT, "web");
if (!existsSync(WEB_DIR)) {
  console.error(`FAIL 找不到 ${WEB_DIR}`);
  process.exit(1);
}
const webFiles = listFiles(WEB_DIR, webFilter);

const actual = {
  prodFiles: prod.length,
  prodLines: sum(prod.map((f) => join(ROOT, f))),
  testFiles: test.length,
  testLines: sum(test.map((f) => join(ROOT, f))),
  webFiles: webFiles.length,
  webLines: sum(webFiles),
  py: countLines(join(REPO, "online", "service.py")),
  mjs: listFiles(join(ROOT, "tools"), (n) => n.endsWith(".mjs")).length,
};

const expected =
  `生产 Go ${actual.prodFiles} 文件 / ${actual.prodLines} 行；` +
  `测试 ${actual.testFiles} 文件 / ${actual.testLines} 行；` +
  `web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）${actual.webFiles} 文件 / ${actual.webLines} 行；` +
  `online/service.py ${actual.py} 行；` +
  `tools 下 .mjs ${actual.mjs} 个。`;

if (!existsSync(DOC)) {
  console.error(`FAIL 找不到 ${DOC}`);
  process.exit(1);
}
const doc = readFileSync(DOC, "utf8");
const BEGIN = "<!-- counts:begin -->";
const END = "<!-- counts:end -->";
const i = doc.indexOf(BEGIN);
const j = doc.indexOf(END);
if (i < 0 || j < 0 || j < i) {
  console.error("FAIL code-map.md 里找不到 <!-- counts:begin --> / <!-- counts:end --> 标记对");
  process.exit(1);
}

const body = doc.slice(i + BEGIN.length, j);
const current = body.trim();

if (FIX) {
  if (current === expected) {
    console.log(`  ok  code-map.md 计数已是最新（${expected}）`);
    process.exit(0);
  }
  writeFileSync(DOC, doc.slice(0, i + BEGIN.length) + "\n" + expected + "\n" + doc.slice(j), "utf8");
  console.log(`  fixed code-map.md 计数：${expected}`);
  process.exit(0);
}

if (current === expected) {
  console.log(`  ok  code-map.md 计数与实际一致（${expected}）`);
  console.log("\n代码地图计数门禁通过");
  process.exit(0);
}

console.error("  FAIL code-map.md 的计数与实际源码不符");
console.error(`        文档：${current}`);
console.error(`        实际：${expected}`);
console.error("\n修法：node tools/gates/check_docs_counts.mjs --fix（不要手改那行）");
process.exit(1);
