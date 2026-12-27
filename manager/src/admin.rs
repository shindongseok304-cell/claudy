//! 관리자 모드. 이 PC 에서 Claudy 가 일하는 데 필요한 권한의 상태를 한곳에 모으고, 빠진 것을 차례로 켜게 안내한다.
//! 켜면 Claudy 자신의 스위치(로그인 시 실행, 자동 업데이트, 한글 창 자동 승인)를 함께 켜고, 끄면 원래 값으로 돌린다.
//!
//! 하지 않는 일: macOS 권한 창·Windows 승인 창·Mac 암호·Claude 앱의 확인 창을 대신 누르거나 건너뛰지 않는다.
//! 위험한 명령 차단(safety.rs)도 그대로 둔다. 이 모드는 설정 화면에서만 켠다. MCP 도구와 원격 접속에는 켜는 길을 두지 않는다.

use std::path::Path;
#[cfg(any(windows, target_os = "macos"))]
use std::process::Command;

use serde_json::{Value, json};

use crate::settings::Behavior;

/// 켜기 전 값을 적어 두고 켠다. 이미 켜져 있으면 그대로 둔다
pub fn turn_on(b: &mut Behavior) {
    if b.admin_mode {
        return;
    }
    b.admin_prev = Some([b.autostart, b.auto_update, b.hwp_guard]);
    (b.autostart, b.auto_update, b.hwp_guard) = (true, true, true);
    b.admin_mode = true;
}

/// 끄고 켜기 전 값으로 돌린다
pub fn turn_off(b: &mut Behavior) {
    if !b.admin_mode {
        return;
    }
    if let Some([a, u, h]) = b.admin_prev.take() {
        (b.autostart, b.auto_update, b.hwp_guard) = (a, u, h);
    }
    b.admin_mode = false;
}

/// 켜고 끈 때를 남긴다
pub fn log(data: &Path, msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(data.join("admin.log")) {
        let _ = writeln!(f, "{} {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

/// 상태: ok(됨) | no(꺼짐) | unknown(확인할 수 없음)
fn item(id: &str, who: &str, name: &str, what: &str, state: Option<bool>) -> Value {
    json!({"id": id, "who": who, "name": name, "what": what, "state": match state { Some(true) => "ok", Some(false) => "no", None => "unknown" }})
}

pub fn value(data: &Path, b: &Behavior) -> Value {
    // 서버에게 권한을 확인해 달라고 알린다. 서버는 이 파일이 새로 바뀐 때에만 확인한다
    #[cfg(target_os = "macos")]
    let _ = std::fs::write(data.join("server_access.ask"), b"");
    let log = std::fs::read_to_string(data.join("admin.log")).unwrap_or_default();
    let lines: Vec<&str> = log.lines().collect();
    json!({
        "on": b.admin_mode,
        "items": items(data),
        "log": lines[lines.len().saturating_sub(8)..],
    })
}

/// 서버(claudy)가 스스로 확인해 적어 둔 권한. Claude 앱이 띄우므로 이 앱과 권한이 따로다. 2분 넘은 기록은 믿지 않는다
#[cfg(any(target_os = "macos", test))]
fn server_access(data: &Path, now: u64) -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(data.join("server_access.json")).ok()?).ok()?;
    let at = v["at"].as_u64()?;
    (now.saturating_sub(at) <= 120).then_some(v)
}

#[cfg(target_os = "macos")]
fn items(data: &Path) -> Vec<Value> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let s = server_access(data, now);
    let g = |k: &str| s.as_ref().and_then(|v| v[k].as_bool());
    let (screen, input) = crate::remote::mac_permits();
    vec![
        item("files", "Claude용", "전체 디스크 접근 권한", "폴더마다 뜨는 「접근하려고 합니다」 창이 사라집니다.", g("files")),
        item("input", "Claude용", input_name(), "Final Cut Pro 같은 앱을 대신 조작합니다.", g("input")),
        item("screen", "Claude용", "화면 기록", "화면과 창을 찍어 확인합니다.", g("screen")),
        item("input", "원격 접속용", input_name(), "다른 PC에서 이 Mac을 조작합니다.", Some(input)),
        item("screen", "원격 접속용", "화면 기록", "다른 PC에서 이 Mac의 화면을 봅니다.", Some(screen)),
    ]
}

