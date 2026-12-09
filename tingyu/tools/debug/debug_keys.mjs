import { spawn } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9245;
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+join(tmpdir(),"ty-k-"+Date.now()),"--no-first-run","--disable-gpu","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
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
await ev(`location.hash='#/online'`); await sleep(2000);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='稻香'; q.dispatchEvent(new Event('input',{bubbles:true}));})()`);
await ev(`document.querySelector('#onlineSearch').click()`);
for(let i=0;i<40;i++){await sleep(1000); if((await ev(`document.querySelectorAll('#onlineList tbody tr').length`))>0) break;}
await sleep(3000);
console.log(await ev(`(()=>{const rows=[...document.querySelectorAll('#onlineList tbody tr')]; return {rows:rows.length, noKey:rows.filter(r=>!r.dataset.key).length, sample:rows.slice(0,3).map(r=>r.dataset.key)};})()`));
console.log('probe keys:', await ev(`Object.keys(window.__tyProbe.state()).length`));
chrome.kill(); process.exit(0);
