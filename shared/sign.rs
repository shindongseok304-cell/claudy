// 설치 파일의 서명(Ed25519). 서버와 설정 앱이 함께 쓴다.
// 홈페이지나 GitHub 계정이 뚫려 판 목록과 설치 파일이 함께 바뀌어도, 서명 열쇠가 없으면 설치되지 않는다.

/// 공개 키. 짝이 되는 열쇠는 만든 사람의 컴퓨터에만 있다
#[allow(dead_code)]
pub const KEY: [u8; 32] = [0xb0, 0x6d, 0x00, 0xf3, 0xc8, 0x2d, 0xc6, 0x59, 0xc3, 0x18, 0x14, 0x30, 0xd1, 0x01, 0x9b, 0x3c, 0x11, 0x01, 0x3e, 0x38, 0xeb, 0x99, 0xf0, 0x40, 0x6c, 0x2c, 0x03, 0x8c, 0xff, 0xf3, 0x2f, 0x5e];

/// 서명하는 글. 판 번호와 파일 이름까지 넣어 옛 판을 새 판이라고 속이지 못하게 한다
pub fn message(version: &str, file: &str, size: u64, sha256: &str) -> String {
    format!("claudy-update-1\n{version}\n{file}\n{size}\n{}\n", sha256.to_ascii_lowercase())
}

#[allow(dead_code)]
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 판 목록의 한 항목(size, sha256, sig)이 우리가 서명한 것인지
#[allow(dead_code)]
pub fn good(key: &[u8; 32], version: &str, file: &str, item: &serde_json::Value) -> bool {
    let (Some(size), Some(sha), Some(sig)) = (item["size"].as_u64(), item["sha256"].as_str(), item["sig"].as_str()) else { return false };
    let raw: Option<Vec<u8>> = (sig.len() == 128 && sig.is_ascii()).then(|| (0..64).filter_map(|i| u8::from_str_radix(&sig[i * 2..i * 2 + 2], 16).ok()).collect());
    let Some(raw) = raw.and_then(|r| <[u8; 64]>::try_from(r).ok()) else { return false };
    ed25519_dalek::VerifyingKey::from_bytes(key).is_ok_and(|k| k.verify_strict(message(version, file, size, sha).as_bytes(), &ed25519_dalek::Signature::from_bytes(&raw)).is_ok())
}
