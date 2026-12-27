//! 구글·네이버 로그인(데스크톱 앱 방식, OpenID Connect). 기본 브라우저에서 로그인하고 127.0.0.1 로 되돌아온다(PKCE).
//!
//! - 받는 범위는 구글은 openid, email, profile, 네이버는 openid 뿐이다. 메일, 드라이브 같은 자료에는 손대지 않는다
//! - 갱신 토큰만 운영체제 보관소에 둔다. ID 토큰은 메모리에만 둔다
//! - 한 번 로그인하면 갱신 토큰으로 계속 자동 로그인한다. 구글 쪽 앱 상태가 Testing 이면
//!   갱신 토큰이 7일 뒤 만료되므로 앱을 「프로덕션」으로 게시해야 한다

use std::time::Duration;

use tokio::net::TcpListener;

use crate::httpmini;
use crate::util;

#[derive(Debug, Clone)]
pub struct Provider {
    /// google | naver
    pub kind: &'static str,
    pub auth_url: String,
    pub token_url: String,
    pub client_id: String,
    /// 구글 데스크톱 앱 클라이언트는 토큰 교환에 이 값도 요구한다. 소스에 넣지 않고 보관소나 빌드 환경에서 받는다
    pub client_secret: Option<String>,
}

pub struct Tokens {
    pub id_token: String,
    pub refresh_token: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum RefreshError {
    /// 갱신 토큰이 만료되었거나 취소되었다. 다시 로그인해야 한다
    Expired,
    /// 갱신은 되었지만 로그인 토큰이 오지 않았다. 다시 로그인해야 한다
    NoIdToken,
    /// 잠깐의 통신 문제. 다시 시도하면 된다
    Temporary(String),
}

const DONE_HTML: &str = "<!doctype html><meta charset=utf-8><title>Claudy</title><body style=\"font-family:sans-serif;padding:40px\"><h2>Claudy 로그인이 끝났습니다</h2><p>이 창은 닫아도 됩니다.</p>";
const FAIL_HTML: &str = "<!doctype html><meta charset=utf-8><title>Claudy</title><body style=\"font-family:sans-serif;padding:40px\"><h2>Claudy 로그인을 마치지 못했습니다</h2><p>Claudy 에서 다시 시도하세요.</p>";

fn parse_tokens(status: u16, text: &str) -> Result<Tokens, RefreshError> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or(serde_json::Value::Null);
    if status == 200 {
        if let Some(id) = v.get("id_token").and_then(|x| x.as_str()) {
            return Ok(Tokens { id_token: id.to_string(), refresh_token: v.get("refresh_token").and_then(|x| x.as_str()).map(str::to_string) });
        }
        // 네이버는 오류도 200 으로 돌려주는 경우가 있어 error 를 먼저 본다
        if v.get("access_token").is_some() {
            return Err(RefreshError::NoIdToken);
        }
        if !matches!(v.get("error").and_then(|x| x.as_str()), Some("invalid_grant")) {
            return Err(RefreshError::Temporary("응답에 로그인 토큰이 없습니다".into()));
        }
    }
    let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
    if err == "invalid_grant" {
        return Err(RefreshError::Expired);
    }
    // 오류 이름만 남긴다. 본문 전체는 기록하지 않는다
    Err(RefreshError::Temporary(format!("로그인 서버 응답 {status} {err}")))
}

