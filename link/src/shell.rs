//! 터미널과 파일을 직접 내주는 서비스(shell). 운영체제의 SSH 서버, 사용자 이름, 비밀번호가 필요 없다.
//!
//! 여기까지 온 상대는 agent 가 이미 확인했다: 같은 계정, 「원격 접속 받기」 켜짐, 확인 번호를 맞춰 승인한 기기 키(핸드셰이크).
//! 그래서 SSH 의 로그인은 묻지 않는다. 포트를 열지 않고 통로 안에서만 말하므로 이 PC 의 다른 프로그램은 붙을 수 없다.
//! 명령과 파일은 Claudy 를 켠 사용자의 권한으로 다룬다.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session};
use russh::{Channel, ChannelId, ChannelMsg, ChannelOpenFailure};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status, StatusCode};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt, SeekFrom};
use tokio::sync::mpsc;

/// 상대에게 여는 범위
#[derive(Debug, Clone, Default)]
pub struct Give {
    /// 파일을 주고받지 않는다(중개 서버로 파일을 보내지 않기로 한 상대)
    pub no_files: bool,
    /// 파일만 주고받는다. 명령과 화면은 열지 않는다
    pub only_files: bool,
    /// 파일전송에 열어 둔 폴더. 비면 모두
    pub shares: Vec<crate::store::Share>,
}

