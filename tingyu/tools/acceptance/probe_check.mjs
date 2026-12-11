// 可播性标记（探活）的界面验收：真实搜索 → 后台探活 → 标记不可播
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9234;
const shots = join(process.cwd(), 'shots', 'probe');
mkdirSync(shots, { recursive: true });
const profile = join(tmpdir(), 'ty-probe-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`,
  '--user-data-dir=' + profile, '--no-first-run', '--disable-gpu',
  '--autoplay-policy=no-user-gesture-required', '--mute-audio', '--window-size=1440,900', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) break; } catch { } await sleep(200); }
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise(r => ws.addEventListener('open', r));
let id = 0; const pend = new Map();
ws.addEventListener('message', e => { const m = JSON.parse(e.data); if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } });
const send = (method, params = {}) => new Promise((res, rej) => { const mid = ++id; pend.set(mid, { resolve: res, reject: rej }); ws.send(JSON.stringify({ id: mid, method, params })); });
await send('Page.enable'); await send('Runtime.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
const shot = async (n) => { const r = await send('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, n + '.png'), Buffer.from(r.data, 'base64')); };
const out = [];
const ok = (n, d = '') => { out.push([true, n, d]); console.log('  ✓ ' + n + (d ? ' — ' + d : '')); };
const no = (n, d = '') => { out.push([false, n, d]); console.log('  ✗ ' + n + (d ? ' — ' + d : '')); };

await send('Page.navigate', { url: BASE + '/' }); await sleep(1800);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
await ev(`location.hash='#/online'`); await sleep(2000);
for (let i = 0; i < 20; i++) { await sleep(300); if (await ev(`!!document.querySelector('#onlineSearch')`)) break; }
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.focus(); q.value='稻香'; q.dispatchEvent(new Event('input',{bubbles:true}));})()`);
await sleep(300);
await ev(`document.querySelector('#onlineSearch').click()`);

let rows = 0;
for (let i = 0; i < 45; i++) { await sleep(1000); rows = await ev(`document.querySelectorAll('#onlineList tbody tr').length`); if (rows > 0) break; }
if (rows > 0) ok('搜到结果', rows + ' 行');
else no('搜到结果', await ev(`document.querySelector('#onlineStatus')?.textContent || ''`));

// 等后台探活把 probeMap 填满（最多 20 秒）
let filled = 0;
for (let i = 0; i < 25; i++) {
  await sleep(1000);
  filled = await ev(`Object.values(window.__tyProbe.state()).filter(v=>v && v.playable !== null && !v.pending).length`);
  if (filled >= Math.min(rows, 5)) break;
}
filled > 0 ? ok('后台探活已返回结果', `${filled} 条`) : no('后台探活已返回结果');

const keys = await ev(`[...document.querySelectorAll('#onlineList tbody tr')].map(tr=>tr.dataset.key)`);
keys.filter(k => !k).length === 0 ? ok('每行都带可播性 key', keys.length + ' 行') : no('每行都带可播性 key', '缺 key 的行数=' + keys.filter(k => !k).length);

const stat = await ev(`(()=>{const m=Object.values(window.__tyProbe.state()); return {total:m.length, bad:m.filter(v=>v&&v.playable===false).length, good:m.filter(v=>v&&v.playable===true).length};})()`);
ok('探活统计', `good=${stat.good} bad=${stat.bad}`);

// 注入一条"不可播"，验证标记与禁用逻辑（真实坏源不好造，用同一条渲染路径验证）
const marked = await ev(`(()=>{
  const tr = document.querySelector('#onlineList tbody tr');
  const key = tr.dataset.key;
  window.__tyProbe.state()[key] = {playable:false, reason:'只有试听片段（185000 字节）'};
  window.__tyProbe.apply();
  const after = document.querySelector('#onlineList tbody tr');
  return {
    cls: after.className,
    badge: after.querySelector('[data-probe]')?.textContent || '',
    title: after.querySelector('[data-probe]')?.title || '',
    disabled: [...after.querySelectorAll('button')].every(b=>b.disabled),
  };
})()`);
(marked.cls.includes('unplayable') ? ok : no)('不可播行加 unplayable 类', marked.cls);
(marked.badge === '不可播' ? ok : no)('不可播行显示角标', marked.badge);
(marked.disabled ? ok : no)('不可播行按钮禁用');
(marked.title.includes('试听片段') ? ok : no)('角标带原因', marked.title);
await shot('p01-probe-marked');

  console.log('\n通过 ' + out.filter(o => o[0]).length + '/' + out.length);
  writeFileSync(join(shots, 'report.json'), JSON.stringify(out, null, 2));
  const bad = out.filter(o => !o[0]);
  killChrome();
  if (bad.length) { console.error('未通过: ' + bad.map(b => b[1]).join(' | ')); process.exitCode = 1; }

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
