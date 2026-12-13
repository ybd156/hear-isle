//! 标准 base64（带 `=` 填充），对应 Go 的 `base64.StdEncoding`。
//!
//! 离线 registry 里没有 base64 crate；这里只需要口令字段的编解码。
//! 解码按 Go 的宽松口径：忽略空白（`\r` / `\n` / 空格 / 制表符），
//! 其余非法字符、`=` 之后还有数据字符、余 1 个字符都直接判失败。

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn index_of(c: u8) -> Option<u8> {
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn decode(s: &str) -> Option<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::with_capacity(s.len());
    let mut pad = 0usize;
    for &c in s.as_bytes() {
        if c == b'\r' || c == b'\n' || c == b' ' || c == b'\t' {
            continue;
        }
        if c == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 {
            return None;
        }
        buf.push(index_of(c)?);
    }
    if pad > 2 || buf.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(buf.len() * 3 / 4);
    for chunk in buf.chunks(4) {
        let n = chunk.len();
        if n < 2 {
            return None;
        }
        let mut acc = 0u32;
        for (i, v) in chunk.iter().enumerate() {
            acc |= (*v as u32) << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if n > 2 {
            out.push((acc >> 8) as u8);
        }
        if n > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_padding() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        let cases: [&[u8]; 6] = [
            b"",
            b"f",
            b"fo",
            b"foo",
            b"Tingyu-Pass-9x",
            &[0u8, 255, 128],
        ];
        for case in cases {
            assert_eq!(decode(&encode(case)).unwrap(), case.to_vec());
        }
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode("!!!!").is_none());
        assert!(decode("Zg=a").is_none());
        assert!(decode("Z").is_none());
        // Go 的 DecodeString 会忽略换行
        assert_eq!(decode("Zm9v\nYmFy").unwrap(), b"foobar".to_vec());
    }
}
