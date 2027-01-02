//! 기기 연결(구글·네이버 로그인, 같은 계정 기기끼리 주소 없이 통로). 실제 일은 곁에 있는 claudy-link 실행 파일이 한다.
//! 설정 앱은 실행기를 띄워 두고, 상태 파일을 읽어 화면에 보이며, 화면의 지시를 명령줄로 전한다.
//! 로그인하지 않으면 실행기를 띄우지 않는다. 그때 Claudy 는 지금까지처럼 SSH 접속 도구로만 동작한다.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::model::Host;

#[cfg(claudy_embed_link)]
const BIN: Option<&[u8]> = Some(include_bytes!(env!("CLAUDY_LINK_EXE")));
#[cfg(not(claudy_embed_link))]
const BIN: Option<&[u8]> = None;

/// claudy-link 실행 파일
pub fn exe() -> Option<PathBuf> {
    static P: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    P.get_or_init(|| crate::bundle::find("claudy-link", BIN)).clone()
}

pub fn dir(data: &Path) -> PathBuf {
    data.join("link")
}

/// 이 파일이 있으면 설정 앱이 켜질 때 실행기를 띄운다(로그인하면 생기고, 끄면 사라진다)
fn enabled_file(data: &Path) -> PathBuf {
    dir(data).join("enabled")
}

pub fn enabled(data: &Path) -> bool {
    enabled_file(data).exists()
}

fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// 승인한 기기로 가는 ssh 의 옵션. 상대는 통로의 기기 키로 이미 확인하므로 호스트 키는 보지 않는다.
/// 서버(server/src/exec.rs)의 link_opts 와 같은 모양
pub fn ssh_opts(public: &str, via: &str) -> Vec<String> {
    let exe = exe().map(|p| p.display().to_string()).unwrap_or_else(|| "claudy-link".into());
    let mut c = format!("\"{}\" dial {public}", exe.replace('%', "%%"));
    if !via.is_empty() {
        c.push_str(&format!(" \"{}\"", via.replace('%', "%%")));
    }
    let mut a = Vec::new();
    for o in ["StrictHostKeyChecking=no", "UserKnownHostsFile=/dev/null", "GlobalKnownHostsFile=/dev/null", "LogLevel=ERROR", &format!("ProxyCommand={c}")] {
        a.push("-o".to_string());
        a.push(o.to_string());
    }
    a
}

/// 공개 키와 PC 이름은 ProxyCommand 에 들어간다. 셸이 다르게 읽을 글자가 있으면 쓰지 않는다
pub fn plain_words(public: &str, via: &str) -> bool {
    !public.is_empty()
        && public.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        && !via.starts_with('-')
        && via.chars().all(|c| c.is_alphanumeric() || " .-_()".contains(c))
}

/// 승인한 PC 와 그 PC 를 거쳐 갈 수 있는 PC 를 목록에 올린다. 새로 올린 것이 있으면 true
/// 한 번 올린 것은 적어 두어, 사용자가 목록에서 지우면 다시 올리지 않는다
pub fn add_hosts(devices: &Value, hosts: &mut Vec<Host>, seen: &mut Vec<String>) -> bool {
    let mut changed = false;
    let mut put = |public: &str, via: &str, name: &str, windows: bool, claude: &str| {
        let id = if via.is_empty() { public.to_string() } else { format!("{public}/{via}") };
        if seen.contains(&id) || !plain_words(public, via) {
            return;
        }
        seen.push(id);
        changed = true;
        let taken = |n: &str| hosts.iter().any(|h| h.name.trim().eq_ignore_ascii_case(n));
        let mut name = name.trim().to_string();
        if hosts.iter().any(|h| h.link() == Some((public, via))) || name.is_empty() || (!via.is_empty() && taken(&name)) {
            // 거쳐 가는 PC 가 이 PC 에 이미 등록되어 있으면 그것을 쓴다
            return;
        }
        if taken(&name) {
            name = (2..).map(|n| format!("{name} {n}")).find(|n| !taken(n)).unwrap_or_default();
        }
        let mut extra = toml::Table::new();
        extra.insert("link".into(), toml::Value::String(public.into()));
        if !via.is_empty() {
            extra.insert("link_via".into(), toml::Value::String(via.into()));
        }
        extra.insert("synced".into(), toml::Value::Boolean(true));
        hosts.push(Host { name, kind: "ssh".into(), host: "claudy-link".into(), user: "claudy".into(), shell: if windows { "powershell".into() } else { String::new() }, claude: claude.into(), extra, ..Default::default() });
    };
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    for d in devices.as_array().into_iter().flatten().filter(|d| d["trusted"] == true && d["pc"].is_object()) {
        let (public, pc) = (s(&d["public"]), &d["pc"]);
        put(&public, "", &s(&d["name"]), pc["windows"] == true, &s(&pc["claude"]));
        for v in pc["pcs"].as_array().into_iter().flatten() {
            put(&public, &s(&v["name"]), &s(&v["name"]), v["windows"] == true, &s(&v["claude"]));
        }
    }
    changed
}

