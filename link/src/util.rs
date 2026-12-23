use base64::Engine;
use sha2::{Digest, Sha256};

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim().trim_end_matches('=')).ok()
}

pub fn rand_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("운영체제 난수를 읽지 못했습니다");
    b
}

pub fn rand_token() -> String {
    b64(&rand_bytes::<24>())
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// 기기 공개 키(base64url)의 지문. 화면에 보이는 짧은 이름표다
pub fn fingerprint(public: &str) -> String {
    let d = sha256(&[public.as_bytes()]);
    let hex: String = d[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12])
}

/// 두 기기가 서로를 승인할 때 양쪽 화면에 같은 값이 보여야 하는 확인 번호(6자리).
/// 중개 서버가 키를 바꿔치기하면 두 PC 의 번호가 달라진다
pub fn pair_code(a: &str, b: &str) -> String {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let d = sha256(&[b"claudy-link pair v1\n", lo.as_bytes(), b"\n", hi.as_bytes()]);
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000;
    format!("{n:06}")
}

/// URL 질의 값 인코딩(RFC 3986 unreserved 만 그대로)
pub fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn unpct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = if i + 3 <= b.len() { std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("") } else { "" };
                match u8::from_str_radix(hex, 16) {
                    Ok(v) if hex.len() == 2 => {
                        out.push(v);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a=1&b=2` 를 풀어 낸다
pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unpct(k), unpct(v))
        })
        .collect()
}

pub fn query_get<'a>(q: &'a [(String, String)], k: &str) -> Option<&'a str> {
    q.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_code_is_symmetric_and_six_digits() {
        let c = pair_code("aaa", "bbb");
        assert_eq!(c, pair_code("bbb", "aaa"));
        assert_eq!(c.len(), 6);
        assert_ne!(c, pair_code("aaa", "ccc"));
    }

    #[test]
    fn pct_round_trip() {
        let s = "http://127.0.0.1:5000/callback?x=1 2&한=글";
        assert_eq!(unpct(&pct(s)), s);
        assert_eq!(unpct("a+b%2"), "a b%2");
        let q = parse_query("code=ab%2Fc&state=x");
        assert_eq!(query_get(&q, "code"), Some("ab/c"));
        assert_eq!(query_get(&q, "none"), None);
    }

    #[test]
    fn fingerprint_shape() {
        let f = fingerprint("abc");
        assert_eq!(f.len(), 14);
        assert_eq!(f.matches('-').count(), 2);
    }
}
