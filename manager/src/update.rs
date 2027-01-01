//! 업데이트. genealogypost 에 올린 판 목록을 보고 새 판을 알리고, 설치 파일을 받아 서버와 설정 앱을 바꾼다.
//! - 새 판이 있는지는 판 목록(FEED_URL)만 보고 정한다. 글이 올라가기 전에 알리지 않으려는 것이다
//! - 설치 파일은 GitHub 릴리스에서 받는다. 판 목록의 서명이 맞고 크기와 SHA-256 이 목록과 같을 때만 푼다. 홈페이지와 GitHub 가 함께 뚫려도 서명 열쇠 없이는 설치되지 않는다
//! - 원격 화면, 터널, 기기 연결, 파일 전송을 쓰는 동안에는 자동으로 설치하지 않는다
//! - 설정 앱 자신이 바뀌므로 교체는 따로 띄운 스크립트가 한다. 새 판이 켜지지 않으면 스크립트가 이전 판으로 되돌린다

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api::Shared;

#[path = "../../shared/sign.rs"]
mod sign;

pub const REPO: &str = "shindongseok304-cell/claudy";
pub const FEED_URL: &str = "https://genealogypost.com/wp-content/uploads/claudy/updates.json";
/// 판마다 달라진 점. 인터넷이 안 될 때도 보이도록 함께 담는다
const BUILT_IN: &str = include_str!("../../packaging/updates.json");
#[cfg(windows)]
const UPDATER: &str = include_str!("../../server/res/win_update.ps1");
#[cfg(target_os = "macos")]
const UPDATER: &str = include_str!("../res/update_mac.sh");
#[cfg(not(any(windows, target_os = "macos")))]
const UPDATER: &str = include_str!("../res/update_linux.sh");

const MAX_FEED: usize = 1024 * 1024;
const MAX_FILE: u64 = 300 * 1024 * 1024;
const CHECK_EVERY: u64 = 30 * 60;
/// 사용자가 설정 앱을 만진 뒤 이만큼 지나야 자동으로 설치한다
const IDLE: u64 = 120;
/// 자동 설치가 실패한 판은 이만큼 지나서 한 번만 더 해 본다
const RETRY: u64 = 6 * 3600;
const MAX_TRIES: u64 = 2;
/// 설치를 시작하고 이만큼 지나도 판이 그대로면 실패로 본다
const GIVE_UP: u64 = 5 * 60;

/// 판 번호 형식 확인(0.1.49 처럼 숫자와 점만)
pub fn valid_version(v: &str) -> bool {
    let p: Vec<&str> = v.split('.').collect();
    p.len() == 3 && p.iter().all(|x| !x.is_empty() && x.len() <= 4 && x.chars().all(|c| c.is_ascii_digit()))
}

/// 이 컴퓨터가 받을 파일의 뒷이름
pub fn platform() -> &'static str {
    if cfg!(windows) {
        "Windows.zip"
    } else if cfg!(target_os = "macos") {
        "Mac.zip"
    } else if cfg!(target_arch = "aarch64") {
        "Linux_arm64.tar.gz"
    } else {
        "Linux_x86_64.tar.gz"
    }
}

fn file_url(ver: &str) -> String {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("CLAUDY_TEST_FILES") {
        return format!("{base}/Claudy_v{ver}_{}", platform());
    }
    format!("https://github.com/{REPO}/releases/download/v{ver}/Claudy_v{ver}_{}", platform())
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub notes: Vec<String>,
    /// 이 컴퓨터용 설치 파일. 목록에 없으면 이 컴퓨터에는 내지 않은 판이다
    pub file: Option<FileInfo>,
}

