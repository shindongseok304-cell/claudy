//! 중개 서버. 같은 계정의 기기 목록을 알려 주고, 두 기기가 바깥으로 건 연결을 맞붙인다.
//!
//! - 기기는 로그인 토큰(ID 토큰)으로 들어온다. 서버는 서명, 발급자, 대상, 만료를 확인한다
//! - 서버는 통로의 내용을 풀 수 없다(기기끼리 종단간 암호화). 같은 계정의 기기는 저절로 이어지므로, 로그인 토큰 검사가 기기를 가르는 문이다
//! - 계정 번호(sub)는 해시로만 보관하고, 전자우편과 토큰은 보관하지 않는다

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::idp::{Identity, Verifier, verify_any};
use crate::proto::{Aliases, DeviceInfo, FromRelay, Join, KEEP, ToRelay};
use crate::util;

type WsS = WebSocketStream<TcpStream>;

pub struct RelayOpts {
    /// 받아 줄 로그인 서비스(구글, 네이버)
    pub verifiers: Vec<Verifier>,
    /// 기기 목록과 등록 해제 목록을 남길 파일. None 이면 메모리에만 둔다
    pub state_file: Option<PathBuf>,
    pub max_devices: usize,
    pub max_pending: usize,
    /// 동시에 받는 연결 수. 앞단 웹 서버가 연결마다 프로세스를 하나씩 쓰므로(apache prefork) 같은 서버의 홈페이지 몫을 남긴다
    pub max_conns: usize,
}

impl RelayOpts {
    pub fn new(verifiers: Vec<Verifier>) -> RelayOpts {
        RelayOpts { verifiers, state_file: None, max_devices: 16, max_pending: 64, max_conns: 40 }
    }
}

/// 이어 붙기 표가 듣는 기간. 늘려 주지 않는다
const KEEP_SECS: u64 = 90 * 24 * 3600;
/// 표로 들어온 연결을 다시 확인하는 간격
const KEEP_CHECK: u64 = 3600;

struct Dev {
    name: String,
    last_seen: u64,
    offers: Vec<String>,
    /// 이어 붙기 표의 (해시, 끝나는 때). 표 자체는 두지 않는다
    keep: Option<(String, u64)>,
    /// 접속 중이면 (연결 번호, 보내는 통)
    live: Option<(u64, mpsc::UnboundedSender<FromRelay>)>,
}

#[derive(Default)]
struct Account {
    devices: BTreeMap<String, Dev>,
    revoked: BTreeSet<String>,
    aliases: Aliases,
}

/// 한 계정에 두는 별명의 수
const MAX_ALIASES: usize = 128;

struct Pending {
    account: String,
    tok_a: String,
    tok_b: String,
    used_a: bool,
    used_b: bool,
    slot: Option<(WsS, OwnedSemaphorePermit)>,
    created: Instant,
}