/// 통로 하나를 끝까지 처리한다. allowed 가 거짓이 되면(승인 취소, 받기 끔) 곧 끊는다
/// give 는 그 상대에게 여는 범위다
/// route 가 있으면 이 PC 가 아니라 이 PC 의 ssh 로 갈 수 있는 그 PC 를 내준다
pub async fn serve<S>(stream: S, route: Option<Route>, give: Give, allowed: impl Fn() -> bool) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    use russh::keys::{Algorithm, PrivateKey};
    // 상대는 통로의 기기 키로 이 PC 를 확인했다. SSH 열쇠는 이번 연결에만 쓴다
    let key = PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).map_err(|e| e.to_string())?;
    let mut cfg = Config::default();
    cfg.keys = vec![key];
    cfg.inactivity_timeout = None;
    cfg.keepalive_interval = Some(Duration::from_secs(20));
    cfg.max_channels = 32;
    let run = russh::server::run_stream(Arc::new(cfg), stream, Guest { route: route.map(Arc::new), give, ..Guest::default() }).await.map_err(|e| e.to_string())?;
    let h = run.handle();
    let watch = async {
        while allowed() {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    tokio::pin!(run);
    tokio::select! {
        r = &mut run => r.map_err(|e| e.to_string()),
        _ = watch => {
            let _ = h.disconnect(russh::Disconnect::ByApplication, String::new(), String::new()).await;
            // 상대가 끊는 말을 듣지 않아도 기다리지 않는다. 통로는 부른 쪽이 닫는다
            let _ = tokio::time::timeout(Duration::from_secs(2), run).await;
            Err("승인이나 받기가 꺼져 끊음".into())
        }
    }
}

/// 설정 앱이 적어 두는 「이 PC 에서 갈 수 있는 PC」 하나(routes.json). 접속 정보는 이 PC 밖으로 보내지 않는다
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Route {
    pub name: String,
    /// 이 PC 자신
    pub local: bool,
    /// 컴퓨터 이름. 접속 길이 달라도 같은 PC 인지 알아본다
    pub machine: String,
    pub windows: bool,
    /// ssh 의 옵션과 접속 대상(마지막)
    pub args: Vec<String>,
    /// 접속한 뒤 실행할 명령. 비면 그냥 셸
    pub shell: String,
    /// Claude Code 를 여는 명령
    pub claude: String,
    /// Claude Code 실행 파일
    pub bin: String,
    /// 화면 없이 실행하는 명령보다 먼저 할 명령(접속 후 명령). 실패하면 본 명령을 하지 않는다
    pub before: String,
}

pub fn routes(dir: &Path) -> Vec<Route> {
    std::fs::read_to_string(dir.join("routes.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// 명령 대신 이 글을 보내면 그 PC 에 설정해 둔 대로 Claude Code 를 연다
pub const CLAUDE: &str = "claudy:claude";

impl Route {
    fn remote(&self) -> bool {
        !self.local && !self.args.is_empty()
    }
    /// 화면 없이 ssh 를 띄운다. 앞의 옵션으로 파일전송이나 포트 잇기를 고른다
    fn ssh(&self, first: &[&str], last: &[&str]) -> std::io::Result<tokio::process::Child> {
        let mut c = tokio::process::Command::new("ssh");
        c.args(first).args(&self.args).args(last).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        c.spawn()
    }
}

/// ssh 의 입출력을 통로에 잇는다
async fn join(ch: Channel<Msg>, mut p: tokio::process::Child) {
    let (Some(i), Some(o)) = (p.stdin.take(), p.stdout.take()) else { return };
    let _ = tokio::io::copy_bidirectional(&mut ch.into_stream(), &mut tokio::io::join(o, i)).await;
}

#[derive(Default)]
struct Guest {
    route: Option<Arc<Route>>,
    open: HashMap<ChannelId, Channel<Msg>>,
    size: HashMap<ChannelId, (String, PtySize)>,
    give: Give,
}

fn size(cols: u32, rows: u32) -> PtySize {
    PtySize { cols: cols.clamp(2, 1000) as u16, rows: rows.clamp(2, 1000) as u16, pixel_width: 0, pixel_height: 0 }
}

impl Guest {
    fn start(&mut self, id: ChannelId, command: Option<String>, session: &mut Session) -> Result<(), russh::Error> {
        let (Some((term, size)), true) = (self.size.remove(&id), self.open.contains_key(&id) && !self.give.only_files) else { return session.channel_failure(id) };
        match terminal(&term, size, command, self.route.as_deref()) {
            Ok(t) => {
                session.channel_success(id)?;
                if let Some(ch) = self.open.remove(&id) {
                    tokio::spawn(t.run(ch));
                }
                Ok(())
            }
            Err(_) => session.channel_failure(id),
        }
    }
}

impl Handler for Guest {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }
    async fn channel_open_session(&mut self, ch: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.open.insert(ch.id(), ch);
        reply.accept().await;
        Ok(())
    }
    /// 원격 화면. 이 PC 안의 포트로만 잇는다
    async fn channel_open_direct_tcpip(&mut self, ch: Channel<Msg>, host: &str, port: u32, _: &str, _: u32, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        let port = u16::try_from(port).ok().filter(|_| !self.give.only_files && (host == "127.0.0.1" || host == "localhost"));
        let Some(port) = port else {
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        if let Some(r) = self.route.clone().filter(|r| r.remote()) {
            match r.ssh(&["-W", &format!("127.0.0.1:{port}")], &[]) {
                Ok(p) => {
                    reply.accept().await;
                    tokio::spawn(join(ch, p));
                }
                Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
            }
            return Ok(());
        }
        tokio::spawn(async move {
            let Ok(Ok(mut tcp)) = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(("127.0.0.1", port))).await else {
                reply.reject(ChannelOpenFailure::ConnectFailed).await;
                return;
            };
            let _ = tcp.set_nodelay(true);
            reply.accept().await;
            let _ = tokio::io::copy_bidirectional(&mut ch.into_stream(), &mut tcp).await;
        });
        Ok(())
    }
    async fn channel_close(&mut self, id: ChannelId, _: &mut Session) -> Result<(), Self::Error> {
        self.open.remove(&id);
        self.size.remove(&id);
        Ok(())
    }
    async fn pty_request(&mut self, id: ChannelId, term: &str, cols: u32, rows: u32, _: u32, _: u32, _: &[(russh::Pty, u32)], session: &mut Session) -> Result<(), Self::Error> {
        self.size.insert(id, (term.to_string(), size(cols, rows)));
        session.channel_success(id)
    }
    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        self.start(id, None, session)
    }
    async fn exec_request(&mut self, id: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        if self.size.contains_key(&id) {
            return self.start(id, Some(command), session);
        }
        // 화면 없이 부른 명령. PC 의 Claudy 와 scp 가 쓴다
        let Some(ch) = self.open.remove(&id).filter(|_| !self.give.only_files) else { return session.channel_failure(id) };
        match plain(&command, self.route.as_deref()) {
            Ok(p) => {
                session.channel_success(id)?;
                tokio::spawn(pipe(ch, p));
                Ok(())
            }
            Err(_) => session.channel_failure(id),
        }
    }
    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        let Some(ch) = self.open.remove(&id).filter(|_| name == "sftp" && !self.give.no_files) else { return session.channel_failure(id) };
        if let Some(r) = self.route.clone().filter(|r| r.remote()) {
            return match r.ssh(&["-s"], &["sftp"]) {
                Ok(p) => {
                    session.channel_success(id)?;
                    tokio::spawn(join(ch, p));
                    Ok(())
                }
                Err(_) => session.channel_failure(id),
            };
        }
        session.channel_success(id)?;
        let (near, far) = tokio::io::duplex(256 * 1024);
        russh_sftp::server::run(far, Files { shares: self.give.shares.clone(), ..Files::default() }).await;
        tokio::spawn(files(ch, near));
        Ok(())
    }
}

/// 파일 통로를 끝까지 잇고 끝난 값을 보낸다. 끝난 값이 없으면 scp 는 다 보내고도 실패로 안다
async fn files(ch: Channel<Msg>, near: tokio::io::DuplexStream) {
    let (mut from, to) = ch.split();
    let (mut out, mut put) = tokio::io::split(near);
    let input = async {
        while let Some(m) = from.wait().await {
            match m {
                ChannelMsg::Data { data } => {
                    if put.write_all(&data).await.is_err() {
                        break;
                    }
                }
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
        let _ = put.shutdown().await;
    };
    let _ = tokio::join!(input, to.data(&mut out));
    let _ = to.exit_status(0).await;
    let _ = to.eof().await;
    let _ = to.close().await;
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// 명령을 화면 없이 띄운다. 표준 오류는 따로 보낸다
fn plain(command: &str, route: Option<&Route>) -> std::io::Result<tokio::process::Child> {
    let mut c = if let Some(r) = route.filter(|r| r.remote()) {
        let mut c = tokio::process::Command::new("ssh");
        c.args(&r.args);
        c.arg(if r.before.is_empty() { command.to_string() } else { format!("{} || exit 97\n{command}", r.before) });
        c
    } else if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command]);
        c
    } else {
        let sh = CommandBuilder::new_default_prog().get_shell();
        let mut c = tokio::process::Command::new(&sh);
        c.args(["-c", command]).env("SHELL", &sh);
        if ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|k| std::env::var_os(k).is_none()) {
            c.env("LC_CTYPE", if cfg!(target_os = "macos") { "UTF-8" } else { "C.UTF-8" });
        }
        c
    };
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("CLAUDY_") {
            c.env_remove(k);
        }
    }
    c.current_dir(home()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    c.spawn()
}

