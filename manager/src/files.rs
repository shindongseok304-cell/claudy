//! 파일전송. 운영체제에 들어 있는 sftp(OpenSSH)를 배치 방식으로 부른다. 평문 FTP 는 쓰지 않는다.
//! - 접속 정보(열쇠, 경유 호스트, 프록시)는 호스트 등록 값을 그대로 쓴다. 비밀번호는 묻지 않는다.
//! - 받는 쪽에는 임시 이름으로 다 보낸 뒤 이름을 바꾼다. 중간에 끊겨도 반쪽 파일이 원래 이름으로 남지 않는다.
//! - 같은 이름이 있으면 먼저 알리고, 덮어쓰기를 고른 파일만 바꾼다. 같은 이름의 폴더는 합치지 않는다.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::model::Host;
use crate::terminal::HostOpts;

const LIST_SEC: u64 = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    /// d 폴더 · f 파일 · l 링크 · o 그 밖
    pub kind: char,
    pub size: u64,
    pub time: String,
}

impl Entry {
    fn value(&self) -> Value {
        json!({"name": self.name, "kind": self.kind.to_string(), "size": self.size, "time": self.time})
    }
}

/// sftp 배치 명령의 인자. 큰따옴표 안에서는 역슬래시와 큰따옴표만 막으면 되고 *, ? 도 글자 그대로 쓰인다
fn q(s: &str) -> Result<String, String> {
    if s.is_empty() || s.chars().any(char::is_control) {
        return Err("경로에 쓸 수 없는 글자가 있습니다".into());
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// 목록에서 고른 이름 하나. 다른 폴더로 빠져나가는 이름은 받지 않는다
fn name_ok(n: &str) -> Result<&str, String> {
    if n.is_empty() || n == "." || n == ".." || n.contains('/') || n.chars().any(char::is_control) || (cfg!(windows) && n.contains(['\\', ':'])) {
        return Err(format!("쓸 수 없는 이름입니다: {n}"));
    }
    Ok(n)
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

fn local_arg(p: &Path) -> String {
    let s = p.display().to_string();
    if cfg!(windows) { s.replace('\\', "/") } else { s }
}

pub fn sftp_args(h: &Host, o: &HostOpts) -> Vec<String> {
    let mut a = vec!["-b".to_string(), "-".into()];
    a.extend(conn_args(h, o, "-P"));
    a
}

/// 묻지 않고 접속하는 공통 인자와 접속 대상. 포트 옵션은 sftp 가 -P, ssh 가 -p 다
pub(crate) fn conn_args(h: &Host, o: &HostOpts, port: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15"].iter().map(|s| s.to_string()).collect();
    a.extend(crate::proc::route_opts(h));
    if h.jump_via.is_none() && !o.proxy_type.is_empty() {
        a.push("-o".into());
        a.push(crate::terminal::proxy_command(&o.proxy_type, &o.proxy, cfg!(windows)));
    }
    if h.accept_new_host_key {
        a.push("-o".into());
        a.push("StrictHostKeyChecking=accept-new".into());
    }
    if o.compress {
        a.push("-C".into());
    }
    if !h.port.trim().is_empty() {
        a.push(port.into());
        a.push(h.port.trim().into());
    }
    if !h.identity_file.trim().is_empty() {
        a.push("-i".into());
        a.push(h.identity_file.trim().into());
    }
    a.push(format!("{}@{}", h.user.trim(), h.host.trim()));
    a
}

/// sftp 의 오류 문구를 한 줄로
fn reason(err: &str) -> String {
    let l = err.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Connected to") && !l.starts_with("Connection closed") && !l.starts_with("Warning: Permanently")).last().unwrap_or("");
    if l.contains("Permission denied (") {
        return "서버가 열쇠를 받지 않았습니다. PC의 「비밀번호로 키 등록」 을 먼저 하세요".into();
    }
    if l.contains("Host key verification failed") {
        return "처음 접속하는 서버입니다. 「PC」의 그 PC 화면에서 「SSH 키」를 열어 호스트 키를 먼저 등록하세요".into();
    }
    if l.is_empty() { "sftp 가 실패했습니다".into() } else { l.to_string() }
}

fn sftp(h: &Host, o: &HostOpts, batch: &str, limit: Option<u64>, cancel: Option<&AtomicBool>) -> Result<String, String> {
    crate::proc::can_connect(h)?;
    if h.kind.trim() != "ssh" {
        return Err("파일전송은 SSH로 접속하는 PC에서 씁니다".into());
    }
    let mut c = Command::new("sftp");
    c.args(sftp_args(h, o)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // 한글 파일 이름이 그대로 나오게 한다. 앱으로 띄우면 로캘이 비어 있다
    c.env("LC_ALL", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut child = c.spawn().map_err(|e| format!("sftp 를 실행하지 못했습니다: {e}"))?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(batch.as_bytes());
    }
    let grab = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            b
        })
    };
    let out = grab(Box::new(child.stdout.take().ok_or("출력을 읽지 못했습니다")?));
    let err = grab(Box::new(child.stderr.take().ok_or("출력을 읽지 못했습니다")?));
    let t0 = Instant::now();
    let mut stopped = "";
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            stopped = "취소했습니다";
        } else if limit.is_some_and(|l| t0.elapsed() > Duration::from_secs(l)) {
            stopped = "서버가 제때 답하지 않았습니다";
        }
        if !stopped.is_empty() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(stopped.into());
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let out = crate::proc::decode(&out.join().unwrap_or_default());
    let err = crate::proc::decode(&err.join().unwrap_or_default());
    if status.success() { Ok(out) } else { Err(reason(&err)) }
}

