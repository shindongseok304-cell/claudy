//! 「연결」에서 휴대폰을 골랐을 때 화면을 보고 누르고, 파일을 보낸다. claudy-link 실행기가 연 127.0.0.1 포트로 묻는다(규격은 link/src/phone.rs).
//! 휴대폰이 「PC에서 이 휴대폰 조작」을 켜 둔 때만 되고, 거절과 잠금은 휴대폰이 판단한다.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

const PIECE: usize = 256 << 10;
const MAX: usize = 16 << 20;
const MAX_FILE: u64 = 2 << 30;

/// 화면을 보는 동안 이어 쓰는 통로
static LINE: Mutex<Option<(String, TcpStream)>> = Mutex::new(None);

/// 직접 잇지 못했으면 그 까닭. 실행기가 상태에 적는다
fn blocked(d: &Path, public: &str) -> Option<String> {
    let st: Value = serde_json::from_str(&std::fs::read_to_string(d.join("status.json")).ok()?).ok()?;
    let one = st["devices"].as_array()?.iter().find(|x| x["public"] == public)?;
    (one["route"] == "none").then(|| format!("휴대폰과 직접 연결하지 못했습니다. {}", one["route_why"].as_str().unwrap_or("")))
}

fn open(d: &Path, public: &str) -> Result<TcpStream, String> {
    let st: Value = std::fs::read_to_string(d.join("status.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or("로그인이 필요합니다")?;
    let one = st["devices"].as_array().into_iter().flatten().find(|x| x["public"] == public).ok_or("계정에 없는 휴대폰입니다")?;
    if one["online"] != true {
        return Err("휴대폰이 꺼져 있거나 인터넷에 연결되어 있지 않습니다".into());
    }
    let port = one["ports"]["phone"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or("휴대폰의 「권한」에서 「PC 에서 이 휴대폰 조작」을 켜야 합니다")?;
    let key = std::fs::read_to_string(d.join("phone.key")).map_err(|_| "휴대폰 조작 열쇠를 읽지 못했습니다")?;
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|_| "휴대폰 통로가 닫혀 있습니다")?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(50)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(50)));
    s.write_all(format!("{key}\n").as_bytes()).map_err(|e| e.to_string())?;
    Ok(s)
}

fn talk(s: &mut TcpStream, q: &Value, body: &[u8]) -> std::io::Result<(Value, Vec<u8>)> {
    let q = q.to_string();
    let mut out = Vec::with_capacity(8 + q.len() + body.len());
    out.extend_from_slice(&(q.len() as u32).to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(q.as_bytes());
    out.extend_from_slice(body);
    s.write_all(&out)?;
    let mut n = [0u8; 8];
    s.read_exact(&mut n)?;
    let (j, b) = (u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize, u32::from_be_bytes([n[4], n[5], n[6], n[7]]) as usize);
    if j > MAX || b > MAX {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let (mut json, mut body) = (vec![0; j], vec![0; b]);
    s.read_exact(&mut json)?;
    s.read_exact(&mut body)?;
    Ok((serde_json::from_slice(&json)?, body))
}

/// 묻고 답을 받는다. again 이면 끊긴 통로를 한 번 다시 연다. 누르기는 두 번 갈 수 있어 다시 보내지 않는다
fn ask(d: &Path, public: &str, q: &Value, body: &[u8], again: bool) -> Result<(Value, Vec<u8>), String> {
    let mut line = LINE.lock().unwrap_or_else(|p| p.into_inner());
    let kept = line.take().filter(|l| l.0 == public).map(|l| l.1);
    let fresh = kept.is_none();
    let mut s = match kept {
        Some(s) => s,
        None => open(d, public)?,
    };
    let mut r = talk(&mut s, q, body);
    if r.is_err() && again && !fresh {
        s = open(d, public)?;
        r = talk(&mut s, q, body);
    }
    let (v, b) = r.map_err(|_| blocked(d, public).unwrap_or_else(|| "휴대폰이 답하지 않습니다. 휴대폰의 「장치」에서 이 PC의 「이 휴대폰 조작 허락」을 확인하세요".into()))?;
    *line = Some((public.into(), s));
    if v["ok"] != true {
        return Err(v["err"].as_str().unwrap_or("휴대폰이 거절했습니다").into());
    }
    Ok((v, b))
}

fn send(d: &Path, public: &str, path: &Path) -> Result<Value, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("파일을 열지 못했습니다. {e}"))?;
    let m = f.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() > MAX_FILE {
        return Err("폴더이거나 2GB가 넘는 파일입니다".into());
    }
    let id = format!("{:x}-{:x}", std::process::id(), chrono::Utc::now().timestamp_micros());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (mut at, mut buf) = (0u64, vec![0; PIECE]);
    loop {
        let mut n = 0;
        while n < PIECE {
            match f.read(&mut buf[n..]).map_err(|e| e.to_string())? {
                0 => break,
                k => n += k,
            }
        }
        let last = n < PIECE;
        // 받은 조각을 또 받으면 휴대폰이 같은 자리에 덮어쓰므로 마지막이 아니면 다시 보내도 된다
        let v = ask(d, public, &json!({"op": "put", "id": id, "name": name, "at": at, "last": last}), &buf[..n], !last)?.0;
        at += n as u64;
        if last {
            return Ok(json!({"saved": v["saved"]}));
        }
    }
}

