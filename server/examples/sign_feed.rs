//! 판 목록의 설치 파일 항목에 서명한다. 서명 열쇠는 이 컴퓨터의 열쇠 파일에만 있다.
//! 만들기: sign_feed new <열쇠 파일>  (공개 키를 적는다. shared/sign.rs 에 넣는다)
//! 서명:   sign_feed sign <열쇠 파일> <판 목록>
#[path = "../../shared/sign.rs"]
mod sign;

use ed25519_dalek::{Signer, SigningKey};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["new", file] => {
            let mut b = [0u8; 32];
            getrandom::fill(&mut b).map_err(|e| e.to_string())?;
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            std::io::Write::write_all(&mut o.open(file)?, &b)?;
            println!("{}", sign::hex(SigningKey::from_bytes(&b).verifying_key().as_bytes()));
        }
        ["sign", key, list] => {
            let k = SigningKey::from_bytes(&std::fs::read(key)?.try_into().map_err(|_| "열쇠 파일이 아니다")?);
            if k.verifying_key().to_bytes() != sign::KEY {
                return Err("앱에 넣은 공개 키와 짝이 아니다".into());
            }
            let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(list)?)?;
            for r in v["releases"].as_array_mut().ok_or("판 목록이 아니다")? {
                let ver = r["version"].as_str().unwrap_or("").to_string();
                let Some(files) = r["files"].as_object_mut() else { continue };
                for (name, f) in files {
                    let m = sign::message(&ver, name, f["size"].as_u64().unwrap_or(0), f["sha256"].as_str().unwrap_or(""));
                    f["sig"] = sign::hex(&k.sign(m.as_bytes()).to_bytes()).into();
                }
            }
            std::fs::write(list, serde_json::to_string_pretty(&v)?)?;
        }
        _ => return Err("쓰는 법: sign_feed new <열쇠> | sign_feed sign <열쇠> <판 목록>".into()),
    }
    Ok(())
}
