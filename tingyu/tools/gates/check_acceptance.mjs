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
//   4. 必须校验必需参数（BASE），缺参数直接 exit 1，不许带着 undefined 继续跑；
//   5. 任意位置不得出现「无条件」的 process.exit(0) —— 不只判结尾。判据是块栈：
//      process.exit(0) 必须处在 if / else / switch / case / default 的块内，或同行前缀
//      带这些关键字（`if (x) process.exit(0);` 这种无花括号写法）。裸在顶层、
//      或在 try / catch / for / while / do 里直接 exit(0) 都算吞失败 —— 因为失败状态
//      还没被反映到退出码，脚本就已经「成功」退出了。
//   6. 扫描范围含 tools/debug（t56：调试脚本同样会被当成证据，t52 已修过其中 9 个
//      的 exit(0) 假绿，但门禁一直没覆盖这个目录）。
//
// 脱敏口径（t65）：注释、普通字符串、模板串的字面段、正则字面量一律抹成空格；
// 模板串的 ${…} 插值是代码，保留（并递归脱敏）。正则字面量必须识别，否则 `/}/`
// 会提前弹栈、`/{/` 会在栈上残留伪块头，两者都能把顶层 exit(0) 洗绿。
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const DIRS = ["tools/acceptance", "tools/gates", "tools/debug"];
const SELF = "check_acceptance.mjs";
const fails = [];
let scanned = 0;

// 只抹注释、保留字符串内容。用于「写在字符串里是真实意图、写在注释里只是说明」的检测：
// require( 与 --remote-debugging-port 都属于这一类 —— 注释里提一句不该判红，
// 而写成字符串字面量（`'--remote-debugging-port=' + PORT`）是真起浏览器。
function maskCommentsOnly(src) {
  const out = src.split("");
  const n = src.length;
  const blank = (a, b) => {
    for (let k = a; k < b; k++) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < n) {
    const c = src[i];
    const d = src[i + 1];
    if (c === "/" && d === "/") {
      let j = i;
      while (j < n && src[j] !== "\n") j++;
      blank(i, j);
      i = j;
      continue;
    }
    if (c === "/" && d === "*") {
      let j = i + 2;
      while (j < n && !(src[j] === "*" && src[j + 1] === "/")) j++;
      j = Math.min(n, j + 2);
      blank(i, j);
      i = j;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      const q = c;
      let j = i + 1;
      while (j < n) {
        if (src[j] === "\\") {
          j += 2;
          continue;
        }
        if (src[j] === q) {
          j++;
          break;
        }
        j++;
      }
      i = j; // 字符串整段保留
      continue;
    }
    i++;
  }
  return out.join("");
}