/// 작은 글 파일 하나를 읽는다. 없으면 None. 경로는 접속한 사용자의 홈에서 본다
pub(crate) fn read_small(h: &Host, o: &HostOpts, path: &str) -> Result<Option<String>, String> {
    let tmp = std::env::temp_dir().join(format!("claudy-read-{}", tag()));
    let r = sftp(h, o, &format!("get {} {}\n", q(path)?, q(&local_arg(&tmp))?), Some(LIST_SEC), None);
    let text = std::fs::read_to_string(&tmp).ok();
    let _ = std::fs::remove_file(&tmp);
    match r {
        Ok(_) => Ok(text.filter(|t| t.len() < 65536)),
        Err(e) if e.contains("not found") || e.contains("No such file") => Ok(None),
        Err(e) => Err(e),
    }
}

/// `ls -lan` 한 줄. 권한 링크수 uid gid 크기 월 일 시각 이름
fn parse_line(l: &str) -> Option<Entry> {
    let kind = match l.chars().next()? {
        'd' => 'd',
        '-' => 'f',
        'l' => 'l',
        'b' | 'c' | 'p' | 's' => 'o',
        _ => return None,
    };
    let mut rest = l;
    let mut t = Vec::with_capacity(8);
    for _ in 0..8 {
        rest = rest.trim_start_matches(' ');
        let i = rest.find(' ')?;
        t.push(&rest[..i]);
        rest = &rest[i..];
    }
    if t[0].len() < 10 {
        return None;
    }
    let name = rest.strip_prefix(' ')?.trim_end_matches('\r');
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(Entry { name: name.to_string(), kind, size: t[4].parse().ok()?, time: format!("{} {} {}", t[5], t[6], t[7]) })
}

fn sort(v: &mut [Entry]) {
    v.sort_by_key(|e| (e.kind != 'd', e.name.to_lowercase()));
}

/// 원격 폴더 목록. 경로를 비우면 접속한 사용자의 홈
pub fn remote_list(h: &Host, o: &HostOpts, path: &str) -> Result<(String, Vec<Entry>), String> {
    let mut b = String::new();
    if !path.trim().is_empty() {
        b.push_str(&format!("cd {}\n", q(path.trim())?));
    }
    b.push_str("pwd\nls -lan\n");
    let out = sftp(h, o, &b, Some(LIST_SEC), None)?;
    let dir = out.lines().find_map(|l| l.trim_end().strip_prefix("Remote working directory: ")).ok_or("원격 폴더를 읽지 못했습니다")?.to_string();
    let mut v: Vec<Entry> = out.lines().filter_map(parse_line).collect();
    sort(&mut v);
    Ok((dir, v))
}

fn local_path(path: &str) -> PathBuf {
    if path.trim().is_empty() { crate::paths::home_dir() } else { PathBuf::from(path.trim()) }
}

