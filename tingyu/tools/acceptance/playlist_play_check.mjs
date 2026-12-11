// 逐首点在线歌单的 ▶，确认每首都能出声（含 VIP 走其他源兜底）
import { spawn, spawnSync } from 'node:child_process';
import { rmSync, mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = 'http://127.0.0.1:52100';
const PORT = 9234;
const profile = join(tmpdir(), 'tingyu-plplay-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });
const chrome = spawn('C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,900',
  '--autoplay-policy=no-user-gesture-required', 'about:blank',
], { stdio: 'ignore' });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const issues = [];

for (let i = 0; i < 60; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) break; } catch { } await sleep(200); }
const tab = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const ws = new WebSocket(tab.webSocketDebuggerUrl);
let id = 0; const pend = new Map(); const evs = [];
ws.addEventListener('message', e => {
  const m = JSON.parse(e.data);
  if (m.id && pend.has(m.id)) { const { res, rej } = pend.get(m.id); pend.delete(m.id); m.error ? rej(new Error(m.error.message)) : res(m.result); }
  else if (m.method) evs.push(m);
});
await new Promise(r => ws.addEventListener('open', r));
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pend.set(i, { res, rej }); ws.send(JSON.stringify({ id: i, method, params })); });
for (const m of ['Page.enable', 'Runtime.enable', 'Network.enable']) await send(m);
const ev = async x => (await send('Runtime.evaluate', { expression: x, awaitPromise: true, returnByValue: true })).result.value;

await send('Page.navigate', { url: BASE + '/' });
await sleep(1200);
await ev(`(async()=>{const r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:'admin',pw:'admin'})});const j=await r.json();localStorage.setItem('ty_token',j.data.token);})()`);
await send('Page.reload'); await sleep(2200);

await ev(`location.hash='#/online?tab=pl'`); await sleep(1200);
await ev(`(()=>{const i=document.querySelector('#onlineQ');i.value='周杰伦';document.querySelector('#onlineSearch').click();})()`);
await sleep(9000);
await ev(`document.querySelector('[data-plid]').click()`);
await sleep(7000);

// 目标元素缺失必须显式 FAIL（t37）：#plBox 是规范 §12.6 冻结的幻影 id，在线歌单详情的真实
// 曲目容器是 #plTracks（views-online.js:807）。原实现在 n=0 时 for 循环一次都不执行、issues
// 保持为空 → 脚本静默 exit 0（空转绿灯），这里改为显式记问题并指明缺哪个元素。
const hasPlBox = await ev(`!!document.querySelector('#plTracks')`);
const n = await ev(`document.querySelectorAll('#plTracks [data-act="oprev"]').length`);
console.log('playlist tracks:', n);
if (!hasPlBox) issues.push('缺少目标元素 #plTracks（在线歌单详情曲目容器）');
if (n === 0) issues.push('缺少目标元素 #plTracks [data-act="oprev"]（歌单曲目试听按钮 0 个）');

for (let i = 0; i < Math.min(n, 4); i++) {
  const name = await ev(`document.querySelectorAll('#plTracks [data-act="oprev"]')[${i}].dataset.name`);
  await ev(`document.querySelectorAll('#plTracks [data-act="oprev"]')[${i}].click()`);
  let st = null;
  for (let k = 0; k < 40; k++) {
    await sleep(1000);
    st = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,title:document.querySelector('#pTitle').textContent,err:a.error?a.error.code:null,status:document.querySelector('#onlineStatus').textContent};})()`);
    if (!st.paused && st.t > 0.3) break;
    if (st.status && st.status.startsWith('试听失败')) break;
  }
  const ok = st && !st.paused && st.t > 0.3;
  console.log((ok ? '  ✓ ' : '  ✗ ') + `${name} → ${st ? st.title : '?'} (${st ? st.t.toFixed(1) : 0}s)` + (ok ? '' : ` status=${st && st.status}`));
  if (!ok) issues.push(name + ' 播不了：' + (st && st.status));
  await ev(`document.querySelector('#audio').pause()`);
  await sleep(300);
}
writeFileSync(join(shots, 'pl-play.txt'), 'ok');
killChrome();
await sleep(200);
try { rmSync(profile, { recursive: true, force: true }); } catch { }
console.log('\n==== 问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;

// t37：收尾必须确定。实测 chrome.kill() 在 Windows 上杀不掉整棵进程树（每次运行残留 9 个 chrome
// 进程），子进程句柄与调试 WebSocket 让 node 事件循环不退出 → 脚本永远不返回退出码，「缺元素 →
// exit 1」落不到 CI 上。这里按本脚本自己的 profile 精确清掉自己拉起的 chrome 树（不触碰其他脚本
// 或其他 agent 的浏览器），再显式退出。函数声明会被提升，尾部/finally 里调用时 chrome、profile
// 均已初始化。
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
process.exit(process.exitCode);