fn key(v: &str) -> Vec<u64> {
    v.split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

/// 판 목록을 읽는다. 새 판이 앞에 온다. 모양이 틀린 항목은 버린다
pub fn parse_feed(raw: &[u8], platform: &str) -> Result<Vec<Release>, String> {
    signed_feed(raw, platform, &sign::KEY)
}

fn signed_feed(raw: &[u8], platform: &str, signer: &[u8; 32]) -> Result<Vec<Release>, String> {
    let bad = || "판 목록을 읽지 못했습니다".to_string();
    if raw.len() > MAX_FEED {
        return Err(bad());
    }
    let v: Value = serde_json::from_slice(raw).map_err(|_| bad())?;
    if v["schema"] != 1 {
        return Err(bad());
    }
    let cut = |s: &str, n: usize| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    let mut out: Vec<Release> = Vec::new();
    for r in v["releases"].as_array().ok_or_else(bad)?.iter().take(200) {
        let version = r["version"].as_str().unwrap_or("");
        if !valid_version(version) || out.iter().any(|o| o.version == version) {
            continue;
        }
        let f = &r["files"][platform];
        let sha = f["sha256"].as_str().unwrap_or("").to_ascii_lowercase();
        let size = f["size"].as_u64().unwrap_or(0);
        let ok = sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && size > 0 && size <= MAX_FILE && sign::good(signer, version, platform, f);
        out.push(Release {
            version: version.into(),
            date: cut(r["date"].as_str().unwrap_or(""), 10),
            notes: r["notes"].as_array().map(|a| a.iter().filter_map(Value::as_str).take(30).map(|s| cut(s, 400)).collect()).unwrap_or_default(),
            file: ok.then_some(FileInfo { size, sha256: sha }),
        });
    }
    out.sort_by(|a, b| key(&b.version).cmp(&key(&a.version)));
    if out.is_empty() { Err(bad()) } else { Ok(out) }
}

/// 이 컴퓨터에 설치할 수 있는 가장 새 판
fn latest(rs: &[Release]) -> Option<&Release> {
    rs.iter().find(|r| r.file.is_some())
}

/// 이 앱의 판
fn current() -> String {
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("CLAUDY_TEST_CURRENT") {
        return v;
    }
    crate::server_version().to_string()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Default)]
struct Mem {
    feed: Vec<Release>,
    checked: u64,
    error: String,
    /// 설치하고 있는 단계. 비어 있으면 하고 있지 않다
    phase: String,
    install_error: String,
}

fn mem() -> MutexGuard<'static, Mem> {
    static M: OnceLock<Mutex<Mem>> = OnceLock::new();
    M.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

static INSTALLING: AtomicBool = AtomicBool::new(false);
static LAST_USE: AtomicU64 = AtomicU64::new(0);
static VISIBLE: AtomicBool = AtomicBool::new(false);

/// 사용자가 설정 앱을 만졌다
pub fn touch() {
    LAST_USE.store(now(), Ordering::Relaxed);
}
/// 창이 보이는지. 업데이트 뒤에 창을 다시 열지 정하는 데 쓴다
pub fn set_visible(on: bool) {
    VISIBLE.store(on, Ordering::Relaxed);
}
fn idle() -> bool {
    let t = LAST_USE.load(Ordering::Relaxed);
    t == 0 || now().saturating_sub(t) >= IDLE
}

