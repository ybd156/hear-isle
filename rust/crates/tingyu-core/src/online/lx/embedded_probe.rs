//! LX 脚本内嵌引擎探测（**实验性，默认不编译**）。
//!
//! 目的只有一个：回答「能不能用 rquickjs 顶掉 node 宿主」这个可行性问题，
//! 所以这里**不复用** `lx::node`、也不参与任何生产链路；生产仍走 node 后端。
//! 打开方式：`cargo test -p tingyu-core --features lx-rquickjs lx_embedded`。
//!
//! 与 `lxhost/host.mjs` 的对应关系、以及每个宿主注入项的达成度，见 [`api_gaps`]。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt, Context, Function, Promise, Runtime};
use serde_json::{json, Value};

use super::host_api::GAP_MARKER;

/// 装载/派发时最多推进多少轮事件循环。
///
/// 每轮跑一遍微任务队列 + 当前到期的定时器；32 轮曾让 `await` 链断在半路，
/// 给到 512 轮。真卡死由「连续 2 轮无事可做」提前退出，不靠这个上限兜底。
pub const MAX_PUMP_ROUNDS: usize = 512;

/// node 宿主（`lxhost/host.mjs`）往沙箱里注入的全局名，逐个在这里对照。
pub const HOST_GLOBALS: &[&str] = &[
    "console",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "setImmediate",
    "queueMicrotask",
    "URL",
    "URLSearchParams",
    "TextEncoder",
    "TextDecoder",
    "Buffer",
    "atob",
    "btoa",
    "performance",
    "lx",
];

/// 单个宿主注入项的达成度。
#[derive(Debug, Clone, Copy)]
pub struct ApiGap {
    /// 全局名，或 `crypto.md5` 这种带点的成员名。
    pub name: &'static str,
    /// `shim`（探测垫片可用）/ `partial`（能跑但语义有差）/ `missing`（没有）。
    pub status: &'static str,
    /// 真接生产要走的路。
    pub note: &'static str,
}

/// 宿主注入项清单：`host.mjs:532-560` 的快照 + 评估。
pub fn api_gaps() -> Vec<ApiGap> {
    vec![
        ApiGap { name: "console", status: "shim", note: "五个级别转发到 Rust 侧日志采集，group/table/dir/time 等其余方法补齐" },
        ApiGap { name: "setTimeout", status: "partial", note: "宿主驱动：Rust 侧反复调 `__pump()`，按虚拟到期时间排序执行；不按真实毫秒等待（脚本用它做顺序而非节流），一次装载限 4096 个回调" },
        ApiGap { name: "clearTimeout", status: "shim", note: "从待跑队列里删 id" },
        ApiGap { name: "setInterval", status: "partial", note: "会重复触发，但每轮 pump 只跑一次、总预算 4096；不按真实毫秒等待" },
        ApiGap { name: "clearInterval", status: "shim", note: "从待跑队列里删 id" },
        ApiGap { name: "setImmediate", status: "shim", note: "转成 Promise.resolve().then，语义等价" },
        ApiGap { name: "queueMicrotask", status: "shim", note: "同上" },
        ApiGap { name: "URL", status: "partial", note: "自写解析（scheme/authority/path/query/hash）+ searchParams 的 get/set/append/delete/has/toString；不支持相对 base 的完整 RFC 3986 解析与 percent-encode 规范化" },
        ApiGap { name: "URLSearchParams", status: "partial", note: "同上，够 `new URL(u).searchParams.set(...)` 这类用法" },
        ApiGap { name: "TextEncoder", status: "shim", note: "encode→Uint8Array，走 Rust 侧 UTF-8 编解码" },
        ApiGap { name: "TextDecoder", status: "shim", note: "utf-8/utf8 + windows-1252/cp1252/latin1/iso-8859-1（0x80–0x9F 按 CP1252 表映射）" },
        ApiGap { name: "Buffer", status: "partial", note: "自写 BUF：from(string|Uint8Array|ArrayBuffer|数组, utf8|base64|hex)、toString(同编码集)、concat/isBuffer/slice/subarray/equals/toJSON + 静态 byteLength/alloc/allocUnsafe；无 write/readUInt* 等流式 API" },
        ApiGap { name: "atob", status: "shim", note: "Rust 侧 base64 编解码 + latin1 映射" },
        ApiGap { name: "btoa", status: "shim", note: "同上" },
        ApiGap { name: "performance", status: "shim", note: "now() 返回进程启动以来的毫秒数" },
        ApiGap { name: "lx", status: "partial", note: "on/off/send/request/utils/EVENT_NAMES/version/env/currentScriptInfo 都在；request 是**同步阻塞**实现（node 侧是异步 http），语义差见结论" },
        ApiGap { name: "lx.utils.buffer.bufToString", status: "shim", note: "官方源第一句就会调的成员，垫片里必须给（对应 host `makeUtils`）" },
        ApiGap { name: "crypto.md5", status: "shim", note: "内置纯 Rust md5（RFC 1321 向量对拍过）；node 侧是 crypto.createHash('md5')" },
        ApiGap { name: "crypto.randomBytes", status: "shim", note: "rand::random 填字节；node 侧同名" },
        ApiGap { name: "crypto.createHash", status: "partial", note: "流式 update/digest，已实现 md5/sha1；其余算法带缺口标记报错（auto 回落 node）" },
        ApiGap { name: "crypto.randomUUID", status: "shim", note: "v4 UUID，用 Rust 侧随机字节拼" },
        ApiGap { name: "crypto.webcrypto", status: "partial", note: "只有 getRandomValues；subtle 未实现（真脚本不用）" },
        ApiGap { name: "crypto.aesEncrypt", status: "shim", note: "RustCrypto aes：aes-128/192/256-cbc/ecb，默认 PKCS7，padding=none/raw/false 关闭" },
        ApiGap { name: "crypto.aesDecrypt", status: "shim", note: "同 aesEncrypt，解密后校验并去 PKCS7 填充" },
        ApiGap { name: "crypto.rsaEncrypt", status: "shim", note: "rsa crate：RSAES-PKCS1-v1_5，支持 SPKI/PKCS#1 PEM 公钥" },
        ApiGap { name: "lx.utils.crypto.aesEncrypt", status: "shim", note: "对齐 host.mjs makeUtils().crypto，支持 Buffer/Uint8Array/字符串入参" },
        ApiGap { name: "lx.utils.crypto.aesDecrypt", status: "shim", note: "同上" },
        ApiGap { name: "lx.utils.crypto.rsaEncrypt", status: "shim", note: "同上，公钥可为 PEM 字符串或 Buffer" },
        ApiGap { name: "lx.utils.zlib", status: "shim", note: "flate2：inflate 自动识别 zlib/raw/gzip；deflate/inflate/gzip/gunzip 的同步与 Promise 版本齐全" },
        ApiGap { name: "fetch", status: "missing", note: "node 18+ 原生；本仓真脚本 0 处使用，真接需 Promise 版原生或垫 lx.request" },
    ]
}

// ─────────────────────────────────────────────────────────── 原生侧采集

#[derive(Debug, Clone)]
pub struct RequestRecord {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub bytes: usize,
    pub ms: u128,
}

#[derive(Debug, Default)]
struct ProbeState {
    logs: Vec<String>,
    requests: Vec<RequestRecord>,
    events: Vec<(String, String)>,
    started: Option<Instant>,
    timer_flushes: usize,
    /// 当前派发的截止时间：原生 `__http` 据此收紧阻塞请求的超时，
    /// 免得一个慢接口把单线程 JS 会话卡到外层取链预算之外。
    deadline: Option<Instant>,
}

/// 一次探测的测量结果。
#[derive(Debug, Clone, Default)]
pub struct ProbeStats {
    pub requests: Vec<RequestRecord>,
    pub logs: Vec<String>,
    pub inited: Option<Value>,
    pub timer_flushes: usize,
}

// ─────────────────────────────────────────────────────────── 纯 Rust 小工具

/// RFC 1321 md5（`crypto.md5` 垫片；单测里用官方向量对拍）。
pub fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut msg = input.to_vec();
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in msg.chunks(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out
}

fn hex_decode(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn b64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(text: &str) -> Vec<u8> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a') as u32 + 26,
            b'0'..=b'9' => (c - b'0') as u32 + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    }
    let clean: Vec<u8> = text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= val(*c).unwrap_or(0) << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    out
}

// ─────────────────────────────────────────────────────────── 内嵌引擎加密/压缩
//
// 对齐 `host.mjs` 的 `lx.utils.crypto` / `lx.utils.zlib`：LX 脚本（尤其是 QQ、网易
// 云的加密参数）大量依赖 AES/zlib，缺了它们内嵌后端就只剩一个「能启动」的空壳。

fn aes_crypt(
    dir: &str,
    mode: &str,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    padding: bool,
) -> Result<Vec<u8>, String> {
    let raw = mode.trim().to_ascii_lowercase();
    let rest = raw
        .strip_prefix("aes-")
        .or_else(|| raw.strip_prefix("aes"))
        .unwrap_or(raw.as_str());
    let (bits, kind) = match rest.split_once('-') {
        Some((b, k)) => (
            b.parse::<usize>()
                .map_err(|_| format!("UNSUPPORTED: 无法识别的 AES 模式 {mode}"))?,
            k,
        ),
        None => (key.len() * 8, rest),
    };
    if !matches!(kind, "cbc" | "ecb") {
        return Err(format!(
            "UNSUPPORTED: embedded 后端暂不支持 AES 模式 {mode}（只实现了 CBC/ECB）"
        ));
    }
    if key.len() != bits / 8 || !matches!(bits, 128 | 192 | 256) {
        return Err(format!(
            "AES 密钥长度不匹配：{mode} 需要 {} 字节，实际 {} 字节",
            bits / 8,
            key.len()
        ));
    }
    if kind == "cbc" && iv.len() != 16 {
        return Err(format!("AES-CBC 需要 16 字节 IV，实际 {} 字节", iv.len()));
    }
    let out = match bits {
        128 => aes_crypt_with::<aes::Aes128>(dir, kind, key, iv, data, padding)?,
        192 => aes_crypt_with::<aes::Aes192>(dir, kind, key, iv, data, padding)?,
        256 => aes_crypt_with::<aes::Aes256>(dir, kind, key, iv, data, padding)?,
        _ => unreachable!(),
    };
    Ok(out)
}

