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
import { readFileSync, existsSync } from "node:fs";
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

for (const must of ["app.js", "style.css"]) {
  const hit = local.find((r) => r.split("?")[0].endsWith(must));
  ok(`${must} 被引用`, !!hit);
  if (hit) ok(`${must} 带 ?v=`, /[?&]v=/.test(hit), `实际 ${hit}`);
}

ok("本地资产没有指向外网", !local.some((r) => /^https?:\/\//.test(r)));

if (fails.length) {
  console.error(`\n${fails.length} 项未通过（资产/版本门禁）`);
  process.exit(1);
}
console.log("\n资产与版本门禁通过");