#[cfg(windows)]
fn items(_: &Path) -> Vec<Value> {
    let out = |exe: &str, a: &[&str]| crate::remote::quiet(Path::new(exe)).args(a).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string());
    // 관리자 그룹의 SID. 승격하지 않은 프로그램에도 목록에는 나온다
    let admin = out("whoami", &["/groups"]).map(|t| t.contains("S-1-5-32-544"));
    let sshd = out("sc", &["query", "sshd"]).map(|t| t.contains("RUNNING"));
    vec![
        item("account", "필요한 권한", "관리자 계정", "프로그램 설치와 서비스 설정에 필요합니다.", admin),
        item("sshd", "필요한 권한", "OpenSSH 서버", "다른 PC에서 이 PC로 접속하는 통로입니다.", sshd),
    ]
}

#[cfg(not(any(windows, target_os = "macos")))]
fn items(_: &Path) -> Vec<Value> {
    let x11 = std::env::var_os("DISPLAY").is_some() && std::env::var("XDG_SESSION_TYPE").map(|v| v != "wayland").unwrap_or(true);
    vec![item("x11", "필요한 권한", "X11 세션", "다른 PC에서 이 화면을 보고 조작합니다. Wayland에서는 되지 않습니다.", Some(x11))]
}

/// 손쉬운 사용 권한이 시스템 설정에 나오는 이름. macOS 27 에서 바뀌었다
#[cfg(target_os = "macos")]
pub fn input_name() -> &'static str {
    static N: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    N.get_or_init(|| {
        let v = Command::new("/usr/bin/sw_vers").arg("-productVersion").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        input_name_for(&v)
    })
}
#[cfg(not(target_os = "macos"))]
pub fn input_name() -> &'static str {
    ""
}

#[cfg(any(target_os = "macos", test))]
fn input_name_for(version: &str) -> &'static str {
    if version.trim().split('.').next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v < 27) { "손쉬운 사용" } else { "기기 제어 및 데이터 접근" }
}

/// Claude 앱을 끄고 다시 켠다. 새 권한과 새 서버는 Claude 를 다시 켜야 쓰인다. 사용자가 설정 화면에서 확인한 뒤에만 부른다
#[cfg(target_os = "macos")]
pub fn restart_claude() -> Result<(), String> {
    restart_app(&["/Applications/Claude.app", &format!("{}/Applications/Claude.app", std::env::var("HOME").unwrap_or_default())])
}
#[cfg(not(target_os = "macos"))]
pub fn restart_claude() -> Result<(), String> {
    Err("이 PC 에서는 Claude 앱을 직접 다시 켜세요".into())
}

