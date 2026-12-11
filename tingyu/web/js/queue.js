/* 听屿 · queue —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, S, api, esc, fmtDur, icon, playCurrent, resetPlayerBar, saveQueue, trapFocus } = window.TY;

function renderQueue() {
  const box = $('#queueList');
  ensureQueueFoot();
  if (!S.queue.length) { box.innerHTML = '<p class="empty">队列是空的</p>'; return; }
  const total = S.queue.reduce((s, t) => s + (Number(t.duration) || 0), 0);
  const cur = S.queue[S.qi];
  box.innerHTML = `
    <div class="q-sum">共 ${S.queue.length} 首 · 总时长 ${esc(fmtDur(total))}${cur ? ' · 正在播放 ' + esc(cur.title) : ''}</div>
    ${S.queue.map((t, i) => `
    <div class="q-item ${i === S.qi ? 'active' : ''}" data-qi="${i}"${i === S.qi ? ' aria-current="true"' : ''}>
      <span class="n">${i === S.qi ? icon('music') : i + 1}</span>
      <div class="t"><b>${esc(t.title)}</b><span>${esc(t.artist)}</span></div>
      ${t.duration ? `<span class="d">${esc(fmtDur(t.duration))}</span>` : ''}
    </div>`).join('')}`;
}

// 抽屉底部固定一行快捷键说明。index.html 不动，这里补一个 footer 节点（只建一次）。
function ensureQueueFoot() {
  const drawer = $('#queueDrawer');
  if (!drawer || drawer.querySelector('.drawer-foot')) return;
  const foot = document.createElement('div');
  foot.className = 'drawer-foot';
  foot.innerHTML = '<kbd>空格</kbd> 播放/暂停 · <kbd>Shift</kbd> + <kbd>' + icon('arrow-left') + '</kbd> / <kbd>' + icon('arrow-right') + '</kbd> 上一首/下一首';
  drawer.appendChild(foot);
}

// pruneQueue 在扫描结束后 / 启动恢复队列后清掉队列里已不存在的曲目，
// 否则播放到这些条目会一路 404，刷新后条目还赖在播放条里。
// 返回 true 表示校验成功（可能无改动），false 表示接口失败/离线（队列保持原样）。
async function pruneQueue() {
  if (!S.queue.length) return true;
  try {
    // 曲库可能超过 1000 首，limit 取大一点，避免把仍在库里的曲目误判成已删除
    const d = await api('/api/tracks?limit=5000');
    const alive = new Set((d.items || []).map(t => t.id));
    const cur = S.queue[S.qi];
    const q = S.queue.filter(t => alive.has(t.id));
    const curAlive = !!cur && alive.has(cur.id);
    if (q.length === S.queue.length && (!cur || curAlive)) return true;
    S.queue = q;
    if (curAlive) {
      S.qi = q.findIndex(t => t.id === cur.id);
    } else {
      // 当前曲目被删掉了：不要顺播下一首，直接复位播放条
      S.qi = -1;
      resetPlayerBar();
    }
    renderQueue();
    saveQueue();
    return true;
  } catch (_) {
    // 接口报错/离线：保留原队列，避免误删用户队列
    return false;
  }
}

/* ---------------- 歌词 ---------------- */

$('#queueList').addEventListener('click', (ev) => {
  const it = ev.target.closest('[data-qi]');
  if (!it) return;
  S.qi = parseInt(it.dataset.qi);
  playCurrent();
  renderQueue();
});

// 抽屉的焦点管理：打开移焦、Tab 在抽屉内循环、Esc 关闭、关闭后焦点回到 #queueBtn。
// 与 #rootsModal / #lyricsPage / dialog() 共用 core 的 trapFocus。
let qRelease = null;
function openQueueDrawer() {
  const drawer = $('#queueDrawer');
  if (drawer.classList.contains('open')) { closeQueueDrawer(); return; }
  drawer.classList.add('open');
  $('#lyricsPanel').classList.remove('open');
  if (!qRelease) qRelease = trapFocus(drawer, { onEsc: closeQueueDrawer, initial: '[data-close]', defer: 60 });
}
function closeQueueDrawer() {
  const drawer = $('#queueDrawer');
  if (!drawer.classList.contains('open')) return;
  drawer.classList.remove('open');
  if (qRelease) { const r = qRelease; qRelease = null; r(); }
}

$('#queueBtn').onclick = openQueueDrawer;
$$('[data-close]').forEach(b => b.onclick = closeQueueDrawer);


  Object.assign(window.TY, {
    closeQueueDrawer,
    ensureQueueFoot,
    openQueueDrawer,
    pruneQueue,
    renderQueue
  });
})();
