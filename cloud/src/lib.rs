//! Claudy 연결 서비스. 같은 계정의 기기 목록을 알려 주고, 두 기기가 서로의 주소를 주고받게 한다.
//!
//! - 계정마다 방(Durable Object)이 하나다. 방에 들어오려면 그 계정의 로그인 토큰이 있어야 한다
//! - 주소 교환은 기기끼리 종단간 암호화하므로 여기서는 읽을 수 없다. 화면, 파일, 터미널은 지나가지 않는다
//! - 계정 번호는 해시로만 쓰고, 전자우편과 로그인 토큰은 보관하지 않는다
//! - 할 일이 없으면 방은 잠든다. 그래서 상태는 모두 저장소와 웹소켓의 꼬리표(Att)에 둔다

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use worker::*;

#[path = "../../link/src/proto.rs"]
#[allow(dead_code)]
mod proto;
#[path = "../../link/src/route.rs"]
#[allow(dead_code)]
mod route;

use proto::{Aliases, DeviceInfo, FromRelay, Join, KEEP, ToRelay, clean_alias};

const PROTOCOL: u32 = 1;
const KEEP_SECS: u64 = 90 * 24 * 3600;
const MAX_DEVICES: usize = 16;
const MAX_ALIASES: usize = 128;
const MAX_REVOKED: usize = 256;
/// 한 계정이 함께 여는 연결의 수. 기기마다 하나와 잠깐 쓰는 통로
const MAX_SOCKETS: usize = 96;
/// 들어온 뒤 첫 메시지까지, 그리고 통로의 상대가 올 때까지 기다리는 때
const WAIT_SECS: u64 = 30;
/// 기기는 20여 초마다 신호를 보낸다. 이만큼 없으면 꺼진 것으로 본다
const SILENT_SECS: u64 = 90;
const MAX_TEXT: usize = 16 * 1024;
/// 통로로 흘리는 양의 끝. 주소 교환에는 몇 KB 면 된다
const MAX_CHAN: usize = 256 * 1024;
/// 상대가 오기 전에 맡아 두는 양. 꼬리표에 들어가야 한다
const MAX_HOLD: usize = 4 * 1024;

fn now() -> u64 {
    Date::now().as_millis() / 1000
}

fn rand_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("무작위 값");
    URL_SAFE_NO_PAD.encode(b)
}

// ───────────── 로그인 확인 ─────────────

/// 받아 줄 로그인 서비스. 환경 변수 LOGINS 에 JSON 목록으로 둔다
#[derive(Deserialize)]
struct Login {
    issuers: Vec<String>,
    jwks: String,
    /// 받아 줄 클라이언트 ID
    audience: Vec<String>,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    exp: u64,
    #[serde(default)]
    email: String,
    #[serde(default)]
    email_verified: Option<serde_json::Value>,
}

thread_local! {
    static KEYS: RefCell<HashMap<String, (u64, JwkSet)>> = RefCell::default();
}

/// kid 에 맞는 공개 키. 모르는 kid 면 목록을 다시 받되 30초에 한 번만
async fn key_for(url: &str, kid: &str) -> std::result::Result<DecodingKey, String> {
    let find = |fresh: u64| {
        KEYS.with_borrow(|k| k.get(url).filter(|(t, _)| now() < t + fresh).and_then(|(_, s)| s.find(kid)).map(DecodingKey::from_jwk))
    };
    let recent = KEYS.with_borrow(|k| k.get(url).is_some_and(|(t, _)| now() < t + 30));
    if find(3600).is_none() && !recent {
        let mut r = Fetch::Url(url.parse().map_err(|_| "공개 키 주소가 올바르지 않습니다")?).send().await.map_err(|e| format!("공개 키 목록을 받지 못했습니다: {e}"))?;
        let set: JwkSet = r.json().await.map_err(|e| format!("공개 키 목록을 읽지 못했습니다: {e}"))?;
        KEYS.with_borrow_mut(|k| k.insert(url.into(), (now(), set)));
    }
    find(3600).ok_or("토큰의 서명 키를 찾지 못했습니다")?.map_err(|e| format!("서명 키 해석 실패: {e}"))
}