/* 껐다 켜도 남는 기록 */
fn state_file(dir: &Path) -> PathBuf {
    dir.join("update_state.json")
}
fn state(dir: &Path) -> Value {
    std::fs::read_to_string(state_file(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
}
fn save_state(dir: &Path, f: impl FnOnce(&mut Value)) {
    static L: Mutex<()> = Mutex::new(());
    let _g = L.lock().unwrap_or_else(|p| p.into_inner());
    let mut v = state(dir);
    f(&mut v);
    let t = dir.join("update_state.tmp");
    if std::fs::write(&t, v.to_string()).is_ok() {
        let _ = std::fs::rename(&t, state_file(dir));
    }
}

/// 앞서 시작한 설치가 끝났는지 본다. 바뀌었으면 어느 판에서 왔는지 남기고, 오래 지나도 그대로면 실패로 적는다
/// started 는 앱이 막 켜졌을 때다. 설치 중에 이전 판이 다시 켜졌다면 스크립트가 되돌린 것이다
fn settle(dir: &Path, started: bool) {
    let s = state(dir);
    let Some(ver) = s["pending"]["version"].as_str().map(String::from) else { return };
    let cur = current();
    if !crate::newer(&ver, &cur) {
        save_state(dir, |v| {
            v["updated"] = json!({"from": v["pending"]["from"], "to": cur, "at": now()});
            v["pending"] = Value::Null;
            v["failed"] = Value::Null;
        });
    } else if started || now().saturating_sub(s["pending"]["at"].as_u64().unwrap_or(0)) > GIVE_UP {
        save_state(dir, |v| {
            v["failed"] = json!({"version": ver, "at": now()});
            v["pending"] = Value::Null;
        });
        mem().phase.clear();
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

pub fn fetch() -> Result<(), String> {
    let raw = read_feed();
    let r = raw.and_then(|b| parse_feed(&b, platform()));
    let mut m = mem();
    m.checked = now();
    match r {
        Ok(f) => {
            m.feed = f;
            m.error.clear();
            Ok(())
        }
        Err(e) => {
            m.error = e.clone();
            Err(e)
        }
    }
}

fn read_feed() -> Result<Vec<u8>, String> {
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("CLAUDY_TEST_FEED") {
        return std::fs::read(p).map_err(|e| e.to_string());
    }
    crate::terminal::curl(&["-H", "Cache-Control: no-cache", "--max-time", "30", FEED_URL])
}

/// 새 판이 있으면 그 판
fn newer_release() -> Option<Release> {
    let m = mem();
    latest(&m.feed).filter(|r| crate::newer(&r.version, &current())).cloned()
}

/// 지금 바꾸면 끊기는 일들
pub fn busy(st: &Shared) -> Vec<&'static str> {
    let (dir, tunnel, link, remote) = {
        let s = st.lock().unwrap_or_else(|p| p.into_inner());
        (s.dd.dir.clone(), s.tunnel.clone(), s.link.clone(), s.remote.clone())
    };
    let mut why = Vec::new();
    if crate::files::running() {
        why.push("파일 전송");
    }
    if remote.busy(&dir) {
        why.push("원격 화면");
    }
    if tunnel.pid().is_some_and(loopback_in_use) {
        why.push("역방향 터널 접속");
    }
    if link.pid().is_some_and(loopback_in_use) {
        why.push("기기 연결");
    }
    why
}

/// 프로그램이 이 PC 안의 다른 프로그램과 이어져 있는지. 통로를 지나는 접속은 모두 127.0.0.1 로 이어진다.
/// 알 수 없으면 쓰는 중으로 본다
fn loopback_in_use(pid: u32) -> bool {
    let p = pid.to_string();
    let mut c = if cfg!(windows) {
        let mut c = Command::new("netstat.exe");
        c.args(["-ano", "-p", "TCP"]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/sbin/lsof");
        c.args(["-nP", "-a", "-p", &p, "-iTCP", "-sTCP:ESTABLISHED", "-Fn"]);
        c
    } else {
        let mut c = Command::new("ss");
        c.args(["-tnpH", "state", "established"]);
        c
    };
    hide(&mut c);
    match c.output() {
        Ok(o) => connected(&String::from_utf8_lossy(&o.stdout), pid),
        Err(_) => true,
    }
}

/// netstat, lsof, ss 의 출력에서 그 프로그램의 127.0.0.1 접속을 찾는다
fn connected(text: &str, pid: u32) -> bool {
    let local = |a: &str| a.starts_with("127.0.0.1:") || a.starts_with("[::1]:") || a.starts_with("[::ffff:127.0.0.1]:");
    text.lines().any(|l| {
        // lsof -Fn: n127.0.0.1:50000->127.0.0.1:22
        if let Some((_, to)) = l.strip_prefix('n').and_then(|r| r.split_once("->")) {
            return local(to);
        }
        let w: Vec<&str> = l.split_whitespace().collect();
        if w.first() == Some(&"TCP") {
            // netstat: TCP 내주소 상대주소 상태 pid. 기다리는 포트의 상대주소는 0.0.0.0:0 이다
            return w.len() >= 5 && w[w.len() - 1] == pid.to_string() && local(w[2]);
        }
        // ss: 받을양 보낼양 내주소 상대주소 users:(("ssh",pid=12,fd=3))
        w.len() >= 5 && l.contains(&format!("pid={pid},")) && local(w[3])
    })
}

fn hide(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

/// 화면에 보일 값
pub fn value(st: &Shared) -> Value {
    let (dir, auto) = {
        let s = st.lock().unwrap_or_else(|p| p.into_inner());
        (s.dd.dir.clone(), s.behavior.auto_update)
    };
    settle(&dir, false);
    let new = newer_release();
    let why = if new.is_some() { busy(st) } else { Vec::new() };
    let s = state(&dir);
    let cur = current();
    let built = parse_feed(BUILT_IN.as_bytes(), platform()).unwrap_or_default();
    let m = mem();
    let mut list = m.feed.clone();
    for b in built {
        if !list.iter().any(|r| r.version == b.version) {
            list.push(b);
        }
    }
    list.sort_by(|a, b| key(&b.version).cmp(&key(&a.version)));
    // 이 컴퓨터에 내지 않은 앞선 판은 보이지 않는다
    list.retain(|r| r.file.is_some() || !crate::newer(&r.version, &cur));
    json!({
        "current": cur,
        "latest": new.as_ref().map(|r| r.version.clone()).unwrap_or_else(|| cur.clone()),
        "newer": new.is_some(),
        "size": new.as_ref().and_then(|r| r.file.as_ref()).map(|f| f.size),
        "auto": auto,
        "busy": why,
        "phase": m.phase,
        "checked": m.checked,
        "error": m.error,
        "installError": if !m.install_error.is_empty() { m.install_error.clone() } else if s["failed"].is_object() { format!("{} 업데이트가 끝나지 않아 이전 판으로 계속합니다. 기록: {}", s["failed"]["version"].as_str().unwrap_or(""), log_file(&dir).display()) } else { String::new() },
        "skip": s["skip"].as_str().is_some_and(|k| new.as_ref().is_some_and(|r| r.version == k)),
        "updated": s["updated"],
        "releases": list.iter().map(|r| json!({"version": r.version, "date": r.date, "notes": r.notes})).collect::<Vec<_>>(),
    })
}

/// 화면이 부르는 명령
pub fn dispatch(st: &Shared, cmd: &str, args: &Value) -> Result<Value, String> {
    let dir = st.lock().unwrap_or_else(|p| p.into_inner()).dd.dir.clone();
    match cmd {
        "app.update" => {
            let _ = fetch();
        }
        "app.update_state" => {}
        "app.update_skip" => {
            let v = args["version"].as_str().unwrap_or("");
            if valid_version(v) {
                save_state(&dir, |s| s["skip"] = json!(v));
            }
        }
        "app.update_seen" => save_state(&dir, |s| {
            s["updated"] = Value::Null;
            s["failed"] = Value::Null;
        }),
        "app.update_install" => {
            let why = busy(st);
            if !why.is_empty() && args["force"] != true {
                return Ok(json!({"started": false, "busy": why}));
            }
            install(&dir, args["version"].as_str().unwrap_or("").trim(), true, std::process::id())?;
            return Ok(json!({"started": true}));
        }
        _ => return Err(format!("알 수 없는 명령입니다: {cmd}")),
    }
    Ok(value(st))
}

fn log_file(dir: &Path) -> PathBuf {
    if cfg!(windows) { home().join("Claudy").join("update.log") } else { dir.join("update.log") }
}

fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    hide(cmd);
    let o = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{what}: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("{what}: {}", crate::proc::decode(&o.stderr).trim())) }
}

/// 받은 파일이 판 목록에 적힌 것인지
pub fn verify(path: &Path, want: &FileInfo) -> Result<(), String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("받은 파일을 열지 못했습니다: {e}"))?;
    let (mut h, mut n, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
    loop {
        let k = f.read(&mut buf).map_err(|e| format!("받은 파일을 읽지 못했습니다: {e}"))?;
        if k == 0 {
            break;
        }
        n += k as u64;
        h.update(&buf[..k]);
    }
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if n == want.size && got == want.sha256 {
        Ok(())
    } else {
        Err("받은 설치 파일이 genealogypost 에 적힌 것과 달라 설치하지 않았습니다".into())
    }
}

/// 새 판을 받아 확인하고 교체를 시작한다. 교체 스크립트가 pid 의 설정 앱을 끄고 새 판을 켠다
pub fn install(dir: &Path, ver: &str, show: bool, pid: u32) -> Result<(), String> {
    if !valid_version(ver) {
        return Err("판 번호가 올바르지 않습니다".into());
    }
    let file = mem().feed.iter().find(|r| r.version == ver).and_then(|r| r.file.clone()).ok_or("판 목록에 없는 판입니다. 다시 확인해 주세요")?;
    if !crate::newer(ver, &current()) {
        return Err("지금 판보다 새 판이 아닙니다".into());
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("이미 설치하고 있습니다".into());
    }
    {
        let mut m = mem();
        m.phase = "download".into();
        m.install_error.clear();
    }
    let r = prepare(dir, ver, &file).and_then(|w| {
        mem().phase = "install".into();
        save_state(dir, |s| {
            s["pending"] = json!({"version": ver, "from": current(), "at": now()});
            s["failed"] = Value::Null;
        });
        launch(dir, &w, ver, show, pid)
    });
    if let Err(e) = &r {
        save_state(dir, |s| s["pending"] = Value::Null);
        let mut m = mem();
        m.phase.clear();
        m.install_error = e.clone();
        INSTALLING.store(false, Ordering::SeqCst);
    }
    r
}

/// 받고, 대조하고, 푼다. 푼 폴더를 돌려준다
fn prepare(dir: &Path, ver: &str, file: &FileInfo) -> Result<PathBuf, String> {
    let w = dir.join("updates").join("app");
    let _ = std::fs::remove_dir_all(&w);
    let x = w.join("x");
    std::fs::create_dir_all(&x).map_err(|e| format!("받을 폴더를 만들지 못했습니다: {e}"))?;
    let pack = w.join(format!("Claudy_v{ver}_{}", platform()));
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    let https = if cfg!(debug_assertions) && std::env::var("CLAUDY_TEST_FILES").is_ok() { "=https,file" } else { "=https" };
    c.args(["-fsSL", "--proto", https, "--proto-redir", "=https", "--tlsv1.2", "--connect-timeout", "20", "--max-time", "1200", "--max-filesize", &file.size.to_string(), "-A", "Claudy", "-o"]).arg(&pack).arg(file_url(ver));
    run(&mut c, "내려받지 못했습니다")?;
    verify(&pack, file)?;
    let os = if cfg!(windows) { "Windows" } else { "Mac" };
    let base = format!("Claudy_v{ver}_{os}");
    let mcpb = format!("claudy-{ver}-{}.mcpb", os.to_lowercase());
    let un = |from: &Path, to: &Path, what: &str| {
        let mut c;
        if cfg!(target_os = "macos") {
            c = Command::new("/usr/bin/ditto");
            c.args(["-x", "-k"]).arg(from).arg(to);
        } else if cfg!(windows) {
            // 한국어가 아닌 Windows 의 tar 는 한글 파일 이름(설치방법.txt)을 읽지 못해 실패한다. .NET 의 zip 기능으로 푼다
            c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; Add-Type -AssemblyName System.IO.Compression.FileSystem; [IO.Compression.ZipFile]::ExtractToDirectory($env:CLAUDY_ZIP, $env:CLAUDY_OUT)"]);
            c.env("CLAUDY_ZIP", from).env("CLAUDY_OUT", to);
        } else {
            c = Command::new("tar");
            c.arg("-xf").arg(from).arg("-C").arg(to);
        }
        run(&mut c, what)
    };
    un(&pack, &x, "압축을 풀지 못했습니다")?;
    if cfg!(any(windows, target_os = "macos")) {
        let mc = x.join("mc");
        std::fs::create_dir_all(&mc).map_err(|e| e.to_string())?;
        un(&x.join(&base).join(&mcpb), &mc, "확장 묶음을 풀지 못했습니다")?;
    }
    Ok(x)
}

#[cfg(windows)]
fn launch(_dir: &Path, x: &Path, ver: &str, show: bool, _pid: u32) -> Result<(), String> {
    let base = x.join(format!("Claudy_v{ver}_Windows"));
    let mc = x.join("mc");
    let upd = home().join("Claudy").join("_upd");
    std::fs::create_dir_all(&upd).map_err(|e| e.to_string())?;
    for (src, name) in [(mc.join("server").join("claudy.exe"), "claudy.exe"), (mc.join("manifest.json"), "manifest.json"), (base.join("ClaudyManager.exe"), "ClaudyManager.exe")] {
        if !src.is_file() {
            return Err(format!("설치 파일에 {name} 이 없습니다"));
        }
        std::fs::copy(&src, upd.join(name)).map_err(|e| format!("{name} 을 옮기지 못했습니다: {e}"))?;
    }
    let ps1 = home().join("Claudy").join("_upd_run.ps1");
    std::fs::write(&ps1, format!("\u{feff}{UPDATER}")).map_err(|e| e.to_string())?;
    // 원격 갱신(claudy_update)에서 검증된 방식 그대로 Start-Process 로 띄운다. 설정 앱이 꺼져도 갱신기는 계속 돈다.
    // (12.09 실측: DETACHED_PROCESS 로 직접 띄운 powershell 은 갱신기 첫 줄도 쓰지 못했다)
    let inner = format!("-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"{}", ps1.display(), if show { " -Show" } else { "" });
    let cmd = format!("Start-Process powershell.exe -ArgumentList '{}' -WindowStyle Hidden", inner.replace('\'', "''"));
    run(Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd]), "갱신기를 띄우지 못했습니다")
}

