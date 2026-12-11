// 在线搜索流式渲染的实测：每来一个源整表重画多少次、翻页后域名是否还在。
//
// 背景：paint() 原来每收到一个 source 消息就 innerHTML 整表重画一次，还顺带跑
// applyProbeMarks + enrichMeta 全量扫描；4 个源就是 4 次全量重绘。改成
// requestAnimationFrame 合并后，同帧到达的多个源只画一次。
//
// 用法：TY_TOKEN=<登录 token> node tools/acceptance/check_stream_paint.mjs
// 需要 52100 上有新构建在跑（真实后端 + 真实在线源）。数字会打印出来，便于对照。
import { spawn, spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, finish, requireArg } from './_assert.mjs';

const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9282;
const BASE = 'http://127.0.0.1:52100';
const KW = process.env.TY_KW || '周杰伦';
const TOKEN = requireArg(process.env.TY_TOKEN, '用法: TY_TOKEN=<登录 token> node tools/acceptance/check_stream_paint.mjs');

const sleep = (ms) => new Promise(r => setTimeout(r, ms));

const profile = join(tmpdir(), 'ty-paint-' + Date.now());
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
      if (targets.some(t => t.type === 'page')) break;
    } catch (_) { /* 还没起来 */ }
    await sleep(200);
  }
  const page = (targets || []).find(t => t.type === 'page');
  if (!page) throw new Error('Chrome CDP 未就绪');

  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

  let seq = 0;
  const pend = new Map();
  const consoleErrors = [];
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.method === 'Runtime.exceptionThrown') {
      const d = m.params.exceptionDetails;
      consoleErrors.push((d.exception && d.exception.description) || d.text || 'unknown');
      return;
    }
    if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
      consoleErrors.push(m.params.args.map(a => a.value || a.description || '').join(' '));
      return;
    }
    if (m.id && pend.has(m.id)) {
      const { res, rej } = pend.get(m.id);
      pend.delete(m.id);
      if (m.error) rej(new Error(JSON.stringify(m.error))); else res(m.result);
    }
  };
  const send = (method, params = {}) => new Promise((res, rej) => {
    const id = ++seq;
    pend.set(id, { res, rej });
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evalJs = async (expression, awaitPromise = false) => {
    const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise, userGesture: true });
    if (r.exceptionDetails) {
      const ex = r.exceptionDetails.exception;
      throw new Error('evaluate: ' + ((ex && ex.description) || r.exceptionDetails.text));
    }
    return r.result.value;
  };
  const goto = async (url) => {
    await send('Page.navigate', { url });
    await sleep(600);
  };

  await send('Runtime.enable');
  await send('Page.enable');

  // 登录态要在页面脚本之前就位：先写 localStorage 再 reload 会被 headless 的
  // 新渲染进程丢掉（写入还没落盘），所以用 addScriptToEvaluateOnNewDocument
  // 在每次新文档创建时注入。
  await send('Page.addScriptToEvaluateOnNewDocument', {
    source: `try { localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); } catch (e) {}`,
  });
  await goto(BASE + '/#/online');
  await send('Page.reload', { ignoreCache: true });
  await sleep(1500);
  // 重载后要等 boot() 跑完路由：等 #onlineList 真的出现，别只等一个静态节点
  for (let i = 0; i < 80; i++) {
    if (await evalJs(`!!document.querySelector('#onlineList')`)) break;
    await sleep(250);
  }
  if (process.env.TY_DEBUG) {
    const diag = await evalJs(`JSON.stringify({
      href: location.href,
      tokLen: (localStorage.getItem('ty_token') || '').length,
      hasList: !!document.querySelector('#onlineList'),
      hasLogin: !!document.querySelector('.login-card'),
      body: (document.body.textContent || '').replace(/\\s+/g, ' ').slice(0, 80),
    })`);
    console.log('[debug] ' + diag);
  }
  must(fails, '在线页打开', await evalJs(`!!document.querySelector('#onlineList')`), '重载后仍没找到 #onlineList（可能落回登录页）');

  // 统计 #onlineList 被整体换掉的次数（每次 innerHTML 赋值会产生一条 addedNodes 记录）。
  // 观察 document.body 的子树而不是节点本身：路由重渲染会把 #onlineList 整个换掉，
  // 挂在旧节点上的 observer 就再也收不到东西了（实测过：计数恒为 0）。
  await evalJs(`(() => {
    window.__paints = 0;
    window.__wipes = 0;
    window.__dataSeen = false;
    new MutationObserver((recs) => {
      for (const r of recs) {
        if (!r.target || r.target.id !== 'onlineList') continue;
        if (r.addedNodes && r.addedNodes.length) { window.__paints++; window.__dataSeen = true; }
        // 只清空、没补内容 = 一次「先清空再填」的擦除。同一个 task 里的两次 innerHTML
        // 会被合并进同一批记录，所以不能靠回调时读行数（那时已经是终态），只能看节点增删。
        else if (r.removedNodes && r.removedNodes.length && window.__dataSeen) window.__wipes++;
      }
    }).observe(document.body, { childList: true, subtree: true });
    return 'armed';
  })()`);

  // 搜：填关键词 + 点搜索
  await evalJs(`(() => {
    const kw = document.querySelector('.online-bar input');
    if (!kw) return 'no-input';
    kw.value = ${JSON.stringify(KW)};
    kw.dispatchEvent(new Event('input', { bubbles: true }));
    document.querySelector('#onlineSearch').click();
    return 'clicked';
  })()`);

  // 慢源单次可到 12–20s，4 个源串不动就等够 70s
  let status = '';
  for (let i = 0; i < 280; i++) {
    status = await evalJs(`(document.querySelector('#onlineStatus') || {}).textContent || ''`);
    if (/^共\s*\d+\s*条/.test(status)) break;
    await sleep(250);
  }
  const paints = await evalJs('window.__paints');
  const wipes = await evalJs('window.__wipes');
  const rows = await evalJs(`document.querySelectorAll('#onlineList tbody tr').length`);
  const boxText = (await evalJs(`(document.querySelector('#onlineList') || {}).textContent || ''`)).trim().slice(0, 120);
  // 源数从「共 N 条（源A 7 / 源B 2 / 源C 1）」里数，不要用全文数字（会把「共 10 条」「3.0s」也算进去）
  const mix = (status.match(/（([^）]*)）/) || [])[1] || '';
  const srcCount = mix ? mix.split('/').length : 1;

  must(fails, '搜到结果', rows > 0, `行数 ${rows}，状态「${status}」，列表区「${boxText}」`);
  must(fails, '确实发生了重绘', paints > 0, '一次重绘都没记录到，观测没接上');
  // 重绘次数的判据只做「不放大」：源消息本来就是一个接一个到（间隔几百毫秒到几秒），
  // 同帧合并最多省掉「最后一源 + done」那一次，指望它把 N 压到 N-1 是不现实的
  // （实测：合并在位时 3 次 / 源 3 个）。这条守的是「别每个源画两次」这类回退。
  must(fails, '重绘次数不放大', paints <= srcCount + 1,
    `重绘 ${paints} 次 / 源 ${srcCount} 个，上限 ${srcCount + 1} · 状态「${status}」`);
  // 有牙的判据：出过数据之后，列表不许被「只清空不填」擦掉（先清空再填的回退会闪空白）。
  // 正常的整表重画是「删旧 + 加新」落在同一条记录里，不会被算成擦除。
  must(fails, '出数据后不再擦空列表', wipes === 0 && paints > 0,
    `擦除 ${wipes} 次 / 重绘 ${paints} 次 · 状态「${status}」`);

  // 翻页：翻页后域名要保住（不然整表会退化成 all，页码也跟着丢）
  const hasPager = await evalJs(`!!document.querySelector('#onlineList button[data-act="page"]:not([disabled])')`);
  if (hasPager) {
    const before = await evalJs(`(document.querySelector('#onlineList tbody tr:first-child') || {}).textContent || ''`);
    await evalJs(`document.querySelector('#onlineList button[data-act="page"]:not([disabled])').click(); 'ok'`);
    await sleep(700);
    const after = await evalJs(`(document.querySelector('#onlineList tbody tr:first-child') || {}).textContent || ''`);
    const ctxName = await evalJs(`(document.querySelector('#onlineList .tracks-wrap') || {dataset:{}}).dataset.ctxname ?? '(none)'`);
    must(fails, '翻页换了内容', after !== '' && after !== before, `before「${before.slice(0, 20)}」after「${after.slice(0, 20)}」`);
    must(fails, '翻页后域名仍在', ctxName !== '' && ctxName !== '(none)', `data-ctxname=「${ctxName}」`);
  }

  must(fails, '无未捕获错误', consoleErrors.length === 0, consoleErrors.slice(0, 3).join(' | '));

  console.log(`重绘 ${paints} 次 · 源约 ${srcCount} 个 · ${rows} 行 · 状态「${status}」`);
} catch (e) {
  must(fails, '脚本执行', false, e.message);
} finally {
  try { if (ws) ws.close(); } catch (_) { /* ignore */ }
  killChrome();
  finish(fails);
}

