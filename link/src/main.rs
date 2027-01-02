//! claudy-link 명령줄. 설정 앱이 이 실행 파일을 불러 쓴다.

use std::path::PathBuf;

use claudy_link::agent::{self, Command, Status, StatusDevice};
use claudy_link::idp::{self, MockOpts, Verifier};
use claudy_link::relay::{self, RelayOpts};
use claudy_link::store::{self, SERVICES, Store};
use claudy_link::{oauth, util};

const HELP: &str = "claudy-link — Claudy 기기 연결

쓰는 법: claudy-link [--dir 폴더] [--file-secrets] <명령>

  agent                     실행기(로그인 유지, 통로 처리). 설정 앱이 띄운다
  login [google|naver|kakao|meta]  기본 브라우저로 로그인
  logout                    로그아웃(이 PC 의 갱신 토큰 삭제)
  status [--json]           상태와 기기 목록
  approve <확인번호|지문>   끊은 기기를 다시 연결
  remove <확인번호|지문>    기기를 끊는다(다시 연결할 때까지 받지 않는다)
  forget <확인번호|지문|me> 계정에서 기기 등록 해제(그 기기 키는 다시 못 쓴다)
  alias <별명> <열쇠>…     별명을 붙인다. 열쇠는 기기 공개 키나 pc:컴퓨터 이름. 별명이 빈 글이면 지운다
  accept on|off             다른 기기가 이 PC 로 들어오는 것 받기(기본 off)
  admit <기기> on|off       그 기기만 이 PC 로 들어오지 못하게 막거나 다시 허락
  service <이름> <포트|off> 받을 때 허용할 서비스(shell, ssh, rdp, desk)
  dial <공개 키> [PC 이름]  승인한 기기의 터미널·파일 통로를 표준 입출력에 잇는다(ssh 의 ProxyCommand)
  prepare                  쓸 수 있는 로그인 서비스를 확인한다
  check                    로그인이 계정 고르기까지 가는지 실제 서버로 점검한다
  set <항목> <값>           relay, client-id, naver-client-id, auth-url, token-url, name, login-hint
  set-client-secret [naver] 구글(또는 네이버) 클라이언트 보안 값을 보관소에 저장(표준 입력 한 줄)
  reset-device              기기 키를 새로 만든다(등록 해제된 뒤 다시 등록)
  relay --listen 주소 [--client-id 구글ID] [--naver-client-id 네이버ID] [--jwks-url U --issuer I] [--state 파일]
  mock-idp --listen 주소 [--client-id ID] [--id-ttl 초] [--refresh-ttl 초]
