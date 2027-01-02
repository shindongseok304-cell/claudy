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
/// 주소가 이 PC 안이 아니면 https 만 쓴다(다른 주소로 넘겨질 때도 마찬가지)
pub fn http(url: &str) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // 운영체제 TLS 는 운영체제의 인증 기관 목록을 쓴다. ureq 에 든 목록을 쓰면 Windows 가 고른 경로의 끝(GlobalSign Root CA)이 없어 구글에 닿지 못한다
    let tls = if cfg!(feature = "native") {
        TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier)
    } else {
        TlsConfig::builder().provider(TlsProvider::Rustls)
    }
    .build();
    let cfg = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .https_only(!util::is_loopback_url(url))
        .build();
    ureq::Agent::new_with_config(cfg)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// google | naver. 서비스가 다르면 계정 번호가 같아도 다른 계정이다
    pub provider: String,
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
    pub provider: String,
    pub jwks_url: String,
    pub issuers: Vec<String>,
    /// 받아 줄 클라이언트 ID. PC 앱과 휴대기기 앱의 ID 가 다르면 여럿이다
    pub audience: Vec<String>,
    cache: Mutex<Option<(Instant, JwkSet)>>,
}

/// 쉼표로 나눈 클라이언트 ID 목록
fn ids(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

impl Verifier {
    /// audience 는 쉼표로 여러 개를 줄 수 있다
    pub fn new(jwks_url: &str, issuers: &[String], audience: &str) -> Verifier {
        Verifier { provider: "google".into(), jwks_url: jwks_url.into(), issuers: issuers.to_vec(), audience: ids(audience), cache: Mutex::new(None) }
    }

    pub fn google(client_id: &str) -> Verifier {
        let iss: Vec<String> = crate::store::GOOGLE_ISSUERS.iter().map(|s| s.to_string()).collect();
        Verifier::new(crate::store::GOOGLE_JWKS, &iss, client_id)
    }

    pub fn naver(client_id: &str) -> Verifier {
        let i = crate::store::idp("naver");
        Verifier::new(i.jwks, &[i.issuer.to_string()], client_id).named(i.key)
    }

    pub fn named(mut self, provider: &str) -> Verifier {
        self.provider = provider.into();
        self
    }

    fn fetch(&self) -> Result<JwkSet, String> {
        let mut resp = http(&self.jwks_url).get(&self.jwks_url).call().map_err(|e| format!("공개 키 목록을 받지 못했습니다: {e}"))?;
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
        v.set_audience(&self.audience);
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
        Ok(Identity { provider: self.provider.clone(), sub: c.sub, email: c.email, exp: c.exp })
    }
}

/// 토큰에 적힌 발급자. 어느 검증기로 볼지 고르는 데만 쓴다. 고른 검증기가 서명·발급자·대상을 다시 확인한다
fn issuer_of(token: &str) -> Option<String> {
    let body = util::unb64(token.split('.').nth(1)?)?;
    serde_json::from_slice::<serde_json::Value>(&body).ok()?.get("iss")?.as_str().map(str::to_string)
}

/// 여러 로그인 서비스 가운데 토큰의 발급자에 맞는 것으로 확인한다(블로킹)
pub fn verify_any(list: &[Verifier], token: &str) -> Result<Identity, String> {
    let iss = issuer_of(token).ok_or("로그인 토큰 형식이 올바르지 않습니다")?;
    let v = list.iter().find(|v| v.issuers.contains(&iss)).ok_or("중개 서버가 받지 않는 로그인 서비스입니다")?;
    v.verify(token)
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
    /// 갱신할 때마다 갱신 토큰을 새 것으로 바꾸고 이전 것을 버린다
    pub rotate: bool,
    /// 네이버처럼 전자우편을 토큰에 넣지 않는다
    pub no_email: bool,
    /// 갱신 응답에 로그인 토큰을 넣지 않는다
    pub refresh_without_id: bool,
    /// 메타처럼 갱신 토큰을 주지 않는다
    pub no_refresh: bool,
}

impl Default for MockOpts {
    fn default() -> Self {
        MockOpts { audience: "mock-client".into(), id_ttl: 3600, refresh_ttl: None, rotate: false, no_email: false, refresh_without_id: false, no_refresh: false }
    }
}

struct MockState {
    opts: MockOpts,
    issuer: String,
    seed: [u8; 32],
    /// code → (code_challenge, sub, nonce)
    codes: HashMap<String, (String, String, String)>,
    /// refresh token → (sub, 발급 시각)
    refresh: HashMap<String, (String, u64)>,
}

#[derive(Serialize)]
struct MockClaims<'a> {
    iss: &'a str,
    aud: &'a str,
    sub: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
    iat: u64,
    exp: u64,
}

