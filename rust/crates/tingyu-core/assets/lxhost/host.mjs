#!/usr/bin/env node
// @tingyu-lxhost-version 2
/**
 * host.mjs — 洛雪音乐(LX Music) 自定义源 JS 宿主 PoC（单文件、零 npm 依赖、Node >= 20）
 *
 * 用途：在 Node 里加载 LX 自定义源脚本（下载来的 .js），实现 lx.* 运行时，
 *      提供 CLI 单次调用 与 --serve 常驻 HTTP 调用两种形态，供 Go 侧（听屿）接入。
 *
 * 用法：
 *   node host.mjs --script <path> --list [--init-timeout 10000]
 *   node host.mjs --script <path> --source tx --action musicUrl --quality 320k --info '{"name":"x"}'
 *   node host.mjs --script <path> --source tx --action lyric --info '{"name":"x"}'
 *   node host.mjs --serve [--port 53110] [--host 127.0.0.1]
 *
 * 输出约定：stdout 只输出一行 JSON；脚本 console / 诊断信息一律走 stderr。
 */

import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import vm from 'node:vm';
import crypto from 'node:crypto';
import zlib from 'node:zlib';
import http from 'node:http';
import { AsyncLocalStorage } from 'node:async_hooks';

const HOST_VERSION = '0.1.0';
const LX_VERSION = '2.0.0';
const EVENT_NAMES = Object.freeze({
  inited: 'inited',
  request: 'request',
  updateAlert: 'updateAlert',
});
const SOURCE_KEYS = ['kw', 'kg', 'tx', 'wy', 'mg', 'local'];
const ACTIONS = ['musicUrl', 'lyric', 'pic'];
const QUALITYS = ['128k', '320k', 'flac', 'flac24bit'];

const DEFAULT_INIT_TIMEOUT = 10000;
const DEFAULT_REQUEST_TIMEOUT = 30000;
const DEFAULT_PORT = 53110;
const DEFAULT_HOST = '127.0.0.1';

// ─────────────────────────────────────────────────────────── 基础工具

const log = (...a) => {
  try {
    process.stderr.write(`[lxhost] ${a.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(' ')}\n`);
  } catch {}
};

// 取链请求的日志按「一次 invoke」缓冲：脚本普遍会并发打几个镜像、谁先回用谁，
// 落选的请求在成功之后才收尾，直接写日志会让人以为「成功了还在往下试」。
// 成功时整批丢弃（/invoke ok 那行已经说明结果），失败/超时时整批打出，调试不受影响。
// 需要看每一次请求时设环境变量 LX_LOG_REQUESTS=1。
const VERBOSE_REQ = process.env.LX_LOG_REQUESTS === '1';
const reqLog = new AsyncLocalStorage();

function noteReq(line) {
  if (VERBOSE_REQ) return log(line);
  const buf = reqLog.getStore();
  if (buf) buf.push(line);
  else log(line); // CLI 单次调用 / 非 invoke 路径：照常打
}

function flushReq(buf) {
  for (const line of buf) log(line);
  buf.length = 0;
}

const emit = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');

function parseArgs(argv) {
  const out = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith('--')) {
      const eq = a.indexOf('=');
      if (eq > -1) {
        out[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const key = a.slice(2);
        const next = argv[i + 1];
        if (next === undefined || (next.startsWith('--') && next.length > 2)) {
          out[key] = true;
        } else {
          out[key] = next;
          i++;
        }
      }
    } else {
      out._.push(a);
    }
  }
  return out;
}

