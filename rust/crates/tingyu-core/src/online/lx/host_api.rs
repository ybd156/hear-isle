//! 宿主 API：JS 侧的前置脚本（prelude）与请求/响应协议。
//!
//! # 为什么要「一份 JS + 两个宿主」
//!
//! LX 脚本期望的运行时表面（`lx.*`、`Buffer`、定时器、`URL`）与「谁来执行 JS」
//! 是两件事。把表面抽成一份 prelude，宿主只提供 4 个原生原语：
//!
//! ```text
//! __tingyu_native.request(specJson, cb)   发一个 HTTP 请求，回调 (errJson, respJson)
//! __tingyu_native.setTimer(id, ms, repeat) 安排定时器
//! __tingyu_native.clearTimer(id)
//! __tingyu_native.send(evt, dataJson)      lx.send 事件出口
//! ```
//!
//! 这样 embedded（rquickjs）与 node（host.mjs）可以用同一套 prelude，
//! 行为不会因为后端不同而漂移；也让 prelude 能脱离 Rust 单独验证。
//!
//! # 与旧版的差别
//!
//! 旧版把 prelude 和 `vm` 沙箱写在 Node 侧，改一行要重启整个子进程才能验证。
//! 现在 prelude 是纯字符串常量，可以单测、可以拿 node 直接跑一遍。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::{HOST_VERSION, LX_VERSION};

/// LX 事件名（脚本 `lx.on` 只认这些）。
pub const EVENT_NAMES: [&str; 4] = ["inited", "request", "updateAlert", "download"];

/// **能力缺口的唯一判据**（t86 D12）。
///
/// 后端「做不到某件事」（缺 crypto/aes、缺 zlib、TextDecoder 不认某个编码…）与
/// 「脚本自己报错」（接口 403、源不存在…）是两类完全不同的失败：前者在 `auto`
/// 下应该回落 node，后者必须原样上抛、绝不能让同一个错误跑两遍。
///
/// 判据只能有**一处** —— 这个常量。任何「缺能力」的报错都必须以它开头：
/// * 进程内 prelude 的 `unsupported()` / `gapError()` 都拼它；
/// * Rust 侧用 [`is_gap`] 判断，不自己写字符串列表。
///
/// 不要用「调用方的错误文案」做判断（例如匹配 `不支持`）：脚本自己也会说
/// 「这个源不支持」，那是业务错误。
pub const GAP_MARKER: &str = "engine-gap:";

/// 给一条能力缺口错误加上标记。
pub fn gap_message(detail: impl AsRef<str>) -> String {
    format!("{GAP_MARKER}{}", detail.as_ref())
}

/// 这条错误是不是「后端缺能力」。
///
/// 先看标记（唯一判据）；再兼容 t86 之前引擎产出的旧文案 —— 那些文案只可能来自
/// 引擎自己（node 侧不产这类措辞），且已排除脚本级的「源不支持」。
pub fn is_gap(msg: &str) -> bool {
    let m = msg.to_lowercase();
    if m.contains(GAP_MARKER) {
        return true;
    }
    // 脚本自己抛的「这个源不支持」是业务错误（4a30 就抛 `source not supported`）。
    if m.contains("source not supported") || m.contains("源不支持") || m.contains("音源不支持") {
        return false;
    }
    m.contains("unsupported feature")
        || m.contains("not implemented")
        || m.contains("该特性不支持")
        || m.contains("不支持的特性")
}

/// 去掉标记后的缺口说明（日志与用户文案里用它，别把 `engine-gap:` 甩给用户）。
pub fn gap_detail(msg: &str) -> String {
    let trimmed = msg.trim();
    match trimmed.to_lowercase().strip_prefix(GAP_MARKER) {
        Some(_) => trimmed[GAP_MARKER.len()..].trim().to_string(),
        None => trimmed.to_string(),
    }
}

