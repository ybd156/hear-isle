import { spawn, spawnSync } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
import { must, finish, requireArg } from "./_assert.mjs";
const BASE=requireArg(process.argv[2],"node tools/acceptance/check_enrich_ui.mjs <base>"); const PASS=process.env.SY_PASS;
const fails=[];
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9275;
const profile=join(tmpdir(),"ty-enrich-"+Date.now());
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+profile,"--no-first-run","--disable-gpu","--autoplay-policy=no-user-gesture-required","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${PORT}/json/version`);if(r.ok)break;}catch{}await sleep(200);}
const t=await(await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`,{method:"PUT"})).json();
const ws=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>ws.addEventListener("open",r));
let id=0; const pend=new Map();
ws.addEventListener("message",e=>{const m=JSON.parse(e.data); if(m.id&&pend.has(m.id)){const p=pend.get(m.id);pend.delete(m.id);m.error?p.reject(new Error(m.error.message)):p.resolve(m.result);}});
const send=(method,params={})=>new Promise((res,rej)=>{const mid=++id;pend.set(mid,{resolve:res,reject:rej});ws.send(JSON.stringify({id:mid,method,params}));});
const ev=async(e)=>{const r=await send("Runtime.evaluate",{expression:e,awaitPromise:true,returnByValue:true}); if(r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value;};
await send("Page.enable"); await send("Runtime.enable");
await send("Page.navigate",{url:BASE+"/"}); await sleep(1800);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
await ev(`location.hash='#/online'`); await sleep(1500);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='稻香'; q.dispatchEvent(new Event('input',{bubbles:true}));})()`);
await ev(`document.querySelector('#onlineSearch').click()`);
for(let i=0;i<40;i++){await sleep(1000); if((await ev(`document.querySelectorAll('#onlineList tbody tr').length`))>0) break;}
const rows = await ev(`document.querySelectorAll('#onlineList tbody tr').length`);
console.log('rows=' + rows);
must(fails,'在线搜索返回结果', rows>0, 'rows='+rows);
// 点第一行试听
// t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空（点击不生效 → 后续断言失真 / 假绿）。
const r = await ev(`(()=>{const b=document.querySelector('#onlineList tbody tr [data-act=oprev]'); if(!b) return null; const q=b.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) b.scrollIntoView({block:'center',inline:'nearest'}); const x=b.getBoundingClientRect(); return {x:x.x+x.width/2,y:x.y+x.height/2};})()`);
if (!r) { must(fails,'第一行有试听按钮', false, '未找到 [data-act=oprev]'); } else {
  await send('Input.dispatchMouseEvent',{type:'mousePressed',x:r.x,y:r.y,button:'left',buttons:1,clickCount:1});
  await send('Input.dispatchMouseEvent',{type:'mouseReleased',x:r.x,y:r.y,button:'left',buttons:1,clickCount:1});
  await sleep(6000);
  const st = await ev(`(()=>{
    const lines=[...document.querySelectorAll('#lyLines p')].map(p=>p.textContent.trim()).filter(Boolean);
    const cover=document.querySelector('#pCover img')?.getAttribute('src')||'';
    return {title:document.querySelector('#pTitle')?.textContent||'', lyricLines:lines.length, firstLine:lines[0]||'', cover:cover.slice(-40), playing: !document.querySelector('#audio').paused};
  })()`);
  console.log('试听状态:', JSON.stringify(st));
  must(fails,'试听已开始播放', st.playing, JSON.stringify(st));
  must(fails,'播放器标题非空', !!st.title, 'title='+st.title);
  must(fails,'歌词或封面至少补齐一项', st.lyricLines>0 || !!st.cover, JSON.stringify(st));
}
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
