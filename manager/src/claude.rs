//! 고른 장치에 Claude Code 가 있는지 보고, 없으면 공식 설치 프로그램으로 설치한다. 휴대기기판도 같은 스크립트를 쓴다(shared/claude.*).

use serde_json::{Value, json};

use crate::model::Host;
use crate::proc::{self, Cmd};

/// 실행 파일을 따로 적었거나 접속 후 명령으로 환경을 바꾸는 장치는 여기서 본 것과 창에서 되는 것이 다를 수 있어 묻지 않는다
fn known(h: &Host) -> bool {
    matches!(h.claude.trim(), "" | "claude") && crate::terminal::startup_lines(h).is_empty()
}

fn cmd(h: &Host, install: bool) -> Cmd {
    let ssh = h.kind.trim() == "ssh";
    if h.remote_windows() || (!ssh && cfg!(windows)) {
        let s = include_str!("../../shared/claude.ps1").replace("@INSTALL@", if install { "$true" } else { "$false" });
        let line = proc::ps_remote(&s);
        return if ssh { proc::ssh_cmd(h, line) } else { Cmd { program: "powershell".into(), args: line.split(' ').skip(1).map(Into::into).collect() } };
    }
    let line = crate::terminal::login_sh(&include_str!("../../shared/claude.sh").replace("@INSTALL@", if install { "1" } else { "0" }));
    if ssh { proc::ssh_cmd(h, line) } else { Cmd { program: "/bin/sh".into(), args: vec!["-c".into(), line] } }
}

/// 있으면 true, 없으면 false, 알 수 없으면 None
fn read(out: &str) -> Option<bool> {
    out.lines().rev().find_map(|l| match l.trim() {
        "claudy-yes" => Some(true),
        "claudy-no" => Some(false),
        _ => None,
    })
}

pub fn check(h: &Host) -> Value {
    if !known(h) || proc::can_connect(h).is_err() {
        return json!({"has": null});
    }
    json!({"has": read(&proc::run(&cmd(h, false)).out)})
}

pub fn install(h: &Host) -> Result<Value, String> {
    proc::can_connect(h)?;
    let r = proc::run(&cmd(h, true));
    if read(&r.out) == Some(true) {
        return Ok(json!({"has": true}));
    }
    let said = format!("{}\n{}", r.err, r.out);
    let why = said.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("claudy-")).unwrap_or("응답이 없습니다");
    Err(format!("Claude Code를 설치하지 못했습니다. {}", why.chars().take(200).collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_answer() {
        assert_eq!(read("x\r\nclaudy-yes\r\n"), Some(true));
        assert_eq!(read("claudy-no\n"), Some(false));
        assert_eq!(read(""), None);
        let h = Host { name: "a".into(), kind: "ssh".into(), host: "h".into(), user: "u".into(), shell: "powershell".into(), ..Default::default() };
        assert!(known(&h) && cmd(&h, true).args.last().unwrap().len() < 8000, "cmd 의 줄 길이 한도");
        assert!(!known(&Host { claude: "/opt/x/claude".into(), ..h.clone() }) && !known(&Host { startup: "cd x".into(), ..h }));
    }

    /// 홈과 PATH 를 빈 곳으로 바꿔 없을 때와 있을 때를 실제로 돌려 본다
    #[cfg(unix)]
    #[test]
    fn script_sees_claude() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("claudy-has-{}", std::process::id()));
        std::fs::create_dir_all(d.join(".local/bin")).unwrap();
        let s = include_str!("../../shared/claude.sh").replace("@INSTALL@", "0").replace(":/opt/homebrew/bin:/usr/local/bin", "");
        let run = || {
            let o = std::process::Command::new("/bin/sh").args(["-c", &s]).env("HOME", &d).env("PATH", "/usr/bin:/bin").output().unwrap();
            read(&String::from_utf8_lossy(&o.stdout))
        };
        if run() == Some(false) {
            let f = d.join(".local/bin/claude");
            std::fs::write(&f, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(run(), Some(true));
        let _ = std::fs::remove_dir_all(&d);
    }
}
