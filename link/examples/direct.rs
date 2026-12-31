//! 두 기기 사이의 직접 연결을 재는 도구. 배포하지 않는다. 말은 표준 입출력으로 주고받는다(ssh 로 옮긴다)
//! direct listen [받을 파일] | direct dial <MB | 보낼 파일>
use claudy_link::direct::{self, Direct};
use std::io::Write;
use std::time::Instant;

#[tokio::main]
async fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let d = Direct::new(true)?;
    let (sock, hello) = d.prepare().await?;
    let line = || {
        let mut l = String::new();
        std::io::stdin().read_line(&mut l).map_err(|e| e.to_string())?;
        serde_json::from_str::<serde_json::Value>(l.trim()).map_err(|e| e.to_string())
    };
    if a[1] == "listen" {
        let req = line()?;
        let (ep, _p) = d.listen(sock, &req)?;
        println!("{hello}");
        let _ = std::io::stdout().flush();
        let mut n = 0;
        while let Ok(Some(i)) = tokio::time::timeout(std::time::Duration::from_secs(20), ep.accept()).await {
            let Ok(c) = i.await else { continue };
            n += 1;
            let to = a.get(2).cloned();
            tokio::spawn(async move {
                while let Ok((mut s, mut r)) = c.accept_bi().await {
                    let to = to.clone();
                    tokio::spawn(async move {
                        let mut b = [0u8; 9];
                        r.read_exact(&mut b).await.unwrap();
                        let (up, size) = (b[0] == 1, u64::from_be_bytes(b[1..].try_into().unwrap()));
                        if up {
                            let mut got = 0;
                            let mut f = to.map(|p| std::fs::File::create(p).unwrap());
                            while let Ok(Some(k)) = r.read_chunk(1 << 20, true).await {
                                got += k.bytes.len() as u64;
                                if let Some(f) = &mut f {
                                    f.write_all(&k.bytes).unwrap();
                                }
                            }
                            let _ = s.write_all(&got.to_be_bytes()).await;
                        } else {
                            let k = vec![7u8; 1 << 20];
                            let mut left = size;
                            while left > 0 {
                                let n = left.min(1 << 20) as usize;
                                if s.write_all(&k[..n]).await.is_err() {
                                    return;
                                }
                                left -= n as u64;
                            }
                        }
                        let _ = s.finish();
                        let _ = s.stopped().await;
                    });
                }
            });
        }
        eprintln!("붙은 연결 {n}");
        ep.wait_idle().await;
        return Ok(());
    }
    let mb: u64 = a[2].parse().unwrap_or(0);
    println!("{hello}");
    let _ = std::io::stdout().flush();
    let reply = line()?;
    let t = Instant::now();
    let c = d.join(sock, &reply).await?;
    eprintln!("연결 {:.0}ms 상대 {} 왕복 {:.1}ms", t.elapsed().as_secs_f64() * 1e3, c.remote_address(), c.rtt().as_secs_f64() * 1e3);
    if mb == 0 {
        let data = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
        let (mut s, mut r) = c.open_bi().await.map_err(|e| e.to_string())?;
        s.write_all(&[&[1u8][..], &(data.len() as u64).to_be_bytes()].concat()).await.map_err(|e| e.to_string())?;
        s.write_all(&data).await.map_err(|e| e.to_string())?;
        let _ = s.finish();
        let mut got = [0u8; 8];
        r.read_exact(&mut got).await.map_err(|e| e.to_string())?;
        eprintln!("보냄 {} / {}", u64::from_be_bytes(got), data.len());
        c.close(0u32.into(), b"");
        return Ok(());
    }
    let only = std::env::var("UP").is_ok();
    for (up, lanes) in [(true, 1u64), (true, 8), (false, 1), (false, 8)] {
        if only && (!up || lanes > 1) {
            continue;
        }
        let t = Instant::now();
        let each = (mb << 20) / lanes;
        let mut js = tokio::task::JoinSet::new();
        for _ in 0..lanes {
            let c = c.clone();
            js.spawn(async move {
                let (mut s, mut r) = c.open_bi().await.unwrap();
                let mut h = vec![up as u8];
                h.extend(each.to_be_bytes());
                s.write_all(&h).await.unwrap();
                if up {
                    let k = vec![7u8; 1 << 20];
                    for _ in 0..each >> 20 {
                        s.write_all(&k).await.unwrap();
                    }
                }
                let _ = s.finish();
                while let Ok(Some(_)) = r.read_chunk(1 << 20, true).await {}
            });
        }
        while js.join_next().await.is_some() {}
        let p = c.stats().path;
        eprintln!("{} 흐름 {lanes}: {:.1} MB/s (잃은 묶음 {}, MTU {}, 창 {})", if up { "보내기" } else { "받기" }, mb as f64 / t.elapsed().as_secs_f64(), p.lost_packets, p.current_mtu, p.cwnd);
    }
    let _ = direct::SERVICE;
    c.close(0u32.into(), b"");
    Ok(())
}
