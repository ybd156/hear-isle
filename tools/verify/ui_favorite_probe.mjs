#!/usr/bin/env node
// t67 · 收藏链路真鼠标回归（CDP）。默认由 run-e2e.py --ui-probe 调用，也可单独跑。
//
// 背景（docs/ui.md §9.1 第 2 条）：t65 证明「收藏偶发不触发」是诊断探针
// 自己把 wasm 打 trap（`assertion failed: old_size > 0` @ `__wbindgen_realloc`），
// 撤掉探针后 20/20 全绿。本脚本把那条结论固化成可重复的机器闸门：
//
//   判据（三条全中才算 PASS）
//     ① `POST /api/favorite` 条数 == 点击数（每次点击恰好 1 条）
//     ② 每次点击后 `aria-pressed` 都翻转（true↔false）
//     ③ 全程 console / exception 里 0 条 `old_size > 0` / panic / `RuntimeError: unreachable`
//
// 前置条件
//   * Chrome/Chromium（自动从 PATH 查找，也可用 --chrome 或 CHROME 环境变量覆盖）
//   * 被测服务已在跑，且 `/` 提供最新 `dist`（run-e2e.py 会自己起临时实例并传 --url）
//   * 服务上至少有一条曲目（`-UiProbe` 会先用 e2e 的 fixture 扫描）
//   * Node ≥ 20（用到全局 fetch / WebSocket；本机 v24）
//
// 收尾（§9.2 硬规矩）
//   * 一次性 profile：系统临时目录下的 `uiprobe-<随机>`，结束时递归删
//   * `--remote-debugging-port=0`，从 `DevToolsActivePort` 读真实端口，不写死
//   * try/finally：`Browser.close()` → 不行就向自己的进程组发 SIGKILL
//   * 只杀自己起的 chrome 进程组，不按进程名一把梭
//
// 用法
//   node tools/verify/ui_favorite_probe.mjs --url http://127.0.0.1:PORT [--clicks 10]
//        [--user admin --pass admin] [--headed] [--keep-profile] [--json-out x.json]
//
// 退出码：0 = PASS；1 = FAIL（判据不满足）；2 = 环境/连接失败（Chrome 起不来等，记 SKIP 用）

import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

function parseArgs(argv) {
  const out = {
    url: "",
    clicks: 10,
    user: "admin",
    pass: "admin",
    chrome: "",
    headed: false,
    keepProfile: false,
    jsonOut: "",
    clickGapMs: 40,
    settleMs: 700,
    route: "#/tracks",
    timeoutMs: 60000,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i];
    if (a === "--url") out.url = next();
    else if (a === "--clicks") out.clicks = Number(next());
    else if (a === "--user") out.user = next();
    else if (a === "--pass") out.pass = next();
    else if (a === "--chrome") out.chrome = next();
    else if (a === "--headed") out.headed = true;
    else if (a === "--keep-profile") out.keepProfile = true;
    else if (a === "--json-out") out.jsonOut = next();
    else if (a === "--click-gap-ms") out.clickGapMs = Number(next());
    else if (a === "--settle-ms") out.settleMs = Number(next());
    else if (a === "--route") out.route = next();
    else if (a === "--timeout-ms") out.timeoutMs = Number(next());
    else if (a === "-h" || a === "--help") {
      console.log(readFileSync(fileURLToPath(import.meta.url), "utf-8").split("*/")[0]);
      process.exit(0);
    }
  }
  return out;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

class Cdp {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.id = 0;
    this.pending = new Map();
    this.handlers = [];
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener("open", () => resolve());
      this.ws.addEventListener("error", (e) => reject(new Error("ws error: " + e.message)));
    });
    this.ws.addEventListener("message", (ev) => {
      let msg;
      try {
        msg = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message + " (" + msg.error.code + ")"));
        else resolve(msg.result);
      } else if (msg.method) {
        for (const h of this.handlers) {
          try {
            h(msg);
          } catch {
            /* ignore handler errors */
          }
        }
      }
    });
  }
  send(method, params = {}) {
    const id = ++this.id;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
      setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error("CDP timeout: " + method));
        }
      }, 20000);
    });
  }
  on(fn) {
    this.handlers.push(fn);
  }
  close() {
    try {
      this.ws.close();
    } catch {
      /* ignore */
    }
  }
}

async function getJson(url, opts) {
  const r = await fetch(url, opts);
  return { status: r.status, text: await r.text() };
}

