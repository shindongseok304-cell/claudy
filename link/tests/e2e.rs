//! 끝에서 끝까지 시험. 모의 로그인 서버, 중개 서버, 기기 실행기 여러 대를 한 프로세스에서 띄운다.
//! 실제 구글 계정과 바깥 통신은 쓰지 않는다.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use claudy_link::agent::{self, Status};
use claudy_link::idp::{self, MockIdp, MockOpts, Verifier};
use claudy_link::relay::{self, RelayOpts};
use claudy_link::store::{self, Store};
use claudy_link::{oauth, util};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

struct Net {
    idp: MockIdp,
    relay: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

async fn net(opts: MockOpts, relay_audience: &str) -> Net {
    agent::STUN.store(false, std::sync::atomic::Ordering::Relaxed);
    let idp = idp::mock_idp(TcpListener::bind("127.0.0.1:0").await.unwrap(), opts).await.unwrap();
    let v = Verifier::new(&idp.jwks_url(), &[idp.issuer()], relay_audience);
    let (relay, task) = serve_relay(vec![v]).await;
    Net { idp, relay, task }
}

/// 중개 서버를 띄운다. CLAUDY_WORKERD 에 workerd 의 자리를 주면 cloud 를 그 안에서 돌려 같은 시험을 한다.
/// 먼저 cloud 에서 worker-build --release 를 해 둔다
async fn serve_relay(vs: Vec<Verifier>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let Some(bin) = std::env::var_os("CLAUDY_WORKERD") else {
        return (addr, tokio::spawn(async move { relay::serve(l, RelayOpts::new(vs)).await }));
    };
    drop(l);
    let logins: Vec<_> = vs.iter().map(|v| serde_json::json!({ "issuers": v.issuers, "jwks": v.jwks_url, "audience": v.audience })).collect();
    let build = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cloud/build").canonicalize().unwrap();
    let mut mods = String::new();
    let mut dirs = vec![build.clone()];
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()) {
            let name = f.strip_prefix(&build).unwrap().display().to_string();
            if f.is_dir() {
                dirs.push(f);
            } else if name.ends_with(".js") && name != "index.js" {
                mods += &format!(", (name = {name:?}, esModule = embed {name:?})");
            } else if name.ends_with(".wasm") {
                mods += &format!(", (name = {name:?}, wasm = embed {name:?})");
            }
        }
    }
    let cfg = format!(
        r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [(name = "main", worker = .w), (name = "internet", network = (allow = ["public", "private"]))],
  sockets = [(name = "http", address = "{addr}", http = (), service = "main")]
);
const w :Workerd.Worker = (
  modules = [(name = "index.js", esModule = embed "index.js"){mods}],
  compatibilityDate = "2026-12-01",
  bindings = [(name = "LOGINS", text = {:?}), (name = "ROOMS", durableObjectNamespace = "Room")],
  durableObjectNamespaces = [(className = "Room", uniqueKey = "claudy-test", enableSql = true)],
  durableObjectStorage = (inMemory = void)
);
"#,
        serde_json::to_string(&logins).unwrap()
    );
    let file = build.join(format!("test-{}.capnp", addr.port()));
    std::fs::write(&file, cfg).unwrap();
    let mut child = tokio::process::Command::new(bin).arg("serve").arg("--verbose").arg(&file).kill_on_drop(true).spawn().unwrap();
    for _ in 0..100 {
        if TcpStream::connect(addr).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::fs::remove_file(&file);
    (addr, tokio::spawn(async move { drop(child.wait().await) }))
}

struct Device {
    store: Store,
    public: String,
    stop: watch::Sender<bool>,
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        let _ = std::fs::remove_dir_all(&self.store.dir);
    }
}

fn new_store(net: &Net, name: &str, hint: &str) -> Store {
    let dir = std::env::temp_dir().join(format!("claudy-link-e2e-{}", util::rand_token()));
    let store = Store::open(Some(dir), true);
    let mut s = store.settings();
    s.relay_url = format!("ws://{}", net.relay);
    s.client_id = "mock-client".into();
    s.auth_url = net.idp.auth_url();
    s.token_url = net.idp.token_url();
    s.device_name = name.into();
    s.login_hint = hint.into();
    store.save_settings(&s).unwrap();
    store
}

/// 브라우저 대신 로그인 주소를 따라가 되돌아오기 주소까지 간다
async fn login(store: &Store) {
    let s = store.settings();
    let p = agent::provider(store, &s);
    // 되돌아올 포트가 정해진 서비스는 한 번에 하나씩 로그인한다
    static FIXED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = FIXED.lock().await;
    let t = oauth::login(&p, &s.login_hint, |u| {
        let u = u.to_string();
        std::thread::spawn(move || {
            let _ = idp::http(&u).get(&u).call();
        });
    })
    .await
    .unwrap();
    store.secrets.set(store::SECRET_REFRESH, t.lasting(&p).unwrap().as_bytes()).unwrap();
}

fn start(store: Store) -> Device {
    let (_, public) = store.device_key().unwrap();
    let (tx, rx) = watch::channel(false);
    let st = store.clone();
    tokio::spawn(async move {
        let _ = agent::run(st, rx).await;
    });
    Device { store, public, stop: tx }
}

async fn device(net: &Net, name: &str, hint: &str) -> Device {
    let store = new_store(net, name, hint);
    login(&store).await;
    start(store)
}

