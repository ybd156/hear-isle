import { spawn, spawnSync } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9250;
const profile=join(tmpdir(),"ty-pl-"+Date.now());
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,`--user-data-dir=${profile}`,"--no-first-run","--disable-gpu","--mute-audio","--window-size=1340,900","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${PORT}/json/version`);if(r.ok)break;}catch{}await sleep(200);}
const t=await(await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`,{method:"PUT"})).json();
const ws=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>ws.addEventListener("open",r));
let id=0; const pend=new Map();
ws.addEventListener("message",e=>{const m=JSON.parse(e.data); if(m.id&&pend.has(m.id)){const p=pend.get(m.id);pend.delete(m.id);m.error?p.reject(new Error(m.error.message)):p.resolve(m.result);}});
const send=(method,params={})=>new Promise((res,rej)=>{const mid=++id;pend.set(mid,{resolve:res,reject:rej});ws.send(JSON.stringify({id:mid,method,params}));});
const ev=async(e)=>{const r=await send("Runtime.evaluate",{expression:e,awaitPromise:true,returnByValue:true}); if(r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value;};
await send("Page.enable"); await send("Runtime.enable");
await send("Page.navigate",{url:BASE+"/"}); await sleep(1500);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
await ev(`location.hash='#/online?tab=pl&q=%E9%95%BF%E5%9F%8E'`); await sleep(6000);
// 目标元素缺失必须显式 FAIL（t37）：#plBox 是规范 §12.6 冻结的幻影 id（git 全历史零命中），
// 原脚本在元素缺失时仍然 process.exit(0)（空转绿灯）。真实 DOM：搜索结果 #onlineList 里的
// .card[data-plid]（views-online.js:720-726）、详情曲目容器 #plTracks（views-online.js:807）、
// 歌单头 .pl-head 与 #plTracks 同级（不在容器内）。
const missing = [];
const st = await ev(`(()=>({rows:document.querySelectorAll('#onlineList tr').length, cards:document.querySelectorAll('#onlineList .card[data-plid]').length, hash:location.hash}))()`);
console.log('state:', JSON.stringify(st));
if (!st.cards) missing.push('#onlineList .card[data-plid]（在线歌单搜索结果）');
// 点第一张歌单卡
const clicked = await ev(`(()=>{const c=document.querySelector('#onlineList .card[data-plid]'); if(!c) return false; c.click(); return true;})()`);
console.log('clicked card:', clicked);
await sleep(5000);
const m = await ev(`(()=>{
  const tbl=document.querySelector('#plTracks table');
  const act=document.querySelector('#plTracks tbody tr .act');
  const btn=document.querySelector('#plTracks tbody tr .act button');
  const r=(el)=>{ if(!el) return null; const b=el.getBoundingClientRect(); return {x:Math.round(b.x),right:Math.round(b.right),w:Math.round(b.width)}; };
  return {
    iw: window.innerWidth, sw: document.documentElement.scrollWidth,
    box: !!document.querySelector('#plTracks'),
    table: r(tbl), actCell: r(act), firstBtn: r(btn),
    headBtns: [...document.querySelectorAll('.pl-head .btn')].map(b=>({t:b.textContent, ...r(b)})),
    rows: document.querySelectorAll('#plTracks tbody tr').length,
  };
})()`);
console.log(JSON.stringify(m,null,2));
if (!m.box) missing.push('#plTracks（在线歌单详情曲目容器）');
else {
  if (!m.table) missing.push('#plTracks table（曲目表）');
  if (!m.rows) missing.push('#plTracks tbody tr（曲目行）');
  if (!m.actCell) missing.push('#plTracks tbody tr .act（操作单元格）');
  if (!m.firstBtn) missing.push('#plTracks tbody tr .act button（行内按钮）');
}
if (!m.headBtns.length) missing.push('.pl-head .btn（歌单头按钮）');
killChrome();
if (missing.length) console.error('缺少目标元素 ' + missing.length + ' 个：\n' + missing.map((x, i) => `${i + 1}. ${x}`).join('\n'));
else console.log('目标元素齐全');
process.exit(missing.length ? 1 : 0);

// t37：收尾必须确定。实测 chrome.kill() 在 Windows 上杀不掉整棵进程树（每次运行残留 9 个 chrome
// 进程）。这里按本脚本自己的 profile 精确清掉自己拉起的 chrome 树（不触碰其他脚本或其他 agent
// 的浏览器）。函数声明会被提升，上面调用时 chrome、profile 均已初始化。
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
