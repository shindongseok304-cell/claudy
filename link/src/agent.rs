//! 기기 실행기. 로그인 상태를 유지하며 중개 서버에 붙어 있고,
//! 승인한 기기로 나가는 통로(이 PC 의 127.0.0.1 포트)와 들어오는 통로를 처리한다.
//!
//! 들어오는 통로는 다음을 모두 만족해야 열린다.
//! 1. 이 PC 에서 「원격 접속 받기」를 켰다(기본 꺼짐)
//! 2. 상대 기기 키가 이 PC 의 연결 목록에 있다(핸드셰이크로 확인한 키). 같은 계정의 기기는 저절로 들어가고, 사용자가 끊으면 빠진다
//! 3. 요청한 서비스가 이 PC 의 허용 서비스에 있다

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::direct::{self, Direct};
use crate::noise;
use crate::phone;
use crate::oauth::{self, Provider, RefreshError};
use crate::proto::{Aliases, DeviceInfo, FromRelay, Join, ToRelay};
use crate::store::{Peers, REACH, SERVICES, SHELL, Settings, Store};
use crate::util;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusDevice {
    pub public: String,
    pub fingerprint: String,
    pub name: String,
    /// 별명을 붙였으면 그 기기가 스스로 알린 이름
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub own: String,
    pub online: bool,
    /// 이 PC 가 승인한 기기인가
    pub trusted: bool,
    /// 승인할 때 두 PC 화면에서 같아야 하는 확인 번호
    pub code: String,
    pub offers: Vec<String>,
    /// 승인한 기기로 나가는 통로의 이 PC 쪽 포트
    pub ports: BTreeMap<String, u16>,
    /// 터미널과 파일을 바로 열 수 있는 PC 면 그 PC 가 알려 준 것
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc: Option<Pc>,
    /// direct 직접 연결됨 | none 직접 잇지 못함. 꺼져 있거나 아직 모르면 비어 있다
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub route: String,
    /// 직접 잇지 못한 까닭
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub route_why: String,
}

/// 받는 PC 가 알려 주는 것. 접속 정보와 열쇠는 들어 있지 않다
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pc {
    pub windows: bool,
    /// Claude Code 실행 파일
    pub claude: String,
    pub pcs: Vec<PcVia>,
}

/// 그 PC 를 거쳐 갈 수 있는 PC
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PcVia {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub machine: String,
    pub name: String,
    pub windows: bool,
    pub claude: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Status {
    /// 로그인 안 됨 | 설정 필요 | 연결 중 | 연결됨 | 다시 로그인 필요 | 등록 해제됨 | 연결 대기
    pub state: String,
    pub detail: String,
    pub email: String,
    /// 로그인에 쓰는 서비스(store::IDPS 의 key)
    #[serde(default)]
    pub provider: String,
    pub relay: String,
    pub public: String,
    pub fingerprint: String,
    pub name: String,
    pub accept_incoming: bool,
    pub services: BTreeMap<String, u16>,
    pub devices: Vec<StatusDevice>,
    /// 같은 계정이 함께 쓰는 별명
    #[serde(default)]
    pub aliases: Aliases,
    pub updated: u64,
    pub pid: u32,
    /// 이 실행 파일. 설정 앱과 서버가 ssh 의 ProxyCommand 로 쓴다
    #[serde(default)]
    pub exe: String,
}

/// 실행기에 맡기는 일(cmd 폴더의 파일 하나)
#[derive(Debug, Serialize, Deserialize)]
pub struct Command {
    /// 계정의 기기 목록에서 지울 기기 키
    #[serde(default)]
    pub forget: String,
}

struct ChanInfo {
    id: String,
    token: String,
}

type ConnReq = (String, oneshot::Sender<Result<ChanInfo, String>>);

struct Ctx {
    store: Store,
    private: Vec<u8>,
    public: String,
    relay: String,
    conn_tx: mpsc::UnboundedSender<ConnReq>,
    /// 휴대폰 조작과 터미널 통로를 쓸 프로그램이 내야 하는 열쇠
    phone_key: String,
    /// 물어본 PC. 답이 없으면 None
    pcs: std::sync::Mutex<HashMap<String, (Instant, Option<Pc>)>>,
    /// 기기끼리 직접 이은 연결. 중개 서버가 끊겨도 남는다
    direct: Arc<Direct>,
}

enum End {
    Stop,
    Reconnect(String),
    Revoked,
    Changed,
}

fn stamp(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// ID 토큰이 끝나는 때. 읽지 못하면 0
pub fn jwt_exp(token: &str) -> u64 {
    token
        .split('.')
        .nth(1)
        .and_then(util::unb64)
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("exp").and_then(|e| e.as_u64()))
        .unwrap_or(0)
}

/// http 로 되돌려 주지 않는 로그인 서비스가 거쳐 갈 주소. 연결 서비스가 127.0.0.1 로 넘겨준다
fn bounce(s: &Settings) -> String {
    let via = crate::store::idp(s.provider()).via_cloud;
    if via { format!("{}/cb", s.relay().replacen("ws", "http", 1)) } else { String::new() }
}

pub fn provider(store: &Store, s: &Settings) -> Provider {
    Provider { kind: s.provider(), auth_url: s.auth(), token_url: s.token(), client_id: s.client(), client_secret: store.client_secret(s.provider()), bounce: bounce(s) }
}

fn revoked_path(store: &Store) -> std::path::PathBuf {
    store.dir.join("revoked")
}

pub fn is_revoked(store: &Store) -> bool {
    revoked_path(store).exists()
}

pub fn clear_revoked(store: &Store) {
    let _ = std::fs::remove_file(revoked_path(store));
}

fn base_status(store: &Store, public: &str, s: &Settings, state: &str, detail: &str) -> Status {
    let aliases = store.aliases().names;
    let mut devices = device_rows(public, &[], &store.peers());
    rename(&mut devices, &aliases);
    Status {
        state: state.into(),
        detail: detail.into(),
        provider: s.provider().into(),
        relay: s.relay(),
        public: public.into(),
        fingerprint: util::fingerprint(public),
        name: aliases.get(public).cloned().unwrap_or_else(|| s.name()),
        accept_incoming: s.accept_incoming,
        services: s.services.clone(),
        updated: util::now_secs(),
        pid: std::process::id(),
        exe: std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
        devices,
        aliases,
        ..Default::default()
    }
}

/// 별명을 모르는 중개 서버이거나 아직 보내지 못했어도 이 기기에서는 별명으로 보인다
fn rename(rows: &mut [StatusDevice], names: &Aliases) {
    for d in rows {
        if let Some(a) = names.get(&d.public).filter(|a| **a != d.name) {
            if d.own.is_empty() {
                d.own = d.name.clone();
            }
            d.name = a.clone();
        }
    }
}

/// 중개 서버가 알려 준 기기와 이 PC 의 승인 목록을 합쳐 화면용 목록을 만든다
fn device_rows(me: &str, relay: &[DeviceInfo], peers: &Peers) -> Vec<StatusDevice> {
    let mut rows: Vec<StatusDevice> = relay
        .iter()
        .filter(|d| d.public != me)
        .map(|d| {
            let p = peers.get(&d.public);
            StatusDevice {
                public: d.public.clone(),
                fingerprint: util::fingerprint(&d.public),
                name: d.name.clone(),
                own: d.own.clone(),
                online: d.online,
                trusted: p.is_some(),
                code: util::pair_code(me, &d.public),
                offers: d.offers.clone(),
                ports: p.map(|p| p.ports.clone()).unwrap_or_default(),
                ..Default::default()
            }
        })
        .collect();
    for p in &peers.peers {
        if !rows.iter().any(|r| r.public == p.public) {
            rows.push(StatusDevice {
                public: p.public.clone(),
                fingerprint: util::fingerprint(&p.public),
                name: p.name.clone(),
                own: String::new(),
                online: false,
                trusted: true,
                code: util::pair_code(me, &p.public),
                offers: Vec::new(),
                ports: p.ports.clone(),
                ..Default::default()
            });
        }
    }
    rows
}

/// 같은 계정으로 로그인한 기기는 따로 승인하지 않아도 서로 잇는다. 중개 서버는 구글·네이버가 확인한 계정의 기기만 알려 준다
fn join(ctx: &Ctx, devices: &[DeviceInfo]) -> bool {
    let mut peers = ctx.store.peers();
    let first = peers.peers.is_empty();
    // 계정에서 등록 해제했거나 다른 계정의 기기는 뺀다. 꺼진 기기는 목록에 남아 있다
    let had = peers.peers.len();
    peers.peers.retain(|p| devices.iter().any(|d| d.public == p.public));
    let gone = had != peers.peers.len();
    let new = peers.join(devices.iter().filter(|d| d.public != ctx.public).map(|d| (d.public.as_str(), d.name.as_str())));
    if (new.is_empty() && !gone) || ctx.store.save_peers(&peers).is_err() {
        return false;
    }
    if new.is_empty() {
        return true;
    }
    ctx.store.log(&format!("같은 계정의 기기와 연결됨 {}", new.join(", ")));
    // 처음 로그인했을 때는 알릴 새 기기가 아니다
    if !first {
        notify(&format!("새 기기가 연결되었습니다: {}", new.join(", ")));
    }
    true
}

/// 화면 알림. 명령줄로 띄운 실행기만 켠다(시험은 알리지 않는다)
pub static NOTIFY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 바깥 주소를 STUN 으로 묻는다. 한 컴퓨터 안의 시험은 끈다
pub static STUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// 시험에서 서로 직접 닿지 못하게 둘 기기의 짝
#[doc(hidden)]
pub static APART: std::sync::Mutex<Vec<[String; 2]>> = std::sync::Mutex::new(Vec::new());
#[doc(hidden)]
pub fn apart(a: &str, b: &str) -> bool {
    APART.lock().is_ok_and(|l| l.iter().any(|p| p.iter().any(|x| x == a) && p.iter().any(|x| x == b)))
}

/// 기기 이름은 다른 기기가 정한 글이라 스크립트에 끼우지 않고 인자나 환경 변수로만 넘긴다
fn notify(text: &str) {
    if !NOTIFY.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut c;
    if cfg!(target_os = "macos") {
        c = std::process::Command::new("/usr/bin/osascript");
        c.args(["-e", "on run a", "-e", "display notification (item 1 of a) with title \"Claudy\"", "-e", "end run", "--", text]);
    } else if cfg!(windows) {
        c = std::process::Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", "$m=[Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime];$x=$m::GetTemplateContent(1);$t=$x.GetElementsByTagName('text');$null=$t[0].AppendChild($x.CreateTextNode('Claudy'));$null=$t[1].AppendChild($x.CreateTextNode($env:CLAUDY_NOTE));$m::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))"]).env("CLAUDY_NOTE", text);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
    } else {
        c = std::process::Command::new("notify-send");
        c.args(["--", "Claudy", text]);
    }
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    if let Ok(mut p) = c.spawn() {
        std::thread::spawn(move || p.wait());
    }
}