fn status(store: &Store) -> Status {
    std::fs::read_to_string(store.status_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

async fn wait(store: &Store, what: &str, f: impl Fn(&Status) -> bool) -> Status {
    for _ in 0..300 {
        let st = status(store);
        if f(&st) {
            return st;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("기다리던 상태가 되지 않음: {what}. 마지막 상태 {:?}", status(store));
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port()
}

/// from 이 to 를 승인한다. 나가는 통로의 포트(ssh)를 돌려준다
async fn approve(from: &Device, to: &Device, name: &str) -> u16 {
    let port = free_port().await;
    let mut peers = from.store.peers();
    peers.approve(&to.public, name);
    let i = peers.peers.iter().position(|p| p.public == to.public).unwrap();
    peers.peers[i].ports = BTreeMap::from([("ssh".to_string(), port)]);
    from.store.save_peers(&peers).unwrap();
    port
}

async fn echo_server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if s.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    port
}

/// 받는 쪽 설정: ssh 서비스를 port 로, 받기 켬/끔
fn serve_on(d: &Device, port: u16, accept: bool) {
    let mut s = d.store.settings();
    s.services = BTreeMap::from([("ssh".to_string(), port)]);
    s.accept_incoming = accept;
    d.store.save_settings(&s).unwrap();
}

async fn connect_retry(port: u16) -> TcpStream {
    for _ in 0..100 {
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)).await {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("나가는 통로 포트 {port} 가 열리지 않음");
}

/// 통로로 data 를 보내고 그대로 돌아오는지 본다. 돌아온 바이트 수를 돌려준다(닫히면 그때까지)
async fn round_trip(port: u16, data: &[u8]) -> usize {
    let mut s = connect_retry(port).await;
    let (mut r, mut w) = s.split();
    let send = async {
        let _ = w.write_all(data).await;
    };
    let recv = async {
        let mut got = Vec::new();
        let mut buf = vec![0u8; 65536];
        while got.len() < data.len() {
            match tokio::time::timeout(Duration::from_secs(10), r.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => got.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        got
    };
    let (_, got) = tokio::join!(send, recv);
    if got.len() == data.len() {
        assert!(got == data, "돌아온 내용이 보낸 내용과 다름");
    }
    got.len()
}

fn connected(st: &Status) -> bool {
    st.state == "연결됨"
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_devices_same_account_talk_both_ways() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    let (ea, eb) = (echo_server().await, echo_server().await);
    serve_on(&a, ea, true);
    serve_on(&b, eb, true);
    // 서로의 목록에 보이고, 확인 번호가 양쪽에서 같다
    let sa = wait(&a.store, "a 가 b 를 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == b.public && d.online)).await;
    let sb = wait(&b.store, "b 가 a 를 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == a.public && d.online)).await;
    let code_a = &sa.devices.iter().find(|d| d.public == b.public).unwrap().code;
    let code_b = &sb.devices.iter().find(|d| d.public == a.public).unwrap().code;
    assert_eq!(code_a, code_b);
    assert_eq!(sa.email, "mock-shin@mock.invalid");
    let a_to_b = approve(&a, &b, "pc-b").await;
    let b_to_a = approve(&b, &a, "pc-a").await;
    // 주소 없이 양방향
    assert_eq!(round_trip(a_to_b, b"hello from a").await, 12);
    assert_eq!(round_trip(b_to_a, b"hello from b").await, 12);
    // 큰 자료도 그대로 온다(암호화 조각 경계)
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    assert_eq!(round_trip(a_to_b, &big).await, big.len());
    // 동시에 여러 연결
    let (x, y, z) = tokio::join!(round_trip(a_to_b, b"one"), round_trip(a_to_b, b"two2"), round_trip(b_to_a, b"three"));
    assert_eq!((x, y, z), (3, 4, 5));
}

/// 자료는 두 기기가 직접 주고받는다. 이어진 뒤에는 중개 서버로 통로를 열지 않는다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_goes_straight_between_devices() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    let e = echo_server().await;
    serve_on(&a, e, true);
    serve_on(&b, e, true);
    let direct = |s: &Status, d: &Device| s.devices.iter().any(|x| x.public == d.public && x.route == "direct");
    wait(&a.store, "a 가 b 와 직접 연결", |s| direct(s, &b)).await;
    wait(&b.store, "b 가 a 와 직접 연결", |s| direct(s, &a)).await;
    let (a_to_b, b_to_a) = (approve(&a, &b, "pc-b").await, approve(&b, &a, "pc-a").await);
    let big: Vec<u8> = (0..20_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    // 중개 서버가 새 통로를 받지 못하게 한다. 그래도 자료는 오간다
    assert_eq!(round_trip(a_to_b, b"ready").await, 5);
    net.task.abort();
    let (x, y) = tokio::join!(round_trip(a_to_b, &big), round_trip(b_to_a, &big));
    assert_eq!((x, y), (big.len(), big.len()));
}

/// 직접 잇지 못하는 상대와는 내용을 주고받지 않는다. 상대는 직접 연결을 모르는 이전 판을 흉내 낸다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_goes_through_the_relay() {
    use claudy_link::noise;
    use claudy_link::proto::{FromRelay, Join, ToRelay};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let net = net(MockOpts::default(), "mock-client").await;
    let b = device(&net, "pc-b", "shin").await;
    serve_on(&b, echo_server().await, true);
    let old = new_store(&net, "old", "shin");
    login(&old).await;
    let (private, public) = old.device_key().unwrap();
    let (p, rt) = (agent::provider(&old, &old.settings()), old.refresh_token().unwrap());
    let token = tokio::task::spawn_blocking(move || oauth::refresh(&p, &rt).ok().unwrap().id_token).await.unwrap();
    let url = |k: &str| format!("ws://{}/v1/{k}", net.relay);
    let text = |v: String| Message::text(v);
    let mut ws = util::open_ws(&url("control"), &token).await.unwrap();
    let hello = ToRelay::Hello { v: claudy_link::PROTOCOL, token, public: public.clone(), name: "old".into(), offers: vec!["ssh".into()], keep: false };
    ws.send(text(serde_json::to_string(&hello).unwrap())).await.unwrap();
    // b 가 old 를 알아 스스로 믿을 때까지 기다린다
    wait(&b.store, "old 가 보임", |s| s.devices.iter().any(|d| d.public == public && d.trusted)).await;
    let port = free_port().await;
    let mut peers = b.store.peers();
    peers.peers[0].ports = BTreeMap::from([("ssh".to_string(), port)]);
    b.store.save_peers(&peers).unwrap();
    ws.send(text(serde_json::to_string(&ToRelay::Connect { rid: 7, to: b.public.clone() }).unwrap())).await.unwrap();
    // 내가 건 통로에서는 ssh 를 청하고, b 가 건 통로에서는 직접 연결을 모른다고 답하며 다른 요청이 오는지 본다
    let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel::<(bool, serde_json::Value)>();
    let chan_url = url("chan");
    tokio::spawn(async move {
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let Ok(FromRelay::Chan { id, token, initiator, .. }) = serde_json::from_str(t.as_str()) else { continue };
            let (tx, private, chan_url) = (tx.clone(), private.clone(), chan_url.clone());
            tokio::spawn(async move {
                let mut d = util::open_ws(&chan_url, &id).await.unwrap();
                d.send(Message::text(serde_json::to_string(&Join { id, token }).unwrap())).await.unwrap();
                let mut c = noise::handshake(d, initiator, &private).await.unwrap();
                if initiator {
                    c.send_ctrl(&serde_json::json!({ "open": "ssh" })).await.unwrap();
                }
                let v = c.recv_ctrl().await.unwrap_or_default();
                if !initiator {
                    let _ = c.send_ctrl(&serde_json::json!({ "ok": false, "err": "모르는 서비스" })).await;
                }
                let _ = tx.send((initiator, v));
            });
        }
    });
    assert_eq!(round_trip(port, b"secret").await, 0);
    let st = wait(&b.store, "직접 잇지 못한 까닭", |s| s.devices.iter().any(|d| d.route == "none")).await;
    assert!(st.devices.iter().any(|d| d.route_why.contains("이전 판")), "{st:?}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut n = (0, 0);
    while let Ok((mine, v)) = asked.try_recv() {
        if mine {
            n.0 += 1;
            assert!(v["ok"] == false && v["err"].as_str().unwrap().contains("서버를 거치는"), "{v}");
        } else {
            n.1 += 1;
            assert_eq!(v["open"], "direct", "주소 교환 말고는 서버로 보내지 않는다");
        }
    }
    assert!(n.0 == 1 && n.1 > 0, "{n:?}");
}

/// 로그인만 하면 승인 없이 양쪽으로 오간다. 끊은 기기와 꺼 둔 받기는 그대로 막힌다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_connects_devices_until_cut() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    let (ea, eb) = (echo_server().await, echo_server().await);
    serve_on(&a, ea, true);
    serve_on(&b, eb, true);
    let port = async |x: &Device, y: &Device| {
        wait(&x.store, "저절로 연결됨", |s| s.devices.iter().any(|d| d.public == y.public && d.online && d.trusted && d.ports.contains_key("ssh"))).await;
        // 한 컴퓨터에서 두 기기를 흉내 내므로 통로의 포트만 겹치지 않게 바꾼다
        let (mut p, port) = (x.store.peers(), free_port().await);
        p.peers[0].ports = BTreeMap::from([("ssh".to_string(), port)]);
        x.store.save_peers(&p).unwrap();
        port
    };
    let (a_to_b, b_to_a) = (port(&a, &b).await, port(&b, &a).await);
    assert_eq!(round_trip(a_to_b, b"no approval").await, 11);
    assert_eq!(round_trip(b_to_a, b"both ways").await, 9);
    // 받기를 끄면 붙지 않고, 켜면 붙는다
    serve_on(&b, eb, false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(round_trip(a_to_b, b"closed").await, 0);
    serve_on(&b, eb, true);
    assert_eq!(round_trip(a_to_b, b"open now").await, 8);
    // 한 기기만 막는다. 막은 쪽에서 그 기기로 가는 것은 그대로 된다
    let mut s = b.store.settings();
    s.refused.insert(a.public.clone());
    b.store.save_settings(&s).unwrap();
    assert_eq!(round_trip(a_to_b, b"refused").await, 0);
    assert_eq!(round_trip(b_to_a, b"still mine").await, 10);
    serve_on(&b, eb, true);
    assert_eq!(round_trip(a_to_b, b"stays shut").await, 0);
    s.refused.clear();
    b.store.save_settings(&s).unwrap();
    assert_eq!(round_trip(a_to_b, b"admitted").await, 8);
    // 허용하지 않은 서비스는 거절한다(b 는 ssh 만 내준다)
    let rdp = free_port().await;
    let mut peers = a.store.peers();
    peers.peers[0].ports.insert("rdp".into(), rdp);
    a.store.save_peers(&peers).unwrap();
    assert_eq!(round_trip(rdp, b"no rdp").await, 0);
    // 끊으면 다시 로그인하거나 기기 목록이 새로 와도 붙지 않는다
    let mut pb = b.store.peers();
    pb.cut(&a.public);
    b.store.save_peers(&pb).unwrap();
    let _c = device(&net, "pc-c", "shin").await;
    let st = wait(&b.store, "새 기기만 연결", |s| s.devices.len() == 2 && s.devices.iter().any(|d| d.name == "pc-c" && d.trusted)).await;
    assert!(!st.devices.iter().find(|d| d.public == a.public).unwrap().trusted);
    assert_eq!(round_trip(a_to_b, b"cut").await, 0);
    // 다시 연결
    approve(&b, &a, "pc-a").await;
    assert_eq!(round_trip(a_to_b, b"again").await, 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn other_accounts_are_invisible() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let c = device(&net, "pc-c", "other").await;
    let ec = echo_server().await;
    serve_on(&c, ec, true);
    wait(&a.store, "a 연결", connected).await;
    let sc = wait(&c.store, "c 연결", connected).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(status(&a.store).devices.is_empty());
    assert!(sc.devices.is_empty());
    // 키를 알아내 서로 승인해도 계정이 다르면 중개 서버가 이어 주지 않는다
    let a_to_c = approve(&a, &c, "pc-c").await;
    approve(&c, &a, "pc-a").await;
    assert_eq!(round_trip(a_to_c, b"cross account").await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forget_revokes_device() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    wait(&a.store, "a 가 b 를 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == b.public)).await;
    wait(&b.store, "b 연결", connected).await;
    store::write_json(&a.store.cmd_dir().join("x.json"), &agent::Command { forget: b.public.clone() }).unwrap();
    wait(&b.store, "b 등록 해제", |s| s.state == "등록 해제됨").await;
    assert!(b.store.refresh_token().is_none());
    wait(&a.store, "a 목록에서 b 사라짐", |s| !s.devices.iter().any(|d| d.public == b.public)).await;
    // 다시 로그인해도 같은 키로는 들어오지 못한다. 키를 새로 만들면 새 기기로 등록된다
    login(&b.store).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(status(&b.store).state, "등록 해제됨");
    let new_public = b.store.reset_device().unwrap();
    agent::clear_revoked(&b.store);
    assert_ne!(new_public, b.public);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expired_refresh_token_asks_for_login_again() {
    // 구글 앱이 Testing 상태일 때의 7일 만료를 4초로 줄여 흉내 낸다
    let net = net(MockOpts { refresh_ttl: Some(4), ..MockOpts::default() }, "mock-client").await;
    let store = new_store(&net, "pc-a", "shin");
    login(&store).await;
    tokio::time::sleep(Duration::from_millis(4500)).await;
    let a = start(store);
    wait(&a.store, "다시 로그인 필요", |s| s.state == "다시 로그인 필요").await;
    assert!(a.store.refresh_token().is_none());
    // 다시 로그인하면 실행기가 알아서 붙는다
    login(&a.store).await;
    wait(&a.store, "다시 연결됨", connected).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn short_lived_id_token_is_renewed_without_dropping() {
    // ID 토큰 수명을 302초로 두면 실행기는 붙자마자 갱신(Auth)을 보낸다
    let net = net(MockOpts { id_ttl: 302, ..MockOpts::default() }, "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    wait(&a.store, "연결", connected).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(connected(&status(&a.store)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_rejects_token_for_another_app() {
    // 중개 서버가 기대하는 클라이언트 ID 가 다르면 로그인 토큰을 받아 주지 않는다
    let net = net(MockOpts::default(), "some-other-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let st = wait(&a.store, "연결 대기", |s| s.state == "연결 대기").await;
    assert!(st.detail.contains("확인하지 못했습니다"), "{}", st.detail);
}

/// 네이버 방식: 되돌아올 포트 고정, 전자우편 없는 토큰, 갱신 때마다 바뀌는 갱신 토큰.
/// 같은 계정 번호라도 구글 계정과는 섞이지 않는다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn naver_and_google_accounts_are_separate() {
    let bind = || TcpListener::bind("127.0.0.1:0");
    let g = idp::mock_idp(bind().await.unwrap(), MockOpts::default()).await.unwrap();
    let nv = MockOpts { audience: "naver-client".into(), id_ttl: 302, rotate: true, no_email: true, ..MockOpts::default() };
    let n = idp::mock_idp(bind().await.unwrap(), nv).await.unwrap();
    let vs = vec![Verifier::new(&g.jwks_url(), &[g.issuer()], "mock-client"), Verifier::new(&n.jwks_url(), &[n.issuer()], "naver-client").named("naver")];
    let (relay, _task) = serve_relay(vs).await;
    let gnet = Net { idp: g, relay, task: tokio::spawn(async {}) };
    let nnet = Net { idp: n, relay, task: tokio::spawn(async {}) };
    let mut nav = Vec::new();
    for name in ["nv-a", "nv-b"] {
        let store = new_store(&nnet, name, "shin");
        let mut s = store.settings();
        s.provider = "naver".into();
        s.naver_client_id = "naver-client".into();
        store.save_settings(&s).unwrap();
        login(&store).await;
        nav.push(start(store));
    }
    let c = device(&gnet, "google-c", "shin").await;
    let (a, b) = (&nav[0], &nav[1]);
    let eb = echo_server().await;
    serve_on(b, eb, true);
    let sa = wait(&a.store, "네이버 a 가 b 를 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == b.public && d.online)).await;
    assert_eq!((sa.provider.as_str(), sa.email.as_str(), sa.devices.len()), ("naver", "", 1));
    let sc = wait(&c.store, "구글 c 연결", connected).await;
    assert!(sc.devices.is_empty(), "다른 서비스의 계정이 보임");
    let p = approve(a, b, "nv-b").await;
    approve(b, a, "nv-a").await;
    assert_eq!(round_trip(p, b"naver").await, 5);
    // 갱신 토큰이 바뀌어도 끊고 다시 붙기를 되풀이하지 않는다
    tokio::time::sleep(Duration::from_secs(5)).await;
    let log = std::fs::read_to_string(a.store.log_path()).unwrap();
    assert_eq!(log.matches("중개 서버에 연결됨").count(), 1, "{log}");
    assert!(connected(&status(&a.store)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refresh_without_id_token_asks_for_login() {
    let net = net(MockOpts { refresh_without_id: true, ..MockOpts::default() }, "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    wait(&a.store, "다시 로그인 필요", |s| s.state == "다시 로그인 필요").await;
}

/// 설정 파일에 암호화되지 않은 바깥 주소를 적어도 접속을 시도하지 않는다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plain_relay_address_is_refused() {
    let net = net(MockOpts::default(), "mock-client").await;
    let store = new_store(&net, "pc-a", "shin");
    login(&store).await;
    let mut s = store.settings();
    s.relay_url = "ws://relay.example.com".into();
    store.save_settings(&s).unwrap();
    let a = start(store);
    let st = wait(&a.store, "설정 필요", |s| s.state == "설정 필요").await;
    assert!(st.detail.contains("암호화되지 않은"), "{}", st.detail);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logged_out_device_stays_local() {
    let net = net(MockOpts::default(), "mock-client").await;
    let store = new_store(&net, "pc-a", "shin");
    let a = start(store);
    let st = wait(&a.store, "로그인 안 됨", |s| s.state == "로그인 안 됨").await;
    assert!(st.devices.is_empty());
    // 로그인하면 붙고, 로그아웃하면 다시 떨어진다
    login(&a.store).await;
    wait(&a.store, "연결", connected).await;
    a.store.secrets.delete(store::SECRET_REFRESH);
    wait(&a.store, "로그아웃", |s| s.state == "로그인 안 됨").await;
}

/// 원격 화면 2단계. GRC 호스트(127.0.0.1 에서만 받음, 화면 보기 전용)와 GRC 뷰어 두 프로세스를
/// desk 통로로 잇는다. GRC 실행 파일 폴더를 CLAUDY_GRC_BIN 으로 줄 때만 돈다. 입력 제어는 하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grc_host_and_viewer_talk_through_desk_service() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let Some(bin) = std::env::var_os("CLAUDY_GRC_BIN").map(std::path::PathBuf::from) else {
        eprintln!("CLAUDY_GRC_BIN 이 없어 건너뜀");
        return;
    };
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    let host_port = free_port().await;
    let via = free_port().await;
    for (from, to, port) in [(&a, &b, via), (&b, &a, free_port().await)] {
        let mut peers = from.store.peers();
        peers.approve(&to.public, "peer");
        let i = peers.peers.iter().position(|p| p.public == to.public).unwrap();
        peers.peers[i].ports = BTreeMap::from([("desk".to_string(), port)]);
        from.store.save_peers(&peers).unwrap();
    }
    let mut s = b.store.settings();
    s.services = BTreeMap::from([("desk".to_string(), host_port)]);
    s.accept_incoming = true;
    b.store.save_settings(&s).unwrap();

    let data = std::env::temp_dir().join(format!("claudy-link-grc-{}", util::rand_token()));
    let pw = format!("t-{}", util::rand_token());
    let mut host = Command::new(bin.join("grc-host"))
        .args(["--bind", "127.0.0.1", "--port", &host_port.to_string(), "--policy", "view", "--auto-accept", "--once", "--password", &pw, "--data-dir"])
        .arg(data.join("host"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("grc-host 실행");
    let out = host.stdout.take().unwrap();
    let id = tokio::task::spawn_blocking(move || {
        let mut id = String::new();
        let mut lines = BufReader::new(out).lines().map_while(Result::ok);
        for line in lines.by_ref() {
            if line.contains("ID") && id.is_empty() {
                id = line.chars().filter(|c| c.is_ascii_digit()).collect();
            }
            if line.contains("127.0.0.1:") && line.starts_with('[') {
                break;
            }
        }
        // 출력 관을 닫으면 호스트의 기록 쓰기가 막히므로 끝까지 읽어 버린다
        std::thread::spawn(move || lines.for_each(drop));
        id
    })
    .await
    .unwrap();
    assert_eq!(id.len(), 9, "호스트 ID 를 읽지 못함: {id}");
    // 통로가 열릴 때까지 기다린다(붙었다 바로 끊으면 --once 호스트가 끝나므로 상태만 본다)
    let mut offered = false;
    for _ in 0..300 {
        if status(&a.store).devices.iter().any(|d| d.online && d.offers.iter().any(|o| o == "desk")) {
            offered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !offered {
        let _ = host.kill();
        panic!("상대가 desk 를 내주지 않음: {:?}", status(&a.store));
    }
    let addr = format!("127.0.0.1:{via}");
    let vdir = data.join("viewer");
    let run = tokio::task::spawn_blocking(move || {
        Command::new(bin.join("grc-viewer"))
            .args(["--id", &id, "--addr", &addr, "--password", &pw, "--request", "view", "--stats", "--wait", "5", "--no-history", "--data-dir"])
            .arg(vdir)
            .output()
    });
    let res = tokio::time::timeout(Duration::from_secs(40), run).await;
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(&data);
    let o = res.expect("뷰어가 40초 안에 끝나지 않음").unwrap().expect("grc-viewer 실행");
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    println!("{text}");
    assert!(o.status.success(), "뷰어 실패: {text}");
    assert!(!text.contains("받지 못함"), "화면이 통로를 건너오지 않음: {text}");
}

/// 자리가 다 차면 새 연결은 바로 끊기고, 자리가 나면 다시 받는다
#[tokio::test]
async fn relay_refuses_connections_over_the_limit() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let mut o = RelayOpts::new(vec![]);
    o.max_conns = 2;
    tokio::spawn(relay::serve(l, o));
    let url = format!("ws://{addr}/v1/control");
    let a = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    let _b = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    assert!(tokio_tungstenite::connect_async(url.as_str()).await.is_err());
    drop(a);
    // 자리가 나는 때는 컴퓨터가 바쁘면 늦어진다
    let again = async {
        while tokio_tungstenite::connect_async(url.as_str()).await.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), again).await.expect("자리가 났는데 받지 않음");
}

/// 휴대기기 앱은 PC 앱과 클라이언트 ID 가 다르다. 중개 서버에 함께 적은 ID 는 모두 받고, 적지 않은 ID 는 거절한다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_accepts_every_listed_client_id() {
    let listed = net(MockOpts::default(), "desktop-client, mock-client,").await;
    let a = device(&listed, "phone", "shin").await;
    wait(&a.store, "연결됨", connected).await;
    let other = net(MockOpts::default(), "desktop-client,ios-client").await;
    let b = device(&other, "phone", "shin").await;
    let st = wait(&b.store, "거절", |s| s.state == "연결 대기").await;
    assert!(st.detail.contains("확인하지 못했습니다"), "{}", st.detail);
}

/// 실제 ssh 로 dial 을 거쳐 명령을 실행한다
async fn ssh(from: &Device, to: &str, via: &str, extra: &[&str], input: Vec<u8>) -> std::process::Output {
    use std::process::Stdio;
    let proxy = format!("ProxyCommand=\"{}\" --dir \"{}\" --file-secrets dial {to} \"{via}\"", env!("CARGO_BIN_EXE_claudy-link"), from.store.dir.display());
    let mut c = tokio::process::Command::new("ssh");
    c.args(["-F", "none", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "GlobalKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", &proxy, "claudy@claudy-link"]);
    c.args(extra).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut p = c.spawn().unwrap();
    let mut i = p.stdin.take().unwrap();
    tokio::spawn(async move {
        let _ = i.write_all(&input).await;
    });
    tokio::time::timeout(Duration::from_secs(20), p.wait_with_output()).await.unwrap_or_else(|_| panic!("ssh 가 끝나지 않음 {extra:?}")).unwrap()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approved_pcs_open_each_other_without_password() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    for d in [&a, &b] {
        let mut s = d.store.settings();
        s.accept(true);
        d.store.save_settings(&s).unwrap();
    }
    std::fs::write(b.store.dir.join("routes.json"), r#"[{"name":"pc-b","local":true,"bin":"/x/claude"},{"name":"서버","args":["nobody@127.0.0.1"],"windows":true}]"#).unwrap();
    for (x, y) in [(&a, &b), (&b, &a)] {
        wait(&x.store, "서로 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == y.public && d.online)).await;
    }
    let trust = async |x: &Device, y: &Device| {
        let mut p = x.store.peers();
        p.approve(&y.public, "상대");
        assert!(p.peers[0].ports.contains_key("shell"));
        p.peers[0].ports = BTreeMap::from([("shell".to_string(), free_port().await)]);
        x.store.save_peers(&p).unwrap();
    };
    // 상대가 끊었으면 열리지 않는다
    let mut p = b.store.peers();
    p.cut(&a.public);
    b.store.save_peers(&p).unwrap();
    trust(&a, &b).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let r = ssh(&a, &b.public, "", &["echo no"], vec![]).await;
    assert!(!r.status.success() && r.stdout.is_empty());
    trust(&b, &a).await;
    let st = wait(&a.store, "상대가 PC 임을 앎", |s| s.devices.iter().any(|d| d.pc.is_some())).await;
    let pc = st.devices[0].pc.clone().unwrap();
    assert_eq!((pc.claude.as_str(), pc.pcs.len(), pc.pcs[0].name.as_str(), pc.pcs[0].windows), ("/x/claude", 1, "서버", true));
    wait(&b.store, "양쪽", |s| s.devices.iter().any(|d| d.pc.is_some())).await;
    assert!(!st.exe.is_empty());

    // 양쪽 방향. 표준 입력, 표준 오류, 끝난 값이 그대로 온다
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    let (x, y, z) = tokio::join!(
        ssh(&a, &b.public, "", &["cat; echo 오류 >&2; exit 7"], big.clone()),
        ssh(&b, &a.public, "", &["echo \"$0\"; pwd"], vec![]),
        ssh(&a, &b.public, "", &["head -c 3; exec sleep 0"], big.clone())
    );
    assert_eq!((x.status.code(), x.stdout == big, String::from_utf8_lossy(&x.stderr).trim()), (Some(7), true, "오류"));
    assert!(y.status.success() && String::from_utf8_lossy(&y.stdout).lines().count() == 2);
    assert_eq!(z.stdout.len(), 3);
    // 화면이 있는 접속
    let t = ssh(&a, &b.public, "", &["-tt", "tty; exit 3"], vec![]).await;
    assert!(t.status.code() == Some(3) && String::from_utf8_lossy(&t.stdout).contains("/dev/"), "{t:?}");
    // 실제 scp 로 보내고 받는다. 다 보내면 성공으로 끝난다
    let dir = a.store.dir.join("scp");
    std::fs::create_dir_all(&dir).unwrap();
    let (src, there, back) = (dir.join("a.bin"), dir.join("b.bin"), dir.join("c.bin"));
    std::fs::write(&src, &big).unwrap();
    let scp = async |from: String, to: String| {
        let proxy = format!("ProxyCommand=\"{}\" --dir \"{}\" --file-secrets dial {} \"\"", env!("CARGO_BIN_EXE_claudy-link"), a.store.dir.display(), b.public);
        let mut c = tokio::process::Command::new("scp");
        c.args(["-q", "-F", "none", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", &proxy, &from, &to]).kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(30), c.output()).await.expect("scp 가 끝나지 않음").unwrap()
    };
    let far = |p: &std::path::Path| format!("claudy@claudy-link:{}", p.display());
    let r = scp(src.display().to_string(), far(&there)).await;
    assert!(r.status.success() && std::fs::read(&there).unwrap() == big, "{r:?}");
    let r = scp(far(&there), back.display().to_string()).await;
    assert!(r.status.success() && std::fs::read(&back).unwrap() == big, "{r:?}");
    assert!(!scp(far(&dir.join("없음")), back.display().to_string()).await.status.success());
    // 목록에 없는 PC
    let r = ssh(&a, &b.public, "모름", &["echo no"], vec![]).await;
    assert!(String::from_utf8_lossy(&r.stderr).contains("목록에 없습니다"), "{r:?}");

    // 열쇠 없이 이 PC 의 포트에 붙은 프로그램은 쓰지 못한다
    let port = a.store.peers().peers[0].ports["shell"];
    let mut s = connect_retry(port).await;
    s.write_all(&[b'x'; 200]).await.unwrap();
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), s.read_to_end(&mut got)).await.expect("닫지 않음");
    assert!(got.is_empty());

    // 끊으면 막힌다
    let mut p = b.store.peers();
    p.cut(&a.public);
    b.store.save_peers(&p).unwrap();
    let r = ssh(&a, &b.public, "", &["echo no"], vec![]).await;
    assert!(!r.status.success() && r.stdout.is_empty());
}

/// 파일전송에 열어 둔 폴더 밖으로 나가지 못하고, 파일만 주고받게 한 기기는 명령을 쓰지 못한다
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_folders_and_files_only() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    let dir = b.store.dir.join("t");
    for d in ["자료", "받는 곳", "밖"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
        std::fs::write(dir.join(d).join("a.txt"), d).unwrap();
    }
    std::os::unix::fs::symlink(dir.join("밖"), dir.join("받는 곳/샛길")).unwrap();
    std::os::unix::fs::symlink(dir.join("밖/없음"), dir.join("받는 곳/끊김")).unwrap();
    let set = |f: &dyn Fn(&mut store::Settings)| {
        let mut s = b.store.settings();
        s.accept(true);
        f(&mut s);
        b.store.save_settings(&s).unwrap();
    };
    set(&|s| {
        s.share(dir.join("자료").to_str().unwrap(), false).unwrap();
        s.share(dir.join("받는 곳").to_str().unwrap(), true).unwrap();
    });
    wait(&a.store, "연결", |s| s.devices.iter().any(|d| d.public == b.public && d.online && d.route == "direct")).await;
    let mut p = a.store.peers();
    p.peers[0].ports = BTreeMap::from([("shell".to_string(), free_port().await)]);
    a.store.save_peers(&p).unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    let sftp = async |batch: String| {
        let proxy = format!("ProxyCommand=\"{}\" --dir \"{}\" --file-secrets dial {} \"\"", env!("CARGO_BIN_EXE_claudy-link"), a.store.dir.display(), b.public);
        let mut c = tokio::process::Command::new("sftp");
        c.args(["-q", "-F", "none", "-b", "-", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", &proxy, "claudy@claudy-link"]);
        c.env("LC_ALL", "en_US.UTF-8").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut p = c.spawn().unwrap();
        p.stdin.take().unwrap().write_all(batch.as_bytes()).await.unwrap();
        let o = tokio::time::timeout(Duration::from_secs(20), p.wait_with_output()).await.unwrap().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    };
    let (ok, t) = sftp("pwd\nls -1\nls -1 자료\n".into()).await;
    assert!(ok && t.contains("directory: /\n") && t.contains("자료") && t.contains("받는 곳") && !t.contains("밖"), "{t}");
    let mine = a.store.dir.join("m.txt");
    std::fs::write(&mine, "mine").unwrap();
    let m = mine.display();
    assert!(sftp(format!("put {m} \"/받는 곳/새것\"\nrename \"/받는 곳/새것\" \"/받는 곳/b\"\nmkdir \"/받는 곳/안\"\nput {m} \"/받는 곳/안/c\"\n")).await.0);
    assert_eq!(std::fs::read(dir.join("받는 곳/안/c")).unwrap(), b"mine");
    for bad in [
        format!("put {m} /자료/x"),
        "rm /자료/a.txt".into(),
        "rename /자료/a.txt \"/받는 곳/a2\"".into(),
        format!("put {m} \"/받는 곳/샛길/x\""),
        format!("put {m} \"/받는 곳/끊김\""),
        format!("get \"/받는 곳/샛길/a.txt\" {m}"),
        "ls \"/받는 곳/../../밖\"".into(),
        format!("ls \"{}\"", dir.join("밖").display()),
        "rmdir \"/받는 곳\"".into(),
        "mkdir /새폴더".into(),
    ] {
        let (ok, t) = sftp(bad.clone() + "\n").await;
        assert!(!ok, "{bad}: {t}");
    }
    assert_eq!(std::fs::read_dir(dir.join("밖")).unwrap().count(), 1);
    // 명령은 아직 된다. 파일만으로 바꾸면 명령, 화면, 다른 서비스가 모두 막히고 파일은 된다
    assert_eq!(ssh(&a, &b.public, "", &["echo yes"], vec![]).await.stdout, b"yes\n");
    set(&|s| { s.files_only.insert(a.public.clone()); });
    assert!(sftp("ls\n".into()).await.0);
    for x in [&["echo no"][..], &["-tt", "echo no"], &["-W", "127.0.0.1:22"]] {
        let r = ssh(&a, &b.public, "", x, vec![]).await;
        assert!(!r.status.success() && r.stdout.is_empty(), "{x:?} {r:?}");
    }
    let echo = echo_server().await;
    set(&|s| { s.services.insert("ssh".into(), echo); });
    let port = approve(&a, &b, "pc-b").await;
    assert_eq!(round_trip(port, b"no").await, 0);
    set(&|s| s.files_only.clear());
    assert_eq!(round_trip(port, b"yes").await, 3);
}

#[test]
fn login_turns_accepting_on_only_until_the_user_chooses() {
    let mut s = store::Settings::default();
    s.accept(true);
    assert_eq!(s.offers(), ["shell", "ssh"]);
    s.accept(false);
    assert!(s.offers().is_empty());
    // 이전 판에서 승인한 기기에도 새 통로의 포트가 생긴다
    let mut p: store::Peers = serde_json::from_str(r#"{"peers":[{"public":"A","ports":{"ssh":47100,"rdp":47101,"desk":47102,"phone":47103}},{"public":"B","ports":{"ssh":47104}}]}"#).unwrap();
    assert!(p.fill_ports() && !p.fill_ports());
    assert_eq!((p.peers[0].ports["ssh"], p.peers[0].ports["shell"], p.peers[1].ports.len()), (47100, 47105, 5));
}

/// 직접 닿지 못하는 두 기기가, 둘 다와 이어진 내 다른 기기를 거쳐 이어진다. 거치는 기기가 허락하지 않거나 끝의 기기가 끊었으면 안 된다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goes_through_my_other_device_when_direct_fails() {
    let net = net(MockOpts::default(), "mock-client").await;
    let a = device(&net, "pc-a", "shin").await;
    let b = device(&net, "pc-b", "shin").await;
    agent::APART.lock().unwrap().push([a.public.clone(), b.public.clone()]);
    let echo = echo_server().await;
    serve_on(&b, echo, true);
    wait(&a.store, "서로 봄", |s| connected(s) && s.devices.iter().any(|d| d.public == b.public && d.online)).await;
    let port = approve(&a, &b, "pc-b").await;
    // 거쳐 갈 기기가 없으면 이어지지 않는다
    assert_eq!(round_trip(port, b"no way").await, 0);

    let h = device(&net, "pc-h", "shin").await;
    let open = |yes: bool| {
        let mut s = h.store.settings();
        s.accept(yes);
        h.store.save_settings(&s).unwrap();
    };
    open(true);
    wait(&h.store, "둘 다와 이어짐", |s| [&a, &b].iter().all(|x| s.devices.iter().any(|d| d.public == x.public && d.route == "direct"))).await;
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    assert_eq!(round_trip(port, &big).await, big.len());
    let log = std::fs::read_to_string(h.store.dir.join("link.log")).unwrap();
    assert!(log.contains("거쳐 감 시작 pc-a") && !log.contains("들어옴 시작 pc-a"), "{log}");
    // 끝의 기기는 거친 기기가 아니라 처음 건 기기로 안다
    let log = std::fs::read_to_string(b.store.dir.join("link.log")).unwrap();
    assert!(log.contains("들어옴 시작 pc-a"), "{log}");

    // 쓰는 중에 거치는 기기가 허용을 끄면 곧 끊긴다
    let mut s = connect_retry(port).await;
    s.write_all(b"hi").await.unwrap();
    let mut two = [0u8; 2];
    s.read_exact(&mut two).await.unwrap();
    open(false);
    let end = tokio::time::timeout(Duration::from_secs(15), s.read(&mut two)).await.expect("끊기지 않음");
    assert!(matches!(end, Ok(0) | Err(_)));
    assert_eq!(round_trip(port, b"closed").await, 0);

    // 끝의 기기가 끊은 기기는 다른 기기를 거쳐도 들어가지 못한다
    open(true);
    let mut p = b.store.peers();
    p.cut(&a.public);
    b.store.save_peers(&p).unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(round_trip(port, b"cut").await, 0);
}

/// 방은 로그인 토큰의 주인에게만 열린다. 이어 붙기 표는 받은 기기에서만, 통로의 입장 값은 한 번만 듣는다.
/// 계정마다 방을 두는 cloud 에서만 돈다(CLAUDY_WORKERD)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cloud_room_opens_only_to_its_owner() {
    use claudy_link::proto::{FromRelay, Join, ToRelay};
    use claudy_link::route;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
    if std::env::var_os("CLAUDY_WORKERD").is_none() {
        return;
    }
    let net = net(MockOpts::default(), "mock-client").await;
    let base = format!("ws://{}/v1", net.relay);
    let token = async |who: &str| {
        let st = new_store(&net, who, who);
        login(&st).await;
        let (p, rt) = (agent::provider(&st, &st.settings()), st.refresh_token().unwrap());
        let _ = std::fs::remove_dir_all(&st.dir);
        tokio::task::spawn_blocking(move || oauth::refresh(&p, &rt).ok().unwrap().id_token).await.unwrap()
    };
    let open = async |path: &str, room: &str| {
        let mut r = format!("{base}/{path}").into_client_request().unwrap();
        r.headers_mut().insert(route::HEADER, room.parse().unwrap());
        tokio_tungstenite::connect_async(r).await.map(|x| x.0)
    };
    let key = || util::b64(&util::rand_bytes::<32>());
    let hello = |t: &str, k: &str, keep| Message::text(serde_json::to_string(&ToRelay::Hello { v: claudy_link::PROTOCOL, token: t.into(), public: k.into(), name: "x".into(), offers: vec![], keep }).unwrap());
    async fn next<S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin>(ws: &mut S) -> Option<FromRelay> {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("답이 없음") {
            Some(Ok(Message::Text(t))) => Some(serde_json::from_str(t.as_str()).unwrap()),
            _ => None,
        }
    }
    let (ta, tb) = (token("shin").await, token("other").await);
    let (ra, rb) = (route::of(&ta), route::of(&tb));
    assert_ne!(ra, rb);
    // 방 이름이 없거나 꼴이 틀리면 열리지 않는다
    assert!(open("control", "").await.is_err());
    assert!(open("control", "../x").await.is_err());
    // 남의 방에는 내 토큰으로 들어가지 못한다
    let mut w = open("control", &ra).await.unwrap();
    w.send(hello(&tb, &key(), false)).await.unwrap();
    assert!(matches!(next(&mut w).await, Some(FromRelay::Error { .. })));
    assert!(next(&mut w).await.is_none(), "끊어야 한다");
    // 내용을 바꾼 토큰
    let mut parts: Vec<String> = ta.split('.').map(str::to_string).collect();
    let mut body: serde_json::Value = serde_json::from_slice(&util::unb64(&parts[1]).unwrap()).unwrap();
    body["exp"] = 4_000_000_000u64.into();
    parts[1] = util::b64(body.to_string().as_bytes());
    let mut w = open("control", &ra).await.unwrap();
    w.send(hello(&parts.join("."), &key(), false)).await.unwrap();
    assert!(matches!(next(&mut w).await, Some(FromRelay::Error { .. })));
    // 바른 토큰. 표를 받는다
    let (ka, kb) = (key(), key());
    let mut a = open("control", &ra).await.unwrap();
    a.send(hello(&ta, &ka, true)).await.unwrap();
    let Some(FromRelay::Welcome { keep, .. }) = next(&mut a).await else { panic!("환영이 없음") };
    assert_eq!(route::of(&keep), ra);
    // 표는 다른 기기 키로는 듣지 않는다
    let mut w = open("control", &ra).await.unwrap();
    w.send(hello(&keep, &kb, false)).await.unwrap();
    assert!(matches!(next(&mut w).await, Some(FromRelay::KeepBad)));
    // 같은 기기는 표로 다시 붙고, 이전 연결은 끊긴다
    let mut a2 = open("control", &ra).await.unwrap();
    a2.send(hello(&keep, &ka, false)).await.unwrap();
    assert!(matches!(next(&mut a2).await, Some(FromRelay::Welcome { .. })));
    while next(&mut a).await.is_some() {}
    // 둘째 기기와 통로
    let mut b = open("control", &ra).await.unwrap();
    b.send(hello(&ta, &kb, false)).await.unwrap();
    assert!(matches!(next(&mut b).await, Some(FromRelay::Welcome { .. })));
    a2.send(Message::text(serde_json::to_string(&ToRelay::Connect { rid: 1, to: kb.clone() }).unwrap())).await.unwrap();
    let find = async |ws: &mut _| loop {
        if let Some(FromRelay::Chan { id, token, .. }) = next(ws).await {
            return Join { id, token };
        }
    };
    let (ja, jb) = (find(&mut a2).await, find(&mut b).await);
    let join = |j: &Join| Message::text(serde_json::to_string(j).unwrap());
    // 입장 값이 틀리면 끊긴다
    let mut w = open("chan", &ra).await.unwrap();
    w.send(join(&Join { id: ja.id.clone(), token: util::rand_token() })).await.unwrap();
    assert!(next(&mut w).await.is_none());
    // 먼저 온 쪽이 보낸 것은 상대가 올 때까지 맡아 둔다
    let mut ca = open("chan", &ra).await.unwrap();
    ca.send(join(&ja)).await.unwrap();
    ca.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    // 같은 값으로 또 들어오지 못한다
    let mut w = open("chan", &ra).await.unwrap();
    w.send(join(&ja)).await.unwrap();
    assert!(next(&mut w).await.is_none());
    let mut cb = open("chan", &ra).await.unwrap();
    cb.send(join(&jb)).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), cb.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(got.into_data().as_ref(), [1, 2, 3]);
    cb.send(Message::binary(vec![9u8; 1000])).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), ca.next()).await.unwrap().unwrap().unwrap().into_data().len(), 1000);
    // 주소 교환보다 훨씬 많은 양은 흘리지 않는다
    for _ in 0..10 {
        let _ = ca.send(Message::binary(vec![0u8; 60_000])).await;
    }
    let mut n = 0;
    while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_secs(5), cb.next()).await {
        n += m.into_data().len();
    }
    assert!(n <= 256 * 1024, "{n}");
}

/// 네 로그인이 모두 되고 서로 섞이지 않는다. 메타는 https 로만 되돌려 주고 갱신 토큰이 없어,
/// 연결 서비스의 /cb 를 거쳐 돌아오고 이어 붙기 표로 다시 붙는다
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_logins_each_reach_their_own_devices() {
    if std::env::var_os("CLAUDY_WORKERD").is_none() {
        return;
    }
    agent::STUN.store(false, std::sync::atomic::Ordering::Relaxed);
    let mut idps = Vec::new();
    for i in &store::IDPS {
        let o = MockOpts { audience: format!("{}-app", i.key), no_email: i.key != "google", no_refresh: i.once, ..MockOpts::default() };
        idps.push((i.key, idp::mock_idp(TcpListener::bind("127.0.0.1:0").await.unwrap(), o).await.unwrap()));
    }
    let vs = idps.iter().map(|(k, m)| Verifier::new(&m.jwks_url(), &[m.issuer()], &format!("{k}-app"))).collect();
    let (relay, _task) = serve_relay(vs).await;
    let mut all = Vec::new();
    for (k, m) in idps {
        let net = Net { idp: m, relay, task: tokio::spawn(async {}) };
        for n in ["a", "b"] {
            let st = new_store(&net, &format!("{k}-{n}"), "shin");
            let mut s = st.settings();
            (s.provider, s.client_id) = (k.into(), format!("{k}-app"));
            s.accept(true);
            st.save_settings(&s).unwrap();
            login(&st).await;
            all.push((k, start(st)));
        }
    }
    for w in all.chunks(2) {
        let (k, a, b) = (w[0].0, &w[0].1, &w[1].1);
        let st = wait(&a.store, "짝과 직접 연결", |s| s.devices.iter().any(|d| d.public == b.public && d.route == "direct")).await;
        assert_eq!((st.provider.as_str(), st.devices.len()), (k, 1), "다른 로그인의 기기가 보임");
        // 메타는 첫 로그인 토큰이 표로 바뀌어 있다
        assert_eq!(a.store.refresh_token().unwrap().starts_with(claudy_link::proto::KEEP), k == "meta");
    }
    // 표만 가지고 다시 켜도 붙는다
    let (_, m) = all.pop().unwrap();
    let again = m.store.clone();
    let _ = m.stop.send(true);
    wait(&again, "꺼짐", |s| s.state == "꺼짐").await;
    let (_tx, rx) = watch::channel(false);
    let st = again.clone();
    let t = tokio::spawn(async move { agent::run(st, rx).await });
    wait(&again, "표로 다시 연결", connected).await;
    // 쓸 수 없는 표면 다시 로그인하라고 알린다
    again.secrets.set(store::SECRET_REFRESH, format!("{}{}.x", claudy_link::proto::KEEP, "0".repeat(64)).as_bytes()).unwrap();
    wait(&again, "다시 로그인 필요", |s| s.state == "다시 로그인 필요").await;
    t.abort();
}
