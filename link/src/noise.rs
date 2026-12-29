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

pub struct Channel {
    ws: Ws,
    t: snow::TransportState,
    /// 상대 기기의 공개 키(base64url). 핸드셰이크로 확인된 값이다
    pub remote: String,
}

/// 통로 위에서 핸드셰이크를 한다. 상대 키가 맞는지는 부른 쪽이 remote 로 확인한다
pub async fn handshake(mut ws: Ws, initiator: bool, private: &[u8]) -> Result<Channel, String> {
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
        ws.send(Message::binary(buf[..n].to_vec())).await.map_err(|e| e.to_string())?;
        let m = recv_bin(&mut ws, 20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        ws.send(Message::binary(buf[..n].to_vec())).await.map_err(|e| e.to_string())?;
    } else {
        let m = recv_bin(&mut ws, 20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        ws.send(Message::binary(buf[..n].to_vec())).await.map_err(|e| e.to_string())?;
        let m = recv_bin(&mut ws, 20).await?;
        hs.read_message(&m, &mut scratch).map_err(bad)?;
    }
    let remote = hs.get_remote_static().map(util::b64).ok_or("상대 기기 키를 받지 못했습니다")?;
    let t = hs.into_transport_mode().map_err(bad)?;
    Ok(Channel { ws, t, remote })
}

impl Channel {
    async fn send_frame(&mut self, tag: u8, data: &[u8]) -> Result<(), String> {
        let mut plain = Vec::with_capacity(data.len() + 1);
        plain.push(tag);
        plain.extend_from_slice(data);
        let mut out = vec![0u8; plain.len() + 64];
        let n = self.t.write_message(&plain, &mut out).map_err(|e| format!("암호화 실패: {e}"))?;
        out.truncate(n);
        self.ws.send(Message::binary(out)).await.map_err(|e| format!("통로 쓰기 실패: {e}"))
    }

    async fn recv_frame(&mut self, secs: u64) -> Result<(u8, Vec<u8>), String> {
        let m = recv_bin(&mut self.ws, secs).await?;
        let mut out = vec![0u8; m.len()];
        let n = self.t.read_message(&m, &mut out).map_err(|e| format!("복호화 실패: {e}"))?;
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

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }

    /// 연결(PC 는 TCP, 휴대기기는 앱 안의 SSH)과 통로를 양방향으로 잇는다. 한쪽이 끝나면 둘 다 닫는다. (보낸 바이트, 받은 바이트)
    pub async fn pump<S: AsyncRead + AsyncWrite>(self, stream: S) -> (u64, u64) {
        let Channel { ws, t, .. } = self;
        let (mut tr, mut tw) = tokio::io::split(stream);
        let (mut tx, mut rx) = ws.split();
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
                if tx.send(Message::binary(out)).await.is_err() {
                    break;
                }
                up += n as u64;
            }
        };
        let recv = async {
            while let Some(Ok(m)) = rx.next().await {
                match m {
                    Message::Binary(b) => {
                        let mut out = vec![0u8; b.len()];
                        let Ok(n) = t.lock().unwrap().read_message(&b, &mut out) else { break };
                        if n == 0 || out[0] != TAG_DATA || tw.write_all(&out[1..n]).await.is_err() {
                            break;
                        }
                        down += (n - 1) as u64;
                    }
                    Message::Ping(_) | Message::Pong(_) => {}
                    _ => break,
                }
            }
        };
        tokio::select! {
            _ = send => {}
            _ = recv => {}
        }
        let _ = tw.shutdown().await;
        let _ = tx.close().await;
        (up, down)
    }
}