#[derive(Default)]
struct State {
    accounts: HashMap<String, Account>,
    chans: HashMap<String, Pending>,
    next_conn: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedDev {
    public: String,
    name: String,
    last_seen: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep: Option<(String, u64)>,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedAccount {
    #[serde(default)]
    devices: Vec<SavedDev>,
    #[serde(default)]
    revoked: Vec<String>,
    #[serde(default, skip_serializing_if = "Aliases::is_empty")]
    aliases: Aliases,
}

struct Shared {
    opts: RelayOpts,
    st: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn load(&self) {
        let Some(path) = &self.opts.state_file else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(saved) = serde_json::from_str::<HashMap<String, SavedAccount>>(&text) else { return };
        let mut g = self.lock();
        for (k, a) in saved {
            let acc = g.accounts.entry(k).or_default();
            for d in a.devices {
                acc.devices.insert(d.public, Dev { name: d.name, last_seen: d.last_seen, offers: Vec::new(), keep: d.keep, live: None });
            }
            acc.revoked.extend(a.revoked);
            acc.aliases.extend(a.aliases);
        }
    }

    fn save(&self) {
        let Some(path) = &self.opts.state_file else { return };
        let saved: HashMap<String, SavedAccount> = {
            let g = self.lock();
            g.accounts
                .iter()
                .map(|(k, a)| {
                    let devices = a.devices.iter().map(|(p, d)| SavedDev { public: p.clone(), name: d.name.clone(), last_seen: d.last_seen, keep: d.keep.clone() }).collect();
                    (k.clone(), SavedAccount { devices, revoked: a.revoked.iter().cloned().collect(), aliases: a.aliases.clone() })
                })
                .collect()
        };
        let _ = crate::store::write_json(path, &saved);
    }
}

/// 계정 열쇠. 구글은 이전 판과 같은 값이고, 다른 서비스는 이름을 넣어 서로 겹치지 않게 한다
fn account_key(id: &Identity) -> String {
    let head = if id.provider == "google" { "claudy-link account\n".to_string() } else { format!("claudy-link account {}\n", id.provider) };
    util::sha256(&[head.as_bytes(), id.sub.as_bytes()]).iter().map(|b| format!("{b:02x}")).collect()
}

fn clean_name(s: &str) -> String {
    let n: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    if n.trim().is_empty() { "PC".into() } else { n.trim().to_string() }
}

fn clean_offers(v: &[String]) -> Vec<String> {
    v.iter().filter(|s| crate::store::REACH.contains(&s.as_str()) || *s == crate::store::SHELL || *s == crate::phone::MOBILE).cloned().collect()
}

fn valid_public(p: &str) -> bool {
    util::unb64(p).is_some_and(|b| b.len() == 32)
}

fn list(acc: &Account) -> Vec<DeviceInfo> {
    acc.devices
        .iter()
        .map(|(p, d)| {
            let (name, own) = match acc.aliases.get(p) {
                Some(a) => (a.clone(), d.name.clone()),
                None => (d.name.clone(), String::new()),
            };
            DeviceInfo { public: p.clone(), name, own, online: d.live.is_some(), last_seen: d.last_seen, offers: d.offers.clone() }
        })
        .collect()
}

fn valid_alias_key(k: &str) -> bool {
    valid_public(k) || k.strip_prefix("pc:").is_some_and(|n| !n.is_empty() && n.len() <= 80 && !n.chars().any(char::is_control))
}

/// 계정의 접속 중인 모든 기기에 목록을 다시 보낸다
fn broadcast(acc: &Account) {
    let devices = list(acc);
    for d in acc.devices.values() {
        if let Some((_, tx)) = &d.live {
            let _ = tx.send(FromRelay::Devices { devices: devices.clone(), aliases: Some(acc.aliases.clone()) });
        }
    }
}

async fn send(tx: &mut futures_util::stream::SplitSink<WsS, Message>, m: &FromRelay) -> bool {
    tx.send(Message::text(serde_json::to_string(m).unwrap_or_default())).await.is_ok()
}

fn keep_hash(t: &str) -> String {
    util::sha256(&[b"claudy-link keep\n", t.as_bytes()]).iter().map(|b| format!("{b:02x}")).collect()
}

/// 표로 들어온 기기의 (계정 열쇠, 다시 확인할 때). 표는 그것을 받은 기기 키에서만 듣는다
fn by_keep(sh: &Shared, token: &str, public: &str) -> Option<(String, u64)> {
    let (h, now) = (keep_hash(token), util::now_secs());
    let g = sh.lock();
    g.accounts.iter().find_map(|(k, a)| {
        let (want, until) = a.devices.get(public)?.keep.as_ref()?;
        (*want == h && *until > now).then(|| (k.clone(), (*until).min(now + KEEP_CHECK)))
    })
}

async fn control(ws: WsS, sh: Arc<Shared>) {
    let (mut tx, mut rx) = ws.split();
    let first = tokio::time::timeout(Duration::from_secs(10), rx.next()).await;
    let Ok(Some(Ok(Message::Text(t)))) = first else { return };
    let Ok(ToRelay::Hello { v, token, public, name, offers, keep }) = serde_json::from_str::<ToRelay>(t.as_str()) else {
        send(&mut tx, &FromRelay::Error { msg: "첫 메시지가 올바르지 않습니다".into() }).await;
        return;
    };
    if v != crate::PROTOCOL || !valid_public(&public) {
        send(&mut tx, &FromRelay::Error { msg: "판이 맞지 않거나 기기 키가 올바르지 않습니다".into() }).await;
        return;
    }
    let (key, email, mut exp, keep) = if token.starts_with(KEEP) {
        let Some((key, exp)) = by_keep(&sh, &token, &public) else {
            send(&mut tx, &FromRelay::KeepBad).await;
            return;
        };
        // 전자우편은 보관하지 않으므로 줄 수 없다. 기기가 전에 받은 것을 쓴다
        (key, String::new(), exp, String::new())
    } else {
        let sh2 = sh.clone();
        match tokio::task::spawn_blocking(move || verify_any(&sh2.opts.verifiers, &token)).await {
            Ok(Ok(id)) => (account_key(&id), id.email.clone(), id.exp, if keep { format!("{KEEP}{}", util::rand_token()) } else { String::new() }),
            Ok(Err(e)) => {
                send(&mut tx, &FromRelay::Error { msg: e }).await;
                return;
            }
            Err(_) => return,
        }
    };
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<FromRelay>();
    let registered = {
        let mut g = sh.lock();
        g.next_conn += 1;
        let conn = g.next_conn;
        let max = sh.opts.max_devices;
        let acc = g.accounts.entry(key.clone()).or_default();
        if acc.revoked.contains(&public) {
            Err(FromRelay::Revoked)
        } else if !acc.devices.contains_key(&public) && acc.devices.len() >= max {
            Err(FromRelay::Error { msg: format!("한 계정에 기기는 {max}대까지입니다. 쓰지 않는 기기를 등록 해제하세요") })
        } else {
            let old = acc.devices.get(&public).and_then(|d| d.keep.clone());
            let kept = if keep.is_empty() { old } else { Some((keep_hash(&keep), util::now_secs() + KEEP_SECS)) };
            acc.devices.insert(
                public.clone(),
                Dev { name: clean_name(&name), last_seen: util::now_secs(), offers: clean_offers(&offers), keep: kept, live: Some((conn, out_tx)) },
            );
            let first = (list(acc), acc.aliases.clone());
            broadcast(acc);
            Ok((conn, first))
        }
    };
    let (conn, (devices, aliases)) = match registered {
        Ok(v) => v,
        Err(m) => {
            send(&mut tx, &m).await;
            return;
        }
    };
    sh.save();
    eprintln!("relay: 기기 접속 계정 {} 기기 {}", &key[..8], util::fingerprint(&public));
    if !send(&mut tx, &FromRelay::Welcome { email, exp, devices, keep, aliases: Some(aliases) }).await {
        exp = 0;
    }
    while exp != 0 {
        let left = (exp + 120).saturating_sub(util::now_secs());
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(left)) => {
                send(&mut tx, &FromRelay::Error { msg: "로그인이 만료되었습니다".into() }).await;
                break;
            }
            out = out_rx.recv() => {
                let Some(m) = out else { break };
                let last = matches!(m, FromRelay::Revoked);
                if !send(&mut tx, &m).await || last {
                    break;
                }
            }
            msg = rx.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                    _ => break,
                };
                let Ok(m) = serde_json::from_str::<ToRelay>(text.as_str()) else { continue };
                match m {
                    ToRelay::Hello { .. } => {}
                    ToRelay::Ping => {
                        if !send(&mut tx, &FromRelay::Pong).await {
                            break;
                        }
                    }
                    ToRelay::Auth { token } if token.starts_with(KEEP) => match by_keep(&sh, &token, &public) {
                        Some((k, e)) if k == key => exp = e,
                        _ => {
                            send(&mut tx, &FromRelay::KeepBad).await;
                            break;
                        }
                    },
                    ToRelay::Auth { token } => {
                        let sh2 = sh.clone();
                        let r = tokio::task::spawn_blocking(move || verify_any(&sh2.opts.verifiers, &token)).await;
                        match r {
                            Ok(Ok(n)) if account_key(&n) == key => exp = n.exp,
                            _ => {
                                send(&mut tx, &FromRelay::Error { msg: "로그인 갱신을 확인하지 못했습니다".into() }).await;
                                break;
                            }
                        }
                    }
                    ToRelay::Update { name, offers } => {
                        let mut g = sh.lock();
                        if let Some(acc) = g.accounts.get_mut(&key) {
                            if let Some(d) = acc.devices.get_mut(&public) {
                                d.name = clean_name(&name);
                                d.offers = clean_offers(&offers);
                            }
                            broadcast(acc);
                        }
                    }
                    ToRelay::Alias { keys, name } => {
                        let name = crate::proto::clean_alias(&name);
                        {
                            let mut g = sh.lock();
                            if let Some(acc) = g.accounts.get_mut(&key) {
                                for k in keys.into_iter().take(8).filter(|k| valid_alias_key(k)) {
                                    if name.is_empty() {
                                        acc.aliases.remove(&k);
                                    } else if acc.aliases.len() < MAX_ALIASES || acc.aliases.contains_key(&k) {
                                        acc.aliases.insert(k, name.clone());
                                    }
                                }
                                broadcast(acc);
                            }
                        }
                        sh.save();
                    }
                    ToRelay::Connect { rid, to } => {
                        let reply = connect(&sh, &key, &public, rid, &to);
                        if !send(&mut tx, &reply).await {
                            break;
                        }
                    }
                    ToRelay::Forget { public: target } => {
                        {
                            let mut g = sh.lock();
                            if let Some(acc) = g.accounts.get_mut(&key) {
                                if let Some(d) = acc.devices.remove(&target) {
                                    if let Some((_, t)) = d.live {
                                        let _ = t.send(FromRelay::Revoked);
                                    }
                                }
                                acc.revoked.insert(target.clone());
                                acc.aliases.remove(&target);
                                broadcast(acc);
                            }
                        }
                        sh.save();
                        eprintln!("relay: 등록 해제 계정 {} 기기 {}", &key[..8], util::fingerprint(&target));
                    }
                }
            }
        }
    }
    // 내 연결일 때만 접속 끊김으로 바꾼다(같은 기기가 새로 붙었으면 그대로 둔다)
    {
        let mut g = sh.lock();
        if let Some(acc) = g.accounts.get_mut(&key) {
            if let Some(d) = acc.devices.get_mut(&public) {
                if d.live.as_ref().is_some_and(|(c, _)| *c == conn) {
                    d.live = None;
                    d.last_seen = util::now_secs();
                }
            }
            broadcast(acc);
        }
    }
    sh.save();
    let _ = tx.close().await;
}