async fn pipe(ch: Channel<Msg>, mut p: tokio::process::Child) {
    let (Some(stdin), Some(mut stdout), Some(mut stderr)) = (p.stdin.take(), p.stdout.take(), p.stderr.take()) else { return };
    let (mut from, to) = ch.split();
    // 입력은 쌓아 두고 따로 넣는다. 여기서 기다리면 같은 통로의 출력까지 멈춰 서로 기다리게 된다
    let (put, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
    let feed = tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(d) = queue.recv().await {
            // 명령이 입력을 닫았어도 출력은 마저 보낸다
            if stdin.write_all(&d).await.is_err() {
                break;
            }
        }
    });
    let input = async {
        let mut put = Some(put);
        while let Some(m) = from.wait().await {
            match m {
                ChannelMsg::Data { data } => {
                    if put.as_ref().is_some_and(|p| p.send(data.to_vec()).is_err()) {
                        put = None;
                    }
                }
                ChannelMsg::Eof => put = None,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    };
    let output = async {
        let read = async { tokio::join!(to.data(&mut stdout), to.extended_data(1, &mut stderr)) };
        tokio::pin!(read);
        let end = tokio::select! {
            _ = &mut read => p.wait().await,
            c = p.wait() => {
                // 뒤에 남긴 프로그램이 출력을 쥐고 있으면 끝없이 기다리게 되므로 때를 정한다
                let _ = tokio::time::timeout(Duration::from_secs(30), &mut read).await;
                c
            }
        };
        end.ok().and_then(|s| s.code()).unwrap_or(255) as u32
    };
    // 상대가 먼저 닫으면 명령도 끝난다(kill_on_drop)
    tokio::select! {
        c = output => {
            let _ = to.exit_status(c).await;
            let _ = to.eof().await;
            let _ = to.close().await;
        }
        _ = input => {}
    }
    feed.abort();
}

struct Terminal {
    pair: portable_pty::PtyPair,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    read: Box<dyn Read + Send>,
    write: Box<dyn Write + Send>,
}

fn terminal(term: &str, size: PtySize, command: Option<String>, route: Option<&Route>) -> Result<Terminal, String> {
    let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
    let command = match command {
        Some(c) if c == CLAUDE => Some(route.map(|r| r.claude.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "claude".into())),
        None => route.map(|r| r.shell.clone()).filter(|c| !c.is_empty()),
        c => c,
    };
    let far = route.filter(|r| r.remote());
    let mut c = if let Some(r) = far {
        let mut c = CommandBuilder::new("ssh");
        c.arg("-tt");
        c.args(&r.args);
        c.args(command);
        c
    } else if cfg!(windows) {
        match command {
            Some(x) => {
                let mut c = CommandBuilder::new("cmd.exe");
                c.args(["/d", "/c", x.as_str()]);
                c
            }
            None => {
                let mut c = CommandBuilder::new("powershell.exe");
                c.arg("-NoLogo");
                c
            }
        }
    } else {
        // 사용자의 로그인 셸
        let base = CommandBuilder::new_default_prog();
        match command {
            Some(x) => {
                let mut c = CommandBuilder::new(base.get_shell());
                c.args(["-c", x.as_str()]);
                c.env("SHELL", base.get_shell());
                c
            }
            None => base,
        }
    };
    c.cwd(home());
    if !cfg!(windows) {
        let ok = !term.is_empty() && term.len() < 64 && term.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
        c.env("TERM", if ok { term } else { "xterm-256color" });
        // 앱에서 띄우면 언어 설정이 없어 한글이 깨진다
        if ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|k| std::env::var_os(k).is_none()) {
            c.env("LC_CTYPE", if cfg!(target_os = "macos") { "UTF-8" } else { "C.UTF-8" });
        }
    }
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("CLAUDY_") {
            c.env_remove(k);
        }
    }
    let child = pair.slave.spawn_command(c).map_err(|e| e.to_string())?;
    let read = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let write = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok(Terminal { pair, child, read, write })
}

