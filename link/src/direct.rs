//! 기기끼리 직접 잇는 통로(QUIC). 파일, 화면, 터미널 내용이 중개 서버를 거치지 않는다.
//!
//! 1. 중개 서버를 거친 종단간 암호화 통로(noise)로 서로의 주소와 이번 실행의 인증서 지문을 알린다. 서버는 읽지 못한다
//! 2. 두 기기가 같은 때에 서로에게 UDP 를 보내 공유기와 방화벽에 자기가 건 통신의 답길을 만든다. 포트를 열거나 설정을 바꾸지 않는다
//! 3. 그 길 위에서 QUIC(TLS 1.3)로 붙는다. 양쪽 모두 1 에서 받은 지문의 인증서만 받아들인다
//!
//! 이어진 뒤에는 새 통로도 이 연결 안에서 열리므로 중개 서버에 아무것도 보내지 않는다.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quinn::rustls;
use quinn::{Connection, Endpoint, EndpointConfig, TransportConfig};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde_json::{Value, json};

use crate::noise::Channel;
use crate::util;

/// 직접 연결을 청하는 요청 이름
pub const SERVICE: &str = "direct";
/// 직접 잇지 못하는 두 기기 사이를 이어 달라고, 둘 다와 이어진 내 다른 기기에 청하는 이름
pub const HOP: &str = "hop";
/// 그 기기가 끝의 기기에 거는 이름
pub const HOPPED: &str = "hopped";
/// 자기의 바깥 주소를 알려 주는 공개 STUN 서버. 주소를 묻는 것 말고는 아무것도 보내지 않는다
const STUN: [(&str, u16); 2] = [("stun.l.google.com", 19302), ("stun.cloudflare.com", 3478)];
const PUNCH: &[u8] = b"claudy";
/// 걸어온 연결이 이만큼 지나도 붙지 않으면 되건다
const BACK: Duration = Duration::from_secs(3);
/// 내 공유기는 지나고 상대에게는 닿지 않을 만큼의 거리
const NEAR: u32 = 5;
pub use quinn::Connection as Link;

const WAIT: Duration = Duration::from_secs(8);
/// 직접 거는 일이 이만큼 걸리면 내 다른 기기를 거쳐 가는 길도 함께 알아본다
pub const SLOW: Duration = Duration::from_millis(2500);
/// 실패한 뒤 다시 해 보기까지
const REST: Duration = Duration::from_secs(60);

pub struct Direct {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
    conns: Mutex<HashMap<String, Vec<(Connection, Instant)>>>,
    /// 다시 해 볼 때, 까닭, 실패한 때
    failed: Mutex<HashMap<String, (Instant, String, Instant)>>,
    /// 한 기기에는 한 번에 하나만 건다
    busy: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    stun: bool,
    /// 양자내성 키 교환으로 건 연결의 번호
    strong: Mutex<HashSet<usize>>,
    /// 이어졌거나 잇지 못했음을 알린다
    pub news: tokio::sync::Notify,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Direct {
    pub fn new(stun: bool) -> Result<Arc<Self>, String> {
        let bad = |e: rcgen::Error| format!("인증서를 만들지 못했습니다: {e}");
        let k = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).map_err(bad)?;
        let c = rcgen::CertificateParams::new(vec!["claudy".to_string()]).and_then(|p| p.self_signed(&k)).map_err(bad)?;
        Ok(Arc::new(Direct { cert: c.der().clone(), key: k.serialize_der(), conns: Default::default(), failed: Default::default(), busy: Default::default(), stun, strong: Default::default(), news: Default::default() }))
    }

    /// 지금 이어져 있는 기기들
    pub fn all_live(&self) -> Vec<String> {
        let l: Vec<String> = lock(&self.conns).keys().cloned().collect();
        l.into_iter().filter(|p| self.live(p).is_some()).collect()
    }
    /// 지금 이어져 있는 직접 연결
    pub fn live(&self, peer: &str) -> Option<Connection> {
        let mut l = lock(&self.conns);
        let v = l.get_mut(peer)?;
        v.retain(|c| c.0.close_reason().is_none());
        v.last().map(|c| c.0.clone())
    }

