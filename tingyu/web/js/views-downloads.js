/* 听屿 · views-downloads —— 独立下载页
 * ------------------------------------------------------------------
 * 原来「下载记录」只是在线搜歌页里的一个页签，看不到正在下载的任务，
 * 也没法删单条记录。这一页把它拆出来：
 *   - 顶部四个数字：任务数 / 下载中 / 已完成 / 失败
 *   - 正在下载：带进度条（服务端 dlRegistry 的实时字节数）
 *   - 已完成 / 失败：可播放、可删记录、可连文件一起删
 *
 * 轮询：页面活着时每 1.5s 拉一次；切走（routeSeq 变化）立刻停，不再打接口。
 */
(() => {
  'use strict';
  const { $, api, dialog, esc, icon, playQueue, toast, view } = window.TY;

  const POLL_MS = 1500;

  // 字节数 → 人看的大小；未知时给个「—」而不是 0B
  const size = (n) => {
    n = Number(n) || 0;
    if (n <= 0) return '—';
    if (n >= 1048576) return (n / 1048576).toFixed(1) + ' MB';
    if (n >= 1024) return (n / 1024).toFixed(0) + ' KB';
    return n + ' B';
  };

  const elapsed = (from, to) => {
    const s = Math.max(0, (to || Math.floor(Date.now() / 1000)) - (from || 0));
    if (s < 60) return s + ' 秒';
    const m = Math.floor(s / 60);
    if (m < 60) return m + ' 分 ' + (s % 60) + ' 秒';
    return Math.floor(m / 60) + ' 时 ' + (m % 60) + ' 分';
  };

  const atText = (sec) => {
    if (!sec) return '';
    return new Date(sec * 1000).toLocaleString('zh-CN', { hour12: false });
  };

  // 进度条：有总长按百分比，没有总长就只显示已下载量（走 indeterminate 条纹）
  const bar = (t) => {
    const total = Number(t.total) || 0;
    const done = Number(t.bytes) || 0;
    if (total > 0) {
      const pct = Math.min(100, Math.round((done / total) * 100));
      return `<div class="dl-bar" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100">
        <i style="width:${pct}%"></i></div>
        <small class="dl-meta">${size(done)} / ${size(total)} · ${pct}%</small>`;
    }
    return `<div class="dl-bar indet"><i></i></div>
      <small class="dl-meta">已下载 ${size(done)}</small>`;
  };

  const statCard = (label, value, cls) => `
    <div class="dl-stat${cls ? ' ' + cls : ''}">
      <b>${value}</b><span>${label}</span>
    </div>`;

  async function viewDownloads() {
    const seq = window.TY.state.routeSeq || 0;
    const alive = () => seq === (window.TY.state.routeSeq || 0);
    let timer = 0;
    // 勾选批量删：轮询每 1.5s 重画一次内容区，选中状态必须存在闭包里，
    // 重画时按它回填 checked，否则勾了半秒就被清掉。
    const sel = new Set();
    // 排队中的任务 id：「全部取消」要按这个列表逐个调取消接口
    let pendIds = [];

    const paintSel = () => {
      const bar = $('#dlSelBar');
      const cnt = $('#dlSelCnt');
      if (cnt) cnt.textContent = `已选 ${sel.size} 条`;
      if (bar) bar.hidden = sel.size === 0;
    };

    const stop = () => {
      if (timer) { clearTimeout(timer); timer = 0; }
    };

    // 页面结构只搭一次，轮询只换内容区：整页重画会把滚动位置和按钮焦点一起丢掉
    view.innerHTML = `
      <div class="section-title"><h2>下载</h2><span class="sub" id="dlSub">加载中…</span>
        <span class="grow"></span>
        <button class="btn ghost small" type="button" id="dlRefresh">刷新</button></div>
      <div class="dl-stats" id="dlStats"></div>
      <div id="dlBody"><p class="empty">加载中…</p></div>`;

    $('#dlRefresh').onclick = () => load();

    const load = async () => {
      stop();
      if (!alive()) return;
      let d;
      try {
        d = await api('/api/downloads?limit=200');
      } catch (e) {
        const body = $('#dlBody');
        if (body) body.innerHTML = `<div class="errbox">${esc(e.message)}</div>`;
        return;
      }
      if (!alive()) return;

      const counts = d.counts || {};
      const tasks = d.tasks || [];
      const items = d.items || [];
      const pending = tasks.filter(t => t.state === 'pending');
      const running = tasks.filter(t => t.state === 'running');
      pendIds = pending.map(t => t.id).filter(Boolean);
      const doneItems = items.filter(it => it.ok);
      const failItems = items.filter(it => !it.ok);

      const sub = $('#dlSub');
      if (sub) sub.textContent = `任务 ${counts.tasks || 0} · 排队 ${counts.pending || 0} · 下载中 ${counts.running || 0} · 已完成 ${counts.done || 0} · 失败 ${counts.failed || 0}`;

      const stats = $('#dlStats');
      if (stats) {
        stats.innerHTML =
          statCard('任务数', counts.tasks || 0) +
          statCard('排队中', counts.pending || 0, counts.pending ? 'on' : '') +
          statCard('下载中', counts.running || 0, counts.running ? 'on' : '') +
          statCard('已完成', counts.done || 0, 'ok') +
          statCard('失败', counts.failed || 0, counts.failed ? 'bad' : '');
      }

      const body = $('#dlBody');
      if (!body) return;
      const scroll = window.scrollY;
      body.innerHTML = `
        ${pending.length ? `<div class="section-title"><h2>排队中</h2><span class="sub">${pending.length} 个任务 · 按顺序开始</span>
          <span class="grow"></span>
          <button class="btn ghost small" type="button" data-act="cancelsel">全部取消</button></div>
        <table class="tracks dl-table">
          <thead><tr><th></th><th>歌曲</th><th class="hide-m">源</th><th class="hide-m">排队</th><th class="act"></th></tr></thead>
          <tbody>${pending.map(t => `<tr>
            <td class="idx"><span class="dl-dot wait" aria-hidden="true"></span></td>
            <td><div class="tt"><span>${esc(t.name || '(未命名)')}</span>
              <small>${esc(t.singer || '')}</small></div></td>
            <td class="hide-m"><span class="src">${esc(t.source || '')}</span></td>
            <td class="num hide-m">${elapsed(t.queuedAt)}前</td>
            <td class="act"><button class="btn ghost small" type="button" data-act="cancel" data-id="${esc(t.id)}">取消</button></td>
          </tr>`).join('')}</tbody></table>` : ''}

        <div class="section-title"><h2>正在下载</h2><span class="sub">${running.length} 个任务</span></div>
        ${running.length ? `<table class="tracks dl-table">
          <thead><tr><th></th><th>歌曲</th><th class="hide-m">源</th><th class="num hide-m">用时</th><th class="dl-prog">进度</th><th class="act"></th></tr></thead>
          <tbody>${running.map(t => `<tr>
            <td class="idx"><span class="dl-dot" aria-hidden="true"></span></td>
            <td><div class="tt"><span>${esc(t.name || '(未命名)')}</span>
              <small>${esc(t.singer || '')}</small></div></td>
            <td class="hide-m"><span class="src">${esc(t.source || '')}</span></td>
            <td class="num hide-m">${elapsed(t.startedAt)}</td>
            <td class="dl-prog">${bar(t)}</td>
            <td class="act"><button class="btn ghost small" type="button" data-act="cancel" data-id="${esc(t.id)}">取消</button></td>
          </tr>`).join('')}</tbody></table>`
        : '<p class="empty">当前没有下载任务</p>'}

        <div class="section-title"><h2>已完成</h2><span class="sub">${doneItems.length} 条</span>
          <span class="grow"></span>
          <span class="dl-selbar" id="dlSelBar" hidden><span id="dlSelCnt"></span>
            <button class="btn ghost small danger" type="button" data-act="delsel" data-file="0">删除选中</button>
            <button class="btn ghost small danger" type="button" data-act="delsel" data-file="1">删除选中和文件</button>
          </span>
          <button class="btn ghost small" type="button" data-act="clear" data-file="0">清空记录</button>
          <button class="btn ghost small danger" type="button" data-act="clear" data-file="1">清空记录和文件</button></div>
        ${doneItems.length ? `<table class="tracks dl-table">
          <thead><tr><th class="sel"><input type="checkbox" data-dl-selall aria-label="全选已完成"></th><th></th><th>歌曲</th><th class="hide-m">专辑</th><th class="hide-m">源</th><th class="num">大小</th><th class="hide-m">时间</th><th class="act"></th></tr></thead>
          <tbody>${doneItems.map(it => `<tr>
            <td class="sel"><input type="checkbox" class="row-sel" data-dl-sel="${esc(it.id || '')}"
              aria-label="选择：${esc(it.name || '')}"${it.id && sel.has(it.id) ? ' checked' : ''}${it.id ? '' : ' disabled'}></td>
            <td class="idx"><span role="img" aria-label="成功">${icon('check')}</span></td>
            <td><div class="tt"><span>${esc(it.name || '(未命名)')}</span>
              <small>${esc(it.singer || '')}</small></div></td>
            <td class="hide-m">${esc(it.album || '')}</td>
            <td class="hide-m"><span class="src">${esc(it.source || '')}</span></td>
            <td class="num">${size(it.bytes)}</td>
            <td class="hide-m">${esc(atText(it.at))}</td>
            <td class="act">
              ${it.trackId ? `<button class="icon-btn" type="button" data-act="play" data-id="${esc(it.trackId)}" title="播放" aria-label="播放">${icon('play')}</button>` : ''}
              <button class="btn ghost small" type="button" data-act="del" data-id="${esc(it.id || '')}" data-file="0">删记录</button>
              ${it.path ? `<button class="btn ghost small danger" type="button" data-act="del" data-id="${esc(it.id || '')}" data-file="1">删记录和文件</button>` : ''}
            </td>
          </tr>`).join('')}</tbody></table>`
        : '<p class="empty">还没有下载完成的记录</p>'}

        <div class="section-title"><h2>失败</h2><span class="sub">${failItems.length} 条</span></div>
        ${failItems.length ? `<table class="tracks dl-table">
          <thead><tr><th class="sel"><input type="checkbox" data-dl-selall aria-label="全选失败"></th><th></th><th>歌曲</th><th class="hide-m">源</th><th class="hide-m">时间</th><th>原因</th><th class="act"></th></tr></thead>
          <tbody>${failItems.map(it => `<tr>
            <td class="sel"><input type="checkbox" class="row-sel" data-dl-sel="${esc(it.id || '')}"
              aria-label="选择：${esc(it.name || '')}"${it.id && sel.has(it.id) ? ' checked' : ''}${it.id ? '' : ' disabled'}></td>
            <td class="idx"><span role="img" aria-label="失败">${icon('close')}</span></td>
            <td><div class="tt"><span>${esc(it.name || '(未命名)')}</span>
              <small>${esc(it.singer || '')}</small></div></td>
            <td class="hide-m"><span class="src">${esc(it.source || '')}</span></td>
            <td class="hide-m">${esc(atText(it.at))}</td>
            <td class="dl-err">${esc(it.error || '失败')}</td>
            <td class="act"><button class="btn ghost small" type="button" data-act="del" data-id="${esc(it.id || '')}" data-file="0">删记录</button></td>
          </tr>`).join('')}</tbody></table>`
        : '<p class="empty">没有失败的下载</p>'}`;
      window.scrollTo(0, scroll);

      body.onclick = (ev) => {
        const btn = ev.target.closest('[data-act]');
        if (!btn) return;
        const act = btn.dataset.act;
        if (act === 'play') {
          playTrack(btn.dataset.id);
          return;
        }
        if (act === 'del') {
          delRecord(btn.dataset.id, btn.dataset.file === '1');
          return;
        }
        if (act === 'clear') {
          clearAll(btn.dataset.file === '1');
          return;
        }
        if (act === 'delsel') {
          delSelected(btn.dataset.file === '1');
          return;
        }
        if (act === 'cancel') {
          cancelTask(btn.dataset.id);
          return;
        }
        if (act === 'cancelsel') {
          cancelPending();
        }
      };

      // 勾选：全选只作用于本表（已完成/失败各一张），单选直接进集合
      body.onchange = (ev) => {
        const t = ev.target;
        if (!t || !t.matches) return;
        if (t.matches('[data-dl-selall]')) {
          const table = t.closest('table');
          if (!table) return;
          table.querySelectorAll('[data-dl-sel]').forEach((cb) => {
            if (cb.disabled) return;
            cb.checked = t.checked;
            if (t.checked) sel.add(cb.dataset.dlSel); else sel.delete(cb.dataset.dlSel);
          });
        } else if (t.matches('[data-dl-sel]')) {
          if (t.checked) sel.add(t.dataset.dlSel); else sel.delete(t.dataset.dlSel);
        } else {
          return;
        }
        paintSel();
      };
      paintSel();

      // 还有任务在跑才继续轮询；全部结束就停，避免空转
      if (alive() && (running.length || pending.length)) timer = setTimeout(load, POLL_MS);
    };

    const cancelTask = async (id) => {
      if (!id) return;
      try {
        await api('/api/downloads/task/' + encodeURIComponent(id), { method: 'DELETE' });
        toast('已取消');
      } catch (e) { toast(e.message); }
      load();
    };

    const cancelPending = async () => {
      const ids = pendIds.slice();
      for (const id of ids) {
        try { await api('/api/downloads/task/' + encodeURIComponent(id), { method: 'DELETE' }); } catch (e) { /* 已经开始的会 404 */ }
      }
      toast(ids.length ? `已取消 ${ids.length} 个排队任务` : '没有排队中的任务');
      load();
    };

    const playTrack = async (id) => {
      try {
        const tr = await api('/api/track/' + encodeURIComponent(id));
        playQueue([tr], 0);
      } catch (e) { toast(e.message); }
    };

    const delRecord = async (id, withFile) => {
      if (!id) { toast('这条记录没有 id（旧数据），请用「清空记录」'); return; }
      if (withFile) {
        const ok = await dialog({
          title: '删除记录和文件',
          body: '<p>记录会被删掉，音频文件也会从曲库目录里删除，<b>不可恢复</b>。</p>',
          okText: '删除',
        });
        if (!ok) return;
      }
      try {
        const r = await api('/api/downloads/' + encodeURIComponent(id) + (withFile ? '?file=1' : ''), { method: 'DELETE' });
        if (withFile && r && r.filesFailed) toast('记录已删，但有 ' + r.filesFailed + ' 个文件没删掉');
        else toast(withFile ? '已删除记录和文件' : '已删除记录');
      } catch (e) { toast(e.message); }
      load();
    };

    const delSelected = async (withFile) => {
      const ids = Array.from(sel);
      if (!ids.length) { toast('先勾选要删的记录'); return; }
      const ok = await dialog({
        title: withFile ? `删除 ${ids.length} 条记录和文件` : `删除 ${ids.length} 条记录`,
        body: withFile
          ? '<p>记录会被删掉，对应的音频文件也会从曲库目录里删除，<b>不可恢复</b>。</p>'
          : '<p>只删记录，已经下载的文件保留在曲库目录里。</p>',
        okText: '删除',
      });
      if (!ok) return;
      try {
        const r = await api('/api/downloads/batch-delete' + (withFile ? '?file=1' : ''), {
          method: 'POST',
          body: { ids },
        });
        if (withFile && r && r.filesFailed) toast(`已删 ${r.removed} 条，但有 ${r.filesFailed} 个文件没删掉`);
        else toast(withFile ? `已删除 ${r.removed} 条记录和文件` : `已删除 ${r.removed} 条记录`);
        sel.clear();
      } catch (e) { toast(e.message); }
      load();
    };

    const clearAll = async (withFile) => {
      const ok = await dialog({
        title: withFile ? '清空记录和文件' : '清空下载记录',
        body: withFile
          ? '<p>所有下载记录会被清空，已下载的音频文件也会一并删除，<b>不可恢复</b>。</p>'
          : '<p>只清空记录，已经下载的文件保留在曲库目录里。</p>',
        okText: withFile ? '全部删除' : '清空',
      });
      if (!ok) return;
      try {
        const r = await api('/api/downloads' + (withFile ? '?file=1' : ''), { method: 'DELETE' });
        if (withFile && r && r.filesFailed) toast('记录已清空，但有 ' + r.filesFailed + ' 个文件没删掉');
        else toast(withFile ? '已清空记录和文件' : '已清空记录');
      } catch (e) { toast(e.message); }
      load();
    };

    await load();
    // 兜底：即使任务全部结束，页面重进也要重新拉一次
    window.addEventListener('hashchange', stop, { once: true });
  }

  Object.assign(window.TY, { viewDownloads });
})();