fn learn(store: &Store, server: Aliases) {
    let old = store.aliases();
    let mut n = old.clone();
    n.take(server);
    if n != old {
        let _ = crate::store::write_json(&store.aliases_path(), &n);
    }
}

fn write_status(store: &Store, st: &Status) {
    let _ = crate::store::write_json(&store.status_path(), st);
}

async fn pause(stop: &mut watch::Receiver<bool>, secs: u64) -> bool {
    tokio::select! {
        _ = stop.changed() => {}
        _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
    }
    *stop.borrow()
}

/// 실행기를 돌린다. stop 이 true 가 되면 끝난다
pub async fn run(store: Store, mut stop: watch::Receiver<bool>) -> Result<(), String> {
    // 같은 보관 폴더로는 실행기를 하나만 띄운다(둘이 뜨면 중개 서버에서 서로를 밀어낸다)
    let _ = std::fs::create_dir_all(&store.dir);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(store.dir.join("agent.lock"))
        .map_err(|e| format!("잠금 파일을 열지 못했습니다: {e}"))?;
    if lock.try_lock().is_err() {
        return Err("실행기가 이미 떠 있습니다".into());
    }
    let (private, public) = store.device_key()?;
    store.log(&format!("실행기 시작 기기 {}", util::fingerprint(&public)));
    let phone_key = phone::make_key(&store.dir)?;
    let mut peers = store.peers();
    if peers.fill_ports() {
        store.save_peers(&peers)?;
    }
    let direct = Direct::new(STUN.load(std::sync::atomic::Ordering::Relaxed))?;
    let mut backoff = 2u64;
    let mut relogin = false;
    loop {
        if *stop.borrow() {
            break;
        }
        let s = store.settings();
        if is_revoked(&store) {
            write_status(&store, &base_status(&store, &public, &s, "등록 해제됨", "다른 기기에서 이 PC 의 등록을 해제했습니다. 다시 쓰려면 기기를 새로 등록하세요"));
            if pause(&mut stop, 3).await {
                break;
            }
            continue;
        }
        if s.relay().is_empty() || s.client().is_empty() {
            write_status(&store, &base_status(&store, &public, &s, "설정 필요", &format!("중개 서버 주소와 {} 클라이언트 ID 가 필요합니다", crate::store::idp(s.provider()).label)));
            if pause(&mut stop, 3).await {
                break;
            }
            continue;
        }
        // 설정 파일을 손으로 고쳐 넣은 주소도 여기서 막는다. 로그인 토큰이 암호화되지 않은 길로 나가지 않게 한다
        if let Err(m) = util::require_tls(&s.relay(), "중개 서버") {
            write_status(&store, &base_status(&store, &public, &s, "설정 필요", &m));
            if pause(&mut stop, 3).await {
                break;
            }
            continue;
        }
        let Some(mut rt) = store.refresh_token() else {
            // 만료로 지운 경우에는 다시 로그인할 때까지 그 안내를 유지한다
            if !relogin {
                write_status(&store, &base_status(&store, &public, &s, "로그인 안 됨", ""));
            }
            if pause(&mut stop, 1).await {
                break;
            }
            continue;
        };
        relogin = false;
        write_status(&store, &base_status(&store, &public, &s, "연결 중", ""));
        let p = provider(&store, &s);
        let rt2 = rt.clone();
        let p2 = p.clone();
        let tokens = tokio::task::spawn_blocking(move || oauth::refresh(&p2, &rt2)).await.map_err(|e| e.to_string())?;
        let id_token = match tokens {
            Ok(t) => {
                // 로그인 서버가 갱신 토큰을 바꿔 주면 새 값으로 바꿔 둔다
                if let Some(n) = t.refresh_token.filter(|n| *n != rt) {
                    let _ = store.secrets.set(crate::store::SECRET_REFRESH, n.as_bytes());
                    rt = n;
                }
                t.id_token
            }
            Err(e @ (RefreshError::Expired | RefreshError::NoIdToken)) => {
                if e == RefreshError::NoIdToken {
                    store.log("갱신 응답에 로그인 토큰이 없음");
                }
                store.secrets.delete(crate::store::SECRET_REFRESH);
                store.log("갱신 토큰이 만료되었거나 취소됨. 다시 로그인 필요");
                relogin = true;
                write_status(&store, &base_status(&store, &public, &s, "다시 로그인 필요", "로그인 기간이 끝났습니다. 다시 로그인하세요"));
                if pause(&mut stop, 2).await {
                    break;
                }
                continue;
            }
            Err(RefreshError::Temporary(m)) => {
                store.log(&format!("로그인 갱신 실패: {m}"));
                write_status(&store, &base_status(&store, &public, &s, "연결 대기", &m));
                if pause(&mut stop, backoff).await {
                    break;
                }
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let (conn_tx, conn_rx) = mpsc::unbounded_channel::<ConnReq>();
        let ctx = Arc::new(Ctx { store: store.clone(), private: private.clone(), public: public.clone(), relay: s.relay(), conn_tx, phone_key: phone_key.clone(), pcs: Default::default(), direct: direct.clone() });
        match session(ctx, s.clone(), p, rt, id_token, conn_rx, &mut stop).await {
            End::Stop => break,
            End::Revoked => {
                let _ = std::fs::write(revoked_path(&store), b"");
                store.secrets.delete(crate::store::SECRET_REFRESH);
                store.log("이 기기는 등록 해제되었다");
            }
            End::Changed => {
                backoff = 2;
            }
            End::Reconnect(m) => {
                store.log(&format!("중개 서버 연결 끊김: {m}"));
                write_status(&store, &base_status(&store, &public, &s, "연결 대기", &m));
                if pause(&mut stop, backoff).await {
                    break;
                }
                backoff = (backoff * 2).min(60);
            }
        }
    }
    let s = store.settings();
    write_status(&store, &base_status(&store, &public, &s, "꺼짐", ""));
    store.log("실행기 끝");
    Ok(())
}

struct Session {
    ctx: Arc<Ctx>,
    email: String,
    devices: Vec<DeviceInfo>,
    /// 기기, 서비스, 포트마다 하나. 포트를 바꾸면 이전 포트는 닫고 새로 연다
    listeners: HashMap<(String, String, u16), JoinHandle<()>>,
}

impl Session {
    fn publish(&self, s: &Settings) {
        let mut st = base_status(&self.ctx.store, &self.ctx.public, s, "연결됨", "");
        st.email = self.email.clone();
        st.devices = device_rows(&self.ctx.public, &self.devices, &self.ctx.store.peers());
        rename(&mut st.devices, &st.aliases);
        let pcs = self.ctx.pcs.lock().unwrap_or_else(|p| p.into_inner());
        for d in st.devices.iter_mut().filter(|d| d.trusted) {
            d.pc = pcs.get(&d.public).and_then(|p| p.1.clone());
            if self.ctx.direct.live(&d.public).is_some() {
                d.route = "direct".into();
            } else if let Some(w) = self.ctx.direct.why(&d.public).filter(|_| d.online) {
                (d.route, d.route_why) = ("none".into(), w);
            }
        }
        drop(pcs);
        write_status(&self.ctx.store, &st);
    }

    /// 승인 목록에 맞춰 나가는 통로의 포트를 연다. 목록에서 빠진 기기의 포트는 닫는다
    fn reconcile(&mut self) {
        let peers = self.ctx.store.peers();
        self.ctx.direct.retain(|k| peers.trusted(k));
        let mut want = std::collections::HashSet::new();
        for p in &peers.peers {
            for (svc, port) in &p.ports {
                if REACH.contains(&svc.as_str()) {
                    want.insert((p.public.clone(), svc.clone(), *port));
                }
            }
        }
        self.listeners.retain(|k, h| {
            let keep = want.contains(k) && !h.is_finished();
            if !keep {
                h.abort();
            }
            keep
        });
        for k in want {
            if !self.listeners.contains_key(&k) {
                let h = tokio::spawn(listen(self.ctx.clone(), k.0.clone(), k.1.clone(), k.2));
                self.listeners.insert(k, h);
            }
        }
    }

    /// 승인한 기기가 터미널과 파일을 내주는 PC 인지, 거쳐 갈 수 있는 PC 가 무엇인지 물어 둔다
    fn ask_pcs(&self, done: &mpsc::UnboundedSender<()>) {
        let peers = self.ctx.store.peers();
        for d in self.devices.iter().filter(|d| d.online && d.public != self.ctx.public && peers.trusted(&d.public)) {
            // 휴대폰은 전지를 아끼려고 쓸 때만 잇는다
            if d.offers.iter().any(|o| o == phone::SERVICE || o == phone::MOBILE) {
                continue;
            }
            if self.ctx.direct.live(&d.public).is_none() && !self.ctx.direct.resting(&d.public) {
                let (ctx, public, done) = (self.ctx.clone(), d.public.clone(), done.clone());
                tokio::spawn(async move {
                    let _ = connect(&ctx, &public, false, false).await;
                    let _ = done.send(());
                });
            }
            {
                let mut l = self.ctx.pcs.lock().unwrap_or_else(|p| p.into_inner());
                let old = l.get(&d.public).cloned();
                // 답한 PC 는 5분, 상대가 아직 승인하지 않았을 수 있는 기기는 10초마다 다시 묻는다
                if old.as_ref().is_some_and(|(t, p)| t.elapsed() < Duration::from_secs(if p.is_some() { 300 } else { 10 })) {
                    continue;
                }
                l.insert(d.public.clone(), (Instant::now(), old.and_then(|o| o.1)));
            }
            let (ctx, public, done) = (self.ctx.clone(), d.public.clone(), done.clone());
            tokio::spawn(async move {
                let q = serde_json::json!({ "open": SHELL, "list": true });
                let got = tokio::time::timeout(Duration::from_secs(12), reach(&ctx, &public, &q, false)).await;
                let pc = match got {
                    Ok(Ok((chan, a))) => {
                        chan.close().await;
                        // 이전 판의 PC 는 pc 를 알려 주지 않는다
                        serde_json::from_value::<Pc>(a["pc"].clone()).ok()
                    }
                    _ => None,
                };
                ctx.pcs.lock().unwrap_or_else(|p| p.into_inner()).insert(public, (Instant::now(), pc));
                let _ = done.send(());
            });
        }
    }

    fn close_all(&mut self) {
        for (_, h) in self.listeners.drain() {
            h.abort();
        }
    }
}

async fn session(
    ctx: Arc<Ctx>,
    mut settings: Settings,
    provider: Provider,
    mut refresh_token: String,
    id_token: String,
    mut conn_rx: mpsc::UnboundedReceiver<ConnReq>,
    stop: &mut watch::Receiver<bool>,
) -> End {
    let url = format!("{}/v1/control", ctx.relay);
    let ws = match util::open_ws(&url, &id_token).await {
        Ok(ws) => ws,
        Err(e) => return End::Reconnect(e),
    };
    let (mut tx, mut rx) = ws.split();
    // 로그인 갱신과 접속 사이에 바뀐 설정을 놓치지 않도록, 표시를 먼저 찍고 설정을 다시 읽는다
    let mut seen = (stamp(&ctx.store.settings_path()), stamp(&ctx.store.peers_path()));
    let fresh = ctx.store.settings();
    if fresh.relay() != settings.relay() || fresh.client() != settings.client() {
        return End::Changed;
    }
    settings = fresh;
    let hello = ToRelay::Hello { v: crate::PROTOCOL, token: id_token.clone(), public: ctx.public.clone(), name: settings.name(), offers: settings.offers(), keep: refresh_token.starts_with(oauth::ONCE) };
    if tx.send(Message::text(serde_json::to_string(&hello).unwrap_or_default())).await.is_err() {
        return End::Reconnect("중개 서버에 보내지 못했습니다".into());
    }
    let mut exp = jwt_exp(&id_token);
    let mut sess = Session { ctx: ctx.clone(), email: String::new(), devices: Vec::new(), listeners: HashMap::new() };
    let mut pending: HashMap<u64, oneshot::Sender<Result<ChanInfo, String>>> = HashMap::new();
    let mut next_rid = 1u64;
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut ticks = 0u64;
    let mut welcomed = false;
    // 중개 서버가 별명을 아는 판인가. 모르면 보내지 않고 두었다가 바뀐 뒤 보낸다
    let mut shared = false;
    let mut named = stamp(&ctx.store.aliases_path());
    let (asked_tx, mut asked) = mpsc::unbounded_channel();
    let end = loop {
        tokio::select! {
            _ = stop.changed() => {
                if *stop.borrow() {
                    break End::Stop;
                }
            }
            _ = asked.recv() => {
                if welcomed {
                    sess.publish(&settings);
                }
            }
            _ = ctx.direct.news.notified() => {
                if welcomed {
                    sess.publish(&settings);
                }
            }
            req = conn_rx.recv() => {
                let Some((to, reply)) = req else { break End::Stop };
                let rid = next_rid;
                next_rid += 1;
                pending.insert(rid, reply);
                let m = ToRelay::Connect { rid, to };
                if tx.send(Message::text(serde_json::to_string(&m).unwrap_or_default())).await.is_err() {
                    break End::Reconnect("중개 서버에 보내지 못했습니다".into());
                }
            }
            msg = rx.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                    Some(Ok(_)) | None => break End::Reconnect("중개 서버가 연결을 닫았습니다".into()),
                    Some(Err(e)) => break End::Reconnect(format!("{e}")),
                };
                let Ok(m) = serde_json::from_str::<FromRelay>(text.as_str()) else { continue };
                match m {
                    FromRelay::Welcome { email, devices, aliases, keep, .. } => {
                        welcomed = true;
                        if !keep.is_empty() {
                            let _ = ctx.store.secrets.set(crate::store::SECRET_REFRESH, keep.as_bytes());
                            exp = 0;
                            refresh_token = keep;
                        }
                        if let Some(a) = aliases {
                            shared = true;
                            learn(&ctx.store, a);
                        }
                        join(&ctx, &devices);
                        sess.email = email;
                        sess.devices = devices;
                        sess.reconcile();
                        sess.publish(&settings);
                        ctx.store.log("중개 서버에 연결됨");
                    }
                    FromRelay::Devices { devices, aliases } => {
                        if let Some(a) = aliases {
                            learn(&ctx.store, a);
                        }
                        if join(&ctx, &devices) {
                            sess.devices = devices;
                            sess.reconcile();
                        } else {
                            sess.devices = devices;
                        }
                        sess.publish(&settings);
                    }
                    FromRelay::Chan { rid, id, token, peer, initiator } => {
                        if initiator {
                            if let Some(r) = pending.remove(&rid) {
                                let _ = r.send(Ok(ChanInfo { id, token }));
                            }
                        } else {
                            tokio::spawn(incoming(ctx.clone(), ChanInfo { id, token }, peer));
                        }
                    }
                    FromRelay::ConnectErr { rid, msg } => {
                        if let Some(r) = pending.remove(&rid) {
                            let _ = r.send(Err(msg));
                        }
                    }
                    // 표가 끝났다. 로그인을 지우면 바깥 고리가 다시 로그인하라고 알린다
                    FromRelay::KeepBad => {
                        let _ = ctx.store.secrets.set(crate::store::SECRET_REFRESH, oauth::ONCE.as_bytes());
                        break End::Changed;
                    }
                    FromRelay::Revoked => break End::Revoked,
                    FromRelay::Error { msg } => break End::Reconnect(msg),
                    FromRelay::Pong => {}
                }
            }
            _ = tick.tick() => {
                ticks += 1;
                // 로그아웃했거나 다른 계정으로 로그인했으면 다시 붙는다
                if ctx.store.refresh_token().as_deref() != Some(refresh_token.as_str()) {
                    break End::Changed;
                }
                let now = (stamp(&ctx.store.settings_path()), stamp(&ctx.store.peers_path()));
                if now.0 != seen.0 {
                    let n = ctx.store.settings();
                    if n.relay() != ctx.relay || n.client() != provider.client_id || n.token() != provider.token_url {
                        break End::Changed;
                    }
                    settings = n;
                    let m = ToRelay::Update { name: settings.name(), offers: settings.offers() };
                    let _ = tx.send(Message::text(serde_json::to_string(&m).unwrap_or_default())).await;
                }
                if now != seen {
                    seen = now;
                    sess.reconcile();
                    if welcomed {
                        sess.publish(&settings);
                    }
                }
                if shared {
                    let mut n = ctx.store.aliases();
                    if !n.unsent.is_empty() {
                        for k in std::mem::take(&mut n.unsent) {
                            let m = ToRelay::Alias { name: n.names.get(&k).cloned().unwrap_or_default(), keys: vec![k] };
                            let _ = tx.send(Message::text(serde_json::to_string(&m).unwrap_or_default())).await;
                        }
                        let _ = crate::store::write_json(&ctx.store.aliases_path(), &n);
                    }
                }
                let at = stamp(&ctx.store.aliases_path());
                if at != named {
                    named = at;
                    if welcomed {
                        sess.publish(&settings);
                    }
                }
                if welcomed {
                    sess.ask_pcs(&asked_tx);
                }
                // 맡겨진 일(등록 해제 요청)을 처리한다
                if let Ok(rd) = std::fs::read_dir(ctx.store.cmd_dir()) {
                    for f in rd.flatten() {
                        let cmd = std::fs::read_to_string(f.path()).ok().and_then(|t| serde_json::from_str::<Command>(&t).ok());
                        let _ = std::fs::remove_file(f.path());
                        if let Some(c) = cmd.filter(|c| !c.forget.is_empty()) {
                            let m = ToRelay::Forget { public: c.forget };
                            let _ = tx.send(Message::text(serde_json::to_string(&m).unwrap_or_default())).await;
                        }
                    }
                }
                if ticks % 12 == 0 {
                    let _ = tx.send(Message::text(serde_json::to_string(&ToRelay::Ping).unwrap_or_default())).await;
                    if welcomed {
                        sess.publish(&settings);
                    }
                }
                // ID 토큰이 끝나기 5분 전에 새로 받아 알린다
                if exp != 0 && util::now_secs() + 300 >= exp {
                    let (p2, rt2) = (provider.clone(), refresh_token.clone());
                    match tokio::task::spawn_blocking(move || oauth::refresh(&p2, &rt2)).await {
                        Ok(Ok(t)) => {
                            exp = jwt_exp(&t.id_token);
                            if let Some(n) = t.refresh_token.filter(|n| *n != refresh_token) {
                                let _ = ctx.store.secrets.set(crate::store::SECRET_REFRESH, n.as_bytes());
                                refresh_token = n;
                            }
                            let m = ToRelay::Auth { token: t.id_token };
                            let _ = tx.send(Message::text(serde_json::to_string(&m).unwrap_or_default())).await;
                        }
                        Ok(Err(RefreshError::Expired | RefreshError::NoIdToken)) => break End::Changed,
                        _ => {}
                    }
                }
            }
        }
    };
    sess.close_all();
    for (_, r) in pending.drain() {
        let _ = r.send(Err("중개 서버 연결이 끊겼습니다".into()));
    }
    let _ = tx.close().await;
    end
}