/// 앱의 주 프로세스에만 끝내라고 알린다(강제로 끄지 않는다). 스스로 끝나지 않으면 그대로 두고 알린다
#[cfg(target_os = "macos")]
fn restart_app(places: &[&str]) -> Result<(), String> {
    let app = places.iter().map(Path::new).find(|p| p.is_dir()).ok_or("Claude 앱을 찾지 못했습니다")?;
    let name = app.file_stem().and_then(|n| n.to_str()).unwrap_or_default();
    let exe = app.join("Contents/MacOS").join(name).display().to_string();
    let running = || -> Vec<String> {
        let out = Command::new("/bin/ps").args(["-axo", "pid=,comm="]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        out.lines().filter_map(|l| l.trim().split_once(' ')).filter(|(_, c)| c.trim() == exe).map(|(p, _)| p.to_string()).collect()
    };
    for p in running() {
        let _ = Command::new("/bin/kill").args(["-TERM", &p]).status();
    }
    for _ in 0..60 {
        if running().is_empty() {
            let st = Command::new("/usr/bin/open").arg("-g").arg(app).status().map_err(|e| e.to_string())?;
            return if st.success() { Ok(()) } else { Err("Claude 를 다시 켜지 못했습니다. 직접 켜세요".into()) };
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err("Claude 가 꺼지지 않았습니다. Claude 에서 직접 종료한 뒤 다시 켜세요".into())
}

/// 그 권한을 켜는 설정 화면을 연다. 켜는 것은 사용자가 한다
pub fn open(id: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let pane = match id {
            "files" => "Privacy_AllFiles",
            "input" => "Privacy_Accessibility",
            "screen" => "Privacy_ScreenCapture",
            _ => return Err("모르는 항목입니다".into()),
        };
        claim_bundle();
        Command::new("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).status().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let page = match id {
            "account" => "ms-settings:otherusers",
            "sshd" => "ms-settings:optionalfeatures",
            _ => return Err("모르는 항목입니다".into()),
        };
        Command::new("explorer.exe").arg(page).spawn().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = id;
        Err("이 항목은 여는 화면이 없습니다".into())
    }
}

/// macOS 는 앱 식별자로 권한을 적을 때 등록된 앱 하나를 골라 그 서명에 묶는다. 업데이트가 남긴 옛 사본이 등록돼 있으면
/// 엉뚱한 사본에 묶여, 켰는데도 권한이 없는 것으로 나온다. 이 앱을 등록하고 옛 사본의 등록만 푼다(파일은 그대로 둔다)
#[cfg(target_os = "macos")]
pub fn claim_bundle() {
    const LS: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    let Some(me) = std::env::current_exe().ok().and_then(|p| p.ancestors().find(|a| a.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)) else { return };
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else { return };
    for root in [home.join(".claudy/updates"), home.join("Claudy/_old_app"), home.join("Claudy/_old_app.noindex")] {
        for app in old_copies(&root, 4) {
            if app != me {
                let _ = Command::new(LS).arg("-u").arg(&app).output();
            }
        }
    }
    let _ = Command::new(LS).arg("-f").arg(&me).output();
}

/// 폴더 안의 Claudy.app. 앱 속으로는 들어가지 않는다
#[cfg(any(target_os = "macos", test))]
fn old_copies(root: &Path, depth: u8) -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let p = e.path();
        if e.file_name() == "Claudy.app" {
            v.push(p);
        } else if depth > 0 {
            v.extend(old_copies(&p, depth - 1));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_name_follows_the_system() {
        assert_eq!(input_name_for("27.0.1\n"), "기기 제어 및 데이터 접근");
        assert_eq!(input_name_for("15.6"), "손쉬운 사용");
    }

    /// 시험용으로 만든 앱을 띄워 두고, 꺼졌다가 새로 켜지는지 본다. 진짜 Claude 는 건드리지 않는다
    #[cfg(target_os = "macos")]
    #[test]
    fn restarts_only_that_app() {
        use std::os::unix::fs::PermissionsExt;
        let id = std::process::id();
        let name = format!("ClaudyRestartTest{id}");
        let d = std::env::temp_dir().join(format!("claudy_restart_{id}.noindex"));
        let app = d.join(format!("{name}.app"));
        let bin = app.join("Contents/MacOS").join(&name);
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(app.join("Contents/Info.plist"), format!("<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>{name}</string><key>CFBundleIdentifier</key><string>com.claudy.test{id}</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/></dict></plist>")).unwrap();
        std::fs::copy("/bin/sleep", &bin).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&bin).output();
        let mut c = Command::new(&bin).arg("60").spawn().unwrap();
        let old = c.id();
        let t = std::thread::spawn(move || c.wait());
        std::thread::sleep(std::time::Duration::from_millis(500));
        let r = restart_app(&["/없는 자리/Claude.app", app.to_str().unwrap()]);
        assert!(t.join().unwrap().unwrap().code().is_none(), "TERM 으로 끝나야 한다");
        assert!(old > 0 && r.is_ok(), "{r:?}");
        assert!(restart_app(&["/없는 자리/Claude.app"]).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn off_restores_what_was_there() {
        let mut b = Behavior::parse("hwp_guard = false\nauto_update = false").unwrap();
        turn_on(&mut b);
        assert!(b.admin_mode && b.autostart && b.auto_update && b.hwp_guard);
        // 파일에 적었다 읽어도 켜기 전 값이 남는다
        let mut c = Behavior::parse(&b.to_text().unwrap()).unwrap();
        turn_on(&mut c);
        turn_off(&mut c);
        assert_eq!((c.admin_mode, c.autostart, c.auto_update, c.hwp_guard), (false, false, false, false));
        assert!(!c.to_text().unwrap().contains("admin_prev"));
    }

    #[test]
    fn old_server_record_is_not_trusted() {
        let d = std::env::temp_dir().join(format!("claudy_admin_{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/b/Claudy.app/Claudy.app")).unwrap();
        std::fs::write(d.join("server_access.json"), r#"{"at":1000,"files":true}"#).unwrap();
        assert_eq!(server_access(&d, 1100).unwrap()["files"], true);
        assert!(server_access(&d, 1200).is_none());
        assert_eq!(old_copies(&d, 4), vec![d.join("a/b/Claudy.app")]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