async function waitForDevToolsPort(profileDir, deadline) {
  const f = join(profileDir, "DevToolsActivePort");
  while (Date.now() < deadline) {
    if (existsSync(f)) {
      const txt = readFileSync(f, "utf-8").trim().split(/\r?\n/);
      if (txt[0] && /^\d+$/.test(txt[0])) return Number(txt[0]);
    }
    await sleep(120);
  }
  throw new Error("DevToolsActivePort 未出现（Chrome 没起来或被策略拦了）");
}

async function evalIn(cdp, expression, awaitPromise = false) {
  const r = await cdp.send("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise,
    userGesture: true,
  });
  if (r.exceptionDetails) {
    throw new Error("page eval 失败: " + (r.exceptionDetails.text || "") + " " + expression.slice(0, 80));
  }
  return r.result ? r.result.value : undefined;
}

async function waitFor(cdp, expression, deadline, label) {
  while (Date.now() < deadline) {
    try {
      if (await evalIn(cdp, expression)) return true;
    } catch {
      /* retry */
    }
    await sleep(200);
  }
  throw new Error("等待超时: " + label);
}

function findChrome() {
  const candidates = [
    process.env.CHROME,
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/snap/bin/chromium",
  ].filter(Boolean);
  for (const c of candidates) {
    if (c.includes("/") && existsSync(c)) return c;
    if (!c.includes("/")) {
      for (const dir of (process.env.PATH || "").split(":")) {
        const p = join(dir, c);
        if (existsSync(p)) return p;
      }
    }
  }
  return "";
}