    fn keep(&self, peer: &str, c: &Connection) {
        lock(&self.conns).entry(peer.into()).or_default().push((c.clone(), Instant::now()));
        lock(&self.failed).remove(peer);
    }

    /// 직접 잇지 못한 까닭. 이어져 있거나 아직 해 보지 않았으면 없다
    pub fn why(&self, peer: &str) -> Option<String> {
        lock(&self.failed).get(peer).map(|f| f.1.clone()).filter(|w| !w.is_empty())
    }

    /// 조금 전에 실패했으면 잠시 쉰다
    pub fn resting(&self, peer: &str) -> bool {
        lock(&self.failed).get(peer).is_some_and(|f| Instant::now() < f.0)
    }

    pub fn fail(&self, peer: &str, why: &str) {
        lock(&self.failed).insert(peer.into(), (Instant::now() + REST, why.into(), Instant::now()));
    }

    /// 상대가 답하지 않았다. 길이 막힌 것이 아니므로 곧 다시 해 본다
    pub fn pause(&self, peer: &str) {
        lock(&self.failed).insert(peer.into(), (Instant::now() + Duration::from_secs(3), String::new(), Instant::now()));
    }

    /// 마지막 실패가 그때보다 앞인가
    pub fn before(&self, peer: &str, t: Instant) -> bool {
        lock(&self.failed).get(peer).is_none_or(|f| f.2 < t)
    }

