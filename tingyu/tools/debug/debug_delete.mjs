import { spawn } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
const BASE=process.argv[2]; const PASS=process.env.SY_PASS;
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9243;
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+join(tmpdir(),"ty-d-"+Date.now()),"--no-first-run","--disable-gpu","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
const sleep=(ms)=>new Promise(r=>setTimeout(r,ms));
for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${PORT}/json/version`);if(r.ok)break;}catch{}await sleep(200);}
const t=await(await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`,{method:"PUT"})).json();
const ws=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>ws.addEventListener("open",r));
let id=0; const pend=new Map();
ws.addEventListener("message",async e=>{const m=JSON.parse(e.data);
 if(m.method==="Page.javascriptDialogOpening"){ console.log("dialog:", m.params.message); try{await send("Page.handleJavaScriptDialog",{accept:true}); console.log("  accepted");}catch(err){console.log("  accept fail", err.message);} }
 if(m.id&&pend.has(m.id)){const p=pend.get(m.id);pend.delete(m.id);m.error?p.reject(new Error(m.error.message)):p.resolve(m.result);}});
const send=(method,params={})=>new Promise((res,rej)=>{const mid=++id;pend.set(mid,{resolve:res,reject:rej});ws.send(JSON.stringify({id:mid,method,params}));});
const ev=async(e)=>{const r=await send("Runtime.evaluate",{expression:e,awaitPromise:true,returnByValue:true}); if(r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value;};
const clickAt=async(x,y)=>{await send("Input.dispatchMouseEvent",{type:"mouseMoved",x,y});await send("Input.dispatchMouseEvent",{type:"mousePressed",x,y,button:"left",buttons:1,clickCount:1});await send("Input.dispatchMouseEvent",{type:"mouseReleased",x,y,button:"left",buttons:1,clickCount:1});};
await send("Page.enable"); await send("Runtime.enable");
await send("Page.navigate",{url:BASE+"/"}); await sleep(1500);
await ev(`(()=>{const e=document.querySelector('#pw'); e.value=${JSON.stringify(PASS)}; document.querySelector('#loginForm').requestSubmit();})()`);
await sleep(2500);
await ev(`location.hash='#/tracks'`); await sleep(1800);
console.log('rows before:', await ev(`document.querySelectorAll('#view tr[data-id]').length`));
const r = await ev(`(()=>{const b=document.querySelector('#view tr[data-id] [data-act=deltrack]'); b.scrollIntoView({block:'center'}); const x=b.getBoundingClientRect(); return {x:x.x+x.width/2,y:x.y+x.height/2};})()`);
await clickAt(r.x, r.y);
await sleep(3000);
console.log('toast:', await ev(`document.querySelector('#toast').textContent`));
console.log('rows after:', await ev(`document.querySelectorAll('#view tr[data-id]').length`));
console.log('first title:', await ev(`document.querySelector('#view tr[data-id] .link[data-act=play]')?.textContent`));
chrome.kill(); process.exit(0);