#[cfg(unix)]
fn launch(dir: &Path, x: &Path, ver: &str, show: bool, pid: u32) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let sh = x.parent().unwrap_or(x).join("update.sh");
    std::fs::write(&sh, UPDATER).map_err(|e| e.to_string())?;
    let mut c = Command::new("/usr/bin/nohup");
    c.arg("/bin/bash").arg(&sh).arg(x).arg(ver).arg(pid.to_string()).arg(target()).arg(log_file(dir)).arg(if show { "1" } else { "0" });
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    c.spawn().map(|_| ()).map_err(|e| format!("설치를 시작하지 못했습니다: {e}"))
}

/// 바꿀 곳. Mac 은 지금 실행한 앱이다. 내려받은 자리에서 바로 연 앱은 읽기 전용 자리에 있어 ~/Applications 에 둔다
#[cfg(unix)]
fn target() -> PathBuf {
    if cfg!(target_os = "macos") {
        let exe = std::env::current_exe().unwrap_or_default();
        exe.ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .filter(|p| !p.to_string_lossy().contains("/AppTranslocation/") && !p.starts_with("/Volumes/Claudy"))
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home().join("Applications").join("Claudy.app"))
    } else {
        home().join(".local/share/claudy")
    }
}

fn home() -> PathBuf {
    crate::paths::home_dir()
}