    pub fn turn(&self, peer: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.busy).entry(peer.into()).or_default().clone()
    }

    /// 끊긴 기기와의 직접 연결을 닫는다
    pub fn retain(&self, ok: impl Fn(&str) -> bool) {
        lock(&self.conns).retain(|k, v| {
            let y = ok(k);
            if !y {
                v.iter().for_each(|c| c.0.close(0u32.into(), b""));
            }
            y
        });
    }

    async fn offer(&self) -> Result<(UdpSocket, Vec<SocketAddr>), String> {
        let s = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.map_err(|e| format!("UDP 를 쓰지 못합니다: {e}"))?;
        // Windows 는 받는 자리가 64KB 뿐이라 빠르게 오는 묶음을 흘린다. 운영체제가 덜 주면 주는 만큼만 쓴다
        let b = socket2::SockRef::from(&s);
        let _ = b.set_recv_buffer_size(4 << 20);
        let _ = b.set_send_buffer_size(4 << 20);
        let port = s.local_addr().map_err(|e| e.to_string())?.port();
        let mut a: Vec<SocketAddr> = Vec::new();
        if self.stun {
            if let Some(o) = outside(&s).await {
                a.push(o);
            }
            if let Some(ip) = inside() {
                a.push((ip, port).into());
            }
        } else {
            a.push((Ipv4Addr::LOCALHOST, port).into());
        }
        a.dedup();
        if a.is_empty() {
            return Err("이 기기의 주소를 알아내지 못했습니다".into());
        }
        Ok((s.into_std().map_err(|e| e.to_string())?, a))
    }

    /// 소켓을 열고 상대에게 줄 말을 만든다
    pub async fn prepare(&self) -> Result<(UdpSocket, Value), String> {
        let (s, a) = self.offer().await?;
        let h = self.hello(&a);
        Ok((s, h))
    }

    /// 상대의 말을 받아 그 주소들에 한꺼번에 건다. 먼저 붙은 길을 쓴다
    pub async fn join(&self, sock: UdpSocket, reply: &Value) -> Result<Connection, String> {
        let (addrs, pin) = read(reply)?;
        let strong = reply["pq"] == true;
        let _punch = punch(&sock, &addrs, Duration::ZERO)?;
        let mut ep = Endpoint::new(EndpointConfig::default(), None, sock, Arc::new(quinn::TokioRuntime)).map_err(|e| e.to_string())?;
        ep.set_default_client_config(self.client(pin, strong)?);
        let mut tries = tokio::task::JoinSet::new();
        // 첫 묶음이 길이 열리기 전에 사라질 수 있어 조금 뒤 다시 건다. 먼저 붙은 것만 쓴다
        for after in [0, 1500, 3500] {
            for to in addrs.clone() {
                let ep = ep.clone();
                tries.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(after)).await;
                    ep.connect(to, "claudy").ok()?.await.ok()
                });
            }
        }
        let first = async {
            while let Some(r) = tries.join_next().await {
                if let Ok(Some(c)) = r {
                    return Some(c);
                }
            }
            None
        };
        let c = tokio::time::timeout(WAIT, first).await.ok().flatten().ok_or_else(|| "두 기기 사이의 공유기나 방화벽이 직접 연결을 막고 있습니다".to_string())?;
        if strong {
            lock(&self.strong).insert(c.stable_id());
        }
        Ok(c)
    }

    /// 양자내성 키 교환으로 이어졌나. 그때는 다른 키 교환을 목록에 두지 않으므로 이어졌다면 그것을 쓴 것이다
    pub fn is_strong(&self, c: &Connection) -> bool {
        lock(&self.strong).contains(&c.stable_id())
    }

    fn hello(&self, addrs: &[SocketAddr]) -> Value {
        json!({ "open": SERVICE, "ok": true, "addrs": addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>(), "cert": util::b64(&util::sha256(&[&self.cert])), "pq": true })
    }

    /// 상대가 걸어온 연결이 생길 때까지 기다린다
    pub async fn arrived(&self, peer: &str) -> Connection {
        loop {
            if let Some(c) = self.live(peer) {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// 거는 쪽. 중개 서버를 거친 통로로 주소를 주고받고 바로 붙는다.
    /// 어떤 망은 한쪽에서 걸 때만 이어진다. 그래서 받는 쪽도 잠시 뒤 되건다. back 은 그렇게 되거는 것이다
    pub async fn dial(&self, peer: &str, mut ch: Channel, back: bool) -> Result<Connection, String> {
        let r = async {
            let (sock, mut hello) = self.prepare().await?;
            if back {
                hello["back"] = true.into();
            }
            ch.send_ctrl(&hello).await?;
            let a = ch.recv_ctrl().await?;
            if a["ok"] != true {
                return Err("상대 기기의 Claudy 가 직접 연결을 모르는 이전 판입니다".to_string());
            }
            self.join(sock, &a).await
        }
        .await;
        ch.close().await;
        match r {
            Ok(c) => {
                self.keep(peer, &c);
                Ok(c)
            }
            Err(e) => {
                self.fail(peer, &e);
                Err(e)
            }
        }
    }

    /// 받는 쪽. 붙은 연결을 모두 넘긴다. 쓰지 않는 것은 건 쪽이 곧 닫는다
    pub async fn answer(&self, peer: &str, mut ch: Channel, req: &Value, mut each: impl FnMut(Connection)) -> Result<(), String> {
        let (sock, hello) = self.prepare().await?;
        let ep = self.listen(sock, req)?;
        ch.send_ctrl(&hello).await?;
        let end = tokio::time::Instant::now() + WAIT;
        let mut n = 0;
        while let Ok(Some(i)) = tokio::time::timeout_at(end, ep.0.accept()).await {
            if let Ok(Ok(c)) = tokio::time::timeout_at(end, i).await {
                self.keep(peer, &c);
                n += 1;
                each(c);
            }
        }
        ch.close().await;
        if n == 0 && self.live(peer).is_none() { Err("직접 연결이 들어오지 않았습니다".into()) } else { Ok(()) }
    }

    /// 걸어온 상대에게 되걸어야 하면 기다렸다가 알린다. 되건 것에는 다시 되걸지 않는다
    pub async fn unanswered(&self, peer: &str, req: &Value) -> bool {
        // 이어져 있으면 걸지 않는다. 새로 걸어왔으면 상대가 다시 켜진 것이므로 남은 연결은 죽은 것이다. 방금 붙은 것은 서로 동시에 건 것일 수 있다
        if let Some(v) = lock(&self.conns).get_mut(peer) {
            v.retain(|c| {
                let new = c.1.elapsed() < Duration::from_secs(5);
                if !new {
                    c.0.close(0u32.into(), b"");
                }
                new
            });
        }
        if req["back"] == true {
            return false;
        }
        tokio::time::sleep(BACK).await;
        self.live(peer).is_none()
    }

    /// 상대가 걸어올 문. 상대에게 먼저 보내 길을 만들어 둔다
    pub fn listen(&self, sock: UdpSocket, req: &Value) -> Result<(Endpoint, Punch), String> {
        let (addrs, pin) = read(req)?;
        let strong = req["pq"] == true;
        // 상대의 공유기는 아직 보낸 적 없는 곳에서 먼저 온 것을 받으면 그 주소로 나가는 문의 번호를 바꾸기도 한다.
        // 그래서 처음에는 내 공유기만 지나고 사라지게 보내고, 상대가 걸기 시작한 뒤에 멀리 보낸다
        let ttl = sock.ttl().map_err(|e| e.to_string())?;
        if sock.set_ttl(NEAR).is_ok() {
            for a in addrs.iter().chain(&addrs) {
                let _ = sock.send_to(PUNCH, a);
            }
            sock.set_ttl(ttl).map_err(|e| e.to_string())?;
        }
        let p = punch(&sock, &addrs, Duration::from_millis(2000))?;
        let ep = Endpoint::new(EndpointConfig::default(), Some(self.server(pin, strong)?), sock, Arc::new(quinn::TokioRuntime)).map_err(|e| e.to_string())?;
        Ok((ep, p))
    }

    fn client_tls(&self, pin: Vec<u8>, strong: bool) -> Result<rustls::ClientConfig, String> {
        rustls::ClientConfig::builder_with_provider(crypto(strong))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pin(pin)))
            .with_client_auth_cert(vec![self.cert.clone()], self.key())
            .map_err(|e| e.to_string())
    }

    fn client(&self, pin: Vec<u8>, strong: bool) -> Result<quinn::ClientConfig, String> {
        let t = self.client_tls(pin, strong)?;
        let q = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(t), first()?).map_err(|e| e.to_string())?;
        let mut c = quinn::ClientConfig::new(Arc::new(q));
        c.transport_config(transport());
        Ok(c)
    }

    fn server_tls(&self, pin: Vec<u8>, strong: bool) -> Result<rustls::ServerConfig, String> {
        let mut t = rustls::ServerConfig::builder_with_provider(crypto(strong))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| e.to_string())?
            .with_client_cert_verifier(Arc::new(Pin(pin)))
            .with_single_cert(vec![self.cert.clone()], self.key())
            .map_err(|e| e.to_string())?;
        t.ignore_client_order = true;
        Ok(t)
    }

    fn server(&self, pin: Vec<u8>, strong: bool) -> Result<quinn::ServerConfig, String> {
        let t = self.server_tls(pin, strong)?;
        let q = quinn::crypto::rustls::QuicServerConfig::with_initial(Arc::new(t), first()?).map_err(|e| e.to_string())?;
        let mut c = quinn::ServerConfig::with_crypto(Arc::new(q));
        c.transport_config(transport());
        Ok(c)
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }
}

