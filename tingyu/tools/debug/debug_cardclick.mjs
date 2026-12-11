import { spawn, spawnSync } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9242;
const profile=join(tmpdir(),"ty-c-"+Date.now());
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+profile,"--no-first-run","--disable-gpu","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
// t52：观测失败必须反映到退出码。原脚本无论观测是否完成都 process.exit(0)（空转绿灯）。
// 只记录「观测对象缺失 / 观测未完成」，不新增任何阈值断言，已打印的输出保持原样。
const fails=[];
for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${PORT}/json/version`);if(r.ok)break;}catch{}await sleep(200);}
const t=await(await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`,{method:"PUT"})).json();
const ws=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>ws.addEventListener("open",r));
let id=0; const pend=new Map();
ws.addEventListener("message",e=>{const m=JSON.parse(e.data); if(m.id&&pend.has(m.id)){const p=pend.get(m.id);pend.delete(m.id);m.error?p.reject(new Error(m.error.message)):p.resolve(m.result);}});
const send=(method,params={})=>new Promise((res,rej)=>{const mid=++id;pend.set(mid,{resolve:res,reject:rej});ws.send(JSON.stringify({id:mid,method,params}));});
const ev=async(e)=>{const r=await send("Runtime.evaluate",{expression:e,awaitPromise:true,returnByValue:true}); if(r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value;};
const clickAt=async(x,y)=>{await send("Input.dispatchMouseEvent",{type:"mouseMoved",x,y});await send("Input.dispatchMouseEvent",{type:"mousePressed",x,y,button:"left",buttons:1,clickCount:1});await send("Input.dispatchMouseEvent",{type:"mouseReleased",x,y,button:"left",buttons:1,clickCount:1});};
await send("Page.enable"); await send("Runtime.enable");
await send("Page.navigate",{url:BASE+"/"}); await sleep(1500);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
// 用坐标点导航（和真实用户一样）
// t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空。
const nb = await ev(`(()=>{const e=document.querySelector('.nav-item[data-route="#/albums"]'); const q=e.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) e.scrollIntoView({block:'center',inline:'nearest'}); const r=e.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
await clickAt(nb.x, nb.y); await sleep(1800);
const navHash = await ev('location.hash'); const cards = await ev(`document.querySelectorAll('#view .card').length`);
console.log('hash after nav:', navHash, 'cards:', cards);
if (!cards) fails.push('导航后 #view .card 为 0（没有卡片可点）');
const r = await ev(`(()=>{const e=document.querySelector('#view .card .t'); e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2,top:b.top,left:b.left};})()`);
console.log('t rect:', r);
const hit = await ev(`(()=>{const e=document.elementFromPoint(${r.x},${r.y}); return e? e.tagName+'.'+e.className : 'null';})()`);
console.log('elementFromPoint:', hit);
if (hit === 'null') fails.push('点击落点上没有元素（elementFromPoint 为 null）');
await clickAt(r.x, r.y);
await sleep(300);
console.log('hash immediately:', await ev('location.hash'));
await sleep(1500);
const endHash = await ev('location.hash'); const rows = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
console.log('hash after 1.8s:', endHash, 'rows:', rows);
if (!rows) fails.push('点击卡片 1.8s 后仍没有 tr[data-id] 行');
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
