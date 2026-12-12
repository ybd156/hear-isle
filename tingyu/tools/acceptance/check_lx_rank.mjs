// 自定义源「取链顺序」的实测：成功率要显示出来，顺序要按成功率排，
// 手动上移/下移之后顺序要立刻生效（战绩清零）。
//
// 为什么要实测：顺序是后端算一遍（EnabledList）、前端又按同一套规则排一遍
// （lxOrderOf）的结果，两处算法一漂移，页面显示的顺序就和实际取链顺序不一致，
// 而这种「都对但合起来不对」的问题 go test / node --test 都看不见。
//
// 用法：TY_TOKEN=<登录 token> node tools/acceptance/check_lx_rank.mjs [BASE]
// 需要实例里已经有两个启用同一源的脚本，且它们的战绩不同（见 README 的造数步骤）。
import { spawn } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, finish, requireArg } from './_assert.mjs';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9289;
const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const TOKEN = requireArg(process.env.TY_TOKEN, '用法: TY_TOKEN=<登录 token> node tools/acceptance/check_lx_rank.mjs');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const profile = join(tmpdir(), 'ty-lxrank-' + Date.now());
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

  await send('Page.navigate', { url: BASE + '/#/settings' });
  await sleep(1500);
  await evalJs(`localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); true`);
  await send('Page.reload', { ignoreCache: true });
  await sleep(3500);

  const snap = async () => JSON.parse(await evalJs(`JSON.stringify({
    orders: [...document.querySelectorAll('.lx-order')].map(box => ({
      src: box.dataset.lxOrder,
      names: [...box.querySelectorAll('.lx-order-name')].map(e => e.textContent.trim()),
      rates: [...box.querySelectorAll('.lx-order-rate')].map(e => e.textContent.trim()),
    })),
    hint: (document.querySelector('.lx-order-hint') || {}).textContent || '',
  })`));

  const s1 = await snap();
  must(fails, '设置页画出了取链顺序块', s1.orders.length >= 1, '实际 ' + s1.orders.length + ' 块');
  const box = s1.orders[0] || { names: [], rates: [] };
  must(fails, '顺序块里两个脚本都在', box.names.length === 2, JSON.stringify(box.names));
  must(fails, '每个脚本都显示成功率', box.rates.length === 2 && box.rates.every((x) => /%|未试过/.test(x)), JSON.stringify(box.rates));
  must(fails, '成功率高的脚本排在第一位（9/10 应压过 1/8）', /甲/.test(box.names[0] || ''), JSON.stringify(box.names));
  must(fails, '提示文案说明「按成功率自动排」', /成功率/.test(s1.hint), s1.hint.slice(0, 80));

  // 点第一行的「下移」：手动排序要立刻生效，且该源战绩被清零。
  events.length = 0;
  const clicked = await evalJs(`(() => {
    const box = document.querySelector('.lx-order');
    if (!box) return false;
    const btn = box.querySelector('[data-lx-omove="1"]');
    if (!btn) return false;
    btn.click();
    return true;
  })()`);
  must(fails, '第一行有「下移」按钮', clicked === true, String(clicked));
  await sleep(1500);

  const s2 = await snap();
  const box2 = s2.orders[0] || { names: [], rates: [] };
  must(fails, '手动下移后顺序翻转', /乙/.test(box2.names[0] || ''), JSON.stringify(box2.names));
  must(fails, '手动排序后战绩清零（显示「未试过」）', box2.rates.every((x) => x === '未试过'), JSON.stringify(box2.rates));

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
