// 门禁 3/3：验收脚本自证区分力
//
// 为什么需要：tools/acceptance/ 下有一批脚本跑完永远 exit 0——没有断言、
// 没有失败路径，连 require() 在 ESM 里直接抛错都被吞掉。它们被当成「已验证」
// 的证据，实际是空转绿灯。
//
// 判据（任一违反即 exit 1）：
//   1. .mjs 文件里不得出现 require(（ESM 下必抛 ReferenceError）；
//   2. 不得以无条件的 process.exit(0) 收尾（成功应自然结束或走 finish()）；
//   3. 必须存在失败路径：process.exit(1) 或 process.exitCode 或 finish(fails)；
//   4. 必须校验必需参数（BASE），缺参数直接 exit 1，不许带着 undefined 继续跑。
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const DIRS = ["tools/acceptance", "tools/gates"];
const SELF = "check_acceptance.mjs";
const fails = [];
let scanned = 0;

for (const rel of DIRS) {
  const dir = join(ROOT, rel);
  let files;
  try {
    files = readdirSync(dir).filter((f) => f.endsWith(".mjs"));
  } catch {
    console.error(`FAIL 缺少目录 ${rel}`);
    fails.push(rel);
    continue;
  }
  for (const f of files) {
    if (f === SELF) continue;
    if (f.startsWith("_")) continue;
    scanned++;
    const src = readFileSync(join(dir, f), "utf8");
    const where = `${rel}/${f}`;

    if (/(^|[^.\w])require\s*\(/.test(src)) {
      console.error(`  FAIL ${where} 用了 require()（ESM 下会抛错，脚本等于没跑）`);
      fails.push(`${where}:require`);
    }

    const tail = src.trimEnd();
    if (/process\.exit\(0\)\s*;?\s*$/.test(tail)) {
      console.error(`  FAIL ${where} 以无条件 process.exit(0) 收尾（永远绿灯）`);
      fails.push(`${where}:exit0`);
    }

    const hasFailurePath = /process\.exit\(1\)|process\.exitCode|finish\(\s*fails\s*\)/.test(src);
    if (!hasFailurePath) {
      console.error(`  FAIL ${where} 没有任何失败路径（无断言/无 exit 1）`);
      fails.push(`${where}:nofail`);
    }

    // 只有真起浏览器跑页面的脚本才需要 BASE；纯静态门禁与工具库不需要。
    const drivesBrowser = /remote-debugging-port/.test(src);
    if (drivesBrowser) {
      const hasBase = /process\.argv\[2\]/.test(src) || /const\s+BASE\s*=\s*['"`]https?:\/\//.test(src);
      if (!hasBase) {
        console.error(`  FAIL ${where} 起浏览器却没有 BASE 来源（既不读 argv[2] 也没写死 BASE）`);
        fails.push(`${where}:noarg`);
      }
    }
  }
}

if (scanned === 0) {
  console.error("FAIL 一个脚本都没扫到（目录为空或已改名）");
  process.exit(1);
}

console.log(`扫描 ${scanned} 个脚本`);
if (fails.length) {
  console.error(`\n${fails.length} 处不合格（空转绿灯）`);
  process.exit(1);
}
console.log("\n验收脚本自检门禁通过");
