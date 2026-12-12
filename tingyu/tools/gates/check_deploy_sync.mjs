// 门禁 4/4：发布副本必须与源一致
//
// 为什么需要：deploy-tingyu 是 Docker 镜像的构建上下文，里面放的是
//   · deploy-tingyu/online/service.py   （sidecar 引擎）
//   · deploy-tingyu/lxhost/*            （洛雪宿主）
// 这两份都是「源在别处、发布处一份拷贝」的形态。拷贝靠 build.bat 的同步步骤完成，
// 一旦有人手改了副本、或改了源忘了同步，镜像里跑的就是另一个版本 —— 而且这类
// 偏差在本地开发时完全看不出来（本地跑的是源文件）。必须在提交前红。
//
// 判据（任一不满足即 exit 1）：
//   1. online/service.py 与 deploy-tingyu/online/service.py 逐字节相同；
//   2. lxhost 目录下每个文件在 deploy-tingyu/lxhost 里都有且逐字节相同；
//   3. 反向也要查：副本里不许多出源里没有的文件（否则镜像带着幽灵文件）。
import { readFileSync, existsSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve, relative } from "node:path";
import { fileURLToPath } from "node:url";

// ROOT 是 tingyu\（门禁与源码同目录），发布物在上一级的 deploy-tingyu\，sidecar 源在上一级的 online\。
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const REPO = resolve(ROOT, "..");
const fails = [];
const ok = (name, cond, detail) => {
  if (cond) {
    console.log(`  ok  ${name}`);
    return;
  }
  console.error(`  FAIL ${name}${detail ? " — " + detail : ""}`);
  fails.push(name);
};

const same = (a, b) => {
  if (!existsSync(a) || !existsSync(b)) return false;
  const x = readFileSync(a);
  const y = readFileSync(b);
  if (x.length !== y.length) return false;
  return x.equals(y);
};

// ---- 1. sidecar 引擎 ----
const svcSrc = join(REPO, "online", "service.py");
const svcCopy = join(REPO, "deploy-tingyu", "online", "service.py");
if (!existsSync(svcSrc)) {
  console.error(`FAIL 找不到源 ${svcSrc}`);
  process.exit(1);
}
if (!same(svcSrc, svcCopy)) {
  const a = existsSync(svcSrc) ? statSync(svcSrc).size : -1;
  const b = existsSync(svcCopy) ? statSync(svcCopy).size : -1;
  ok("deploy-tingyu/online/service.py 与 online/service.py 一致", false,
    `源 ${a} 字节 / 副本 ${b} 字节；先跑 build.bat 的同步步骤，不要手改副本`);
} else {
  ok("deploy-tingyu/online/service.py 与 online/service.py 一致", true);
}

// ---- 2. 构建上下文里的其它文件（Dockerfile / requirements）----
// 这两个同样决定镜像内容：只改源不改副本，打出来的镜像行为就不一样。
for (const name of ["Dockerfile", "requirements.txt"]) {
  const a = join(REPO, "online", name);
  const b = join(REPO, "deploy-tingyu", "online", name);
  ok(`deploy-tingyu/online/${name} 与 online/${name} 一致`, same(a, b),
    "源与副本不一致；先跑 build.bat 的同步步骤，不要手改副本");
}

// ---- 3. lxhost 目录双向比对 ----
const walk = (dir) => {
  const out = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) out.push(...walk(p).map((x) => join(name, x)));
    else out.push(name);
  }
  return out.sort();
};

const lxSrc = join(ROOT, "lxhost");
const lxCopy = join(REPO, "deploy-tingyu", "lxhost");
if (!existsSync(lxSrc)) {
  console.error(`FAIL 找不到源目录 ${lxSrc}`);
  process.exit(1);
}
const srcFiles = walk(lxSrc);
const copyFiles = existsSync(lxCopy) ? walk(lxCopy) : [];

const missing = srcFiles.filter((f) => !copyFiles.includes(f));
ok("deploy-tingyu/lxhost 覆盖了 lxhost 的全部文件", missing.length === 0,
  `缺 ${missing.join(", ")}`);

const extra = copyFiles.filter((f) => !srcFiles.includes(f));
ok("deploy-tingyu/lxhost 没有源里不存在的文件", extra.length === 0,
  `多出 ${extra.join(", ")}`);

const changed = srcFiles.filter((f) => copyFiles.includes(f) && !same(join(lxSrc, f), join(lxCopy, f)));
ok("deploy-tingyu/lxhost 每个文件与源一致", changed.length === 0,
  `不同步：${changed.join(", ")}`);

if (fails.length) {
  console.error(`\n${fails.length} 项未通过（发布副本同步门禁）`);
  console.error("修法：在 tingyu\\ 下跑 build.bat（同步步骤会覆盖副本），不要直接编辑 deploy-tingyu 下的拷贝");
  process.exit(1);
}
console.log("\n发布副本同步门禁通过");