/// 창 쪽에 알리는 일
pub enum Note {
    /// 새 판이 있다. popup 이면 창을 열어 권한다
    Found { version: String, popup: bool },
}

#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    Install,
    Ask,
}

/// 새 판을 보고 할 일. 자동이면 조용할 때 설치하고, 자동을 껐거나 더 해 볼 수 없으면 권한다
fn decide(auto: bool, ver: &str, s: &Value, quiet: bool, t: u64) -> Step {
    if s["pending"].is_object() {
        return Step::Nothing;
    }
    let tried = &s["tried"];
    let same = tried["version"] == ver;
    let n = if same { tried["count"].as_u64().unwrap_or(0) } else { 0 };
    if auto && n < MAX_TRIES {
        let wait = n > 0 && t.saturating_sub(tried["at"].as_u64().unwrap_or(0)) < RETRY;
        return if quiet && !wait { Step::Install } else { Step::Nothing };
    }
    if s["skip"] == ver || s["asked"] == ver { Step::Nothing } else { Step::Ask }
}

/// 설정 앱이 켜져 있는 동안 새 판을 살핀다
pub fn spawn(st: Shared, tell: impl Fn(Note) + Send + 'static) {
    crate::api::spawn_link_hosts(st.clone());
    if cfg!(debug_assertions) && std::env::var("CLAUDY_TEST_FEED").is_err() {
        return;
    }
    std::thread::spawn(move || {
        let dir = st.lock().unwrap_or_else(|p| p.into_inner()).dd.dir.clone();
        settle(&dir, true);
        let mut told = String::new();
        let mut next = 0u64;
        std::thread::sleep(Duration::from_secs(6));
        loop {
            settle(&dir, false);
            if now() >= next {
                next = now() + if fetch().is_ok() { CHECK_EVERY } else { 300 };
            }
            if let Some(r) = newer_release() {
                if told != r.version {
                    told = r.version.clone();
                    tell(Note::Found { version: r.version.clone(), popup: false });
                }
                let auto = st.lock().unwrap_or_else(|p| p.into_inner()).behavior.auto_update;
                let quiet = !INSTALLING.load(Ordering::SeqCst) && idle() && (!auto || busy(&st).is_empty());
                match decide(auto, &r.version, &state(&dir), quiet, now()) {
                    Step::Install => {
                        save_state(&dir, |s| {
                            let n = if s["tried"]["version"] == r.version.as_str() { s["tried"]["count"].as_u64().unwrap_or(0) } else { 0 };
                            s["tried"] = json!({"version": r.version, "count": n + 1, "at": now()});
                        });
                        let _ = install(&dir, &r.version, VISIBLE.load(Ordering::Relaxed), std::process::id());
                    }
                    Step::Ask => {
                        save_state(&dir, |s| s["asked"] = json!(r.version));
                        tell(Note::Found { version: r.version.clone(), popup: true });
                    }
                    Step::Nothing => {}
                }
            }
            std::thread::sleep(Duration::from_secs(if cfg!(debug_assertions) { 3 } else { 60 }));
        }
    });
}

