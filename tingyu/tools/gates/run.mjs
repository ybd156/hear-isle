// 静态门禁的统一入口：node tools/gates/run.mjs
// 任一失败即以非 0 退出，可直接挂进 CI / pre-commit。
import { spawnSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const DIR = dirname(fileURLToPath(import.meta.url));
const GATES = [
  "check_assets.mjs",
  "check_api_contract.mjs",
  "check_acceptance.mjs",
  "check_js_attrs.mjs",
  "check_deploy_sync.mjs",
  "check_docs_counts.mjs",
];

let bad = 0;
for (const g of GATES) {
  console.log(`\n=== ${g} ===`);
  const r = spawnSync(process.execPath, [join(DIR, g)], { stdio: "inherit" });
  if (r.status !== 0) bad++;
}
console.log(`\n${GATES.length - bad}/${GATES.length} 通过`);
if (bad) process.exit(1);