// t51：清理必须定向 —— 只杀本脚本自己拉起的 chrome：先按 spawn 出来的 PID 杀整棵进程树，
// 再兜底清掉命令行里带本脚本独有 --user-data-dir=<完整路径> 的残留进程，逐个按 PID 杀树。
// 绝不按 chrome.exe 进程名批量 taskkill，也不按 profile 名模糊匹配（t37 实测误杀 9222/9253/9254）。
function killChrome() {
  try {
    if (process.platform === 'win32') {
      spawnSync('powershell', ['-NoProfile', '-Command',
      // t51 修正：Chrome 在命令行里给 profile 路径加引号（--user-data-dir="C:\...\ty-xxx"），且
      // chrome.pid 可能只是短命启动器（Chrome 会再起真正的浏览器主进程），所以 PID 树只是第一道；
      // 兜底用「含 --user-data-dir= 且含本脚本完整 profile 路径」双条件逐个按 PID 杀树
      // （绝不按进程名 / profile 名批量 taskkill）。
        `taskkill /F /T /PID ${chrome.pid} 2>$null | Out-Null; Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -like '*--user-data-dir=*' -and $_.CommandLine -like '*${profile}*' } | ForEach-Object { taskkill /F /T /PID $_.ProcessId 2>$null | Out-Null }`],
        { stdio: 'ignore' });
    }
  } catch { }
  try { chrome.kill(); } catch { }
}
// t51：显式退出 —— 调试 WebSocket / 子进程句柄会让 node 事件循环不退出，脚本永远不返回退出码。
process.exit(process.exitCode || 0);
