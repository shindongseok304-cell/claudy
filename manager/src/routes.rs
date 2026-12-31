//! 같은 계정의 승인한 기기가 이 PC 를 거쳐 갈 수 있는 PC 목록(link/routes.json).
//! 접속 정보와 열쇠의 경로는 이 PC 안에만 있고, 기기에는 이름만 보낸다. 실제 접속은 claudy-link 가 이 PC 의 ssh 로 한다.

use std::path::Path;

use serde_json::{Value, json};

use crate::model::Host;
use crate::terminal;

/// 통로만 여는 계정이라 사람이 들어갈 일이 없는 PC
fn only_passes(h: &Host, hosts: &[Host]) -> bool {
    matches!(h.user.trim(), "claudy-jump" | "claudy-tunnel") && (h.user.trim() == "claudy-tunnel" || hosts.iter().any(|x| x.jump.trim() == h.name.trim()))
}

pub fn value(hosts: &[Host], cfg: &Value, machines: &Value) -> Value {
    let mut l = Vec::new();
    for h in hosts.iter().filter(|h| !only_passes(h, hosts) && h.link().is_none()) {
        let h = h.clone().with_jump(hosts);
        let ssh = h.kind.trim() == "ssh";
        // 설정이 덜 된 PC 는 넣지 않는다
        if ssh && !h.field_errors().is_empty() {
            continue;
        }
        l.push(json!({
            "name": h.name.trim(),
            "local": !ssh,
            "machine": machines[h.name.trim()]["machine"].as_str().unwrap_or(""),
            "windows": if ssh { h.remote_windows() } else { cfg!(windows) },
            "args": if ssh { crate::files::conn_args(&h, &terminal::opts_for(cfg, &h.name), "-p") } else { Vec::new() },
            "shell": if ssh { terminal::startup_command(&h) } else { String::new() },
            "claude": terminal::claude_remote(&h),
            "bin": if ssh { h.claude.trim().to_string() } else { crate::proc::resolve_local(if h.claude.trim().is_empty() { "claude" } else { h.claude.trim() }) },
            "before": if ssh && !h.remote_windows() { terminal::startup_lines(&h).join(" &&\n") } else { String::new() },
        }));
    }
    json!(l)
}

pub fn write(dir: &Path, hosts: &[Host]) {
    let p = crate::link::dir(dir).join("routes.json");
    let text = value(hosts, &terminal::load(dir), &crate::api::machines(dir)).to_string();
    if std::fs::read_to_string(&p).is_ok_and(|t| t == text) {
        return;
    }
    let _ = std::fs::create_dir_all(crate::link::dir(dir));
    let t = p.with_extension("tmp");
    if std::fs::write(&t, text).is_ok() {
        let _ = std::fs::rename(&t, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_reachable_pcs_with_their_settings() {
        let h = |name: &str, user: &str| Host { name: name.into(), kind: "ssh".into(), host: "192.0.2.1".into(), port: "2222".into(), user: user.into(), identity_file: "/k/id".into(), ..Default::default() };
        let mut far = h("far", "me");
        far.jump = "door".into();
        far.startup = "cd ~/site\n# 주석\nsource env".into();
        let v = value(&[Host::this_pc(), h("door", "claudy-jump"), far, h("", "x")], &json!({}), &json!({"far": {"machine": "FAR-1"}}));
        let l = v.as_array().unwrap();
        assert_eq!(l.iter().map(|x| x["name"].as_str().unwrap()).collect::<Vec<_>>(), ["this-pc", "far"]);
        assert!(l[0]["local"] == true && l[0]["claude"].as_str().unwrap().len() > 10);
        assert!(l[0]["machine"] == "" && l[1]["machine"] == "FAR-1");
        let a: Vec<_> = l[1]["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        assert_eq!(*a.last().unwrap(), "me@192.0.2.1");
        assert!(a.contains(&"2222") && a.iter().any(|x| x.starts_with("ProxyCommand=")));
        assert_eq!(l[1]["shell"], "cd ~/site &&\nsource env\nexec \"${SHELL:-/bin/sh}\" -l");
    }
}
