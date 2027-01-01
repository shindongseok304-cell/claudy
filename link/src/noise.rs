//! 기기 사이 종단간 암호화 통로. Noise XX(X25519, ChaCha20-Poly1305, BLAKE2s).
//! 두 기기가 각자의 기기 키로 서로를 확인한다. 중개 서버는 암호문만 나른다.

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::util;

pub type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

const PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"claudy-link/1";
const CHUNK: usize = 32 * 1024;
const TAG_DATA: u8 = 0;
const TAG_CTRL: u8 = 1;

fn builder<'a>() -> Result<snow::Builder<'a>, String> {
    let params: snow::params::NoiseParams = PARAMS.parse().map_err(|e| format!("암호 설정 오류: {e}"))?;
    Ok(snow::Builder::new(params))
}

/// 새 기기 키(개인 키, 공개 키)
pub fn generate() -> Result<(Vec<u8>, Vec<u8>), String> {
    let kp = builder()?.generate_keypair().map_err(|e| format!("키를 만들지 못했습니다: {e}"))?;
    Ok((kp.private, kp.public))
}

/// 암호문을 나르는 길. 중개 서버의 웹소켓이거나, 내 다른 기기가 이어 준 QUIC 통로다
enum Wire {
    Ws(Box<Ws>),
    Hop(quinn::SendStream, quinn::RecvStream),
}

/// 암호문 한 덩어리의 가장 긴 길이(Noise 의 한계)
const MOST: usize = 65535;

async fn put(s: &mut quinn::SendStream, b: &[u8]) -> Result<(), String> {
    let mut m = (b.len() as u32).to_be_bytes().to_vec();
    m.extend_from_slice(b);
    s.write_all(&m).await.map_err(|e| format!("통로 쓰기 실패: {e}"))
}

async fn get(r: &mut quinn::RecvStream) -> Result<Vec<u8>, String> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n).await.map_err(|_| "통로가 닫혔습니다".to_string())?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MOST {
        return Err("암호문이 너무 깁니다".into());
    }
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).await.map_err(|_| "통로가 닫혔습니다".to_string())?;
    Ok(b)
}

impl Wire {
    async fn send(&mut self, b: Vec<u8>) -> Result<(), String> {
        match self {
            Wire::Ws(w) => w.send(Message::binary(b)).await.map_err(|e| format!("통로 쓰기 실패: {e}")),
            Wire::Hop(s, _) => put(s, &b).await,
        }
    }
    async fn recv(&mut self, secs: u64) -> Result<Vec<u8>, String> {
        match self {
            Wire::Ws(w) => recv_bin(w, secs).await,
            Wire::Hop(_, r) => tokio::time::timeout(std::time::Duration::from_secs(secs), get(r)).await.map_err(|_| "상대 기기가 응답하지 않습니다".to_string())?,
        }
    }
}

async fn recv_bin(ws: &mut Ws, secs: u64) -> Result<Vec<u8>, String> {
    loop {
        let m = tokio::time::timeout(std::time::Duration::from_secs(secs), ws.next())
            .await
            .map_err(|_| "상대 기기가 응답하지 않습니다".to_string())?;
        match m {
            Some(Ok(Message::Binary(b))) => return Ok(b.to_vec()),
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
            Some(Ok(Message::Text(t))) => return Err(format!("중개 서버가 통로를 닫았습니다: {}", t.as_str())),
            Some(Ok(_)) | None => return Err("통로가 닫혔습니다".into()),
            Some(Err(e)) => return Err(format!("통로 오류: {e}")),
        }
    }
}

enum Road {
    /// 중개 서버나 내 다른 기기를 거친다. 거치는 쪽은 암호문만 본다. 암호 상태가 커서 상자에 둔다
    Relay(Box<(Wire, snow::TransportState)>),
    /// 기기끼리 바로 잇는다. QUIC 이 암호화하고 상대는 direct 가 확인했다
    Direct(quinn::SendStream, quinn::RecvStream),
}

pub struct Channel {
    road: Road,
    /// 상대 기기의 공개 키(base64url). 핸드셰이크로 확인된 값이다
    pub remote: String,
    /// 내 다른 기기를 거쳐 온 통로
    pub hop: bool,
}

/// 통로 위에서 핸드셰이크를 한다. 상대 키가 맞는지는 부른 쪽이 remote 로 확인한다
pub async fn handshake(ws: Ws, initiator: bool, private: &[u8]) -> Result<Channel, String> {
    agree(Wire::Ws(Box::new(ws)), initiator, private).await
}

