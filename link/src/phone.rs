//! PC 가 휴대폰을 조작할 때 주고받는 규격. 통로(noise) 위에서 묻고 답하기를 되풀이한다.
//!
//! 한 마디 = 머리글(JSON 길이 u32, 본문 길이 u32, 큰 자리 먼저) + JSON + 본문. 본문은 화면 그림이나 파일 조각이다.
//! 이 PC 의 다른 프로그램이 통로를 쓰지 못하도록, 로컬 포트에 붙는 쪽은 첫 줄에 열쇠 파일의 값을 먼저 보낸다.

use std::path::{Path, PathBuf};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const SERVICE: &str = "phone";
/// 휴대기기라는 표시. 접속을 받는 서비스가 아니고, 목록에서 PC 와 나누어 보이는 데만 쓴다
pub const MOBILE: &str = "mobile";
const MAX_JSON: usize = 4 << 20;
const MAX_BODY: usize = 16 << 20;

pub async fn read<S: AsyncRead + Unpin>(s: &mut S) -> Result<(String, Vec<u8>), String> {
    let gone = |_| "연결이 끝났습니다".to_string();
    let (j, b) = (s.read_u32().await.map_err(gone)? as usize, s.read_u32().await.map_err(gone)? as usize);
    if j > MAX_JSON || b > MAX_BODY {
        return Err("주고받는 내용이 너무 큽니다".into());
    }
    let (mut json, mut body) = (vec![0; j], vec![0; b]);
    s.read_exact(&mut json).await.map_err(gone)?;
    s.read_exact(&mut body).await.map_err(gone)?;
    Ok((String::from_utf8(json).map_err(|_| "글자가 깨졌습니다")?, body))
}

pub async fn write<S: AsyncWrite + Unpin>(s: &mut S, json: &str, body: &[u8]) -> Result<(), String> {
    if json.len() > MAX_JSON || body.len() > MAX_BODY {
        return Err("주고받는 내용이 너무 큽니다".into());
    }
    let mut out = Vec::with_capacity(8 + json.len() + body.len());
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(json.as_bytes());
    out.extend_from_slice(body);
    s.write_all(&out).await.map_err(|e| e.to_string())?;
    s.flush().await.map_err(|e| e.to_string())
}

pub fn key_path(dir: &Path) -> PathBuf {
    dir.join("phone.key")
}

/// 이 사용자만 읽는 열쇠 파일. 실행기가 켜질 때마다 새로 만든다
pub fn make_key(dir: &Path) -> Result<String, String> {
    let k = crate::util::rand_token();
    let (p, tmp) = (key_path(dir), dir.join(format!("phone.key.{}", std::process::id())));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let r = o.open(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, k.as_bytes())).and_then(|_| std::fs::rename(&tmp, &p));
    r.map(|_| k).map_err(|e| format!("휴대폰 조작 열쇠를 만들지 못했습니다: {e}"))
}

/// 로컬 포트에 붙은 프로그램이 열쇠를 아는가
pub async fn check_key<S: AsyncRead + Unpin>(s: &mut S, key: &str) -> bool {
    let mut got = vec![0u8; key.len() + 1];
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), s.read_exact(&mut got)).await;
    let same = got.iter().zip(key.as_bytes().iter().chain(b"\n")).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    matches!(r, Ok(Ok(_))) && !key.is_empty() && same
}