/// 비동기화 리스트에 둔 휴대폰. 이 파일이 있으면 두 리스트로 나누는 일을 마친 것이다
pub fn phones_file(data: &Path) -> PathBuf {
    dir(data).join("phones.json")
}

pub fn phones(data: &Path) -> Vec<Value> {
    std::fs::read_to_string(phones_file(data)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_phones(data: &Path, l: &[Value]) -> Result<(), String> {
    std::fs::write(phones_file(data), json!(l).to_string()).map_err(|e| format!("저장하지 못했습니다: {e}"))
}

/// 한 목록이던 이전 판에서 올라오면 지금 목록을 모두 비동기화 리스트로 두고, 보이던 이름을 이 PC 의 별명으로 굳힌다. 한 번만 한다
pub fn split(data: &Path, devices: &Value, hosts: &mut [Host], seen: &[String], machines: &Value) -> bool {
    let l = devices.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if l.is_empty() || phones_file(data).exists() {
        return false;
    }
    let mut kept = Vec::new();
    if !seen.is_empty() {
        let st = status(data);
        kept = l.iter().filter(|d| d["offers"].as_array().is_some_and(|o| o.iter().any(|x| x == "phone" || x == "mobile"))).map(|d| json!({"public": d["public"], "name": d["name"]})).collect();
        for h in hosts.iter_mut().filter(|h| h.alias().is_empty()) {
            let own = h.link().filter(|k| k.1.is_empty()).map(|k| k.0.to_string()).or_else(|| (h.kind == "local").then(|| st["public"].as_str().unwrap_or("").to_string()));
            let pc = machines[&h.name]["machine"].as_str().map(|m| format!("pc:{}", m.to_lowercase()));
            let name = own.iter().chain(pc.iter()).find_map(|k| st["aliases"][k].as_str()).map(String::from);
            if let Some(n) = name {
                h.set_alias(&n);
            }
        }
    }
    save_phones(data, &kept).is_ok()
}

pub fn seen_hosts(data: &Path) -> Vec<String> {
    std::fs::read_to_string(dir(data).join("added.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_seen(data: &Path, seen: &[String]) {
    let _ = std::fs::write(dir(data).join("added.json"), json!(seen).to_string());
}

/// 명령줄을 한 번 실행한다. 표준 입력으로 줄 값(보안 값)은 인자에 싣지 않는다
fn cli(args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    let exe = exe().ok_or("claudy-link 실행 파일이 없습니다. Claudy 를 다시 설치하세요")?;
    let mut c = command(&exe);
    c.args(args).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("claudy-link 를 실행하지 못했습니다: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
        let _ = pipe.write_all(b"\n");
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("claudy-link: ").to_string();
        Err(if err.is_empty() { "claudy-link 가 실패했습니다".into() } else { err })
    }
}

/// 실행기 프로세스. 설정 앱이 떠 있는 동안 유지한다
#[derive(Clone, Default)]
pub struct Agent(Arc<Mutex<Option<Child>>>, Arc<Mutex<Again>>);

/// 죽은 실행기를 다시 띄울 때. 백신이 막는 PC 에서 알림이 쏟아지지 않게 곧 죽으면 갈수록 뜸하게 띄운다
#[derive(Default)]
struct Again {
    started: Option<std::time::Instant>,
    /// 띄운 지 1분 안에 죽은 횟수
    short: u32,
}

impl Again {
    /// 죽은 것을 본 뒤 지금 다시 띄워도 되는지. 3초, 6초, 12초 … 로 늘어나 10분에서 멈춘다
    fn due(&self, now: std::time::Instant) -> bool {
        self.started.is_none_or(|t| now.duration_since(t).as_secs() >= (3u64 << self.short.min(8)).min(600))
    }
    fn start(&mut self, now: std::time::Instant) {
        let quick = self.started.is_some_and(|t| now.duration_since(t).as_secs() < 60 + (3u64 << self.short.min(8)).min(600));
        self.short = if quick { self.short + 1 } else { 0 };
        self.started = Some(now);
    }
}

impl Agent {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Child>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 앱이 켜져 있는 동안 되풀이해 부른다. 죽었으면 다시 띄운다
    pub fn keep(&self, data: &Path) {
        let now = std::time::Instant::now();
        let dead = !self.lock().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !dead || !enabled(data) {
            return;
        }
        let mut a = self.1.lock().unwrap_or_else(|p| p.into_inner());
        if a.due(now) {
            a.start(now);
            drop(a);
            self.apply(data);
        }
    }

    /// 로그인은 저장되어 있는데 켜짐 표시가 없으면(명령줄이나 이전 판에서 로그인) 표시를 만든다. 그러면 keep 이 실행기를 띄운다
    pub fn resume(&self, data: &Path) {
        if !enabled(data) {
            std::thread::spawn(|| cli(&["resume"], None));
        }
    }

    /// 켜 두어야 하면 띄우고(죽었으면 다시), 아니면 끈다
    pub fn apply(&self, data: &Path) {
        let mut g = self.lock();
        let alive = g.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !enabled(data) {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return;
        }
        if alive {
            return;
        }
        let Some(exe) = exe() else { return };
        let mut c = command(&exe);
        c.args(["agent", "--with-parent"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Ok(child) = c.spawn() {
            *g = Some(child);
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.lock().as_ref().map(Child::id)
    }

    pub fn stop(&self) {
        if let Some(mut c) = self.lock().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// 상태 파일을 읽는다. 실행기가 60초 넘게 갱신하지 않았으면 꺼진 것으로 본다
pub fn status(data: &Path) -> Value {
    let installed = exe().is_some();
    let mut v: Value = std::fs::read_to_string(dir(data).join("status.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let updated = v.get("updated").and_then(Value::as_u64).unwrap_or(0);
    let on = enabled(data);
    if !on {
        v["state"] = json!("로그인 안 됨");
        v["detail"] = json!("");
        v["email"] = json!("");
        v["devices"] = json!([]);
    } else if now.saturating_sub(updated) > 60 {
        v["state"] = json!("실행기 꺼짐");
    }
    // 별명은 로그인하지 않아도 이 PC 에서 쓴다
    v["aliases"] = std::fs::read_to_string(dir(data).join("aliases.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|a| a["names"].clone()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    v["refused"] = std::fs::read_to_string(dir(data).join("settings.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|s| s["refused"].clone()).filter(Value::is_array).unwrap_or_else(|| json!([]));
    let s: Value = std::fs::read_to_string(dir(data).join("settings.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for k in ["shares", "files_only"] {
        v[k] = if s[k].is_array() { s[k].clone() } else { json!([]) };
    }
    v["installed"] = json!(installed);
    v["enabled"] = json!(on);
    v["log"] = json!(tail(&dir(data).join("link.log"), 12));
    v
}

fn tail(path: &Path, n: usize) -> Vec<String> {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

fn arg(args: &Value, k: &str) -> String {
    args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// 인자로 넘길 값에 줄바꿈이나 옵션처럼 보이는 것이 섞이지 않게 한다
fn safe(v: &str) -> Result<&str, String> {
    if v.is_empty() || v.starts_with('-') || v.chars().any(|c| c.is_control()) {
        return Err("값이 올바르지 않습니다".into());
    }
    Ok(v)
}

/// link.* 명령. 호스트 목록을 고치는 link.add_host 는 api 쪽에서 처리한다
pub fn dispatch(agent: &Agent, data: &Path, cmd: &str, args: &Value) -> Result<Value, String> {
    match cmd {
        "link.status" => {
            agent.apply(data);
            Ok(status(data))
        }
        // 쓸 수 있는 로그인 서비스. 로그인 앱 등록이 끝나면 새 판 없이도 여기서 켜진다
        "link.prepare" => {
            let t = cli(&["prepare"], None)?;
            serde_json::from_str(t.trim()).map_err(|e| e.to_string())
        }
        "link.login" => {
            let provider = arg(args, "provider");
            if !matches!(provider.as_str(), "google" | "naver") {
                return Err("구글이나 네이버를 고르세요".into());
            }
            cli(&["login", &provider], None)?;
            let _ = std::fs::create_dir_all(dir(data));
            std::fs::write(enabled_file(data), b"").map_err(|e| e.to_string())?;
            agent.apply(data);
            Ok(status(data))
        }
        "link.logout" => {
            cli(&["logout"], None)?;
            let _ = std::fs::remove_file(enabled_file(data));
            agent.apply(data);
            Ok(status(data))
        }
        "link.alias" => {
            let name = arg(args, "name");
            if name.chars().any(|c| c.is_control()) {
                return Err("별명에 쓸 수 없는 글자가 있습니다".into());
            }
            let keys: Vec<&str> = args["keys"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            for k in &keys {
                safe(k)?;
            }
            let mut a = vec!["alias", name.as_str()];
            a.extend(&keys);
            cli(&a, None)?;
            Ok(status(data))
        }
        "link.approve" | "link.remove" | "link.forget" => {
            let key = arg(args, "key");
            cli(&[&cmd[5..], safe(&key)?], None)?;
            Ok(status(data))
        }
        "link.admit" => {
            let key = arg(args, "key");
            cli(&["admit", safe(&key)?, if args["on"] == true { "on" } else { "off" }], None)?;
            Ok(status(data))
        }
        "link.files_only" => {
            let key = arg(args, "key");
            cli(&["files-only", safe(&key)?, if args["on"] == true { "on" } else { "off" }], None)?;
            Ok(status(data))
        }
        // 파일전송으로 열 폴더. mode 는 ro, rw, off
        "link.share" => {
            let (path, mode) = (arg(args, "path"), arg(args, "mode"));
            cli(&["share", safe(&path)?, safe(&mode)?], None)?;
            Ok(status(data))
        }
        "link.accept" => {
            let on = args.get("on").and_then(Value::as_bool).unwrap_or(false);
            cli(&["accept", if on { "on" } else { "off" }], None)?;
            Ok(status(data))
        }
        "link.service" => {
            let name = arg(args, "name");
            let port = args.get("port").map(|p| p.as_u64().map(|n| n.to_string()).unwrap_or_else(|| p.as_str().unwrap_or("").trim().to_string())).unwrap_or_default();
            cli(&["service", safe(&name)?, safe(&port)?], None)?;
            Ok(status(data))
        }
        "link.set" => {
            let key = arg(args, "key");
            if !matches!(key.as_str(), "relay" | "client-id" | "naver-client-id" | "name") {
                return Err("바꿀 수 없는 항목입니다".into());
            }
            let value = arg(args, "value");
            if value.starts_with('-') || value.chars().any(|c| c.is_control()) {
                return Err("값이 올바르지 않습니다".into());
            }
            cli(&["set", &key, &value], None)?;
            Ok(status(data))
        }
        "link.secret" => {
            let provider = arg(args, "provider");
            if !matches!(provider.as_str(), "google" | "naver") {
                return Err("구글이나 네이버를 고르세요".into());
            }
            cli(&["set-client-secret", &provider], Some(&arg(args, "value")))?;
            Ok(json!({"saved": true}))
        }
        "link.rdp" => {
            // 승인한 기기의 원격 데스크톱 통로(이 PC 의 127.0.0.1 포트)로 Windows 원격 데스크톱 연결을 연다
            let st = status(data);
            let public = arg(args, "public");
            let dev = st["devices"].as_array().and_then(|a| a.iter().find(|d| d["public"] == public.as_str())).ok_or("기기를 찾을 수 없습니다")?;
            if dev["trusted"] != true {
                return Err("끊은 기기입니다. 「다시 연결」을 먼저 누르세요".into());
            }
            let port = dev["ports"]["rdp"].as_u64().ok_or("이 기기로 가는 원격 화면 통로가 없습니다")?;
            if !cfg!(windows) {
                // mstsc 가 없는 컴퓨터에서는 함께 넣은 창 프로그램(IronRDP)으로 연다. 계정과 암호는 명령줄에 남지 않게 환경 변수로만 준다
                let exe = crate::bundle::find("claudy-rdp", None).ok_or_else(|| format!("원격 데스크톱 프로그램으로 127.0.0.1:{port} 에 연결하세요"))?;
                let (user, pw) = (arg(args, "user"), arg(args, "password"));
                if user.is_empty() || pw.is_empty() {
                    return Ok(json!({"ask": true}));
                }
                let mut c = Command::new(exe);
                c.env("RDP_HOSTNAME", format!("127.0.0.1:{port}")).env("RDP_USERNAME", user).env("RDP_PASSWORD", pw);
                let mut p = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("원격 데스크톱 연결을 열지 못했습니다: {e}"))?;
                std::thread::spawn(move || p.wait());
                return Ok(json!({"opened": true, "port": port}));
            }
            Command::new("mstsc.exe").arg(format!("/v:127.0.0.1:{port}")).spawn().map_err(|e| format!("원격 데스크톱 연결을 열지 못했습니다: {e}"))?;
            Ok(json!({"opened": true, "port": port}))
        }
        "link.reset" => {
            cli(&["reset-device"], None)?;
            Ok(status(data))
        }
        other => Err(format!("알 수 없는 명령입니다: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_without_login_is_closed() {
        let d = std::env::temp_dir().join(format!("claudy-mgr-link-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir(&d));
        std::fs::write(dir(&d).join("status.json"), r#"{"state":"연결됨","email":"x","devices":[{"name":"a"}],"updated":1}"#).unwrap();
        let v = status(&d);
        assert_eq!(v["state"], "로그인 안 됨");
        assert_eq!(v["devices"].as_array().unwrap().len(), 0);
        assert_eq!(v["enabled"], false);
        std::fs::write(enabled_file(&d), b"").unwrap();
        assert_eq!(status(&d)["state"], "실행기 꺼짐");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn approved_pcs_are_listed_once() {
        let dev = json!([
            {"public": "AAA", "name": "사무실 PC", "trusted": true, "pc": {"windows": true, "claude": "C:/c.exe", "pcs": [{"name": "서버", "windows": false}, {"name": "winpc"}, {"name": "x\"; rm"}]}},
            {"public": "BBB", "name": "휴대폰", "trusted": true},
            {"public": "CCC", "name": "모름", "trusted": false, "pc": {}},
        ]);
        let mut hosts = vec![Host::this_pc(), Host { name: "WinPC".into(), kind: "ssh".into(), ..Default::default() }, Host { name: "사무실 PC".into(), ..Default::default() }];
        let mut seen = Vec::new();
        assert!(add_hosts(&dev, &mut hosts, &mut seen));
        assert_eq!(hosts[3..].iter().map(|h| (h.name.as_str(), h.link().unwrap())).collect::<Vec<_>>(), [("사무실 PC 2", ("AAA", "")), ("서버", ("AAA", "서버"))]);
        assert!(hosts[3].remote_windows() && hosts[3].field_errors().is_empty());
        let o = crate::proc::route_opts(&hosts[4]);
        assert!(o.last().unwrap().ends_with(" dial AAA \"서버\""), "{o:?}");
        assert_eq!(crate::routes::value(&hosts, &json!({}), &json!({})).as_array().unwrap().iter().filter(|r| r["name"] == "서버").count(), 0, "거쳐 온 PC 를 다시 나눠 주지 않는다");
        // 지운 뒤에는 다시 올리지 않는다
        hosts.truncate(1);
        assert!(!add_hosts(&dev, &mut hosts, &mut seen));
        assert_eq!(hosts.len(), 1);
    }

    #[test]
    fn old_list_becomes_the_unsynced_list_once() {
        let d = std::env::temp_dir().join(format!("claudy-split-{}", std::process::id()));
        std::fs::create_dir_all(dir(&d)).unwrap();
        std::fs::write(enabled_file(&d), "").unwrap();
        std::fs::write(dir(&d).join("aliases.json"), r#"{"names":{"AAA":"회사","pc:srv":"서버"}}"#).unwrap();
        let dev = json!([{"public":"AAA","name":"회사","offers":["shell"],"trusted":true,"pc":{}}, {"public":"PPP","name":"폰","offers":["phone"],"trusted":true}, {"public":"NNN","name":"새 PC","offers":["shell"],"trusted":true,"pc":{}}]);
        let mut a = Host { name: "OFFICE".into(), kind: "ssh".into(), ..Default::default() };
        a.extra.insert("link".into(), "AAA".into());
        let mut hosts = vec![Host::this_pc(), a, Host { name: "web".into(), kind: "ssh".into(), ..Default::default() }];
        let mut seen = vec!["AAA".to_string()];
        assert!(!split(&d, &json!([]), &mut hosts, &seen, &json!({})), "로그인 전에는 나누지 않는다");
        assert!(split(&d, &dev, &mut hosts, &seen, &json!({"web": {"machine": "SRV"}})));
        assert_eq!(hosts.iter().map(|h| (h.alias(), h.synced())).collect::<Vec<_>>(), [("", false), ("회사", false), ("서버", false)]);
        assert_eq!(phones(&d), [json!({"public": "PPP", "name": "폰"})]);
        assert!(add_hosts(&dev, &mut hosts, &mut seen));
        assert!(hosts.len() == 4 && hosts[3].synced(), "뒤에 들어온 장치는 동기화 리스트다");
        assert!(!split(&d, &dev, &mut hosts, &seen, &json!({})));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_blocked_agent_is_not_restarted_in_a_storm() {
        let t0 = std::time::Instant::now();
        let at = |s: u64| t0 + std::time::Duration::from_secs(s);
        let (mut a, mut n) = (Again::default(), 0);
        // 띄우자마자 죽는 채로 한 시간
        for s in (0..3600).step_by(3) {
            if a.due(at(s)) {
                a.start(at(s));
                n += 1;
            }
        }
        assert!((8..=16).contains(&n), "{n}");
        // 오래 잘 돌다 죽으면 바로 다시 띄운다
        assert!(a.due(at(9000)));
        a.start(at(9000));
        assert_eq!(a.short, 0);
    }

    #[test]
    fn option_like_values_are_rejected() {
        assert!(safe("--dir").is_err());
        assert!(safe("a\nb").is_err());
        assert!(safe("").is_err());
        assert_eq!(safe("123456").unwrap(), "123456");
    }
}