async fn agree(mut ws: Wire, initiator: bool, private: &[u8]) -> Result<Channel, String> {
    let hop = matches!(ws, Wire::Hop(..));
    let b = builder()?
        .local_private_key(private)
        .map_err(|e| format!("기기 키 오류: {e}"))?
        .prologue(PROLOGUE)
        .map_err(|e| format!("암호 설정 오류: {e}"))?;
    let mut hs = if initiator { b.build_initiator() } else { b.build_responder() }.map_err(|e| format!("암호 설정 오류: {e}"))?;
    let mut buf = vec![0u8; 1024];
    let mut scratch = vec![0u8; 1024];
    let bad = |e: snow::Error| format!("기기 확인에 실패했습니다: {e}");
    if initiator {
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        ws.send(buf[..n].to_vec()).await?;
        let m = ws.recv(20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        ws.send(buf[..n].to_vec()).await?;
    } else {
        let m = ws.recv(20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        ws.send(buf[..n].to_vec()).await?;
        let m = ws.recv(20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
    }
    let remote = hs.get_remote_static().map(util::b64).ok_or("상대 기기 키를 받지 못했습니다")?;
    let t = hs.into_transport_mode().map_err(bad)?;
    Ok(Channel { road: Road::Relay(Box::new((ws, t))), remote, hop })
}

impl Channel {
    pub(crate) fn direct(s: quinn::SendStream, r: quinn::RecvStream, remote: &str) -> Self {
        Channel { road: Road::Direct(s, r), remote: remote.into(), hop: false }
    }

    /// 내 다른 기기가 이어 준 통로 위에서 끝의 기기와 직접 암호를 정한다. 거치는 기기는 내용을 읽지 못하고 상대인 척하지도 못한다
    pub async fn over(self, initiator: bool, private: &[u8]) -> Result<Channel, String> {
        match self.road {
            Road::Direct(s, r) => agree(Wire::Hop(s, r), initiator, private).await,
            Road::Relay(_) => Err("거쳐 온 통로는 다시 거치지 않습니다".into()),
        }
    }

    /// 두 통로를 그대로 잇는다. 거치는 기기가 한다. (앞에서 뒤로, 뒤에서 앞으로 간 바이트)
    pub async fn splice(self, other: Channel) -> (u64, u64) {
        let (Road::Direct(mut s1, mut r1), Road::Direct(mut s2, mut r2)) = (self.road, other.road) else { return (0, 0) };
        async fn carry(r: &mut quinn::RecvStream, s: &mut quinn::SendStream, n: &std::sync::atomic::AtomicU64) {
            while let Ok(Some(c)) = r.read_chunk(256 * 1024, true).await {
                n.fetch_add(c.bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
                if s.write_chunk(c.bytes).await.is_err() {
                    return;
                }
            }
            let _ = s.finish();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.stopped()).await;
        }
        let (a, b) = (Default::default(), Default::default());
        tokio::select! {
            _ = carry(&mut r1, &mut s2, &a) => {}
            _ = carry(&mut r2, &mut s1, &b) => {}
        }
        (a.into_inner(), b.into_inner())
    }

    /// 중개 서버를 거치지 않는 통로인가
    pub fn is_direct(&self) -> bool {
        matches!(self.road, Road::Direct(..))
    }

    async fn send_frame(&mut self, tag: u8, data: &[u8]) -> Result<(), String> {
        let (ws, t) = match &mut self.road {
            Road::Relay(r) => (&mut r.0, &mut r.1),
            Road::Direct(s, _) => {
                let mut m = (data.len() as u32).to_be_bytes().to_vec();
                m.extend_from_slice(data);
                return s.write_all(&m).await.map_err(|e| format!("통로 쓰기 실패: {e}"));
            }
        };
        let mut plain = Vec::with_capacity(data.len() + 1);
        plain.push(tag);
        plain.extend_from_slice(data);
        let mut out = vec![0u8; plain.len() + 64];
        let n = t.write_message(&plain, &mut out).map_err(|e| format!("암호화 실패: {e}"))?;
        out.truncate(n);
        ws.send(out).await
    }

    async fn recv_frame(&mut self, secs: u64) -> Result<(u8, Vec<u8>), String> {
        let (ws, t) = match &mut self.road {
            Road::Relay(r) => (&mut r.0, &mut r.1),
            Road::Direct(_, r) => {
                let read = async {
                    let mut n = [0u8; 4];
                    r.read_exact(&mut n).await.map_err(|_| "통로가 닫혔습니다".to_string())?;
                    let n = u32::from_be_bytes(n) as usize;
                    if n > 1 << 20 {
                        return Err("제어 메시지가 너무 깁니다".into());
                    }
                    let mut b = vec![0u8; n];
                    r.read_exact(&mut b).await.map_err(|_| "통로가 닫혔습니다".to_string())?;
                    Ok((TAG_CTRL, b))
                };
                return tokio::time::timeout(std::time::Duration::from_secs(secs), read).await.map_err(|_| "상대 기기가 응답하지 않습니다".to_string())?;
            }
        };
        let m = ws.recv(secs).await?;
        let mut out = vec![0u8; m.len()];
        let n = t.read_message(&m, &mut out).map_err(|e| format!("복호화 실패: {e}"))?;
        if n == 0 {
            return Err("빈 메시지".into());
        }
        out.truncate(n);
        let tag = out.remove(0);
        Ok((tag, out))
    }

    /// 제어 메시지(JSON) 보내기
    pub async fn send_ctrl(&mut self, v: &serde_json::Value) -> Result<(), String> {
        self.send_frame(TAG_CTRL, v.to_string().as_bytes()).await
    }

    pub async fn recv_ctrl(&mut self) -> Result<serde_json::Value, String> {
        let (tag, data) = self.recv_frame(20).await?;
        if tag != TAG_CTRL {
            return Err("제어 메시지가 아닙니다".into());
        }
        serde_json::from_slice(&data).map_err(|e| format!("제어 메시지 해석 실패: {e}"))
    }

    pub async fn close(self) {
        match self.road {
            Road::Relay(r) => match r.0 {
                Wire::Ws(mut w) => drop((*w).close(None).await),
                Wire::Hop(mut s, _) => {
                    let _ = s.finish();
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), s.stopped()).await;
                }
            },
            // 보낸 말이 닿은 뒤에 닫는다
            Road::Direct(mut s, _) => {
                let _ = s.finish();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), s.stopped()).await;
            }
        }
    }

    /// 연결(PC 는 TCP, 휴대기기는 앱 안의 SSH)과 통로를 양방향으로 잇는다. 한쪽이 끝나면 둘 다 닫는다. (보낸 바이트, 받은 바이트)
    pub async fn pump<S: AsyncRead + AsyncWrite>(self, stream: S) -> (u64, u64) {
        let (mut tr, mut tw) = tokio::io::split(stream);
        let (ws, t) = match self.road {
            Road::Relay(r) => *r,
            Road::Direct(mut s, mut r) => {
                use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
                let (up, down) = (AtomicU64::new(0), AtomicU64::new(0));
                let send = async {
                    let mut b = vec![0u8; 64 * 1024];
                    while let Ok(n @ 1..) = tr.read(&mut b).await {
                        if s.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                        up.fetch_add(n as u64, Relaxed);
                    }
                };
                let recv = async {
                    while let Ok(Some(c)) = r.read_chunk(256 * 1024, true).await {
                        if tw.write_all(&c.bytes).await.is_err() {
                            break;
                        }
                        down.fetch_add(c.bytes.len() as u64, Relaxed);
                    }
                };
                tokio::select! {
                    _ = send => {}
                    _ = recv => {}
                }
                let _ = tw.shutdown().await;
                let _ = s.finish();
                // 끝에 보낸 것이 닿을 때까지 기다린다
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.stopped()).await;
                return (up.load(Relaxed), down.load(Relaxed));
            }
        };
        enum Tx {
            Ws(futures_util::stream::SplitSink<Ws, Message>),
            Hop(quinn::SendStream),
        }
        enum Rx {
            Ws(futures_util::stream::SplitStream<Ws>),
            Hop(quinn::RecvStream),
        }
        let (mut tx, mut rx) = match ws {
            Wire::Ws(w) => {
                let (a, b) = (*w).split();
                (Tx::Ws(a), Rx::Ws(b))
            }
            Wire::Hop(s, r) => (Tx::Hop(s), Rx::Hop(r)),
        };
        // 암호 상태는 잠깐씩만 잡는다. 보내기를 기다리는 동안에도 받기가 돌아야 양쪽이 함께 보낼 때 멈추지 않는다
        let t = std::sync::Mutex::new(t);
        let (mut up, mut down) = (0u64, 0u64);
        let send = async {
            let mut buf = vec![0u8; CHUNK + 1];
            buf[0] = TAG_DATA;
            while let Ok(n @ 1..) = tr.read(&mut buf[1..]).await {
                let mut out = vec![0u8; n + 65];
                let Ok(k) = t.lock().unwrap().write_message(&buf[..n + 1], &mut out) else { break };
                out.truncate(k);
                let sent = match &mut tx {
                    Tx::Ws(w) => w.send(Message::binary(out)).await.is_ok(),
                    Tx::Hop(s) => put(s, &out).await.is_ok(),
                };
                if !sent {
                    break;
                }
                up += n as u64;
            }
        };
        let recv = async {
            loop {
                let b = match &mut rx {
                    Rx::Ws(w) => match w.next().await {
                        Some(Ok(Message::Binary(b))) => b.to_vec(),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                        _ => break,
                    },
                    Rx::Hop(r) => match get(r).await {
                        Ok(b) => b,
                        Err(_) => break,
                    },
                };
                let mut out = vec![0u8; b.len()];
                let Ok(n) = t.lock().unwrap().read_message(&b, &mut out) else { break };
                if n == 0 || out[0] != TAG_DATA || tw.write_all(&out[1..n]).await.is_err() {
                    break;
                }
                down += (n - 1) as u64;
            }
        };
        tokio::select! {
            _ = send => {}
            _ = recv => {}
        }
        let _ = tw.shutdown().await;
        match &mut tx {
            Tx::Ws(w) => drop(w.close().await),
            Tx::Hop(s) => {
                let _ = s.finish();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.stopped()).await;
            }
        }
        (up, down)
    }
}
