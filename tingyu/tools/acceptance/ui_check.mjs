// UI 验收：只看可播开关、390 宽布局、队列抽屉、歌单详情（有源时）
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9251;
const shots = join(process.cwd(), 'shots', 'ui'); mkdirSync(shots, { recursive: true });
const profile = join(tmpdir(), 'ty-ui-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`,
  `--user-data-dir=${profile}`, '--no-first-run', '--disable-gpu',
  '--autoplay-policy=no-user-gesture-required', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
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
const click = async (sel) => { const r = await ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)}); if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2};})()`); if (!r) throw new Error('NOEL ' + sel); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.x, y: r.y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); };
const out = [];
const ok = (n, d = '') => { out.push([true, n, d]); console.log('  ✓ ' + n + (d ? ' — ' + d : '')); };
const no = (n, d = '') => { out.push([false, n, d]); console.log('  ✗ ' + n + (d ? ' — ' + d : '')); };

await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 3, mobile: true });
await send('Page.navigate', { url: BASE + '/' }); await sleep(2000);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(3000);

// 1) 在线页 chips 布局（390 宽）
await ev(`location.hash='#/online'`); await sleep(2500);
const chip = await ev(`(()=>{const e=document.querySelector('#onlyPlayable'); if(!e) return null; const b=e.getBoundingClientRect(); return {x:Math.round(b.x),right:Math.round(b.right),y:Math.round(b.y),w:Math.round(b.width),txt:e.textContent.trim(),sw:document.documentElement.scrollWidth,cw:document.documentElement.clientWidth};})()`);
if (!chip) no('390 宽下「只看可播」chip 存在');
else {
  chip.txt.includes('只看可播') ? ok('「只看可播」chip 存在', `right=${chip.right}/${chip.cw}`) : no('「只看可播」chip 文案', chip.txt);
  chip.right <= chip.cw + 1 ? ok('chip 未溢出视口') : no('chip 溢出', `right=${chip.right} > ${chip.cw}`);
  chip.sw <= chip.cw + 1 ? ok('在线页无横向滚动', `${chip.sw}/${chip.cw}`) : no('在线页横向溢出', `${chip.sw}/${chip.cw}`);
}
await shot('u01-online-390');

// 2) 开关持久化
const before = await ev(`localStorage.getItem('ty_only_playable')`);
await click('#onlyPlayable'); await sleep(500);
const after = await ev(`localStorage.getItem('ty_only_playable')`);
(after && after !== before) ? ok('开关写入 localStorage', `ty_only_playable=${after}`) : no('开关写入 localStorage', `${before} -> ${after}`);
await send('Page.reload', {}); await sleep(2500);
await ev(`location.hash='#/online'`); await sleep(2000);
const persisted = await ev(`(()=>{const e=document.querySelector('#onlyPlayable'); return {on: e && e.classList.contains('on'), ls: localStorage.getItem('ty_only_playable')};})()`);
persisted.ls === after ? ok('刷新后仍保留', `on=${persisted.on}`) : no('刷新后丢失', JSON.stringify(persisted));

// 3) 队列抽屉（本地曲目，不依赖在线源）
await ev(`location.hash='#/tracks'`); await sleep(2000);
const hasRows = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
if (hasRows > 0) {
  await click('#view tr[data-id] [data-act=play]'); await sleep(2500);
  await click('#queueBtn'); await sleep(800);
  const q = await ev(`(()=>{const d=document.querySelector('#queueDrawer'); const f=d.querySelector('.drawer-foot'); const sum=d.querySelector('.q-sum'); const act=d.querySelector('.q-item.active, .q-item[aria-current="true"]'); return {open:d.classList.contains('open'), foot: f? f.textContent.trim():'', sum: sum? sum.textContent.trim():'', active: act? act.textContent.trim().slice(0,40):''};})()`);
  q.open ? ok('队列抽屉可打开') : no('队列抽屉可打开');
  /空格/.test(q.foot) ? ok('抽屉有快捷键提示', q.foot.slice(0, 40)) : no('抽屉缺快捷键提示', q.foot);
  q.sum ? ok('抽屉显示合计', q.sum.slice(0, 40)) : no('抽屉缺合计');
  q.active ? ok('当前曲目高亮', q.active) : no('当前曲目未高亮');
  await shot('u02-queue');
} else no('本地曲目为空，跳过队列检查');

// 4) 歌单详情（需要在线源；失败只记录不判死）
await ev(`location.hash='#/online?tab=pl&q=%E9%95%BF%E5%9F%8E'`); await sleep(7000);
// 目标元素缺失必须显式 FAIL（t37）：#plBox 是规范 §12.6 冻结的幻影 id（git 全历史零命中）。
// 真实 DOM：在线歌单搜索结果是 #onlineList 里的 .card[data-plid]（views-online.js:720-726），
// 详情页曲目容器是 #plTracks（views-online.js:807），歌单头 .pl-head 与它同级。
const cards = await ev(`document.querySelectorAll('#onlineList .card[data-plid]').length`);
if (cards > 0) {
  await ev(`document.querySelector('#onlineList .card[data-plid]').click()`); await sleep(6000);
  const hasPlBox = await ev(`!!document.querySelector('#plTracks')`);
  if (hasPlBox) ok('在线歌单详情渲染出曲目容器 #plTracks'); else no('缺少目标元素 #plTracks（在线歌单详情曲目容器）');
  const pl = await ev(`(()=>{const h=document.querySelector('.page-head .sub'); const rows=document.querySelectorAll('#plTracks tbody tr').length; const btn=document.querySelector('#plTracks tbody tr .act button'); return {head:h?h.textContent.trim():'', rows, btn: btn? btn.textContent.trim():'', more: !!document.querySelector('#plTracks .more-row')};})()`);
  /总时长/.test(pl.head) ? ok('歌单头显示总时长', pl.head) : no('歌单头缺总时长', pl.head);
  pl.btn === '试听' ? ok('歌单行内是文字「试听」', pl.btn) : no('歌单行内按钮', pl.btn);
  pl.rows > 0 ? ok('歌单曲目已渲染', pl.rows + ' 行' + (pl.more ? '（有显示更多）' : '')) : no('歌单曲目为空');
  await shot('u03-playlist');
} else no('缺少目标元素 #onlineList .card[data-plid]（在线歌单搜索结果，源站无结果或容器未渲染）');

  console.log('\n通过 ' + out.filter(o => o[0]).length + '/' + out.length);
  writeFileSync(join(shots, 'report.json'), JSON.stringify(out, null, 2));
  const bad = out.filter(o => !o[0]);
  killChrome();
  if (bad.length) { console.error('未通过: ' + bad.map(b => b[1]).join(' | ')); process.exitCode = 1; }

// t37：收尾必须确定。实测 chrome.kill() 在 Windows 上杀不掉整棵进程树（每次运行残留 9 个 chrome
// 进程），子进程句柄与调试 WebSocket 让 node 事件循环不退出 → 脚本永远不返回退出码，「缺元素 →
// exit 1」落不到 CI 上。这里按本脚本自己的 profile 精确清掉自己拉起的 chrome 树（不触碰其他脚本
// 或其他 agent 的浏览器），再显式退出。函数声明会被提升，尾部调用时 chrome、profile 均已初始化。
function killChrome() {
  try {
    if (process.platform === 'win32') {
      // t51：先按 spawn 出来的 PID 杀整棵进程树（renderer/gpu/utility 都是它的子孙），再按本脚本
      // 独有的 --user-data-dir=<完整路径> 精确匹配兜底，逐个按 PID 杀树。禁止按 chrome.exe 进程名
      // 或 profile 名批量 taskkill —— 那会误杀其它脚本 / 其它 agent 的监听进程（t37 实测误杀
      // 9222/9253/9254）。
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
await new Promise(r => setTimeout(r, 100));
process.exit(process.exitCode || 0);