/// 宿主 `/invoke` 的阶段名，出错时回给前端便于定位。
pub mod stage {
    pub const SERVE: &str = "serve";
    pub const HEALTH: &str = "health";
    pub const LIST: &str = "list";
    pub const REQUEST: &str = "request";
    pub const ARGS: &str = "args";
}

/// 一次宿主调用（`/invoke` 的 body）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostRequest {
    /// 脚本绝对路径（与 `code` 二选一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// 脚本正文（base64 或原文），用于不落盘的临时试跑。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quality: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<Value>,
    /// 毫秒；0/缺省用宿主默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// 宿主调用结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostResponse {
    pub ok: bool,
    #[serde(default)]
    pub stage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// 脚本返回的原始结果（`musicUrl` 是直链字符串或 `{url}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

impl HostResponse {
    pub fn ok(stage: &str, result: Value) -> Self {
        HostResponse {
            ok: true,
            stage: stage.to_string(),
            error: String::new(),
            result: Some(result),
        }
    }

    pub fn err(stage: &str, error: impl Into<String>) -> Self {
        HostResponse {
            ok: false,
            stage: stage.to_string(),
            error: error.into(),
            result: None,
        }
    }
}

/// `/list` 的结果外壳：`{ok, stage, script, meta, sources}`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListResponse {
    pub ok: bool,
    #[serde(default)]
    pub stage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<super::types::ScriptMeta>,
    #[serde(default)]
    pub sources: std::collections::BTreeMap<String, super::types::ScriptSource>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// 生成 prelude 源码。
pub fn prelude() -> String {
    PRELUDE
        .replace("__HOST_VERSION__", HOST_VERSION)
        .replace("__LX_VERSION__", LX_VERSION)
        // 能力缺口的标记由 Rust 侧唯一常量注入，JS 里不写字面量。
        .replace("__GAP_MARKER__", GAP_MARKER)
}

/// prelude 用到的原生原语名（宿主实现、prelude 调用，两边必须一致）。
pub mod native {
    pub const OBJ: &str = "__tingyu_native";
    pub const REQUEST: &str = "request";
    pub const SET_TIMER: &str = "setTimer";
    pub const CLEAR_TIMER: &str = "clearTimer";
    pub const SEND: &str = "send";
    pub const FIRE: &str = "__tingyu_fire";
}