pub fn local_list(path: &str) -> Result<(String, Vec<Entry>), String> {
    let p = local_path(path);
    let mut v = Vec::new();
    for e in std::fs::read_dir(&p).map_err(|e| format!("폴더를 열지 못했습니다: {e}"))?.flatten() {
        // 링크는 가리키는 것의 종류로 본다
        let Ok(m) = std::fs::metadata(e.path()).or_else(|_| e.metadata()) else { continue };
        let time = m.modified().map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        v.push(Entry { name: e.file_name().to_string_lossy().into_owned(), kind: if m.is_dir() { 'd' } else if m.is_file() { 'f' } else { 'o' }, size: m.len(), time });
    }
    sort(&mut v);
    Ok((p.display().to_string(), v))
}

#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Default)]
struct Job {
    running: bool,
    up: bool,
    host: String,
    items: Vec<Value>,
    cancel: Arc<AtomicBool>,
}

fn job() -> &'static Mutex<Job> {
    static J: OnceLock<Mutex<Job>> = OnceLock::new();
    J.get_or_init(Default::default)
}
fn lock() -> std::sync::MutexGuard<'static, Job> {
    job().lock().unwrap_or_else(|p| p.into_inner())
}

fn tag() -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}-{:x}", std::process::id(), n as u64)
}

/// 받는 폴더에 이미 있는 이름. (이름, 폴더끼리이거나 종류가 달라 바꿀 수 없음)
pub fn conflicts(items: &[Item], there: &[Entry]) -> Vec<(String, bool)> {
    items.iter().filter_map(|i| there.iter().find(|e| e.name == i.name).map(|e| (i.name.clone(), i.dir || e.kind == 'd'))).collect()
}

fn send(h: &Host, o: &HostOpts, local: &Path, remote: &str, it: &Item, replace: bool, cancel: &AtomicBool) -> Result<(), String> {
    let id = tag();
    let part = join(remote, &format!(".{}.{id}.claudy-part", it.name));
    let old = join(remote, &format!(".{}.{id}.claudy-old", it.name));
    let dst = join(remote, &it.name);
    let put = format!("put {}{} {}\n", if it.dir { "-r " } else { "" }, q(&local_arg(&local.join(&it.name)))?, q(&part)?);
    if let Err(e) = sftp(h, o, &put, None, Some(cancel)) {
        let left = !it.dir && sftp(h, o, &format!("rm {}\n", q(&part)?), Some(LIST_SEC), None).is_ok();
        return Err(if left { e } else { format!("{e}. 서버에 임시 이름 「{}」 이 남았을 수 있습니다", part.rsplit('/').next().unwrap_or("")) });
    }
    let (d, p, l) = (q(&dst)?, q(&part)?, q(&old)?);
    if !replace {
        // 확인한 뒤에 같은 이름이 생겼으면 덮어쓰지 않는다
        let (_, now) = remote_list(h, o, remote)?;
        if now.iter().any(|e| e.name == it.name) {
            return Err(format!("보내는 동안 같은 이름이 생겼습니다. 보낸 것은 「{}」 에 있습니다", part.rsplit('/').next().unwrap_or("")));
        }
        return sftp(h, o, &format!("rename {p} {d}\n"), Some(LIST_SEC), None).map(|_| ());
    }
    // 옛 파일을 옆으로 옮기고 새 파일에 이름을 준다. 실패하면 옛 파일을 되돌린다
    if let Err(e) = sftp(h, o, &format!("rename {d} {l}\nrename {p} {d}\n"), Some(LIST_SEC), None) {
        let _ = sftp(h, o, &format!("-rename {l} {d}\n-rm {p}\n"), Some(LIST_SEC), None);
        return Err(format!("서버의 파일을 바꾸지 못했습니다: {e}"));
    }
    let _ = sftp(h, o, &format!("-rm {l}\n"), Some(LIST_SEC), None);
    Ok(())
}