// 把注释、字符串、正则字面量抹成空格（保留换行与长度，行号不漂移）。
// 注释里的 process.exit(0) 是说明文字，不能判红；字符串里的同理。
// 模板串的 ${…} 是代码不是文本：只抹字面段，插值内部递归脱敏后原样写回。
function maskCommentsAndStrings(src) {
  const out = src.split("");
  const n = src.length;
  const blank = (a, b) => {
    for (let k = a; k < b; k++) if (out[k] !== "\n") out[k] = " ";
  };
  const maskTemplate = (start) => {
    let i = start + 1;
    while (i < n) {
      if (src[i] === "\\") {
        blank(i, Math.min(n, i + 2));
        i += 2;
        continue;
      }
      if (src[i] === "`") {
        blank(i, i + 1);
        return i + 1;
      }
      if (src[i] === "$" && src[i + 1] === "{") {
        // 插值边界必须按「代码态」配对：先脱敏再数花括号，否则字符串里的 `}` 会提前收口，
        // 余下的真代码（含 process.exit(0)）被当字面段抹掉 —— `${ "}" + process.exit(0) }` 就是。
        const innerStart = i + 2;
        const scannedTail = maskCommentsAndStrings(src.slice(innerStart));
        let depth = 1;
        let k = 0;
        for (; k < scannedTail.length; k++) {
          if (scannedTail[k] === "{") depth++;
          else if (scannedTail[k] === "}") {
            depth--;
            if (depth === 0) break;
          }
        }
        const innerEnd = Math.min(n, innerStart + k);
        const cleaned = maskCommentsAndStrings(src.slice(innerStart, innerEnd));
        for (let t = 0; t < cleaned.length; t++) out[innerStart + t] = cleaned[t];
        blank(i, innerStart);
        if (innerEnd < n) blank(innerEnd, innerEnd + 1);
        i = Math.min(n, innerEnd + 1);
        continue;
      }
      blank(i, i + 1);
      i++;
    }
    return n;
  };
  let i = 0;
  while (i < n) {
    const c = src[i];
    const d = src[i + 1];
    if (c === "/" && d === "/") {
      let j = i;
      while (j < n && src[j] !== "\n") j++;
      blank(i, j);
      i = j;
      continue;
    }
    if (c === "/" && d === "*") {
      let j = i + 2;
      while (j < n && !(src[j] === "*" && src[j + 1] === "/")) j++;
      j = Math.min(n, j + 2);
      blank(i, j);
      i = j;
      continue;
    }
    if (c === '"' || c === "'") {
      const q = c;
      let j = i + 1;
      while (j < n) {
        if (src[j] === "\\") {
          j += 2;
          continue;
        }
        if (src[j] === q) {
          j++;
          break;
        }
        j++;
      }
      blank(i, j);
      i = j;
      continue;
    }
    if (c === "`") {
      i = maskTemplate(i);
      continue;
    }
    // 正则字面量：`/…/` 里的 {} 与引号不是代码结构，必须整段抹掉，否则块栈错位。
    // 起始判定看前一非空字符——运算符/开括号/关键字之后才是正则，标识符之后是除号。
    if (c === "/" && d !== "/" && d !== "*") {
      let k = i - 1;
      while (k >= 0 && /\s/.test(src[k])) k--;
      const prevCh = k >= 0 ? src[k] : "";
      const prevCh2 = k >= 1 ? src[k - 1] : "";
      const prevWord = src.slice(Math.max(0, k - 11), k + 1);
      // `++` / `--` 之后是除号不是正则：`n = i++ / 2` 里那个 `/` 是除法，
      // 当成正则起点会把同行余下的语句（乃至 `}`、失败路径）一起抹掉。
      // 单个 `+` / `-` 是一元符号，后面确实可能是正则，保持放行。
      const postfixIncDec = (prevCh === "+" || prevCh === "-") && prevCh2 === prevCh;
      // `)` 之后既可能是正则（`if (b) /}/.test(s)` 是合法语句）也可能是除号（`f(a) / b`）。
      // 判据：配对 `(` 之前若是控制关键字，则 `/` 处于语句位置，是正则；否则是除号。
      let afterParenIsRegex = false;
      if (prevCh === ")") {
        let depth0 = 0;
        let open0 = -1;
        for (let m = k; m >= 0; m--) {
          if (src[m] === ")") depth0++;
          else if (src[m] === "(") {
            depth0--;
            if (depth0 === 0) {
              open0 = m;
              break;
            }
          }
        }
        if (open0 > 0) {
          let s0 = open0 - 1;
          while (s0 >= 0 && /\s/.test(src[s0])) s0--;
          const e0 = s0;
          while (s0 >= 0 && /[\w$]/.test(src[s0])) s0--;
          const kw0 = src.slice(s0 + 1, e0 + 1);
          const before0 = s0 >= 0 ? src[s0] : "";
          // 与 prevLineIsCondHead 同源：`o.if(x)` 里的 if 是属性名，不是控制关键字。
          afterParenIsRegex =
            before0 !== "." && before0 !== "#" && /^(if|while|for|switch|with)$/.test(kw0);
        }
      }
      const isRegexStart =
        !postfixIncDec &&
        (afterParenIsRegex ||
          prevCh === "" ||
          "=(,:[!&|?{};+-*%<>~^".includes(prevCh) ||
          /(^|[^\w$])(return|typeof|instanceof|in|of|new|delete|void|case)$/.test(prevWord));
      if (isRegexStart) {
        let j = i + 1;
        let inClass = false;
        while (j < n) {
          if (src[j] === "\\") {
            j += 2;
            continue;
          }
          if (src[j] === "[") inClass = true;
          else if (src[j] === "]") inClass = false;
          else if (src[j] === "/" && !inClass) {
            j++;
            break;
          } else if (src[j] === "\n") break;
          j++;
        }
        blank(i, j);
        i = j;
        continue;
      }
    }
    i++;
  }
  return out.join("");
}

