// 前端单测的公共桩：用 node:vm 把 web/js/*.js 这类「经典脚本 + IIFE」跑起来。
//
// 仓库至今零 npm 依赖，也不打算为了几个单测引 jsdom：这些模块真正被测的是
// 纯函数与状态机，DOM 只需要一个「点不动但也不炸」的桩。
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const jsDir = path.join(here, '..', 'js');

// 万能桩：任何未定义的属性/方法都返回自身，调用返回自身。
// 目的是让模块顶层的 DOM 探测（matchMedia、$('#view')、addEventListener…）
// 在 node 里不至于抛异常。
export function stub(name = 'stub') {
  const target = function () {};
  target.__name = name;
  return new Proxy(target, {
    get(t, k) {
      if (k === Symbol.toPrimitive) return () => '';
      if (k === 'then') return undefined; // 别让 await 把桩当成 thenable
      if (k === 'length') return 0;
      if (k === 'textContent' || k === 'innerHTML' || k === 'value') return '';
      if (k === 'classList' || k === 'style' || k === 'dataset') return stub(`${name}.${String(k)}`);
      if (!(k in t)) t[k] = stub(`${name}.${String(k)}`);
      return t[k];
    },
    set(t, k, v) {
      t[k] = v;
      return true;
    },
    apply() {
      return stub(`${name}()`);
    },
  });
}

export function makeSandbox() {
  const storage = new Map();
  const localStorage = {
    getItem: (k) => (storage.has(k) ? storage.get(k) : null),
    setItem: (k, v) => storage.set(k, String(v)),
    removeItem: (k) => storage.delete(k),
    clear: () => storage.clear(),
  };
  const documentStub = stub('document');
  documentStub.querySelector = () => stub('el');
  documentStub.querySelectorAll = () => [];
  documentStub.createElement = () => stub('el');
  documentStub.getElementById = () => stub('el');
  documentStub.addEventListener = () => {};
  documentStub.documentElement = stub('html');
  documentStub.body = stub('body');

  const windowStub = stub('window');
  windowStub.document = documentStub;
  windowStub.localStorage = localStorage;
  windowStub.location = {
    href: 'http://127.0.0.1/',
    origin: 'http://127.0.0.1',
    pathname: '/',
    search: '',
    hash: '',
  };
  windowStub.navigator = { userAgent: 'node', clipboard: stub('clipboard'), language: 'zh-CN' };
  windowStub.matchMedia = () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
  });
  windowStub.requestAnimationFrame = (fn) => setTimeout(fn, 0);
  windowStub.cancelAnimationFrame = () => {};
  windowStub.addEventListener = () => {};
  windowStub.removeEventListener = () => {};
  windowStub.fetch = async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '' });
  windowStub.console = console;
  windowStub.TY = { state: {} };

  const sandbox = {
    window: windowStub,
    document: documentStub,
    localStorage,
    location: windowStub.location,
    navigator: windowStub.navigator,
    fetch: windowStub.fetch,
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    requestAnimationFrame: windowStub.requestAnimationFrame,
    matchMedia: windowStub.matchMedia,
    URL,
    URLSearchParams,
    encodeURIComponent,
    decodeURIComponent,
    JSON,
    Math,
    Date,
    Promise,
    Map,
    Set,
    Array,
    Object,
    String,
    Number,
    Boolean,
    RegExp,
    Error,
    parseInt,
    parseFloat,
    isNaN,
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  // 必须在这里 contextify：调用方拿到的就是能直接 runInContext 的 vm.Context，
  // 否则每个用例都要自己 createContext 一次（漏了就是 ERR_INVALID_ARG_TYPE）。
  vm.createContext(sandbox);
  return sandbox;
}

// loadInto 按浏览器里的顺序把脚本灌进同一个上下文：后加载的模块能拿到前一个
// 挂在 window.TY 上的东西，和真实页面一致。
export function loadInto(sandbox, file) {
  const src = fs.readFileSync(path.join(jsDir, file), 'utf8');
  vm.runInContext(src, sandbox, { filename: `web/js/${file}` });
  return sandbox.window.TY;
}
