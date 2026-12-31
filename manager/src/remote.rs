//! 원격 모드. 화면을 허용하고 보는 일은 GRC 를 포크한 두 프로그램(../../grc)이 한다. 설정 앱은 켜고 끄고 통로를 잇는다.
//! - 내주는 쪽: grc-host 를 127.0.0.1 에만 열어 둔다. 바깥 포트를 열지 않는다. 비밀번호는 grc-host 가 보관한다.
//! - 보는 쪽: 등록한 SSH 호스트로 통로를 만들고 grc-viewer-gui 를 띄운다. 장치 ID 와 지문은 SSH 로 읽어 고정하므로
//!   중간에서 다른 PC 로 바꿔치기할 수 없다. 비밀번호는 뷰어 창에서 묻고 설정 앱은 받지 않는다.
//! - 원격 화면을 AI 가 누르는 길은 만들지 않는다. 원격 Claude 모드는 화면과 그 PC 의 Claude Code 명령 창을 함께 연다.

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::model::Host;
use crate::terminal::HostOpts;

/// 화면을 허용하는 포트. 이 PC 안에서만 열린다
pub const PORT: u16 = 47801;
/// GRC 가 정한 무인 접속 비밀번호의 최소 길이
const MIN_PASSWORD: usize = 10;
/// 상대 PC 의 홈 폴더에서 본 상태 파일
const REMOTE_STATUS: &str = ".claudy/remote/host.json";

#[cfg(claudy_embed_grc)]
const HOST_BIN: Option<&[u8]> = Some(include_bytes!(env!("CLAUDY_GRC_HOST_EXE")));
#[cfg(not(claudy_embed_grc))]
const HOST_BIN: Option<&[u8]> = None;
#[cfg(claudy_embed_grc)]
const VIEWER_BIN: Option<&[u8]> = Some(include_bytes!(env!("CLAUDY_GRC_VIEWER_EXE")));
#[cfg(not(claudy_embed_grc))]
const VIEWER_BIN: Option<&[u8]> = None;

fn host_exe() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| crate::bundle::find("grc-host", HOST_BIN)).clone()
}
fn viewer_exe() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| crate::bundle::find("grc-viewer-gui", VIEWER_BIN)).clone()
}

/// 이 PC 의 화면을 허용할 수 없는 까닭. 허용할 수 있으면 None
fn host_blocked() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        let set = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty());
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland") || set("WAYLAND_DISPLAY") {
            return Some("Wayland 화면은 허용할 수 없습니다. X11 로 로그인하면 쓸 수 있습니다");
        }
        if !set("DISPLAY") {
            return Some("X11 화면이 없습니다");
        }
    }
    if host_exe().is_none() {
        return Some("원격 화면 프로그램이 이 판에 들어 있지 않습니다");
    }
    None
}

/// Mac 에서 화면을 읽고 조작하려면 사용자가 시스템 설정에서 허용해야 한다. (화면 기록, 손쉬운 사용)
/// 허용은 이 앱 이름으로 받는다. grc-host 는 이 앱이 띄우므로 같은 허용을 쓴다. 다른 운영체제는 언제나 된다
#[derive(Debug, Clone, Copy, PartialEq)]
struct Permits {
    screen: bool,
    input: bool,
}