fn receive(h: &Host, o: &HostOpts, local: &Path, remote: &str, it: &Item, replace: bool, cancel: &AtomicBool, part: &Path) -> Result<(), String> {
    let dst = local.join(&it.name);
    let get = format!("get {}{} {}\n", if it.dir { "-r " } else { "" }, q(&join(remote, &it.name))?, q(&local_arg(part))?);
    let drop_part = || if it.dir { std::fs::remove_dir_all(part) } else { std::fs::remove_file(part) };
    if let Err(e) = sftp(h, o, &get, None, Some(cancel)) {
        let _ = drop_part();
        return Err(e);
    }
    if std::fs::symlink_metadata(part).is_err() {
        return Err("서버가 보통 파일이 아니라고 답해 받지 못했습니다".into());
    }
    if std::fs::symlink_metadata(&dst).is_ok() {
        if !replace {
            return Err(format!("받는 동안 같은 이름이 생겼습니다. 받은 것은 「{}」 에 있습니다", part.display()));
        }
        let old = local.join(format!(".{}.{}.claudy-old", it.name, tag()));
        std::fs::rename(&dst, &old).map_err(|e| format!("이 PC 의 파일을 바꾸지 못했습니다: {e}"))?;
        if let Err(e) = std::fs::rename(part, &dst) {
            let _ = std::fs::rename(&old, &dst);
            let _ = drop_part();
            return Err(format!("이 PC 의 파일을 바꾸지 못했습니다: {e}"));
        }
        let _ = std::fs::remove_file(&old);
        return Ok(());
    }
    std::fs::rename(part, &dst).map_err(|e| format!("이름을 바꾸지 못했습니다: {e}"))
}

/// 전송을 시작한다. 같은 이름이 있고 덮어쓰기를 고르지 않았으면 시작하지 않고 이름을 돌려준다
pub fn start(h: Host, o: HostOpts, up: bool, local: &str, remote: &str, items: Vec<Item>, replace: bool) -> Result<Value, String> {
    if items.is_empty() {
        return Err("보낼 파일을 고르세요".into());
    }
    for i in &items {
        name_ok(&i.name)?;
    }
    if !remote.starts_with('/') {
        return Err("원격 폴더를 먼저 여세요".into());
    }
    let lp = local_path(local);
    let there = if up { remote_list(&h, &o, remote)?.1 } else { local_list(local)?.1 };
    let c = conflicts(&items, &there);
    if let Some((n, _)) = c.iter().find(|c| c.1) {
        return Err(format!("받는 쪽에 「{n}」 이 이미 있습니다. 폴더는 합치거나 덮어쓰지 않으니 이름을 바꾼 뒤 다시 하세요"));
    }
    if !c.is_empty() && !replace {
        return Ok(json!({"started": false, "conflicts": c.iter().map(|x| x.0.clone()).collect::<Vec<_>>()}));
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut j = lock();
        if j.running {
            return Err("앞의 전송이 끝난 뒤에 시작하세요".into());
        }
        *j = Job {
            running: true,
            up,
            host: h.name.clone(),
            items: items.iter().map(|i| json!({"name": i.name, "dir": i.dir, "size": i.size, "state": "wait", "detail": ""})).collect(),
            cancel: cancel.clone(),
        };
    }
    let remote = remote.to_string();
    std::thread::spawn(move || {
        for (n, it) in items.iter().enumerate() {
            let set = |state: &str, detail: &str| {
                let mut j = lock();
                j.items[n]["state"] = json!(state);
                j.items[n]["detail"] = json!(detail);
            };
            if cancel.load(Ordering::Relaxed) {
                set("fail", "취소했습니다");
                continue;
            }
            let rep = c.iter().any(|x| x.0 == it.name);
            let part = lp.join(format!(".{}.{}.claudy-part", it.name, tag()));
            {
                let mut j = lock();
                j.items[n]["state"] = json!("run");
                if !up && !it.dir {
                    j.items[n]["part"] = json!(part.display().to_string());
                }
            }
            let r = if up { send(&h, &o, &lp, &remote, it, rep, &cancel) } else { receive(&h, &o, &lp, &remote, it, rep, &cancel, &part) };
            match r {
                Ok(()) => set("ok", ""),
                Err(e) => set("fail", &e),
            }
        }
        lock().running = false;
    });
    Ok(json!({"started": true}))
}

pub fn running() -> bool {
    lock().running
}

