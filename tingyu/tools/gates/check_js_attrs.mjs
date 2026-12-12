// 属性注入门禁：web/js 里拼 HTML 时，凡是把数据插进 src / href / data-* 这类
// 属性值的位置，必须过 esc()。
//
// 为什么单列一条门禁：esc() 会转义 & < > " '，而属性值是用双引号包的——
// 少写一次 esc，服务端给的一个带引号的封面地址就能闭掉属性、追加 onerror=，
// 变成存储型 XSS（实测 tracks.js 的 `<img src="${trackCoverSrc(t)}">` 就是这样）。
// 这类漏洞肉眼极难审全（同一个文件里 20+ 处插值，只有几处漏了），所以用机器守。
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const JS_DIR = join(ROOT, "web", "js");

// 只查「值来自数据」的属性；class / style 里的三元表达式不算（那是常量选择）。
const ATTRS = ["src", "href", "data-href", "data-raw", "data-src", "poster"];
const PATTERN = new RegExp(`\\b(${ATTRS.join("|")})="\\$\\{([^}]*)\\}`, "g");

let bad = 0;
let files;
try {
  files = readdirSync(JS_DIR).filter((f) => f.endsWith(".js")).sort();
} catch {
  console.log(`属性注入门禁失败：找不到 ${JS_DIR}（空树或路径不对，不能当成通过）`);
  process.exit(1);
}
if (files.length === 0) {
  console.log("属性注入门禁失败：web/js 下一个 .js 都没有，扫不到就等于没守");
  process.exit(1);
}
for (const f of files) {
  const text = readFileSync(join(JS_DIR, f), "utf8");
  text.split(/\r?\n/).forEach((line, i) => {
    PATTERN.lastIndex = 0;
    let m;
    while ((m = PATTERN.exec(line)) !== null) {
      const expr = m[2].trim();
      if (expr.startsWith("esc(")) continue;
      bad++;
      console.log(`web/js/${f}:${i + 1}: ${m[1]}="${m[2]}" 缺少 esc() —— 属性值必须转义`);
    }
  });
}

if (bad) {
  console.log(`\n属性注入门禁失败：${bad} 处未转义的属性插值`);
  process.exit(1);
}
console.log(`属性注入门禁通过：${files.length} 个 js 文件，属性插值均已转义`);
