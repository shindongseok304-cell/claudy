//! 파일전송. ssh 의 sftp 통로 하나로 여러 파일을 한꺼번에 주고받는다. 평문 FTP 는 쓰지 않는다.
//! - 접속 정보(열쇠, 경유 호스트, 프록시)는 호스트 등록 값을 그대로 쓴다. 비밀번호는 묻지 않는다.
//! - 받는 쪽에는 임시 이름으로 다 보낸 뒤 이름을 바꾼다. 끊기면 임시 파일을 남겨 두고 그다음부터 이어 보낸다.
//! - 연결이 끊기면 저절로 다시 붙는다. 크기와 고친 시각이 같은 파일은 이미 보낸 것으로 보고 건너뛴다.
//! - 같은 이름이 있으면 먼저 알린다. 고르면 폴더는 합치고 다른 파일은 바꾼다.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::stream::{self, FuturesOrdered, StreamExt};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::model::Host;
use crate::terminal::HostOpts;

const LIST_SEC: u64 = 40;
/// 한 번에 오가는 조각, 파일마다 답을 기다리지 않고 보내 두는 조각 수, 한꺼번에 옮기는 파일 수
const CHUNK: usize = 128 * 1024;
const AHEAD: usize = 48;
const LANES: usize = 6;
/// 이어 보낼 때 이만큼 앞에서 다시 시작한다. 끊긴 순간의 끝부분을 믿지 않는다
const BACK: u64 = 4 << 20;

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

fn rt() -> &'static tokio::runtime::Runtime {
    static R: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    R.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("실행기"))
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

/// ssh 의 오류 문구를 한 줄로
fn reason(h: &Host, err: &str) -> String {
    let l = err.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Connection closed") && !l.starts_with("Warning: Permanently")).last().unwrap_or("");
    if l.contains("subsystem request failed") && h.link().is_some() {
        return "두 장치를 직접 잇지 못해 파일을 보내지 않았습니다. 느려도 서버를 거쳐 보내려면 「권한」의 「파일전송」에서 켜세요".into();
    }
    if l.contains("Permission denied (") {
        return "서버가 열쇠를 받지 않았습니다. PC의 「비밀번호로 키 등록」 을 먼저 하세요".into();
    }
    if l.contains("Host key verification failed") {
        return "처음 접속하는 서버입니다. 「장치」의 그 PC 화면에서 「SSH 키」를 열어 호스트 키를 먼저 등록하세요".into();
    }
    if l.is_empty() { "파일 통로를 열지 못했습니다".into() } else { l.to_string() }
}

/// 끊김은 다시 붙어 이어 가고, 그 밖의 오류는 그 파일만 실패로 둔다
#[derive(Debug, Clone, PartialEq)]
enum Fail {
    Lost(String),
    File(String),
}

impl From<SftpError> for Fail {
    fn from(e: SftpError) -> Self {
        match e {
            SftpError::Status(s) if !matches!(s.status_code, StatusCode::ConnectionLost | StatusCode::NoConnection) => Fail::File(match s.status_code {
                StatusCode::PermissionDenied => "상대가 이 폴더를 허락하지 않았습니다".into(),
                StatusCode::NoSuchFile => "상대에 그 파일이나 폴더가 없습니다".into(),
                _ if s.error_message.is_empty() || s.error_message == "Failure" => "상대가 실패했다고 답했습니다(디스크가 찼거나 사용 중인 파일일 수 있습니다)".into(),
                _ => s.error_message,
            }),
            e => Fail::Lost(e.to_string()),
        }
    }
}

impl Fail {
    fn text(self) -> String {
        match self {
            Fail::Lost(e) => format!("연결이 끊겼습니다: {e}"),
            Fail::File(e) => e,
        }
    }
}

fn here(e: std::io::Error) -> Fail {
    Fail::File(format!("이 PC 의 파일을 다루지 못했습니다: {e}"))
}

struct Far {
    s: RawSftpSession,
    _p: tokio::process::Child,
}

impl std::ops::Deref for Far {
    type Target = RawSftpSession;
    fn deref(&self) -> &RawSftpSession {
        &self.s
    }
}