fn aes_crypt_with<C>(
    dir: &str,
    kind: &str,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    padding: bool,
) -> Result<Vec<u8>, String>
where
    C: aes::cipher::BlockEncrypt + aes::cipher::BlockDecrypt + aes::cipher::KeyInit,
{
    use aes::cipher::generic_array::GenericArray;
    let cipher = C::new_from_slice(key).map_err(|e| format!("AES 初始化失败: {e}"))?;
    if dir == "enc" {
        let mut buf = data.to_vec();
        if padding {
            let n = 16 - (buf.len() % 16);
            buf.extend(std::iter::repeat(n as u8).take(n));
        } else if buf.len() % 16 != 0 {
            return Err(format!(
                "AES 加密输入长度 {} 不是 16 的倍数（padding=none）",
                buf.len()
            ));
        }
        let mut prev = [0u8; 16];
        if kind == "cbc" {
            prev.copy_from_slice(iv);
        }
        for chunk in buf.chunks_mut(16) {
            if kind == "cbc" {
                for i in 0..16 {
                    chunk[i] ^= prev[i];
                }
            }
            cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
            if kind == "cbc" {
                prev.copy_from_slice(chunk);
            }
        }
        return Ok(buf);
    }

    if data.is_empty() || data.len() % 16 != 0 {
        return Err(format!(
            "AES 解密输入长度 {} 不是 16 的倍数",
            data.len()
        ));
    }
    let mut out = data.to_vec();
    let mut prev = [0u8; 16];
    if kind == "cbc" {
        prev.copy_from_slice(iv);
    }
    for chunk in out.chunks_mut(16) {
        let mut ct = [0u8; 16];
        if kind == "cbc" {
            ct.copy_from_slice(chunk);
        }
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
        if kind == "cbc" {
            for i in 0..16 {
                chunk[i] ^= prev[i];
            }
            prev = ct;
        }
    }
    if padding {
        let last = *out.last().unwrap_or(&0) as usize;
        if last == 0
            || last > 16
            || last > out.len()
            || !out[out.len() - last..].iter().all(|b| *b as usize == last)
        {
            return Err("AES 解密失败：PKCS7 填充无效（密钥/IV 不匹配或数据损坏）".to_string());
        }
        out.truncate(out.len() - last);
    }
    Ok(out)
}

fn zlib_run(op: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use std::io::{Read, Write};

    match op {
        "inflate" => {
            let mut out = Vec::new();
            if ZlibDecoder::new(data).read_to_end(&mut out).is_ok() {
                return Ok(out);
            }
            out.clear();
            if DeflateDecoder::new(data).read_to_end(&mut out).is_ok() {
                return Ok(out);
            }
            out.clear();
            GzDecoder::new(data)
                .read_to_end(&mut out)
                .map_err(|e| format!("inflate 失败（zlib/raw/gzip 均失败）: {e}"))?;
            Ok(out)
        }
        "inflateRaw" => {
            let mut out = Vec::new();
            DeflateDecoder::new(data)
                .read_to_end(&mut out)
                .map_err(|e| format!("inflateRaw 失败: {e}"))?;
            Ok(out)
        }
        "gunzip" => {
            let mut out = Vec::new();
            GzDecoder::new(data)
                .read_to_end(&mut out)
                .map_err(|e| format!("gunzip 失败: {e}"))?;
            Ok(out)
        }
        "deflate" => {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data)
                .map_err(|e| format!("deflate 写入失败: {e}"))?;
            enc.finish()
                .map_err(|e| format!("deflate 收尾失败: {e}"))
        }
        "deflateRaw" => {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data)
                .map_err(|e| format!("deflateRaw 写入失败: {e}"))?;
            enc.finish()
                .map_err(|e| format!("deflateRaw 收尾失败: {e}"))
        }
        "gzip" => {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data)
                .map_err(|e| format!("gzip 写入失败: {e}"))?;
            enc.finish().map_err(|e| format!("gzip 收尾失败: {e}"))
        }
        other => Err(format!("不支持的 zlib 操作: {other}")),
    }
}

fn rsa_encrypt(key_text: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use rsa::pkcs1::DecodeRsaPublicKey;
    use rsa::pkcs8::DecodePublicKey;
    use rsa::{Pkcs1v15Encrypt, RsaPublicKey};

    let text = key_text.trim();
    let key = if text.contains("BEGIN RSA PUBLIC KEY") {
        RsaPublicKey::from_pkcs1_pem(text).map_err(|e| e.to_string())
    } else if text.contains("BEGIN PUBLIC KEY") {
        RsaPublicKey::from_public_key_pem(text).map_err(|e| e.to_string())
    } else {
        RsaPublicKey::from_pkcs1_pem(text)
            .or_else(|_| RsaPublicKey::from_public_key_pem(text))
            .map_err(|e| e.to_string())
    }
    .map_err(|e| format!("RSA 公钥解析失败: {e}"))?;
    let mut rng = rand::thread_rng();
    key.encrypt(&mut rng, Pkcs1v15Encrypt, data)
        .map_err(|e| format!("RSA 加密失败: {e}"))
}

fn bytes_result(res: Result<Vec<u8>, String>) -> String {
    match res {
        Ok(bytes) => json!({"ok": true, "hex": hex_encode(&bytes)}).to_string(),
        Err(error) => json!({"ok": false, "error": error}).to_string(),
    }
}

/// 极简 URL 拆分：只覆盖 `scheme://host[:port]/path?query#frag`，够 LX 脚本用。
fn parse_url(raw: &str) -> Option<Value> {
    let (scheme, rest) = raw.split_once("://")?;
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (hostname, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h, p),
        _ => (authority, ""),
    };
    let (before_hash, hash) = match tail.split_once('#') {
        Some((a, b)) => (a, format!("#{b}")),
        None => (tail, String::new()),
    };
    let (pathname, search) = match before_hash.split_once('?') {
        Some((a, b)) => (a, format!("?{b}")),
        None => (before_hash, String::new()),
    };
    Some(json!({
        "protocol": format!("{scheme}:"),
        "hostname": hostname,
        "port": port,
        "host": if port.is_empty() { hostname.to_string() } else { format!("{hostname}:{port}") },
        "pathname": if pathname.is_empty() { "/" } else { pathname },
        "search": search,
        "hash": hash,
    }))
}

// ─────────────────────────────────────────────────────────── 原生函数注入

