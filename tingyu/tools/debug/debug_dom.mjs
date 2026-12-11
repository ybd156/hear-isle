import { spawn, spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9227;
const profile = join(tmpdir(), 'ty-dbg-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--autoplay-policy=no-user-gesture-required',
  '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
// t52：观测失败必须反映到退出码（原脚本无论观测是否完成都 process.exit(0)，空转绿灯）。
// 只记录「观测对象缺失 / 观测未完成」，不新增阈值断言，已打印的输出保持原样。
const fails = [];
const isBad = (v) => typeof v === 'string' && (v.startsWith('EXC') || v.startsWith('NOEL'));

async function ver() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }

function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map(); const events = [];
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } else if (m.method) events.push(m); });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send, events };
}

await ver();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const cdp = connect(t.webSocketDebuggerUrl); await cdp.ready;
const { send } = cdp;
await send('Page.enable'); await send('Runtime.enable'); await send('Network.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) return 'EXC: ' + r.exceptionDetails.text; return r.result.value; };
const click = async (sel, idx = 0) => { const r = await ev(`(()=>{const e=document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2};})()`); if (!r) return 'NOEL ' + sel; await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.x, y: r.y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); return 'clicked'; };

await send('Page.navigate', { url: BASE + '/' }); await sleep(1500);
// 登录
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
const loginClick = await click('#loginForm button[type=submit]');
if (isBad(loginClick)) fails.push('登录提交按钮不可点：' + loginClick);
await sleep(3000);
console.log('hash after login:', await ev('location.hash'));

// 1) 点卡片
const cards = await ev(`document.querySelectorAll('#view .card').length`);
console.log('cards:', cards);
if (!cards) fails.push('登录后 #view .card 为 0（没有卡片可点）');
console.log('card0 href:', await ev(`document.querySelector('#view .card')?.dataset.href`));
const cardClick = await click('#view .card');
console.log('click result:', cardClick);
if (isBad(cardClick)) fails.push('卡片不可点：' + cardClick);
await sleep(1500);
console.log('hash after card click:', await ev('location.hash'));
const rows1 = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
console.log('rows:', rows1);
if (!rows1) fails.push('点击卡片后仍没有 tr[data-id] 行');
console.log('view head:', (await ev(`document.querySelector('#view').textContent.slice(0,180)`)));

// 2) 直接访问专辑路由
const aid = await ev(`(document.querySelector('#view .card')||{}).dataset ? document.querySelector('#view .card').dataset.href : ''`);
console.log('navigate direct', aid);
await ev(`location.hash='${'#'}/albums'`); await sleep(1200);
const href = await ev(`document.querySelector('#view .card')?.dataset.href || ''`);
if (href) { await ev(`location.hash=${JSON.stringify(href)}`); await sleep(1500); }
const directRows = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
console.log('direct rows:', directRows);
if (!directRows) fails.push('直接访问专辑路由后仍没有 tr[data-id] 行');
console.log('direct html:', (await ev(`document.querySelector('#view').innerHTML.slice(0,400)`)));

// 3) 封面：列出所有 coverKey 与其图片加载情况
await ev(`location.hash='#/albums'`); await sleep(1500);
const covers = await ev(`JSON.stringify([...document.querySelectorAll('#view .card img')].map(i=>({src:i.getAttribute('src'), w:i.naturalWidth, c:i.complete})).slice(0,14))`);
console.log('covers:', covers);
if (isBad(covers)) fails.push('封面列表不可观测：' + String(covers).slice(0, 80));
const ph = await ev(`document.querySelectorAll('#view .card .ph').length`);
console.log('placeholder count:', ph);
if (isBad(ph)) fails.push('占位图计数不可观测：' + String(ph).slice(0, 80));

// 4) 加入歌单弹窗结构
await ev(`location.hash='#/tracks'`); await sleep(1500);
const addplClick = await click('#view tr[data-id] [data-act=addpl]'); await sleep(800);
if (isBad(addplClick)) fails.push('加入歌单按钮不可点：' + addplClick);
const dlgHtml = await ev(`document.querySelector('#dlgBody').innerHTML.slice(0,500)`);
console.log('dlg html:', dlgHtml);
if (isBad(dlgHtml)) fails.push('歌单弹窗内容不可观测：' + String(dlgHtml).slice(0, 80));

// 5) 在线结果行结构
await ev(`location.hash='#/online'`); await sleep(1500);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='晴天 周杰伦';})()`);
const searchClick = await click('#onlineSearch');
if (isBad(searchClick)) fails.push('在线搜索按钮不可点：' + searchClick);
let gotRows = false;
for (let i = 0; i < 40; i++) { await sleep(1000); if ((await ev(`document.querySelectorAll('#onlineList tr').length`)) > 0) { gotRows = true; break; } }
if (!gotRows) fails.push('在线搜索 40s 内没有出现 #onlineList tr');
const onlineRows = await ev(`document.querySelectorAll('#onlineList tr').length`);
console.log('online rows:', onlineRows);
if (!onlineRows) fails.push('在线结果行数为 0');
const onlineRowHtml = await ev(`document.querySelector('#onlineList tr')?.outerHTML.slice(0,700)`);
console.log('online row html:', onlineRowHtml);
if (!onlineRowHtml) fails.push('在线首行结构不可观测（outerHTML 为空）');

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
