//! 계정 열쇠. 연결 서비스가 계정마다 방을 따로 두므로, 기기는 붙을 때 어느 방인지 머리글로 알린다.
//! 이 값은 찾아가는 데만 쓴다. 들어가도 되는지는 로그인 토큰의 서명으로 정한다.
//! link 와 cloud 가 같은 파일을 쓴다.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

pub const HEADER: &str = "x-claudy-account";
/// 이어 붙기 표의 머리. ID 토큰과 헷갈리지 않는다
pub const KEEP: &str = "keep:";

pub fn hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 로그인 서비스가 다르면 계정 번호가 같아도 다른 방이다
pub fn account(iss: &str, sub: &str) -> String {
    hex(&[b"claudy account\n", iss.trim_start_matches("https://").as_bytes(), b"\n", sub.as_bytes()])
}

pub fn valid(a: &str) -> bool {
    a.len() == 64 && a.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 토큰에 적힌 내용. 서명을 보지 않으므로 방을 찾는 데만 쓴다
pub fn peek(token: &str) -> Option<serde_json::Value> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?).ok()
}

/// ID 토큰, 이어 붙기 표, 통로 번호에서 방을 찾는다. 뒤의 둘은 `방.무작위` 꼴이다. 모르면 빈 글
pub fn of(token: &str) -> String {
    let head = token.strip_prefix(KEEP).unwrap_or(token).split('.').next().unwrap_or("");
    if valid(head) {
        return head.to_string();
    }
    let v = peek(token).unwrap_or_default();
    match (v["iss"].as_str(), v["sub"].as_str()) {
        (Some(i), Some(s)) if !s.is_empty() => account(i, s),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_room() {
        let t = |iss: &str, sub: &str| format!("h.{}.s", URL_SAFE_NO_PAD.encode(serde_json::json!({ "iss": iss, "sub": sub }).to_string()));
        let g = of(&t("https://accounts.google.com", "1"));
        assert!(valid(&g));
        assert_eq!(g, of(&t("accounts.google.com", "1")), "구글은 발급자를 두 가지로 적는다");
        assert_ne!(g, of(&t("https://nid.naver.com", "1")));
        assert_eq!(of(&format!("{KEEP}{g}.abc")), g);
        assert_eq!(of(&format!("{g}.abc")), g);
        assert_eq!(of("keep:abc"), "");
        assert_eq!(of(""), "");
    }
}
