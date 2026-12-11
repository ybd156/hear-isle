import { spawn, spawnSync } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
import { writeFileSync, mkdirSync } from "node:fs";
import { must, finish, requireArg } from "./_assert.mjs";
const BASE=requireArg(process.argv[2],"node tools/acceptance/check_sources_ui.mjs <base>"); const PASS=process.env.SY_PASS;
const fails=[];
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9260;
const profile=join(tmpdir(),"ty-src-"+Date.now());
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+profile,"--no-first-run","--disable-gpu","--mute-audio","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${PORT}/json/version`);if(r.ok)break;}catch{}await sleep(200);}
const t=await(await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`,{method:"PUT"})).json();
const ws=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>ws.addEventListener("open",r));
let id=0; const pend=new Map();
ws.addEventListener("message",e=>{const m=JSON.parse(e.data); if(m.id&&pend.has(m.id)){const p=pend.get(m.id);pend.delete(m.id);m.error?p.reject(new Error(m.error.message)):p.resolve(m.result);}});
const send=(method,params={})=>new Promise((res,rej)=>{const mid=++id;pend.set(mid,{resolve:res,reject:rej});ws.send(JSON.stringify({id:mid,method,params}));});
const ev=async(e)=>{const r=await send("Runtime.evaluate",{expression:e,awaitPromise:true,returnByValue:true}); if(r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value;};
await send("Page.enable"); await send("Runtime.enable");
await send("Emulation.setDeviceMetricsOverride",{width:390,height:844,deviceScaleFactor:3,mobile:true});
await send("Page.navigate",{url:BASE+"/"}); await sleep(1800);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
await ev(`location.hash='#/online'`); await sleep(2000);
const a = await ev(`(()=>{const chips=[...document.querySelectorAll('#view .chip[data-src]')].map(c=>c.textContent.trim());
 return {n:chips.length, chips, sw:document.documentElement.scrollWidth, cw:document.documentElement.clientWidth, more: !!document.querySelector('#moreSrc')};})()`);
console.log('折叠态:', JSON.stringify(a));
must(fails,'折叠态显示源标签', a.n>0, 'n='+a.n);
must(fails,'折叠态无横向溢出', a.sw<=a.cw+1, `scrollWidth=${a.sw} clientWidth=${a.cw}`);
must(fails,'折叠态有「更多」入口', a.more);
await ev(`document.querySelector('#moreSrc').click()`); await sleep(1200);
const b = await ev(`(()=>{const chips=[...document.querySelectorAll('#view .chip[data-src]')].map(c=>c.textContent.trim());
 const cred=[...document.querySelectorAll('#view .chip .cred')].length;
 return {n:chips.length, cred, sw:document.documentElement.scrollWidth, cw:document.documentElement.clientWidth, moreTxt: document.querySelector('#moreSrc')?.textContent.trim()};})()`);
console.log('展开态:', JSON.stringify(b));
must(fails,'展开态标签数不少于折叠态', b.n>=a.n, `${a.n} -> ${b.n}`);
must(fails,'展开态无横向溢出', b.sw<=b.cw+1, `scrollWidth=${b.sw} clientWidth=${b.cw}`);
const shot = await send('Page.captureScreenshot',{format:'png'});
mkdirSync('shots/ui',{recursive:true});
writeFileSync('shots/ui/u04-sources-390.png', Buffer.from(shot.data,'base64'));
killChrome(); finish(fails);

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
