import { spawn, spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9230;
const profile = join(tmpdir(), 'ty-p3-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
// t52：观测失败必须反映到退出码（原脚本无论观测是否完成都 process.exit(0)，空转绿灯）。
// 只记录「观测对象缺失 / 观测未完成」，不新增阈值断言，已打印的输出保持原样。
const fails = [];
const isBad = (v) => typeof v === 'string' && (v.startsWith('EXC') || v.startsWith('NOEL'));
async function waitVer() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }
function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map(); const events = [];
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } else if (m.method) events.push(m); });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send, events };
}
await waitVer();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const cdp = connect(t.webSocketDebuggerUrl); await cdp.ready;
const { send } = cdp;
await send('Page.enable'); await send('Runtime.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) return 'EXC ' + r.exceptionDetails.text; return r.result.value; };
const clickAt = async (x, y) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 1, clickCount: 1 }); };
const click = async (sel, idx = 0) => { const r = await ev(`(()=>{const e=document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2, w:b.width, h:b.height};})()`); if (!r) return 'NOEL'; await clickAt(r.x, r.y); return r; };

await send('Page.navigate', { url: BASE + '/' }); await sleep(1800);
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
const loginClick = await click('#loginForm button[type=submit]'); await sleep(3000);
if (isBad(loginClick)) fails.push('登录提交按钮不可点：' + loginClick);

// A. 卡片点击
await ev(`location.hash='#/albums'`); await sleep(1500);
const cardHtml = await ev(`document.querySelector('#view .card').outerHTML`);
console.log('card html:', cardHtml.slice(0, 300));
if (isBad(cardHtml)) fails.push('专辑卡片不可观测：' + String(cardHtml).slice(0, 80));
const r = await click('#view .card .t');
if (isBad(r)) fails.push('卡片标题不可点：' + r);
console.log('clicked at', JSON.stringify(r), 'hash=', await ev('location.hash'));
const efp = await ev(`(()=>{const b=document.querySelector('#view .card .t').getBoundingClientRect(); const el=document.elementFromPoint(b.x+b.width/2,b.y+b.height/2); return el.tagName+'.'+el.className;})()`);
console.log('elementFromPoint:', efp);
if (isBad(efp)) fails.push('点击落点不可观测：' + String(efp).slice(0, 80));
await sleep(1200);
const h12 = await ev('location.hash'); const rows12 = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
console.log('hash after 1.2s=', h12, 'rows=', rows12);
if (!rows12) fails.push('点击卡片 1.2s 后仍没有 tr[data-id] 行');

// B. 在线行结构
await ev(`location.hash='#/online'`); await sleep(1800);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='稻香 周杰伦'; q.dispatchEvent(new Event('input',{bubbles:true}));})()`);
const searchClick = await click('#onlineSearch');
if (isBad(searchClick)) fails.push('在线搜索按钮不可点：' + searchClick);
let gotRows = false;
for (let i = 0; i < 45; i++) { await sleep(1000); if ((await ev(`document.querySelectorAll('#onlineList tr').length`)) > 0) { gotRows = true; break; } }
if (!gotRows) fails.push('在线搜索 45s 内没有出现 #onlineList tr');
const onlineRows = await ev(`document.querySelectorAll('#onlineList tr').length`);
console.log('rows:', onlineRows);
if (!onlineRows) fails.push('在线结果行数为 0');
const onlineRowHtml = await ev(`document.querySelector('#onlineList tr')?.outerHTML || 'none'`);
console.log('row html:', onlineRowHtml.slice(0, 900));
if (!onlineRowHtml || onlineRowHtml === 'none' || isBad(onlineRowHtml)) fails.push('在线首行结构不可观测');

// C. 设置页控件
await ev(`location.hash='#/settings'`); await sleep(1500);
const settingsControls = await ev(`JSON.stringify([...document.querySelectorAll('#view select, #view input, #view button')].map(e=>({t:e.tagName,id:e.id,cls:e.className,val:e.value})))`);
console.log('settings controls:', settingsControls);
if (!settingsControls || settingsControls === '[]' || isBad(settingsControls)) fails.push('设置页没有任何控件可观测');

killChrome();
if (fails.length) { console.error('观测未完成 ' + fails.length + ' 项：'); fails.forEach(f => console.error(' - ' + f)); }
process.exit(fails.length ? 1 : 0);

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