/// 나가는 통로의 이 PC 쪽 문. 127.0.0.1 에서만 받는다
async fn listen(ctx: Arc<Ctx>, peer: String, service: String, port: u16) {
    let l = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            ctx.store.log(&format!("포트 {port} 를 열지 못했습니다({service}): {e}"));
            return;
        }
    };
    loop {
        let Ok((tcp, _)) = l.accept().await else { break };
        let (ctx, peer, service) = (ctx.clone(), peer.clone(), service.clone());
        tokio::spawn(async move {
            if let Err(e) = outgoing(&ctx, tcp, &peer, &service).await {
                ctx.store.log(&format!("나가는 통로 실패 {} {service}: {e}", util::fingerprint(&peer)));
            }
        });
    }
}

async fn open_data(ctx: &Ctx, ch: &ChanInfo) -> Result<noise::Ws, String> {
    let url = format!("{}/v1/chan", ctx.relay);
    let mut ws = util::open_ws(&url, &ch.id).await?;
    let join = Join { id: ch.id.clone(), token: ch.token.clone() };
    ws.send(Message::text(serde_json::to_string(&join).unwrap_or_default())).await.map_err(|e| e.to_string())?;
    Ok(ws)
}

async fn outgoing(ctx: &Arc<Ctx>, mut tcp: TcpStream, peer: &str, service: &str) -> Result<(), String> {
    let _ = tcp.set_nodelay(true);
    if (service == phone::SERVICE || service == SHELL) && !phone::check_key(&mut tcp, &ctx.phone_key).await {
        return Err("열쇠 없이 통로에 붙으려 함".into());
    }
    let mut q = serde_json::json!({ "open": service });
    if service == SHELL {
        q["via"] = read_line(&mut tcp).await?.into();
    }
    // 승인하지 않은 상대는 답 없이 넘어가므로 때를 정해 둔다
    let opened = tokio::time::timeout(Duration::from_secs(18), reach(ctx, peer, &q, true))
        .await
        .unwrap_or_else(|_| Err("상대가 답하지 않습니다. 상대 기기의 Claudy 「계정」에서 이 PC 를 끊지 않았는지 확인하세요".into()));
    if service == SHELL {
        // dial 이 까닭을 화면에 보일 수 있게 결과를 한 줄로 먼저 알린다
        let l = opened.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.replace('\n', " "));
        tcp.write_all(format!("{l}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    }
    opened?.0.pump(tcp).await;
    Ok(())
}

async fn read_line<S: AsyncRead + Unpin>(s: &mut S) -> Result<String, String> {
    let mut l = Vec::new();
    loop {
        match s.read_u8().await.map_err(|_| "연결이 끝났습니다".to_string())? {
            b'\n' => return String::from_utf8(l).map_err(|_| "글자가 깨졌습니다".into()),
            _ if l.len() > 2000 => return Err("한 줄이 너무 깁니다".into()),
            b => l.push(b),
        }
    }
}

/// 승인한 기기의 터미널·파일 통로를 표준 입출력에 잇는다. ssh 가 ProxyCommand 로 부른다
pub async fn dial(store: &Store, public: &str, via: &str) -> Result<(), String> {
    let peers = store.peers();
    let peer = peers.get(public).ok_or("연결되지 않은 기기입니다. Claudy 의 「계정」에서 「다시 연결」을 누르세요")?;
    let port = *peer.ports.get(SHELL).ok_or("이 기기로 가는 통로가 없습니다. Claudy 를 다시 켜세요")?;
    if via.contains(['\n', '\t']) {
        return Err("PC 이름이 올바르지 않습니다".into());
    }
    let key = std::fs::read_to_string(phone::key_path(&store.dir)).map_err(|_| "Claudy 가 켜져 있지 않습니다")?;
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| "기기 연결이 꺼져 있습니다. Claudy 가 켜져 있고 로그인되어 있는지 확인하세요")?;
    let _ = tcp.set_nodelay(true);
    tcp.write_all(format!("{key}\n{via}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let a = read_line(&mut tcp).await?;
    if a != "ok" {
        return Err(format!("{}: {a}", peer.name));
    }
    let (mut r, mut w) = tcp.into_split();
    let up = async {
        let _ = tokio::io::copy(&mut tokio::io::stdin(), &mut w).await;
        let _ = w.shutdown().await;
        std::future::pending::<()>().await
    };
    let mut out = tokio::io::stdout();
    tokio::select! {
        _ = tokio::io::copy(&mut r, &mut out) => {}
        _ = up => {}
    }
    let _ = out.flush().await;
    // 표준 입력을 읽던 스레드를 기다리지 않는다
    std::process::exit(0)
}

/// 직접 연결을 하나 마련한다. 이미 있으면 그것을 준다. now 면 조금 전에 실패했어도 다시 해 본다
async fn connect(ctx: &Arc<Ctx>, peer: &str, now: bool, back: bool) -> Result<quinn::Connection, String> {
    let asked = Instant::now();
    let turn = ctx.direct.turn(peer);
    let _one = turn.lock().await;
    if let Some(c) = ctx.direct.live(peer) {
        return Ok(c);
    }
    // 함께 기다리던 요청이 방금 실패했으면 그 까닭을 쓴다
    if ctx.direct.resting(peer) && !(now && ctx.direct.before(peer, asked)) {
        return Err(ctx.direct.why(peer).unwrap_or_else(|| "상대 기기가 답하지 않습니다".into()));
    }
    let dial = async {
        match channel(ctx, peer).await {
            Ok(ch) => ctx.direct.dial(peer, ch, back).await,
            Err(e) => {
                ctx.direct.pause(peer);
                Err(e)
            }
        }
    };
    // 거는 동안 상대가 걸어온 연결이 먼저 붙으면 그것을 쓴다
    let r = tokio::select! {
        r = dial => r,
        c = ctx.direct.arrived(peer) => return Ok(c),
    };
    ctx.direct.news.notify_one();
    match r {
        Ok(c) => {
            ctx.store.log(&format!("직접 연결됨 {} {} {}", util::fingerprint(peer), c.remote_address(), if ctx.direct.is_strong(&c) { "ML-KEM" } else { "X25519(이전 판)" }));
            tokio::spawn(serve(ctx.clone(), peer.to_string(), c.clone()));
            Ok(c)
        }
        // 그 사이 상대가 걸어온 연결이 있으면 그것을 쓴다
        Err(e) => ctx.direct.live(peer).ok_or_else(|| {
            ctx.store.log(&format!("직접 연결 안 됨 {}: {e}", util::fingerprint(peer)));
            e
        }),
    }
}

/// 직접 연결 안에서 상대가 여는 통로를 받는다
fn serve(ctx: Arc<Ctx>, peer: String, c: quinn::Connection) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        while let Some(ch) = direct::next(&c, &peer).await {
            let ctx = ctx.clone();
            tokio::spawn(async move {
                if let Err(e) = request(&ctx, ch).await {
                    ctx.store.log(&format!("들어오는 통로 거절 또는 실패: {e}"));
                }
            });
        }
    })
}

