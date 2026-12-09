// 验收脚本的断言与收尾（避免每个脚本各自 process.exit(0) 造成空转绿灯）
// 用法：
//   import { must, finish } from "./_assert.mjs";
//   const fails = [];
//   must(fails, "搜索有结果", rows > 0, `rows=${rows}`);
//   ...
//   chrome.kill(); finish(fails);
export function must(fails, name, cond, detail) {
  if (cond) {
    console.log(`  ok  ${name}`);
    return true;
  }
  console.error(`  FAIL ${name}${detail ? " — " + detail : ""}`);
  fails.push(name);
  return false;
}

export function finish(fails) {
  if (fails.length) {
    console.error(`\n${fails.length} 项未通过`);
    process.exitCode = 1;
    return;
  }
  console.log("\n全部通过");
}

export function requireArg(value, usage) {
  if (!value) {
    console.error(`缺少参数。用法：${usage}`);
    process.exit(1);
  }
  return value;
}
