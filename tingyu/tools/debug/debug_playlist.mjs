import { spawn } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9250;
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+join(tmpdir(),"ty-pl-"+Date.now()),"--no-first-run","--disable-gpu","--mute-audio","--window-size=1340,900","about:blank"],{stdio:"ignore"});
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
const st = await ev(`(()=>({rows:document.querySelectorAll('#plBox tr').length, cards:document.querySelectorAll('#plBox .card').length, hash:location.hash}))()`);
console.log('state:', JSON.stringify(st));
// 点第一张歌单卡
const clicked = await ev(`(()=>{const c=document.querySelector('#plBox .card'); if(!c) return false; c.click(); return true;})()`);
console.log('clicked card:', clicked);
await sleep(5000);
const m = await ev(`(()=>{
  const tbl=document.querySelector('#plBox table');
  const act=document.querySelector('#plBox tbody tr .act');
  const btn=document.querySelector('#plBox tbody tr .act button');
  const r=(el)=>{ if(!el) return null; const b=el.getBoundingClientRect(); return {x:Math.round(b.x),right:Math.round(b.right),w:Math.round(b.width)}; };
  return {
    iw: window.innerWidth, sw: document.documentElement.scrollWidth,
    table: r(tbl), actCell: r(act), firstBtn: r(btn),
    headBtns: [...document.querySelectorAll('#plBox .pl-head .btn')].map(b=>({t:b.textContent, ...r(b)})),
    rows: document.querySelectorAll('#plBox tbody tr').length,
  };
})()`);
console.log(JSON.stringify(m,null,2));
chrome.kill(); process.exit(0);
