//! 로그인 토큰(ID 토큰) 검증과, 개발·시험용 모의 로그인 서버.
//!
//! 중개 서버는 기기가 낸 ID 토큰의 서명을 발급자의 공개 키(JWKS)로 확인하고
//! 발급자, 대상(클라이언트 ID), 만료를 본 뒤 sub(계정 고유 번호)로 계정을 가른다.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;

use crate::httpmini::{self, Req};
use crate::util;

/// 바깥으로 나가는 HTTPS 요청기(운영체제 TLS). 오류 상태도 본문을 읽는다
pub fn http() -> ureq::Agent {
    use ureq::tls::{TlsConfig, TlsProvider};
    let cfg = ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(cfg)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub sub: String,
    pub email: String,
    pub exp: u64,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    email_verified: Option<serde_json::Value>,
    exp: u64,
}

pub struct Verifier {
    pub jwks_url: String,
    pub issuers: Vec<String>,
    pub audience: String,
    cache: Mutex<Option<(Instant, JwkSet)>>,
}

impl Verifier {
    pub fn new(jwks_url: &str, issuers: &[String], audience: &str) -> Verifier {
        Verifier { jwks_url: jwks_url.into(), issuers: issuers.to_vec(), audience: audience.into(), cache: Mutex::new(None) }
    }

    pub fn google(client_id: &str) -> Verifier {
        let iss: Vec<String> = crate::store::GOOGLE_ISSUERS.iter().map(|s| s.to_string()).collect();
        Verifier::new(crate::store::GOOGLE_JWKS, &iss, client_id)
    }

    fn fetch(&self) -> Result<JwkSet, String> {
        let mut resp = http().get(&self.jwks_url).call().map_err(|e| format!("공개 키 목록을 받지 못했습니다: {e}"))?;
        let text = resp.body_mut().read_to_string().map_err(|e| format!("공개 키 목록을 읽지 못했습니다: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("공개 키 목록 해석 실패: {e}"))
    }

    /// kid 에 맞는 키를 찾는다. 모르는 kid 면 목록을 다시 받되 30초에 한 번만
    fn key_for(&self, kid: &str) -> Result<DecodingKey, String> {
        let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let fresh = g.as_ref().is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(3600));
        let has = g.as_ref().is_some_and(|(_, s)| s.find(kid).is_some());
        let can_refetch = g.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(30));
        if (!fresh || !has) && can_refetch {
            *g = Some((Instant::now(), self.fetch()?));
        }
        let set = &g.as_ref().ok_or("공개 키 목록이 없습니다")?.1;
        let jwk = set.find(kid).ok_or("토큰의 서명 키를 찾지 못했습니다")?;
        DecodingKey::from_jwk(jwk).map_err(|e| format!("서명 키 해석 실패: {e}"))
    }

    /// ID 토큰을 확인한다(블로킹. 키 목록을 받을 수 있다)
    pub fn verify(&self, token: &str) -> Result<Identity, String> {
        if self.audience.is_empty() {
            return Err("중개 서버에 클라이언트 ID 가 설정되지 않았습니다".into());
        }
        let header = jsonwebtoken::decode_header(token).map_err(|_| "로그인 토큰 형식이 올바르지 않습니다".to_string())?;
        if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256 | Algorithm::EdDSA) {
            return Err("허용하지 않는 서명 방식입니다".into());
        }
        let kid = header.kid.clone().ok_or("토큰에 키 번호가 없습니다")?;
        let key = self.key_for(&kid)?;
        let mut v = Validation::new(header.alg);
        v.set_audience(&[&self.audience]);
        v.set_issuer(&self.issuers);
        v.set_required_spec_claims(&["exp", "aud", "iss", "sub"]);
        let data = jsonwebtoken::decode::<Claims>(token, &key, &v).map_err(|e| format!("로그인 토큰을 확인하지 못했습니다: {e}"))?;
        let c = data.claims;
        let unverified = matches!(&c.email_verified, Some(serde_json::Value::Bool(false)))
            || matches!(&c.email_verified, Some(serde_json::Value::String(s)) if s == "false");
        if unverified {
            return Err("확인되지 않은 전자우편 계정입니다".into());
        }
        if c.sub.is_empty() {
            return Err("토큰에 계정 번호가 없습니다".into());
        }
        Ok(Identity { sub: c.sub, email: c.email, exp: c.exp })
    }
}

// ───────────── 모의 로그인 서버(개발·시험용) ─────────────

#[derive(Debug, Clone)]
pub struct MockOpts {
    /// 받아 줄 클라이언트 ID
    pub audience: String,
    /// ID 토큰 수명(초)
    pub id_ttl: u64,
    /// 갱신 토큰 수명(초). 구글 Testing 상태의 7일 만료를 흉내 낼 때 쓴다. None 이면 만료 없음
    pub refresh_ttl: Option<u64>,
}

impl Default for MockOpts {
    fn default() -> Self {
        MockOpts { audience: "mock-client".into(), id_ttl: 3600, refresh_ttl: None }
    }
}

struct MockState {
    opts: MockOpts,
    issuer: String,
    seed: [u8; 32],
    /// code → (code_challenge, sub)
    codes: HashMap<String, (String, String)>,
    /// refresh token → (sub, 발급 시각)
    refresh: HashMap<String, (String, u64)>,
}

#[derive(Serialize)]
struct MockClaims<'a> {
    iss: &'a str,
    aud: &'a str,
    sub: &'a str,
    email: String,
    email_verified: bool,
    iat: u64,
    exp: u64,
}