const PRELUDE: &str = r#"
(function (g) {
  "use strict";
  var N = g.__tingyu_native || {};
  function need(name) {
    if (typeof N[name] !== "function") {
      throw new Error("宿主缺少原生原语 " + name + "（embedded 后端未就绪）");
    }
    return N[name];
  }

  // ---------- base64 ----------
  var B64C = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  function b64enc(bytes) {
    var out = "", i;
    for (i = 0; i < bytes.length; i += 3) {
      var a = bytes[i], b = i + 1 < bytes.length ? bytes[i + 1] : 0,
          c = i + 2 < bytes.length ? bytes[i + 2] : 0;
      out += B64C.charAt(a >> 2);
      out += B64C.charAt(((a & 3) << 4) | (b >> 4));
      out += i + 1 < bytes.length ? B64C.charAt(((b & 15) << 2) | (c >> 6)) : "=";
      out += i + 2 < bytes.length ? B64C.charAt(c & 63) : "=";
    }
    return out;
  }
  function b64dec(str) {
    var clean = String(str).replace(/[^A-Za-z0-9+/=]/g, ""), out = [], i, buf = 0, bits = 0;
    for (i = 0; i < clean.length; i++) {
      var ch = clean.charAt(i);
      if (ch === "=") break;
      var v = B64C.indexOf(ch);
      if (v < 0) continue;
      buf = (buf << 6) | v; bits += 6;
      if (bits >= 8) { bits -= 8; out.push((buf >> bits) & 255); }
    }
    return new Uint8Array(out);
  }

  // ---------- utf8 ----------
  function utf8enc(str) {
    var s = String(str), out = [], i, cp;
    for (i = 0; i < s.length; i++) {
      cp = s.charCodeAt(i);
      if (cp < 0x80) { out.push(cp); }
      else if (cp < 0x800) { out.push(0xc0 | (cp >> 6), 0x80 | (cp & 63)); }
      else if (cp >= 0xd800 && cp <= 0xdbff && i + 1 < s.length) {
        var lo = s.charCodeAt(i + 1);
        var astral = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
        i++;
        out.push(0xf0 | (astral >> 18), 0x80 | ((astral >> 12) & 63),
                 0x80 | ((astral >> 6) & 63), 0x80 | (astral & 63));
      } else { out.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 63), 0x80 | (cp & 63)); }
    }
    return new Uint8Array(out);
  }
  function utf8dec(bytes) {
    var out = "", i = 0, n = bytes.length;
    while (i < n) {
      var b = bytes[i++];
      if (b < 0x80) { out += String.fromCharCode(b); continue; }
      if (b >= 0xc0 && b < 0xe0 && i < n) {
        out += String.fromCharCode(((b & 31) << 6) | (bytes[i++] & 63)); continue;
      }
      if (b >= 0xe0 && b < 0xf0 && i + 1 < n) {
        out += String.fromCharCode(((b & 15) << 12) | ((bytes[i] & 63) << 6) | (bytes[i + 1] & 63));
        i += 2; continue;
      }
      if (b >= 0xf0 && i + 2 < n) {
        var cp = ((b & 7) << 18) | ((bytes[i] & 63) << 12) | ((bytes[i + 1] & 63) << 6) | (bytes[i + 2] & 63);
        i += 3;
        cp -= 0x10000;
        out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 1023));
        continue;
      }
      out += "\ufffd";
    }
    return out;
  }

  // ---------- Buffer ----------
  function Buf(u8) {
    var b = new Uint8Array(u8);
    if (Object.setPrototypeOf) Object.setPrototypeOf(b, Buf.prototype);
    return b;
  }
  Buf.prototype = Object.create(Uint8Array.prototype);
  Buf.prototype.constructor = Buf;
  Buf.prototype.toString = function (enc, start, end) {
    var view = this.subarray(start || 0, end === undefined ? this.length : end);
    var e = String(enc || "utf8").toLowerCase();
    if (e === "utf8" || e === "utf-8") return utf8dec(view);
    if (e === "base64") return b64enc(view);
    if (e === "hex") {
      var h = "";
      for (var i = 0; i < view.length; i++) h += (view[i] < 16 ? "0" : "") + view[i].toString(16);
      return h;
    }
    if (e === "latin1" || e === "binary") {
      var s = "";
      for (var j = 0; j < view.length; j++) s += String.fromCharCode(view[j]);
      return s;
    }
    return utf8dec(view);
  };
  Buf.prototype.slice = function (a, b) { return Buf(this.subarray(a, b)); };
  Buf.from = function (v, enc) {
    if (typeof v === "string") {
      var e = String(enc || "utf8").toLowerCase();
      if (e === "base64") return Buf(b64dec(v));
      if (e === "hex") {
        var out = [];
        for (var i = 0; i + 1 < v.length; i += 2) out.push(parseInt(v.substr(i, 2), 16));
        return Buf(out);
      }
      return Buf(utf8enc(v));
    }
    if (v && typeof v.length === "number") return Buf(v);
    return Buf([]);
  };
  Buf.alloc = function (n, fill) {
    var b = new Uint8Array(n || 0);
    if (fill !== undefined) b.fill(typeof fill === "string" ? fill.charCodeAt(0) : fill);
    return Buf(b);
  };
  Buf.concat = function (list, total) {
    var arr = list || [], len = 0, i;
    for (i = 0; i < arr.length; i++) len += arr[i].length;
    var out = new Uint8Array(total === undefined ? len : total), off = 0;
    for (i = 0; i < arr.length; i++) { out.set(arr[i], off); off += arr[i].length; }
    return Buf(out);
  };
  Buf.isBuffer = function (b) { return b instanceof Buf; };
  Buf.byteLength = function (v, enc) { return Buf.from(v, enc).length; };

  // ---------- md5（脚本常用来算签名） ----------
  function md5(input) {
    var bytes = typeof input === "string" ? utf8enc(input) : Buf.from(input);
    var S = [7,12,17,22,7,12,17,22,7,12,17,22,7,12,17,22,
             5,9,14,20,5,9,14,20,5,9,14,20,5,9,14,20,
             4,11,16,23,4,11,16,23,4,11,16,23,4,11,16,23,
             6,10,15,21,6,10,15,21,6,10,15,21,6,10,15,21];
    var K = [], i;
    for (i = 0; i < 64; i++) K[i] = Math.floor(Math.abs(Math.sin(i + 1)) * 4294967296);
    var len = bytes.length, bitLen = len * 8;
    var padded = new Uint8Array((((len + 8) >> 6) + 1) * 64);
    padded.set(bytes); padded[len] = 0x80;
    var dv = new DataView(padded.buffer);
    dv.setUint32(padded.length - 8, bitLen >>> 0, true);
    dv.setUint32(padded.length - 4, Math.floor(bitLen / 4294967296), true);
    var a0 = 0x67452301, b0 = 0xefcdab89, c0 = 0x98badcfe, d0 = 0x10325476;
    for (var off = 0; off < padded.length; off += 64) {
      var M = [], j;
      for (j = 0; j < 16; j++) M[j] = dv.getUint32(off + j * 4, true);
      var A = a0, B = b0, C = c0, D = d0;
      for (j = 0; j < 64; j++) {
        var F, gg;
        if (j < 16) { F = (B & C) | (~B & D); gg = j; }
        else if (j < 32) { F = (D & B) | (~D & C); gg = (5 * j + 1) % 16; }
        else if (j < 48) { F = B ^ C ^ D; gg = (3 * j + 5) % 16; }
        else { F = C ^ (B | ~D); gg = (7 * j) % 16; }
        F = (F + A + K[j] + M[gg]) | 0;
        A = D; D = C; C = B;
        B = (B + ((F << S[j]) | (F >>> (32 - S[j])))) | 0;
      }
      a0 = (a0 + A) | 0; b0 = (b0 + B) | 0; c0 = (c0 + C) | 0; d0 = (d0 + D) | 0;
    }
    function le(v) {
      var s = "";
      for (var k = 0; k < 4; k++) s += ((v >>> (k * 8)) & 255).toString(16).padStart(2, "0");
      return s;
    }
    return le(a0) + le(b0) + le(c0) + le(d0);
  }

  function unsupported(name) {
    return function () {
      throw new Error("__GAP_MARKER__embedded 后端暂不支持 lx.utils.crypto." + name +
                      "（auto 后端会回落 node；embedded 后端请改用其它加密路径）");
    };
  }
  function randomBytes(n) {
    var out = new Uint8Array(n || 0), seed = (Date.now() ^ (Math.random() * 4294967296)) >>> 0;
    for (var i = 0; i < out.length; i++) {
      seed = (seed * 1664525 + 1013904223) >>> 0;
      out[i] = seed & 255;
    }
    return Buf(out);
  }

  // ---------- 定时器 ----------
  var timers = {}, seq = 1;
  function addTimer(fn, ms, repeat) {
    var id = seq++;
    timers[id] = { fn: fn, repeat: !!repeat };
    need("setTimer")(id, ms || 0, !!repeat);
    return id;
  }
  function clearTimer(id) {
    if (timers[id]) { delete timers[id]; need("clearTimer")(id); }
  }
  g.__tingyu_fire = function (id) {
    var t = timers[id];
    if (!t) return;
    if (!t.repeat) delete timers[id];
    try { t.fn(); } catch (e) { logLine("error", "定时器回调异常：" + e); }
  };
  g.setTimeout = function (fn, ms) { return addTimer(fn, ms, false); };
  g.setInterval = function (fn, ms) { return addTimer(fn, ms, true); };
  g.clearTimeout = clearTimer;
  g.clearInterval = clearTimer;
  g.setImmediate = function (fn) { return addTimer(fn, 0, false); };
  g.queueMicrotask = function (fn) { return addTimer(fn, 0, false); };

  // ---------- 日志 ----------
  function logLine(level, text) {
    try {
      if (typeof N.log === "function") N.log(level, text);
      else if (g.console && g.console.log) g.console.log("[" + level + "] " + text);
    } catch (e) { /* 日志失败不能影响脚本 */ }
  }
  function mkConsole(level) {
    return function () {
      var parts = [], i;
      for (i = 0; i < arguments.length; i++) {
        var v = arguments[i];
        parts.push(typeof v === "string" ? v : safeJson(v));
      }
      logLine(level, parts.join(" "));
    };
  }
  function safeJson(v) { try { return JSON.stringify(v); } catch (e) { return String(v); } }
  g.console = { log: mkConsole("log"), info: mkConsole("info"), warn: mkConsole("warn"),
                error: mkConsole("error"), debug: mkConsole("debug") };

  // ---------- 编解码器 ----------
  g.Buffer = Buf;
  g.atob = function (s) { return utf8dec(b64dec(s)); };
  g.btoa = function (s) { return b64enc(utf8enc(s)); };
  g.TextEncoder = function () {};
  g.TextEncoder.prototype.encode = function (s) { return utf8enc(s); };
  g.TextDecoder = function () {};
  g.TextDecoder.prototype.decode = function (b) { return utf8dec(b || new Uint8Array(0)); };
  g.performance = { now: function () { return Date.now(); } };

  // ---------- URL ----------
  function URLSearchParams(init) {
    this._p = [];
    if (typeof init === "string") {
      var q = init.charAt(0) === "?" ? init.slice(1) : init;
      if (q) {
        var parts = q.split("&");
        for (var i = 0; i < parts.length; i++) {
          if (!parts[i]) continue;
          var kv = parts[i].split("=");
          this._p.push([dec(kv[0]), dec(kv.slice(1).join("="))]);
        }
      }
    } else if (init && typeof init === "object") {
      for (var k in init) if (Object.prototype.hasOwnProperty.call(init, k)) this._p.push([k, String(init[k])]);
    }
  }
  function enc(s) { return encodeURIComponent(String(s)).replace(/%20/g, "+"); }
  function dec(s) { try { return decodeURIComponent(String(s).replace(/\+/g, " ")); } catch (e) { return String(s); } }
  URLSearchParams.prototype.get = function (k) {
    for (var i = 0; i < this._p.length; i++) if (this._p[i][0] === k) return this._p[i][1];
    return null;
  };
  URLSearchParams.prototype.getAll = function (k) {
    var out = [];
    for (var i = 0; i < this._p.length; i++) if (this._p[i][0] === k) out.push(this._p[i][1]);
    return out;
  };
  URLSearchParams.prototype.has = function (k) { return this.get(k) !== null; };
  URLSearchParams.prototype.append = function (k, v) { this._p.push([String(k), String(v)]); };
  URLSearchParams.prototype.set = function (k, v) {
    var hit = false, out = [];
    for (var i = 0; i < this._p.length; i++) {
      if (this._p[i][0] === k) { if (!hit) { out.push([k, String(v)]); hit = true; } }
      else out.push(this._p[i]);
    }
    if (!hit) out.push([k, String(v)]);
    this._p = out;
  };
  URLSearchParams.prototype.delete = function (k) {
    var out = [];
    for (var i = 0; i < this._p.length; i++) if (this._p[i][0] !== k) out.push(this._p[i]);
    this._p = out;
  };
  URLSearchParams.prototype.forEach = function (fn) {
    for (var i = 0; i < this._p.length; i++) fn(this._p[i][1], this._p[i][0], this);
  };
  URLSearchParams.prototype.toString = function () {
    var parts = [];
    for (var i = 0; i < this._p.length; i++) parts.push(enc(this._p[i][0]) + "=" + enc(this._p[i][1]));
    return parts.join("&");
  };
  g.URLSearchParams = URLSearchParams;

  function URL(u, base) {
    var raw = String(u);
    var m = raw.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:)?\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/);
    if (!m && base) {
      var b = typeof base === "string" ? new URL(base) : base;
      raw = b.origin + (raw.charAt(0) === "/" ? "" : "/") + raw;
      m = raw.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:)?\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/);
    }
    if (!m) throw new Error("Invalid URL: " + u);
    this.protocol = (m[1] || "http:") ;
    this.host = m[2] || "";
    var hp = this.host.split(":");
    this.hostname = hp[0] || "";
    this.port = hp.length > 1 ? hp[1] : "";
    this.pathname = m[3] || "/";
    this.search = m[4] || "";
    this.hash = m[5] || "";
    this.origin = this.protocol + "//" + this.host;
    this.searchParams = new URLSearchParams(this.search);
    this.href = this.origin + this.pathname + this.search + this.hash;
  }
  URL.prototype.toString = function () { return this.href; };
  g.URL = URL;

  // ---------- lx ----------
  var handlers = {};
  var scriptInfo = {};
  try { scriptInfo = typeof N.info === "function" ? (N.info() || {}) : {}; } catch (e) { scriptInfo = {}; }

  function on(evt, fn) {
    if (typeof fn !== "function") return;
    if (!handlers[evt]) handlers[evt] = [];
    handlers[evt].push(fn);
  }
  function off(evt, fn) {
    if (!handlers[evt]) return;
    if (!fn) { handlers[evt] = []; return; }
    var out = [];
    for (var i = 0; i < handlers[evt].length; i++) if (handlers[evt][i] !== fn) out.push(handlers[evt][i]);
    handlers[evt] = out;
  }
  function emit(evt, data) {
    var list = handlers[evt] || [];
    for (var i = 0; i < list.length; i++) {
      try { list[i](data); } catch (e) { logLine("error", "事件 " + evt + " 处理异常：" + e); }
    }
  }

  function request(url, options, callback) {
    var opts = {}, cb = callback;
    if (typeof options === "function") { cb = options; }
    else if (options) { opts = options; }
    var spec = {
      url: String(url),
      method: String(opts.method || "GET").toUpperCase(),
      headers: opts.headers || {},
      body: opts.body === undefined ? null : opts.body,
      json: opts.json === undefined ? null : opts.json,
      form: opts.form === undefined ? null : opts.form,
      formData: opts.formData === undefined ? null : opts.formData,
      timeout: opts.timeout || 0,
      redirect: opts.redirect === undefined ? null : opts.redirect
    };
    var p = new Promise(function (resolve, reject) {
      need("request")(JSON.stringify(spec), function (errJson, respJson) {
        if (errJson) {
          var e = new Error(String(errJson));
          if (cb) cb(e, null, null);
          reject(e);
          return;
        }
        var resp;
        try { resp = JSON.parse(respJson); } catch (x) { resp = { statusCode: 0, headers: {}, body: "" }; }
        if (cb) cb(null, resp, resp.body);
        resolve(resp);
      });
    });
    if (!cb) return p;
    p.catch(function () { /* 已交给回调，这里吞掉避免 unhandled */ });
    return undefined;
  }

  g.lx = {
    version: "__LX_VERSION__",
    env: "desktop",
    currentScriptInfo: scriptInfo,
    EVENT_NAMES: ["inited", "request", "updateAlert", "download"],
    on: on,
    off: off,
    send: function (evt, data) {
      need("send")(evt, safeJson(data));
    },
    request: request,
    utils: {
      buffer: {
        from: Buf.from,
        bufToString: function (b, enc) { return Buf.from(b).toString(enc || "utf8"); },
        concat: Buf.concat,
        isBuffer: Buf.isBuffer
      },
      crypto: {
        md5: md5,
        randomBytes: randomBytes,
        aesEncrypt: unsupported("aesEncrypt"),
        rsaEncrypt: unsupported("rsaEncrypt")
      },
      str2b64: function (s) { return b64enc(utf8enc(s)); },
      b64Encode: function (s) { return b64enc(utf8enc(s)); },
      b64Decode: function (s) { return utf8dec(b64dec(s)); },
      buffer2str: function (b) { return utf8dec(Buf.from(b)); }
    }
  };
  g.__tingyu_emit = emit;
  g.__tingyu_host = { version: "__HOST_VERSION__", emit: emit, handlers: handlers };
})(typeof globalThis !== "undefined" ? globalThis : this);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prelude_has_all_required_surface() {
        let js = prelude();
        for needle in [
            "g.lx = {",
            "version: \"2.0.0\"",
            "env: \"desktop\"",
            "currentScriptInfo",
            "EVENT_NAMES",
            "g.Buffer = Buf",
            "g.setTimeout",
            "g.setInterval",
            "g.clearInterval",
            "g.setImmediate",
            "g.queueMicrotask",
            "g.URL = URL",
            "g.URLSearchParams = URLSearchParams",
            "g.TextEncoder",
            "g.TextDecoder",
            "g.atob",
            "g.btoa",
            "g.performance",
            "g.console",
            "request: request",
        ] {
            assert!(js.contains(needle), "prelude 缺少 {needle}");
        }
        // 版本占位符必须都被替换掉
        assert!(!js.contains("__LX_VERSION__"));
        assert!(!js.contains("__HOST_VERSION__"));
    }

    #[test]
    fn prelude_declares_native_primitives_it_uses() {
        let js = prelude();
        for n in ["request", "setTimer", "clearTimer", "send"] {
            assert!(
                js.contains(&format!("\"{n}\"")),
                "prelude 应该通过 need(\"{n}\") 取原生原语"
            );
        }
        assert!(js.contains("__tingyu_native"));
    }

    #[test]
    fn event_names_match_prelude() {
        let js = prelude();
        for evt in EVENT_NAMES {
            assert!(js.contains(&format!("\"{evt}\"")), "事件 {evt} 未在 prelude 声明");
        }
    }

    #[test]
    fn host_request_serializes_minimal() {
        let req = HostRequest {
            script: Some("/tmp/a.js".into()),
            source: "wy".into(),
            action: "musicUrl".into(),
            quality: "flac".into(),
            ..Default::default()
        };
        let j = serde_json::to_string(&req).unwrap();
        assert!(j.contains("\"script\":\"/tmp/a.js\""));
        assert!(j.contains("\"action\":\"musicUrl\""));
        assert!(!j.contains("code"), "None 字段不该出现：{j}");
        assert!(!j.contains("info"));
    }

    #[test]
    fn host_response_shapes() {
        let ok = HostResponse::ok(stage::REQUEST, serde_json::json!("https://a.test/x.mp3"));
        assert!(ok.ok);
        assert_eq!(ok.stage, "request");
        let j = serde_json::to_value(&ok).unwrap();
        assert_eq!(j["result"], "https://a.test/x.mp3");
        assert!(j.get("error").is_none(), "空 error 不该出现");

        let bad = HostResponse::err(stage::ARGS, "source 不支持");
        assert!(!bad.ok);
        let j = serde_json::to_value(&bad).unwrap();
        assert_eq!(j["error"], "source 不支持");
        assert!(j.get("result").is_none());
    }

    #[test]
    fn list_response_parses_host_payload() {
        let raw = r#"{"ok":true,"stage":"list","script":"/a.js","meta":{"name":"n","version":"1"},
                       "sources":{"wy":{"name":"网易","actions":["musicUrl"],"qualitys":["320k"]}}}"#;
        let parsed: ListResponse = serde_json::from_str(raw).unwrap();
        assert!(parsed.ok);
        assert_eq!(parsed.meta.unwrap().name, "n");
        assert!(parsed.sources["wy"].actions.contains(&"musicUrl".to_string()));
    }
}