impl Terminal {
    async fn run(self, ch: Channel<Msg>) {
        let Terminal { pair, mut child, mut read, mut write } = self;
        let portable_pty::PtyPair { master, slave } = pair;
        // 셸이 끝났을 때 읽기도 끝나도록 이쪽의 사본을 닫는다
        drop(slave);
        let mut killer = child.clone_killer();
        let (out_tx, mut out) = mpsc::channel::<Vec<u8>>(16);
        std::thread::spawn(move || {
            let mut b = [0u8; 16 * 1024];
            while let Ok(n) = read.read(&mut b) {
                if n == 0 || out_tx.blocking_send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let (in_tx, mut inp) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            while let Some(v) = inp.blocking_recv() {
                if write.write_all(&v).and_then(|_| write.flush()).is_err() {
                    break;
                }
            }
        });
        let (code_tx, mut code) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = code_tx.send(child.wait().map(|s| s.exit_code()).unwrap_or(1));
        });
        let (mut from, to) = ch.split();
        let mut done = None;
        loop {
            tokio::select! {
                v = out.recv() => match v {
                    Some(v) => if to.data_bytes(v).await.is_err() { break },
                    None => break,
                },
                c = &mut code, if done.is_none() => {
                    done = Some(c.unwrap_or(1));
                    // 남은 글을 마저 보낸다. Windows 는 읽기가 저절로 끝나지 않는다
                    while let Ok(Some(v)) = tokio::time::timeout(Duration::from_millis(300), out.recv()).await {
                        if to.data_bytes(v).await.is_err() { break }
                    }
                    break;
                }
                m = from.wait() => match m {
                    Some(ChannelMsg::Data { data }) => if in_tx.send(data.to_vec()).await.is_err() { break },
                    Some(ChannelMsg::WindowChange { col_width, row_height, .. }) => { let _ = master.resize(size(col_width, row_height)); }
                    Some(ChannelMsg::Close) | None => break,
                    _ => {}
                },
            }
        }
        if done.is_none() {
            // 화면을 닫으면 그 안의 셸도 끝낸다
            match tokio::time::timeout(Duration::from_millis(200), &mut code).await {
                Ok(c) => done = c.ok(),
                Err(_) => { let _ = killer.kill(); }
            }
        }
        let _ = to.exit_status(done.unwrap_or(1)).await;
        let _ = to.eof().await;
        let _ = to.close().await;
        // Windows 의 가짜 터미널은 닫을 때 기다릴 수 있다
        std::thread::spawn(move || drop(master));
    }
}