/// 같은 계정의 접속 중인 기기로 통로를 만든다. 양쪽에 서로 다른 입장 값을 준다
fn connect(sh: &Shared, key: &str, from: &str, rid: u64, to: &str) -> FromRelay {
    let mut g = sh.lock();
    if g.chans.values().filter(|p| p.account == key).count() >= sh.opts.max_pending {
        return FromRelay::ConnectErr { rid, msg: "대기 중인 통로가 너무 많습니다".into() };
    }
    let Some(acc) = g.accounts.get(key) else { return FromRelay::ConnectErr { rid, msg: "계정이 없습니다".into() } };
    if to == from {
        return FromRelay::ConnectErr { rid, msg: "자기 자신에게는 연결하지 않습니다".into() };
    }
    let Some((_, peer_tx)) = acc.devices.get(to).and_then(|d| d.live.clone()) else {
        return FromRelay::ConnectErr { rid, msg: "상대 기기가 접속해 있지 않습니다".into() };
    };
    let id = util::rand_token();
    let (tok_a, tok_b) = (util::rand_token(), util::rand_token());
    if peer_tx.send(FromRelay::Chan { rid: 0, id: id.clone(), token: tok_b.clone(), peer: from.to_string(), initiator: false }).is_err() {
        return FromRelay::ConnectErr { rid, msg: "상대 기기가 접속해 있지 않습니다".into() };
    }
    g.chans.insert(id.clone(), Pending { account: key.to_string(), tok_a: tok_a.clone(), tok_b, used_a: false, used_b: false, slot: None, created: Instant::now() });
    FromRelay::Chan { rid, id, token: tok_a, peer: to.to_string(), initiator: true }
}