impl MockState {
    fn public_x(&self) -> String {
        util::b64(&ed25519_dalek::SigningKey::from_bytes(&self.seed).verifying_key().to_bytes())
    }

    fn id_token(&self, sub: &str, nonce: Option<&str>) -> String {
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
            email: (!self.opts.no_email).then(|| format!("{sub}@mock.invalid")),
            email_verified: (!self.opts.no_email).then_some(true),
            nonce,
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
            if req.q("client_id") != Some(g.opts.audience.as_str()) || !(redirect.starts_with("http://127.0.0.1:") || redirect.starts_with("com.googleusercontent.apps.")) {
                return bad("invalid_client");
            }
            let hint = req.q("login_hint").filter(|s| !s.is_empty()).unwrap_or("user");
            let code = util::rand_token();
            g.codes.insert(code.clone(), (challenge.to_string(), format!("mock-{hint}"), req.q("nonce").unwrap_or("").to_string()));
            let loc = format!("{redirect}?code={}&state={}", util::pct(&code), util::pct(state));
            (302, "text/plain", Vec::new(), Some(loc))
        }
        ("POST", "/token") => {
            let f = req.form();
            let get = |k: &str| util::query_get(&f, k).unwrap_or("").to_string();
            if get("client_id") != g.opts.audience {
                return bad("invalid_client");
            }
            let (sub, nonce) = match get("grant_type").as_str() {
                "authorization_code" => {
                    let Some((challenge, sub, nonce)) = g.codes.remove(&get("code")) else { return bad("invalid_grant") };
                    let got = util::b64(&util::sha256(&[get("code_verifier").as_bytes()]));
                    if got != challenge {
                        return bad("invalid_grant");
                    }
                    (sub, nonce)
                }
                "refresh_token" => {
                    let Some((sub, at)) = g.refresh.get(&get("refresh_token")).cloned() else { return bad("invalid_grant") };
                    if g.opts.refresh_ttl.is_some_and(|ttl| util::now_secs() >= at + ttl) {
                        return bad("invalid_grant");
                    }
                    if g.opts.refresh_without_id {
                        return json(serde_json::json!({ "access_token": "mock", "expires_in": g.opts.id_ttl, "token_type": "Bearer" }));
                    }
                    let mut v = serde_json::json!({ "id_token": g.id_token(&sub, None), "access_token": "mock", "expires_in": g.opts.id_ttl, "token_type": "Bearer" });
                    if g.opts.rotate {
                        g.refresh.remove(&get("refresh_token"));
                        let rt = util::rand_token();
                        g.refresh.insert(rt.clone(), (sub, util::now_secs()));
                        v["refresh_token"] = rt.into();
                    }
                    return json(v);
                }
                _ => return bad("unsupported_grant_type"),
            };
            let mut v = serde_json::json!({ "id_token": g.id_token(&sub, Some(&nonce)), "access_token": "mock", "expires_in": g.opts.id_ttl, "token_type": "Bearer" });
            if !g.opts.no_refresh {
                let rt = util::rand_token();
                g.refresh.insert(rt.clone(), (sub, util::now_secs()));
                v["refresh_token"] = rt.into();
            }
            json(v)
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