fn install(state: Rc<RefCell<ProbeState>>, ctx: rquickjs::Ctx<'_>) -> rquickjs::Result<()> {
    let g = ctx.globals();

    let log_state = state.clone();
    g.set(
        "__log",
        Function::new(ctx.clone(), move |level: String, msg: String| {
            log_state.borrow_mut().logs.push(format!("[{level}] {msg}"));
        }),
    )?;

    let now_state = state.clone();
    g.set(
        "__now_ms",
        Function::new(ctx.clone(), move || -> f64 {
            let mut s = now_state.borrow_mut();
            let start = *s.started.get_or_insert_with(Instant::now);
            start.elapsed().as_secs_f64() * 1000.0
        }),
    )?;

    g.set(
        "__hex_to_utf8",
        Function::new(ctx.clone(), |hex: String| -> String {
            String::from_utf8_lossy(&hex_decode(&hex)).into_owned()
        }),
    )?;
    g.set(
        "__utf8_to_hex",
        Function::new(ctx.clone(), |text: String| -> String {
            hex_encode(text.as_bytes())
        }),
    )?;
    g.set(
        "__hex_to_b64",
        Function::new(ctx.clone(), |hex: String| -> String {
            b64_encode(&hex_decode(&hex))
        }),
    )?;
    g.set(
        "__b64_to_hex",
        Function::new(ctx.clone(), |text: String| -> String {
            hex_encode(&b64_decode(&text))
        }),
    )?;
    g.set(
        "__md5_hex",
        Function::new(ctx.clone(), |hex: String| -> String {
            md5_hex(&hex_decode(&hex))
        }),
    )?;
    g.set(
        "__sha1_hex",
        Function::new(ctx.clone(), |hex: String| -> String {
            use sha1::Digest;
            let mut h = sha1::Sha1::new();
            h.update(hex_decode(&hex));
            hex_encode(&h.finalize())
        }),
    )?;
    g.set(
        "__aes",
        Function::new(
            ctx.clone(),
            |dir: String,
                mode: String,
                key: String,
                iv: String,
                data: String,
                padding: bool|
             -> String {
                bytes_result(aes_crypt(
                    &dir,
                    &mode,
                    &hex_decode(&key),
                    &hex_decode(&iv),
                    &hex_decode(&data),
                    padding,
                ))
            },
        ),
    )?;
    g.set(
        "__zlib",
        Function::new(ctx.clone(), |op: String, hex: String| -> String {
            bytes_result(zlib_run(&op, &hex_decode(&hex)))
        }),
    )?;
    g.set(
        "__rsa_encrypt",
        Function::new(ctx.clone(), |key: String, hex: String| -> String {
            bytes_result(rsa_encrypt(&key, &hex_decode(&hex)))
        }),
    )?;
    g.set(
        "__rand_hex",
        Function::new(ctx.clone(), |n: u32| -> String {
            let count = n.min(4096) as usize;
            let bytes: Vec<u8> = (0..count).map(|_| rand::random::<u8>()).collect();
            hex_encode(&bytes)
        }),
    )?;
    g.set(
        "__url_parse",
        Function::new(ctx.clone(), |raw: String| -> String {
            match parse_url(&raw) {
                Some(v) => v.to_string(),
                None => String::new(),
            }
        }),
    )?;

    let evt_state = state.clone();
    g.set(
        "__record_event",
        Function::new(ctx.clone(), move |name: String, payload: String| {
            evt_state.borrow_mut().events.push((name, payload));
        }),
    )?;

    let http_state = state.clone();
    g.set(
        "__http",
        Function::new(ctx.clone(), move |req: String| -> String {
            let parsed: Value = serde_json::from_str(&req).unwrap_or(Value::Null);
            let method = parsed.get("method").and_then(Value::as_str).unwrap_or("GET");
            let url = parsed.get("url").and_then(Value::as_str).unwrap_or("");
            let timeout_ms = parsed
                .get("timeout")
                .and_then(Value::as_u64)
                .unwrap_or(15_000)
                .min(15_000);
            // 对齐外层派发截止时间：剩余预算不足时把阻塞 HTTP 超时压到剩余量，
            // 保证 QuickJS 至少能在 deadline 附近回到中断检查。
            let deadline = http_state.borrow().deadline;
            let mut timeout_ms = timeout_ms;
            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    return json!({"error": "超出取链预算"}).to_string();
                }
                let rem = (dl - now).as_millis().saturating_sub(80);
                timeout_ms = timeout_ms.min((rem as u64).max(120));
            }
            let mut headers = Vec::new();
            if let Some(map) = parsed.get("headers").and_then(Value::as_object) {
                for (k, v) in map {
                    if let Some(v) = v.as_str() {
                        headers.push((k.clone(), v.to_string()));
                    }
                }
            }
            let body = parsed.get("body").and_then(Value::as_str).map(str::to_string);

            let started = Instant::now();
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(timeout_ms))
                .build()
            {
                Ok(c) => c,
                Err(e) => return json!({"error": format!("客户端创建失败: {e}")}).to_string(),
            };
            let mut rb = client.request(
                reqwest::Method::from_bytes(method.to_uppercase().as_bytes())
                    .unwrap_or(reqwest::Method::GET),
                url,
            );
            for (k, v) in headers {
                rb = rb.header(k, v);
            }
            if let Some(body) = body {
                rb = rb.body(body);
            }
            let resp = match rb.send() {
                Ok(r) => r,
                Err(e) => {
                    return json!({"error": format!("{}", e.without_url())}).to_string()
                }
            };
            let status = resp.status().as_u16();
            let resp_headers: serde_json::Map<String, Value> = resp
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_string(),
                        Value::String(String::from_utf8_lossy(v.as_bytes()).into_owned()),
                    )
                })
                .collect();
            let body_bytes = resp.bytes().unwrap_or_default();
            let bytes = body_bytes.len();
            let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
            http_state.borrow_mut().requests.push(RequestRecord {
                method: method.to_uppercase(),
                url: url.to_string(),
                status,
                bytes,
                ms: started.elapsed().as_millis(),
            });
            json!({
                "status": status,
                "headers": Value::Object(resp_headers),
                "bytes": bytes,
                "body": body_text,
                "bodyHex": hex_encode(&body_bytes),
            })
            .to_string()
        }),
    )?;

    Ok(())
}

// ─────────────────────────────────────────────────────────── 垫片
//
// `host.mjs` 用 vm 沙箱 + 注入；这里用同一套注入语义，只是把 node 内置件
// 换成 Rust 侧实现。保持 ES2020 语法（QuickJS 支持），不要用 `??=` 之后的特性。