fn post_form(p: &Provider, mut form: Vec<(&str, String)>) -> Result<Tokens, RefreshError> {
    crate::util::require_tls(&p.token_url, "로그인 서버").map_err(RefreshError::Temporary)?;
    form.push(("client_id", p.client_id.clone()));
    if let Some(s) = &p.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut resp = crate::idp::http(&p.token_url).post(&p.token_url).send_form(pairs).map_err(|e| RefreshError::Temporary(format!("로그인 서버에 닿지 못했습니다: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| RefreshError::Temporary(format!("응답을 읽지 못했습니다: {e}")))?;
    parse_tokens(status, &text)
}

/// 갱신 토큰으로 새 ID 토큰을 받는다(블로킹)
pub fn refresh(p: &Provider, refresh_token: &str) -> Result<Tokens, RefreshError> {
    post_form(p, vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh_token.to_string())])
}

/// 로그인 주소를 만든다. (주소, 되돌아올 주소) 를 돌려준다
fn auth_url(p: &Provider, port: u16, state: &str, challenge: &str, nonce: &str, hint: &str) -> (String, String) {
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let naver = p.kind == "naver";
    let mut url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256&nonce={}",
        p.auth_url,
        util::pct(&p.client_id),
        util::pct(&redirect),
        util::pct(if naver { "openid" } else { "openid email profile" }),
        util::pct(state),
        util::pct(challenge),
        util::pct(nonce),
    );
    if !naver {
        // 구글에서 갱신 토큰을 받으려면 필요하다
        url.push_str("&access_type=offline&prompt=consent");
    }
    if !hint.is_empty() {
        url.push_str(&format!("&login_hint={}", util::pct(hint)));
    }
    (url, redirect)
}

/// 로그인 토큰에 담긴 nonce. 서명은 중개 서버가 확인하고, 여기서는 방금 한 로그인의 응답인지만 본다
fn nonce_of(id_token: &str) -> Option<String> {
    let body = util::unb64(id_token.split('.').nth(1)?)?;
    serde_json::from_slice::<serde_json::Value>(&body).ok()?.get("nonce")?.as_str().map(str::to_string)
}

/// 브라우저 로그인을 한다. open 은 주소를 기본 브라우저로 여는 함수다. 5분 안에 끝나지 않으면 그만둔다
pub async fn login(p: &Provider, hint: &str, open: impl FnOnce(&str)) -> Result<Tokens, String> {
    if p.client_id.is_empty() {
        return Err(format!("{} 클라이언트 ID 가 설정되지 않았습니다. 로그인 앱 등록이 끝나면 쓸 수 있습니다", crate::store::provider_label(p.kind)));
    }
    util::require_tls(&p.auth_url, "로그인")?;
    let want = if p.kind == "naver" { crate::store::NAVER_CALLBACK_PORT } else { 0 };
    let listener = TcpListener::bind(("127.0.0.1", want)).await.map_err(|e| format!("되돌아올 주소를 열지 못했습니다(포트 {want}): {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let state = util::rand_token();
    let verifier = util::b64(&util::rand_bytes::<48>());
    let challenge = util::b64(&util::sha256(&[verifier.as_bytes()]));
    let nonce = util::rand_token();
    let (url, redirect) = auth_url(p, port, &state, &challenge, &nonce, hint);
    open(&url);
    let code = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            let (mut s, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let Some(req) = httpmini::read_req(&mut s).await else { continue };
            if req.path != "/callback" {
                httpmini::respond(&mut s, 404, "text/plain", b"", &[]).await;
                continue;
            }
            // state 가 다르면 다른 곳에서 온 요청이다. 받지 않는다
            if req.q("state") != Some(state.as_str()) {
                httpmini::respond(&mut s, 400, "text/html; charset=utf-8", FAIL_HTML.as_bytes(), &[]).await;
                continue;
            }
            match req.q("code") {
                Some(c) if !c.is_empty() => {
                    httpmini::respond(&mut s, 200, "text/html; charset=utf-8", DONE_HTML.as_bytes(), &[]).await;
                    return Ok::<String, String>(c.to_string());
                }
                _ => {
                    httpmini::respond(&mut s, 400, "text/html; charset=utf-8", FAIL_HTML.as_bytes(), &[]).await;
                    return Err(format!("로그인이 취소되었습니다({})", req.q("error").unwrap_or("이유 없음")));
                }
            }
        }
    })
    .await
    .map_err(|_| "로그인 시간이 지났습니다(5분)".to_string())??;
    let p2 = p.clone();
    let form = vec![("grant_type", "authorization_code".to_string()), ("code", code), ("code_verifier", verifier), ("redirect_uri", redirect)];
    let t = tokio::task::spawn_blocking(move || post_form(&p2, form))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| match e {
            RefreshError::Expired => "로그인 코드를 받아 주지 않았습니다. 다시 시도하세요".to_string(),
            RefreshError::NoIdToken => "로그인 서버가 로그인 토큰을 주지 않았습니다. 개발자 콘솔의 앱 설정을 확인하세요".to_string(),
            RefreshError::Temporary(m) => m,
        })?;
    if nonce_of(&t.id_token).as_deref() != Some(nonce.as_str()) {
        return Err("이번 로그인의 응답이 아닙니다. 다시 시도하세요".into());
    }
    Ok(t)
}