async fn open(h: &Host, o: &HostOpts) -> Result<Far, String> {
    crate::proc::can_connect(h)?;
    if h.kind.trim() != "ssh" {
        return Err("파일전송은 SSH로 접속하는 PC에서 씁니다".into());
    }
    let mut c = tokio::process::Command::new("ssh");
    c.arg("-s").args(conn_args(h, o, "-p")).arg("sftp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let mut p = c.spawn().map_err(|e| format!("ssh 를 실행하지 못했습니다: {e}"))?;
    let (Some(i), Some(out), Some(mut err)) = (p.stdin.take(), p.stdout.take(), p.stderr.take()) else { return Err("출력을 읽지 못했습니다".into()) };
    let say = tokio::spawn(async move {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b).await;
        b
    });
    let s = RawSftpSession::new(tokio::io::join(out, i));
    s.set_timeout(LIST_SEC);
    if let Err(e) = s.init().await {
        let timeout = matches!(e, SftpError::Timeout);
        let _ = p.start_kill();
        let b = tokio::time::timeout(Duration::from_secs(2), say).await.ok().and_then(Result::ok).unwrap_or_default();
        return Err(if timeout { "서버가 제때 답하지 않았습니다".into() } else { reason(h, &crate::proc::decode(&b)) });
    }
    // 큰 파일은 보내 둔 조각이 쌓여 답이 늦다. 끊김은 ssh 가 먼저 알아낸다
    s.set_timeout(120);
    Ok(Far { s, _p: p })
}

fn kind(a: &FileAttributes) -> char {
    let t = a.file_type();
    if t.is_dir() { 'd' } else if t.is_symlink() { 'l' } else if t.is_file() { 'f' } else { 'o' }
}

async fn rows(f: &Far, dir: &str) -> Result<Vec<(String, FileAttributes)>, Fail> {
    let d = f.opendir(dir).await?.handle;
    let mut v = Vec::new();
    let r = loop {
        match f.readdir(d.clone()).await {
            Ok(n) => v.extend(n.files.into_iter().map(|x| (String::from_utf8_lossy(x.filename.as_bytes()).into_owned(), x.attrs)).filter(|x| x.0 != "." && x.0 != "..")),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break Ok(v),
            Err(e) => break Err(e.into()),
        }
    };
    let _ = f.close(d).await;
    r
}

fn when(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string()
}

fn sort(v: &mut [Entry]) {
    v.sort_by_key(|e| (e.kind != 'd', e.name.to_lowercase()));
}

async fn list(f: &Far, path: &str) -> Result<(String, Vec<Entry>), Fail> {
    let p = f.realpath(if path.trim().is_empty() { "." } else { path.trim() }).await?;
    let dir = p.files.first().map(|n| String::from_utf8_lossy(n.filename.as_bytes()).into_owned()).ok_or_else(|| Fail::File("원격 폴더를 읽지 못했습니다".into()))?;
    let mut v: Vec<Entry> = rows(f, &dir)
        .await?
        .into_iter()
        .map(|(name, a)| Entry { name, kind: kind(&a), size: a.size.unwrap_or(0), time: a.mtime.map(|t| when(UNIX_EPOCH + Duration::from_secs(t as u64))).unwrap_or_default() })
        .collect();
    sort(&mut v);
    Ok((dir, v))
}

/// 원격 폴더 목록. 경로를 비우면 접속한 사용자의 홈
pub fn remote_list(h: &Host, o: &HostOpts, path: &str) -> Result<(String, Vec<Entry>), String> {
    rt().block_on(async { list(&open(h, o).await?, path).await.map_err(Fail::text) })
}