/// 직접 잇지 못하는 기기에, 둘 다와 이어진 내 다른 기기를 거쳐 간다. 길이 없으면 None
async fn hopped(ctx: &Arc<Ctx>, peer: &str, q: &serde_json::Value) -> Option<Result<(noise::Channel, serde_json::Value), String>> {
    for h in ctx.direct.all_live().into_iter().filter(|h| h != peer) {
        let Some(c) = ctx.direct.live(&h) else { continue };
        if let Ok(ch) = direct::through(&c, &h, peer, &ctx.private).await {
            return Some(ask(ch, q).await.map_err(|e| e.1));
        }
    }
    None
}

/// 요청 하나를 직접 연결로 보낸다. 직접 잇지 못하면 내 다른 기기를 거치고, 중개 서버는 거치지 않는다
async fn reach(ctx: &Arc<Ctx>, peer: &str, q: &serde_json::Value, now: bool) -> Result<(noise::Channel, serde_json::Value), String> {
    // 이어 둔 연결이 죽어 있으면 한 번 새로 잇는다
    for _ in 0..2 {
        let c = match ctx.direct.live(peer) {
            Some(c) => c,
            None => {
                // 기다리다 그만두어도 잇는 일은 끝까지 한다
                let (c2, p2) = (ctx.clone(), peer.to_string());
                let mut dial = tokio::spawn(async move { connect(&c2, &p2, now, false).await });
                let wait = if ctx.direct.resting(peer) { Duration::ZERO } else { direct::SLOW };
                let around = async {
                    tokio::time::sleep(wait).await;
                    hopped(ctx, peer, q).await
                };
                let r = tokio::select! {
                    r = &mut dial => match r.map_err(|e| e.to_string())? {
                        Ok(c) => Ok(c),
                        Err(e) => match hopped(ctx, peer, q).await {
                            Some(r) => return r,
                            None => Err(e),
                        },
                    },
                    Some(r) = around => return r,
                    else => Err("상대 기기가 답하지 않습니다".into()),
                };
                r.map_err(|e| format!("기기끼리 직접 연결하지 못해 접속하지 않았습니다. {e}"))?
            }
        };
        if let Ok(ch) = direct::open(&c, peer).await {
            // 망이 바뀌었으면 답이 오지 않는다
            match tokio::time::timeout(Duration::from_secs(6), ask(ch, q)).await {
                Err(_) | Ok(Err((true, _))) => {}
                Ok(r) => return r.map_err(|e| e.1),
            }
        }
        // 상대가 꺼졌다 켜졌으면 이 연결은 죽은 것이다
        c.close(0u32.into(), b"");
    }
    Err("직접 연결이 끊겼습니다. 잠시 뒤 다시 접속하세요".into())
}

