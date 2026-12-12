// 批量删除的实测：勾选框真的画出来了、全选真的勾上、点「删除选中」真的发请求。
//
// 为什么不只靠 go test：后端批量接口通了，不代表前端这条链路通——
// 勾选框要出现在表格里、全选要能联动、按钮要走 router 的委托、弹窗要能回传模式。
// 任何一处断了，页面上就是「点了没反应」，而单测和接口测试都看不见。
//
// 用法：TY_TOKEN=<登录 token> node tools/acceptance/check_batch_delete.mjs [BASE]
// 需要目标端口上有新构建在跑。表格用 window.TY.trackTable 造 3 行假数据，
// 发出去的 POST 由 window.fetch 桩截住，不真的删库里的东西。
import { spawn } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, finish, requireArg } from './_assert.mjs';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9288;
const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const TOKEN = requireArg(process.env.TY_TOKEN, '用法: TY_TOKEN=<登录 token> node tools/acceptance/check_batch_delete.mjs');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const profile = join(tmpdir(), 'ty-batch-' + Date.now());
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

  await send('Page.navigate', { url: BASE + '/#/library' });
  await sleep(1500);
  await evalJs(`localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); true`);
  await send('Page.reload', { ignoreCache: true });
  await sleep(3000);
  // 塞 token 之前那次加载必然 401（首屏没凭证），那是预期内的，只看重载之后的日志
  events.length = 0;

  // 造 3 行假曲目：只用到表格渲染需要的字段
  const rendered = await evalJs(`(() => {
    const tracks = [1, 2, 3].map((i) => ({
      id: 'fake' + i, title: '测试曲' + i, artist: '测试人', artistId: 'a1',
      album: '测试专辑', albumId: 'b1', format: 'mp3', duration: 180,
    }));
    document.getElementById('view').innerHTML = '<h2>批量删除实测</h2>' + window.TY.trackTable(tracks, 'test');
    return JSON.stringify({
      boxes: document.querySelectorAll('[data-sel-id]').length,
      all: document.querySelectorAll('[data-sel-all]').length,
      barHidden: !!document.querySelector('[data-selbar]').hidden,
      rows: document.querySelectorAll('.tracks tbody tr').length,
    });
  })()`);
  const r0 = JSON.parse(rendered);
  must(fails, '每行都画出了勾选框', r0.boxes === 3, r0.boxes + ' 个');
  must(fails, '表头有「全选」', r0.all === 1, r0.all + ' 个');
  must(fails, '没勾选时批量条是隐藏的', r0.barHidden === true, 'hidden=' + r0.barHidden);
  must(fails, '表格行数与数据一致', r0.rows === 3, r0.rows + ' 行');

  // 全选 → 三个都勾上、批量条出现、计数对得上
  const afterAll = await evalJs(`(() => {
    document.querySelector('[data-sel-all]').click();
    const boxes = [...document.querySelectorAll('[data-sel-id]')];
    const bar = document.querySelector('[data-selbar]');
    return JSON.stringify({
      checked: boxes.filter((b) => b.checked).length,
      hidden: !!bar.hidden,
      cnt: (bar.querySelector('[data-selcnt]') || {}).textContent || '',
      selected: window.TY.selTracks.size,
    });
  })()`);
  const r1 = JSON.parse(afterAll);
  must(fails, '全选把 3 行都勾上', r1.checked === 3, r1.checked + ' 个被勾选');
  must(fails, '全选后批量条出现', r1.hidden === false, 'hidden=' + r1.hidden);
  must(fails, '批量条显示已选 3 首', /已选 3 首/.test(r1.cnt), r1.cnt);
  must(fails, '选中集合里有 3 条', r1.selected === 3, String(r1.selected));

  // 取消单个 → 计数减一，全选框回到「半选」
  const afterOne = await evalJs(`(() => {
    document.querySelectorAll('[data-sel-id]')[0].click();
    const all = document.querySelector('[data-sel-all]');
    return JSON.stringify({
      selected: window.TY.selTracks.size,
      cnt: (document.querySelector('[data-selcnt]') || {}).textContent || '',
      indeterminate: !!all.indeterminate,
    });
  })()`);
  const r2 = JSON.parse(afterOne);
  must(fails, '取消一行后剩 2 条', r2.selected === 2, String(r2.selected));
  must(fails, '计数跟着变', /已选 2 首/.test(r2.cnt), r2.cnt);
  must(fails, '全选框变半选', r2.indeterminate === true, 'indeterminate=' + r2.indeterminate);

  // 桩掉 fetch：确认点「删除选中」走的是批量接口、body 带的是选中的 id
  await evalJs(`(() => {
    window.__posted = [];
    const orig = window.fetch;
    window.fetch = (u, o) => {
      const url = String(u);
      if (url.includes('batch-delete')) {
        window.__posted.push({ url, body: (o && o.body) || '' });
        return Promise.resolve(new Response(JSON.stringify({ code: 0, data: { ok: true, removed: 2, files: 0 } }),
          { status: 200, headers: { 'Content-Type': 'application/json' } }));
      }
      return orig(u, o);
    };
    return true;
  })()`);

  await evalJs(`(() => { document.querySelector('[data-act="batchdeltracks"]').click(); return true; })()`);
  await sleep(600);
  const dlg = await evalJs(`JSON.stringify({
    open: !!document.getElementById('dlgOk'),
    modes: document.querySelectorAll('#dlgBody input[name="delMode"]').length,
    title: (document.querySelector('#dlgTitle') || {}).textContent || '',
  })`);
  const d = JSON.parse(dlg);
  must(fails, '点「删除选中」弹出确认框', d.open === true, JSON.stringify(d));
  must(fails, '确认框给了三种删除方式', d.modes === 3, d.modes + ' 个选项');
  must(fails, '确认框标题带上了条数', /2 首/.test(d.title), d.title);

  await evalJs(`(() => { document.getElementById('dlgOk').click(); return true; })()`);
  await sleep(800);
  const posted = JSON.parse(await evalJs('JSON.stringify(window.__posted || [])'));
  must(fails, '确实发了批量删除请求', posted.length === 1, JSON.stringify(posted).slice(0, 200));
  if (posted.length) {
    must(fails, '打到 /api/tracks/batch-delete', /\/api\/tracks\/batch-delete\?mode=/.test(posted[0].url), posted[0].url);
    let ids = [];
    try { ids = JSON.parse(posted[0].body).ids || []; } catch { /* 留空 */ }
    must(fails, '请求体带 2 个 id', ids.length === 2, JSON.stringify(ids));
  }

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