/// 작은 글 파일 하나를 읽는다. 없으면 None. 경로는 접속한 사용자의 홈에서 본다
pub(crate) fn read_small(h: &Host, o: &HostOpts, path: &str) -> Result<Option<String>, String> {
    rt().block_on(async {
        let f = open(h, o).await?;
        let d = match f.open(path, OpenFlags::READ, FileAttributes::empty()).await {
            Ok(d) => d.handle,
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => return Ok(None),
            Err(e) => return Err(Fail::from(e).text()),
        };
        let mut v = Vec::new();
        while v.len() < 65536 {
            match f.read(d.clone(), v.len() as u64, 32768).await {
                Ok(b) => v.extend(b.data),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
                Err(e) => return Err(Fail::from(e).text()),
            }
        }
        Ok(String::from_utf8(v).ok().filter(|t| t.len() < 65536))
    })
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
        v.push(Entry { name: e.file_name().to_string_lossy().into_owned(), kind: if m.is_dir() { 'd' } else if m.is_file() { 'f' } else { 'o' }, size: m.len(), time: m.modified().map(when).unwrap_or_default() });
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
struct Row {
    state: &'static str,
    detail: String,
    done: Arc<AtomicU64>,
    total: u64,
    files: usize,
}

#[derive(Default)]
struct Job {
    running: bool,
    up: bool,
    host: String,
    items: Vec<Item>,
    rows: Vec<Row>,
    cancel: Arc<AtomicBool>,
    /// 실제로 오간 바이트(건너뛴 것과 이어 받은 앞부분은 뺀다)
    moved: Arc<AtomicU64>,
    note: String,
    rate: f64,
    last: Option<(Instant, u64)>,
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

/// 받는 폴더에 이미 있는 이름. (이름, 한쪽만 폴더라 바꿀 수 없음)
pub fn conflicts(items: &[Item], there: &[Entry]) -> Vec<(String, bool)> {
    items.iter().filter_map(|i| there.iter().find(|e| e.name == i.name).map(|e| (i.name.clone(), i.dir != (e.kind == 'd')))).collect()
}

/// 옮길 파일 하나. from 과 to 의 원격 쪽은 / 로 쓴다
#[derive(Debug, Clone)]
struct Move {
    item: usize,
    local: PathBuf,
    remote: String,
    size: u64,
    mtime: u32,
}

/// 임시 이름. 보내는 파일의 크기와 고친 시각이 같을 때만 같은 이름이 되어 이어 받는다
fn part(name: &str, m: &Move) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(format!("{} {} {name}", m.size, m.mtime));
    format!(".{name}.{:02x}{:02x}{:02x}{:02x}.claudy-part", d[0], d[1], d[2], d[3])
}

fn secs(m: &std::fs::Metadata) -> u32 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as u32).unwrap_or(0)
}

/// 몇몇 파일 시스템은 시각을 2초 단위로 적는다
fn same(size: u64, mtime: u32, m: &Move) -> bool {
    size == m.size && mtime.abs_diff(m.mtime) <= 2
}

fn resume_at(have: u64, size: u64) -> u64 {
    if have > size { 0 } else { have.saturating_sub(BACK) }
}

struct Plan {
    moves: Vec<Move>,
    /// 받는 쪽에 만들 폴더. 바깥부터
    dirs: Vec<(PathBuf, String)>,
    /// 항목마다 옮기지 못한 것
    skip: Vec<String>,
}