async fn verify(env: &Env, token: &str) -> std::result::Result<Claims, String> {
    let logins: Vec<Login> = env.var("LOGINS").ok().and_then(|v| serde_json::from_str(&v.to_string()).ok()).ok_or("로그인 서비스가 설정되지 않았습니다")?;
    let iss = route::peek(token).and_then(|v| v["iss"].as_str().map(str::to_string)).ok_or("로그인 토큰 형식이 올바르지 않습니다")?;
    let l = logins.iter().find(|l| !l.audience.is_empty() && l.issuers.contains(&iss)).ok_or("받지 않는 로그인 서비스입니다")?;
    let h = jsonwebtoken::decode_header(token).map_err(|_| "로그인 토큰 형식이 올바르지 않습니다")?;
    if !matches!(h.alg, Algorithm::RS256 | Algorithm::ES256 | Algorithm::EdDSA) {
        return Err("허용하지 않는 서명 방식입니다".into());
    }
    let key = key_for(&l.jwks, &h.kid.ok_or("토큰에 키 번호가 없습니다")?).await?;
    let mut v = Validation::new(h.alg);
    v.set_audience(&l.audience);
    v.set_issuer(&l.issuers);
    v.set_required_spec_claims(&["exp", "aud", "iss", "sub"]);
    // 만료는 이 서비스의 시계로 아래에서 본다
    v.validate_exp = false;
    let c = jsonwebtoken::decode::<Claims>(token, &key, &v).map_err(|e| format!("로그인 토큰을 확인하지 못했습니다: {e}"))?.claims;
    if c.exp + 60 <= now() {
        return Err("로그인 토큰을 확인하지 못했습니다: 만료됨".into());
    }
    if c.email_verified.as_ref().is_some_and(|e| *e == false || *e == "false") {
        return Err("확인되지 않은 전자우편 계정입니다".into());
    }
    if c.sub.is_empty() {
        return Err("토큰에 계정 번호가 없습니다".into());
    }
    Ok(c)
}

// ───────────── 방 ─────────────

#[wasm_bindgen]
extern "C" {
    /// worker 크레이트에 아직 없는 기능 하나. 자동 응답이 마지막으로 나간 때를 묻는다
    type Raw;
    #[wasm_bindgen(method, js_name = getWebSocketAutoResponseTimestamp)]
    fn last_ping(this: &Raw, ws: &web_sys::WebSocket) -> Option<js_sys::Date>;
}

#[derive(Serialize, Deserialize, Default)]
struct Dev {
    name: String,
    last_seen: u64,
    offers: Vec<String>,
    /// 이어 붙기 표의 (해시, 끝나는 때). 표 자체는 두지 않는다
    keep: Option<(String, u64)>,
}

#[derive(Serialize, Deserialize, Default)]
struct Account {
    devices: BTreeMap<String, Dev>,
    revoked: BTreeSet<String>,
    aliases: Aliases,
}

/// 웹소켓의 꼬리표. 방이 잠들었다 깨도 남는다
#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "k")]
enum Att {
    /// 첫 메시지를 기다린다
    New { chan: bool, since: u64 },
    /// 접속한 기기. exp 는 로그인이 끝나는 때
    Device { public: String, since: u64, exp: u64 },
    /// 통로의 한쪽. hold 는 상대가 오기 전에 받은 것
    Chan { id: String, first: bool, since: u64, met: bool, hold: Vec<String> },
    Done,
}

/// 아직 아무도 들어오지 않았거나 한쪽만 들어온 통로
#[derive(Serialize, Deserialize)]
struct Pending {
    tok_a: String,
    tok_b: String,
    since: u64,
}

#[durable_object]
pub struct Room {
    state: State,
    raw: Raw,
    env: Env,
    /// 통로마다 지나간 양. 잠들면 잊지만, 잠들 만큼 조용한 통로는 문제가 되지 않는다
    passed: RefCell<HashMap<String, usize>>,
}

fn att(ws: &WebSocket) -> Att {
    ws.deserialize_attachment().ok().flatten().unwrap_or(Att::Done)
}

fn say(ws: &WebSocket, m: &FromRelay) {
    let _ = ws.send_with_str(serde_json::to_string(m).unwrap_or_default());
}

fn end(ws: &WebSocket) {
    let _ = ws.serialize_attachment(Att::Done);
    let _ = ws.close(Some(1000), Some(""));
}

fn refuse(ws: &WebSocket, m: FromRelay) {
    say(ws, &m);
    end(ws);
}

fn error(msg: impl Into<String>) -> FromRelay {
    FromRelay::Error { msg: msg.into() }
}

fn clean_name(s: &str) -> String {
    let n = clean_alias(s);
    if n.is_empty() { "PC".into() } else { n }
}

