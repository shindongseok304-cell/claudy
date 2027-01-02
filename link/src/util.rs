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

/// 이 PC 안(127.0.0.1, localhost, [::1])으로 가는 주소인가. 앞부분만 같은 다른 서버 이름은 걸러 낸다
pub fn is_loopback_url(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else { return false };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.contains('@') {
        return false;
    }
    let host = if let Some(v6) = auth.strip_prefix('[') { v6.split(']').next().unwrap_or("") } else { auth.split(':').next().unwrap_or("") };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// 바깥으로 나가는 통신은 암호화(TLS)된 주소만 쓴다. 암호화되지 않은 주소는 이 PC 안에서만 받는다
pub fn require_tls(url: &str, what: &str) -> Result<(), String> {
    let u = url.trim().to_ascii_lowercase();
    let secure = u.starts_with("https://") || u.starts_with("wss://");
    let local = (u.starts_with("http://") || u.starts_with("ws://")) && is_loopback_url(&u);
    if secure || local {
        return Ok(());
    }
    Err(format!("{what} 주소가 암호화되지 않은 주소입니다. https:// 또는 wss:// 로 시작해야 합니다"))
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

    #[test]
    fn plain_addresses_are_only_for_this_pc() {
        for ok in ["wss://relay.example.com", "https://a.b/c", "ws://127.0.0.1:8787", "http://localhost:1/x", "ws://[::1]:9/"] {
            assert!(require_tls(ok, "x").is_ok(), "{ok}");
        }
        for bad in ["ws://relay.example.com", "http://a.b", "ws://127.0.0.1.evil.com", "ws://127.0.0.1@evil.com", "ws://localhost.evil.com:80", "ftp://127.0.0.1", ""] {
            assert!(require_tls(bad, "x").is_err(), "{bad}");
        }
    }
}

/// 연결 서비스로 웹소켓을 연다. token 은 로그인 토큰이나 통로 번호이고, 어느 방인지 찾는 데만 쓴다
pub async fn open_ws(url: &str, token: &str) -> Result<crate::noise::Ws, String> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
    let mut req = url.into_client_request().map_err(|e| format!("연결 서비스 주소가 올바르지 않습니다: {e}"))?;
    if let Ok(v) = HeaderValue::from_str(&crate::route::of(token)) {
        req.headers_mut().insert(crate::route::HEADER, v);
    }
    match tokio::time::timeout(std::time::Duration::from_secs(15), tokio_tungstenite::connect_async(req)).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(e)) => Err(format!("중개 서버에 닿지 못했습니다: {e}")),
        Err(_) => Err("중개 서버가 응답하지 않습니다".into()),
    }
}
