/*
 * 听屿 · 前端入口装配器（tingyu/web/app.js）
 * ------------------------------------------------------------------
 * 本文件只做一件事：按依赖顺序把 js/ 下的 15 个分片依次加载进来，全部就绪后
 * 启动应用。这里不含任何业务逻辑、路由表或 /api 调用 —— 那些都在 js/*.js 里。
 *
 * 为什么选「经典脚本 + window.TY 命名空间」而不是 ES module：
 *   index.html 的入口是带版本查询串的 <script src="/app.js…">（无 type=module、
 *   无 defer），内联 onclick 与既有全局入口都按经典脚本语义工作。改成 ES module
 *   必须同时改 index.html（超出本任务写入范围），而且 classic script 下
 *   document.currentScript 拿得到版本串、分片能保持原有 IIFE 形态，行为零差异。
 *
 * 模块顺序即依赖顺序：后一个模块只解构前一个模块已经 Object.assign 到
 * window.TY 上的符号，因此必须串行加载（不能并行 async）。
 *
 *   core → auth → theme → tracks → player → queue → lyrics
 *   → views-library → views-online → views-scrape → views-settings
 *   → views-downloads → views-logs → roots → router
 *
 * 分片路径一律写成 `.src = '<字面量>'`：check_assets 靠这条形态机械校验目标
 * 文件存在，写成数组或变量就验不到了。
 */
(() => {
  'use strict';

  // 模块之间唯一的共享命名空间。state 放跨模块的可变运行时状态（routeSeq 等），
  // 其余符号由各模块自己 Object.assign 上来。
  window.TY = { state: {} };

  // 沿用 index.html 给本脚本的版本查询串，分片与入口同批失效。
  const self = document.currentScript;
  const query = self && self.src && self.src.indexOf('?') > -1
    ? self.src.slice(self.src.indexOf('?'))
    : '';

  const s0 = document.createElement('script'); s0.src = '/js/core.js' + query;
  const s1 = document.createElement('script'); s1.src = '/js/auth.js' + query;
  const s2 = document.createElement('script'); s2.src = '/js/theme.js' + query;
  const s3 = document.createElement('script'); s3.src = '/js/tracks.js' + query;
  const s4 = document.createElement('script'); s4.src = '/js/player.js' + query;
  const s5 = document.createElement('script'); s5.src = '/js/queue.js' + query;
  const s6 = document.createElement('script'); s6.src = '/js/lyrics.js' + query;
  const s7 = document.createElement('script'); s7.src = '/js/views-library.js' + query;
  const s8 = document.createElement('script'); s8.src = '/js/views-online.js' + query;
  const s9 = document.createElement('script'); s9.src = '/js/views-scrape.js' + query;
  const s10 = document.createElement('script'); s10.src = '/js/views-settings.js' + query;
  const s11 = document.createElement('script'); s11.src = '/js/roots.js' + query;
  const s12 = document.createElement('script'); s12.src = '/js/views-downloads.js' + query;
  const s13 = document.createElement('script'); s13.src = '/js/router.js' + query;
  const s14 = document.createElement('script'); s14.src = '/js/views-logs.js' + query;

  const MODULES = [s0, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12, s14, s13];

  // 调试/自测出口：只读探活状态 + 重画标记，不暴露任何凭证。
  // 必须在 app.js 的同步执行阶段就挂上 —— tools/acceptance/probe_check.mjs 会在页面
  // 加载后就 state()[key] = {...} 再 apply()，等到 boot 完再挂就来不及了。
  // 这里只做惰性委托：state() 返回的是 router.js 里那个「活的」probeMap 对象本身
  // （不是副本、也不是空对象），外部注入的 key 因此能被 applyProbeMarks 画出来。
  window.__tyProbe = {
    state: () => window.TY.probeMap,
    apply: () => (typeof window.TY.applyProbeMarks === 'function' ? window.TY.applyProbeMarks() : undefined),
  };

  const fatal = (msg) => {
    const hint = document.getElementById('loginHint');
    const login = document.getElementById('login');
    if (hint) hint.textContent = msg;
    if (login) login.classList.remove('hidden');
  };

  const start = () => {
    if (typeof window.TY.boot !== 'function') {
      fatal('脚本加载不完整，请刷新页面重试。');
      return;
    }
    window.TY.boot();
  };

  const load = (i) => {
    if (i >= MODULES.length) { start(); return; }
    const s = MODULES[i];
    s.async = false;
    s.onload = () => load(i + 1);
    s.onerror = () => fatal('脚本加载失败（' + s.src + '），请刷新页面重试。');
    document.head.appendChild(s);
  };

  load(0);
})();
