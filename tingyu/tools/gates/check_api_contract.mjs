// 门禁 2/3：前端调用的 API 必须在后端注册
//
// 为什么需要：Go 的 mux.Handle("/", spa) 会把未注册的 /api/* 兜成 200+整页 HTML，
// 前端 parse 失败就报「服务端不支持 / 版本过低」。这类 bug 在运行时才暴露，
// 而且现象极具误导性（客户端弹「音乐应用版本过低」）。所以提交前静态比对一次。
//
// 判据：
//   1. app.js 里出现的每个 /api/... 字面量，必须能匹配到一条 HandleFunc 注册；
//   2. 允许 tools/gates/api-allowlist.txt 里逐行登记例外（每行一条，前缀匹配）。
// 匹配规则：${...} 与 {id} 视为通配一个路径段；字面量是某条路由的前缀也算命中
// （前端常写成 '/api/playlist/' + id 这种拼接）。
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

function frontPaths() {
  const web = join(ROOT, "web");
  const out = [];
  for (const f of readdirSync(web)) {
    if (!f.endsWith(".js") || f === "sw.js") continue;
    const src = readFileSync(join(web, f), "utf8");
    const re = /["'`](\/api\/[^"'`\s]*)["'`]/g;
    for (const m of src.matchAll(re)) {
      const lit = m[1];
      const line = src.slice(0, m.index).split("\n").length;
      out.push({ file: `web/${f}`, line, path: lit });
    }
  }
  return out;
}

const allowPath = join(ROOT, "tools/gates/api-allowlist.txt");
const allow = existsSync(allowPath)
  ? readFileSync(allowPath, "utf8").split("\n").map((s) => s.trim()).filter((s) => s && !s.startsWith("#"))
  : [];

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
const calls = frontPaths();
if (!routes.length) {
  console.error("FAIL 没有解析到任何 HandleFunc 路由（Go 源码缺失或注册方式已变）");
  process.exit(1);
}
if (!calls.length) {
  console.error("FAIL web/ 下没有解析到任何 /api/ 调用（前端文件缺失或已改结构）");
  process.exit(1);
}
console.log(`后端路由 ${routes.length} 条，前端调用点 ${calls.length} 处`);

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

if (fails.length) {
  console.error(`\n${fails.length} 个前端调用点在后端找不到路由（运行时会被 SPA 兜成 HTML）`);
  process.exit(1);
}
console.log("\nAPI 契约门禁通过");