async fn data(mut ws: WsS, sh: Arc<Shared>, permit: OwnedSemaphorePermit) {
    let first = tokio::time::timeout(Duration::from_secs(10), ws.next()).await;
    let Ok(Some(Ok(Message::Text(t)))) = first else { return };
    let Ok(j) = serde_json::from_str::<Join>(t.as_str()) else { return };
    // 잠금 안에서는 기다리지 않는다. 먼저 온 쪽은 자리에 두고, 나중에 온 쪽이 꺼내 잇는다
    let other = {
        let mut g = sh.lock();
        let Some(p) = g.chans.get_mut(&j.id) else { return };
        if j.token == p.tok_a && !p.used_a {
            p.used_a = true;
        } else if j.token == p.tok_b && !p.used_b {
            p.used_b = true;
        } else {
            return;
        }
        match p.slot.take() {
            Some(o) => {
                g.chans.remove(&j.id);
                Some(o)
            }
            None => {
                p.slot = Some((ws, permit));
                return;
            }
        }
    };
    let Some((other, _permit)) = other else { return };
    pipe(ws, other).await;
}

async fn pipe(a: WsS, b: WsS) {
    let (mut at, mut ar) = a.split();
    let (mut bt, mut br) = b.split();
    let ab = async {
        while let Some(Ok(m)) = ar.next().await {
            if m.is_binary() {
                if bt.send(m).await.is_err() {
                    break;
                }
            } else if m.is_close() {
                break;
            }
        }
        let _ = bt.close().await;
    };
    let ba = async {
        while let Some(Ok(m)) = br.next().await {
            if m.is_binary() {
                if at.send(m).await.is_err() {
                    break;
                }
            } else if m.is_close() {
                break;
            }
        }
        let _ = at.close().await;
    };
    tokio::select! {
        _ = ab => {}
        _ = ba => {}
    }
}

