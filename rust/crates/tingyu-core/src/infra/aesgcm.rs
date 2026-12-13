//! AES-256 分组加密 + GCM（NIST SP 800-38D），只实现 `secret.rs` 需要的方向：
//! seal（加密 + 认证标签）与 open（验签 + 解密）。
//!
//! Go 版用 `cipher.NewGCM` 封装口令字段：`v2:` + base64(nonce||密文||tag)，
//! nonce 长度 12。离线 registry 里没有 aes-gcm crate，所以自带实现，
//! 并用 GCM 规范的标准向量自检。

use std::sync::OnceLock;

/// Go 的 `cipher.NewGCM` 默认 nonce 长度。
pub const GCM_NONCE_LEN: usize = 12;
/// GCM 认证标签长度。
pub const GCM_TAG_LEN: usize = 16;

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 == 1 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn gf_pow(mut a: u8, mut n: u32) -> u8 {
    let mut r = 1u8;
    while n > 0 {
        if n & 1 == 1 {
            r = gmul(r, a);
        }
        a = gmul(a, a);
        n >>= 1;
    }
    r
}

/// AES S-box 用「乘法逆元 + 仿射变换」现算，避免手抄 256 字节表出错。
fn build_sbox() -> [u8; 256] {
    let mut s = [0u8; 256];
    for x in 0..256usize {
        let inv = if x == 0 { 0 } else { gf_pow(x as u8, 254) };
        s[x] = inv
            ^ inv.rotate_left(1)
            ^ inv.rotate_left(2)
            ^ inv.rotate_left(3)
            ^ inv.rotate_left(4)
            ^ 0x63;
    }
    s
}

fn sbox(x: u8) -> u8 {
    static S: OnceLock<[u8; 256]> = OnceLock::new();
    S.get_or_init(build_sbox)[x as usize]
}

fn xtime(x: u8) -> u8 {
    if x & 0x80 != 0 {
        (x << 1) ^ 0x1b
    } else {
        x << 1
    }
}

fn add_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
    for i in 0..16 {
        state[i] ^= rk[i];
    }
}

fn sub_bytes(state: &mut [u8; 16]) {
    for b in state.iter_mut() {
        *b = sbox(*b);
    }
}

/// 行位移：state 平铺下标是 4*列 + 行，行 r 左移 r 格。
fn shift_rows(state: &mut [u8; 16]) {
    let old = *state;
    for r in 0..4 {
        for c in 0..4 {
            state[4 * c + r] = old[4 * ((c + r) % 4) + r];
        }
    }
}