/// 클라이언트 ID 로 쓸 수 있는 글자만 받는다. 잘못 적힌 목록이 로그인 주소에 섞이지 않게 한다
fn clean_id(v: &serde_json::Value) -> String {
    let s = v.as_str().unwrap_or("").trim();
    let ok = s.len() <= 200 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if ok { s.to_string() } else { String::new() }
}

/// 홈페이지에 적힌 클라이언트 ID 를 받는다(블로킹). (구글, 네이버)
pub fn fetch_ids(url: &str) -> Result<(String, String), String> {
    util::require_tls(url, "로그인 설정")?;
    let mut r = crate::idp::http(url).get(url).call().map_err(|e| format!("로그인 설정을 받지 못했습니다: {e}"))?;
    if r.status().as_u16() != 200 {
        return Err(format!("로그인 설정을 받지 못했습니다(HTTP {})", r.status().as_u16()));
    }
    let v: serde_json::Value = r.body_mut().read_json().map_err(|e| format!("로그인 설정을 읽지 못했습니다: {e}"))?;
    Ok((clean_id(&v["google"]), clean_id(&v["naver"])))
}

/// 기본 브라우저로 주소를 연다
pub fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_response_parsing() {
        let ok = parse_tokens(200, r#"{"id_token":"a.b.c","refresh_token":"r"}"#).ok().unwrap();
        assert_eq!(ok.id_token, "a.b.c");
        assert_eq!(ok.refresh_token.as_deref(), Some("r"));
        assert_eq!(parse_tokens(400, r#"{"error":"invalid_grant"}"#).err(), Some(RefreshError::Expired));
        assert!(matches!(parse_tokens(500, "oops").err(), Some(RefreshError::Temporary(_))));
        assert_eq!(parse_tokens(200, r#"{"access_token":"a"}"#).err(), Some(RefreshError::NoIdToken));
        assert_eq!(parse_tokens(200, r#"{"error":"invalid_grant"}"#).err(), Some(RefreshError::Expired));
        assert!(matches!(parse_tokens(200, "{}").err(), Some(RefreshError::Temporary(_))));
    }

    #[test]
    fn auth_url_has_pkce_and_minimal_scope() {
        let p = Provider { kind: "google", auth_url: "https://example.test/auth".into(), token_url: String::new(), client_id: "cid".into(), client_secret: None };
        let (u, r) = auth_url(&p, 5000, "st", "ch", "nn", "");
        assert_eq!(r, "http://127.0.0.1:5000/callback");
        assert!(u.contains("code_challenge=ch") && u.contains("code_challenge_method=S256"));
        assert!(u.contains("scope=openid%20email%20profile"));
        assert!(u.contains("access_type=offline"));
        assert!(!u.contains("login_hint"));
        assert!(u.contains("nonce=nn"));
        let n = Provider { kind: "naver", ..p };
        let (u, _) = auth_url(&n, crate::store::NAVER_CALLBACK_PORT, "st", "ch", "nn", "");
        assert!(u.contains("scope=openid&") && u.contains("code_challenge_method=S256") && u.contains("127.0.0.1%3A47099%2Fcallback"), "{u}");
        assert!(!u.contains("access_type") && !u.contains("prompt="));
    }
}