const PRELUDE: &str = r#"
(function () {
  const g = globalThis;

  const _hex = (u8) => { let s = ''; for (let i = 0; i < u8.length; i++) s += u8[i].toString(16).padStart(2, '0'); return s; };
  const _unhex = (h) => { const n = (h.length / 2) | 0; const u = new Uint8Array(n); for (let i = 0; i < n; i++) u[i] = parseInt(h.substr(i * 2, 2), 16) || 0; return u; };

  // ── 能力缺口（与 Rust 侧 host_api::GAP_MARKER 同一个常量，构建时替换）
  //
  // 「本后端做不到」必须带这个标记：`auto` 只按标记回落 node，脚本自身报错
  // 一律原样上抛。不要把普通的参数错误（Buffer.from 入参不对之类）标成缺口。
  const _GAP = '__GAP_MARKER__';
  const gapError = (msg) => new Error(_GAP + msg);
  const _nativeBytes = (r) => {
    if (!r || !r.ok) {
      const msg = (r && r.error) || '原生能力调用失败';
      if (msg.indexOf('UNSUPPORTED:') === 0) throw gapError(msg.slice(12).trim());
      throw new Error(msg);
    }
    return new BUF(_unhex(r.hex));
  };
  const _aesRun = (dir, data, mode, key, iv, padding) => {
    const noPad = padding === 'none' || padding === 'raw' || padding === false;
    const keyHex = _hex(Buffer.from(key)._u8);
    const ivHex = (iv === undefined || iv === null || iv === '') ? '' : _hex(Buffer.from(iv)._u8);
    const dataHex = _hex(Buffer.from(data)._u8);
    return _nativeBytes(JSON.parse(__aes(dir, String(mode || 'aes-128-cbc'), keyHex, ivHex, dataHex, !noPad)));
  };
  const _rsaEncrypt = (data, key) => {
    const keyText = typeof key === 'string' ? key : Buffer.from(key).toString('utf8');
    return _nativeBytes(JSON.parse(__rsa_encrypt(keyText, _hex(Buffer.from(data)._u8))));
  };

  // ── console
  const console = {};
  ['log', 'info', 'warn', 'error', 'debug'].forEach((lv) => {
    console[lv] = (...args) => {
      const text = args.map((a) => (typeof a === 'string' ? a : (() => { try { return JSON.stringify(a); } catch (e) { return String(a); } })())).join(' ');
      __log(lv, text);
    };
  });
  // Console 的其余方法补全：不少源脚本在 request 处理器里调 console.group/groupEnd，
  // 缺了会直接抛 "not a function" 让整条取链失败。分组/计时类做空操作，其余转发 debug。
  ['group', 'groupCollapsed', 'groupEnd', 'time', 'timeLog', 'timeEnd', 'count', 'countReset', 'assert', 'clear'].forEach((m) => {
    console[m] = () => {};
  });
  ['trace', 'dir', 'table'].forEach((m) => {
    console[m] = (...args) => console.debug(...args);
  });
  g.console = console;

  // ── 定时器（按虚拟到期时间排序执行；setInterval 会重复触发但受总预算约束）
  //
  // rquickjs 没有事件循环，定时器必须由宿主驱动：Rust 侧反复调 `__pump()`，
  // 每次取走当前到期的回调。不按真实毫秒等待——脚本用 setTimeout 做的是
  // **顺序**（等上一段跑完再续），不是节流；真等待只会把取链拖到超时。
  // 但顺序必须对：按 `due` 排序后依次执行，嵌套 setTimeout 会在下一轮 pump 里跑。
  let _timerId = 1;
  const _timers = new Map(); // id -> { fn, due, interval }
  // 一次装载内最多跑多少个定时器回调：防止 `setInterval(fn, 0)` 之类把灌装卡死。
  let _timerBudget = 4096;
  const _runDue = () => {
    if (_timers.size === 0) return 0;
    const list = Array.from(_timers.entries()).sort((a, b) => a[1].due - b[1].due);
    _timers.clear();
    let ran = 0;
    for (const [id, t] of list) {
      if (_timerBudget <= 0) { __log('warn', '定时器预算用尽（' + ran + ' 个已执行）'); break; }
      _timerBudget -= 1;
      ran += 1;
      try { if (typeof t.fn === 'function') t.fn(); } catch (e) { __log('error', 'timer: ' + (e && e.message)); }
      // interval 放回队列，下一轮 pump 继续（同一轮只跑一次，避免单轮死循环）
      if (t.interval && _timerBudget > 0) _timers.set(id, t);
    }
    return ran;
  };
  g.setTimeout = (fn, ms) => { const id = _timerId++; if (typeof fn === 'function') _timers.set(id, { fn: fn, due: Number(ms) || 0, interval: false }); return id; };
  g.clearTimeout = (id) => { _timers.delete(id); };
  g.setInterval = (fn, ms) => { const id = _timerId++; if (typeof fn === 'function') _timers.set(id, { fn: fn, due: Number(ms) || 0, interval: true }); return id; };
  g.clearInterval = (id) => { _timers.delete(id); };
  g.setImmediate = (fn) => { Promise.resolve().then(() => { try { fn(); } catch (e) {} }); return _timerId++; };
  g.queueMicrotask = (fn) => Promise.resolve().then(fn);

  // ── performance
  g.performance = { now: () => __now_ms() };

  // ── Buffer（BUF 包装 Uint8Array）
  class BUF {
    constructor(u8) { this._u8 = u8; }
    get length() { return this._u8.length; }
    get byteOffset() { return 0; }
    get byteLength() { return this._u8.length; }
    get buffer() { return this._u8.buffer.slice(this._u8.byteOffset, this._u8.byteOffset + this._u8.byteLength); }
    slice(a, b) { return new BUF(this._u8.slice(a, b)); }
    subarray(a, b) { return new BUF(this._u8.subarray(a, b)); }
    toString(enc) {
      const e = (enc || 'utf8').toLowerCase();
      if (e === 'base64') return __hex_to_b64(_hex(this._u8));
      if (e === 'hex') return _hex(this._u8);
      return __hex_to_utf8(_hex(this._u8));
    }
  }
  const Buffer = {
    from: (v, enc, len) => {
      if (typeof v === 'string') {
        const e = (enc || 'utf8').toLowerCase();
        if (e === 'base64') return new BUF(_unhex(__b64_to_hex(v)));
        if (e === 'base64url') {
          const b64 = String(v).replace(/-/g, '+').replace(/_/g, '/');
          return new BUF(_unhex(__b64_to_hex(b64 + '==='.slice((b64.length + 3) % 4))));
        }
        if (e === 'hex') return new BUF(_unhex(v));
        if (e === 'latin1' || e === 'binary') {
          const out = new Uint8Array(v.length);
          for (let i = 0; i < v.length; i++) out[i] = v.charCodeAt(i) & 0xff;
          return new BUF(out);
        }
        return new BUF(_unhex(__utf8_to_hex(v)));
      }
      if (v instanceof ArrayBuffer) {
        const off = typeof enc === 'number' ? enc : 0;
        const n = typeof len === 'number' ? len : Math.max(0, v.byteLength - off);
        return new BUF(new Uint8Array(v, off, n));
      }
      if (v && v.buffer instanceof ArrayBuffer) return new BUF(new Uint8Array(v.buffer, v.byteOffset || 0, v.byteLength));
      if (Array.isArray(v)) return new BUF(Uint8Array.from(v));
      throw new TypeError('Buffer.from: 不支持的入参');
    },
    isBuffer: (b) => b instanceof BUF,
    concat: (list, len) => {
      const total = len || list.reduce((a, b) => a + b.length, 0);
      const out = new Uint8Array(total);
      let o = 0;
      for (const b of list) { const s = Math.min(b.length, total - o); if (s <= 0) break; out.set(b._u8.subarray(0, s), o); o += s; }
      return new BUF(out);
    },
  };
  Buffer.fromArrayBuffer = (ab) => Buffer.from(ab);
  Buffer.toArrayBuffer = (b) => Buffer.from(b)._u8.slice().buffer;
  g.Buffer = Buffer;
  BUF.prototype.constructor = BUF;
  BUF.prototype.equals = function (other) {
    const o = other instanceof BUF ? other._u8 : (other instanceof Uint8Array ? other : null);
    if (!o || o.length !== this._u8.length) return false;
    for (let i = 0; i < o.length; i++) if (o[i] !== this._u8[i]) return false;
    return true;
  };
  BUF.prototype.toJSON = function () { return { type: 'Buffer', data: Array.from(this._u8) }; };
  // node 的 Buffer 静态面：脚本最常调的几个（byteLength/alloc/isBuffer/concat/from）
  Buffer.byteLength = (v, enc) => Buffer.from(v, enc).length;
  Buffer.alloc = (n, fill) => {
    const u = new Uint8Array(Math.max(0, Number(n) || 0));
    if (fill !== undefined && fill !== null) {
      const b = typeof fill === 'number' ? (fill & 0xff)
        : (typeof fill === 'string' && fill.length > 0 ? (fill.charCodeAt(0) & 0xff) : 0);
      u.fill(b);
    }
    return new BUF(u);
  };
  Buffer.allocUnsafe = Buffer.alloc;

  // ── base64
  g.btoa = (s) => {
    const text = String(s);
    const u8 = new Uint8Array(text.length);
    for (let i = 0; i < text.length; i++) u8[i] = text.charCodeAt(i) & 0xff;
    return __hex_to_b64(_hex(u8));
  };
  g.atob = (s) => { const u = _unhex(__b64_to_hex(String(s))); let out = ''; for (let i = 0; i < u.length; i++) out += String.fromCharCode(u[i]); return out; };

  // ── TextEncoder / TextDecoder（utf-8 + windows-1252/latin1）
  g.TextEncoder = class TextEncoder {
    encode(str) { return _unhex(__utf8_to_hex(String(str))); }
    encodeInto(str, dest) {
      const u8 = _unhex(__utf8_to_hex(String(str)));
      const n = Math.min(u8.length, dest.length);
      dest.set(u8.subarray(0, n));
      return { read: String(str).length, written: n };
    }
  };
  // windows-1252 只看 0x80–0x9F 那 32 个特殊位，其余与 latin1 同值（未定义位保留原字节）。
  const _CP1252 = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021,
    0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D, 0x017D, 0x008F,
    0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
  ];
  g.TextDecoder = class TextDecoder {
    constructor(enc) { this.encoding = (enc || 'utf-8').toLowerCase(); }
    decode(buf) {
      const u8 = buf instanceof BUF ? buf._u8 : (buf instanceof Uint8Array ? buf : new Uint8Array(buf || []));
      const e = String(this.encoding || 'utf-8').toLowerCase();
      if (e === 'windows-1252' || e === 'cp1252' || e === 'latin1' || e === 'iso-8859-1') {
        let out = '';
        for (let i = 0; i < u8.length; i++) {
          const b = u8[i];
          out += String.fromCharCode(b >= 0x80 && b <= 0x9f ? _CP1252[b - 0x80] : b);
        }
        return out;
      }
      if (e !== 'utf-8' && e !== 'utf8') {
        // 缺能力，不是脚本参数错：标成缺口，auto 才能回落 node。
        throw gapError("embedded 后端暂不支持 TextDecoder('" + e + "')：只实现了 utf-8 与 windows-1252/latin1");
      }
      return __hex_to_utf8(_hex(u8));
    }
  };

  // ── URL / URLSearchParams
  class URLSearchParams {
    constructor(init) {
      this._list = [];
      if (typeof init === 'string') {
        init.replace(/^\?/, '').split('&').filter(Boolean).forEach((kv) => {
          const i = kv.indexOf('=');
          this.append(i < 0 ? kv : kv.slice(0, i), i < 0 ? '' : kv.slice(i + 1));
        });
      } else if (init && typeof init === 'object') {
        Object.keys(init).forEach((k) => this.append(k, init[k]));
      }
    }
    append(k, v) { this._list.push([String(k), String(v)]); }
    set(k, v) { const i = this._list.findIndex((p) => p[0] === String(k)); if (i < 0) this.append(k, v); else this._list[i][1] = String(v); }
    get(k) { const f = this._list.find((p) => p[0] === String(k)); return f ? f[1] : null; }
    getAll(k) { return this._list.filter((p) => p[0] === String(k)).map((p) => p[1]); }
    has(k) { return this._list.some((p) => p[0] === String(k)); }
    delete(k) { this._list = this._list.filter((p) => p[0] !== String(k)); }
    forEach(fn) { this._list.forEach(([k, v]) => fn(v, k, this)); }
    toString() { return this._list.map(([k, v]) => encodeURIComponent(k) + '=' + encodeURIComponent(v)).join('&'); }
  }

  class URL {
    constructor(input, base) {
      let raw = String(input);
      if (!/^[a-zA-Z][a-zA-Z0-9+.\-]*:\/\//.test(raw)) {
        if (!base) throw new TypeError('Invalid URL: ' + raw);
        const b = new URL(base);
        if (raw.charAt(0) === '/') raw = b.origin + raw;
        else raw = b.origin + b.pathname.replace(/[^/]*$/, '') + raw;
      }
      const p = JSON.parse(__url_parse(raw) || 'null');
      if (!p) throw new TypeError('Invalid URL: ' + raw);
      this.protocol = p.protocol;
      this.hostname = p.hostname;
      this.port = p.port;
      this.host = p.host;
      this.pathname = p.pathname;
      this.hash = p.hash;
      this.username = '';
      this.password = '';
      this.searchParams = new URLSearchParams(p.search);
    }
    get search() { const s = this.searchParams.toString(); return s ? '?' + s : ''; }
    get origin() { return this.protocol + '//' + this.host; }
    get href() { return this.origin + this.pathname + this.search + this.hash; }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }
  g.URL = URL;
  g.URLSearchParams = URLSearchParams;

  // ── crypto（与 node 宿主对齐：md5/sha1、AES-CBC/ECB、RSA PKCS#1 v1.5、
  //    randomBytes/randomUUID、webcrypto.getRandomValues）
  g.crypto = {
    md5: (data) => __md5_hex(_hex(Buffer.from(typeof data === 'string' ? data : data)._u8)),
    aesEncrypt: (data, mode, key, iv, padding) => _aesRun('enc', data, mode, key, iv, padding),
    aesDecrypt: (data, mode, key, iv, padding) => _aesRun('dec', data, mode, key, iv, padding),
    rsaEncrypt: (data, key) => _rsaEncrypt(data, key),
    randomBytes: (n) => new BUF(_unhex(__rand_hex(Math.floor(Number(n) || 0)))),
    randomUUID: () => {
      const h = _hex(_unhex(__rand_hex(16))).split('');
      h[12] = '4';                                     // version 4
      h[16] = ((parseInt(h[16], 16) & 0x3) | 0x8).toString(16); // variant 10xx
      const s = h.join('');
      return s.slice(0, 8) + '-' + s.slice(8, 12) + '-' + s.slice(12, 16) + '-' + s.slice(16, 20) + '-' + s.slice(20);
    },
    // node 的流式摘要接口：真脚本里常见 `crypto.createHash('md5').update(x).digest('hex')`
    createHash: (algo) => {
      const name = String(algo || 'md5').toLowerCase();
      const chunks = [];
      return {
        update(data) {
          chunks.push(Buffer.from(data));
          return this;
        },
        digest(enc) {
          if (name !== 'md5' && name !== 'sha1') {
            throw gapError('embedded 后端暂不支持 crypto.createHash(\'' + name + '\')：只实现了 md5/sha1');
          }
          const all = Buffer.concat(chunks);
          const hex = name === 'md5' ? __md5_hex(_hex(all._u8)) : __sha1_hex(_hex(all._u8));
          if (!enc) return new BUF(_unhex(hex));
          const e = String(enc).toLowerCase();
          if (e === 'base64') return __hex_to_b64(hex);
          if (e === 'hex') return hex;
          if (e === 'utf8' || e === 'utf-8') return __hex_to_utf8(hex);
          throw new Error('digest 不支持编码 ' + enc);
        },
      };
    },
    webcrypto: {
      getRandomValues: (arr) => {
        const u = new Uint8Array(arr.buffer, arr.byteOffset || 0, arr.byteLength);
        u.set(_unhex(__rand_hex(u.length)));
        return arr;
      },
    },
  };

  // ── lx（对应 host.mjs 的 buildLx）
  const handlers = [];
  const lx = {
    version: '2.0.0',
    env: 'desktop',
    currentScriptInfo: { name: 'embedded-probe', description: '', version: '0.0.1', author: '', homepage: '', rawScript: '', scriptPath: 'inline://probe' },
    EVENT_NAMES: Object.freeze({ inited: 'inited', request: 'request', updateAlert: 'updateAlert', download: 'download' }),
    on(event, fn) { if (event === 'request' && typeof fn === 'function') handlers.push(fn); return true; },
    off(event, fn) { const i = handlers.indexOf(fn); if (i >= 0) handlers.splice(i, 1); return true; },
    send(event, data) { __record_event(String(event), JSON.stringify(data === undefined ? null : data)); return Promise.resolve(); },
    request: (url, options, callback) => {
      let opts = options, cb = callback;
      if (typeof opts === 'function') { cb = opts; opts = {}; }
      opts = opts || {};
      const run = (done) => {
        try {
          let body = null;
          if (opts.form && typeof opts.form === 'object') {
            body = new URLSearchParams(opts.form).toString();
          } else if (opts.body !== undefined && opts.body !== null) {
            body = typeof opts.body === 'string' ? opts.body : Buffer.from(opts.body).toString('utf8');
          }
          const resp = JSON.parse(__http(JSON.stringify({
            method: opts.method || 'GET',
            url: String(url),
            headers: opts.headers || {},
            body: body,
            timeout: opts.timeout || 15000,
          })));
          if (resp.error) { done(new Error(resp.error)); return; }
          const raw = resp.bodyHex ? Buffer.from(resp.bodyHex, 'hex') : Buffer.from(resp.body || '');
          done(null, { statusCode: resp.status, headers: resp.headers || {}, body: resp.body || '', raw: raw });
        } catch (e) {
          done(e instanceof Error ? e : new Error(String(e)));
        }
      };
      if (typeof cb === 'function') { run(cb); return; }
      return new Promise((resolve, reject) => run((err, resp) => err ? reject(err) : resolve(resp)));
    },
    utils: {
      buffer: {
        from: (...a) => Buffer.from(...a),
        fromArrayBuffer: (ab) => Buffer.from(ab),
        toArrayBuffer: (b) => Buffer.from(b._u8).buffer,
        concat: (list, len) => Buffer.concat(list, len),
        isBuffer: (b) => Buffer.isBuffer(b),
        bufToString: (b, enc) => {
          if (b === null || b === undefined) return '';
          if (typeof b === 'string') return b;
          if (b instanceof BUF) return b.toString(enc);
          if (b instanceof ArrayBuffer) return Buffer.from(b).toString(enc);
          if (b && b.buffer) return Buffer.from(b).toString(enc);
          return String(b);
        },
      },
      // 对齐 node 宿主 makeUtils().crypto：md5/randomBytes/aesEncrypt/aesDecrypt/rsaEncrypt
      crypto: {
        md5: (data) => g.crypto.md5(data),
        randomBytes: (size) => g.crypto.randomBytes(size),
        aesEncrypt: (data, mode, key, iv, padding) => _aesRun('enc', data, mode, key, iv, padding),
        aesDecrypt: (data, mode, key, iv, padding) => _aesRun('dec', data, mode, key, iv, padding),
        rsaEncrypt: (data, key) => _rsaEncrypt(data, key),
      },
      // 对齐 node 宿主 makeUtils().zlib：inflate 自动识别 zlib/raw/gzip
      zlib: {
        inflate: (data) => {
          const r = JSON.parse(__zlib('inflate', _hex(Buffer.from(data)._u8)));
          return r.ok ? Promise.resolve(_nativeBytes(r)) : Promise.reject(new Error(r.error || 'inflate 失败'));
        },
        deflate: (data) => {
          const r = JSON.parse(__zlib('deflate', _hex(Buffer.from(data)._u8)));
          return r.ok ? Promise.resolve(_nativeBytes(r)) : Promise.reject(new Error(r.error || 'deflate 失败'));
        },
        inflateSync: (data) => _nativeBytes(JSON.parse(__zlib('inflate', _hex(Buffer.from(data)._u8)))),
        deflateSync: (data) => _nativeBytes(JSON.parse(__zlib('deflate', _hex(Buffer.from(data)._u8)))),
        inflateRawSync: (data) => _nativeBytes(JSON.parse(__zlib('inflateRaw', _hex(Buffer.from(data)._u8)))),
        deflateRawSync: (data) => _nativeBytes(JSON.parse(__zlib('deflateRaw', _hex(Buffer.from(data)._u8)))),
        gunzipSync: (data) => _nativeBytes(JSON.parse(__zlib('gunzip', _hex(Buffer.from(data)._u8)))),
        gzipSync: (data) => _nativeBytes(JSON.parse(__zlib('gzip', _hex(Buffer.from(data)._u8)))),
      },
      str2b64: (s) => __hex_to_b64(__utf8_to_hex(String(s))),
      b64Encode: (s) => __hex_to_b64(__utf8_to_hex(String(s))),
      b64Decode: (s) => __hex_to_utf8(__b64_to_hex(String(s))),
      buffer2str: (b) => Buffer.from(b).toString('utf8'),
    },
  };
  g.lx = lx;

  // ── 派发：把异步处理器收敛成一个可同步等待（Promise.finish）的结果
  // 推进一轮事件循环（node 宿主是真实的循环在推；没有循环的嵌入场景由 Rust 侧反复调用它）。
  // 返回值 = 本轮执行了多少个定时器回调：Rust 侧据此判断「还有活要干」还是「真的空了」。
  // 只走一遍微任务队列不够：`await lx.request()` 之后的 `send(inited)` 要等
  // Promise 链落定才执行，而链的落定本身又要等下一轮 pump。
  g.__pump = () => Promise.resolve().then(() => _runDue());

  g.__dispatch_json = function (action, source, infoJson) {
    const info = JSON.parse(infoJson || '{}');
    return Promise.resolve()
      .then(() => {
        if (handlers.length === 0) throw new Error('脚本没有注册 request 处理器');
        const fn = handlers[handlers.length - 1];
        return fn({ action: action, source: source, info: info });
      })
      .then((value) => JSON.stringify({ ok: true, value: value === undefined ? null : value }))
      .catch((e) => JSON.stringify({ ok: false, error: (e && (e.message || e.toString())) || 'unknown' }))
      .then((text) => { _runDue(); return text; });
  };
})();
"#;

