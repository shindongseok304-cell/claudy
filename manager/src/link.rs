//! 기기 연결(구글·네이버 로그인, 같은 계정 기기끼리 주소 없이 통로). 실제 일은 곁에 있는 claudy-link 실행 파일이 한다.
//! 설정 앱은 실행기를 띄워 두고, 상태 파일을 읽어 화면에 보이며, 화면의 지시를 명령줄로 전한다.
//! 로그인하지 않으면 실행기를 띄우지 않는다. 그때 Claudy 는 지금까지처럼 SSH 접속 도구로만 동작한다.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// claudy-link 실행 파일. 설정 앱과 같은 폴더에서 찾는다
pub fn exe() -> Option<PathBuf> {
    let name = if cfg!(windows) { "claudy-link.exe" } else { "claudy-link" };
    let p = std::env::current_exe().ok()?.parent()?.join(name);
    if p.exists() { Some(p) } else { unpacked() }
}

/// Windows 판은 설정 앱 안에 claudy-link 를 담아 배포한다. 이전 판의 갱신기도 설정 앱 하나만 바꾸면 되기 때문이다.
/// 내용으로 이름을 지어 <데이터 폴더>/bin 에 풀어 쓰므로, 실행 중인 이전 파일을 건드리지 않는다
#[cfg(claudy_embed_link)]
fn unpacked() -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    static P: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        const BIN: &[u8] = include_bytes!(env!("CLAUDY_LINK_EXE"));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        BIN.hash(&mut h);
        let dir = crate::paths::home_dir().join(".claudy").join("bin");
        let p = dir.join(format!("claudy-link-{:016x}.exe", h.finish()));
        if std::fs::read(&p).is_ok_and(|b| b == BIN) {
            return Some(p);
        }
        std::fs::create_dir_all(&dir).ok()?;
        let t = dir.join(format!("claudy-link-{}.tmp", std::process::id()));
        std::fs::write(&t, BIN).ok()?;
        std::fs::rename(&t, &p).ok()?;
        Some(p)
    })
    .clone()
}
#[cfg(not(claudy_embed_link))]
fn unpacked() -> Option<PathBuf> {
    None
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
pub struct Agent(Arc<Mutex<Option<Child>>>);

impl Agent {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Child>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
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
        "link.approve" | "link.remove" | "link.forget" => {
            let key = arg(args, "key");
            cli(&[&cmd[5..], safe(&key)?], None)?;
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
                return Err("먼저 기기를 승인하세요".into());
            }
            let port = dev["ports"]["rdp"].as_u64().ok_or("이 기기로 가는 원격 화면 통로가 없습니다")?;
            if !cfg!(windows) {
                return Err(format!("이 운영체제에서는 원격 데스크톱 프로그램으로 127.0.0.1:{port} 에 직접 연결하세요"));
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
    fn option_like_values_are_rejected() {
        assert!(safe("--dir").is_err());
        assert!(safe("a\nb").is_err());
        assert!(safe("").is_err());
        assert_eq!(safe("123456").unwrap(), "123456");
    }
}