enum Item {
    File(tokio::fs::File),
    Dir(Vec<File>),
}

#[derive(Default)]
struct Files {
    items: HashMap<Vec<u8>, Item>,
    next: u64,
    shares: Vec<crate::store::Share>,
}

/// SFTP 의 길을 이 PC 의 길로. Windows 는 /C:/Users 꼴로 주고받는다
fn local(p: &SftpString) -> Result<PathBuf, StatusCode> {
    let s = std::str::from_utf8(p.as_bytes()).map_err(|_| StatusCode::NoSuchFile)?;
    if s.contains('\0') {
        return Err(StatusCode::NoSuchFile);
    }
    #[cfg(windows)]
    let s = {
        let b = s.as_bytes();
        let t = if b.len() > 2 && b[0] == b'/' && b[2] == b':' { &s[1..] } else { s };
        // 「C:」 만 쓰면 그 드라이브의 지금 폴더가 된다
        if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.replace('/', "\\") }
    };
    let p = PathBuf::from(s);
    Ok(if p.is_absolute() { p } else { home().join(p) })
}

fn remote(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().into_owned();
    if cfg!(windows) { format!("/{}", s.trim_start_matches(r"\\?\").replace('\\', "/")) } else { s }
}

fn bad(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: "en-US".into() }
}

fn folder() -> FileAttributes {
    let mut a = FileAttributes::empty();
    a.permissions = Some(0o755);
    a.set_dir(true);
    a
}

/// / 아래의 길을 조각으로 나눈다. .. 로 / 위로 올라가지 못한다
fn parts(p: &SftpString) -> Result<Vec<String>, StatusCode> {
    let s = std::str::from_utf8(p.as_bytes()).map_err(|_| StatusCode::NoSuchFile)?;
    let mut v = Vec::new();
    for x in s.split('/') {
        match x {
            "" | "." => {}
            ".." => drop(v.pop()),
            x if x.contains('\0') || cfg!(windows) && x.contains(['\\', ':']) => return Err(StatusCode::NoSuchFile),
            x => v.push(x.to_string()),
        }
    }
    Ok(v)
}

impl Files {
    /// 열어 둔 폴더의 목록이나 드라이브 목록을 보일 자리
    fn top(&self, p: &SftpString) -> bool {
        if self.shares.is_empty() { cfg!(windows) && p.as_bytes() == b"/" } else { parts(p).is_ok_and(|v| v.is_empty()) }
    }
    /// 실제 길. 열어 둔 폴더가 있으면 그 밖으로 나가는 길(링크 포함)과 읽기만 여는 폴더에 쓰는 것을 막는다
    fn at(&self, p: &SftpString, write: bool) -> Result<PathBuf, StatusCode> {
        if self.shares.is_empty() {
            return local(p);
        }
        let v = parts(p)?;
        let s = v.first().and_then(|n| self.shares.iter().find(|s| s.name == *n)).ok_or(if write { StatusCode::PermissionDenied } else { StatusCode::NoSuchFile })?;
        if write && (!s.write || v.len() == 1) {
            return Err(StatusCode::PermissionDenied);
        }
        let base = std::fs::canonicalize(&s.path).map_err(bad)?;
        let to = v[1..].iter().fold(base.clone(), |a, x| a.join(x));
        let real = match std::fs::canonicalize(&to) {
            Ok(r) => r,
            // 아직 없는 이름은 그 폴더로 본다. 끊어진 링크를 따라 밖에 만들지 않는다
            Err(_) if std::fs::symlink_metadata(&to).is_err() => std::fs::canonicalize(to.parent().ok_or(StatusCode::NoSuchFile)?).map_err(bad)?,
            Err(e) => return Err(bad(e)),
        };
        if real.starts_with(&base) { Ok(to) } else { Err(StatusCode::PermissionDenied) }
    }
    fn keep(&mut self, id: u32, i: Item) -> Result<Handle, StatusCode> {
        if self.items.len() >= 256 {
            return Err(StatusCode::Failure);
        }
        self.next += 1;
        let k = self.next.to_string();
        self.items.insert(k.clone().into_bytes(), i);
        Ok(Handle { id, handle: k.into() })
    }
    fn file(&mut self, h: &SftpHandle) -> Result<&mut tokio::fs::File, StatusCode> {
        match self.items.get_mut(h.as_bytes()) {
            Some(Item::File(f)) => Ok(f),
            _ => Err(StatusCode::Failure),
        }
    }
}

/// 고친 시각을 보낸 쪽과 같게 한다. 이어 받을 때 같은 파일인지 이것으로 안다
fn stamp(f: std::fs::File, t: u32) -> Result<(), StatusCode> {
    f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(t as u64)).map_err(bad)
}

async fn change(p: PathBuf, a: &FileAttributes) -> Result<(), StatusCode> {
    if let Some(n) = a.size {
        tokio::fs::OpenOptions::new().write(true).open(&p).await.map_err(bad)?.set_len(n).await.map_err(bad)?;
    }
    if let Some(t) = a.mtime {
        let mut o = std::fs::OpenOptions::new();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut o, 0x0100);
        #[cfg(unix)]
        o.read(true);
        // 폴더의 시각은 바꾸지 못해도 넘어간다
        if let Ok(f) = o.open(&p) {
            stamp(f, t)?;
        }
    }
    #[cfg(unix)]
    if let Some(m) = a.permissions {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&p, std::fs::Permissions::from_mode(m & 0o777)).await.map_err(bad)?;
    }
    Ok(())
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn open(&mut self, id: u32, path: SftpString, flags: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
        let w = flags.contains(OpenFlags::WRITE) || flags.contains(OpenFlags::APPEND);
        let mut o = tokio::fs::OpenOptions::new();
        o.read(flags.contains(OpenFlags::READ) || !w).write(flags.contains(OpenFlags::WRITE)).append(flags.contains(OpenFlags::APPEND));
        if w {
            let new = flags.contains(OpenFlags::CREATE);
            o.create(new).create_new(new && flags.contains(OpenFlags::EXCLUDE)).truncate(flags.contains(OpenFlags::TRUNCATE) && !flags.contains(OpenFlags::APPEND));
        }
        let f = o.open(self.at(&path, w)?).await.map_err(bad)?;
        if f.metadata().await.map_err(bad)?.is_dir() {
            return Err(StatusCode::Failure);
        }
        self.keep(id, Item::File(f))
    }
    async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
        match self.items.remove(h.as_bytes()) {
            Some(Item::File(mut f)) => f.flush().await.map_err(bad)?,
            Some(_) => {}
            None => return Err(StatusCode::Failure),
        }
        Ok(ok(id))
    }
    async fn read(&mut self, id: u32, h: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let f = self.file(&h)?;
        f.seek(SeekFrom::Start(offset)).await.map_err(bad)?;
        let mut data = Vec::new();
        f.take(len.min(255 * 1024) as u64).read_to_end(&mut data).await.map_err(bad)?;
        if data.is_empty() { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }
    async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
        let f = self.file(&h)?;
        f.seek(SeekFrom::Start(offset)).await.map_err(bad)?;
        f.write_all(&data).await.map_err(bad)?;
        // 디스크가 찼는지 여기서 안다
        f.flush().await.map_err(bad)?;
        Ok(ok(id))
    }
    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let attrs = if self.top(&path) { folder() } else { (&tokio::fs::symlink_metadata(self.at(&path, false)?).await.map_err(bad)?).into() };
        Ok(Attrs { id, attrs })
    }
    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let attrs = if self.top(&path) { folder() } else { (&tokio::fs::metadata(self.at(&path, false)?).await.map_err(bad)?).into() };
        Ok(Attrs { id, attrs })
    }
    async fn fstat(&mut self, id: u32, h: SftpHandle) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: (&self.file(&h)?.metadata().await.map_err(bad)?).into() })
    }
    async fn setstat(&mut self, id: u32, path: SftpString, a: FileAttributes) -> Result<Status, StatusCode> {
        change(self.at(&path, true)?, &a).await?;
        Ok(ok(id))
    }
    async fn fsetstat(&mut self, id: u32, h: SftpHandle, a: FileAttributes) -> Result<Status, StatusCode> {
        let f = self.file(&h)?;
        if let Some(n) = a.size {
            f.set_len(n).await.map_err(bad)?;
        }
        if let Some(t) = a.mtime {
            f.flush().await.map_err(bad)?;
            stamp(f.try_clone().await.map_err(bad)?.into_std().await, t)?;
        }
        Ok(ok(id))
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        let mut l = Vec::new();
        if self.top(&path) && !self.shares.is_empty() {
            l.extend(self.shares.iter().map(|s| File::new(s.name.clone(), folder())));
        } else if self.top(&path) {
            l.extend((b'A'..=b'Z').map(|c| format!("{}:", c as char)).filter(|d| std::path::Path::new(&format!("{d}\\")).exists()).map(|d| File::new(d, folder())));
        } else {
            let mut d = tokio::fs::read_dir(self.at(&path, false)?).await.map_err(bad)?;
            while let Some(e) = d.next_entry().await.map_err(bad)? {
                // 읽는 사이에 사라진 파일은 건너뛴다
                if let Ok(m) = e.metadata().await {
                    l.push(File::new(e.file_name().to_string_lossy().into_owned(), (&m).into()));
                }
            }
        }
        self.keep(id, Item::Dir(l))
    }
    async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
        let Some(Item::Dir(l)) = self.items.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        if l.is_empty() {
            return Err(StatusCode::Eof);
        }
        let files = l.split_off(l.len().saturating_sub(100));
        Ok(Name { id, files })
    }
    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        tokio::fs::remove_file(self.at(&path, true)?).await.map_err(bad)?;
        Ok(ok(id))
    }
    async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Result<Status, StatusCode> {
        tokio::fs::create_dir(self.at(&path, true)?).await.map_err(bad)?;
        Ok(ok(id))
    }
    /// 빈 폴더만 지운다
    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        tokio::fs::remove_dir(self.at(&path, true)?).await.map_err(bad)?;
        Ok(ok(id))
    }
    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
        let p = if self.top(&path) {
            "/".into()
        } else if !self.shares.is_empty() {
            std::fs::symlink_metadata(self.at(&path, false)?).map_err(bad)?;
            format!("/{}", parts(&path)?.join("/"))
        } else { remote(&tokio::fs::canonicalize(local(&path)?).await.map_err(bad)?) };
        Ok(Name { id, files: vec![File::dummy(p)] })
    }
    /// 있는 파일은 덮어쓰지 않는다
    async fn rename(&mut self, id: u32, from: SftpString, to: SftpString) -> Result<Status, StatusCode> {
        let (from, to) = (self.at(&from, true)?, self.at(&to, true)?);
        if tokio::fs::symlink_metadata(&to).await.is_ok() {
            return Err(StatusCode::Failure);
        }
        tokio::fs::rename(from, to).await.map_err(bad)?;
        Ok(ok(id))
    }
}
