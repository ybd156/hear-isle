/* 听屿 · roots —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, api, esc, icon, pollScan, toast, trapFocus } = window.TY;

async function renderRoots() {
  const box = $('#rootsList');
  try {
    const d = await api('/api/library/roots');
    box.innerHTML = (d.items || []).map(r => `
      <div class="root-item">
        <div class="p">${esc(r.path)}${r.available ? '' : ' <span class="warn">（不可访问）</span>'}</div>
        <div class="n">${r.trackCount} 首</div>
        <button class="icon-btn" data-delroot="${esc(r.path)}" title="移除" aria-label="移除">${icon('close')}</button>
      </div>`).join('') || '<p class="empty">还没有目录</p>';
    $$('[data-delroot]').forEach(b => {
      b.onclick = async () => {
        if (!confirm('移除这个目录？该目录下的曲目会从库中删除（不会动磁盘文件）')) return;
        await api('/api/library/roots?path=' + encodeURIComponent(b.dataset.delroot), { method: 'DELETE' });
        toast('已移除');
        renderRoots();
        window.TY.route();
      };
    });
  } catch (e) {
    box.innerHTML = `<p class="empty">${esc(e.message)}</p>`;
  }
}

// index.html 已声明 role="dialog" aria-modal="true"，但那只是声明：不锁焦点的话
// Tab 仍能跑到弹窗背后。焦点管理统一交给 core 的 trapFocus。
let rootsRelease = null;
function openRootsModal() {
  const m = $('#rootsModal');
  m.classList.remove('hidden');
  renderRoots();
  if (!rootsRelease) rootsRelease = trapFocus(m, { onEsc: closeRootsModal });
}
function closeRootsModal() {
  const m = $('#rootsModal');
  if (m.classList.contains('hidden')) return;
  m.classList.add('hidden');
  if (rootsRelease) { const r = rootsRelease; rootsRelease = null; r(); }
}

function bindRootsModal() {
  $('#rootsBtn').onclick = openRootsModal;
  $('#rootsClose').onclick = closeRootsModal;
  $('#rootsModal').addEventListener('click', (e) => {
    if (e.target.id === 'rootsModal') closeRootsModal();
  });
  $('#rootAdd').onclick = async () => {
    const p = $('#rootInput').value.trim();
    if (!p) return;
    try {
      const d = await api('/api/library/roots', { method: 'POST', body: { path: p } });
      $('#rootInput').value = '';
      toast(d.added ? '已添加，开始扫描' : '目录已存在');
      renderRoots();
      pollScan();
    } catch (e) {
      toast(e.message);
    }
  };
}

// 弱口令横幅：后端 /api/settings 已经给出 weakPassword（默认 admin/admin 时为 true）。
// 这条必须在界面上可见——口令弱不弱是唯一「不看就永远不知道」的风险。

  Object.assign(window.TY, {
    bindRootsModal,
    closeRootsModal,
    openRootsModal,
    renderRoots
  });
})();
