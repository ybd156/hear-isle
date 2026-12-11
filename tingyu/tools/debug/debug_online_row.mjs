import { spawn, spawnSync } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9241;
const profile=join(tmpdir(),"ty-r-"+Date.now());
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+profile,"--no-first-run","--disable-gpu","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
// t52：观测失败必须反映到退出码（原脚本无论观测是否完成都 process.exit(0)，空转绿灯）。
// 只记录「观测对象缺失 / 观测未完成」，不新增阈值断言，已打印的输出保持原样。
const fails=[];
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
await ev(`location.hash='#/online'`); await sleep(1500);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='稻香 周杰伦';})()`);
await ev(`document.querySelector('#onlineSearch').click()`);
let gotRows=false;
for(let i=0;i<45;i++){await sleep(1000); if((await ev(`document.querySelectorAll('#onlineList tbody tr').length`))>0){gotRows=true;break;}}
if(!gotRows) fails.push('在线搜索 45s 内没有出现 #onlineList tbody tr');
const tbodyRows = await ev(`document.querySelectorAll('#onlineList tbody tr').length`);
console.log('tbody rows:', tbodyRows);
if(!tbodyRows) fails.push('在线结果行数为 0');
const rowHtml = await ev(`document.querySelector('#onlineList tbody tr')?.outerHTML || 'none'`);
console.log('row html:', rowHtml.slice(0,800));
if(!rowHtml || rowHtml === 'none') fails.push('首行 outerHTML 为 none（没有可观测的行结构）');
const dlBtns = await ev(`JSON.stringify([...document.querySelectorAll('#onlineList tbody tr:first-child button')].map(b=>({act:b.dataset.act, title:b.title, txt:b.textContent})))`);
console.log('dl btns:', dlBtns);
if(!dlBtns || dlBtns === '[]') fails.push('首行没有任何按钮（无可观测的下载控件）');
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