/// 이어진 연결 안에 새 통로를 연다
pub async fn open(c: &Connection, peer: &str) -> Result<Channel, String> {
    let (s, r) = c.open_bi().await.map_err(|e| format!("직접 연결이 끊겼습니다: {e}"))?;
    Ok(Channel::direct(s, r, peer))
}

/// hop 과 이어진 연결 안에서 to 까지 간다. 암호는 to 와 직접 정하므로 hop 은 내용을 읽지 못한다
pub async fn through(c: &Connection, hop: &str, to: &str, private: &[u8]) -> Result<Channel, String> {
    let mut ch = open(c, hop).await?;
    ch.send_ctrl(&json!({ "open": HOP, "to": to })).await?;
    let a = ch.recv_ctrl().await?;
    if a["ok"] != true {
        ch.close().await;
        return Err(a["err"].as_str().unwrap_or("거쳐 갈 기기가 거절했습니다").into());
    }
    let ch = ch.over(true, private).await?;
    if ch.remote != to {
        ch.close().await;
        return Err("상대 기기의 열쇠가 알려진 것과 다릅니다. 연결하지 않았습니다".into());
    }
    Ok(ch)
}

/// 상대가 연 다음 통로. 연결이 끝나면 없다
pub async fn next(c: &Connection, peer: &str) -> Option<Channel> {
    let (s, r) = c.accept_bi().await.ok()?;
    Some(Channel::direct(s, r, peer))
}