/// 통로에서 묻고 답을 받는다. 오류의 앞 값은 통로가 끊긴 것인지(거절이 아니라)
async fn ask(mut chan: noise::Channel, q: &serde_json::Value) -> Result<(noise::Channel, serde_json::Value), (bool, String)> {
    chan.send_ctrl(q).await.map_err(|e| (true, e))?;
    let reply = chan.recv_ctrl().await.map_err(|e| (true, e))?;
    if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let why = reply.get("err").and_then(|v| v.as_str()).unwrap_or("받는 쪽이 거절했습니다").to_string();
        chan.close().await;
        return Err((false, why));
    }
    Ok((chan, reply))
}

/// 중개 서버를 거쳐 상대 기기에 종단간 암호화 통로를 연다
async fn channel(ctx: &Ctx, peer: &str) -> Result<noise::Channel, String> {
    if apart(&ctx.public, peer) {
        return Err("두 기기 사이가 막혀 있습니다".into());
    }
    let (rtx, rrx) = oneshot::channel();
    ctx.conn_tx.send((peer.to_string(), rtx)).map_err(|_| "실행기가 중개 서버에 붙어 있지 않습니다".to_string())?;
    let ch = tokio::time::timeout(Duration::from_secs(15), rrx)
        .await
        .map_err(|_| "중개 서버가 응답하지 않습니다".to_string())?
        .map_err(|_| "중개 서버 연결이 끊겼습니다".to_string())??;
    let ws = open_data(ctx, &ch).await?;
    let chan = noise::handshake(ws, true, &ctx.private).await?;
    // 중개 서버가 다른 기기를 이어 주었으면 여기서 걸린다
    if chan.remote != peer {
        chan.close().await;
        return Err("상대 기기 키가 승인한 키와 다릅니다. 연결하지 않았습니다".into());
    }
    Ok(chan)
}