async fn accept(stream: TcpStream, sh: Arc<Shared>, permit: OwnedSemaphorePermit) {
    let _ = stream.set_nodelay(true);
    let mut path = String::new();
    let cb = |req: &Request, resp: Response| {
        path = req.uri().path().to_string();
        Ok(resp)
    };
    let cfg = WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20));
    let ws = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::accept_hdr_async_with_config(stream, cb, Some(cfg))).await;
    let Ok(Ok(ws)) = ws else { return };
    match path.as_str() {
        "/v1/control" => control(ws, sh).await,
        "/v1/chan" => data(ws, sh, permit).await,
        _ => {}
    }
}

/// 중개 서버를 돌린다. 끝나지 않는다
pub async fn serve(listener: TcpListener, opts: RelayOpts) {
    let room = Arc::new(Semaphore::new(opts.max_conns));
    let sh = Arc::new(Shared { opts, st: Mutex::new(State::default()) });
    sh.load();
    let janitor = sh.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            janitor.lock().chans.retain(|_, p| p.created.elapsed() < Duration::from_secs(30));
        }
    });
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        // 자리가 없으면 기다리게 두지 않고 바로 끊는다. 기기는 잠시 뒤 스스로 다시 붙는다
        let Ok(permit) = room.clone().try_acquire_owned() else { continue };
        tokio::spawn(accept(stream, sh.clone(), permit));
    }
}
