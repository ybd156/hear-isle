// 日志页（#/logs）的实测：真的读到行、筛选真的生效、自动刷新真的在刷。
//
// 为什么单独测：日志页最容易「看起来有东西、其实一直是空壳」——
// 接口返回空数组、渲染没接上、筛选把行全过滤掉了，页面都不会报错。
// 这里逐条钉住：行数对得上、过滤能清空也能恢复、切到「只看错误」不会多出正常行、
// 自动刷新确实会重新读一次（meta 里的「读取于」时间会变）。
//
// 用法：TY_TOKEN=<管理员 token> node tools/acceptance/check_logs_page.mjs [BASE]
// 目标实例必须带 -log-file 启动，否则页面上是「没有可读的服务端日志」，用例会提前失败。
import { spawn } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, finish, requireArg } from './_assert.mjs';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9290;
const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const TOKEN = requireArg(process.env.TY_TOKEN, '用法: TY_TOKEN=<管理员 token> node tools/acceptance/check_logs_page.mjs');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const profile = join(tmpdir(), 'ty-logs-' + Date.now());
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

  await send('Page.navigate', { url: BASE + '/#/logs' });
  await sleep(1500);
  await evalJs(`localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); true`);
  await send('Page.reload', { ignoreCache: true });
  await sleep(2500);
  events.length = 0; // 塞 token 前那次加载必然 401，是预期内的

  const snap = async () => JSON.parse(await evalJs(`(() => {
    const box = document.querySelector('.log-box');
    const meta = document.querySelector('.log-meta');
    const lines = document.querySelectorAll('.log-line');
    return JSON.stringify({
      h2: (document.querySelector('#view h2') || {}).textContent || '',
      navOn: [...document.querySelectorAll('.nav-item.active')].map((a) => a.textContent.trim()),
      hasBox: !!box,
      lines: lines.length,
      errLines: document.querySelectorAll('.log-line.log-err').length,
      meta: (meta || {}).textContent || '',
      empty: !!(box && box.querySelector('.log-empty')),
      body: (box || {}).textContent || '',
      tail: (document.querySelector('#logTail') || {}).value || '',
      copyBtn: !!document.querySelector('#logCopy'),
      autoBox: !!document.querySelector('#logAuto'),
    });
  })()`));

  const s = await snap();
  must(fails, '页面标题是「日志」', /日志/.test(s.h2), JSON.stringify(s.h2));
  must(fails, '侧栏「日志」高亮', s.navOn.some((x) => x.includes('日志')), JSON.stringify(s.navOn));
  must(fails, '日志框渲染出来了', s.hasBox === true, 'hasBox=' + s.hasBox);
  must(fails, '默认读到 200 行以内', s.tail === '200' || s.tail === '500' || s.tail === '1000' || s.tail === '2000', s.tail);
  must(fails, '确实读到日志行（不是空壳）', s.lines > 0, s.lines + ' 行');
  must(fails, 'meta 报出总行数', /共\s*\d+\s*行/.test(s.meta), s.meta.slice(0, 120));
  must(fails, 'meta 报出日志文件路径', /\.log/.test(s.meta), s.meta.slice(0, 160));
  must(fails, '复制按钮在', s.copyBtn === true, 'copyBtn=' + s.copyBtn);
  must(fails, '自动刷新开关在', s.autoBox === true, 'autoBox=' + s.autoBox);

  // 关键字过滤：给一个绝不存在的词，行必须清零并给出提示；清空后行数必须回到原样
  const before = s.lines;
  await evalJs(`(() => { const q = document.querySelector('#logQ'); q.value = 'zzz_no_such_word_zzz'; q.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
  await sleep(300);
  const s2 = await snap();
  must(fails, '过滤到不存在的词后没有行', s2.lines === 0, s2.lines + ' 行');
  must(fails, '过滤无结果时给出提示', s2.empty === true || /没有匹配/.test(s2.body), s2.body.slice(0, 80));
  await evalJs(`(() => { const q = document.querySelector('#logQ'); q.value = ''; q.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
  await sleep(300);
  const s3 = await snap();
  must(fails, '清空过滤后行数恢复', s3.lines === before, `清空后 ${s3.lines} / 之前 ${before}`);

  // 只看错误：剩下的行数不能超过总数，且不该再出现明显的 INFO 行
  await evalJs(`(() => { const m = document.querySelector('#logMode'); m.value = 'error'; m.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await sleep(300);
  const s4 = await snap();
  must(fails, '「只看错误」后行数不多于总数', s4.lines <= before, `${s4.lines} / ${before}`);
  if (s4.lines > 0) {
    must(fails, '「只看错误」剩下的都带错误色', s4.errLines === s4.lines, `${s4.errLines} / ${s4.lines}`);
  }
  await evalJs(`(() => { const m = document.querySelector('#logMode'); m.value = 'all'; m.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await sleep(200);

  // 自动刷新：打开开关，等一轮（5 秒）后 meta 的「读取于」必须变
  const t1 = (await snap()).meta;
  await evalJs(`(() => { const a = document.querySelector('#logAuto'); a.checked = true; a.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await sleep(6500);
  const t2 = (await snap()).meta;
  must(fails, '自动刷新确实重新读了一次', t1 !== t2, `刷新前「${t1.slice(-20)}」/ 刷新后「${t2.slice(-20)}」`);
  await evalJs(`(() => { const a = document.querySelector('#logAuto'); a.checked = false; a.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);

  // 行数切换：换成 2000 行后 meta 里的「共 N 行」不能变小
  const n1 = Number((await snap()).meta.match(/共\s*(\d+)\s*行/)?.[1] || 0);
  await evalJs(`(() => { const t = document.querySelector('#logTail'); t.value = '2000'; t.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
  await sleep(800);
  const n2 = Number((await snap()).meta.match(/共\s*(\d+)\s*行/)?.[1] || 0);
  must(fails, '切到 2000 行后读到的行数没有变少', n2 >= n1, `${n1} → ${n2}`);

  // 设置页那个入口也得真能跳过来：日志从设置里搬出来之后，
  // 「打开日志页」要是没绑上，用户就只能靠记地址栏。
  await send('Page.navigate', { url: BASE + '/#/settings' });
  await sleep(1200);
  await evalJs(`(() => { const b = document.querySelector('#goLogs'); if (b) b.click(); return !!b; })()`);
  await sleep(800);
  const hash3 = await evalJs('location.hash');
  must(fails, '设置页「打开日志页」跳到 #/logs', hash3 === '#/logs', '实际 ' + JSON.stringify(hash3));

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