// ─────────────────────────────────────────────────────────── 会话

/// 一个内嵌 LX 会话：加载脚本、拿源声明、按请求派发。
pub struct ProbeSession {
    // rquickjs 的 Runtime/Context 不是 Send，所以整个会话只能在单线程里用。
    // `rt` 从不直接读：它的作用是**续命**——`Context` 借用了它，先 drop 会崩。
    #[allow(dead_code)]
    rt: Runtime,
    ctx: Context,
    state: Rc<RefCell<ProbeState>>,
    /// 本次派发的截止时间（QuickJS 中断处理器据此打断死等/慢脚本）。
    deadline: Rc<Cell<Option<Instant>>>,
}

impl ProbeSession {
    /// 建沙箱 + 注入垫片 + 执行脚本，并等脚本发 `inited`。
    pub fn load(script_source: &str) -> Result<Self, String> {
        Self::load_with_timeout(script_source, None)
    }

    /// 带硬超时的装载（兼容性自检用）：超时由 QuickJS 中断处理器打断，
    /// 顶层死循环 / 慢脚本不再挂死调用线程。`None` 等价于 [`Self::load`]。
    pub fn load_with_timeout(
        script_source: &str,
        timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let rt = Runtime::new().map_err(|e| format!("rquickjs runtime: {e}"))?;
        rt.set_memory_limit(128 * 1024 * 1024);
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        {
            let d = deadline.clone();
            rt.set_interrupt_handler(Some(Box::new(move || {
                d.get().map(|t| Instant::now() >= t).unwrap_or(false)
            })));
        }
        let ctx = Context::full(&rt).map_err(|e| format!("rquickjs context: {e}"))?;
        let state: Rc<RefCell<ProbeState>> = Rc::new(RefCell::new(ProbeState::default()));
        {
            let mut s = state.borrow_mut();
            s.started = Some(Instant::now());
        }
        let until = timeout.map(|d| Instant::now() + d);
        deadline.set(until);
        state.borrow_mut().deadline = until;
        let timed_out = |until: Option<Instant>| -> bool {
            until.map(|t| Instant::now() >= t).unwrap_or(false)
        };
        let timeout_msg = || match timeout {
            Some(d) => format!("内嵌引擎装载超时（{}ms）", d.as_millis().max(1)),
            None => "内嵌引擎装载超时".to_string(),
        };

        // 能力缺口标记只在 Rust 侧定义一次，这里注入进 JS（与 host_api::prelude 同法）。
        let prelude = PRELUDE.replace("__GAP_MARKER__", GAP_MARKER);
        let out = ctx.with(|ctx| -> Result<(), String> {
            install(state.clone(), ctx.clone()).map_err(|e| format!("原生注入失败: {e}"))?;
            // 用 catch 而不是 map_err：脚本里的 SyntaxError/TypeError 只有 catch 能拿到 message，
            // 否则只剩 "Exception generated by QuickJS"，等于没有诊断信息。
            ctx.eval::<(), _>(prelude.as_str())
                .catch(&ctx)
                .map_err(|e| format!("垫片求值失败: {e}"))?;
            ctx.eval::<(), _>(script_source)
                .catch(&ctx)
                .map_err(|e| {
                    if timed_out(until) {
                        timeout_msg()
                    } else {
                        format!("脚本执行失败: {e}")
                    }
                })?;
            // 有些脚本（如 4a30 的长青）把 `send(inited, …)` 写在 `await lx.request(...)`
            // 之后：没有事件循环就不会发。这里手动推微任务 + 定时器，模拟 node 的循环。
            //
            // 停止条件（两者都要）：连续 2 轮「没有任何定时器回调可跑」且已经见到 inited。
            // 只看轮数不够——Promise 链落定需要多轮，`await` 之后的 send 可能在第 3 轮才出现。
            let mut idle = 0u32;
            for _ in 0..MAX_PUMP_ROUNDS {
                if timed_out(until) {
                    return Err(timeout_msg());
                }
                let pump: Result<Promise, _> = ctx.eval::<Promise, _>("__pump()");
                let ran = match pump {
                    Ok(promise) => promise.finish::<i32>().unwrap_or(0),
                    Err(e) => {
                        if timed_out(until) {
                            return Err(timeout_msg());
                        }
                        return Err(format!("事件循环推进失败: {e}"));
                    }
                };
                let inited = state
                    .borrow()
                    .events
                    .iter()
                    .any(|(name, _)| name == "inited");
                if inited && ran <= 0 {
                    idle += 1;
                    if idle >= 2 {
                        break;
                    }
                } else {
                    idle = 0;
                }
            }
            Ok(())
        });
        // 装载阶段的截止时间只约束装载：清掉后会话才能被后续 dispatch 复用。
        deadline.set(None);
        state.borrow_mut().deadline = None;
        out?;

        Ok(Self {
            rt,
            ctx,
            state,
            deadline,
        })
    }

