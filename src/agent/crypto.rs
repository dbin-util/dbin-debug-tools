//! 纯 std 的 SHA-256 / HMAC-SHA256 / 会话密钥派生与流加密（XOR keystream），
//! 不引入任何第三方 crate，保持离线可构建与 wasm 体积最小。
//! 与目标 JVM 内 `tools/agent` 的 `AgentServer` 逐字节对齐。

/// FIPS 180-4 SHA-256。
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
pub fn sha256_hex(data: &[u8]) -> String {
    to_hex(&sha256(data))
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let bytes = s.as_bytes();
    let val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

pub fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 恒定时间字节比较，避免按位短路泄露 MAC / 哈希差异位置。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Vec::with_capacity(64 + msg.len());
    let mut opad = Vec::with_capacity(64 + 32);
    for b in k {
        ipad.push(b ^ 0x36);
        opad.push(b ^ 0x5c);
    }
    ipad.extend_from_slice(msg);
    let inner = sha256(&ipad);
    opad.extend_from_slice(&inner);
    sha256(&opad)
}

/// 会话密钥派生：keySeed = SHA-256(token)（服务端也只持久保存这个哈希），
/// 再按用途标签分离出服务端证明密钥、请求/响应 MAC 密钥与加密密钥。
pub fn session_keys(token: &str) -> ([u8; 32], [u8; 32], [u8; 32]) {
    let seed = sha256(token.as_bytes());
    let derive = |label: &[u8]| {
        let mut buf = Vec::with_capacity(label.len() + seed.len());
        buf.extend_from_slice(label);
        buf.extend_from_slice(&seed);
        sha256(&buf)
    };
    (derive(b"dbin-srv-v1:"), derive(b"dbin-mac-v1:"), derive(b"dbin-enc-v1:"))
}

/// Keystream = SHA-256(key || nonceRaw16 || counterBE8) 逐 32 字节块与数据异或。
pub fn xor_stream(data: &[u8], key: &[u8; 32], nonce_hex: &str) -> Option<Vec<u8>> {
    let nonce = from_hex(nonce_hex)?;
    if nonce.len() != 16 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u64 = 0;
    for chunk in data.chunks(32) {
        let mut input = Vec::with_capacity(32 + 16 + 8);
        input.extend_from_slice(key);
        input.extend_from_slice(&nonce);
        input.extend_from_slice(&counter.to_be_bytes());
        counter += 1;
        let stream = sha256(&input);
        for (i, b) in chunk.iter().enumerate() {
            out.push(b ^ stream[i]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_hmac_match_rfc_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 4231 Test Case 1
        assert_eq!(
            to_hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // RFC 4231 Test Case 2
        assert_eq!(
            to_hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn xor_stream_roundtrips_and_matches_cross_language_vectors() {
        // 与 Java AgentServer 和 Python E2E 共享的固定向量，锁定三种实现完全一致。
        let token = "0123456789abcdef".repeat(4);
        let nonce = "00112233445566778899aabbccddeeff";
        let (k_srv, k_mac, k_enc) = session_keys(&token);
        assert_eq!(
            to_hex(&hmac_sha256(&k_srv, format!("server\n14294\n{nonce}").as_bytes())),
            "a639efae0dc42c2ce7b2701aee1dc3fd7cffba1a1fc3537524ee68abf8848605"
        );
        let inner = format!("{{\"action\":\"version\",\"token\":\"{token}\",\"pid\":\"14294\"}}");
        let cipher_hex = to_hex(&xor_stream(inner.as_bytes(), &k_enc, nonce).unwrap());
        assert_eq!(
            cipher_hex,
            "4475065a93601a9bb229913d43b076fc18f643770071506520c417c6d3a419d328b387735ecc135c508c3feaef886235f1e8ad1d637a2555a464f2f6fbc02497bc5e5cbcb4ab6b8b06859930075704f6ba11746e0dbf7df621f9586a8975f5e7277ca863dd14a38810e1e2ba8d"
        );
        assert_eq!(
            to_hex(&hmac_sha256(&k_mac, format!("req\n{nonce}\n{cipher_hex}").as_bytes())),
            "98e5875d5da625718bffcc919e60d92f92af94832d1a5d94f666e510f9a656a0"
        );
        let decrypted = xor_stream(&from_hex(&cipher_hex).unwrap(), &k_enc, nonce).unwrap();
        assert_eq!(decrypted, inner.as_bytes());
    }
}