fn permits(ask: bool) -> Permits {
    let all = Permits { screen: true, input: true };
    if !cfg!(target_os = "macos") {
        return all;
    }
    // 한 프로세스 안에서는 처음 물은 답이 남아 있으므로 매번 새로 띄워 묻는다. 화면이 3초마다 부르니 잠깐은 기억한다
    static LAST: Mutex<Option<(Instant, Permits)>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((t, p)) = *g {
        if !ask && (p == all && t.elapsed() < Duration::from_secs(60) || t.elapsed() < Duration::from_secs(2)) {
            return p;
        }
    }
    let p = host_exe()
        .and_then(|exe| quiet(&exe).arg(if ask { "--ask-permissions" } else { "--permissions" }).stdin(Stdio::null()).output().ok())
        .map(|o| parse_permits(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(Permits { screen: false, input: false });
    *g = Some((Instant::now(), p));
    p
}

/// 이 앱이 받은 Mac 권한. (화면 기록, 기기 제어)
#[cfg(target_os = "macos")]
pub(crate) fn mac_permits() -> (bool, bool) {
    let p = permits(false);
    (p.screen, p.input)
}

fn parse_permits(t: &str) -> Permits {
    let v: Value = serde_json::from_str(t.trim()).unwrap_or(Value::Null);
    Permits { screen: v["screen"] == true, input: v["input"] == true }
}

pub fn dir(data: &Path) -> PathBuf {
    data.join("remote")
}
fn status_file(data: &Path) -> PathBuf {
    dir(data).join("host.json")
}
fn conf_file(data: &Path) -> PathBuf {
    dir(data).join("claudy.json")
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Conf {
    on: bool,
    view_only: bool,
}

fn conf(data: &Path) -> Conf {
    let v: Value = std::fs::read_to_string(conf_file(data)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    Conf { on: b("on"), view_only: b("view_only") }
}

fn save_conf(data: &Path, c: Conf) -> Result<(), String> {
    make_dir(&dir(data))?;
    std::fs::write(conf_file(data), json!({"on": c.on, "view_only": c.view_only}).to_string()).map_err(|e| format!("설정을 저장하지 못했습니다: {e}"))
}

fn make_dir(d: &Path) -> Result<(), String> {
    std::fs::create_dir_all(d).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// 비밀번호가 저장돼 있는가. 파일은 grc-host 가 만들고 읽는다
fn has_password(data: &Path) -> bool {
    dir(data).join("unattended.key").exists()
}

fn host_args(data: &Path, port: u16, c: Conf, password_file: Option<&Path>) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = ["--bind", "127.0.0.1", "--port", &port.to_string()].iter().map(Into::into).collect();
    // 보기만이면 클립보드와 파일도 내주지 않는다. 재부팅, 소리, 녹화, 복사한 파일 가져가기는 켜지 않는다
    let policy: &[&str] = if c.view_only { &["--policy", "view", "--clipboard", "off"] } else { &["--policy", "default", "--clipboard", "both", "--allow-clipboard", "--files"] };
    a.extend(policy.iter().map(Into::into));
    a.push("--data-dir".into());
    a.push(dir(data).into());
    a.push("--status-file".into());
    a.push(status_file(data).into());
    if let Some(p) = password_file {
        a.push("--unattended-file".into());
        a.push(p.into());
    }
    a
}

pub(crate) fn quiet(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

#[cfg(not(target_os = "linux"))]
fn spawn(c: Command) -> std::io::Result<Child> {
    let mut c = c;
    let child = c.spawn()?;
    #[cfg(windows)]
    crate::tunnel::bind_to_job(&child);
    Ok(child)
}

/// 설정 앱이 갑자기 죽어도 화면을 허용하는 프로그램이 홀로 남지 않게 한다.
/// 이 신호는 자식을 띄운 스레드가 끝날 때 오므로, 끝나지 않는 스레드 하나가 모두 띄운다
#[cfg(target_os = "linux")]
fn spawn(mut c: Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    use std::sync::mpsc::{Sender, channel};
    type Job = (Command, Sender<std::io::Result<Child>>);
    static T: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let t = T.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        std::thread::spawn(move || {
            for (mut c, back) in rx {
                let _ = back.send(c.spawn());
            }
        });
        Mutex::new(tx)
    });
    let (tx, rx) = channel();
    let gone = || std::io::Error::other("프로그램을 띄우는 스레드가 없습니다");
    t.lock().unwrap_or_else(|p| p.into_inner()).send((c, tx)).map_err(|_| gone())?;
    rx.recv().map_err(|_| gone())?
}

fn end(mut c: Child) {
    let _ = c.kill();
    let _ = c.wait();
}

#[derive(Default)]
struct Inner {
    host: Option<Child>,
    error: String,
    /// 뷰어와 그 통로. (호스트 이름, 뷰어, ssh)
    views: Vec<(String, Child, Child)>,
}

#[derive(Clone, Default)]
pub struct Remote(Arc<Mutex<Inner>>);

impl Remote {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 켜 두기로 했으면 띄운다. 설정 앱이 켜질 때 부른다
    pub fn apply(&self, data: &Path) {
        let c = conf(data);
        if c.on && host_blocked().is_none() && has_password(data) {
            let r = self.start(data, PORT, c, None);
            self.lock().error = r.err().unwrap_or_default();
        }
    }

    fn stop_host(&self, data: &Path) {
        if let Some(c) = self.lock().host.take() {
            end(c);
        }
        // 강제로 끝내면 「기다리는 중」 이 남아 상대가 켜져 있는 줄 안다
        let _ = std::fs::remove_file(status_file(data));
    }

    fn start(&self, data: &Path, port: u16, c: Conf, password: Option<&str>) -> Result<(), String> {
        let exe = host_exe().ok_or("원격 화면 프로그램이 이 판에 들어 있지 않습니다")?;
        self.stop_host(data);
        make_dir(&dir(data))?;
        let secret = match password {
            Some(p) => Some(SecretFile::new(&dir(data), p)?),
            None => None,
        };
        let mut cmd = quiet(&exe);
        // Mac 과 Linux: 이 앱이 갑자기 끝나도 화면 허용이 남지 않게 한다
        cmd.env("CLAUDY_PARENT", std::process::id().to_string());
        cmd.args(host_args(data, port, c, secret.as_ref().map(|s| s.0.as_path()))).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let ok = permits(false);
        if !ok.screen || !ok.input && !c.view_only {
            return Err(format!("macOS 「시스템 설정」의 「개인정보 보호 및 보안」에서 Claudy 의 {} 권한을 켜세요", if ok.screen { "「손쉬운 사용」" } else { "「화면 기록」" }));
        }
        let mut child = spawn(cmd).map_err(|e| format!("원격 화면 프로그램을 띄우지 못했습니다: {e}"))?;
        let t0 = Instant::now();
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                return Err(last_line(&mut child).unwrap_or_else(|| "원격 화면 프로그램이 바로 끝났습니다".into()));
            }
            // 상태 파일이 생기면 비밀번호 파일을 다 읽고 포트를 연 뒤다
            if status_file(data).exists() {
                break;
            }
            if t0.elapsed() > Duration::from_secs(15) {
                end(child);
                return Err("원격 화면 프로그램이 제때 준비되지 않았습니다".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(secret);
        drain(&mut child);
        self.lock().host = Some(child);
        Ok(())
    }

    fn value(&self, data: &Path) -> Value {
        let c = conf(data);
        let mut g = self.lock();
        let alive = g.host.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        g.views.retain_mut(|(_, v, ssh)| {
            let on = matches!(v.try_wait(), Ok(None));
            if !on {
                let _ = ssh.kill();
                let _ = ssh.wait();
            }
            on
        });
        let st: Value = if alive { std::fs::read_to_string(status_file(data)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null) } else { Value::Null };
        json!({
            "blocked": host_blocked(),
            "viewer": viewer_exe().is_some(),
            "permits": if cfg!(target_os = "macos") && host_blocked().is_none() { let p = permits(false); json!({"screen": p.screen, "input": p.input, "inputName": crate::admin::input_name()}) } else { Value::Null },
            "on": c.on,
            "viewOnly": c.view_only,
            "password": has_password(data),
            "running": alive,
            "session": st.get("session").is_some_and(|s| !s.is_null()),
            "error": if c.on && !alive && g.error.is_empty() { "꺼져 있습니다. 껐다가 다시 켜세요" } else { g.error.as_str() },
            "open": g.views.iter().map(|v| v.0.clone()).collect::<Vec<_>>(),
        })
    }

    /// 화면을 허용하고 있거나 보고 있는가
    pub fn busy(&self, data: &Path) -> bool {
        let v = self.value(data);
        v["session"] == true || v["open"].as_array().is_some_and(|a| !a.is_empty())
    }

    /// 화면에서 온 설정. on, viewOnly, password 가운데 준 것만 바꾼다
    fn set(&self, data: &Path, args: &Value) -> Result<Value, String> {
        if let Some(why) = host_blocked() {
            return Err(why.into());
        }
        let mut c = conf(data);
        if let Some(v) = args.get("on").and_then(Value::as_bool) {
            c.on = v;
        }
        if let Some(v) = args.get("viewOnly").and_then(Value::as_bool) {
            c.view_only = v;
        }
        let pw = args.get("password").and_then(Value::as_str).filter(|p| !p.is_empty());
        if let Some(p) = pw {
            check_password(p)?;
        }
        if c.on && pw.is_none() && !has_password(data) {
            return Err(format!("먼저 {MIN_PASSWORD}자 이상의 비밀번호를 정하세요"));
        }
        // 비밀번호는 grc-host 만 저장할 수 있다. 꺼 둔 채로 바꾸면 잠깐 띄웠다 끈다
        if c.on || pw.is_some() {
            let r = self.start(data, PORT, c, pw);
            self.lock().error = r.as_ref().err().cloned().unwrap_or_default();
            r?;
        }
        if !c.on {
            self.stop_host(data);
        }
        save_conf(data, c)?;
        Ok(self.value(data))
    }

    /// 상대 PC 의 화면을 연다
    pub fn open(&self, data: &Path, h: &Host, o: &HostOpts) -> Result<(), String> {
        let exe = viewer_exe().ok_or("원격 화면을 보는 프로그램이 이 판에 들어 있지 않습니다")?;
        if h.kind.trim() != "ssh" {
            return Err("원격 화면은 SSH로 접속하는 PC에서 씁니다".into());
        }
        let t = read_target(h, o)?;
        let port = TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|e| format!("통로 포트를 정하지 못했습니다: {e}"))?.port();
        let mut ssh = quiet(Path::new(&crate::tunnel::ssh_program()));
        ssh.args(forward_args(h, o, port, t.port)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut ssh = spawn(ssh).map_err(|e| format!("ssh 를 실행하지 못했습니다: {e}"))?;
        let t0 = Instant::now();
        // ssh 가 포트를 잡으면 같은 자리를 열 수 없다. 접속해 보면 상대 호스트의 접속 자리를 하나 쓰므로 이렇게 본다
        while TcpListener::bind(("127.0.0.1", port)).is_ok() {
            if let Ok(Some(_)) = ssh.try_wait() {
                return Err(last_line(&mut ssh).unwrap_or_else(|| "통로를 열지 못했습니다".into()));
            }
            if t0.elapsed() > Duration::from_secs(20) {
                end(ssh);
                return Err("통로가 제때 열리지 않았습니다".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        drain(&mut ssh);
        let vdir = data.join("remote-viewer");
        make_dir(&vdir)?;
        let mut v = quiet(&exe);
        v.args(viewer_args(&h.name, &t, port)).arg("--data-dir").arg(&vdir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match spawn(v) {
            Ok(view) => {
                self.lock().views.push((h.name.clone(), view, ssh));
                self.watch(data);
                Ok(())
            }
            Err(e) => {
                end(ssh);
                Err(format!("원격 화면 창을 띄우지 못했습니다: {e}"))
            }
        }
    }

    /// 뷰어 창이 닫히면 통로도 닫는다. 연 창이 없으면 끝난다
    fn watch(&self, data: &Path) {
        let (me, data) = (self.clone(), data.to_path_buf());
        std::thread::spawn(move || {
            while me.value(&data)["open"].as_array().is_some_and(|v| !v.is_empty()) {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    pub fn stop(&self, data: &Path) {
        self.stop_host(data);
        for (_, v, ssh) in std::mem::take(&mut self.lock().views) {
            end(v);
            end(ssh);
        }
    }
}

fn check_password(p: &str) -> Result<(), String> {
    if p.chars().count() < MIN_PASSWORD {
        return Err(format!("비밀번호는 {MIN_PASSWORD}자 이상이어야 합니다"));
    }
    if p.chars().any(char::is_control) || p.trim() != p {
        return Err("비밀번호 앞뒤의 공백과 줄바꿈은 쓸 수 없습니다".into());
    }
    Ok(())
}

/// 비밀번호를 넘기는 동안만 있는 파일. 명령줄에 적으면 다른 프로그램이 볼 수 있다
struct SecretFile(PathBuf);
impl SecretFile {
    fn new(d: &Path, text: &str) -> Result<SecretFile, String> {
        use std::io::Write;
        let p = d.join(format!(".pw-{}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&p).map_err(|e| format!("비밀번호를 넘기지 못했습니다: {e}"))?;
        let s = SecretFile(p);
        f.write_all(text.as_bytes()).map_err(|e| format!("비밀번호를 넘기지 못했습니다: {e}"))?;
        Ok(s)
    }
}
impl Drop for SecretFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn last_line(c: &mut Child) -> Option<String> {
    let mut b = Vec::new();
    c.stderr.take()?.read_to_end(&mut b).ok()?;
    crate::proc::decode(&b).lines().map(str::trim).filter(|l| !l.is_empty()).last().map(str::to_string)
}

/// 오류 출력을 읽어 버린다. 읽지 않으면 관이 차서 자식이 멈춘다
fn drain(c: &mut Child) {
    if let Some(mut e) = c.stderr.take() {
        std::thread::spawn(move || std::io::copy(&mut e, &mut std::io::sink()));
    }
}

#[derive(Debug, PartialEq)]
struct Target {
    id: String,
    fingerprint: String,
    port: u16,
}

fn read_target(h: &Host, o: &HostOpts) -> Result<Target, String> {
    match crate::files::read_small(h, o, REMOTE_STATUS)? {
        Some(t) => parse_target(&t),
        None => Err(format!("「{}」 에서 화면 허용이 꺼져 있습니다. 그 PC 의 Claudy 「권한」 화면에서 켜세요", h.name)),
    }
}

/// 상대가 준 값이다. 뷰어 인자로 넘기기 전에 모양을 확인한다
fn parse_target(text: &str) -> Result<Target, String> {
    let bad = || "상대 PC 의 원격 상태를 읽지 못했습니다".to_string();
    let v: Value = serde_json::from_str(text).map_err(|_| bad())?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    if s("state") == "stopped" {
        return Err("상대 PC 의 화면 허용이 꺼져 있습니다".into());
    }
    let (id, fp) = (s("id"), s("fingerprint"));
    let listen: std::net::SocketAddr = s("listen").parse().map_err(|_| bad())?;
    // 지문은 「30A9 A785 …」 처럼 16진수 넷씩이다
    let fp_ok = fp.len() >= 24 && fp.len() <= 80 && fp.split(' ').all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_hexdigit()));
    if id.is_empty() || id.len() > 9 || !id.bytes().all(|b| b.is_ascii_digit()) || !fp_ok || listen.port() == 0 {
        return Err(bad());
    }
    Ok(Target { id: id.into(), fingerprint: fp.into(), port: listen.port() })
}

fn forward_args(h: &Host, o: &HostOpts, local: u16, remote: u16) -> Vec<String> {
    let mut a: Vec<String> = ["-N", "-T", "-o", "ExitOnForwardFailure=yes", "-L", &format!("127.0.0.1:{local}:127.0.0.1:{remote}")].iter().map(|s| s.to_string()).collect();
    a.extend(crate::files::conn_args(h, o, "-p"));
    a
}

fn viewer_args(name: &str, t: &Target, port: u16) -> Vec<String> {
    ["--id", &t.id, "--addr", &format!("127.0.0.1:{port}"), "--pin", &t.fingerprint, &format!("--brief={name}")].iter().map(|s| s.to_string()).collect()
}

pub fn dispatch(r: &Remote, data: &Path, cmd: &str, host: Option<Host>, o: HostOpts, args: &Value) -> Result<Value, String> {
    match cmd {
        "remote.status" => Ok(r.value(data)),
        "remote.set" => r.set(data, args),
        // 없는 권한을 청하고 시스템 설정의 그 화면을 연다
        "remote.permit" => {
            let pane = if args["what"] == "input" { "Privacy_Accessibility" } else { "Privacy_ScreenCapture" };
            #[cfg(target_os = "macos")]
            crate::admin::claim_bundle();
            permits(true);
            let _ = Command::new("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).status();
            Ok(r.value(data))
        }
        "remote.open" => {
            let h = host.ok_or("PC를 고르세요")?;
            r.open(data, &h, &o)?;
            Ok(r.value(data))
        }
        _ => Err(format!("알 수 없는 명령입니다: {cmd}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "30A9 A785 D903 2E60 1751 6933";
    fn status(id: &str, fp: &str, state: &str) -> String {
        json!({"id": id, "fingerprint": fp, "state": state, "listen": "127.0.0.1:47801"}).to_string()
    }

    #[test]
    fn target_is_checked() {
        assert_eq!(parse_target(&status("123456789", FP, "listening")).unwrap(), Target { id: "123456789".into(), fingerprint: FP.into(), port: 47801 });
        assert!(parse_target(&status("123456789", FP, "stopped")).unwrap_err().contains("꺼져"));
        // 뷰어 옵션으로 읽힐 값은 넘기지 않는다
        for (id, fp) in [("--password", FP), ("", FP), ("1234567890", FP), ("123", "--data-dir"), ("123", ""), ("123", "30A9"), ("123", "30A9 A785 D903 2E60 1751 --id")] {
            assert!(parse_target(&status(id, fp, "listening")).is_err(), "{id} {fp}");
        }
        assert!(parse_target("{").is_err());
    }

    #[test]
    fn host_listens_only_here_and_view_only_gives_nothing_else() {
        let j = |c| host_args(Path::new("d"), 1, c, None).iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        let full = j(Conf { on: true, view_only: false });
        assert!(full.starts_with("--bind 127.0.0.1 --port 1 --policy default"));
        let view = j(Conf { on: true, view_only: true });
        assert!(view.contains("--policy view --clipboard off") && !view.contains("--files"));
        for a in [&full, &view] {
            assert!(!a.contains("--auto-accept") && !a.contains("--unattended") && !a.contains("--allow-reboot"));
        }
    }

    #[test]
    fn permits_need_a_clear_yes() {
        assert_eq!(parse_permits("{\"screen\":true,\"input\":false}\n"), Permits { screen: true, input: false });
        assert_eq!(parse_permits(""), Permits { screen: false, input: false });
    }

    #[test]
    fn password_rules_and_file_is_removed() {
        assert!(check_password("짧은비번").is_err());
        assert!(check_password(" 0123456789").is_err());
        assert!(check_password("열 글자가 넘는 말").is_ok());
        let d = std::env::temp_dir();
        let s = SecretFile::new(&d, "x").unwrap();
        let p = s.0.clone();
        assert!(p.exists());
        drop(s);
        assert!(!p.exists());
    }

    /// 실제 sshd 와 grc-host 로 끝에서 끝까지 잇는다. CLAUDY_REMOTE_TEST=사용자@주소:포트:열쇠:원격홈 이 있을 때만 돈다.
    /// 시험 실행 파일 곁에 grc-host 와, 뷰어 창 대신 명령줄 뷰어를 부르는 grc-viewer-gui 를 둔다
    #[cfg(unix)]
    #[test]
    fn real_remote_screen() {
        let Ok(v) = std::env::var("CLAUDY_REMOTE_TEST") else { return };
        let p: Vec<&str> = v.split(':').collect();
        let (user, addr) = p[0].split_once('@').unwrap();
        let h = Host { name: "사무실 PC".into(), kind: "ssh".into(), host: addr.into(), user: user.into(), port: p[1].into(), identity_file: p[2].into(), accept_new_host_key: true, ..Default::default() };
        let (o, data, port) = (HostOpts::default(), Path::new(p[3]).join(".claudy"), 47861);
        let r = Remote::default();
        assert!(r.open(&data, &h, &o).unwrap_err().contains("꺼져 있습니다"));
        r.start(&data, port, Conf { on: true, view_only: false }, Some("시험용 비밀번호 0123")).unwrap();
        assert!(has_password(&data));
        assert!(!std::fs::read_dir(dir(&data)).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".pw-")));
        r.open(&data, &h, &o).unwrap();
        assert_eq!(r.value(&data)["open"][0], "사무실 PC");
        let (t0, mut seen) = (Instant::now(), false);
        while r.value(&data)["open"] != json!([]) && t0.elapsed() < Duration::from_secs(40) {
            seen |= r.value(&data)["session"] == true;
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(seen, "세션이 열리지 않았다");
        assert_eq!(r.value(&data)["open"], json!([]));
        r.stop(&data);
        assert!(!status_file(&data).exists());
        assert!(r.open(&data, &h, &o).unwrap_err().contains("꺼져 있습니다"));
    }

    #[test]
    fn forward_goes_to_loopback() {
        let h = Host { name: "n".into(), kind: "ssh".into(), host: "example.com".into(), user: "u".into(), port: "2222".into(), ..Default::default() };
        let a = forward_args(&h, &HostOpts::default(), 5000, 47801).join(" ");
        assert!(a.contains("-L 127.0.0.1:5000:127.0.0.1:47801") && a.contains("-p 2222") && a.contains("BatchMode=yes") && a.ends_with("u@example.com"), "{a}");
    }
}