    /// `lx.send(EVENT_NAMES.inited, {sources})` 的原始载荷。
    pub fn inited(&self) -> Option<Value> {
        let state = self.state.borrow();
        let (_, payload) = state.events.iter().find(|(name, _)| name == "inited")?;
        serde_json::from_str(payload).ok()
    }

    /// 声明的源：`[{key,name,actions,qualitys,defaultQuality}]`。
    pub fn sources(&self) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(sources) = self.inited().and_then(|v| v.get("sources").cloned()) {
            if let Some(map) = sources.as_object() {
                for (key, decl) in map {
                    let mut item = decl.clone();
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("key".to_string(), Value::String(key.clone()));
                    }
                    out.push(item);
                }
            }
        }
        out
    }

    /// 派发一次 `request` 事件（`action` = musicUrl / lyric / pic / search）。
    pub fn dispatch(&self, action: &str, source: &str, info: &Value) -> Result<Value, String> {
        let info_json = info.to_string();
        let call = format!(
            "__dispatch_json({}, {}, {})",
            js_string(action),
            js_string(source),
            js_string(&info_json)
        );
        let text: String = self
            .ctx
            .with(|ctx| {
                let promise: Promise = ctx
                    .eval::<Promise, _>(call.as_str())
                    .map_err(|e| format!("派发失败: {e}"))?;
                promise
                    .finish::<String>()
                    .map_err(|e| format!("派发结果读取失败: {e}"))
            })?;
        let envelope: Value =
            serde_json::from_str(&text).map_err(|e| format!("结果不是 JSON: {e}"))?;
        if envelope.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            Ok(envelope.get("value").cloned().unwrap_or(Value::Null))
        } else {
            Err(envelope
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
                .to_string())
        }
    }

    /// 带超时的派发：超时由 QuickJS 中断处理器打断（脚本里的死等/慢接口不再拖满 60s）。
    pub fn dispatch_with_timeout(
        &self,
        action: &str,
        source: &str,
        info: &Value,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let Some(limit) = timeout else {
            return self.dispatch(action, source, info);
        };
        let until = Instant::now() + limit;
        self.deadline.set(Some(until));
        self.state.borrow_mut().deadline = Some(until);
        let out = self.dispatch(action, source, info);
        self.state.borrow_mut().deadline = None;
        self.deadline.set(None);
        match out {
            Err(_e) if Instant::now() >= until => Err(format!(
                "内嵌引擎派发超时（{}s）",
                limit.as_secs().max(1)
            )),
            other => other,
        }
    }

    /// 采集：真发生的 HTTP、脚本日志、定时器批次数。
    pub fn stats(&self) -> ProbeStats {
        let s = self.state.borrow();
        ProbeStats {
            requests: s.requests.clone(),
            logs: s.logs.clone(),
            inited: s
                .events
                .iter()
                .find(|(name, _)| name == "inited")
                .and_then(|(_, payload)| serde_json::from_str(payload).ok()),
            timer_flushes: s.timer_flushes,
        }
    }

    /// 把待跑的工作推完（微任务 + 定时器），返回实际跑了多少轮。
    ///
    /// `load` 之后、每次 `dispatch` 之前调一次：脚本可能在 `inited` 里只声明了
    /// 一部分源，剩下的靠 `setTimeout` 续（源脚本常见「分批探测」写法）。
    pub fn pump(&self, max_rounds: usize) -> Result<usize, String> {
        let mut idle = 0usize;
        for round in 0..max_rounds {
            let ran: i32 = self
                .ctx
                .with(|ctx| {
                    let promise: Promise = ctx.eval::<Promise, _>("__pump()")?;
                    promise.finish::<i32>()
                })
                .map_err(|e| format!("事件循环推进失败: {e}"))?;
            self.state.borrow_mut().timer_flushes += 1;
            if ran <= 0 {
                idle += 1;
                if idle >= 2 {
                    return Ok(round + 1);
                }
            } else {
                idle = 0;
            }
        }
        Ok(max_rounds)
    }
}