function killTree(pid) {
  return new Promise((resolve) => {
    if (!pid) return resolve();
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        /* already gone */
      }
    }
    resolve();
  });
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (!args.url) {
    console.error("UIPROBE|ERROR|missing --url");
    process.exit(2);
  }
  const base = args.url.replace(/\/+$/, "");
  if (!args.chrome) args.chrome = findChrome();
  if (!args.chrome) {
    console.error("UIPROBE|ERROR|chrome not found（安装 chromium 或用 --chrome / CHROME 指定）");
    process.exit(2);
  }
  if (!existsSync(args.chrome)) {
    console.error("UIPROBE|ERROR|chrome not found: " + args.chrome);
    process.exit(2);
  }

  const profile = mkdtempSync(join(tmpdir(), "uiprobe-"));
  const chromeArgs = [
    "--remote-debugging-port=0",
    "--user-data-dir=" + profile,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-extensions",
    "--disable-background-networking",
    "--disable-sync",
    "--window-size=1280,900",
    "about:blank",
  ];
  if (!args.headed) chromeArgs.unshift("--headless=new");

  const result = {
    url: base,
    profile,
    clicks: args.clicks,
    posts: 0,
    fav_statuses: [],
    fav_bodies: [],
    toggles: [],
    panics: [],
    console_errors: [],
    errors: [],
    result: "FAIL",
    started: new Date().toISOString(),
  };

  let child = null;
  let cdp = null;
  let cleanupNote = "";

  try {
    child = spawn(args.chrome, chromeArgs, { stdio: "ignore", detached: true });
    const deadline = Date.now() + args.timeoutMs;
    const port = await waitForDevToolsPort(profile, deadline);
    result.devtools_port = port;

    // 找页面 target（Chrome 用 about:blank 启动会有一个 page）
    let ws = "";
    while (Date.now() < deadline) {
      const list = await getJson(`http://127.0.0.1:${port}/json/list`);
      const pages = JSON.parse(list.text).filter((t) => t.type === "page");
      if (pages.length) {
        ws = pages[0].webSocketDebuggerUrl;
        break;
      }
      await sleep(150);
    }
    if (!ws) throw new Error("/json/list 里没有 page target");

    cdp = new Cdp(ws);
    await cdp.ready;
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Network.enable");

    const PANIC_RE = /old_size > 0|RuntimeError: unreachable|panicked at|__wbindgen_realloc/;
    const favReq = new Map(); // requestId -> postData（只跟踪 /api/favorite 的请求）
    cdp.on((msg) => {
      if (msg.method === "Runtime.consoleAPICalled") {
        const parts = (msg.params.args || []).map((a) => {
          if (a.value !== undefined) return String(a.value);
          if (a.description) return a.description;
          return a.type;
        });
        const line = parts.join(" ");
        if (PANIC_RE.test(line)) result.panics.push(line.slice(0, 300));
        else if (msg.params.type === "error") result.console_errors.push(line.slice(0, 300));
      } else if (msg.method === "Runtime.exceptionThrown") {
        const d = msg.params.exceptionDetails || {};
        const line = (d.exception && (d.exception.description || d.exception.value)) || d.text || "";
        if (PANIC_RE.test(String(line))) result.panics.push(String(line).slice(0, 300));
        else result.console_errors.push(String(line).slice(0, 300));
      } else if (msg.method === "Log.entryAdded") {
        const e = msg.params.entry || {};
        if (PANIC_RE.test(String(e.text || ""))) result.panics.push(String(e.text).slice(0, 300));
      } else if (msg.method === "Network.requestWillBeSent") {
        const r = msg.params.request || {};
        if (r.method === "POST" && /\/api\/favorite(\?|$)/.test(r.url || "")) {
          result.posts++;
          favReq.set(msg.params.requestId, String(r.postData || ""));
        }
      } else if (msg.method === "Network.responseReceived") {
        const rid = msg.params.requestId;
        if (favReq.has(rid)) {
          const resp = msg.params.response || {};
          result.fav_statuses.push(resp.status);
          if (result.fav_bodies.length < 3 && resp.status >= 400) {
            result.fav_bodies.push("post=" + favReq.get(rid).slice(0, 120));
          }
          favReq.delete(rid);
        }
      }
    });

    // 登录：**在 Node 侧**拿 token，再用 addScriptToEvaluateOnNewDocument 预置到
    // localStorage，然后才导航。不能"页面里登录完再 setItem"——前端 api::exec 遇到
    // 401 会 force_logout() 清 token，首屏 `/api/me` 的 401 会把刚写进去的 token 抹掉
    // （实测：先 fetch 登录再 reload，token 读回是空串，页面停在登录表单）。
    const lr = await fetch(base + "/api/auth/login", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ username: args.user, pw: args.pass }),
    });
    const lj = await lr.json().catch(() => ({}));
    const token = lj && lj.data && lj.data.token;
    if (!token) throw new Error("登录失败（/api/auth/login 没给 data.token）");
    await cdp.send("Page.addScriptToEvaluateOnNewDocument", {
      source:
        "try{localStorage.setItem('ty_token'," +
        JSON.stringify(token) +
        ")}catch(e){}",
    });
    await cdp.send("Page.navigate", { url: base + "/" + args.route });
    await sleep(1800);
    const tokenSeen = await evalIn(cdp, "(localStorage.getItem('ty_token')||'').length");
    result.token_len = tokenSeen;
    if (!tokenSeen) throw new Error("token 没能写进 localStorage（页面仍是未登录态）");

  // 等曲目行出现（最多 30s，弱网/大库时自动扫描可能慢）
    await waitFor(
      cdp,
      `document.querySelectorAll('table.tracks tbody tr button[title="收藏"]').length > 0`,
      Date.now() + 30000,
      "table.tracks tbody tr button[title=\"收藏\"]",
    );

    const total = await evalIn(
      cdp,
      `document.querySelectorAll('table.tracks tbody tr button[title="收藏"]').length`,
    );
    result.favorite_buttons = total;

    // t81：这里的 fetch 必须自带 Authorization。原生 /api 认 Bearer（cookie 只是登录回执），
    // 页面自己的请求走 localStorage 里的 ty_token；早先这行没带 header → 401 → 永远读 0，
    // 于是 favs=0→0 看着像「没落库」，其实是计数器瞎了。
    const FAV_JS = `fetch('/api/favorites',{headers:{Authorization:'Bearer '+(localStorage.getItem('ty_token')||'')}})
      .then(r=>r.json()).then(j=>{const d=j&&j.data;if(!d)return -1;
      return (typeof d.total==='number')?d.total:((d.items||[]).length)}).catch(()=>-1)`;
    const before = await evalIn(cdp, FAV_JS, true);
    result.favorites_before = before;

    for (let i = 0; i < args.clicks; i++) {
      const idx = i % Math.min(total, 3); // 前三条轮转，避免同一行连续点导致状态歧义
      const rect = await evalIn(
        cdp,
        `(()=>{const b=document.querySelectorAll('table.tracks tbody tr button[title="收藏"]')[${idx}];
              if(!b) return null; const r=b.getBoundingClientRect();
              return {x:r.left+r.width/2, y:r.top+r.height/2, pressed:b.getAttribute('aria-pressed')};})()`,
      );
      if (!rect) throw new Error("第 " + (i + 1) + " 次点击找不到按钮");
      const x = Math.round(rect.x);
      const y = Math.round(rect.y);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      await cdp.send("Input.dispatchMouseEvent", {
        type: "mousePressed",
        x,
        y,
        button: "left",
        buttons: 1,
        clickCount: 1,
      });
      await sleep(args.clickGapMs);
      await cdp.send("Input.dispatchMouseEvent", {
        type: "mouseReleased",
        x,
        y,
        button: "left",
        buttons: 0,
        clickCount: 1,
      });
      await sleep(args.settleMs);
      const after = await evalIn(
        cdp,
        `(()=>{const b=document.querySelectorAll('table.tracks tbody tr button[title="收藏"]')[${idx}];
              return b?b.getAttribute('aria-pressed'):null;})()`,
      );
      result.toggles.push({ click: i + 1, button: idx, before: rect.pressed, after });
    }

    const afterFav = await evalIn(cdp, FAV_JS, true);
    result.favorites_after = afterFav;
    // DOM 侧真实按下状态（aria-pressed=true 的按钮数），用来跟服务端列表对账：
    // 只翻 aria 不落库、或落库了但界面没跟上，都会在这里露馅。
    result.dom_pressed = await evalIn(
      cdp,
      `document.querySelectorAll('table.tracks tbody tr button[title="收藏"][aria-pressed="true"]').length`,
    );

    // 判据
    const flips = result.toggles.filter((t) => t.before !== t.after).length;
    result.flips = flips;
    const checks = {
      posts_equal_clicks: result.posts === args.clicks,
      posts_all_2xx:
        result.fav_statuses.length === args.clicks &&
        result.fav_statuses.every((s) => s >= 200 && s < 300),
      aria_flipped_each: flips === args.clicks,
      no_panic: result.panics.length === 0,
      // t81：服务端真的落库了（读得到且确实变了），且界面与服务端列表对得上。
      // 10 次点击轮流打前 3 行 ⇒ 结束时至少 1 行是「已收藏」，所以 after>before 是安全下界。
      favs_readable: result.favorites_before >= 0 && result.favorites_after >= 0,
      favs_delta_positive: result.favorites_after > result.favorites_before,
      favs_match_dom: result.dom_pressed === result.favorites_after,
    };
    result.checks = checks;
    result.ok =
      checks.posts_equal_clicks &&
      checks.posts_all_2xx &&
      checks.aria_flipped_each &&
      checks.no_panic &&
      checks.favs_readable &&
      checks.favs_delta_positive &&
      checks.favs_match_dom;
    result.result = result.ok ? "PASS" : "FAIL";
  } catch (e) {
    result.errors.push(String(e && e.message ? e.message : e));
    result.result = "ERROR";
  } finally {
    // Browser.close 优先，兜底向自己的进程组发 SIGKILL
    try {
      if (cdp) {
        await cdp.send("Browser.close").catch(() => {});
      }
    } catch {
      /* ignore */
    }
    if (cdp) cdp.close();
    await sleep(300);
    if (child && child.pid) {
      const alive = (() => {
        try {
          process.kill(child.pid, 0);
          return true;
        } catch {
          return false;
        }
      })();
      if (alive) {
        await killTree(child.pid);
        cleanupNote = "killed=1";
      } else {
        cleanupNote = "killed=0";
      }
    }
    if (!args.keepProfile) {
      try {
        rmSync(profile, { recursive: true, force: true });
        cleanupNote += " profile=removed";
      } catch (e) {
        cleanupNote += " LEAK=" + profile;
      }
    } else {
      cleanupNote += " profile=kept:" + profile;
    }
    result.cleanup = cleanupNote;
  }

  if (args.jsonOut) {
    try {
      writeFileSync(args.jsonOut, JSON.stringify(result, null, 2), "utf-8");
    } catch (e) {
      console.error("UIPROBE|WARN|json-out 写入失败: " + e.message);
    }
  }

  const detail = [
    "clicks=" + result.clicks,
    "posts=" + result.posts,
    "codes=" + (result.fav_statuses.length ? result.fav_statuses.join("/") : "-"),
    "flips=" + (result.flips ?? "-") + "/" + result.clicks,
    "panics=" + result.panics.length,
    "favs=" + (result.favorites_before ?? "?") + "→" + (result.favorites_after ?? "?"),
    "dom=" + (result.dom_pressed ?? "?"),
  ].join(" ");
  console.log("UIPROBE|" + result.result + "|" + detail);
  // 判据逐条留痕：FAIL 时不用回头翻 JSON 也知道是哪一条崩的
  console.log("UIPROBE|checks|" + JSON.stringify(result.checks || {}));
  if (result.panics.length) console.log("UIPROBE|panic|" + result.panics[0]);
  if (result.fav_bodies.length) console.log("UIPROBE|favbody|" + result.fav_bodies[0]);
  if (result.errors.length) console.log("UIPROBE|error|" + result.errors[0]);
  console.log("UIPROBE|cleanup|" + cleanupNote);
  process.exit(result.result === "PASS" ? 0 : result.result === "ERROR" ? 2 : 1);
}

main().catch((e) => {
  console.error("UIPROBE|FATAL|" + (e && e.stack ? e.stack : e));
  process.exit(2);
});