pub fn status() -> Value {
    let j = lock();
    let items: Vec<Value> = j
        .items
        .iter()
        .map(|i| {
            let mut v = i.clone();
            if let Some(p) = i.get("part").and_then(Value::as_str) {
                if i["state"] == "run" {
                    v["done"] = json!(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
                }
                v.as_object_mut().map(|o| o.remove("part"));
            }
            v
        })
        .collect();
    json!({"running": j.running, "up": j.up, "host": j.host, "items": items})
}

pub fn cancel() {
    lock().cancel.store(true, Ordering::Relaxed);
}

pub fn mkdir(h: &Host, o: &HostOpts, path: &str, name: &str) -> Result<(), String> {
    name_ok(name)?;
    sftp(h, o, &format!("mkdir {}\n", q(&join(path, name))?), Some(LIST_SEC), None).map(|_| ())
}

fn listing(r: (String, Vec<Entry>)) -> Value {
    json!({"path": r.0, "rows": r.1.iter().map(Entry::value).collect::<Vec<_>>()})
}

/// files.* 명령. 호스트가 필요 없는 것은 h 가 비어 있다
pub fn dispatch(cmd: &str, h: Option<Host>, o: HostOpts, args: &Value) -> Result<Value, String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let host = || h.clone().ok_or_else(|| "PC를 고르세요".to_string());
    match cmd {
        "files.local" => local_list(&s("path")).map(listing),
        "files.remote" => remote_list(&host()?, &o, &s("path")).map(listing),
        "files.mkdir" => {
            let h = host()?;
            mkdir(&h, &o, &s("path"), s("folder").trim())?;
            remote_list(&h, &o, &s("path")).map(listing)
        }
        "files.start" => {
            let items = args["items"]
                .as_array()
                .map(|a| a.iter().map(|i| Item { name: i["name"].as_str().unwrap_or("").into(), dir: i["dir"] == true, size: i["size"].as_u64().unwrap_or(0) }).collect())
                .unwrap_or_default();
            start(host()?, o, args["up"] == true, &s("local"), &s("remote"), items, args["replace"] == true)
        }
        "files.status" => Ok(status()),
        "files.cancel" => {
            cancel();
            Ok(status())
        }
        other => Err(format!("알 수 없는 명령입니다: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_with_spaces_and_korean() {
        let e = parse_line("-rw-r--r--    1 501      20           12 Dec 26 20:11 보고서 v2  최종.txt").unwrap();
        assert_eq!((e.name.as_str(), e.kind, e.size, e.time.as_str()), ("보고서 v2  최종.txt", 'f', 12, "Dec 26 20:11"));
        assert_eq!(parse_line("drwxr-xr-x    ? 0        0            4096 Jan  1  2025 a b").unwrap().kind, 'd');
        assert!(parse_line("drwxr-xr-x    2 0 0 64 Jan  1  2025 ..").is_none());
        assert!(parse_line("sftp> ls -lan").is_none());
        assert!(parse_line("Remote working directory: /home/a").is_none());
    }

    #[test]
    fn names_and_quotes_cannot_escape() {
        for n in ["..", ".", "", "a/b", "a\nrm x"] {
            assert!(name_ok(n).is_err(), "{n:?}");
        }
        assert_eq!(q("a \"b\" \\c").unwrap(), "\"a \\\"b\\\" \\\\c\"");
        assert!(q("a\nrm b").is_err());
        assert_eq!(join("/", "a"), "/a");
    }

    #[test]
    fn folders_are_never_replaced() {
        let e = |n: &str, k| Entry { name: n.into(), kind: k, size: 0, time: String::new() };
        let i = |n: &str, d| Item { name: n.into(), dir: d, size: 0 };
        let c = conflicts(&[i("a", false), i("b", true), i("c", false), i("d", false)], &[e("a", 'f'), e("b", 'd'), e("c", 'd')]);
        assert_eq!(c, vec![("a".into(), false), ("b".into(), true), ("c".into(), true)]);
    }

    #[test]
    fn args_use_capital_port_and_route() {
        let h = Host { name: "a".into(), kind: "ssh".into(), host: "h".into(), user: "u".into(), port: "2200".into(), identity_file: "/k y".into(), ..Default::default() };
        let a = sftp_args(&h, &HostOpts::default());
        assert!(a.windows(2).any(|w| w == ["-P", "2200"]) && a.windows(2).any(|w| w == ["-i", "/k y"]));
        assert_eq!(a.last().unwrap(), "u@h");
    }

    /// 실제 서버로 왕복한다. CLAUDY_SFTP_TEST=사용자@주소:포트:열쇠파일:원격폴더 가 있을 때만 돈다
    #[test]
    fn real_round_trip() {
        let Ok(v) = std::env::var("CLAUDY_SFTP_TEST") else { return };
        let p: Vec<&str> = v.split(':').collect();
        let (user, addr) = p[0].split_once('@').unwrap();
        let h = Host { name: "t".into(), kind: "ssh".into(), host: addr.into(), user: user.into(), port: p[1].into(), identity_file: p[2].into(), accept_new_host_key: true, ..Default::default() };
        let (o, remote) = (HostOpts::default(), p[3]);
        let base = std::env::temp_dir().join(format!("claudy-files-{}", tag()));
        let (a, b) = (base.join("보내기"), base.join("받기"));
        std::fs::create_dir_all(a.join("폴더 하나/안쪽")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let file = "한글 *이름* [1] \"따옴표\".txt";
        std::fs::write(a.join(file), b"one").unwrap();
        std::fs::write(a.join("폴더 하나/안쪽/x.bin"), vec![7u8; 300_000]).unwrap();
        let wait = || {
            let t = Instant::now();
            while status()["running"] == true && t.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(50));
            }
            status()
        };
        let all_ok = |s: Value| assert!(s["items"].as_array().unwrap().iter().all(|i| i["state"] == "ok"), "{s}");
        let its = || vec![Item { name: file.into(), dir: false, size: 3 }, Item { name: "폴더 하나".into(), dir: true, size: 0 }];
        let (ap, bp) = (a.display().to_string(), b.display().to_string());
        assert_eq!(start(h.clone(), o.clone(), true, &ap, remote, its(), false).unwrap()["started"], true);
        all_ok(wait());
        let (dir, rows) = remote_list(&h, &o, remote).unwrap();
        assert!(dir.ends_with(remote.trim_end_matches('/')), "{dir}");
        assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.kind)).collect::<Vec<_>>(), vec![("폴더 하나", 'd'), (file, 'f')]);
        // 같은 이름은 알리고, 폴더는 거절하고, 고르면 바꾼다
        std::fs::write(a.join(file), b"second").unwrap();
        let one = || vec![Item { name: file.into(), dir: false, size: 6 }];
        assert_eq!(start(h.clone(), o.clone(), true, &ap, remote, one(), false).unwrap()["conflicts"][0], file);
        assert!(start(h.clone(), o.clone(), true, &ap, remote, its(), true).is_err());
        start(h.clone(), o.clone(), true, &ap, remote, one(), true).unwrap();
        all_ok(wait());
        start(h.clone(), o.clone(), false, &bp, remote, its(), false).unwrap();
        all_ok(wait());
        assert_eq!(std::fs::read(b.join(file)).unwrap(), b"second");
        assert_eq!(std::fs::read(b.join("폴더 하나/안쪽/x.bin")).unwrap().len(), 300_000);
        std::fs::write(b.join(file), b"mine").unwrap();
        start(h.clone(), o.clone(), false, &bp, remote, one(), true).unwrap();
        all_ok(wait());
        assert_eq!(std::fs::read(b.join(file)).unwrap(), b"second");
        // 없는 파일은 실패로 끝나고 임시 파일이 남지 않는다
        start(h.clone(), o.clone(), false, &bp, remote, vec![Item { name: "없음".into(), dir: false, size: 0 }], false).unwrap();
        assert_eq!(wait()["items"][0]["state"], "fail");
        assert_eq!(std::fs::read_dir(&b).unwrap().count(), 2);
        assert_eq!(remote_list(&h, &o, remote).unwrap().1.len(), 2);
        mkdir(&h, &o, remote, "새 폴더").unwrap();
        assert!(remote_list(&h, &o, &join(remote, "새 폴더")).unwrap().1.is_empty());
        assert!(remote_list(&h, &o, "/없는/폴더").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