function parseHeaderMeta(code) {
  const m = code.match(/^\s*\/\*[\s\S]*?\*\//);
  const block = m ? m[0] : code.slice(0, 4000);
  const grab = (k) => {
    const mm = block.match(new RegExp('@' + k + '\\s+([^\\r\\n*]+)'));
    return mm ? mm[1].trim() : undefined;
  };
  return {
    name: grab('name'),
    description: grab('description'),
    version: grab('version'),
    author: grab('author'),
    homepage: grab('homepage'),
  };
}

function errText(err) {
  if (err == null) return 'unknown error';
  if (typeof err === 'string') return err;
  const msg = err.message || String(err);
  const code = err.code ? ` (${err.code})` : '';
  return msg + code;
}

const isBuf = (v) => Buffer.isBuffer(v) || v instanceof Uint8Array;

// ─────────────────────────────────────────── vm 逃逸的第二层防线
//
// 把宿主函数包一层 Proxy：隐藏 constructor / __proto__ / prototype，
// 让 `fn.constructor('return process')()` 这类一句话逃逸直接拿不到 Function。
// 这不是完备的沙箱（返回值里的宿主对象仍带着 constructor），
// 完备的隔离由进程级 --permission 负责，见 lx.go 的 lxSandboxArgs。
function harden(fn) {
  if (typeof fn !== 'function') return fn;
  return new Proxy(fn, {
    get(target, key, receiver) {
      if (key === 'constructor' || key === '__proto__' || key === 'prototype') return undefined;
      const v = Reflect.get(target, key, receiver);
      return typeof v === 'function' ? harden(v) : v;
    },
    getPrototypeOf() {
      return null;
    },
    apply(target, thisArg, args) {
      const out = Reflect.apply(target, thisArg, args);
      return typeof out === 'function' ? harden(out) : out;
    },
  });
}

// hardenObject 逐层拷贝普通对象（lx / lx.utils / console），函数成员逐个硬化；
// 数组与宿主实例原样保留，避免破坏脚本对它们的正常使用。
function hardenObject(obj, depth = 3) {
  if (!obj || typeof obj !== 'object' || depth <= 0) return obj;
  if (Array.isArray(obj)) return obj;
  const proto = Object.getPrototypeOf(obj);
  if (proto !== Object.prototype && proto !== null) return obj;
  const out = Object.create(null);
  for (const [k, v] of Object.entries(obj)) {
    if (typeof v === 'function') out[k] = harden(v);
    else if (v && typeof v === 'object') out[k] = hardenObject(v, depth - 1);
    else out[k] = v;
  }
  return out;
}

function toBuf(v) {
  if (Buffer.isBuffer(v)) return v;
  if (v instanceof Uint8Array) return Buffer.from(v.buffer, v.byteOffset, v.byteLength);
  if (v instanceof ArrayBuffer) return Buffer.from(v);
  if (typeof v === 'string') return Buffer.from(v, 'utf8');
  return Buffer.from(String(v), 'utf8');
}

function hasHeader(headers, name) {
  const low = name.toLowerCase();
  return Object.keys(headers).some((k) => k.toLowerCase() === low);
}

/** 把脚本返回值转成可 JSON 化结构（Buffer -> {type,base64}），并限制深度 */
function toJsonSafe(value, depth = 0, seen = new Set()) {
  if (value === null || value === undefined) return null;
  const t = typeof value;
  if (t === 'string' || t === 'number' || t === 'boolean') return value;
  if (t === 'bigint') return value.toString();
  if (t === 'function') return '[Function]';
  if (depth > 10) return '[MaxDepth]';
  if (isBuf(value)) {
    const b = toBuf(value);
    return { __type: 'Buffer', encoding: 'base64', base64: b.toString('base64'), length: b.length };
  }
  if (typeof value === 'object') {
    if (seen.has(value)) return '[Circular]';
    seen.add(value);
    let out;
    if (Array.isArray(value)) {
      out = value.map((v) => toJsonSafe(v, depth + 1, seen));
    } else {
      out = {};
      for (const k of Object.keys(value)) {
        try {
          out[k] = toJsonSafe(value[k], depth + 1, seen);
        } catch (e) {
          out[k] = `[Unreadable: ${errText(e)}]`;
        }
      }
    }
    seen.delete(value);
    return out;
  }
  return String(value);
}

// ─────────────────────────────────────────────────────────── multipart / lx.request

function escapeQuoted(s) {
  return String(s).replace(/"/g, '%22').replace(/\r/g, '').replace(/\n/g, '');
}

function buildMultipart(formData) {
  const boundary = '----lxhost' + crypto.randomBytes(12).toString('hex');
  const chunks = [];
  for (const [name, raw] of Object.entries(formData)) {
    if (raw === undefined || raw === null) continue;
    let filename = null;
    let contentType = null;
    let data;
    if (Buffer.isBuffer(raw) || raw instanceof Uint8Array || raw instanceof ArrayBuffer) {
      data = toBuf(raw);
      filename = name;
      contentType = 'application/octet-stream';
    } else if (typeof raw === 'object' && (raw.buffer != null || raw.data != null)) {
      data = toBuf(raw.buffer != null ? raw.buffer : raw.data);
      filename = raw.filename || raw.fileName || name;
      contentType = raw.contentType || raw.type || 'application/octet-stream';
    } else {
      data = Buffer.from(String(raw), 'utf8');
    }
    let head = `--${boundary}\r\nContent-Disposition: form-data; name="${escapeQuoted(name)}"`;
    if (filename) head += `; filename="${escapeQuoted(filename)}"\r\nContent-Type: ${contentType}`;
    chunks.push(Buffer.from(head + '\r\n\r\n', 'utf8'), data, Buffer.from('\r\n', 'utf8'));
  }
  chunks.push(Buffer.from(`--${boundary}--\r\n`, 'utf8'));
  return { body: Buffer.concat(chunks), contentType: `multipart/form-data; boundary=${boundary}` };
}

function normalizeNetErr(err, timeout) {
  const name = err && err.name;
  const code = err && err.code;
  if (name === 'TimeoutError' || name === 'AbortError') return `请求超时（${timeout || '?'}ms）`;
  const cause = (err && err.cause) || {};
  const causeCode = cause.code || cause.errno;
  if (code === 'ENOTFOUND' || causeCode === 'ENOTFOUND') return 'DNS 解析失败（ENOTFOUND）';
  if (code === 'ECONNREFUSED' || causeCode === 'ECONNREFUSED') return '连接被拒绝（ECONNREFUSED）';
  if (code === 'ECONNRESET' || causeCode === 'ECONNRESET') return '连接被重置（ECONNRESET）';
  if (code === 'CERT_HAS_EXPIRED' || causeCode === 'CERT_HAS_EXPIRED') return 'TLS 证书过期';
  const base = (err && err.message) || String(err);
  return causeCode ? `${base} (${causeCode})` : base;
}

function makeLxRequest(instanceName) {
  return function lxRequest(url, options, callback) {
    if (typeof options === 'function') {
      callback = options;
      options = {};
    }
    options = options || {};
    const cb = typeof callback === 'function' ? callback : () => {};

    (async () => {
      if (typeof url !== 'string' || !/^https?:\/\//i.test(url)) {
        throw Object.assign(new Error(`lx.request 只支持 http/https，收到: ${String(url)}`), { code: 'EBADURL' });
      }
      const method = String(options.method || 'GET').toUpperCase();
      const headers = {};
      for (const [k, v] of Object.entries(options.headers || {})) {
        if (v !== undefined && v !== null) headers[k] = String(v);
      }

      let body;
      if (options.form && typeof options.form === 'object') {
        const usp = new URLSearchParams();
        for (const [k, v] of Object.entries(options.form)) {
          if (v === undefined || v === null) continue;
          usp.append(k, typeof v === 'object' ? JSON.stringify(v) : String(v));
        }
        body = usp.toString();
        if (!hasHeader(headers, 'content-type')) headers['content-type'] = 'application/x-www-form-urlencoded';
      } else if (options.formData && typeof options.formData === 'object') {
        const mp = buildMultipart(options.formData);
        body = mp.body;
        if (!hasHeader(headers, 'content-type')) headers['content-type'] = mp.contentType;
      } else if (options.body !== undefined && options.body !== null) {
        if (isBuf(options.body)) body = toBuf(options.body);
        else if (typeof options.body === 'string') body = options.body;
        else body = JSON.stringify(options.body);
      }

      const timeoutMs = Number(options.timeout) > 0 ? Number(options.timeout) : 0;
      const signal = timeoutMs > 0 ? AbortSignal.timeout(timeoutMs) : undefined;
      const started = Date.now();
      const res = await fetch(url, { method, headers, body, signal, redirect: options.redirect || 'follow' });
      const ab = await res.arrayBuffer();
      const raw = Buffer.from(ab);
      const resp = {
        statusCode: res.status,
        headers: Object.fromEntries(res.headers.entries()),
        body: raw.toString('utf8'),
        raw,
      };
      noteReq(`[${instanceName}] lx.request ${method} ${url} -> ${res.status} ${raw.length}B ${Date.now() - started}ms`);
      cb(null, resp);
    })().catch((err) => {
      const e = new Error(normalizeNetErr(err, options.timeout));
      e.name = (err && err.name) || 'Error';
      noteReq(`[${instanceName}] lx.request 失败 ${String(url)}: ${e.message}`);
      try {
        cb(e);
      } catch (cbErr) {
        log(`[${instanceName}] lx.request 回调自身抛错: ${errText(cbErr)}`);
      }
    });
  };
}

// ─────────────────────────────────────────────────────────── lx.utils

function aesRun(dir, data, mode, key, iv, padding) {
  const m = String(mode).toLowerCase();
  const k = toBuf(key);
  const ivBuf = iv === undefined || iv === null || iv === '' ? null : toBuf(iv);
  if (m.endsWith('-ecb')) {
    // ECB 必须无 IV
    const c = dir === 'enc' ? crypto.createCipheriv(m, k, null) : crypto.createDecipheriv(m, k, null);
    if (padding === 'none' || padding === 'raw' || padding === false) c.setAutoPadding(false);
    return Buffer.concat([c.update(toBuf(data)), c.final()]);
  }
  if (!ivBuf) throw new Error(`${m} 需要 iv`);
  const c = dir === 'enc' ? crypto.createCipheriv(m, k, ivBuf) : crypto.createDecipheriv(m, k, ivBuf);
  if (padding === 'none' || padding === 'raw' || padding === false) c.setAutoPadding(false);
  return Buffer.concat([c.update(toBuf(data)), c.final()]);
}

function makeUtils() {
  return {
    buffer: {
      from: (...args) => Buffer.from(...args),
      fromArrayBuffer: (ab) => Buffer.from(ab),
      toArrayBuffer: (b) => {
        const buf = toBuf(b);
        return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
      },
      concat: (list, len) => Buffer.concat(list.map(toBuf), len),
      isBuffer: (b) => Buffer.isBuffer(b),
      // 洛雪官方源（网易云/QQ 等）大量用 utils.buffer.bufToString 解响应体，
      // 缺了它整份脚本第一句就抛 "bufToString is not a function"，等于该源全废。
      bufToString: (b, encoding) => {
        if (b == null) return '';
        const enc = encoding || 'utf8';
        if (typeof b === 'string') return b;
        if (Buffer.isBuffer(b)) return b.toString(enc);
        if (b instanceof ArrayBuffer) return Buffer.from(b).toString(enc);
        if (ArrayBuffer.isView(b)) return Buffer.from(b.buffer, b.byteOffset, b.byteLength).toString(enc);
        return Buffer.from(b).toString(enc);
      },
    },
    crypto: {
      md5: (data) => crypto.createHash('md5').update(toBuf(data)).digest('hex'),
      randomBytes: (size) => crypto.randomBytes(Number(size) || 0),
      aesEncrypt: (data, mode, key, iv, padding) => aesRun('enc', data, mode, key, iv, padding),
      aesDecrypt: (data, mode, key, iv, padding) => aesRun('dec', data, mode, key, iv, padding),
      rsaEncrypt: (data, key) =>
        crypto.publicEncrypt(
          { key: typeof key === 'string' ? key : toBuf(key).toString('utf8'), padding: crypto.constants.RSA_PKCS1_PADDING },
          toBuf(data),
        ),
    },
    zlib: {
      // LX 中这两个是 Promise<Buffer>，真实源脚本都以 await / .then 使用
      inflate: async (data) => {
        const b = toBuf(data);
        try {
          return zlib.inflateSync(b);
        } catch (e1) {
          try {
            return zlib.inflateRawSync(b);
          } catch (e2) {
            try {
              return zlib.gunzipSync(b);
            } catch (e3) {
              throw new Error(`inflate 失败: ${errText(e1)} / raw: ${errText(e2)} / gzip: ${errText(e3)}`);
            }
          }
        }
      },
      deflate: async (data) => zlib.deflateSync(toBuf(data)),
      inflateSync: (data) => zlib.inflateSync(toBuf(data)),
      deflateSync: (data) => zlib.deflateSync(toBuf(data)),
    },
  };
}

// ─────────────────────────────────────────────────────────── 脚本实例

function makeScriptConsole(tag) {
  const fmt = (args) =>
    args
      .map((a) => {
        if (typeof a === 'string') return a;
        if (isBuf(a)) return `<Buffer ${a.length}B>`;
        try {
          return JSON.stringify(a);
        } catch {
          return String(a);
        }
      })
      .join(' ');
  const mk = (level) => (...args) => log(`[${tag}][${level}] ${fmt(args)}`);
  // group/table/count/time 这些不产生有效信息，但少了它们脚本会直接抛 TypeError：
  // 实测「全豆要」源就因为缺 console.group 整份脚本加载失败。
  const noop = () => {};
  return {
    log: mk('log'),
    info: mk('info'),
    warn: mk('warn'),
    error: mk('error'),
    debug: mk('debug'),
    trace: mk('trace'),
    group: mk('group'),
    groupCollapsed: mk('group'),
    groupEnd: noop,
    table: (...args) => log(`[${tag}][table] ${fmt(args)}`),
    dir: (...args) => log(`[${tag}][dir] ${fmt(args)}`),
    count: noop,
    countReset: noop,
    time: noop,
    timeEnd: noop,
    timeLog: noop,
    assert: (cond, ...args) => {
      if (!cond) log(`[${tag}][assert] ${fmt(args)}`);
    },
  };
}

async function loadInstance({
  scriptPath,
  sourceText,
  name,
  initTimeout = DEFAULT_INIT_TIMEOUT,
  requestTimeout = DEFAULT_REQUEST_TIMEOUT,
}) {
  // 两种加载方式：
  //   1) sourceText 直传（--serve 用）：宿主进程完全不需要文件系统权限，
  //      这是配合 node --permission 的关键——逃出 vm 也读不到任何文件；
  //   2) scriptPath（CLI 一次性调用用）：从磁盘读。
  let abs;
  let code;
  let mtimeMs = 0;
  let size = 0;
  if (typeof sourceText === 'string') {
    abs = `inline://${name || 'script'}`;
    code = sourceText;
    size = Buffer.byteLength(code, 'utf8');
  } else {
    abs = path.resolve(scriptPath);
    let stat;
    try {
      stat = await fsp.stat(abs);
    } catch (e) {
      throw Object.assign(new Error(`脚本不存在或不可读: ${abs} (${errText(e)})`), { stage: 'init' });
    }
    code = await fsp.readFile(abs, 'utf8');
    mtimeMs = stat.mtimeMs;
    size = stat.size;
  }
  const meta = parseHeaderMeta(code);
  const tag = typeof sourceText === 'string' ? String(name || 'script') : path.basename(abs);

  const handlers = new Map(); // eventName -> [fn]
  let sources = null;
  let openDevTools = false;
  let initSettled = false;
  let resolveInit;
  let rejectInit;
  const initPromise = new Promise((res, rej) => {
    resolveInit = res;
    rejectInit = rej;
  });

  const lx = {
    version: LX_VERSION,
    env: 'desktop',
    currentScriptInfo: {
      name: meta.name,
      description: meta.description,
      version: meta.version,
      author: meta.author,
      homepage: meta.homepage,
      rawScript: code,
      scriptPath: abs,
    },
    EVENT_NAMES,
    on(name, handler) {
      if (typeof name !== 'string' || typeof handler !== 'function') return;
      if (!handlers.has(name)) handlers.set(name, []);
      handlers.get(name).push(handler);
    },
    off(name, handler) {
      const list = handlers.get(name);
      if (!list) return;
      const i = list.indexOf(handler);
      if (i > -1) list.splice(i, 1);
    },
    send(name, data) {
      if (name === EVENT_NAMES.inited) {
        if (initSettled) return;
        initSettled = true;
        const payload = data && typeof data === 'object' ? data : {};
        sources = payload.sources && typeof payload.sources === 'object' ? payload.sources : {};
        openDevTools = !!payload.openDevTools;
        resolveInit({ sources, openDevTools });
        return;
      }
      if (name === EVENT_NAMES.updateAlert) {
        log(`[${tag}][updateAlert] ${JSON.stringify(toJsonSafe(data))}`);
        return;
      }
      // 脚本主动 send 其它事件：记录下来即可
      log(`[${tag}][send:${name}] ${JSON.stringify(toJsonSafe(data))}`);
    },
    request: makeLxRequest(tag),
    utils: makeUtils(),
  };

  // 用无原型对象做全局：否则 `globalThis.constructor` 就是宿主 Object，
  // 顺着它一步就能拿到宿主的 Function。
  const sandbox = Object.assign(Object.create(null), {
    console: makeScriptConsole(tag),
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    setImmediate,
    queueMicrotask,
    URL,
    URLSearchParams,
    TextEncoder,
    TextDecoder,
    Buffer,
    atob,
    btoa,
    performance,
    lx,
  });
  // 注意：vm 不是安全边界（Node 官方文档明说）。真正的边界在进程层——
  // lx.go 用 --permission 拉起宿主，脚本即便逃出 vm 也读不了文件、起不了子进程。
  // 这里做的是第二层：关掉 context 内的 eval/new Function，并把宿主函数包一层，
  // 掐断 `fn.constructor("return process")()` 这条最省事的逃逸链。
  for (const k of ['console', 'lx']) {
    sandbox[k] = hardenObject(sandbox[k]);
  }
  for (const k of ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'setImmediate', 'queueMicrotask', 'atob', 'btoa', 'Buffer']) {
    sandbox[k] = harden(sandbox[k]);
  }
  sandbox.globalThis = sandbox;

  const context = vm.createContext(sandbox, {
    name: `lx:${tag}`,
    codeGeneration: { strings: false, wasm: false },
  });

  let syncErr = null;
  try {
    const script = new vm.Script(code, { filename: abs, displayErrors: true });
    script.runInContext(context, { timeout: Math.max(1000, Number(initTimeout) || DEFAULT_INIT_TIMEOUT) });
  } catch (e) {
    syncErr = e;
  }
  if (syncErr) {
    throw Object.assign(new Error(`脚本执行失败: ${errText(syncErr)}`), { stage: 'init', cause: syncErr });
  }

  let timer;
  const timeoutErr = new Promise((_, rej) => {
    timer = setTimeout(() => {
      rej(Object.assign(new Error(`脚本 ${Math.round(initTimeout)}ms 内未发送 inited 事件`), { stage: 'init' }));
    }, Math.max(1, Number(initTimeout) || DEFAULT_INIT_TIMEOUT));
  });
  try {
    await Promise.race([initPromise, timeoutErr]);
  } catch (e) {
    throw Object.assign(e, { stage: 'init' });
  } finally {
    clearTimeout(timer);
  }

  // 规范化 sources
  const normSources = {};
  for (const [k, v] of Object.entries(sources || {})) {
    if (!SOURCE_KEYS.includes(k)) {
      log(`[${tag}] 忽略未知 source key: ${k}（仅支持 ${SOURCE_KEYS.join('/')}）`);
      continue;
    }
    if (!v || typeof v !== 'object') continue;
    const actions = Array.isArray(v.actions) ? v.actions.filter((a) => ACTIONS.includes(a)) : [];
    const qualitys = Array.isArray(v.qualitys) ? v.qualitys.filter((q) => QUALITYS.includes(q)) : [];
    normSources[k] = {
      name: typeof v.name === 'string' && v.name ? v.name : k,
      actions: k === 'local' ? actions : actions.filter((a) => a === 'musicUrl' || a === 'lyric' || a === 'pic'),
      qualitys: k === 'local' ? [] : qualitys,
    };
  }

  const instance = {
    scriptPath: abs,
    mtimeMs,
    size,
    meta,
    openDevTools,
    sources: normSources,
    rawSources: sources,
    handlers,
    context,
    syncTimeout: Number(requestTimeout) || DEFAULT_REQUEST_TIMEOUT,
    chain: Promise.resolve(),

    allowedActions(source) {
      const s = normSources[source];
      if (!s) return null;
      return s.actions;
    },

    async invoke({ source, action = 'musicUrl', quality = null, info = {} }) {
      const src = normSources[source];
      if (!src) {
        throw Object.assign(
          new Error(`未知 source: ${source}；脚本声明的源为: ${Object.keys(normSources).join(', ') || '(无)'}`),
          { stage: 'request' },
        );
      }
      if (!ACTIONS.includes(action)) {
        throw Object.assign(new Error(`未知 action: ${action}（支持 ${ACTIONS.join('/')}）`), { stage: 'request' });
      }
      if (!src.actions.includes(action)) {
        throw Object.assign(new Error(`源 ${source} 未声明 action=${action}（已声明: ${src.actions.join(', ') || '无'}）`), {
          stage: 'request',
        });
      }
      if (action === 'musicUrl' && quality && src.qualitys.length && !src.qualitys.includes(quality)) {
        log(`[${tag}] 警告: 源 ${source} 未声明音质 ${quality}，仍按 ${quality} 传递`);
      }

      const list = handlers.get(EVENT_NAMES.request) || [];
      if (!list.length) {
        throw Object.assign(new Error('脚本未注册 lx.EVENT_NAMES.request 处理函数'), { stage: 'request' });
      }

      // Rust 侧（resolve.rs）按 LX 协议传的已经是包好的 `{ type, musicInfo }`；
      // 旧调用方 / 测试也有直接传裸 MusicInfo 的。两种都接住：已经有 musicInfo 就剥一层，
      // 否则把 info 自己当作 musicInfo。若原样再包一层，脚本读到的 musicInfo.hash /
      // songmid / id 全是 undefined，所有源都会报「缺少歌曲ID」。
      const raw = info && typeof info === 'object' ? info : {};
      const musicInfo =
        raw.musicInfo && typeof raw.musicInfo === 'object' ? raw.musicInfo : raw;
      const lxInfo =
        action === 'musicUrl'
          ? { type: quality || raw.type || null, musicInfo }
          : { musicInfo };

      const data = { source, action, info: lxInfo };
      let result;
      try {
        // 在 vm context 内调用 handler：脚本里的同步死循环会被 timeout 打断，不会挂死宿主
        context.__lx_handler = list[0];
        context.__lx_payload = data;
        result = await vm.runInContext('__lx_handler(__lx_payload)', context, {
          timeout: Math.max(1000, Number(instance.syncTimeout) || DEFAULT_REQUEST_TIMEOUT),
          filename: `${tag}#request`,
          displayErrors: true,
        });
      } catch (e) {
        const msg = /timed out/i.test(errText(e))
          ? `脚本 handler 同步执行超时（${instance.syncTimeout}ms）`
          : errText(e);
        throw Object.assign(new Error(msg), { stage: 'request', cause: e });
      } finally {
        delete context.__lx_handler;
        delete context.__lx_payload;
      }

      if (action === 'musicUrl' || action === 'pic') {
        if (result && typeof result === 'object' && typeof result.url === 'string') result = result.url;
        if (typeof result !== 'string' || !result) {
          throw Object.assign(new Error(`action=${action} 返回了空/非字符串结果: ${JSON.stringify(toJsonSafe(result))}`), {
            stage: 'request',
          });
        }
      } else if (action === 'lyric') {
        if (result && typeof result === 'object' && typeof result.lyric !== 'string') {
          log(`[${tag}] 警告: lyric 结果缺少 lyric 字段`);
        }
      }
      return result;
    },
  };
  return instance;
}

function withTimeout(promise, ms, label) {
  if (!ms || ms <= 0) return promise;
  let timer;
  const guard = new Promise((_, rej) => {
    timer = setTimeout(() => rej(Object.assign(new Error(`${label || '调用'}超时（${ms}ms）`), { stage: 'request' })), ms);
  });
  return Promise.race([promise, guard]).finally(() => clearTimeout(timer));
}

// ─────────────────────────────────────────────────────────── CLI

function usage() {
  return [
    'lxhost —— LX Music 自定义源宿主 PoC',
    '',
    '  node host.mjs --script <path> --list',
    '  node host.mjs --script <path> --source tx --action musicUrl --quality 320k --info \'{"name":"x"}\'',
    '  node host.mjs --script <path> --source tx --action lyric --info \'{"name":"x"}\'',
    '  node host.mjs --script <path> --source tx --action musicUrl --info-file info.json',
    '  node host.mjs --serve [--port 53110] [--host 127.0.0.1]',
    '',
    '选项：--init-timeout 10000  --request-timeout 30000  --info-file <json文件>',
  ].join('\n');
}

async function runCli(args) {
  const scriptPath = args.script;
  if (typeof scriptPath !== 'string') {
    emit({ ok: false, stage: 'args', error: '缺少 --script <path>' });
    return 2;
  }
  const initTimeout = Number(args['init-timeout']) || DEFAULT_INIT_TIMEOUT;
  const requestTimeout = Number(args['request-timeout']) || DEFAULT_REQUEST_TIMEOUT;

  let inst;
  try {
    inst = await loadInstance({ scriptPath, initTimeout, requestTimeout });
  } catch (e) {
    emit({ ok: false, stage: 'init', error: errText(e), script: path.resolve(scriptPath) });
    return 1;
  }

  if (args.list) {
    emit({
      ok: true,
      stage: 'list',
      host: HOST_VERSION,
      lxVersion: LX_VERSION,
      script: inst.scriptPath,
      meta: inst.meta,
      openDevTools: inst.openDevTools,
      sources: inst.sources,
    });
    return 0;
  }

  const action = typeof args.action === 'string' ? args.action : 'musicUrl';
  if (!ACTIONS.includes(action)) {
    emit({ ok: false, stage: 'args', error: `--action 只支持 ${ACTIONS.join('/')}` });
    return 2;
  }
  const source = typeof args.source === 'string' ? args.source : Object.keys(inst.sources)[0];
  const quality = typeof args.quality === 'string' ? args.quality : null;

  let info = {};
  let infoRaw = null;
  if (typeof args['info-file'] === 'string' && args['info-file']) {
    try {
      infoRaw = await fsp.readFile(path.resolve(args['info-file']), 'utf8');
    } catch (e) {
      emit({ ok: false, stage: 'args', error: `--info-file 读取失败: ${errText(e)}` });
      return 2;
    }
  } else if (typeof args.info === 'string' && args.info) {
    infoRaw = args.info;
  }
  if (infoRaw) {
    try {
      info = JSON.parse(infoRaw.replace(/^\uFEFF/, ''));
    } catch (e) {
      emit({ ok: false, stage: 'args', error: `--info/--info-file 不是合法 JSON: ${errText(e)}` });
      return 2;
    }
  }

  try {
    const result = await withTimeout(inst.invoke({ source, action, quality, info }), requestTimeout, 'request');
    emit({ ok: true, stage: 'request', source, action, quality, result: toJsonSafe(result) });
    return 0;
  } catch (e) {
    emit({
      ok: false,
      stage: e.stage || 'request',
      error: errText(e),
      source: source || null,
      action,
      quality: quality || null,
    });
    return 1;
  }
}

// ─────────────────────────────────────────────────────────── --serve

function readBody(req, limit = 4 * 1024 * 1024) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    req.on('data', (c) => {
      size += c.length;
      if (size > limit) {
        reject(new Error('请求体过大'));
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

function sendJson(res, code, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(code, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': Buffer.byteLength(body),
  });
  res.end(body);
}

async function startServe(args) {
  // --port 0 表示让系统分配空闲端口：容器/NAS 上 53110 可能被占，
  // 不要用 `Number(args.port) || DEFAULT_PORT`（0 会被当成假值）。
  const portArg = args.port === undefined ? DEFAULT_PORT : Number(args.port);
  const port = Number.isInteger(portArg) && portArg >= 0 && portArg < 65536 ? portArg : DEFAULT_PORT;
  const host = typeof args.host === 'string' ? args.host : DEFAULT_HOST;
  const initTimeout = Number(args['init-timeout']) || DEFAULT_INIT_TIMEOUT;
  const requestTimeout = Number(args['request-timeout']) || DEFAULT_REQUEST_TIMEOUT;
  // 实际绑定到的端口（--port 0 时由系统分配，listen 之后才知道）
  let boundPort = port;

  /** @type {Map<string, {inst:any}>} */
  const cache = new Map();
  const pending = new Map();

  // getInstance 支持两种来源：源码直传（sourceText）与磁盘路径（scriptPath）。
  // 源码直传时缓存键用内容哈希，脚本一改就是新实例。
  async function getInstance({ scriptPath, sourceText, name }) {
    let key;
    let stamp = 0;
    let size = 0;
    if (typeof sourceText === 'string') {
      key = 'src:' + crypto.createHash('sha256').update(sourceText).digest('hex');
      size = Buffer.byteLength(sourceText, 'utf8');
    } else {
      key = path.resolve(scriptPath);
      let st;
      try {
        st = await fsp.stat(key);
      } catch (e) {
        throw Object.assign(new Error(`脚本不存在或不可读: ${key} (${errText(e)})`), { stage: 'init' });
      }
      stamp = st.mtimeMs;
      size = st.size;
    }
    const hit = cache.get(key);
    if (hit && hit.mtimeMs === stamp && hit.size === size) return hit.inst;
    if (pending.has(key)) return pending.get(key);

    const p = (async () => {
      const inst = await loadInstance({ scriptPath, sourceText, name, initTimeout, requestTimeout });
      cache.set(key, { mtimeMs: inst.mtimeMs, size: inst.size, inst });
      log(`已加载脚本 ${inst.scriptPath}，源: ${Object.keys(inst.sources).join(', ') || '(无)'}`);
      return inst;
    })();
    pending.set(key, p);
    try {
      return await p;
    } finally {
      pending.delete(key);
    }
  }

  const server = http.createServer(async (req, res) => {
    const started = Date.now();
    const url = new URL(req.url || '/', `http://${host}:${boundPort}`);
    try {
      if (req.method === 'GET' && (url.pathname === '/health' || url.pathname === '/')) {
        return sendJson(res, 200, {
          ok: true,
          stage: 'health',
          host: HOST_VERSION,
          lxVersion: LX_VERSION,
          cached: [...cache.keys()],
        });
      }

      if (req.method === 'GET' && url.pathname === '/list') {
        const script = url.searchParams.get('script');
        const src = url.searchParams.get('code');
        if (!script && !src) {
          return sendJson(res, 400, { ok: false, stage: 'args', error: '缺少 script 或 code 查询参数' });
        }
        const inst = src
          ? await getInstance({
              sourceText: Buffer.from(src, 'base64').toString('utf8'),
              name: url.searchParams.get('name') || 'inline',
            })
          : await getInstance({ scriptPath: script });
        return sendJson(res, 200, {
          ok: true,
          stage: 'list',
          script: inst.scriptPath,
          meta: inst.meta,
          sources: inst.sources,
        });
      }

      if (req.method === 'POST' && url.pathname === '/invoke') {
        const raw = await readBody(req);
        let body;
        try {
          body = JSON.parse(raw || '{}');
        } catch (e) {
          return sendJson(res, 400, { ok: false, stage: 'args', error: `body 不是合法 JSON: ${errText(e)}` });
        }
        const script = body.script;
        // 注意：body.source 是音乐源（tx/wy…），脚本源码走 body.code，别混用。
        const src = typeof body.code === 'string' && body.code ? body.code : '';
        if (!src && (typeof script !== 'string' || !script)) {
          return sendJson(res, 400, { ok: false, stage: 'args', error: '缺少 script（脚本绝对路径）或 code（源码 base64）' });
        }
        const action = typeof body.action === 'string' && body.action ? body.action : 'musicUrl';
        if (!ACTIONS.includes(action)) {
          return sendJson(res, 400, { ok: false, stage: 'args', error: `action 只支持 ${ACTIONS.join('/')}` });
        }
        const inst = src
          ? await getInstance({ sourceText: Buffer.from(src, 'base64').toString('utf8'), name: body.name || 'inline' })
          : await getInstance({ scriptPath: script });
        const source = typeof body.source === 'string' && body.source ? body.source : Object.keys(inst.sources)[0];
        const quality = typeof body.quality === 'string' ? body.quality : null;
        const info = body.info && typeof body.info === 'object' ? body.info : {};

        // 同一实例串行，避免脚本内部共享状态竞态。
        // 整段放进 reqLog.run，让脚本内部发出的 lx.request 日志落到本次调用的缓冲里。
        const buf = [];
        let result;
        try {
          result = await reqLog.run(buf, () => {
            const run = inst.chain.then(() => inst.invoke({ source, action, quality, info }));
            inst.chain = run.catch(() => {});
            return withTimeout(run, Number(body.timeout) > 0 ? Number(body.timeout) : requestTimeout, 'request');
          });
        } catch (e) {
          flushReq(buf); // 失败时把这次调用打过的请求全打出来，方便定位是哪个镜像挂了
          throw e;
        }

        log(`/invoke ${path.basename(inst.scriptPath)} ${source}/${action} ok ${Date.now() - started}ms`);
        return sendJson(res, 200, { ok: true, stage: 'request', source, action, quality, result: toJsonSafe(result) });
      }

      sendJson(res, 404, { ok: false, stage: 'args', error: `未知路由 ${req.method} ${url.pathname}` });
    } catch (e) {
      log(`请求失败: ${errText(e)}`);
      const stage = e.stage || 'request';
      const code = stage === 'args' ? 400 : 200;
      sendJson(res, code, { ok: false, stage, error: errText(e) });
    }
  });

  server.on('clientError', (err, socket) => {
    try {
      socket.end('HTTP/1.1 400 Bad Request\r\n\r\n');
    } catch {}
  });

  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, host, resolve);
  });

  const addr = server.address();
  boundPort = addr && typeof addr === 'object' ? addr.port : port;
  emit({ ok: true, stage: 'serve', host: HOST_VERSION, lxVersion: LX_VERSION, listen: `http://${host}:${boundPort}`, pid: process.pid });
  log(`监听 http://${host}:${boundPort}  (POST /invoke, GET /list?script=, GET /health)`);

  const shutdown = () => {
    log('收到退出信号，关闭服务');
    server.close(() => process.exit(0));
    setTimeout(() => process.exit(0), 1500).unref?.();
  };
  process.on('SIGINT', shutdown);
  process.on('SIGTERM', shutdown);
  return 0;
}