";

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn read_status(store: &Store) -> Status {
    std::fs::read_to_string(store.status_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// 확인 번호, 지문, 공개 키 앞부분으로 기기 하나를 고른다
fn pick(devs: &[StatusDevice], key: &str) -> Result<StatusDevice, String> {
    let k = key.trim();
    let hits: Vec<&StatusDevice> = devs
        .iter()
        .filter(|d| d.code == k || d.public == k || (k.len() >= 4 && (d.fingerprint.starts_with(k) || d.public.starts_with(k))) || d.name == k)
        .collect();
    match hits.len() {
        1 => Ok(hits[0].clone()),
        0 => Err(format!("`{k}` 에 맞는 기기가 없습니다. status 로 목록을 확인하세요")),
        _ => Err(format!("`{k}` 에 맞는 기기가 여럿입니다. 지문을 더 길게 적으세요")),
    }
}

fn print_status(st: &Status) {
    println!("상태: {}{}", st.state, if st.detail.is_empty() { String::new() } else { format!(" ({})", st.detail) });
    if !st.email.is_empty() || st.state == "연결됨" {
        println!("계정: {} {}", store::idp(&st.provider).label, st.email);
    }
    println!("이 PC: {} [{}]", st.name, st.fingerprint);
    println!("원격 접속 받기: {}", if st.accept_incoming { "켬" } else { "끔" });
    let svc: Vec<String> = st.services.iter().map(|(k, v)| format!("{k}={v}")).collect();
    println!("허용할 서비스: {}", svc.join(", "));
    if st.devices.is_empty() {
        println!("다른 기기 없음");
    }
    for d in &st.devices {
        let ports: Vec<String> = d.ports.iter().map(|(k, v)| format!("{k}→127.0.0.1:{v}")).collect();
        println!(
            "- {} [{}] {} {} 확인 번호 {} {}",
            d.name,
            d.fingerprint,
            if d.online { "접속 중" } else { "꺼짐" },
            if d.trusted { "이어짐" } else { "끊음" },
            d.code,
            ports.join(" ")
        );
    }
}

async fn run(args: Vec<String>) -> Result<(), String> {
    let dir = opt(&args, "--dir").map(PathBuf::from).or_else(|| std::env::var_os("CLAUDY_LINK_DIR").map(PathBuf::from));
    let file_secrets = args.iter().any(|a| a == "--file-secrets") || std::env::var("CLAUDY_LINK_SECRETS").is_ok_and(|v| v == "file");
    let store = Store::open(dir, file_secrets);
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => i += 1,
            "--file-secrets" => {}
            _ => rest.push(args[i].clone()),
        }
        i += 1;
    }
    let cmd = rest.first().map(String::as_str).unwrap_or("");
    let arg = |n: usize| rest.get(n).cloned().unwrap_or_default();
    match cmd {
        "agent" => {
            agent::NOTIFY.store(true, std::sync::atomic::Ordering::Relaxed);
            // 이전 판에서 로그인해 둔 PC 도 서로 오갈 수 있게 한다. 사용자가 직접 끈 받기는 그대로 둔다
            let mut s = store.settings();
            if store.refresh_token().is_some() && !s.accept_chosen && !s.accept_incoming {
                s.accept(true);
                let _ = store.save_settings(&s);
            }
            let (tx, rx) = tokio::sync::watch::channel(false);
            // 설정 앱이 띄운 실행기는 표준 입력이 이어져 있다. 설정 앱이 꺼지거나 새 판으로 바뀌면 입력이 끊기고 함께 끝난다
            let parent = rest.iter().any(|a| a == "--with-parent");
            let (gone_tx, gone) = tokio::sync::oneshot::channel::<()>();
            // 끝날 때 기다리지 않도록 보통 스레드로 둔다
            std::thread::spawn(move || {
                if !parent {
                    std::mem::forget(gone_tx);
                    return;
                }
                let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
                let _ = gone_tx.send(());
            });
            tokio::spawn(async move {
                tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = gone => {} }
                let _ = tx.send(true);
                // 보내는 쪽이 사라지면 받는 쪽이 멈춘 것으로 보지 않게 붙들어 둔다
                std::future::pending::<()>().await;
            });
            agent::run(store, rx).await
        }
        "login" => {
            let mut s = store.settings();
            let want = arg(1);
            if !want.is_empty() {
                if store::idp(&want).key != want {
                    return Err(format!("로그인 서비스는 {} 중 하나입니다", store::IDPS.iter().map(|i| i.key).collect::<Vec<_>>().join(", ")));
                }
                s.provider = want;
            }
            let p = agent::provider(&store, &s);
            println!("브라우저에서 {} 로그인을 마치세요.", store::idp(p.kind).label);
            let t = oauth::login(&p, &s.login_hint, oauth::open_browser).await?;
            let rt = t.lasting(&p).ok_or("갱신 토큰을 받지 못했습니다. 계정의 연결된 앱 목록에서 Claudy 를 지운 뒤 다시 로그인하세요")?;
            // 로그인을 마친 뒤에만 서비스를 바꾼다. 취소하면 이전 로그인이 그대로 남는다
            let mut now = store.settings();
            if now.provider() != p.kind {
                store.secrets.delete(store::SECRET_REFRESH);
                now.provider = p.kind.into();
            }
            // 로그인만 하면 같은 계정의 기기끼리 서로 오갈 수 있게 받기를 켠다
            if !now.accept_chosen && !now.accept_incoming {
                now.accept(true);
                store.log("원격 접속 받기 켬(로그인)");
            }
            store.save_settings(&now)?;
            store.secrets.set(store::SECRET_REFRESH, rt.as_bytes())?;
            // 설정 앱이 이 표시를 보고 실행기를 켠다. 어디서 로그인했든 같다
            store.mark_enabled(true)?;
            store.log(&format!("{} 로그인함", store::idp(p.kind).label));
            println!("로그인했습니다. 갱신 토큰은 {}에 보관했습니다.", store.secrets.label());
            Ok(())
        }
        // 저장된 로그인이 있으면 실행기를 켜도록 표시한다. 설정 앱이 켜질 때 부른다
        "resume" => {
            let on = store.refresh_token().is_some();
            if on {
                store.mark_enabled(true)?;
            }
            println!("{on}");
            Ok(())
        }
        // 배포 전 점검. 사람이 계정을 고르기 직전까지 실제 서버로 확인한다
        // 설치 전 점검. 켜질 로그인마다 계정을 고르는 화면까지 열리는지, 중개 서버가 답하는지 본다
        "check" => {
            let base = store.settings();
            let mut bad = Vec::new();
            let mut n = 0;
            for i in &store::IDPS {
                let s = store::Settings { provider: i.key.into(), ..base.clone() };
                if s.client_of(i.key).is_empty() || (i.key == "google" && store.client_secret(i.key).is_none()) {
                    println!("{} 준비 중(이 판에 로그인 ID 없음)", i.label);
                    continue;
                }
                n += 1;
                let p = agent::provider(&store, &s);
                match tokio::task::spawn_blocking(move || oauth::check(&p)).await.map_err(|e| e.to_string())? {
                    Ok(()) => println!("{} 로그인 준비 정상", i.label),
                    Err(e) => bad.push(format!("{}: {e}", i.label)),
                }
            }
            if n == 0 {
                bad.push("쓸 수 있는 로그인이 없습니다".into());
            }
            // 아무 계정의 것도 아닌 표로 연다. 들어가지는 못하고 답하는지만 본다
            let nobody = format!("{}{}.check", claudy_link::proto::KEEP, "0".repeat(64));
            match claudy_link::util::open_ws(&format!("{}/v1/control", base.relay()), &nobody).await {
                Ok(_) => println!("중개 서버 응답 정상"),
                Err(e) => bad.push(e),
            }
            if bad.is_empty() {
                println!("계정을 고르는 것부터는 사람이 합니다");
                Ok(())
            } else {
                Err(bad.join("\n"))
            }
        }
        "logout" => {
            store.secrets.delete(store::SECRET_REFRESH);
            store.mark_enabled(false)?;
            store.log("로그아웃함");
            println!("로그아웃했습니다.");
            Ok(())
        }
        "status" => {
            let mut st = read_status(&store);
            if st.public.is_empty() {
                let (_, public) = store.device_key()?;
                st.public = public.clone();
                st.fingerprint = util::fingerprint(&public);
                st.state = "실행기 꺼짐".into();
                // 실행기가 한 번도 뜨지 않았으면(로그인 전) 저장된 설정을 그대로 보인다
                let s = store.settings();
                st.name = s.name();
                st.accept_incoming = s.accept_incoming;
                st.services = s.services;
            } else if util::now_secs().saturating_sub(st.updated) > 60 && st.state != "꺼짐" {
                st.detail = format!("실행기가 응답하지 않습니다(마지막 상태 {})", st.state);
                st.state = "실행기 꺼짐".into();
            }
            if rest.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string(&st).map_err(|e| e.to_string())?);
            } else {
                print_status(&st);
            }
            Ok(())
        }
        // 어느 로그인을 쓸 수 있는지 알려 준다
        "prepare" => {
            let s = store.settings();
            let ready = |k: &str| !s.client_of(k).is_empty() && (k != "google" || store.client_secret(k).is_some());
            let m: serde_json::Map<_, _> = store::IDPS.iter().map(|i| (i.key.to_string(), ready(i.key).into())).collect();
            println!("{}", serde_json::Value::Object(m));
            Ok(())
        }
        "approve" => {
            let d = pick(&read_status(&store).devices, &arg(1))?;
            let mut peers = store.peers();
            peers.approve(&d.public, &d.name);
            store.save_peers(&peers)?;
            store.log(&format!("기기 다시 연결 {} [{}]", d.name, d.fingerprint));
            println!("{} [{}] 를 다시 연결했습니다.", d.name, d.fingerprint);
            Ok(())
        }
        "remove" => {
            let d = pick(&read_status(&store).devices, &arg(1))?;
            let mut peers = store.peers();
            peers.cut(&d.public);
            store.save_peers(&peers)?;
            store.log(&format!("기기 끊음 {} [{}]", d.name, d.fingerprint));
            println!("{} [{}] 를 끊었습니다.", d.name, d.fingerprint);
            Ok(())
        }
        "forget" => {
            let st = read_status(&store);
            let public = if arg(1) == "me" {
                store.device_key()?.1
            } else {
                let d = pick(&st.devices, &arg(1))?;
                let mut peers = store.peers();
                peers.remove(&d.public);
                store.save_peers(&peers)?;
                d.public
            };
            let file = store.cmd_dir().join(format!("{}.json", util::rand_token()));
            store::write_json(&file, &Command { forget: public.clone() })?;
            store.log(&format!("등록 해제 요청 [{}]", util::fingerprint(&public)));
            println!("[{}] 의 등록 해제를 요청했습니다. 실행기가 중개 서버에 전합니다.", util::fingerprint(&public));
            Ok(())
        }
        "alias" => {
            let keys: Vec<String> = rest.iter().skip(1).filter(|k| !k.trim().is_empty()).map(|k| k.strip_prefix("pc:").map(claudy_link::proto::machine_key).unwrap_or_else(|| k.clone())).collect();
            if keys.is_empty() {
                return Err("alias <별명> <열쇠>…".into());
            }
            store.set_alias(&keys, &arg(1))
        }
        "accept" => {
            let mut s = store.settings();
            s.accept(match arg(1).as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("accept on 또는 accept off".into()),
            });
            s.accept_chosen = true;
            store.save_settings(&s)?;
            store.log(&format!("원격 접속 받기 {}", if s.accept_incoming { "켬" } else { "끔" }));
            println!("원격 접속 받기를 {}.", if s.accept_incoming { "켰습니다" } else { "껐습니다" });
            Ok(())
        }
        // 이 장치가 이 PC 로 들어오는 것을 허락하거나 막는다
        "admit" => {
            let d = pick(&read_status(&store).devices, &arg(1))?;
            let on = match arg(2).as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("admit <기기> on 또는 off".into()),
            };
            let mut s = store.settings();
            if on {
                s.refused.remove(&d.public);
            } else {
                s.refused.insert(d.public.clone());
            }
            store.save_settings(&s)?;
            store.log(&format!("접속 허락 {} {}", if on { "켬" } else { "끔" }, d.name));
            println!("{} 의 접속을 {}.", d.name, if on { "허락했습니다" } else { "막았습니다" });
            Ok(())
        }
        "dial" => agent::dial(&store, &arg(1), &arg(2)).await,
        "service" => {
            let name = arg(1);
            if !SERVICES.contains(&name.as_str()) {
                return Err(format!("서비스 이름은 {} 중 하나입니다", SERVICES.join(", ")));
            }
            let mut s = store.settings();
            if arg(2) == "off" {
                s.services.remove(&name);
            } else {
                let port: u16 = arg(2).parse().map_err(|_| "포트 번호가 올바르지 않습니다".to_string())?;
                s.services.insert(name, port);
            }
            store.save_settings(&s)
        }
        // 파일전송으로 열어 둘 폴더: share <폴더> ro|rw|off
        "share" => {
            let mut s = store.settings();
            match arg(2).as_str() {
                "off" => s.shares.retain(|x| x.path != arg(1)),
                w @ ("ro" | "rw") => s.share(&arg(1), w == "rw")?,
                _ => return Err("share <폴더> ro|rw|off".into()),
            }
            store.save_settings(&s)
        }
        // 그 기기와 파일만 주고받기
        "files-only" => {
            let d = pick(&read_status(&store).devices, &arg(1))?;
            let mut s = store.settings();
            if arg(2) == "on" {
                s.files_only.insert(d.public.clone());
            } else {
                s.files_only.remove(&d.public);
            }
            store.save_settings(&s)
        }
        "set" => {
            let mut s = store.settings();
            let v = arg(2);
            match arg(1).as_str() {
                "relay" => {
                    let ws = v.starts_with("wss://") || v.starts_with("ws://");
                    if !v.is_empty() && (!ws || util::require_tls(&v, "중개 서버").is_err()) {
                        return Err("중개 서버 주소는 wss:// 로 시작해야 합니다(이 PC 안 시험만 ws://127.0.0.1)".into());
                    }
                    s.relay_url = v
                }
                "client-id" => s.client_id = v,
                "naver-client-id" => s.naver_client_id = v,
                "auth-url" => s.auth_url = v,
                "token-url" => s.token_url = v,
                "name" => s.device_name = v,
                "login-hint" => s.login_hint = v,
                other => return Err(format!("모르는 항목: {other}")),
            }
            store.save_settings(&s)
        }
        "set-client-secret" => {
            let name = match arg(1).as_str() {
                "" | "google" => store::SECRET_CLIENT,
                "naver" => store::SECRET_NAVER_CLIENT,
                _ => return Err("google 또는 naver".into()),
            };
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
            let v = line.trim();
            if v.is_empty() {
                store.secrets.delete(name);
                println!("클라이언트 보안 값을 지웠습니다.");
            } else {
                store.secrets.set(name, v.as_bytes())?;
                println!("클라이언트 보안 값을 {}에 보관했습니다.", store.secrets.label());
            }
            Ok(())
        }
        "reset-device" => {
            let public = store.reset_device()?;
            agent::clear_revoked(&store);
            store.log("기기 키를 새로 만듦");
            println!("기기 키를 새로 만들었습니다 [{}]. 같은 계정으로 로그인하면 다시 연결됩니다.", util::fingerprint(&public));
            Ok(())
        }
        "relay" => {
            let listen = opt(&rest, "--listen").unwrap_or_else(|| "127.0.0.1:8787".into());
            // 이 서버는 TLS 를 직접 풀지 않는다. 바깥에 바로 열면 로그인 토큰이 그대로 지나가므로 앞단(apache, nginx)만 붙게 한다
            if !util::is_loopback_url(&format!("tcp://{listen}")) {
                return Err("중개 서버는 127.0.0.1 에서만 듣습니다. 바깥 접속은 TLS 를 맡는 웹 서버(apache, nginx)가 받아 넘기게 하세요".into());
            }
            let id = |k: &str| opt(&rest, k).filter(|v| !v.trim().is_empty());
            let mut verifiers = Vec::new();
            if let Some(client) = id("--client-id") {
                verifiers.push(match opt(&rest, "--jwks-url") {
                    Some(j) => Verifier::new(&j, &[opt(&rest, "--issuer").ok_or("--jwks-url 을 쓰면 --issuer 도 필요합니다")?], &client),
                    None => Verifier::google(&client),
                });
            }
            if let Some(client) = id("--naver-client-id") {
                verifiers.push(Verifier::naver(&client));
            }
            if verifiers.is_empty() {
                return Err("--client-id(구글) 나 --naver-client-id(네이버) 가 필요합니다".into());
            }
            let mut opts = RelayOpts::new(verifiers);
            opts.state_file = opt(&rest, "--state").map(PathBuf::from);
            if let Some(n) = opt(&rest, "--max-conns") {
                opts.max_conns = n.parse().ok().filter(|n| *n > 0).ok_or("--max-conns 는 1 이상의 수입니다")?;
            }
            let l = tokio::net::TcpListener::bind(&listen).await.map_err(|e| format!("{listen} 를 열지 못했습니다: {e}"))?;
            eprintln!("relay: {listen} 에서 받는 중");
            relay::serve(l, opts).await;
            Ok(())
        }
        "mock-idp" => {
            let listen = opt(&rest, "--listen").unwrap_or_else(|| "127.0.0.1:8788".into());
            if !listen.starts_with("127.0.0.1:") {
                return Err("모의 로그인 서버는 127.0.0.1 에서만 엽니다".into());
            }
            let mut o = MockOpts::default();
            if let Some(c) = opt(&rest, "--client-id") {
                o.audience = c;
            }
            if let Some(t) = opt(&rest, "--id-ttl").and_then(|v| v.parse().ok()) {
                o.id_ttl = t;
            }
            o.refresh_ttl = opt(&rest, "--refresh-ttl").and_then(|v| v.parse().ok());
            let l = tokio::net::TcpListener::bind(&listen).await.map_err(|e| format!("{listen} 를 열지 못했습니다: {e}"))?;
            let m = idp::mock_idp(l, o).await.map_err(|e| e.to_string())?;
            eprintln!("mock-idp: {} (시험 전용. 실제 계정과 무관)", m.issuer());
            std::future::pending::<()>().await;
            Ok(())
        }
        _ => {
            print!("{HELP}");
            Ok(())
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(args).await {
        eprintln!("claudy-link: {e}");
        std::process::exit(1);
    }
}
