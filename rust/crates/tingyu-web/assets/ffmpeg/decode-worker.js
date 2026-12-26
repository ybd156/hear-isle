/* 浏览器端解码 Worker：用 ffmpeg.wasm 单线程核心把浏览器播不了的格式
 * （ape / wma / dsf / aiff 等）解成 16-bit 44.1kHz 立体声 WAV 字节。
 *
 * 运行在独立 Worker 里，24MB 的 wasm 加载与解码都不会卡主线程 UI。
 * 直接使用 @ffmpeg/core-st 的 createFFmpegCore（不依赖 ffmpeg.min.js，
 * 那个浏览器包在 Worker 里会因 webpack 的 document 引用直接报错）。
 * 主线程通过 postMessage({ id, url, ext }) 派活，完成后把 ArrayBuffer
 * 转移（transfer）回去，由主线程拼成 Blob URL 交给 <audio>。
 */
/* global createFFmpegCore */
var BASE = (self.location && self.location.origin ? self.location.origin : '') + '/ffmpeg/';
var core = null;
var coreLoading = null;
var lastErr = [];

function ensureCore() {
  if (core) return Promise.resolve(core);
  if (coreLoading) return coreLoading;
  coreLoading = (async function () {
    if (typeof self.createFFmpegCore === 'undefined') {
      self.importScripts(BASE + 'ffmpeg-core.js');
    }
    if (typeof self.createFFmpegCore === 'undefined') {
      throw new Error('解码核心加载失败（ffmpeg-core.js）');
    }
    var inst = await self.createFFmpegCore({
      mainScriptUrlOrBlob: BASE + 'ffmpeg-core.js',
      locateFile: function (path, prefix) {
        if (path && path.slice(-17) === 'ffmpeg-core.wasm') return BASE + 'ffmpeg-core.wasm';
        return prefix + path;
      },
      print: function () {},
      printErr: function (m) {
        lastErr.push(String(m));
        if (lastErr.length > 8) lastErr.shift();
      },
    });
    inst._tyMain = inst.cwrap('main', 'number', ['number', 'number']);
    core = inst;
    return inst;
  })();
  coreLoading.catch(function () {
    coreLoading = null;
  });
  return coreLoading;
}

function runCore(ff, args) {
  var argv = ['./ffmpeg', '-nostdin', '-y'].concat(args).filter(function (s) {
    return s && s.length;
  });
  var ptr = ff._malloc(argv.length * 4);
  var bufs = [];
  argv.forEach(function (s, idx) {
    var sz = ff.lengthBytesUTF8(s) + 1;
    var buf = ff._malloc(sz);
    ff.stringToUTF8(s, buf, sz);
    ff.setValue(ptr + idx * 4, buf, 'i32');
    bufs.push(buf);
  });
  var rc = 0;
  try {
    rc = ff._tyMain(argv.length, ptr);
  } catch (e) {
    // Emscripten 的 exit() 会抛出 ExitStatus；状态码 0 视为正常结束
    if (e && e.name === 'ExitStatus') rc = e.status || 0;
    else throw e;
  } finally {
    bufs.forEach(function (b) {
      try {
        ff._free(b);
      } catch (e) {}
    });
    try {
      ff._free(ptr);
    } catch (e) {}
  }
  return rc;
}

function safeUnlink(ff, name) {
  try {
    ff.FS.unlink(name);
  } catch (e) {}
}

self.onmessage = async function (e) {
  var msg = e.data || {};
  var id = msg.id;
  var ext = String(msg.ext || '').replace(/[^a-z0-9]/gi, '').toLowerCase() || 'bin';
  var inputName = 'in.' + ext;
  var outputName = 'out.wav';
  var ff = null;
  lastErr = [];
  try {
    if (typeof WebAssembly === 'undefined') {
      throw new Error('当前浏览器不支持 WebAssembly');
    }
    ff = await ensureCore();
    self.postMessage({ id: id, type: 'stage', stage: 'download' });
    var res = await fetch(msg.url, { credentials: 'include' });
    if (!res.ok) throw new Error('读取音频失败（HTTP ' + res.status + '）');
    var buf = new Uint8Array(await res.arrayBuffer());
    if (!buf.byteLength) throw new Error('音频文件为空');
    ff.FS.writeFile(inputName, buf);
    self.postMessage({ id: id, type: 'stage', stage: 'decode' });
    var rc = runCore(ff, [
      '-hide_banner',
      '-loglevel', 'error',
      '-i', inputName,
      '-vn',
      '-map', '0:a:0',
      '-ar', '44100',
      '-ac', '2',
      '-c:a', 'pcm_s16le',
      outputName,
    ]);
    if (rc) throw new Error('解码失败（ffmpeg 退出码 ' + rc + '）');
    var out = ff.FS.readFile(outputName);
    if (!out || !out.byteLength) throw new Error('解码结果为空');
    safeUnlink(ff, inputName);
    safeUnlink(ff, outputName);
    self.postMessage({ id: id, type: 'done', data: out.buffer }, [out.buffer]);
  } catch (err) {
    if (ff) {
      safeUnlink(ff, inputName);
      safeUnlink(ff, outputName);
    }
    var detail = lastErr.length ? '：' + lastErr[lastErr.length - 1].slice(0, 180) : '';
    var message = String((err && err.message) || err || '未知错误') + detail;
    self.postMessage({ id: id, type: 'error', message: message });
  }
};
