//! 구글 로그인(데스크톱 앱 방식). 기본 브라우저에서 로그인하고 127.0.0.1 로 되돌아온다(PKCE).
//!
//! - 받는 범위는 openid, email, profile 뿐이다. 메일, 드라이브 같은 자료에는 손대지 않는다
//! - 갱신 토큰만 운영체제 보관소에 둔다. ID 토큰은 메모리에만 둔다
//! - 한 번 로그인하면 갱신 토큰으로 계속 자동 로그인한다. 구글 쪽 앱 상태가 Testing 이면
//!   갱신 토큰이 7일 뒤 만료되므로 앱을 「프로덕션」으로 게시해야 한다

use std::time::Duration;

use tokio::net::TcpListener;

use crate::httpmini;
use crate::util;

#[derive(Debug, Clone)]
pub struct Provider {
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
        return Err(RefreshError::Temporary("응답에 로그인 토큰이 없습니다".into()));
    }
    let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
    if err == "invalid_grant" {
        return Err(RefreshError::Expired);
    }
    // 오류 이름만 남긴다. 본문 전체는 기록하지 않는다
    Err(RefreshError::Temporary(format!("로그인 서버 응답 {status} {err}")))
}

fn post_form(p: &Provider, mut form: Vec<(&str, String)>) -> Result<Tokens, RefreshError> {
    form.push(("client_id", p.client_id.clone()));
    if let Some(s) = &p.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut resp = crate::idp::http().post(&p.token_url).send_form(pairs).map_err(|e| RefreshError::Temporary(format!("로그인 서버에 닿지 못했습니다: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| RefreshError::Temporary(format!("응답을 읽지 못했습니다: {e}")))?;
    parse_tokens(status, &text)
}

/// 갱신 토큰으로 새 ID 토큰을 받는다(블로킹)
pub fn refresh(p: &Provider, refresh_token: &str) -> Result<Tokens, RefreshError> {
    post_form(p, vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh_token.to_string())])
}

/// 로그인 주소를 만든다. (주소, 되돌아올 주소) 를 돌려준다
fn auth_url(p: &Provider, port: u16, state: &str, challenge: &str, hint: &str) -> (String, String) {
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let mut url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256&access_type=offline&prompt=consent",
        p.auth_url,
        util::pct(&p.client_id),
        util::pct(&redirect),
        util::pct("openid email profile"),
        util::pct(state),
        util::pct(challenge),
    );
    if !hint.is_empty() {
        url.push_str(&format!("&login_hint={}", util::pct(hint)));
    }
    (url, redirect)
}

/// 브라우저 로그인을 한다. open 은 주소를 기본 브라우저로 여는 함수다. 5분 안에 끝나지 않으면 그만둔다
pub async fn login(p: &Provider, hint: &str, open: impl FnOnce(&str)) -> Result<Tokens, String> {
    if p.client_id.is_empty() {
        return Err("구글 클라이언트 ID 가 설정되지 않았습니다".into());
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("되돌아올 주소를 열지 못했습니다: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let state = util::rand_token();
    let verifier = util::b64(&util::rand_bytes::<48>());
    let challenge = util::b64(&util::sha256(&[verifier.as_bytes()]));
    let (url, redirect) = auth_url(p, port, &state, &challenge, hint);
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
    tokio::task::spawn_blocking(move || post_form(&p2, form))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| match e {
            RefreshError::Expired => "로그인 코드를 받아 주지 않았습니다. 다시 시도하세요".to_string(),
            RefreshError::Temporary(m) => m,
        })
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
        assert!(matches!(parse_tokens(200, "{}").err(), Some(RefreshError::Temporary(_))));
    }

    #[test]
    fn auth_url_has_pkce_and_minimal_scope() {
        let p = Provider { auth_url: "https://example.test/auth".into(), token_url: String::new(), client_id: "cid".into(), client_secret: None };
        let (u, r) = auth_url(&p, 5000, "st", "ch", "");
        assert_eq!(r, "http://127.0.0.1:5000/callback");
        assert!(u.contains("code_challenge=ch") && u.contains("code_challenge_method=S256"));
        assert!(u.contains("scope=openid%20email%20profile"));
        assert!(u.contains("access_type=offline"));
        assert!(!u.contains("login_hint"));
    }
}