/// 받는 서비스의 이름. 뜻은 받는 기기가 판단하므로 여기서는 꼴만 본다
fn clean_offers(v: Vec<String>) -> Vec<String> {
    v.into_iter().filter(|s| (1..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).take(16).collect()
}

fn valid_public(p: &str) -> bool {
    URL_SAFE_NO_PAD.decode(p).is_ok_and(|b| b.len() == 32)
}

fn valid_alias_key(k: &str) -> bool {
    valid_public(k) || k.strip_prefix("pc:").is_some_and(|n| !n.is_empty() && n.len() <= 80 && !n.chars().any(char::is_control))
}

impl Room {
    async fn load(&self) -> Result<Account> {
        Ok(self.state.storage().get("account").await?.unwrap_or_default())
    }

    async fn save(&self, a: &Account) -> Result<()> {
        self.state.storage().put("account", a).await
    }

    /// 접속 중인 기기들. 신호가 오래 없는 것은 뺀다
    fn live(&self) -> Vec<(String, WebSocket)> {
        let t = now();
        self.state
            .get_websockets()
            .into_iter()
            .filter_map(|ws| match att(&ws) {
                Att::Device { public, since, .. } => {
                    let heard = self.raw.last_ping(ws.as_ref()).map_or(since, |d| (d.get_time() as u64 / 1000).max(since));
                    (t < heard + SILENT_SECS).then_some((public, ws))
                }
                _ => None,
            })
            .collect()
    }

    fn list(a: &Account, live: &[(String, WebSocket)]) -> Vec<DeviceInfo> {
        a.devices
            .iter()
            .map(|(p, d)| {
                let (name, own) = match a.aliases.get(p) {
                    Some(n) => (n.clone(), d.name.clone()),
                    None => (d.name.clone(), String::new()),
                };
                DeviceInfo { public: p.clone(), name, own, online: live.iter().any(|(q, _)| q == p), last_seen: d.last_seen, offers: d.offers.clone() }
            })
            .collect()
    }

    fn broadcast(&self, a: &Account, except: &str) {
        let live = self.live();
        let m = FromRelay::Devices { devices: Self::list(a, &live), aliases: Some(a.aliases.clone()) };
        live.iter().filter(|(p, _)| p != except).for_each(|(_, ws)| say(ws, &m));
    }

    /// 다음에 치울 것이 있는 때에 스스로 깨어난다
    async fn plan(&self) -> Result<()> {
        let next = self.state.get_websockets().into_iter().filter_map(|ws| match att(&ws) {
            Att::New { since, .. } | Att::Chan { since, met: false, .. } => Some(since + WAIT_SECS),
            Att::Device { exp, .. } => Some(exp + 120),
            _ => None,
        });
        let mut next = next.min();
        if !self.live().is_empty() {
            // 말없이 끊긴 기기를 목록에 반영한다
            next = Some(next.unwrap_or(u64::MAX).min(now() + 600));
        }
        match next {
            Some(t) => self.state.storage().set_alarm((t.max(now() + 1) * 1000) as i64 - Date::now().as_millis() as i64).await,
            None => Ok(()),
        }
    }

    /// 로그인 토큰이나 이어 붙기 표를 확인해 (전자우편, 끝나는 때)를 준다
    async fn enter(&self, token: &str, public: &str) -> std::result::Result<(String, u64), FromRelay> {
        let room = self.state.id().name().unwrap_or_default();
        if token.starts_with(KEEP) {
            let a = self.load().await.map_err(|e| error(e.to_string()))?;
            let (want, until) = a.devices.get(public).and_then(|d| d.keep.clone()).ok_or(FromRelay::KeepBad)?;
            let same = want == route::hex(&[b"claudy keep\n", token.as_bytes()]);
            return if same && until > now() { Ok((String::new(), until)) } else { Err(FromRelay::KeepBad) };
        }
        let c = verify(&self.env, token).await.map_err(error)?;
        if route::account(&c.iss, &c.sub) != room {
            return Err(error("다른 계정의 로그인 토큰입니다"));
        }
        Ok((c.email, c.exp))
    }

    async fn hello(&self, ws: &WebSocket, m: ToRelay) -> Result<()> {
        let ToRelay::Hello { v, token, public, name, offers, keep } = m else {
            refuse(ws, error("첫 메시지가 올바르지 않습니다"));
            return Ok(());
        };
        if v != PROTOCOL || !valid_public(&public) {
            refuse(ws, error("판이 맞지 않거나 기기 키가 올바르지 않습니다"));
            return Ok(());
        }
        let (email, exp) = match self.enter(&token, &public).await {
            Ok(v) => v,
            Err(m) => {
                refuse(ws, m);
                return Ok(());
            }
        };
        let mut a = self.load().await?;
        if a.revoked.contains(&public) {
            refuse(ws, FromRelay::Revoked);
            return Ok(());
        }
        if !a.devices.contains_key(&public) && a.devices.len() >= MAX_DEVICES {
            refuse(ws, error(format!("한 계정에 기기는 {MAX_DEVICES}대까지입니다. 쓰지 않는 기기를 등록 해제하세요")));
            return Ok(());
        }
        let room = self.state.id().name().unwrap_or_default();
        let keep = if keep && !token.starts_with(KEEP) { format!("{KEEP}{room}.{}", rand_token()) } else { String::new() };
        let d = a.devices.entry(public.clone()).or_default();
        (d.name, d.offers, d.last_seen) = (clean_name(&name), clean_offers(offers), now());
        if !keep.is_empty() {
            d.keep = Some((route::hex(&[b"claudy keep\n", keep.as_bytes()]), now() + KEEP_SECS));
        }
        // 같은 기기가 다시 붙었으면 이전 연결을 거둔다
        self.live().iter().filter(|(p, _)| *p == public).for_each(|(_, old)| end(old));
        ws.serialize_attachment(Att::Device { public: public.clone(), since: now(), exp })?;
        self.save(&a).await?;
        say(ws, &FromRelay::Welcome { email, exp, devices: Self::list(&a, &self.live()), keep, aliases: Some(a.aliases.clone()) });
        self.broadcast(&a, &public);
        self.plan().await
    }

    async fn join(&self, ws: &WebSocket, text: &str) -> Result<()> {
        let Ok(j) = serde_json::from_str::<Join>(text) else {
            end(ws);
            return Ok(());
        };
        let key = format!("chan:{}", j.id);
        let store = self.state.storage();
        let p = store.get::<Pending>(&key).await?.filter(|p| now() <= p.since + WAIT_SECS);
        let first = match &p {
            Some(p) if p.tok_a == j.token => true,
            Some(p) if p.tok_b == j.token => false,
            _ => {
                end(ws);
                return Ok(());
            }
        };
        let others: Vec<_> = self.chan(&j.id);
        if others.iter().any(|(f, _)| *f == first) {
            end(ws);
            return Ok(());
        }
        let me = |met| Att::Chan { id: j.id.clone(), first, since: now(), met, hold: Vec::new() };
        let Some((_, peer)) = others.into_iter().next() else {
            ws.serialize_attachment(me(false))?;
            return self.plan().await;
        };
        ws.serialize_attachment(me(true))?;
        if let Att::Chan { id, first, since, hold, .. } = att(&peer) {
            peer.serialize_attachment(Att::Chan { id, first, since, met: true, hold: Vec::new() })?;
            hold.iter().filter_map(|h| URL_SAFE_NO_PAD.decode(h).ok()).for_each(|b| {
                let _ = ws.send_with_bytes(b);
            });
        }
        store.delete(&key).await?;
        Ok(())
    }

    /// 통로에 들어온 연결들
    fn chan(&self, want: &str) -> Vec<(bool, WebSocket)> {
        let f = |ws: WebSocket| match att(&ws) {
            Att::Chan { id, first, .. } if id == want => Some((first, ws)),
            _ => None,
        };
        self.state.get_websockets().into_iter().filter_map(f).collect()
    }

    fn pass(&self, ws: &WebSocket, id: String, first: bool, since: u64, mut hold: Vec<String>, b: Vec<u8>) -> Result<()> {
        let total = {
            let mut g = self.passed.borrow_mut();
            let n = g.entry(id.clone()).or_default();
            *n += b.len();
            *n
        };
        let peer = self.chan(&id).into_iter().find(|(f, _)| *f != first);
        if let Some((_, p)) = peer.as_ref().filter(|_| total <= MAX_CHAN) {
            return p.send_with_bytes(b);
        }
        hold.push(URL_SAFE_NO_PAD.encode(&b));
        if peer.is_some() || hold.iter().map(String::len).sum::<usize>() > MAX_HOLD {
            self.drop_chan(&id);
            return Ok(());
        }
        ws.serialize_attachment(Att::Chan { id, first, since, met: false, hold })
    }

    fn drop_chan(&self, id: &str) {
        self.chan(id).iter().for_each(|(_, w)| end(w));
        self.passed.borrow_mut().remove(id);
    }

    /// 같은 계정의 접속 중인 기기로 통로를 만든다. 양쪽에 서로 다른 입장 값을 준다
    async fn open_chan(&self, from: &str, rid: u64, to: &str) -> Result<FromRelay> {
        let no = |msg: &str| Ok(FromRelay::ConnectErr { rid, msg: msg.into() });
        if to == from {
            return no("자기 자신에게는 연결하지 않습니다");
        }
        let Some((_, peer)) = self.live().into_iter().find(|(p, _)| p == to) else { return no("상대 기기가 접속해 있지 않습니다") };
        let id = format!("{}.{}", self.state.id().name().unwrap_or_default(), rand_token());
        let p = Pending { tok_a: rand_token(), tok_b: rand_token(), since: now() };
        self.state.storage().put(&format!("chan:{id}"), &p).await?;
        say(&peer, &FromRelay::Chan { rid: 0, id: id.clone(), token: p.tok_b, peer: from.into(), initiator: false });
        Ok(FromRelay::Chan { rid, id, token: p.tok_a, peer: to.into(), initiator: true })
    }

    async fn order(&self, ws: &WebSocket, public: String, m: ToRelay) -> Result<()> {
        match m {
            ToRelay::Hello { .. } => {}
            ToRelay::Ping => say(ws, &FromRelay::Pong),
            ToRelay::Auth { token } => match self.enter(&token, &public).await {
                Ok((_, exp)) => {
                    ws.serialize_attachment(Att::Device { public, since: now(), exp })?;
                    self.plan().await?;
                }
                Err(FromRelay::KeepBad) => refuse(ws, FromRelay::KeepBad),
                Err(_) => refuse(ws, error("로그인 갱신을 확인하지 못했습니다")),
            },
            ToRelay::Update { name, offers } => {
                let mut a = self.load().await?;
                if let Some(d) = a.devices.get_mut(&public) {
                    (d.name, d.offers) = (clean_name(&name), clean_offers(offers));
                    self.save(&a).await?;
                    self.broadcast(&a, "");
                }
            }
            ToRelay::Alias { keys, name } => {
                let (mut a, name) = (self.load().await?, clean_alias(&name));
                for k in keys.into_iter().take(8).filter(|k| valid_alias_key(k)) {
                    if name.is_empty() {
                        a.aliases.remove(&k);
                    } else if a.aliases.len() < MAX_ALIASES || a.aliases.contains_key(&k) {
                        a.aliases.insert(k, name.clone());
                    }
                }
                self.save(&a).await?;
                self.broadcast(&a, "");
            }
            ToRelay::Connect { rid, to } => say(ws, &self.open_chan(&public, rid, &to).await?),
            ToRelay::Forget { public: target } => {
                let mut a = self.load().await?;
                if !valid_public(&target) || a.revoked.len() >= MAX_REVOKED {
                    return Ok(());
                }
                a.devices.remove(&target);
                a.aliases.remove(&target);
                a.revoked.insert(target.clone());
                self.save(&a).await?;
                self.live().iter().filter(|(p, _)| *p == target).for_each(|(_, w)| refuse(w, FromRelay::Revoked));
                self.broadcast(&a, "");
            }
        }
        Ok(())
    }

    async fn gone(&self, ws: &WebSocket) -> Result<()> {
        let was = att(ws);
        end(ws);
        match was {
            Att::Device { public, .. } => {
                let mut a = self.load().await?;
                if let Some(d) = a.devices.get_mut(&public) {
                    d.last_seen = now();
                    self.save(&a).await?;
                }
                self.broadcast(&a, "");
            }
            Att::Chan { id, .. } => {
                // 상대가 아직 안 왔으면 기다리게 두지 않는다. 늦게 와도 들어오지 못해 바로 안다
                self.state.storage().delete(&format!("chan:{id}")).await?;
                self.drop_chan(&id);
            }
            _ => {}
        }
        Ok(())
    }
}

impl DurableObject for Room {
    fn new(state: State, env: Env) -> Self {
        let js: JsValue = state._inner().into();
        let (raw, state) = (js.clone().unchecked_into(), State::from(js.unchecked_into::<worker::worker_sys::DurableObjectState>()));
        if let Ok(p) = WebSocketRequestResponsePair::new(r#"{"t":"ping"}"#, r#"{"t":"pong"}"#) {
            state.set_websocket_auto_response(&p);
        }
        Room { state, raw, env, passed: RefCell::default() }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        if self.state.get_websockets().len() >= MAX_SOCKETS {
            return Response::error("too many connections", 429);
        }
        let pair = WebSocketPair::new()?;
        self.state.accept_web_socket(&pair.server);
        pair.server.serialize_attachment(Att::New { chan: req.path() == "/v1/chan", since: now() })?;
        self.plan().await?;
        Response::from_websocket(pair.client)
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        match (att(&ws), message) {
            (Att::Chan { id, first, since, hold, .. }, WebSocketIncomingMessage::Binary(b)) => self.pass(&ws, id, first, since, hold, b),
            (_, WebSocketIncomingMessage::String(t)) if t.len() > MAX_TEXT => self.gone(&ws).await,
            (Att::New { chan: true, .. }, WebSocketIncomingMessage::String(t)) => self.join(&ws, &t).await,
            (Att::New { chan: false, .. }, WebSocketIncomingMessage::String(t)) => match serde_json::from_str(&t) {
                Ok(m) => self.hello(&ws, m).await,
                Err(_) => {
                    refuse(&ws, error("첫 메시지가 올바르지 않습니다"));
                    Ok(())
                }
            },
            (Att::Device { public, .. }, WebSocketIncomingMessage::String(t)) => match serde_json::from_str(&t) {
                Ok(m) => self.order(&ws, public, m).await,
                Err(_) => Ok(()),
            },
            _ => Ok(()),
        }
    }

    async fn websocket_close(&self, ws: WebSocket, _code: usize, _reason: String, _clean: bool) -> Result<()> {
        self.gone(&ws).await
    }

    async fn websocket_error(&self, ws: WebSocket, _e: Error) -> Result<()> {
        self.gone(&ws).await
    }

    async fn alarm(&self) -> Result<Response> {
        let t = now();
        for ws in self.state.get_websockets() {
            match att(&ws) {
                Att::New { since, .. } | Att::Chan { since, met: false, .. } if t >= since + WAIT_SECS => end(&ws),
                Att::Device { exp, .. } if t >= exp + 120 => {
                    say(&ws, &error("로그인이 만료되었습니다"));
                    self.gone(&ws).await?;
                }
                _ => {}
            }
        }
        let store = self.state.storage();
        let old: Vec<String> = store.list_with_options(ListOptions::new().prefix("chan:")).await?.keys().into_iter().filter_map(|k| k.ok()?.as_string()).collect();
        for k in old {
            if store.get::<Pending>(&k).await?.is_none_or(|p| t > p.since + WAIT_SECS) {
                store.delete(&k).await?;
            }
        }
        let a = self.load().await?;
        if a.devices.is_empty() && a.revoked.is_empty() && self.state.get_websockets().is_empty() {
            // 아무도 로그인하지 않은 방은 흔적을 남기지 않는다
            store.delete_all().await?;
        } else {
            self.broadcast(&a, "");
            self.plan().await?;
        }
        Response::empty()
    }
}

/// http 주소로 되돌려 주지 않는 로그인 서비스의 답을 그 PC(127.0.0.1)로 넘긴다. 보낼 곳은 바꿀 수 없다.
/// 코드는 로그인을 시작한 PC 가 쥔 값(PKCE)이 있어야 쓸 수 있고, 여기에는 남기지 않는다
fn callback(url: &Url) -> Result<Response> {
    let mut to: Url = "http://127.0.0.1:47099/callback".parse()?;
    to.query_pairs_mut().extend_pairs(url.query_pairs().filter(|(k, _)| matches!(k.as_ref(), "code" | "state" | "error")));
    let h = Headers::new();
    h.set("Location", to.as_str())?;
    h.set("Cache-Control", "no-store")?;
    h.set("Referrer-Policy", "no-referrer")?;
    Ok(Response::empty()?.with_status(302).with_headers(h))
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    if req.path() == "/cb" {
        return callback(&req.url()?);
    }
    if !matches!(req.path().as_str(), "/v1/control" | "/v1/chan") {
        return Response::error("not found", 404);
    }
    let room = req.headers().get(route::HEADER)?.unwrap_or_default();
    if !route::valid(&room) || req.headers().get("Upgrade")?.is_none_or(|u| !u.eq_ignore_ascii_case("websocket")) {
        return Response::error("bad request", 400);
    }
    env.durable_object("ROOMS")?.get_by_name(&room)?.fetch_with_request(req).await
}