/// 통로에 오가는 것이 없으면 닫는다. 휴대폰이 쓰지 않는 연결을 지키느라 배터리를 쓰지 않게 한다.
/// 열린 터미널은 SSH 가 20초마다 말을 주고받으므로 닫히지 않는다
pub async fn close_idle(c: Connection) {
    let mut last = 0;
    loop {
        tokio::select! {
            _ = c.closed() => return,
            _ = tokio::time::sleep(Duration::from_secs(120)) => {}
        }
        let s = c.stats();
        let now = s.frame_rx.stream + s.frame_tx.stream;
        if now == last {
            return c.close(0u32.into(), b"");
        }
        last = now;
    }
}

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(10)));
    t.max_idle_timeout(Some(Duration::from_secs(40).try_into().expect("40초")));
    t.initial_rtt(Duration::from_millis(100));
    t.max_concurrent_bidi_streams(256u32.into());
    // 멀리 있는 기기와도 회선을 다 쓰게 한다
    t.stream_receive_window((8u32 << 20).into());
    t.receive_window((32u32 << 20).into());
    t.send_window(32 << 20);
    // 공유기에서 순서가 조금 바뀐 묶음을 잃은 것으로 보지 않는다
    t.packet_threshold(32);
    Arc::new(t)
}

/// 직접 연결의 암호. 내용은 AES-256-GCM 으로 보낸다.
/// 키 교환은 양자컴퓨터로도 풀 수 없다고 보는 ML-KEM 과 타원곡선을 함께 쓴다(RFC 10024). 둘 가운데 하나가 깨져도 내용은 지켜진다.
/// strong 이 아니면 상대가 이를 모르는 이전 판이다. 그 말은 서버가 바꿀 수 없는 통로로 받으므로 중간에서 낮출 수 없다
fn crypto(strong: bool) -> Arc<CryptoProvider> {
    let mut p = aws_lc_rs::default_provider();
    // 뒤의 것은 QUIC 이 첫 인사에 쓰느라 있어야 한다. 양쪽 모두 앞의 것을 먼저 고르므로 내용에는 쓰이지 않는다
    p.cipher_suites = vec![aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384, aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256];
    p.kx_groups = if strong { vec![aws_lc_rs::kx_group::SECP384R1MLKEM1024, aws_lc_rs::kx_group::X25519MLKEM768] } else { vec![aws_lc_rs::kx_group::X25519] };
    Arc::new(p)
}

/// 첫 인사 묶음의 포장. QUIC 이 정한 것이라 고를 수 없고, 비밀은 담기지 않는다
fn first() -> Result<rustls::quic::Suite, String> {
    let s = aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256;
    s.tls13().and_then(|s| s.quic_suite()).ok_or_else(|| "QUIC 암호를 쓰지 못합니다".into())
}