/// 명령줄 `--install-update <판>` 이면 설치를 시작하고 true. 설정 앱 화면 없이 같은 설치를 시험·실행할 때 쓴다
pub fn cli() -> bool {
    let a: Vec<String> = std::env::args().collect();
    let Some(i) = a.iter().position(|x| x == "--install-update") else { return false };
    let ver = a.get(i + 1).map(|v| v.trim_start_matches('v').to_string()).unwrap_or_default();
    let dir = home().join(".claudy");
    let _ = std::fs::create_dir_all(&dir);
    let line = match fetch().and_then(|_| install(&dir, &ver, false, 0)) {
        Ok(()) => format!("시작 v{ver} 설치. 기록 {}", log_file(&dir).display()),
        Err(e) => format!("실패 {e}"),
    };
    let _ = std::fs::write(dir.join("update_cli.txt"), &line);
    println!("{line}");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn version_format() {
        assert!(valid_version("0.1.49"));
        for v in ["0.1", "0.1.49; rm -rf /", "v0.1.49", "../../x", ""] {
            assert!(!valid_version(v));
        }
        assert_eq!(file_url("0.1.49"), format!("https://github.com/{REPO}/releases/download/v0.1.49/Claudy_v0.1.49_{}", platform()));
    }

    #[test]
    fn feed_is_sorted_and_checked() {
        use ed25519_dalek::{Signer, SigningKey};
        let k = SigningKey::from_bytes(&[7; 32]);
        let me = k.verifying_key().to_bytes();
        let item = |ver: &str, file: &str, sha: &str| json!({"size":3,"sha256":sha,"sig":sign::hex(&k.sign(sign::message(ver, file, 3, sha).as_bytes()).to_bytes())});
        let f = json!({"schema":1,"releases":[
            {"version":"0.1.9","date":"2026-01-01","notes":["a"],"files":{"Mac.zip":item("0.1.9", "Mac.zip", SHA)}},
            {"version":"0.1.10","date":"2026-01-02","notes":["b\u{7}",3],"files":{"Mac.zip":item("0.1.10", "Mac.zip", &SHA.to_uppercase())}},
            {"version":"0.1.11","notes":[],"files":{"Windows.zip":item("0.1.11", "Windows.zip", SHA)}},
            {"version":"0.1.12","files":{"Mac.zip":item("0.1.12", "Mac.zip", "짧음")}},
            // 서명이 없거나, 옛 판의 서명을 옮겨 붙였다
            {"version":"0.1.13","files":{"Mac.zip":{"size":3,"sha256":SHA}}},
            {"version":"0.1.14","files":{"Mac.zip":item("0.1.9", "Mac.zip", SHA)}},
            {"version":"9.9.9 x","files":{}}]});
        let r = signed_feed(f.to_string().as_bytes(), "Mac.zip", &me).unwrap();
        assert_eq!(r.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.1.14", "0.1.13", "0.1.12", "0.1.11", "0.1.10", "0.1.9"]);
        // 이 컴퓨터용 파일이 바르게 적힌 판 가운데 가장 새 판
        assert_eq!(latest(&r).unwrap().version, "0.1.10");
        assert_eq!(latest(&r).unwrap().notes, ["b"]);
        assert!(latest(&parse_feed(f.to_string().as_bytes(), "Mac.zip").unwrap()).is_none(), "다른 열쇠의 서명은 받지 않는다");
        assert!(parse_feed(b"<html>", "Mac.zip").is_err());
        assert!(parse_feed(br#"{"schema":2,"releases":[]}"#, "Mac.zip").is_err());
    }

    #[test]
    fn built_in_notes_cover_this_version() {
        let r = parse_feed(BUILT_IN.as_bytes(), platform()).unwrap();
        assert_eq!(r[0].version, crate::server_version());
        assert!(r.iter().all(|r| !r.notes.is_empty() && r.date.len() == 10));
    }

    #[test]
    fn a_changed_file_is_refused() {
        let p = std::env::temp_dir().join(format!("claudy-verify-{}", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        assert!(verify(&p, &FileInfo { size: 3, sha256: SHA.into() }).is_ok());
        assert!(verify(&p, &FileInfo { size: 4, sha256: SHA.into() }).is_err());
        std::fs::write(&p, b"abd").unwrap();
        assert!(verify(&p, &FileInfo { size: 3, sha256: SHA.into() }).is_err());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn finds_connections_through_a_tunnel() {
        assert!(connected("p12\nn127.0.0.1:50000->127.0.0.1:22\n", 12));
        assert!(!connected("p12\nn10.0.0.2:50000->203.0.113.5:22\n", 12));
        let win = "  TCP    127.0.0.1:50000   127.0.0.1:22   ESTABLISHED   12\r\n  TCP    127.0.0.1:47801   0.0.0.0:0   LISTENING   13\r\n";
        assert!(connected(win, 12) && !connected(win, 13) && !connected(win, 1));
        let ss = "0 0 127.0.0.1:50000 127.0.0.1:22 users:((\"ssh\",pid=12,fd=3))\n0 0 10.0.0.2:4000 203.0.113.5:22 users:((\"ssh\",pid=13,fd=3))\n";
        assert!(connected(ss, 12) && !connected(ss, 13) && !connected(ss, 1));
    }

    #[test]
    fn real_loopback_connection_is_seen() {
        let me = std::process::id();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        assert!(loopback_in_use(me));
        drop(c);
    }

    #[test]
    fn what_to_do_with_a_new_version() {
        let none = json!({});
        assert_eq!(decide(true, "0.2.0", &none, true, 100), Step::Install);
        // 쓰는 중이면 기다리고, 자동일 때는 묻지 않는다
        assert_eq!(decide(true, "0.2.0", &none, false, 100), Step::Nothing);
        assert_eq!(decide(false, "0.2.0", &none, true, 100), Step::Ask);
        assert_eq!(decide(false, "0.2.0", &json!({"asked": "0.2.0"}), true, 100), Step::Nothing);
        assert_eq!(decide(false, "0.2.0", &json!({"skip": "0.2.0"}), true, 100), Step::Nothing);
        assert_eq!(decide(false, "0.2.1", &json!({"skip": "0.2.0", "asked": "0.2.0"}), true, 100), Step::Ask);
        // 한 번 실패하면 여섯 시간 뒤에 한 번 더, 두 번 실패하면 권하기만 한다
        let once = json!({"tried": {"version": "0.2.0", "count": 1, "at": 100}});
        assert_eq!(decide(true, "0.2.0", &once, true, 100 + RETRY - 1), Step::Nothing);
        assert_eq!(decide(true, "0.2.0", &once, true, 100 + RETRY), Step::Install);
        assert_eq!(decide(true, "0.2.1", &once, true, 101), Step::Install);
        assert_eq!(decide(true, "0.2.0", &json!({"tried": {"version": "0.2.0", "count": 2, "at": 100}}), true, 1 << 40), Step::Ask);
        assert_eq!(decide(true, "0.2.0", &json!({"pending": {"version": "0.2.0"}}), true, 100), Step::Nothing);
    }

    #[test]
    fn settling_a_finished_or_stuck_install() {
        let d = std::env::temp_dir().join(format!("claudy-settle-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cur = crate::server_version();
        save_state(&d, |s| s["pending"] = json!({"version": cur, "from": "0.0.1", "at": now()}));
        settle(&d, true);
        assert_eq!(state(&d)["updated"]["from"], "0.0.1");
        assert!(state(&d)["pending"].is_null());
        save_state(&d, |s| s["pending"] = json!({"version": "99.0.0", "from": cur, "at": now()}));
        settle(&d, false);
        assert!(state(&d)["pending"].is_object());
        save_state(&d, |s| s["pending"]["at"] = json!(1));
        settle(&d, false);
        assert_eq!(state(&d)["failed"]["version"], "99.0.0");
        save_state(&d, |s| {
            s["failed"] = Value::Null;
            s["pending"] = json!({"version": "99.0.0", "from": cur, "at": now()});
        });
        settle(&d, true);
        assert_eq!(state(&d)["failed"]["version"], "99.0.0");
        let _ = std::fs::remove_dir_all(&d);
    }
}
