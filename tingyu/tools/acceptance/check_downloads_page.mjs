// 下载页（#/downloads）的实测：页面真能渲染、老入口真会重定向、接口真被调。
//
// 为什么要实测而不是只看代码：这个页是新增的独立路由，能不能打开取决于
// 三件容易各自都对、合起来却不工作的事——app.js 的分片清单里有没有它、
// router.js 的路由表里有没有它、views-downloads.js 解构 window.TY 时那些
// 函数是不是都已经由前面的分片挂上。任一处漏了，页面就是白屏或抛
// "xxx is not a function"，而 go test / node --test 都看不见。
//
// 用法：TY_TOKEN=<登录 token> node tools/acceptance/check_downloads_page.mjs [BASE]
// 需要 52100 上有新构建在跑。
import { spawn } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, finish, requireArg } from './_assert.mjs';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9287;
const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const TOKEN = requireArg(process.env.TY_TOKEN, '用法: TY_TOKEN=<登录 token> node tools/acceptance/check_downloads_page.mjs');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const profile = join(tmpdir(), 'ty-dlpage-' + Date.now());
const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`,
  '--user-data-dir=' + profile,
  '--no-first-run', '--disable-gpu', '--mute-audio',
  '--window-size=1440,900', 'about:blank',
], { stdio: 'ignore' });

let ws = null;
const fails = [];
try {
  let targets = null;
  for (let i = 0; i < 60; i++) {
    try {
      targets = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      if (targets.some((t) => t.type === 'page')) break;
    } catch { /* 还没起来 */ }
    await sleep(200);
  }
  const page = (targets || []).find((t) => t.type === 'page');
  if (!page) throw new Error('Chrome CDP 未就绪');

  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

  let seq = 0;
  const waiting = new Map();
  const events = [];
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && waiting.has(msg.id)) { waiting.get(msg.id)(msg); waiting.delete(msg.id); }
    else if (msg.method) events.push(msg);
  };
  const send = (method, params = {}) => new Promise((res) => {
    const id = ++seq;
    waiting.set(id, res);
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evalJs = async (expr) => {
    const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
    if (r.result?.exceptionDetails) throw new Error('页面脚本抛错：' + JSON.stringify(r.result.exceptionDetails.exception?.description || r.result.exceptionDetails.text));
    return r.result?.result?.value;
  };

  await send('Runtime.enable');
  await send('Log.enable');
  await send('Page.enable');

  // 先落到同源页，把 token 塞进 localStorage，然后**整页重载**。
  // 只改 hash 不会重载文档，app 启动时已经把空 token 读进 state.token 了，
  // 后面所有请求都会 401——所以必须 reload，让启动流程重新读一次。
  await send('Page.navigate', { url: BASE + '/#/downloads' });
  await sleep(1500);
  await evalJs(`localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); true`);
  await send('Page.reload', { ignoreCache: true });
  await sleep(3000);

  const seen = await evalJs(`JSON.stringify({
    hash: location.hash,
    h2: [...document.querySelectorAll('#view h2')].map((e) => e.textContent.trim()),
    stats: document.querySelectorAll('#dlStats .dl-stat').length,
    statsText: (document.getElementById('dlStats') || {}).textContent || '',
    empty: [...document.querySelectorAll('#dlBody .empty')].map((e) => e.textContent.trim()),
    navOn: [...document.querySelectorAll('.nav-item.active')].map((e) => e.textContent.trim()),
    body: (document.getElementById('dlBody') || {}).textContent || '',
    rows: document.querySelectorAll('#dlBody .dl-table tbody tr').length,
    delBtns: document.querySelectorAll('#dlBody [data-act="del"]').length,
    playBtns: document.querySelectorAll('#dlBody [data-act="play"]').length,
  })`);
  const s = JSON.parse(seen);

  must(fails, '路由落在 #/downloads', s.hash === '#/downloads', '实际 ' + JSON.stringify(s.hash));
  must(fails, '页面标题是「下载」', s.h2.includes('下载'), JSON.stringify(s.h2));
  must(fails, '四张数字卡都在', s.stats === 4, s.stats + ' 张：' + s.statsText.slice(0, 80));
  must(fails, '数字卡有中文标签', /任务|下载中|已完成|失败/.test(s.statsText), s.statsText.slice(0, 80));
  must(fails, '侧栏「下载」高亮', s.navOn.some((x) => x.includes('下载')), JSON.stringify(s.navOn));
  must(fails, '列表已经出结果（不是一直「加载中…」）', !/加载中/.test(s.body), s.body.slice(0, 120));
  must(fails, '空库下显示「当前没有下载任务」', /没有下载任务|正在下载/.test(s.body), s.body.slice(0, 120));

  // 表格行数必须和后端返回的条数对上：接口给 3 条、页面画 0 行，
  // 就是渲染链路断了（这正是只看接口测不出来的那类问题）。
  const api = await (await fetch(BASE + '/api/downloads', { headers: { Authorization: 'Bearer ' + TOKEN } })).json();
  const n = (api.data && api.data.items ? api.data.items.length : 0);
  must(fails, `已完成 ${n} 条记录都画成了表格行`, s.rows === n, `页面 ${s.rows} 行 / 接口 ${n} 条`);
  if (n > 0) {
    must(fails, '每条记录都有「删记录」按钮', s.delBtns >= n, s.delBtns + ' 个按钮 / ' + n + ' 条');
  }

  // 老入口 #/online?tab=dl 必须被重定向到新页面（老书签不能白屏）。
  // 先把之前「还没塞 token」那次加载的 401 清掉，只看重载之后的日志。
  events.length = 0;
  await send('Page.navigate', { url: BASE + '/#/online?tab=dl' });
  await sleep(1500);
  const hash2 = await evalJs('location.hash');
  must(fails, '老入口 #/online?tab=dl 重定向到 #/downloads', hash2 === '#/downloads', '实际 ' + JSON.stringify(hash2));

  const errs = events
    .filter((e) => e.method === 'Log.entryAdded' && e.params.entry.level === 'error')
    .map((e) => e.params.entry.text)
    .filter((t) => !/favicon|net::ERR_ABORTED/i.test(t));
  must(fails, '控制台没有报错', errs.length === 0, errs.slice(0, 3).join(' | '));
} catch (e) {
  fails.push(String(e && e.message ? e.message : e));
} finally {
  try { ws && ws.close(); } catch { /* ignore */ }
  try { chrome.kill(); } catch { /* ignore */ }
}

finish(fails);