fn read(v: &Value) -> Result<(Vec<SocketAddr>, Vec<u8>), String> {
    let a: Vec<SocketAddr> = v["addrs"].as_array().map(|l| l.iter().filter_map(|s| s.as_str()?.parse().ok()).take(8).collect()).unwrap_or_default();
    let pin = v["cert"].as_str().and_then(util::unb64).filter(|p| p.len() == 32).ok_or("상대의 인증서 지문이 없습니다")?;
    if a.is_empty() { Err("상대의 주소가 없습니다".into()) } else { Ok((a, pin)) }
}

/// 떨어뜨리면 멈춘다
pub struct Punch(tokio::task::JoinHandle<()>);
impl Drop for Punch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 상대에게 짧은 UDP 를 되풀이해 보내 답이 들어올 길을 만든다
fn punch(s: &UdpSocket, to: &[SocketAddr], after: Duration) -> Result<Punch, String> {
    let (s, to) = (s.try_clone().map_err(|e| e.to_string())?, to.to_vec());
    Ok(Punch(tokio::spawn(async move {
        tokio::time::sleep(after).await;
        loop {
            for a in &to {
                let _ = s.send_to(PUNCH, a);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })))
}

/// 이 기기의 망 안쪽 주소. connect 는 아무것도 보내지 않고 나갈 길만 고른다
fn inside() -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|i| !i.is_unspecified() && !i.is_loopback())
}

/// 공유기 바깥에서 보이는 이 소켓의 주소(STUN, RFC 8489)
async fn outside(s: &tokio::net::UdpSocket) -> Option<SocketAddr> {
    let id = util::rand_bytes::<12>();
    let mut q = vec![0, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42];
    q.extend_from_slice(&id);
    let mut to = Vec::new();
    for h in STUN {
        if let Ok(Ok(l)) = tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host(h)).await {
            to.extend(l.filter(|a| a.is_ipv4()).take(1));
        }
    }
    let mut b = [0u8; 1024];
    for _ in 0..4 {
        for a in &to {
            let _ = s.send_to(&q, a).await;
        }
        let end = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok(r) = tokio::time::timeout_at(end, s.recv_from(&mut b)).await {
            // Windows 는 보낸 곳이 닫혀 있으면 받기가 오류로 온다
            let Ok((n, from)) = r else { continue };
            if let Some(a) = to.contains(&from).then(|| mapped(&b[..n], &id)).flatten() {
                return Some(a);
            }
        }
    }
    None
}

fn mapped(b: &[u8], id: &[u8]) -> Option<SocketAddr> {
    if b.len() < 20 || b[..2] != [1, 1] || &b[8..20] != id {
        return None;
    }
    let mut r = &b[20..];
    while r.len() >= 4 {
        let (k, n) = (u16::from_be_bytes([r[0], r[1]]), u16::from_be_bytes([r[2], r[3]]) as usize);
        let v = r.get(4..4 + n)?;
        // XOR-MAPPED-ADDRESS, IPv4
        if k == 0x20 && n == 8 && v[1] == 1 {
            let port = u16::from_be_bytes([v[2] ^ 0x21, v[3] ^ 0x12]);
            return Some((Ipv4Addr::new(v[4] ^ 0x21, v[5] ^ 0x12, v[6] ^ 0xA4, v[7] ^ 0x42), port).into());
        }
        r = r.get(4 + n.next_multiple_of(4)..)?;
    }
    None
}

/// 지문이 같은 인증서만 받는다. 이름과 발급자는 보지 않는다
#[derive(Debug)]
struct Pin(Vec<u8>);

impl Pin {
    fn check(&self, c: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        if util::sha256(&[c])[..] == self.0[..] { Ok(()) } else { Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure)) }
    }
    fn sig(m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &aws_lc_rs::default_provider().signature_verification_algorithms)
    }
    fn schemes() -> Vec<rustls::SignatureScheme> {
        aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
    fn old() -> rustls::Error {
        rustls::Error::General("TLS 1.3 만 씁니다".into())
    }
}

