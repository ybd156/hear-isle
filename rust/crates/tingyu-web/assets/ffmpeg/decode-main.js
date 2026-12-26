/* 浏览器端解码入口（主线程）。
 *
 * window.tyDecodeAudio(url, ext) -> Promise<{ url, bytes }>
 *   url 为本地原始音频流地址（带 token），ext 为文件扩展名（ape/wma/...）。
 *   Promise 完成时返回一个 Blob URL（WAV），可直接赋给 <audio>.src。
 * window.tyDecodeCancel()
 *   取消当前解码任务（切歌/停止时调用）：直接终止 Worker，释放 wasm 内存。
 *
 * 整个解码在独立 Worker 中执行，不阻塞界面；ffmpeg.wasm 只在第一次遇到
 * 浏览器原生不支持的格式时按需加载（约 24MB，之后走 HTTP 缓存）。
 */
(function () {
  if (typeof window === 'undefined' || window.tyDecodeAudio) return;
  var worker = null;
  var pending = null;
  var nextId = 1;

  function terminate() {
    if (worker) {
      try {
        worker.terminate();
      } catch (e) {}
      worker = null;
    }
  }

  function rejectPending(message) {
    if (!pending) return;
    var p = pending;
    pending = null;
    var err = new Error(message || '已取消');
    err.name = 'AbortError';
    p.reject(err);
  }

  function ensureWorker() {
    if (worker) return worker;
    worker = new Worker('/ffmpeg/decode-worker.js');
    worker.onmessage = function (e) {
      var m = e.data || {};
      if (!pending || m.id !== pending.id) return;
      if (m.type === 'stage') {
        pending.stage = m.stage;
        return;
      }
      if (m.type === 'done') {
        var p = pending;
        pending = null;
        try {
          var blob = new Blob([m.data], { type: 'audio/wav' });
          var url = URL.createObjectURL(blob);
          p.resolve({ url: url, bytes: m.data.byteLength });
        } catch (err) {
          p.reject(err);
        }
        return;
      }
      if (m.type === 'error') {
        var q = pending;
        pending = null;
        q.reject(new Error(m.message || '解码失败'));
      }
    };
    worker.onerror = function (e) {
      var msg = (e && e.message) || '解码组件异常';
      terminate();
      rejectPending(msg);
    };
    return worker;
  }

  window.tyDecodeAudio = function (url, ext) {
    return new Promise(function (resolve, reject) {
      if (typeof Worker === 'undefined' || typeof WebAssembly === 'undefined') {
        reject(new Error('当前浏览器不支持浏览器端解码'));
        return;
      }
      // 同一时间只跑一个任务：切歌/连点时旧任务直接废弃（终止 Worker 释放内存）
      // 空闲时保留 Worker 与已加载的解码核心，连续播放 ape/wma 不用每次重新加载 24MB
      if (pending) {
        terminate();
        rejectPending('已被新的解码任务取代');
      }
      var id = nextId++;
      pending = { id: id, resolve: resolve, reject: reject, stage: 'load' };
      try {
        var w = ensureWorker();
        w.postMessage({ id: id, url: url, ext: ext || '' });
      } catch (err) {
        pending = null;
        reject(err);
      }
    });
  };

  window.tyDecodeCancel = function () {
    terminate();
    rejectPending('已取消');
  };

  window.tyDecodeRelease = function (url) {
    if (!url) return;
    try {
      URL.revokeObjectURL(url);
    } catch (e) {}
  };
})();