// 返回「无条件 process.exit(0)」所在的行号列表。
// 判定三层：① 块栈最内层的具名块头是有条件块；② 同行前缀（只看最后一个 `}` 之后）
// 紧邻条件头；③ 上一非空行是「未带花括号的条件头」——`if (a)` 换行接 exit、
// 或独占一行的 `else`（Allman 风格）。
// try / catch / for / while / do / function 不算条件块：它们里面的 exit(0) 照样会吞掉失败。
function bareExitZeroLines(src) {
  const masked = maskCommentsAndStrings(src);
  const lineStarts = [0];
  for (let i = 0; i < masked.length; i++) if (masked[i] === "\n") lineStarts.push(i + 1);
  const lineOf = (pos) => {
    let lo = 0;
    let hi = lineStarts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (lineStarts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  };
  // 只有这些块头算「有条件」。try / catch / for / while / do 里的 exit(0) 仍算吞失败。
  const COND_HEADS = new Set(["if", "else", "switch", "case", "default"]);
  const re = /process\s*\.\s*exit\s*\(\s*0\s*\)/y;
  const stack = [];
  const hits = [];

  // 上一非空行是不是一个「没带花括号的条件头」。
  // 只认 if / else if —— for / while 的循环体不算条件块（与 COND_HEADS 同源），
  // 否则 `for (…)` 换行 `exit(0)` 会被误判成有条件。
  // 必须是结构判定而非文本判定：从行尾的 `)` 反向做括号配对，取配对 `(` 之前的关键字。
  // `if (ok) run()` 的配对 `(` 属于 `run(`，头是 run —— exit 与那个 if 没有支配关系，
  // 不能判绿；只要求「行尾是 ) 且含 if (」会把整类顶层 exit 放过去。
  const prevLineIsCondHead = (lineStart) => {
    let p = lineStart - 1;
    while (p >= 0 && /\s/.test(masked[p])) p--;
    if (p < 0) return false;
    let q = p;
    while (q >= 0 && masked[q] !== "\n") q--;
    const prev = masked.slice(q + 1, p + 1).trim();
    if (!prev) return false;
    if (/\{\s*$/.test(prev)) return false; // 开了花括号块，交给 stack 判
    // Allman 风格的 else 分支：独占一行的 `else`，或与闭合花括号合写的 `} else`。
    // `if (a) { … } else` 换行接 exit(0) 是有条件的，不能判红。
    // 中间那组必须是可选的：`prev` 已 trim，裸 `else` 前面没有字符可消费。
    // 前导字符类要排除 `.`：`o.else` 是属性名，不是 else 分支。
    if (/(^|[^\w$.])(\}|;|\s)?else\s*$/.test(prev)) return true;
    // 行尾必须是 `)`，从它反向配对取条件关键字 —— 允许跨行（多行条件头
    // `if (` ⏎ `a &&` ⏎ `b` ⏎ `)` ⏎ exit）。只在一个语句内配对：越过
    // `;` / `{` / `}` 还没配到就不是条件头。
    // 不做「向上累积 N 行再搜 if (」那种文本窗口 —— 它会把上方 40 行内任何一个
    // `if (a) return;` 的 if 借给无关的顶层 exit(0)，等于给空转绿灯开后门。
    let m = p;
    while (m >= 0 && /[\s;]/.test(masked[m])) {
      // `if (a);` 是空语句体，那个 if 不支配下一行 —— 尾随分号直接否掉。
      if (masked[m] === ";") return false;
      m--;
    }
    if (m < 0 || masked[m] !== ")") return false;
    let depth = 0;
    let open = -1;
    for (; m >= 0; m--) {
      const ch = masked[m];
      if (ch === ")") depth++;
      else if (ch === "(") {
        depth--;
        if (depth === 0) {
          open = m;
          break;
        }
      } else if (ch === ";" || ch === "{" || ch === "}") break;
    }
    if (open < 0) return false;
    let s = open - 1;
    while (s >= 0 && /\s/.test(masked[s])) s--;
    const e = s;
    while (s >= 0 && /[\w$]/.test(masked[s])) s--;
    const kw = masked.slice(s + 1, e + 1);
    const before = s >= 0 ? masked[s] : "";
    // `obj.if(x)` / `#if(x)` / `a?.if(x)`：属性名不是条件头，与下一行 exit 无支配关系。
    if (before === "." || before === "#") return false;
    // 只认 if（`else if (…)` 的配对 `(` 前同样是 `if`）。
    // for / while / switch 的循环体不算条件块，与 COND_HEADS 同源。
    return kw === "if";
  };

  for (let i = 0; i < masked.length; i++) {
    const ch = masked[i];
    if (ch === "{") {
      let j = i - 1;
      while (j >= 0 && /\s/.test(masked[j])) j--;
      let head = "";
      if (j >= 0 && masked[j] === ")") {
        let depth = 0;
        let k = j;
        for (; k >= 0; k--) {
          if (masked[k] === ")") depth++;
          else if (masked[k] === "(") {
            depth--;
            if (depth === 0) break;
          }
        }
        let s = k - 1;
        while (s >= 0 && /\s/.test(masked[s])) s--;
        while (s >= 0 && /[\w$]/.test(masked[s])) s--;
        head = masked.slice(s + 1, k);
      } else {
        let s = j;
        while (s >= 0 && /[\w$]/.test(masked[s])) s--;
        head = masked.slice(s + 1, j + 1);
      }
      stack.push(head);
      continue;
    }
    if (ch === "}") {
      stack.pop();
      continue;
    }
    re.lastIndex = i;
    if (!re.test(masked)) continue;
    // 从栈顶往下取第一个具名块头。`if (a) { do { exit(0) } }` 的最内层是 do 而不是 if，
    // 而 do 体必执行一次，失败照样被吞 —— 所以不能问「有没有条件祖先」。
    // 裸块 `{` 没有块头（head 为空），跳过继续往上找。
    let inCondBlock = false;
    for (let k = stack.length - 1; k >= 0; k--) {
      const h = stack[k].trim();
      if (!h) continue;
      inCondBlock = COND_HEADS.has(h);
      break;
    }
    const lineStart = lineStarts[lineOf(i) - 1];
    const prefix = masked.slice(lineStart, i);
    // 同行条件头：只看最后一个 `}` 之后的片段。更早出现的 `}`（对象字面量、已闭合的
    // if/for 块）与这条 exit 没有支配关系，不能参与判定；而 `if (a) { … } exit(0)`
    // 的 `}` 已闭合该块，tail 为空 → 判红，正是要拦的写法。
    const tail = prefix.slice(prefix.lastIndexOf("}") + 1).trim();
    const inlineCond =
      /(^|[^\w$])(if|else\s+if|switch)\s*\([^()]*\)\s*$/.test(tail) ||
      // `if (a) b && process.exit(0)`：条件头之后是表达式而非语句，
      // 只要没出现 `;` / `{` / `}`，这条 exit 仍受该条件支配。
      /(^|[^\w$])(if|else\s+if)\s*\([^()]*\)[^;{}]*$/.test(tail) ||
      /(^|[^\w$])(else|default)\s*$/.test(tail) ||
      /(^|[^\w$])case\s+[^:]*:\s*$/.test(tail);
    // 上一行的 `if (…)` 只支配下一行的**第一条语句**。若 exit 的同行前缀里已有
    // `;` / `{` / `}`，说明它前面还有别的语句，不受那个条件头支配 —— 否则
    // `if (a)` ⏎ `foo(); process.exit(0)` 会被判绿，脚本永远 exit 0。
    const prevHeadApplies = !/[;{}]/.test(prefix) && prevLineIsCondHead(lineStart);
    if (!inCondBlock && !inlineCond && !prevHeadApplies) {
      hits.push(lineOf(i));
    }
    i = re.lastIndex - 1;
  }
  return hits;
}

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
    // require( 与 --remote-debugging-port 用「只抹注释」的版本判定：
    // 注释里写「以前用过 require(」是说明文字，写成字符串的端口参数才是真起浏览器。
    const commentFree = maskCommentsOnly(src);

    if (/(^|[^.\w])require\s*\(/.test(commentFree)) {
      console.error(`  FAIL ${where} 用了 require()（ESM 下会抛错，脚本等于没跑）`);
      fails.push(`${where}:require`);
    }

    // 失败路径的合法形态：process.exit(1) / process.exitCode / finish(fails) /
    // 三元式 process.exit(fails.length ? 1 : 0)（t52 给 9 个 debug 脚本用的就是最后这种）。
    // 判定源必须脱敏：注释里写一句「以前这里是 process.exit(1)」、或字符串里出现该片段，
    // 都不等于有失败路径 —— 那正是本门禁要拦的空转绿灯。三元只认 `? 1 : 0` 这个方向。
    // 括号内允许空白：`process.exit( 1 )` 同样是失败路径。
    const maskedSrc = maskCommentsAndStrings(src);
    const hasFailurePath =
      /process\.exit\(\s*1\s*\)|process\.exitCode|finish\(\s*fails\s*\)|process\.exit\(\s*[^)]*\?\s*1\s*:\s*0\s*\)/.test(
        maskedSrc,
      );
    if (!hasFailurePath) {
      console.error(`  FAIL ${where} 没有任何失败路径（无断言/无 exit 1）`);
      fails.push(`${where}:nofail`);
    }

    // 结尾判据并入这里：不再对未脱敏的 `src.trimEnd()` 做正则，否则「文件末尾的有条件 exit(0)」
    // 会被误判成无条件收尾。只有该行同时被判据 5 判为无条件、且它是最后一条语句，才追加诊断。
    const tailMasked = maskedSrc.replace(/\s+$/, "");
    const lastCodeLine = tailMasked ? tailMasked.split("\n").length : 0;
    for (const line of bareExitZeroLines(src)) {
      const tailNote =
        line === lastCodeLine && /process\s*\.\s*exit\s*\(\s*0\s*\)\s*;?\s*$/.test(tailMasked)
          ? "，且它是文件最后一条语句（所有失败都会被吞）"
          : "";
      console.error(
        `  FAIL ${where}:${line} 无条件 process.exit(0)（不在 if/else/switch 块内，失败会被吞${tailNote}）`,
      );
      fails.push(`${where}:bareexit0@${line}`);
    }

    // 只有真起浏览器跑页面的脚本才需要 BASE；纯静态门禁与工具库不需要。
    const drivesBrowser = /remote-debugging-port/.test(commentFree);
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