impl rustls::client::danger::ServerCertVerifier for Pin {
    fn verify_server_cert(&self, c: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        self.check(c).map(|_| rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(Self::old())
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Self::sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        Self::schemes()
    }
}

impl rustls::server::danger::ClientCertVerifier for Pin {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, c: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        self.check(c).map(|_| rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(Self::old())
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Self::sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        Self::schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_reply_is_read() {
        let id = [7u8; 12];
        let mut b = vec![1, 1, 0, 12, 0x21, 0x12, 0xA4, 0x42];
        b.extend(id);
        b.extend([0, 0x20, 0, 8, 0, 1, 0x1F ^ 0x21, 0x90 ^ 0x12, 203 ^ 0x21, 0x12, 113 ^ 0xA4, 5 ^ 0x42]);
        assert_eq!(mapped(&b, &id), Some("203.0.113.5:8080".parse().unwrap()));
        assert_eq!(mapped(&b, &[8; 12]), None);
        assert_eq!(mapped(&b[..26], &id), None);
    }

    /// 지문이 다른 인증서로는 어느 쪽도 붙지 못한다
    #[tokio::test]
    async fn only_pinned_certs_connect() {
        let (a, b, x) = (Direct::new(false).unwrap(), Direct::new(false).unwrap(), Direct::new(false).unwrap());
        let pin = |d: &Direct| util::sha256(&[&d.cert]).to_vec();
        for (server_pin, client_pin, server_strong, client_strong, good) in [
            (pin(&b), pin(&a), true, true, true),
            (pin(&b), pin(&a), false, false, true),
            (pin(&x), pin(&a), true, true, false),
            (pin(&b), pin(&x), true, true, false),
            // 양쪽이 아는 높은 암호를 한쪽만 낮추면 붙지 않는다
            (pin(&b), pin(&a), true, false, false),
        ] {
            let s = Endpoint::server(a.server(server_pin, server_strong).unwrap(), "127.0.0.1:0".parse().unwrap()).unwrap();
            let to = s.local_addr().unwrap();
            let got = tokio::spawn(async move { s.accept().await.unwrap().await.is_ok() });
            let mut c = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            c.set_default_client_config(b.client(client_pin, client_strong).unwrap());
            let _hold = c.connect(to, "claudy").unwrap().await;
            assert_eq!(got.await.unwrap(), good);
        }
    }

    /// 새 판끼리는 ML-KEM-1024 와 AES-256 으로, 이전 판과는 X25519 와 AES-256 으로 정해진다
    #[test]
    fn strongest_cipher_is_chosen() {
        use rustls::quic::{ClientConnection, Connection as Quic, KeyChange, ServerConnection, Version};
        let (a, b) = (Direct::new(false).unwrap(), Direct::new(false).unwrap());
        let pin = |d: &Direct| util::sha256(&[&d.cert]).to_vec();
        for (strong, group) in [(true, rustls::NamedGroup::secp384r1MLKEM1024), (false, rustls::NamedGroup::X25519)] {
            let c = ClientConnection::new(Arc::new(b.client_tls(pin(&a), strong).unwrap()), Version::V1, "claudy".try_into().unwrap(), vec![]).unwrap();
            let s = ServerConnection::new(Arc::new(a.server_tls(pin(&b), strong).unwrap()), Version::V1, vec![]).unwrap();
            let mut ends = [Quic::Client(c), Quic::Server(s)];
            for i in 0..12 {
                let mut out = Vec::new();
                let _: Option<KeyChange> = ends[i % 2].write_hs(&mut out);
                ends[(i + 1) % 2].read_hs(&out).unwrap();
                let mut more = Vec::new();
                while ends[i % 2].write_hs(&mut more).is_some() || !more.is_empty() {
                    ends[(i + 1) % 2].read_hs(&std::mem::take(&mut more)).unwrap();
                }
            }
            for e in &ends {
                assert!(!e.is_handshaking());
                assert_eq!(e.negotiated_cipher_suite().unwrap().suite(), rustls::CipherSuite::TLS13_AES_256_GCM_SHA384);
                assert_eq!(e.negotiated_key_exchange_group().unwrap().name(), group);
            }
        }
    }
}