impl MockState {
    fn public_x(&self) -> String {
        util::b64(&ed25519_dalek::SigningKey::from_bytes(&self.seed).verifying_key().to_bytes())
    }

    fn id_token(&self, sub: &str) -> String {
        // Ed25519 개인 키의 PKCS#8 DER 머리 + 씨앗 32바이트
        let mut der = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
        der.extend_from_slice(&self.seed);
        let mut h = Header::new(Algorithm::EdDSA);
        h.kid = Some("mock1".into());
        let now = util::now_secs();
        let c = MockClaims {
            iss: &self.issuer,
            aud: &self.opts.audience,
            sub,
            email: format!("{sub}@mock.invalid"),
            email_verified: true,
            iat: now,
            exp: now + self.opts.id_ttl,
        };
        jsonwebtoken::encode(&h, &c, &EncodingKey::from_ed_der(&der)).expect("모의 토큰 서명")
    }
}

fn json(v: serde_json::Value) -> (u16, &'static str, Vec<u8>, Option<String>) {
    (200, "application/json", v.to_string().into_bytes(), None)
}

fn bad(err: &str) -> (u16, &'static str, Vec<u8>, Option<String>) {
    (400, "application/json", serde_json::json!({ "error": err }).to_string().into_bytes(), None)
}

fn mock_handle(st: &Mutex<MockState>, req: &Req) -> (u16, &'static str, Vec<u8>, Option<String>) {
    let mut g = st.lock().unwrap_or_else(|p| p.into_inner());
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/certs") => json(serde_json::json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": "mock1", "x": g.public_x() }] })),
        ("GET", "/auth") => {
            let (Some(redirect), Some(state), Some(challenge)) = (req.q("redirect_uri"), req.q("state"), req.q("code_challenge")) else {
                return bad("invalid_request");
            };
            if req.q("client_id") != Some(g.opts.audience.as_str()) || !redirect.starts_with("http://127.0.0.1:") {
                return bad("invalid_client");
            }
            let hint = req.q("login_hint").filter(|s| !s.is_empty()).unwrap_or("user");
            let code = util::rand_token();
            g.codes.insert(code.clone(), (challenge.to_string(), format!("mock-{hint}")));
            let loc = format!("{redirect}?code={}&state={}", util::pct(&code), util::pct(state));
            (302, "text/plain", Vec::new(), Some(loc))
        }
        ("POST", "/token") => {
            let f = req.form();
            let get = |k: &str| util::query_get(&f, k).unwrap_or("").to_string();
            if get("client_id") != g.opts.audience {
                return bad("invalid_client");
            }
            let sub = match get("grant_type").as_str() {
                "authorization_code" => {
                    let Some((challenge, sub)) = g.codes.remove(&get("code")) else { return bad("invalid_grant") };
                    let got = util::b64(&util::sha256(&[get("code_verifier").as_bytes()]));
                    if got != challenge {
                        return bad("invalid_grant");
                    }
                    sub
                }
                "refresh_token" => {
                    let Some((sub, at)) = g.refresh.get(&get("refresh_token")).cloned() else { return bad("invalid_grant") };
                    if g.opts.refresh_ttl.is_some_and(|ttl| util::now_secs() >= at + ttl) {
                        return bad("invalid_grant");
                    }
                    return json(serde_json::json!({ "id_token": g.id_token(&sub), "access_token": "mock", "expires_in": g.opts.id_ttl, "token_type": "Bearer" }));
                }
                _ => return bad("unsupported_grant_type"),
            };
            let rt = util::rand_token();
            g.refresh.insert(rt.clone(), (sub.clone(), util::now_secs()));
            json(serde_json::json!({ "id_token": g.id_token(&sub), "access_token": "mock", "refresh_token": rt, "expires_in": g.opts.id_ttl, "token_type": "Bearer" }))
        }
        _ => (404, "text/plain", b"not found".to_vec(), None),
    }
}

pub struct MockIdp {
    pub addr: SocketAddr,
}

impl MockIdp {
    pub fn issuer(&self) -> String {
        format!("http://{}", self.addr)
    }
    pub fn auth_url(&self) -> String {
        format!("http://{}/auth", self.addr)
    }
    pub fn token_url(&self) -> String {
        format!("http://{}/token", self.addr)
    }
    pub fn jwks_url(&self) -> String {
        format!("http://{}/certs", self.addr)
    }
}

/// 모의 로그인 서버를 띄운다. 127.0.0.1 에서만 쓴다. 실제 계정과 무관하다
pub async fn mock_idp(listener: TcpListener, opts: MockOpts) -> std::io::Result<MockIdp> {
    let addr = listener.local_addr()?;
    let st = Arc::new(Mutex::new(MockState {
        opts,
        issuer: format!("http://{addr}"),
        seed: util::rand_bytes::<32>(),
        codes: HashMap::new(),
        refresh: HashMap::new(),
    }));
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { break };
            let st = st.clone();
            tokio::spawn(async move {
                let Some(req) = httpmini::read_req(&mut s).await else { return };
                let (status, ctype, body, loc) = mock_handle(&st, &req);
                let extra: Vec<(&str, &str)> = loc.as_deref().map(|l| vec![("Location", l)]).unwrap_or_default();
                httpmini::respond(&mut s, status, ctype, &body, &extra).await;
            });
        }
    });
    Ok(MockIdp { addr })
}