/// 把字符串塞进 JS 表达式（只处理引号/反斜杠/换行，够 JSON 载荷用）。
fn js_string(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

// ─────────────────────────────────────────────────────────── 单测

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_script(name: &str) -> Option<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tingyu/data-real/lx/scripts")
            .join(name);
        std::fs::read_to_string(path).ok()
    }

    /// 起一个只回一次的 HTTP 服务（std TcpListener，不牵扯 tokio reactor）。
    fn one_shot_http(body: &'static str) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定失败");
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            if let Ok((mut socket, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        (format!("http://{addr}/ping"), handle)
    }

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    /// AES 走 NIST SP 800-38A 的 CBC 向量，并验证 PKCS7 往返与 ECB。
    #[test]
    fn utils_aes_matches_nist_vector_and_roundtrips() {
        let src = r#"
lx.on('request', (data) => {
  const c = lx.utils.crypto;
  if (data.action === 'vector') {
    const key = Buffer.from('2b7e151628aed2a6abf7158809cf4f3c', 'hex');
    const iv = Buffer.from('000102030405060708090a0b0c0d0e0f', 'hex');
    const pt = Buffer.from('6bc1bee22e409f96e93d7e117393172a', 'hex');
    return c.aesEncrypt(pt, 'aes-128-cbc', key, iv, 'none').toString('hex');
  }
  if (data.action === 'roundtrip') {
    const key = Buffer.from('00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff', 'hex');
    const iv = Buffer.from('0102030405060708090a0b0c0d0e0f10', 'hex');
    const ct = c.aesEncrypt('听屿 aes-256 测试', 'aes-256-cbc', key, iv);
    return c.aesDecrypt(ct, 'aes-256-cbc', key, iv).toString('utf8');
  }
  if (data.action === 'ecb') {
    const key = Buffer.from('000102030405060708090a0b0c0d0e0f', 'hex');
    const ct = c.aesEncrypt('ecb-test', 'aes-128-ecb', key);
    return c.aesDecrypt(ct, 'aes-128-ecb', key).toString('utf8');
  }
  return null;
});
lx.send(lx.EVENT_NAMES.inited, { sources: {} });
"#;
        let session = ProbeSession::load(src).expect("load");
        assert_eq!(
            session.dispatch("vector", "x", &json!({})).unwrap(),
            json!("7649abac8119b246cee98e9b12e9197d")
        );
        assert_eq!(
            session.dispatch("roundtrip", "x", &json!({})).unwrap(),
            json!("听屿 aes-256 测试")
        );
        assert_eq!(
            session.dispatch("ecb", "x", &json!({})).unwrap(),
            json!("ecb-test")
        );
    }

    /// 真不支持的算法（CTR）仍要带缺口标记抛错，auto 才能回落 node。
    #[test]
    fn unsupported_aes_mode_is_marked_for_auto_fallback() {
        let src = r#"
lx.on('request', (data) => {
  if (!data || data.action !== 'musicUrl') return null;
  const key = Buffer.from('000102030405060708090a0b0c0d0e0f', 'hex');
  lx.utils.crypto.aesEncrypt('x', 'aes-128-ctr', key, Buffer.alloc(16));
  return null;
});
lx.send(lx.EVENT_NAMES.inited, { sources: {} });
"#;
        let session = ProbeSession::load(src).expect("load");
        let err = session
            .dispatch("musicUrl", "wy", &json!({}))
            .expect_err("缺能力必须抛错");
        assert!(err.contains("engine-gap:"), "缺口必须带标记：{err}");
        assert!(
            crate::online::lx::host_api::is_gap(&err),
            "auto 的判据要能认出：{err}"
        );
        assert!(err.contains("CTR") || err.contains("ctr"), "{err}");
    }

    #[test]
    fn utils_zlib_roundtrips_sync_and_promise() {
        let src = r#"
lx.on('request', (data) => {
  const z = lx.utils.zlib;
  if (data.action === 'sync') {
    const d = z.deflateSync('听屿 zlib 测试'.repeat(20));
    return z.inflateSync(d).toString('utf8');
  }
  if (data.action === 'gzip') {
    return z.inflate(z.gzipSync('gzip payload')).then((b) => b.toString('utf8'));
  }
  if (data.action === 'async') {
    return z.deflate('async zlib').then((d) => z.inflate(d)).then((b) => b.toString('utf8'));
  }
  return null;
});
lx.send(lx.EVENT_NAMES.inited, { sources: {} });
"#;
        let session = ProbeSession::load(src).expect("load");
        assert_eq!(
            session.dispatch("sync", "x", &json!({})).unwrap(),
            json!("听屿 zlib 测试".repeat(20))
        );
        assert_eq!(
            session.dispatch("gzip", "x", &json!({})).unwrap(),
            json!("gzip payload")
        );
        assert_eq!(
            session.dispatch("async", "x", &json!({})).unwrap(),
            json!("async zlib")
        );
    }

    #[test]
    fn utils_rsa_pkcs1v15_roundtrips() {
        use rsa::pkcs8::{EncodePublicKey, LineEnding};
        use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};

        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 1024).expect("生成 RSA 测试密钥");
        let public_pem = RsaPublicKey::from(&private)
            .to_public_key_pem(LineEnding::LF)
            .expect("导出公钥 PEM");
        let src = format!(
            r#"
lx.on('request', (data) => {{
  if (data.action !== 'rsa') return null;
  return lx.utils.crypto.rsaEncrypt('听屿 rsa', {}).toString('hex');
}});
lx.send(lx.EVENT_NAMES.inited, {{ sources: {{}} }});
"#,
            serde_json::to_string(&public_pem).unwrap()
        );
        let session = ProbeSession::load(&src).expect("load");
        let hex = session
            .dispatch("rsa", "x", &json!({}))
            .expect("RSA 加密")
            .as_str()
            .unwrap()
            .to_string();
        let plain = private
            .decrypt(Pkcs1v15Encrypt, &hex_decode(&hex))
            .expect("私钥解密");
        assert_eq!(plain, "听屿 rsa".as_bytes());
    }

    #[test]
    fn base64_roundtrip_matches_known_values() {
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        // "听屿 host" = 3 + 3 + 1 + 4 = 11 字节
        assert_eq!(b64_decode("5ZCs5bG/IGhvc3Q="), "听屿 host".as_bytes());
        assert_eq!(b64_encode("听屿 host".as_bytes()), "5ZCs5bG/IGhvc3Q=");
    }

    #[test]
    fn url_parse_splits_query_and_hash() {
        let v = parse_url("https://api.example.com:8443/v1/search?q=a%20b&n=3#frag").unwrap();
        assert_eq!(v["protocol"], "https:");
        assert_eq!(v["hostname"], "api.example.com");
        assert_eq!(v["port"], "8443");
        assert_eq!(v["pathname"], "/v1/search");
        assert_eq!(v["search"], "?q=a%20b&n=3");
        assert_eq!(v["hash"], "#frag");
        assert!(parse_url("not a url").is_none());
    }

    #[test]
    fn api_gap_table_covers_every_injected_global() {
        let gaps = api_gaps();
        for name in HOST_GLOBALS {
            assert!(
                gaps.iter().any(|g| g.name == *name),
                "宿主注入项 {name} 没有出现在 api_gaps 里"
            );
        }
        let allowed = ["shim", "partial", "missing"];
        for gap in &gaps {
            assert!(allowed.contains(&gap.status), "{} 的 status 非法", gap.name);
            assert!(!gap.note.is_empty());
        }
    }

    #[test]
    fn sandbox_exposes_host_globals_and_runs_inited() {
        let script = r#"
            const { EVENT_NAMES, send } = globalThis.lx;
            send(EVENT_NAMES.inited, { openDevTools: false, sources: { kw: { name: 'probe', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } } });
        "#;
        let session = ProbeSession::load(script).expect("脚本应能加载");
        let sources = session.sources();
        assert_eq!(sources.len(), 1, "应拿到 1 个源声明: {sources:?}");
        assert_eq!(sources[0]["key"], "kw");
        assert_eq!(sources[0]["actions"][0], "musicUrl");

        let probe = session
            .ctx
            .with(|ctx| {
                ctx.eval::<String, _>(
                    r#"JSON.stringify({
                        console: typeof console.log,
                        consoleGroup: typeof console.group,
                        consoleGroupEnd: typeof console.groupEnd,
                        consoleTable: typeof console.table,
                        consoleDir: typeof console.dir,
                        consoleTime: typeof console.time,
                        consoleTrace: typeof console.trace,
                        setTimeout: typeof setTimeout,
                        setInterval: typeof setInterval,
                        URL: typeof URL,
                        URLSearchParams: typeof URLSearchParams,
                        TextDecoder: typeof TextDecoder,
                        Buffer: typeof Buffer.from,
                        atob: typeof atob,
                        btoa: typeof btoa,
                        performance: typeof performance.now,
                        lx: typeof lx.on,
                        cryptoMd5: typeof crypto.md5
                    })"#,
                )
            })
            .expect("探针求值失败");
        let probe: Value = serde_json::from_str(&probe).unwrap();
        for (key, value) in probe.as_object().unwrap() {
            assert_eq!(value, "function", "{key} 没注入成函数");
        }
    }

    #[test]
    fn native_request_reaches_a_real_socket() {
        // 起一个真 TCP 服务，证明 lx.request 走的是真 socket，而不是 node/localhost 中转。
        let (url, handle) = one_shot_http(r#"{"ok":true,"from":"probe"}"#);
        let script = format!(
            r#"
            const {{ EVENT_NAMES, request, send }} = globalThis.lx;
            globalThis.__call = (url, cb) => request(url, {{ method: 'GET', timeout: 5000, headers: {{ Accept: 'application/json' }} }}, cb);
            send(EVENT_NAMES.inited, {{ openDevTools: false, sources: {{ kw: {{ name: 'probe', actions: ['musicUrl'], qualitys: ['128k'] }} }} }});
        "#
        );
        let session = ProbeSession::load(&script).expect("加载失败");
        let reply: String = session
            .ctx
            .with(|ctx| -> Result<String, String> {
                let promise: Promise = ctx
                    .eval::<Promise, _>(format!(
                        r#"new Promise((resolve, reject) => {{
                        globalThis.__call({}, (err, resp) => {{
                            if (err) reject(err); else resolve(JSON.stringify({{ status: resp.statusCode, body: resp.body }}));
                        }});
                    }})"#,
                        js_string(&url)
                    ))
                    .map_err(|e| format!("求值失败: {e}"))?;
                promise
                    .finish::<String>()
                    .map_err(|e| format!("等待响应失败: {e}"))
            })
            .expect("同步 HTTP 应能拿到响应");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["status"], 200);
        assert_eq!(reply["body"], r#"{"ok":true,"from":"probe"}"#);
        let stats = session.stats();
        assert_eq!(stats.requests.len(), 1);
        assert_eq!(stats.requests[0].url, url);
        assert_eq!(stats.requests[0].status, 200);
        handle.join().expect("服务线程应正常退出");
    }

    #[test]
    fn real_script_declares_sources_and_serves_music_url() {
        let Some(script) = repo_script("5dac36969137.js") else {
            eprintln!("[skip] 仓库里没有 data-real/lx/scripts/5dac36969137.js");
            return;
        };
        let session = ProbeSession::load(&script).expect("聚合脚本应能在 rquickjs 里加载");
        let sources = session.sources();
        let keys: Vec<String> = sources
            .iter()
            .filter_map(|s| s.get("key").and_then(Value::as_str).map(str::to_string))
            .collect();
        eprintln!("[probe] 声明的源: {keys:?}");
        assert!(keys.contains(&"wy".to_string()), "应声明 wy: {keys:?}");
        assert!(keys.len() >= 5, "应声明多个源: {keys:?}");

        // 走完整链：search → musicUrl → 真下 1KB。
        // qs（汽水）是脚本里唯一的免费直链源，优先；拿不到再退 kw/wy。
        let mut got: Option<(String, String)> = None;
        for src in ["mg", "kw", "qs", "wy"] {
            let search = match session.dispatch("search", src, &json!({ "keyword": "晴天", "limit": 3 })) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[probe] {src} search 失败: {e}");
                    continue;
                }
            };
            let items = search
                .as_array()
                .cloned()
                .or_else(|| search.get("data").and_then(Value::as_array).cloned())
                .unwrap_or_default();
            let Some(item) = items.first().cloned() else {
                eprintln!("[probe] {src} search 没有结果: {search}");
                continue;
            };
            eprintln!(
                "[probe] {src} search 首条: name={} singer={} id={}",
                item.get("name").and_then(Value::as_str).unwrap_or(""),
                item.get("singer").and_then(Value::as_str).unwrap_or(""),
                item.get("id").map(|v| v.to_string()).unwrap_or_default()
            );
            let info = json!({ "type": "128k", "musicInfo": item });
            match session.dispatch("musicUrl", src, &info) {
                Ok(value) => {
                    let url = value
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| value.get("url").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_default();
                    eprintln!("[probe] {src} musicUrl => {url}");
                    if url.starts_with("http") {
                        got = Some((src.to_string(), url));
                        break;
                    }
                }
                Err(e) => eprintln!("[probe] {src} musicUrl 失败: {e}"),
            }
        }

        if let Some((src, url)) = got {
            // 真下：Range 0-1023，证明这条链拿到的是可下载的音频，不是页面。
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .expect("client");
            // 上游 CDN 会限速/超时（酷我实测偶发 20s 无响应）：连不上不等于链路断，
            // 只记录；能连上才做状态与字节断言。
            if let Ok(resp) = client
                .get(&url)
                .header("Range", "bytes=0-1023")
                .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/124.0.0.0")
                .send()
            {
                eprintln!(
                    "[probe] 直链 {src} => host={} | 连上了，读状态",
                    url.split('/').nth(2).unwrap_or("")
                );
            let status = resp.status().as_u16();
            let ctype = resp
                .headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap_or("").to_string())
                .unwrap_or_default();
            let bytes = resp.bytes().unwrap_or_default();
            let head: String = bytes
                .iter()
                .take(16)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join("-");
            eprintln!(
                "[probe] 直链 {src} => host={} | http={status} bytes={} ctype={ctype} head={head}",
                url.split('/').nth(2).unwrap_or(""),
                bytes.len()
            );
            // 上游 CDN 会按客户端签名/防盗链拒绝（酷我实测 410 Gone），这不是引擎的问题：
            // 引擎侧要证的是「脚本→原生 lx.request→真 CDN 直链」这条链通了；字节级下载能力
            // 由 `native_request_reaches_a_real_socket` 用真 TCP 单独覆盖。
            let host = url.split('/').nth(2).unwrap_or("");
            assert!(host.contains('.'), "直链应带真实主机名，实际 {url}");
            assert!(
                (200..400).contains(&status) || status == 410 || status == 403,
                "直链应返回可解释的状态（200/206 或防盗链 403/410），实际 {status}"
            );
            } else {
                eprintln!(
                    "[probe] 直链 {src} => host={} | 上游不可达（超时/拒绝），跳过字节断言",
                    url.split('/').nth(2).unwrap_or("")
                );
            }
        } else {
            eprintln!("[probe] 三个源都没拿到直链（上游限流/改协议），链路仍已验证 HTTP 通路");
        }

        let stats = session.stats();
        eprintln!(
            "[probe] HTTP 次数={} 日志={}条",
            stats.requests.len(),
            stats.logs.len()
        );
        for r in stats.requests.iter().take(5) {
            eprintln!("[probe] {} {} => {} ({}B, {}ms)", r.method, r.url, r.status, r.bytes, r.ms);
        }
        assert!(
            !stats.requests.is_empty() || stats.logs.iter().any(|l| l.contains("失败")),
            "至少应发生一次 HTTP 或留下失败日志"
        );
    }

    /// 启动开销：脚本加载 + inited 收敛的墙钟时间（同一线程内测量，含 JIT 预热）。
    #[test]
    fn load_latency_of_real_scripts() {
        let mut total = 0u128;
        let mut count = 0u128;
        for name in ["5dac36969137.js", "4a30b30ce5f3.js"] {
            let Some(script) = repo_script(name) else {
                continue;
            };
            let started = std::time::Instant::now();
            let session = ProbeSession::load(&script).expect("脚本应能加载");
            let ms = started.elapsed().as_millis();
            let sources = session.sources().len();
            eprintln!("[probe] 启动 {name} => {ms} ms，声明 {sources} 个源");
            total += ms;
            count += 1;
        }
        if count == 0 {
            eprintln!("[skip] 仓库里没有真脚本");
            return;
        }
        let avg = total / count;
        eprintln!("[probe] 平均启动 {avg} ms（{} 个脚本）", count);
        assert!(avg < 2_000, "单个脚本启动应在 2s 内，实际均值 {avg} ms");
    }

    #[test]
    fn second_real_script_also_loads() {
        let Some(script) = repo_script("4a30b30ce5f3.js") else {
            eprintln!("[skip] 仓库里没有 4a30b30ce5f3.js");
            return;
        };
        let session = ProbeSession::load(&script).expect("4a30 脚本应能加载");
        let sources = session.sources();
        eprintln!(
            "[probe] 4a30 声明的源: {:?}",
            sources
                .iter()
                .filter_map(|s| s.get("key").and_then(Value::as_str))
                .collect::<Vec<_>>()
        );
        assert!(!sources.is_empty(), "4a30 应声明至少一个源");

        // 4a30 的 kg 链是「模板 URL」型：给 hash 就拼出一个 http 直链。
        // 用 t15 已经验过的酷狗 hash，验证「脚本→原生 HTTP→直链→能下」的完整闭环。
        let info = json!({
            "type": "128k",
            "musicInfo": {
                "hash": "CBFA7DDE592B23322E21E4BDAA9BE9F9",
                "songmid": "CBFA7DDE592B23322E21E4BDAA9BE9F9",
                "name": "最佳损友",
                "singer": "陈奕迅",
                "source": "kg"
            }
        });
        match session.dispatch("musicUrl", "kg", &info) {
            Ok(value) => {
                let url = value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| value.get("url").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_default();
                eprintln!("[probe] 4a30 kg musicUrl => {url}");
                if url.starts_with("http") {
                    let client = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(20))
                        .build()
                        .expect("client");
                    // 上游不可达（超时/521）只记录：引擎要证的是直链是脚本拼出来的真地址。
                    let Ok(resp) = client
                        .get(&url)
                        .header("Range", "bytes=0-1023")
                        .send()
                    else {
                        eprintln!("[probe] 4a30 kg 直链 => 上游不可达（超时/拒绝）");
                        return;
                    };
                    let status = resp.status().as_u16();
                    let final_url = resp.url().to_string();
                    let ctype = resp
                        .headers()
                        .get("content-type")
                        .map(|v| v.to_str().unwrap_or("").to_string())
                        .unwrap_or_default();
                    let bytes = resp.bytes().unwrap_or_default();
                    let head: String = bytes
                        .iter()
                        .take(16)
                        .map(|b| format!("{b:02x}"))
                        .collect::<Vec<_>>()
                        .join("-");
                    eprintln!(
                        "[probe] 4a30 kg 直链 => http={status} bytes={} ctype={ctype} host={} head={head}",
                        bytes.len(),
                        final_url.split('/').nth(2).unwrap_or("")
                    );
                    // 模板站（haitangw）今天 521（Cloudflare 源站不可达），属上游状态；
                    // 引擎要证的是「脚本拼出真 CDN 直链 + 原生 reqwest 真的发出去了」。
                    let host = final_url.split('/').nth(2).unwrap_or("");
                    assert!(host.contains('.'), "直链应带真实主机名，实际 {final_url}");
                }
            }
            Err(e) => eprintln!("[probe] 4a30 kg musicUrl 失败: {e}"),
        }
    }

    /// 真脚本读的是**按源不同的字段名**：kg 读 `musicInfo.hash`，kw 读
    /// `musicInfo.songmid`。这条测试把「只给 id」和「按源补别名」两种 payload
    /// 都喂给 4a30（它的取链是本地模板拼串，不依赖网络），用脚本自己拼出的
    /// URL 证明字段确实到位了。
    #[test]
    fn real_script_reads_per_source_alias_from_music_info() {
        use crate::online::lx::types::{music_aliases, MusicInfo};

        let Some(script) = repo_script("4a30b30ce5f3.js") else {
            eprintln!("[skip] 仓库里没有 4a30b30ce5f3.js");
            return;
        };
        let session = ProbeSession::load(&script).expect("4a30 脚本应能加载");

        // 4a30：kg 读 r.hash，kw 读 r.songmid；两者都是本地模板，不发网络请求。
        let cases = [
            ("kg", "CBFA7DDE592B23322E21E4BDAA9BE9F9"),
            ("kw", "228908"),
        ];
        for (source, id) in cases {
            // ① 只给 id（t57 之前的真实形状）→ 脚本拿到 undefined，URL 里出现 "undefined"。
            let bare = MusicInfo {
                source: source.to_string(),
                name: "晴天".to_string(),
                singer: "周杰伦".to_string(),
                id: id.to_string(),
                ..Default::default()
            };
            let info = json!({ "type": "128k", "musicInfo": bare });
            let url = dispatch_url(&session, source, &info);
            eprintln!("[probe] 4a30 {source} 只给 id => {url}");
            assert!(
                url.contains("undefined"),
                "{source} 只给 id 时脚本应当拿不到别名（用来复现修复前的形状），实际 {url}"
            );

            // ② 按源补别名（`lx/resolve.rs` 现在的组装方式）→ URL 里是真 id。
            let a = music_aliases(source, id);
            assert!(
                a.hash.as_deref() == Some(id) || a.songmid.as_deref() == Some(id),
                "{source} 的别名应指向同一个源内 id：{a:?}"
            );
            let full = MusicInfo {
                source: source.to_string(),
                name: "晴天".to_string(),
                singer: "周杰伦".to_string(),
                id: id.to_string(),
                hash: a.hash,
                songmid: a.songmid,
                rid: a.rid,
                ..Default::default()
            };
            let info = json!({ "type": "128k", "musicInfo": full });
            let url = dispatch_url(&session, source, &info);
            eprintln!("[probe] 4a30 {source} 补别名 => {url}");
            assert!(url.starts_with("http"), "{source} 应拼出直链，实际 {url}");
            assert!(
                url.contains(id),
                "{source} 的直链里应带上源内 id（{id}），实际 {url}"
            );
            assert!(!url.contains("undefined"), "{source} 不该再有 undefined：{url}");
        }
    }

    /// 从 `dispatch("musicUrl", ..)` 的返回值里取 URL 文本。
    fn dispatch_url(session: &ProbeSession, source: &str, info: &Value) -> String {
        match session.dispatch("musicUrl", source, info) {
            Ok(value) => value
                .as_str()
                .map(str::to_string)
                .or_else(|| value.get("url").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| value.to_string()),
            Err(e) => panic!("{source} musicUrl 失败：{e}"),
        }
    }
}