pub fn dispatch(d: &Path, cmd: &str, args: &Value) -> Result<Value, String> {
    use base64::Engine;
    let public = args["public"].as_str().unwrap_or("");
    match cmd {
        "phone.shot" => {
            let (v, b) = ask(d, public, &json!({"op": "shot", "max": 1260, "view": true}), &[], true)?;
            Ok(json!({"width": v["width"], "height": v["height"], "image": base64::engine::general_purpose::STANDARD.encode(b)}))
        }
        "phone.act" => {
            let q = &args["q"];
            if !matches!(q["op"].as_str(), Some("tap" | "swipe" | "key" | "type" | "enter" | "wake")) {
                return Err("모르는 동작입니다".into());
            }
            Ok(ask(d, public, q, &[], false)?.0)
        }
        "phone.send" => send(d, public, Path::new(args["path"].as_str().unwrap_or(""))),
        "phone.close" => {
            *LINE.lock().unwrap_or_else(|p| p.into_inner()) = None;
            Ok(Value::Null)
        }
        _ => Err(format!("모르는 명령: {cmd}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 열쇠와 규격을 아는 가짜 휴대폰. 두 번째 물음 뒤에 통로를 끊어 다시 이어지는지도 본다
    #[test]
    fn talks_to_a_phone() {
        let d = std::env::temp_dir().join(format!("claudy-phone-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::fs::write(d.join("phone.key"), "k1").unwrap();
        std::fs::write(d.join("status.json"), json!({"devices": [{"public": "P", "online": true, "ports": {"phone": port}}, {"public": "Q", "online": true, "ports": {}}, {"public": "R", "online": false}]}).to_string()).unwrap();
        let got = std::sync::Arc::new(Mutex::new((Vec::<String>::new(), Vec::<u8>::new())));
        let g = got.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut k = [0; 3];
                s.read_exact(&mut k).unwrap();
                assert_eq!(&k, b"k1\n");
                for _ in 0..2 {
                    let mut n = [0u8; 8];
                    if s.read_exact(&mut n).is_err() {
                        break;
                    }
                    let mut j = vec![0; u32::from_be_bytes(n[..4].try_into().unwrap()) as usize];
                    let mut b = vec![0; u32::from_be_bytes(n[4..].try_into().unwrap()) as usize];
                    s.read_exact(&mut j).unwrap();
                    s.read_exact(&mut b).unwrap();
                    let q: Value = serde_json::from_slice(&j).unwrap();
                    let op = q["op"].as_str().unwrap().to_string();
                    let (a, pic): (Value, &[u8]) = match op.as_str() {
                        "shot" => (json!({"ok": true, "width": 1080, "height": 2520}), b"JPG"),
                        "tap" => (json!({"ok": false, "err": "잠김"}), b""),
                        _ => (json!({"ok": true, "saved": "Download/x"}), b""),
                    };
                    g.lock().unwrap().0.push(op);
                    g.lock().unwrap().1.extend(b);
                    let a = a.to_string();
                    s.write_all(&(a.len() as u32).to_be_bytes()).unwrap();
                    s.write_all(&(pic.len() as u32).to_be_bytes()).unwrap();
                    s.write_all(a.as_bytes()).unwrap();
                    s.write_all(pic).unwrap();
                }
            }
        });
        for _ in 0..3 {
            let v = dispatch(&d, "phone.shot", &json!({"public": "P"})).unwrap();
            assert_eq!((v["height"].as_u64(), v["image"].as_str()), (Some(2520), Some("SlBH")));
        }
        assert_eq!(dispatch(&d, "phone.act", &json!({"public": "P", "q": {"op": "tap", "x": 1, "y": 2}})).unwrap_err(), "잠김");
        assert!(dispatch(&d, "phone.act", &json!({"public": "P", "q": {"op": "password"}})).is_err());
        let f = d.join("큰 파일.bin");
        let data: Vec<u8> = (0..PIECE + 77).map(|i| i as u8).collect();
        std::fs::write(&f, &data).unwrap();
        dispatch(&d, "phone.close", &json!({})).unwrap();
        dispatch(&d, "phone.send", &json!({"public": "P", "path": f})).unwrap();
        assert_eq!(got.lock().unwrap().1, data);
        assert!(open(&d, "Q").unwrap_err().contains("조작") && open(&d, "R").unwrap_err().contains("꺼져") && open(&d, "Z").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
