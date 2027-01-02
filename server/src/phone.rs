//! 같은 계정의 휴대폰 조작. claudy-link 실행기가 연 127.0.0.1 포트로 묻고 답을 받는다(규격은 link/src/phone.rs).

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 휴대폰의 느린 통신에서도 한 조각이 제한 시간 안에 끝날 크기
const PIECE: usize = 256 << 10;
/// 파일을 보내다 끊기면 이 동안 다시 이어 본다
const RETRY: Duration = Duration::from_secs(120);
const MAX: usize = 16 << 20;
/// phone_put 으로 보낼 수 있는 가장 큰 파일
const MAX_FILE: u64 = 2 << 30;

fn dir() -> std::path::PathBuf {
    crate::util::base_dir().join("link")
}

fn devices(d: &Path) -> Result<Vec<Value>, String> {
    let v: Value = std::fs::read_to_string(d.join("status.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or("기기 연결이 켜져 있지 않습니다. Claudy 설정 앱의 「계정」에서 로그인하세요")?;
    if v["state"] != "연결됨" {
        return Err(format!("기기 연결 상태가 「{}」 입니다. Claudy 설정 앱의 「계정」을 확인하세요", v["state"].as_str().unwrap_or("알 수 없음")));
    }
    Ok(v["devices"].as_array().cloned().unwrap_or_default())
}

fn takes(d: &Value) -> bool {
    d["offers"].as_array().is_some_and(|o| o.iter().any(|x| x == "phone"))
}

/// 조작할 수 있거나 조금만 하면 되는 휴대폰
pub fn list() -> Result<Value, String> {
    let l: Vec<Value> = devices(&dir())?
        .iter()
        .filter(|d| takes(d))
        .map(|d| {
            json!({ "name": d["name"], "online": d["online"], "ready": d["online"] == true && d["trusted"] == true,
                "todo": if d["trusted"] == true { "" } else { "이 PC 에서 끊은 휴대폰입니다. Claudy 의 「계정」에서 「다시 연결」을 누르면 됩니다" } })
        })
        .collect();
    Ok(json!({ "phones": l, "note": if l.is_empty() { "조작을 받는 휴대폰이 없습니다. 휴대폰 Claudy 의 「권한」에서 「PC 에서 이 휴대폰 조작」을 켜고 접근성 권한을 주어야 합니다" } else { "" } }))
}

fn pick(d: &Path, name: Option<&str>) -> Result<(String, u16), String> {
    let all = devices(d)?;
    let l: Vec<&Value> = all.iter().filter(|d| takes(d) && name.is_none_or(|n| d["name"] == n)).collect();
    let one = match l[..] {
        [] => return Err("그 휴대폰이 없거나 조작을 받지 않습니다. phone_list 로 확인하세요".into()),
        [x] => x,
        _ => return Err("휴대폰이 여러 대입니다. device 에 이름을 넣으세요".into()),
    };
    if one["trusted"] != true {
        return Err("이 PC 에서 끊은 휴대폰입니다. Claudy 의 「계정」에서 「다시 연결」을 누르세요".into());
    }
    let port = one["ports"]["phone"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or("이 휴대폰의 통로가 없습니다. 「계정」에서 끊었다가 다시 연결하세요")?;
    if one["online"] != true {
        return Err("휴대폰이 접속해 있지 않습니다. 휴대폰이 켜져 있고 인터넷에 연결되어 있는지 확인하세요".into());
    }
    Ok((one["name"].as_str().unwrap_or("휴대폰").into(), port))
}

pub struct Phone {
    s: TcpStream,
    pub name: String,
    dir: std::path::PathBuf,
    /// 휴대폰이 거절한 것이 아니라 통로가 끊겼다
    lost: bool,
}

impl Phone {
    pub async fn open(name: Option<&str>) -> Result<Phone, String> {
        Self::open_in(&dir(), name).await
    }

    async fn open_in(d: &Path, name: Option<&str>) -> Result<Phone, String> {
        let (name, port) = pick(d, name)?;
        let key = std::fs::read_to_string(d.join("phone.key")).map_err(|_| "휴대폰 조작 열쇠를 읽지 못했습니다. Claudy 설정 앱을 다시 켜세요")?;
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| "휴대폰 통로가 닫혀 있습니다. Claudy 설정 앱이 켜져 있는지 확인하세요")?;
        let _ = s.set_nodelay(true);
        s.write_all(format!("{key}\n").as_bytes()).await.map_err(|e| e.to_string())?;
        Ok(Phone { s, name, dir: d.to_path_buf(), lost: false })
    }

    pub async fn ask(&mut self, q: &Value, body: &[u8]) -> Result<(Value, Vec<u8>), String> {
        self.lost = true;
        let r = tokio::time::timeout(Duration::from_secs(50), self.talk(q, body)).await.map_err(|_| "휴대폰이 답하지 않습니다")?;
        self.lost = r.is_err();
        let (v, body) = r?;
        if v["ok"] != true {
            return Err(v["err"].as_str().unwrap_or("휴대폰이 거절했습니다").into());
        }
        Ok((v, body))
    }

    async fn talk(&mut self, q: &Value, body: &[u8]) -> Result<(Value, Vec<u8>), String> {
        let gone = |_| "휴대폰이 연결을 받지 않았습니다. 휴대폰 Claudy 의 「권한」에서 「PC 에서 이 휴대폰 조작」과 이 PC 의 스위치를 확인하세요".to_string();
        let q = q.to_string();
        let mut out = Vec::with_capacity(8 + q.len() + body.len());
        out.extend_from_slice(&(q.len() as u32).to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(q.as_bytes());
        out.extend_from_slice(body);
        self.s.write_all(&out).await.map_err(gone)?;
        let (j, b) = (self.s.read_u32().await.map_err(gone)? as usize, self.s.read_u32().await.map_err(gone)? as usize);
        if j > MAX || b > MAX {
            return Err("휴대폰의 답이 너무 큽니다".into());
        }
        let (mut json, mut body) = (vec![0; j], vec![0; b]);
        self.s.read_exact(&mut json).await.map_err(gone)?;
        self.s.read_exact(&mut body).await.map_err(gone)?;
        let v: Value = serde_json::from_slice(&json).map_err(|_| "휴대폰의 답을 읽지 못했습니다")?;
        Ok((v, body))
    }

    /// 끊긴 통로를 다시 연다. 이 조각을 시작한 지 RETRY 가 지나면 그만둔다
    async fn reopen(&mut self, since: tokio::time::Instant, mut why: String) -> Result<(), String> {
        while since.elapsed() < RETRY {
            tokio::time::sleep(Duration::from_secs(2)).await;
            match Self::open_in(&self.dir.clone(), Some(&self.name.clone())).await {
                Ok(p) => {
                    *self = p;
                    return Ok(());
                }
                Err(e) => why = e,
            }
        }
        Err(format!("파일을 보내다 끊겼습니다: {why}"))
    }

    /// 파일을 휴대폰의 다운로드 폴더에 넣는다. update 면 휴대폰의 Claudy 가 자기 새 판으로 설치한다
    pub async fn put(&mut self, path: &Path, update: bool) -> Result<Value, String> {
        let mut f = tokio::fs::File::open(path).await.map_err(|e| format!("파일을 열지 못했습니다: {e}"))?;
        let m = f.metadata().await.map_err(|e| e.to_string())?;
        if !m.is_file() || m.len() > MAX_FILE {
            return Err("폴더이거나 2GB 가 넘는 파일입니다".into());
        }
        let (id, name) = (uuid::Uuid::new_v4().to_string(), path.file_name().unwrap_or_default().to_string_lossy().to_string());
        let mut at = 0u64;
        let mut buf = vec![0; PIECE];
        loop {
            let mut n = 0;
            while n < PIECE {
                match f.read(&mut buf[n..]).await.map_err(|e| e.to_string())? {
                    0 => break,
                    k => n += k,
                }
            }
            let last = n < PIECE;
            let q = json!({ "op": "put", "id": id, "name": name, "at": at, "last": last, "use": if update { "update" } else { "" } });
            let since = tokio::time::Instant::now();
            let v = loop {
                match self.ask(&q, &buf[..n]).await {
                    Ok((v, _)) => break v,
                    // 이동 중에는 통신이 자주 끊긴다. 같은 조각부터 잇는다. 마지막 조각은 이미 처리됐을 수 있어 되풀이하지 않는다
                    Err(e) if self.lost && at > 0 && !last => self.reopen(since, e).await?,
                    // 설치가 되면 휴대폰의 Claudy 가 꺼졌다 켜지므로 답 없이 끊긴다
                    Err(_) if self.lost && update && last => return Ok(json!({ "ok": true, "note": "파일을 모두 보냈고 휴대폰의 Claudy 가 다시 켜지는 중입니다. 잠시 뒤 phone_read 의 info 로 확인하세요" })),
                    Err(e) => return Err(e),
                }
            };
            at += n as u64;
            if last {
                return Ok(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(devices: Value) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("claudy-phone-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("status.json"), json!({ "state": "연결됨", "devices": devices }).to_string()).unwrap();
        std::fs::write(d.join("phone.key"), "k1").unwrap();
        d
    }

    #[test]
    fn only_ready_phone_is_picked() {
        let dev = |n: &str, on: bool, ok: bool, o: Value| json!({"name": n, "online": on, "trusted": ok, "offers": o, "ports": {"phone": 5}});
        let p = json!(["phone"]);
        let at = |v: Value, n: Option<&str>| {
            let d = room(v);
            let r = pick(&d, n);
            std::fs::remove_dir_all(d).unwrap();
            r
        };
        assert_eq!(at(json!([dev("PC", true, true, json!(["ssh"])), dev("폰", true, true, p.clone())]), None).unwrap(), ("폰".into(), 5));
        assert!(at(json!([dev("PC", true, true, json!(["ssh"]))]), None).is_err());
        assert!(at(json!([dev("폰", true, false, p.clone())]), None).unwrap_err().contains("다시 연결"));
        assert!(at(json!([dev("폰", false, true, p.clone())]), None).unwrap_err().contains("접속해"));
        let two = json!([dev("가", true, true, p.clone()), dev("나", true, true, p)]);
        assert!(at(two.clone(), None).unwrap_err().contains("여러"));
        assert_eq!(at(two, Some("나")).unwrap().0, "나");
    }

    #[tokio::test]
    async fn file_is_sent_in_ordered_pieces_and_resumes() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let d = room(json!([{"name": "폰", "online": true, "trusted": true, "offers": ["phone"], "ports": {"phone": port}}]));
        let far = tokio::spawn(async move {
            let (mut got, mut cut) = (Vec::new(), false);
            'line: loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut k = [0; 3];
                s.read_exact(&mut k).await.unwrap();
                assert_eq!(&k, b"k1\n");
                loop {
                    let (j, b) = (s.read_u32().await.unwrap() as usize, s.read_u32().await.unwrap() as usize);
                    let (mut q, mut body) = (vec![0; j], vec![0; b]);
                    s.read_exact(&mut q).await.unwrap();
                    s.read_exact(&mut body).await.unwrap();
                    let q: Value = serde_json::from_slice(&q).unwrap();
                    let at = q["at"].as_u64().unwrap() as usize;
                    assert!(at <= got.len());
                    got.truncate(at);
                    got.extend(body);
                    // 두 번째 조각은 받고도 답하기 전에 끊긴다
                    if at == PIECE && !cut {
                        cut = true;
                        continue 'line;
                    }
                    let a = br#"{"ok":true}"#;
                    s.write_u32(a.len() as u32).await.unwrap();
                    s.write_u32(0).await.unwrap();
                    s.write_all(a).await.unwrap();
                    if q["last"] == true {
                        assert!(cut);
                        return got;
                    }
                }
            }
        });
        // 조각 크기의 꼭 두 배. 마지막 빈 조각으로 끝을 알린다
        let want: Vec<u8> = (0..2 * PIECE).map(|i| (i % 251) as u8).collect();
        let f = d.join("보낼 파일.bin");
        std::fs::write(&f, &want).unwrap();
        Phone::open_in(&d, None).await.unwrap().put(&f, false).await.unwrap();
        assert!(far.await.unwrap() == want);
        std::fs::remove_dir_all(d).unwrap();
    }
}
