import { spawn } from "node:child_process";
import { join } from "node:path"; import { tmpdir } from "node:os";
import { must, finish, requireArg } from "./_assert.mjs";
const BASE=requireArg(process.argv[2],"node tools/acceptance/check_enrich_ui.mjs <base>"); const PASS=process.env.SY_PASS;
const fails=[];
const CHROME="C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"; const PORT=9275;
const chrome=spawn(CHROME,["--headless=new",`--remote-debugging-port=${PORT}`,"--user-data-dir="+join(tmpdir(),"ty-enrich-"+Date.now()),"--no-first-run","--disable-gpu","--autoplay-policy=no-user-gesture-required","--mute-audio","--window-size=1440,900","about:blank"],{stdio:"ignore"});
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
const r = await ev(`(()=>{const b=document.querySelector('#onlineList tbody tr [data-act=oprev]'); if(!b) return null; const x=b.getBoundingClientRect(); return {x:x.x+x.width/2,y:x.y+x.height/2};})()`);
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
chrome.kill(); finish(fails);