/// 폴더를 펼쳐 파일 목록을 만든다. 폴더를 가리키는 링크는 끝없이 돌 수 있어 따라가지 않는다
async fn plan(f: &Far, up: bool, local: &Path, remote: &str, items: &[Item]) -> Result<Plan, Fail> {
    let mut p = Plan { moves: Vec::new(), dirs: Vec::new(), skip: vec![String::new(); items.len()] };
    for (n, it) in items.iter().enumerate() {
        let (l, r) = (local.join(&it.name), join(remote, &it.name));
        if !it.dir {
            let (size, mtime) = if up {
                let m = std::fs::metadata(&l).map_err(here)?;
                (m.len(), secs(&m))
            } else {
                match f.stat(r.as_str()).await.map_err(Fail::from) {
                    Ok(a) if kind(&a.attrs) == 'f' => (a.attrs.size.unwrap_or(0), a.attrs.mtime.unwrap_or(0)),
                    Ok(_) => {
                        p.skip[n] = "보통 파일이 아니라 받지 않았습니다".into();
                        continue;
                    }
                    Err(Fail::File(e)) => {
                        p.skip[n] = e;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            };
            p.moves.push(Move { item: n, local: l, remote: r, size, mtime });
            continue;
        }
        let mut left = vec![(l, r)];
        while let Some((l, r)) = left.pop() {
            p.dirs.push((l.clone(), r.clone()));
            let mut found = Vec::new();
            if up {
                match std::fs::read_dir(&l) {
                    Ok(d) => {
                        for e in d.flatten() {
                            let link = e.file_type().is_ok_and(|t| t.is_symlink());
                            let Some(name) = e.file_name().to_str().map(String::from) else {
                                p.skip[n] = "이름을 읽지 못한 파일은 건너뛰었습니다".into();
                                continue;
                            };
                            match std::fs::metadata(e.path()) {
                                Ok(m) if m.is_dir() && !link => found.push((name, 'd', 0, 0)),
                                Ok(m) if m.is_file() => found.push((name, 'f', m.len(), secs(&m))),
                                _ => p.skip[n] = format!("「{name}」 은 링크이거나 읽지 못해 건너뛰었습니다"),
                            }
                        }
                    }
                    Err(e) => p.skip[n] = format!("「{}」 폴더를 열지 못했습니다: {e}", l.display()),
                }
            } else {
                match rows(f, &r).await {
                    Ok(v) => {
                        for (name, mut a) in v {
                            let mut k = kind(&a);
                            if k == 'l' {
                                // 파일을 가리키는 링크만 그 내용으로 받는다
                                match f.stat(join(&r, &name)).await {
                                    Ok(x) if kind(&x.attrs) == 'f' => (k, a) = ('f', x.attrs),
                                    _ => {}
                                }
                            }
                            if name_ok(&name).is_err() || !matches!(k, 'd' | 'f') {
                                p.skip[n] = format!("「{name}」 은 이 PC 에 둘 수 없는 이름이거나 링크라 건너뛰었습니다");
                                continue;
                            }
                            found.push((name, k, a.size.unwrap_or(0), a.mtime.unwrap_or(0)));
                        }
                    }
                    Err(Fail::File(e)) => p.skip[n] = format!("「{r}」 {e}"),
                    Err(e) => return Err(e),
                }
            }
            for (name, k, size, mtime) in found {
                let (l, r) = (l.join(&name), join(&r, &name));
                if k == 'd' { left.push((l, r)) } else { p.moves.push(Move { item: n, local: l, remote: r, size, mtime }) }
            }
        }
    }
    Ok(p)
}

struct Meter {
    done: Arc<AtomicU64>,
    moved: Arc<AtomicU64>,
}

impl Meter {
    fn add(&self, n: u64) {
        self.done.fetch_add(n, Relaxed);
        self.moved.fetch_add(n, Relaxed);
    }
}

fn split(p: &str) -> (&str, &str) {
    p.rsplit_once('/').unwrap_or(("", p))
}

async fn size_of(f: &Far, p: &str) -> Result<Option<FileAttributes>, Fail> {
    match f.stat(p).await {
        Ok(a) => Ok(Some(a.attrs)),
        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(e) => Err(e.into()),
    }
}

async fn send(f: &Far, m: &Move, replace: bool, meter: &Meter) -> Result<(), Fail> {
    let old = size_of(f, &m.remote).await?;
    if let Some(a) = &old {
        if same(a.size.unwrap_or(0), a.mtime.unwrap_or(0), m) {
            meter.done.fetch_add(m.size, Relaxed);
            return Ok(());
        }
        if !replace {
            return Err(Fail::File("보내는 동안 같은 이름이 생겼습니다".into()));
        }
    }
    let (dir, name) = split(&m.remote);
    let tmp = join(dir, &part(name, m));
    let have = size_of(f, &tmp).await?.and_then(|a| a.size).unwrap_or(0);
    let mut at = resume_at(have, m.size);
    let mut src = tokio::fs::File::open(&m.local).await.map_err(here)?;
    src.seek(std::io::SeekFrom::Start(at)).await.map_err(here)?;
    let mut flags = OpenFlags::WRITE | OpenFlags::CREATE;
    if at == 0 {
        flags |= OpenFlags::TRUNCATE;
    }
    let d = f.open(tmp.as_str(), flags, FileAttributes::empty()).await?.handle;
    meter.done.fetch_add(at, Relaxed);
    let mut wait = VecDeque::new();
    let r: Result<(), Fail> = async {
        loop {
            let mut b = vec![0u8; CHUNK];
            let mut n = 0;
            while n < CHUNK {
                match src.read(&mut b[n..]).await.map_err(here)? {
                    0 => break,
                    k => n += k,
                }
            }
            if n > 0 {
                wait.push_back((n, f.write_nowait(&d, at, &b[..n])?));
                at += n as u64;
            }
            while wait.len() >= AHEAD || n < CHUNK && !wait.is_empty() {
                let (k, w) = wait.pop_front().expect("방금 봤다");
                w.await?;
                meter.add(k as u64);
            }
            if n < CHUNK {
                break;
            }
        }
        let now = tokio::fs::metadata(&m.local).await.map_err(here)?;
        if at != m.size || !same(now.len(), secs(&now), m) {
            return Err(Fail::File("보내는 동안 이 PC 의 파일이 바뀌었습니다. 다시 보내세요".into()));
        }
        let mut a = FileAttributes::empty();
        (a.atime, a.mtime) = (Some(m.mtime), Some(m.mtime));
        // 시각을 바꾸지 못하는 서버도 있다
        match f.fsetstat(d.clone(), a).await {
            Err(SftpError::Status(_)) | Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
    .await;
    let c = f.close(d).await;
    r?;
    c?;
    if size_of(f, &tmp).await?.and_then(|a| a.size) != Some(m.size) {
        return Err(Fail::File("받는 쪽에 쓰인 크기가 보낸 크기와 다릅니다".into()));
    }
    if old.is_none() {
        f.rename(tmp, m.remote.as_str()).await?;
        return Ok(());
    }
    // 옛 파일을 옆으로 옮기고 새 파일에 이름을 준다. 실패하면 옛 파일을 되돌린다
    let aside = join(dir, &format!(".{name}.{}.claudy-old", tag()));
    f.rename(m.remote.as_str(), aside.as_str()).await?;
    if let Err(e) = f.rename(tmp, m.remote.as_str()).await {
        let _ = f.rename(aside, m.remote.as_str()).await;
        return Err(e.into());
    }
    let _ = f.remove(aside).await;
    Ok(())
}

async fn receive(f: &Far, m: &Move, replace: bool, meter: &Meter) -> Result<(), Fail> {
    let old = std::fs::symlink_metadata(&m.local).ok();
    if old.is_some() {
        if std::fs::metadata(&m.local).is_ok_and(|o| o.is_file() && same(o.len(), secs(&o), m)) {
            meter.done.fetch_add(m.size, Relaxed);
            return Ok(());
        }
        if !replace {
            return Err(Fail::File("받는 동안 같은 이름이 생겼습니다".into()));
        }
    }
    let name = m.local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = m.local.with_file_name(part(&name, m));
    let mut out = tokio::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&tmp).await.map_err(here)?;
    let mut at = resume_at(out.metadata().await.map_err(here)?.len(), m.size);
    out.set_len(at).await.map_err(here)?;
    out.seek(std::io::SeekFrom::Start(at)).await.map_err(here)?;
    meter.done.fetch_add(at, Relaxed);
    let d = f.open(m.remote.as_str(), OpenFlags::READ, FileAttributes::empty()).await?.handle;
    let r: Result<(), Fail> = async {
        let mut wait = FuturesOrdered::new();
        let ask = |at: u64, n: usize| {
            let d = d.clone();
            async move {
                let mut v = f.read(d.clone(), at, n as u32).await?.data;
                // 서버가 덜 주면 나머지를 마저 묻는다
                while v.len() < n {
                    v.extend(f.read(d.clone(), at + v.len() as u64, (n - v.len()) as u32).await?.data);
                }
                Ok::<_, SftpError>(v)
            }
        };
        loop {
            while wait.len() < AHEAD && at < m.size {
                let n = (m.size - at).min(CHUNK as u64) as usize;
                wait.push_back(ask(at, n));
                at += n as u64;
            }
            let Some(v) = wait.next().await else { break };
            let v = match v {
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => return Err(Fail::File("받는 동안 상대의 파일이 바뀌었습니다. 다시 받으세요".into())),
                v => v?,
            };
            out.write_all(&v).await.map_err(here)?;
            meter.add(v.len() as u64);
        }
        out.flush().await.map_err(here)
    }
    .await;
    let _ = f.close(d).await;
    r?;
    let now = size_of(f, &m.remote).await?;
    if !now.is_some_and(|a| same(a.size.unwrap_or(0), a.mtime.unwrap_or(0), m)) {
        return Err(Fail::File("받는 동안 상대의 파일이 바뀌었습니다. 다시 받으세요".into()));
    }
    let out = out.into_std().await;
    let _ = out.set_modified(UNIX_EPOCH + Duration::from_secs(m.mtime as u64));
    drop(out);
    if old.is_none() {
        return std::fs::rename(&tmp, &m.local).map_err(here);
    }
    let aside = m.local.with_file_name(format!(".{name}.{}.claudy-old", tag()));
    std::fs::rename(&m.local, &aside).map_err(here)?;
    if let Err(e) = std::fs::rename(&tmp, &m.local) {
        let _ = std::fs::rename(&aside, &m.local);
        return Err(here(e));
    }
    let _ = std::fs::remove_file(&aside);
    Ok(())
}

async fn folders(f: &Far, up: bool, dirs: &[(PathBuf, String)]) -> Result<(), Fail> {
    for (l, r) in dirs {
        if !up {
            std::fs::create_dir_all(l).map_err(here)?;
        } else if size_of(f, r).await?.is_none() {
            f.mkdir(r.as_str(), FileAttributes::empty()).await?;
        }
    }
    Ok(())
}

/// 끝까지 옮긴다. 끊기면 다시 붙어 남은 것만 이어 간다
async fn run(h: &Host, o: &HostOpts, up: bool, local: &Path, remote: &str, items: &[Item], replace: bool) -> Result<(), String> {
    let (done, moved) = {
        let j = lock();
        (j.rows.iter().map(|r| r.done.clone()).collect::<Vec<_>>(), j.moved.clone())
    };
    let mut far = Arc::new(open(h, o).await?);
    let mut todo: Option<Vec<Move>> = None;
    let mut fail: Vec<(usize, String)> = vec![(0, String::new()); items.len()];
    let (mut tries, mut before) = (0u32, 0);
    loop {
        let step = async {
            if todo.is_none() {
                let p = plan(&far, up, local, remote, items).await?;
                folders(&far, up, &p.dirs).await?;
                let mut j = lock();
                for (n, r) in j.rows.iter_mut().enumerate() {
                    let mine = p.moves.iter().filter(|m| m.item == n);
                    (r.total, r.files, r.state) = (mine.clone().map(|m| m.size).sum(), mine.count(), "run");
                    if !p.skip[n].is_empty() {
                        fail[n] = (1, p.skip[n].clone());
                    }
                }
                todo = Some(p.moves);
            }
            let list = todo.take().unwrap_or_default();
            let mut lost = String::new();
            let mut left = Vec::new();
            let cut = AtomicBool::new(false);
            let (cut, far) = (&cut, &far);
            let mut s = stream::iter(list)
                .map(|m| {
                    let meter = Meter { done: Arc::default(), moved: moved.clone() };
                    let total = done[m.item].clone();
                    async move {
                        if cut.load(Relaxed) {
                            return (m, Err(Fail::Lost(String::new())));
                        }
                        let go = async { if up { send(far, &m, replace, &meter).await } else { receive(far, &m, replace, &meter).await } };
                        let mut go = Box::pin(go);
                        // 진행량을 항목에 옮겨 적는다. 실패하면 되돌린다
                        let mut shown = 0;
                        let r = loop {
                            let r = tokio::time::timeout(Duration::from_millis(200), &mut go).await;
                            let now = meter.done.load(Relaxed);
                            total.fetch_add(now - shown, Relaxed);
                            shown = now;
                            if let Ok(r) = r {
                                break r;
                            }
                        };
                        if r.is_err() {
                            total.fetch_sub(shown, Relaxed);
                        }
                        drop(go);
                        (m, r)
                    }
                })
                .buffer_unordered(LANES);
            while let Some((m, r)) = s.next().await {
                match r {
                    Ok(()) => {}
                    Err(Fail::Lost(e)) => {
                        cut.store(true, Relaxed);
                        if !e.is_empty() {
                            lost = e;
                        }
                        left.push(m);
                    }
                    Err(Fail::File(e)) => {
                        let name = if items[m.item].dir { format!("「{}」 ", split(&m.remote).1) } else { String::new() };
                        let x = &mut fail[m.item];
                        *x = (x.0 + 1, format!("{name}{e}"));
                    }
                }
            }
            drop(s);
            if left.is_empty() {
                return Ok(());
            }
            todo = Some(left);
            Err(Fail::Lost(lost))
        };
        let e = match step.await {
            Ok(()) => break,
            Err(Fail::File(e)) => return Err(e),
            Err(Fail::Lost(e)) => e,
        };
        let now = moved.load(Relaxed);
        if now > before {
            (tries, before) = (0, now);
        }
        lock().note = "연결이 끊겨 다시 잇는 중입니다. 이어지면 그다음부터 옮깁니다".into();
        loop {
            tries += 1;
            if tries > 20 {
                return Err(format!("연결이 끊겨 멈췄습니다. 다시 시작하면 이어서 옮깁니다: {e}"));
            }
            tokio::time::sleep(Duration::from_secs((tries as u64).min(15))).await;
            if let Ok(f) = open(h, o).await {
                far = Arc::new(f);
                break;
            }
        }
        lock().note.clear();
    }
    let mut j = lock();
    for (r, (n, e)) in j.rows.iter_mut().zip(fail) {
        r.state = if n == 0 { "ok" } else { "fail" };
        r.detail = if n > 1 { format!("{n}개를 옮기지 못했습니다. {e}") } else { e };
    }
    Ok(())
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
        return Err(format!("받는 쪽의 「{n}」 은 한쪽만 폴더라 바꿀 수 없습니다. 이름을 바꾼 뒤 다시 하세요"));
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
            rows: items.iter().map(|i| Row { state: "wait", total: i.size, ..Default::default() }).collect(),
            items: items.clone(),
            cancel: cancel.clone(),
            ..Default::default()
        };
    }
    let remote = remote.to_string();
    rt().spawn(async move {
        let stop = async {
            while !cancel.load(Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let r = tokio::select! {
            r = run(&h, &o, up, &lp, &remote, &items, replace) => r,
            _ = stop => Err("취소했습니다. 다시 시작하면 이어서 옮깁니다".into()),
        };
        let mut j = lock();
        if let Err(e) = r {
            for x in j.rows.iter_mut().filter(|x| matches!(x.state, "run" | "wait")) {
                if x.state == "run" && x.files > 0 && x.done.load(Relaxed) >= x.total {
                    x.state = "ok";
                } else {
                    (x.state, x.detail) = ("fail", e.clone());
                }
            }
        }
        j.note.clear();
        j.running = false;
    });
    Ok(json!({"started": true}))
}

pub fn running() -> bool {
    lock().running
}

pub fn status() -> Value {
    let mut j = lock();
    let (now, moved) = (Instant::now(), j.moved.load(Relaxed));
    match j.last {
        Some((t, _)) if now.duration_since(t) < Duration::from_millis(400) => {}
        Some((t, b)) => {
            let r = moved.saturating_sub(b) as f64 / now.duration_since(t).as_secs_f64();
            j.rate = if j.rate == 0.0 { r } else { j.rate * 0.6 + r * 0.4 };
            j.last = Some((now, moved));
        }
        None => j.last = Some((now, moved)),
    }
    let items: Vec<Value> = j
        .items
        .iter()
        .zip(&j.rows)
        .map(|(i, r)| json!({"name": i.name, "dir": i.dir, "size": r.total, "files": r.files, "state": r.state, "detail": r.detail, "done": r.done.load(Relaxed)}))
        .collect();
    json!({"running": j.running, "up": j.up, "host": j.host, "items": items, "rate": if j.running { j.rate as u64 } else { 0 }, "note": j.note})
}

pub fn cancel() {
    lock().cancel.store(true, Relaxed);
}

pub fn mkdir(h: &Host, o: &HostOpts, path: &str, name: &str) -> Result<(), String> {
    name_ok(name)?;
    rt().block_on(async { open(h, o).await?.mkdir(join(path, name), FileAttributes::empty()).await.map(|_| ()).map_err(|e| Fail::from(e).text()) })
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
    fn names_and_quotes_cannot_escape() {
        for n in ["..", ".", "", "a/b", "a\nrm x"] {
            assert!(name_ok(n).is_err(), "{n:?}");
        }
        assert_eq!(join("/", "a"), "/a");
    }

    #[test]
    fn a_folder_and_a_file_never_replace_each_other() {
        let e = |n: &str, k| Entry { name: n.into(), kind: k, size: 0, time: String::new() };
        let i = |n: &str, d| Item { name: n.into(), dir: d, size: 0 };
        let c = conflicts(&[i("a", false), i("b", true), i("c", false), i("d", false)], &[e("a", 'f'), e("b", 'd'), e("c", 'd')]);
        assert_eq!(c, vec![("a".into(), false), ("b".into(), false), ("c".into(), true)]);
    }

    #[test]
    fn args_use_capital_port_and_route() {
        let h = Host { name: "a".into(), kind: "ssh".into(), host: "h".into(), user: "u".into(), port: "2200".into(), identity_file: "/k y".into(), ..Default::default() };
        let a = conn_args(&h, &HostOpts::default(), "-P");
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
        // 폴더는 합친다. 같은 파일은 건너뛰고 새 파일만 간다
        std::fs::write(a.join("폴더 하나/새것"), b"new").unwrap();
        assert_eq!(start(h.clone(), o.clone(), true, &ap, remote, vec![its()[1].clone()], false).unwrap()["started"], false);
        start(h.clone(), o.clone(), true, &ap, remote, vec![its()[1].clone()], true).unwrap();
        all_ok(wait());
        assert_eq!(lock().moved.load(Relaxed), 3);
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
        // 끊긴 자리부터 잇는다. 남은 임시 파일의 뒤 4MB 는 다시 받는다
        let big: Vec<u8> = (0..30_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        for up in [true, false] {
            let name = if up { "큰 파일.bin" } else { "큰 파일 2.bin" };
            let src = if up { a.join(name) } else { PathBuf::from(remote).join(name) };
            std::fs::write(&src, &big).unwrap();
            let m = Move { item: 0, local: src.clone(), remote: String::new(), size: big.len() as u64, mtime: secs(&std::fs::metadata(&src).unwrap()) };
            let to = if up { PathBuf::from(remote) } else { b.clone() };
            std::fs::write(to.join(part(name, &m)), &big[..20_000_000]).unwrap();
            start(h.clone(), o.clone(), up, if up { &ap } else { &bp }, remote, vec![Item { name: name.into(), dir: false, size: 0 }], false).unwrap();
            all_ok(wait());
            assert!(std::fs::read(to.join(name)).unwrap() == big);
            assert_eq!(lock().moved.load(Relaxed), big.len() as u64 - 20_000_000 + BACK);
            std::fs::remove_file(PathBuf::from(remote).join(name)).unwrap();
        }
        // 보내는 도중에 연결이 끊기면 저절로 다시 붙어 끝낸다
        let huge: Vec<u8> = big.iter().copied().cycle().take(600_000_000).collect();
        std::fs::write(a.join("끊김.bin"), &huge).unwrap();
        start(h.clone(), o.clone(), true, &ap, remote, vec![Item { name: "끊김.bin".into(), dir: false, size: 0 }], false).unwrap();
        while lock().moved.load(Relaxed) < 30_000_000 {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(std::process::Command::new("pkill").args(["-9", "-f", &format!("ssh .*{}.* sftp", p[2])]).status().unwrap().success());
        all_ok(wait());
        assert!(std::fs::read(PathBuf::from(remote).join("끊김.bin")).unwrap() == huge);
        std::fs::remove_file(PathBuf::from(remote).join("끊김.bin")).unwrap();
        mkdir(&h, &o, remote, "새 폴더").unwrap();
        assert!(remote_list(&h, &o, &join(remote, "새 폴더")).unwrap().1.is_empty());
        assert!(remote_list(&h, &o, "/없는/폴더").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