async fn incoming(ctx: Arc<Ctx>, ch: ChanInfo, claimed: String) {
    let r = async {
        // 승인하지 않은 기기의 요청은 통로를 열지도 않는다
        if !ctx.store.peers().trusted(&claimed) {
            return Err("승인하지 않은 기기".to_string());
        }
        let ws = open_data(&ctx, &ch).await?;
        request(&ctx, noise::handshake(ws, false, &ctx.private).await?).await
    }
    .await;
    if let Err(e) = r {
        ctx.store.log(&format!("들어오는 통로 거절 또는 실패: {e}"));
    }
}

/// 상대가 연 통로 하나를 처리한다. 상대의 키는 통로가 이미 확인했다
async fn request(ctx: &Arc<Ctx>, mut chan: noise::Channel) -> Result<(), String> {
    let peers = ctx.store.peers();
    let Some(peer) = peers.get(&chan.remote).cloned() else {
        chan.close().await;
        return Err("핸드셰이크로 확인한 키가 승인 목록에 없음".to_string());
    };
    let s = ctx.store.settings();
    let req = chan.recv_ctrl().await?;
    let service = req.get("open").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let refuse = |why: &str| serde_json::json!({ "ok": false, "err": why });
    // 길만 마련한다. 그 길로 들어오는 요청은 아래에서 하나씩 다시 가린다
    if service == direct::SERVICE && !chan.is_direct() && !chan.hop && !s.refused.contains(&peer.public) {
        let (c2, p2, q2) = (ctx.clone(), peer.public.clone(), req.clone());
        tokio::spawn(async move {
            if c2.direct.unanswered(&p2, &q2).await {
                let _ = connect(&c2, &p2, true, true).await;
            }
        });
        let (c2, p2) = (ctx.clone(), peer.public.clone());
        return ctx.direct.answer(&peer.public, chan, &req, |c| drop(tokio::spawn(serve(c2.clone(), p2.clone(), c)))).await;
    }
    // 내용은 중개 서버를 거쳐 받지 않는다
    if !chan.is_direct() && !chan.hop {
        let _ = chan.send_ctrl(&refuse("서버를 거치는 접속은 받지 않습니다. 접속하는 기기의 Claudy 를 새 판으로 바꾸세요")).await;
        chan.close().await;
        return Err(format!("{} 의 요청을 거절(서버 경유)", peer.name));
    }
    if !s.accept_incoming {
        let _ = chan.send_ctrl(&refuse("받는 PC 가 원격 접속 받기를 꺼 두었습니다")).await;
        chan.close().await;
        return Err(format!("{} 의 요청을 거절(받기 꺼짐)", peer.name));
    }
    if s.refused.contains(&peer.public) {
        let _ = chan.send_ctrl(&refuse("받는 PC 가 이 장치의 접속을 허락하지 않았습니다")).await;
        chan.close().await;
        return Err(format!("{} 의 요청을 거절(접속 허락 꺼짐)", peer.name));
    }
    // 이 기기의 터미널까지 허락한 기기에는 여기와 이어진 내 다른 기기로 가는 길도 내준다. 암호문만 나르고, 들어가도 되는지는 끝의 기기가 가린다
    if service == direct::HOP {
        let to = req["to"].as_str().unwrap_or("").to_string();
        let may = |n: &crate::store::Settings| n.accept_incoming && n.services.contains_key(SHELL) && !n.refused.contains(&peer.public) && !n.files_only.contains(&peer.public);
        let far = if chan.is_direct() && may(&s) && to != peer.public && peers.trusted(&to) {
            // 휴대폰처럼 쓸 때만 이어 두는 기기는 여기서 새로 잇는다
            let (c2, t2) = (ctx.clone(), to.clone());
            match ctx.direct.live(&to) {
                Some(c) => Some(c),
                None => tokio::time::timeout(Duration::from_secs(9), tokio::spawn(async move { connect(&c2, &t2, false, false).await })).await.ok().and_then(|r| r.ok()).and_then(|r| r.ok()),
            }
        } else {
            None
        };
        let far = match far {
            Some(c) => {
                let go = async { ask(direct::open(&c, &to).await.map_err(|e| (true, e))?, &serde_json::json!({ "open": direct::HOPPED })).await };
                tokio::time::timeout(Duration::from_secs(6), go).await.ok().and_then(|r| r.ok())
            }
            None => None,
        };
        let Some((far, _)) = far else {
            let _ = chan.send_ctrl(&refuse("이 기기를 거쳐 갈 수 없습니다")).await;
            chan.close().await;
            return Err(format!("{} 의 요청을 거절(거쳐 갈 길 없음)", peer.name));
        };
        chan.send_ctrl(&serde_json::json!({ "ok": true })).await?;
        let name = peers.get(&to).map(|p| p.name.clone()).unwrap_or_default();
        ctx.store.log(&format!("거쳐 감 시작 {} ({}) → {name}", peer.name, util::fingerprint(&peer.public)));
        let over = async {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let p = ctx.store.peers();
                if !may(&ctx.store.settings()) || !p.trusted(&peer.public) || !p.trusted(&to) {
                    return;
                }
            }
        };
        let n = tokio::select! {
            r = chan.splice(far) => r,
            _ = over => (0, 0),
        };
        ctx.store.log(&format!("거쳐 감 끝 {} → {name} 보냄 {} 받음 {}", peer.name, n.0, n.1));
        return Ok(());
    }
    // 내 다른 기기가 이어 준 통로다. 처음 건 기기와 여기서 직접 확인하고 암호를 정한 뒤, 그 기기의 요청으로 다시 가린다
    if service == direct::HOPPED && chan.is_direct() {
        chan.send_ctrl(&serde_json::json!({ "ok": true })).await?;
        let chan = chan.over(false, &ctx.private).await?;
        return Box::pin(request(ctx, chan)).await;
    }
    let port = s.services.get(&service).copied().filter(|_| SERVICES.contains(&service.as_str()));
    #[cfg(feature = "shell")]
    if service == crate::store::SHELL && port.is_some() {
        let only = s.files_only.contains(&peer.public);
        // 파일만 주고받는 기기에는 이 PC 를 거쳐 가는 길도 알리지 않는다
        let mut routes = crate::shell::routes(&ctx.store.dir);
        routes.retain(|r| r.local || !only);
        // 이 PC 를 거쳐 갈 수 있는 PC 의 이름만 알려 준다
        if req["list"] == true {
            let l: Vec<&str> = routes.iter().filter(|r| !r.local).map(|r| r.name.as_str()).collect();
            let pc = Pc {
                windows: cfg!(windows),
                claude: routes.iter().find(|r| r.local && !only).map(|r| r.bin.clone()).unwrap_or_default(),
                pcs: routes.iter().filter(|r| !r.local).map(|r| PcVia { name: r.name.clone(), machine: r.machine.clone(), windows: r.windows, claude: r.bin.clone() }).collect(),
            };
            chan.send_ctrl(&serde_json::json!({ "ok": true, "pcs": l, "pc": pc })).await?;
            chan.close().await;
            return Ok(());
        }
        let via = req["via"].as_str().unwrap_or("");
        let route = routes.into_iter().find(|r| if via.is_empty() { r.local } else { !r.local && r.name == via });
        if route.is_none() && !via.is_empty() {
            let _ = chan.send_ctrl(&refuse("그 PC 가 목록에 없습니다")).await;
            chan.close().await;
            return Err(format!("{} 의 요청을 거절(목록에 없는 PC)", peer.name));
        }
        chan.send_ctrl(&serde_json::json!({ "ok": true })).await?;
        let service = if via.is_empty() { service } else { format!("{service} {via}") };
        ctx.store.log(&format!("들어옴 시작 {} ({}) {service}", peer.name, util::fingerprint(&peer.public)));
        let allowed = || {
            // 여는 범위를 바꾸면 끊고 새 범위로 다시 붙게 한다
            let n = ctx.store.settings();
            n.accept_incoming && n.shares == s.shares && n.files_only.contains(&peer.public) == only && !n.refused.contains(&peer.public) && n.services.contains_key(crate::store::SHELL) && ctx.store.peers().trusted(&peer.public)
        };
        let give = crate::shell::Give { only_files: only, shares: s.shares.clone() };
        let (near, far) = tokio::io::duplex(1024 * 1024);
        // 어느 쪽이 먼저 끝나도 통로를 닫는다
        let end = tokio::select! {
            (up, down) = chan.pump(far) => format!("보냄 {up} 받음 {down}"),
            r = crate::shell::serve(near, route, give, allowed) => r.err().unwrap_or_default(),
        };
        ctx.store.log(&format!("들어옴 끝 {} {service} {end}", peer.name));
        return Ok(());
    }
    let Some(port) = port.filter(|_| service != crate::store::SHELL && !s.files_only.contains(&peer.public)) else {
        let _ = chan.send_ctrl(&refuse("받는 PC 가 이 서비스를 허용하지 않습니다")).await;
        chan.close().await;
        return Err(format!("{} 의 요청을 거절(서비스 {service} 불허)", peer.name));
    };
    let tcp = match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(("127.0.0.1", port))).await {
        Ok(Ok(t)) => t,
        _ => {
            let _ = chan.send_ctrl(&refuse("받는 PC 에서 그 서비스가 켜져 있지 않습니다")).await;
            chan.close().await;
            return Err(format!("{service} 포트 {port} 에 붙지 못함"));
        }
    };
    let _ = tcp.set_nodelay(true);
    chan.send_ctrl(&serde_json::json!({ "ok": true })).await?;
    ctx.store.log(&format!("들어옴 시작 {} ({}) {service}", peer.name, util::fingerprint(&peer.public)));
    // 쓰는 도중에 기기를 끊거나 이 서비스를 끄면 곧 닫는다
    let over = async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let n = ctx.store.settings();
            if !n.accept_incoming || n.refused.contains(&peer.public) || n.files_only.contains(&peer.public) || n.services.get(&service) != Some(&port) || !ctx.store.peers().trusted(&peer.public) {
                return;
            }
        }
    };
    let (up, down) = tokio::select! {
        r = chan.pump(tcp) => r,
        _ = over => {
            ctx.store.log(&format!("들어옴 끊음 {} {service} 허용이 꺼짐", peer.name));
            return Ok(());
        }
    };
    ctx.store.log(&format!("들어옴 끝 {} {service} 보냄 {up} 받음 {down}", peer.name));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_merge_relay_list_and_trusted_peers() {
        let mut peers = Peers::default();
        peers.approve("B", "pc-b");
        peers.approve("GONE", "old");
        let relay = vec![
            DeviceInfo { public: "ME".into(), name: "me".into(), online: true, last_seen: 0, own: String::new(), offers: vec![] },
            DeviceInfo { public: "B".into(), name: "pc-b".into(), online: true, last_seen: 0, own: String::new(), offers: vec!["ssh".into()] },
            DeviceInfo { public: "C".into(), name: "new".into(), online: true, last_seen: 0, own: String::new(), offers: vec![] },
        ];
        let rows = device_rows("ME", &relay, &peers);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().find(|r| r.public == "B").unwrap().trusted);
        assert!(!rows.iter().find(|r| r.public == "C").unwrap().trusted);
        let gone = rows.iter().find(|r| r.public == "GONE").unwrap();
        assert!(gone.trusted && !gone.online);
        assert_eq!(rows[0].code.len(), 6);
    }

    #[test]
    fn exp_is_read_from_token_payload() {
        let payload = util::b64(br#"{"exp":1234}"#);
        assert_eq!(jwt_exp(&format!("h.{payload}.s")), 1234);
        assert_eq!(jwt_exp("garbage"), 0);
    }
}