fn mix_columns(state: &mut [u8; 16]) {
    for c in 0..4 {
        let i = 4 * c;
        let (a0, a1, a2, a3) = (state[i], state[i + 1], state[i + 2], state[i + 3]);
        state[i] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
        state[i + 1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
        state[i + 2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
        state[i + 3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
    }
}

/// AES-256 密钥扩展：Nk=8、Nr=14，共 60 个 32 位字。
fn expand_key(key: &[u8; 32]) -> [[u8; 16]; 15] {
    let mut w = [[0u8; 4]; 60];
    for i in 0..8 {
        w[i] = [key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]];
    }
    let mut rcon = 1u8;
    for i in 8..60 {
        let mut t = w[i - 1];
        if i % 8 == 0 {
            t = [t[1], t[2], t[3], t[0]];
            for b in t.iter_mut() {
                *b = sbox(*b);
            }
            t[0] ^= rcon;
            rcon = xtime(rcon);
        } else if i % 8 == 4 {
            for b in t.iter_mut() {
                *b = sbox(*b);
            }
        }
        for j in 0..4 {
            w[i][j] = w[i - 8][j] ^ t[j];
        }
    }
    let mut rk = [[0u8; 16]; 15];
    for r in 0..15 {
        for c in 0..4 {
            rk[r][4 * c..4 * c + 4].copy_from_slice(&w[4 * r + c]);
        }
    }
    rk
}

fn encrypt_with(rk: &[[u8; 16]; 15], block: &[u8; 16]) -> [u8; 16] {
    let mut s = *block;
    add_round_key(&mut s, &rk[0]);
    for round in 1..14 {
        sub_bytes(&mut s);
        shift_rows(&mut s);
        mix_columns(&mut s);
        add_round_key(&mut s, &rk[round]);
    }
    sub_bytes(&mut s);
    shift_rows(&mut s);
    add_round_key(&mut s, &rk[14]);
    s
}

/// 单块 AES-256 加密（GCM 的 CTR 与 H 都基于它）。
pub fn aes256_encrypt_block(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
    let rk = expand_key(key);
    encrypt_with(&rk, block)
}

/// GF(2^128) 乘法，约化多项式 R = 0xe1 || 0^120。
fn gf_mul128(x: u128, mut y: u128) -> u128 {
    let mut z = 0u128;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 == 1 {
            z ^= y;
        }
        let lsb = y & 1;
        y >>= 1;
        if lsb == 1 {
            y ^= 0xe1000000000000000000000000000000u128;
        }
    }
    z
}

fn inc32(ctr: &mut [u8; 16]) {
    let v = u32::from_be_bytes([ctr[12], ctr[13], ctr[14], ctr[15]]).wrapping_add(1);
    ctr[12..16].copy_from_slice(&v.to_be_bytes());
}

fn ctr_apply(rk: &[[u8; 16]; 15], j0: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut ctr = *j0;
    inc32(&mut ctr);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let ks = encrypt_with(rk, &ctr);
        for (i, b) in chunk.iter().enumerate() {
            out.push(b ^ ks[i]);
        }
        inc32(&mut ctr);
    }
    out
}

