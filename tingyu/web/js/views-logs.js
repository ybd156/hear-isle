/* 听屿 · views-logs —— 独立日志页
 * ------------------------------------------------------------------
 * 日志原来是「设置 → 日志与诊断」里的一个按钮，点一下把尾部 200 行塞进 <pre>。
 * 排查问题时那点内容不够用：不能选行数、不能筛、看完就没了。这一页把它拎出来：
 *   - 行数可选 200/500/1000/2000（服务端硬上限 2000）
 *   - 关键字过滤 + 「警告与错误」「只看错误」两档
 *   - 自动刷新 5 秒（页面切走立刻停，不留在后台打接口）
 *   - 复制当前视图，贴给别人时就是屏幕上那几行
 *
 * 日志行是 Go 标准 log 格式：`2026/12/13 03:20:01 内容`，没有级别字段。
 * 所以「错误 / 警告」是按内容匹配的近似判断，不是解析出来的级别 —— 宁可多标，
 * 也不要把一行 panic 当成 INFO 藏起来。
 */
(() => {
  'use strict';
  const { $, api, esc, toast, view } = window.TY;

  const AUTO_MS = 5000;
  const TAILS = [200, 500, 1000, 2000];
  const MODES = [['all', '全部'], ['notable', '警告与错误'], ['error', '只看错误']];

  // 「失败 0」「错误 0」是扫描完成时的统计，不是出错 —— 用 (?!\s*0\b) 把它们排掉，
  // 否则每次扫描完整个日志框都要红一片。
  const isErr = (s) => /panic:|fatal error|(^|[^A-Za-z])(ERROR|FATAL)([^A-Za-z]|$)|失败(?!\s*[:：]?\s*0\b)|错误(?!\s*[:：]?\s*0\b)|异常|refused|timeout/i.test(s);
  const isWarn = (s) => /(^|[^A-Za-z])(WARN|WARNING)([^A-Za-z]|$)|警告|超时|重试|降级|skip/i.test(s);

  const lineHTML = (s) => {
    const cls = isErr(s) ? ' log-err' : isWarn(s) ? ' log-warn' : '';
    return `<span class="log-line${cls}">${esc(s)}</span>`;
  };

  const hhmmss = (d) => d.toLocaleTimeString('zh-CN', { hour12: false });

  async function viewLogs() {
    const seq = window.TY.state.routeSeq || 0;
    const alive = () => seq === (window.TY.state.routeSeq || 0);

    let tail = 500;
    let mode = 'all';
    let q = '';
    let auto = false;
    let timer = null;
    let raw = [];
    let enabled = true;
    let path = '';
    let updated = null;

    view.innerHTML = `
      <h2>日志</h2>
      <div class="log-toolbar">
        <label class="log-field">行数
          <select id="logTail">${TAILS.map((n) => `<option value="${n}"${n === tail ? ' selected' : ''}>最近 ${n} 行</option>`).join('')}</select>
        </label>
        <label class="log-field">范围
          <select id="logMode">${MODES.map(([v, t]) => `<option value="${v}">${t}</option>`).join('')}</select>
        </label>
        <input id="logQ" class="log-q" type="search" placeholder="过滤关键字，如 失败 / 在线 / 404">
        <label class="log-auto"><input type="checkbox" id="logAuto"> 自动刷新 5 秒</label>
        <button class="btn ghost small" type="button" id="logReload">刷新</button>
        <button class="btn ghost small" type="button" id="logCopy">复制当前视图</button>
      </div>
      <p class="log-meta" id="logMeta">正在读取…</p>
      <pre class="log-box" id="logBox"></pre>
    `;

    const box = $('#logBox');
    const meta = $('#logMeta');

    const visible = () => raw.filter((s) => {
      if (mode === 'error' && !isErr(s)) return false;
      if (mode === 'notable' && !isErr(s) && !isWarn(s)) return false;
      if (q && s.toLowerCase().indexOf(q) < 0) return false;
      return true;
    });

    const render = () => {
      // 贴底时才跟着滚：用户翻上去看历史，不该被自动刷新拽回来
      const stick = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
      if (!enabled) {
        box.innerHTML = '<span class="log-empty">这个构建没有写日志文件（只写 stderr），没有可读的服务端日志。</span>';
        meta.textContent = '未启用日志文件';
        return;
      }
      const lines = visible();
      if (!raw.length) box.innerHTML = '<span class="log-empty">日志还是空的。</span>';
      else if (!lines.length) box.innerHTML = '<span class="log-empty">当前筛选条件下没有匹配的行。</span>';
      else box.innerHTML = lines.map(lineHTML).join('\n');
      if (stick) box.scrollTop = box.scrollHeight;

      const errs = raw.filter(isErr).length;
      meta.innerHTML = `共 <b>${raw.length}</b> 行，显示 <b>${lines.length}</b> 行`
        + (errs ? `（其中错误 ${errs} 行）` : '')
        + (path ? ` · <code>${esc(path)}</code>` : '')
        + (updated ? ` · 读取于 ${hhmmss(updated)}` : '');
    };

    const load = async (silent) => {
      if (!alive()) return;
      if (!silent) meta.textContent = '正在读取…';
      try {
        const r = await api('/api/logs?tail=' + tail);
        if (!alive()) return;
        enabled = !!(r && r.enabled);
        path = (r && r.path) || '';
        raw = ((r && r.lines) || []).filter((s) => typeof s === 'string');
        updated = new Date();
        render();
      } catch (e) {
        if (!alive()) return;
        const msg = e && e.message ? e.message : String(e);
        box.innerHTML = `<span class="log-line log-err">读取失败：${esc(msg)}</span>`;
        meta.textContent = /401|403|权限|管理员/.test(msg) ? '需要管理员权限才能看服务端日志' : '读取失败';
      }
    };

    const tick = async () => {
      if (!auto || !alive()) return;
      await load(true);
      if (auto && alive()) timer = setTimeout(tick, AUTO_MS);
    };
    const setAuto = (on) => {
      auto = on;
      clearTimeout(timer);
      timer = null;
      if (on) tick();
    };

    $('#logTail').onchange = (ev) => {
      tail = Number(ev.target.value) || 500;
      load();
    };
    $('#logMode').onchange = (ev) => {
      mode = ev.target.value;
      box.scrollTop = box.scrollHeight;
      render();
    };
    const qInput = $('#logQ');
    qInput.oninput = () => {
      q = qInput.value.trim().toLowerCase();
      box.scrollTop = 0;
      render();
    };
    $('#logAuto').onchange = (ev) => setAuto(ev.target.checked);
    $('#logReload').onclick = () => load();
    $('#logCopy').onclick = async () => {
      const text = visible().join('\n');
      if (!text) {
        toast('当前视图是空的，没什么可复制');
        return;
      }
      try {
        await navigator.clipboard.writeText(text);
        toast(`已复制 ${visible().length} 行日志`);
      } catch {
        toast('复制失败，浏览器不让写剪贴板');
      }
    };

    // 切走就停轮询：别让一个看不见的页面一直打 /api/logs
    const stop = () => {
      auto = false;
      clearTimeout(timer);
      timer = null;
    };
    window.addEventListener('hashchange', stop, { once: true });

    await load();
  }

  Object.assign(window.TY, { viewLogs });
})();