// ─────────────────────────────────────────────────────────── main

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help || args.h) {
    process.stdout.write(usage() + '\n');
    return 0;
  }
  if (args.version) {
    emit({ ok: true, host: HOST_VERSION, lxVersion: LX_VERSION, node: process.version });
    return 0;
  }
  if (args.serve) return startServe(args);
  cliMode = true;
  return runCli(args);
}

// CLI 模式下必须主动退出：源脚本常留 version.json 轮询、定时器、keep-alive 连接，
// 事件循环永远不空，进程会一直挂着。Go 侧等的是「进程退出」，于是「校验其实成功了，
// 却一直等到超时」——用户看到的就是「添加不进去」。结果已经在 stdout 里，flush 后直接退。
let cliMode = false;

main()
  .then((code) => {
    const rc = typeof code === 'number' ? code : 0;
    if (cliMode) {
      process.exitCode = rc;
      process.stdout.write('', () => process.exit(rc));
      setTimeout(() => process.exit(rc), 300).unref?.();
      return;
    }
    if (rc !== 0) process.exitCode = rc;
  })
  .catch((e) => {
    const stage = e && e.stage ? e.stage : 'init';
    emit({ ok: false, stage, error: errText(e) });
    process.exitCode = 1;
  });

// 防御：脚本里的未捕获异常不得打崩宿主
process.on('unhandledRejection', (e) => log('未处理的 Promise 拒绝:', errText(e)));
process.on('uncaughtException', (e) => log('未捕获异常:', errText(e)));