fn j0_for(nonce: &[u8]) -> [u8; 16] {
    let mut j0 = [0u8; 16];
    j0[..GCM_NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;
    j0
}

fn ghash_tag(
    rk: &[[u8; 16]; 15],
    h: u128,
    j0: &[u8; 16],
    aad: &[u8],
    ct: &[u8],
) -> [u8; GCM_TAG_LEN] {
    let mut y = 0u128;
    for chunk in aad.chunks(16) {
        let mut b = [0u8; 16];
        b[..chunk.len()].copy_from_slice(chunk);
        y = gf_mul128(y ^ u128::from_be_bytes(b), h);
    }
    for chunk in ct.chunks(16) {
        let mut b = [0u8; 16];
        b[..chunk.len()].copy_from_slice(chunk);
        y = gf_mul128(y ^ u128::from_be_bytes(b), h);
    }
    // 长度块 = (AAD 位长度) || (密文位长度)，各 64 位大端
    let len_block = ((aad.len() as u128) * 8) << 64 | ((ct.len() as u128) * 8);
    y = gf_mul128(y ^ len_block, h);
    let s = encrypt_with(rk, j0);
    let tag = u128::from_be_bytes(s) ^ y;
    tag.to_be_bytes()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// AES-256-GCM 封装：返回 `密文 || 16 字节 tag`（与 Go 的 `Seal` 同序）。
pub fn gcm_seal(key: &[u8; 32], nonce: &[u8], plaintext: &[u8]) -> Option<Vec<u8>> {
    gcm_seal_aad(key, nonce, &[], plaintext)
}

/// 带附加认证数据的封装（Go 侧目前不用 AAD，留着是为了对齐 `Seal` 的完整语义）。
pub fn gcm_seal_aad(
    key: &[u8; 32],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Option<Vec<u8>> {
    if nonce.len() != GCM_NONCE_LEN {
        return None;
    }
    let rk = expand_key(key);
    let h = u128::from_be_bytes(encrypt_with(&rk, &[0u8; 16]));
    let j0 = j0_for(nonce);
    let mut ct = ctr_apply(&rk, &j0, plaintext);
    let tag = ghash_tag(&rk, h, &j0, aad, &ct);
    ct.extend_from_slice(&tag);
    Some(ct)
}

/// AES-256-GCM 还原：输入 `密文 || tag`，验签失败返回 None（不吐明文）。
pub fn gcm_open(key: &[u8; 32], nonce: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    gcm_open_aad(key, nonce, &[], data)
}

/// 带附加认证数据的还原。
pub fn gcm_open_aad(key: &[u8; 32], nonce: &[u8], aad: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if nonce.len() != GCM_NONCE_LEN || data.len() < GCM_TAG_LEN {
        return None;
    }
    let (ct, tag) = data.split_at(data.len() - GCM_TAG_LEN);
    let rk = expand_key(key);
    let h = u128::from_be_bytes(encrypt_with(&rk, &[0u8; 16]));
    let j0 = j0_for(nonce);
    let want = ghash_tag(&rk, h, &j0, aad, ct);
    if !ct_eq(&want, tag) {
        return None;
    }
    Some(ctr_apply(&rk, &j0, ct))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn from_hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn aes256_fips197_block_vector() {
        let key: [u8; 32] = from_hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
            .try_into()
            .unwrap();
        let pt: [u8; 16] = from_hex("00112233445566778899aabbccddeeff")
            .try_into()
            .unwrap();
        let ct = aes256_encrypt_block(&key, &pt);
        assert_eq!(hex_of(&ct), "8ea2b7ca516745bfeafc49904b496089");
    }

    #[test]
    fn gcm_empty_plaintext_vector() {
        let key = [0u8; 32];
        let nonce = [0u8; 12];
        let out = gcm_seal(&key, &nonce, b"").unwrap();
        assert_eq!(hex_of(&out), "530f8afbc74536b9a963b4f1c4cb738b");
        assert!(gcm_open(&key, &nonce, &out).unwrap().is_empty());
    }

    #[test]
    fn gcm_one_block_vector() {
        let key = [0u8; 32];
        let nonce = [0u8; 12];
        let out = gcm_seal(&key, &nonce, &[0u8; 16]).unwrap();
        assert_eq!(
            hex_of(&out),
            "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
        );
        assert_eq!(gcm_open(&key, &nonce, &out).unwrap(), vec![0u8; 16]);
    }

    #[test]
    fn gcm_spec_test_case_15() {
        let key: [u8; 32] =
            from_hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308")
                .try_into()
                .unwrap();
        let nonce = from_hex("cafebabefacedbaddecaf888");
        // 用例 15 是「60 字节明文 + 20 字节 AAD」，长度块要同时写 AAD 与密文位数
        let aad = from_hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let pt = from_hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let want = "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
                    8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f66276fc6ece\
                    0f4e1768cddf8853bb2d551b";
        let out = gcm_seal_aad(&key, &nonce, &aad, &pt).unwrap();
        assert_eq!(hex_of(&out), want.replace(' ', ""));
        assert_eq!(gcm_open_aad(&key, &nonce, &aad, &out).unwrap(), pt);
        // AAD 不匹配必须验签失败
        assert!(gcm_open_aad(&key, &nonce, b"", &out).is_none());
        // 不带 AAD 的路径与空 AAD 等价
        assert_eq!(
            hex_of(&gcm_seal_aad(&key, &nonce, &[], &pt).unwrap()),
            hex_of(&gcm_seal(&key, &nonce, &pt).unwrap())
        );
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let key = [7u8; 32];
        let nonce = [9u8; 12];
        let mut out = gcm_seal(&key, &nonce, b"tingyu").unwrap();
        let last = out.len() - 1;
        out[last] ^= 0x01;
        assert!(gcm_open(&key, &nonce, &out).is_none());
    }

    #[test]
    fn bad_nonce_length_is_refused() {
        let key = [1u8; 32];
        assert!(gcm_seal(&key, &[0u8; 8], b"x").is_none());
        assert!(gcm_open(&key, &[0u8; 8], &[0u8; 20]).is_none());
    }
}
