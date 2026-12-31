//! 터미널 테마. 기본 테마 1개, 호스트별 테마(비우면 기본 테마), 내 테마(기존 테마를 복제해 고친 것).
//! 설정은 <데이터 폴더>/terminal.json 에 두고, 고칠 때마다 터미널 프로그램에 적용한다.
//! - Windows: Windows Terminal 의 조각 설정 폴더에 Claudy 전용 파일 하나만 쓴다. 사용자 설정 파일은 건드리지 않는다.
//! - macOS: 호스트마다 터미널 앱 프로필 파일(.terminal)을 만든다. 「열기」를 누르면 그 프로필로 창이 열린다.
//! 색 구성표는 ui/themes.js(재배포 허가가 확인된 것만)와, 사용자가 받아 온 온라인 목록(terminal/online.json)이다.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::Host;

/// themes.js 와 같은 색 순서
pub const KEYS: [&str; 20] = [
    "background", "foreground", "cursorColor", "selectionBackground", "black", "red", "green", "yellow", "blue", "purple", "cyan", "white",
    "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightPurple", "brightCyan", "brightWhite",
];
const THEMES_JS: &str = include_str!("../ui/themes.js");
pub const DEFAULT_THEME: &str = "Campbell";
const PREFIX: &str = "Claudy · ";

pub fn default_font() -> &'static str {
    if cfg!(target_os = "macos") { "SF Mono" } else { "Cascadia Mono" }
}
pub fn default_size() -> u32 {
    if cfg!(target_os = "macos") { 13 } else { 12 }
}

/// 테마 하나. colors 는 KEYS 순서의 "#rrggbb"
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub colors: Vec<String>,
    pub font: String,
    pub size: u32,
    pub opacity: u32,
    pub bg_image: String,
    pub bg_opacity: u32,
    pub bg_stretch: String,
    pub bg_align: String,
}

fn parse_array(src: &str, var: &str) -> Vec<Vec<String>> {
    let key = format!("{var}=");
    let Some(i) = src.find(&key) else { return Vec::new() };
    let rest = &src[i + key.len()..];
    let end = rest.find(";\n").unwrap_or(rest.len());
    serde_json::from_str::<Vec<Vec<String>>>(&rest[..end]).unwrap_or_default()
}

fn from_row(r: &[String]) -> Option<Theme> {
    if r.len() != 21 {
        return None;
    }
    Some(Theme {
        name: r[0].clone(),
        colors: r[1..].iter().map(|c| format!("#{}", c.trim_start_matches('#').to_lowercase())).collect(),
        font: String::new(),
        size: 0,
        opacity: 100,
        bg_image: String::new(),
        bg_opacity: 100,
        bg_stretch: "uniformToFill".into(),
        bg_align: "center".into(),
    })
}

pub fn builtins() -> Vec<Theme> {
    // Windows 에서 받은 소스는 줄 끝이 CRLF 일 수 있다
    parse_array(&THEMES_JS.replace("\r\n", "\n"), "window.CLAUDY_THEMES").iter().filter_map(|r| from_row(r)).collect()
}

fn hex_ok(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn num(v: &Value, k: &str, d: u32, lo: u32, hi: u32) -> u32 {
    v.get(k).and_then(Value::as_u64).map(|n| (n as u32).clamp(lo, hi)).unwrap_or(d)
}
fn st(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// 화면에서 받은 내 테마 한 개를 검사해 Theme 로 바꾼다
pub fn custom_from_value(v: &Value) -> Result<Theme, String> {
    let name = st(v, "name");
    if name.is_empty() || name.chars().count() > 60 {
        return Err("테마 이름은 1~60자로 적어 주세요.".into());
    }
    let mut colors = Vec::new();
    for k in KEYS {
        let c = st(v, k).to_lowercase();
        if !hex_ok(&c) {
            return Err(format!("「{name}」 의 {k} 색이 올바르지 않습니다."));
        }
        colors.push(c);
    }
    let stretch = st(v, "bgStretch");
    let align = st(v, "bgAlign");
    Ok(Theme {
        name,
        colors,
        font: st(v, "font"),
        size: num(v, "size", 0, 0, 28),
        opacity: num(v, "opacity", 100, 40, 100),
        bg_image: st(v, "bgImage"),
        bg_opacity: num(v, "bgOpacity", 100, 0, 100),
        bg_stretch: if ["none", "fill", "uniform", "uniformToFill"].contains(&stretch.as_str()) { stretch } else { "uniformToFill".into() },
        bg_align: if ["center", "left", "right", "top", "bottom", "topLeft", "topRight", "bottomLeft", "bottomRight"].contains(&align.as_str()) { align } else { "center".into() },
    })
}

/// 호스트별 터미널 접속 설정(PuTTY 의 Terminal·Window·Connection·SSH·Tunnels 에 해당). 터미널로 접속할 때만 쓰고 Claudy 서버의 원격 실행에는 쓰지 않는다
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HostOpts {
    pub history: u32,
    pub cursor: String,
    pub bell: String,
    pub close: String,
    pub keepalive: u32,
    pub compress: bool,
    pub proxy_type: String,
    pub proxy: String,
    pub agent: bool,
    pub x11: bool,
    /// (종류 L·R·D, 받을 포트 또는 주소:포트, 목적지 주소:포트. D 는 비움)
    pub forwards: Vec<(String, String, String)>,
    pub env: Vec<(String, String)>,
    pub log: bool,
}

fn port_ok(s: &str) -> bool {
    let p = s.rsplit(':').next().unwrap_or("");
    p.parse::<u32>().map(|n| (1..=65535).contains(&n)).unwrap_or(false) && !s.contains([' ', '"', '\''])
}
fn dest_ok(s: &str) -> bool {
    let mut it = s.rsplitn(2, ':');
    let port = it.next().unwrap_or("");
    let host = it.next().unwrap_or("");
    !host.is_empty() && port.parse::<u32>().map(|n| (1..=65535).contains(&n)).unwrap_or(false) && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_[]:".contains(c))
}

/// 화면에서 받은 호스트 설정을 검사한다
pub fn opts_from_value(v: &Value) -> Result<HostOpts, String> {
    let pick = |k: &str, allowed: &[&str]| -> String {
        let x = st(v, k);
        if allowed.contains(&x.as_str()) { x } else { String::new() }
    };
    let mut o = HostOpts {
        history: num(v, "history", 0, 0, 100_000),
        cursor: pick("cursor", &["bar", "vintage", "underscore", "filledBox", "emptyBox", "doubleUnderscore"]),
        bell: pick("bell", &["none", "audible", "window", "taskbar", "all"]),
        close: pick("close", &["always", "graceful", "never"]),
        keepalive: num(v, "keepalive", 0, 0, 3600),
        compress: v.get("compress").and_then(Value::as_bool).unwrap_or(false),
        proxy_type: pick("proxyType", &["socks5", "http"]),
        proxy: st(v, "proxy"),
        agent: v.get("agent").and_then(Value::as_bool).unwrap_or(false),
        x11: v.get("x11").and_then(Value::as_bool).unwrap_or(false),
        forwards: Vec::new(),
        env: Vec::new(),
        log: v.get("log").and_then(Value::as_bool).unwrap_or(false),
    };
    if !o.proxy_type.is_empty() && !dest_ok(&o.proxy) {
        return Err("프록시 주소는 「주소:포트」 로 적어 주세요.".into());
    }
    for f in v.get("forwards").and_then(Value::as_array).cloned().unwrap_or_default() {
        let t = st(&f, "t").to_uppercase();
        let src = st(&f, "src");
        let dst = st(&f, "dst");
        if !["L", "R", "D"].contains(&t.as_str()) || !port_ok(&src) {
            return Err(format!("포트 전달 「{src}」 의 받을 포트가 올바르지 않습니다."));
        }
        if t != "D" && !dest_ok(&dst) {
            return Err(format!("포트 전달 「{src}」 의 목적지는 「주소:포트」 로 적어 주세요."));
        }
        o.forwards.push((t.clone(), src, if t == "D" { String::new() } else { dst }));
    }
    for e in v.get("env").and_then(Value::as_array).cloned().unwrap_or_default() {
        let k = st(&e, "k");
        let val = st(&e, "v");
        if k.is_empty() && val.is_empty() {
            continue;
        }
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || k.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(format!("환경 변수 이름 「{k}」 는 영문·숫자·밑줄만 씁니다."));
        }
        if val.contains(['"', '\n', '\r']) {
            return Err(format!("환경 변수 「{k}」 의 값에 큰따옴표나 줄바꿈을 넣을 수 없습니다."));
        }
        o.env.push((k, val));
    }
    Ok(o)
}

pub fn opts_for(cfg: &Value, host: &str) -> HostOpts {
    cfg["hostOpts"].get(host).and_then(|v| opts_from_value(v).ok()).unwrap_or_default()
}

pub fn file(dir: &Path) -> PathBuf {
    dir.join("terminal.json")
}
pub fn online_file(dir: &Path) -> PathBuf {
    dir.join("terminal").join("online.json")
}
pub fn bg_dir(dir: &Path) -> PathBuf {
    dir.join("terminal").join("bg")
}

/// 저장된 설정. 없으면 기본값
pub fn load(dir: &Path) -> Value {
    let mut v: Value = fs::read_to_string(file(dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    let o = v.as_object_mut().unwrap();
    o.entry("default").or_insert(json!(DEFAULT_THEME));
    o.entry("hosts").or_insert(json!({}));
    o.entry("custom").or_insert(json!([]));
    o.entry("hostOpts").or_insert(json!({}));
    v
}

fn online(dir: &Path) -> Vec<Theme> {
    let rows: Vec<Vec<String>> = fs::read_to_string(online_file(dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    rows.iter().filter_map(|r| from_row(r)).collect()
}

/// 이름으로 테마를 찾는다. 내 테마, 기본 목록, 온라인 목록 순. 없으면 기본 테마
pub fn find(cfg: &Value, dir: &Path, name: &str) -> Theme {
    if let Some(a) = cfg["custom"].as_array() {
        for c in a {
            if st(c, "name") == name {
                if let Ok(t) = custom_from_value(c) {
                    return t;
                }
            }
        }
    }
    let b = builtins();
    if let Some(t) = b.iter().find(|t| t.name == name) {
        return t.clone();
    }
    if let Some(t) = online(dir).into_iter().find(|t| t.name == name) {
        return t;
    }
    b.into_iter().find(|t| t.name == DEFAULT_THEME).expect("기본 테마")
}

/// 화면으로 돌려줄 값
pub fn value(dir: &Path) -> Value {
    let mut v = load(dir);
    let rows: Vec<Vec<String>> = fs::read_to_string(online_file(dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    v["online"] = json!(rows);
    v["applied"] = json!(target_name());
    v["apply"] = json!(if cfg!(windows) {
        "Windows Terminal 에 PC마다 「Claudy · 이름」 프로필을 만듭니다"
    } else if cfg!(target_os = "macos") {
        "터미널 앱용 PC별 프로필 파일을 만듭니다"
    } else {
        "이 운영체제에는 아직 적용하지 않습니다"
    });
    v
}

pub fn target_name() -> &'static str {
    if cfg!(windows) { "Windows Terminal" } else if cfg!(target_os = "macos") { "터미널 앱" } else { "적용 안 함" }
}

/// 화면이 보낸 일부 값(default, hosts, custom)을 검사해 합치고 저장한다
pub fn set(dir: &Path, patch: &Value, hosts: &[Host]) -> Result<Value, String> {
    let mut cfg = load(dir);
    if let Some(d) = patch.get("default").and_then(Value::as_str) {
        cfg["default"] = json!(d.trim());
    }
    if let Some(c) = patch.get("custom").and_then(Value::as_array) {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for x in c {
            let t = custom_from_value(x)?;
            if !seen.insert(t.name.clone()) {
                return Err(format!("같은 이름의 테마가 있습니다: {}", t.name));
            }
            out.push(x.clone());
        }
        cfg["custom"] = json!(out);
    }
    if let Some(h) = patch.get("hosts").and_then(Value::as_object) {
        let mut m = serde_json::Map::new();
        for (k, v) in h {
            if let Some(s) = v.as_str().filter(|s| !s.trim().is_empty()) {
                m.insert(k.clone(), json!(s.trim()));
            }
        }
        cfg["hosts"] = Value::Object(m);
    }
    if let Some(h) = patch.get("hostOpts").and_then(Value::as_object) {
        let mut m = serde_json::Map::new();
        for (k, v) in h {
            opts_from_value(v).map_err(|e| format!("{k}: {e}"))?;
            m.insert(k.clone(), v.clone());
        }
        cfg["hostOpts"] = Value::Object(m);
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = file(dir).with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&cfg).unwrap()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, file(dir)).map_err(|e| e.to_string())?;
    let mut v = value(dir);
    if let Err(e) = apply(dir, &cfg, hosts) {
        v["error"] = json!(e);
    }
    Ok(v)
}

/// 호스트에 쓸 테마
pub fn theme_for(cfg: &Value, dir: &Path, host: &str) -> Theme {
    let name = cfg["hosts"].get(host).and_then(Value::as_str).unwrap_or_else(|| cfg["default"].as_str().unwrap_or(DEFAULT_THEME)).to_string();
    find(cfg, dir, &name)
}

/// 고른 배경 그림을 데이터 폴더로 복사한다(원본을 옮기거나 지워도 테마가 깨지지 않게)
pub fn import_bg(dir: &Path, src: &Path) -> Result<String, String> {
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if !["png", "jpg", "jpeg", "gif", "bmp", "webp"].contains(&ext.as_str()) {
        return Err("그림 파일(png, jpg, gif, bmp, webp)을 골라 주세요.".into());
    }
    let data = fs::read(src).map_err(|e| format!("그림을 읽지 못했습니다: {e}"))?;
    if data.len() > 20 * 1024 * 1024 {
        return Err("20MB 보다 작은 그림을 골라 주세요.".into());
    }
    let name = format!("{:016x}.{ext}", fnv(&data));
    let d = bg_dir(dir);
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let p = d.join(&name);
    if !p.exists() {
        fs::write(&p, &data).map_err(|e| e.to_string())?;
    }
    Ok(name)
}

/// 배경 그림 이름(bg 폴더 안 파일 이름)만 허용한다
pub fn bg_path(dir: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return None;
    }
    let p = bg_dir(dir).join(name);
    p.is_file().then_some(p)
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 이름으로 늘 같은 GUID 를 만든다(Windows Terminal 프로필 식별용)
pub fn guid(name: &str) -> String {
    let a = fnv(format!("claudy-terminal-a:{name}").as_bytes());
    let b = fnv(format!("claudy-terminal-b:{name}").as_bytes());
    format!(
        "{{{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}}}",
        (a >> 32) as u32,
        (a >> 16) as u16,
        (a as u16) & 0x0fff,
        ((b >> 48) as u16 & 0x3fff) | 0x8000,
        b & 0xffff_ffff_ffff
    )
}

fn quote(s: &str) -> String {
    if s.contains([' ', '"']) { format!("\"{}\"", s.replace('"', "\\\"")) } else { s.to_string() }
}

/// ssh 의 ProxyCommand 값
pub fn proxy_command(kind: &str, proxy: &str, windows: bool) -> String {
    if windows {
        let t = if kind == "http" { "http" } else { "socks5" };
        format!("ProxyCommand=powershell.exe -NoProfile -ExecutionPolicy Bypass -File %d\\.claudy\\terminal\\proxy.ps1 -Type {t} -Proxy {proxy} -Dest %h -Port %p")
    } else {
        let x = if kind == "http" { "connect" } else { "5" };
        format!("ProxyCommand=nc -X {x} -x {proxy} %h %p")
    }
}

/// Windows 프록시 연결 스크립트. ssh 의 ProxyCommand 로 불려 SOCKS5 또는 HTTP CONNECT 로 목적지까지 통로를 열고 표준입출력과 잇는다
pub const PROXY_PS: &str = r#"param([string]$Type, [string]$Proxy, [string]$Dest, [int]$Port)
$ErrorActionPreference = 'Stop'
$i = $Proxy.LastIndexOf(':'); $ph = $Proxy.Substring(0, $i); $pp = [int]$Proxy.Substring($i + 1)
$c = New-Object Net.Sockets.TcpClient($ph, $pp); $c.NoDelay = $true; $s = $c.GetStream()
function ReadN([int]$n) { $b = New-Object byte[] $n; $o = 0; while ($o -lt $n) { $r = $s.Read($b, $o, $n - $o); if ($r -le 0) { throw '프록시 연결이 끊겼다' }; $o += $r }; ,$b }
if ($Type -eq 'http') {
  $q = [Text.Encoding]::ASCII.GetBytes("CONNECT ${Dest}:$Port HTTP/1.1`r`nHost: ${Dest}:$Port`r`n`r`n"); $s.Write($q, 0, $q.Length)
  $sb = New-Object Text.StringBuilder
  while (-not $sb.ToString().EndsWith("`r`n`r`n")) { $ch = $s.ReadByte(); if ($ch -lt 0 -or $sb.Length -gt 8192) { throw '프록시 응답이 올바르지 않다' }; [void]$sb.Append([char]$ch) }
  $head = $sb.ToString().Split("`r")[0]
  if ($head -notmatch '^HTTP/1\.[01] 200') { throw "프록시가 연결을 거부했다: $head" }
} else {
  $s.Write([byte[]](5, 1, 0), 0, 3); $r = ReadN 2; if ($r[1] -ne 0) { throw 'SOCKS5 프록시가 인증 없는 연결을 받지 않는다' }
  $d = [Text.Encoding]::ASCII.GetBytes($Dest)
  $req = [byte[]](@(5, 1, 0, 3, $d.Length) + $d + @((($Port -shr 8) -band 255), ($Port -band 255)))
  $s.Write($req, 0, $req.Length); $h = ReadN 4; if ($h[1] -ne 0) { throw "SOCKS5 연결 실패(코드 $($h[1]))" }
  switch ($h[3]) { 1 { $null = ReadN 6 } 3 { $l = (ReadN 1)[0]; $null = ReadN ($l + 2) } 4 { $null = ReadN 18 } }
}
$in = [Console]::OpenStandardInput(); $out = [Console]::OpenStandardOutput()
$t1 = $in.CopyToAsync($s); $t2 = $s.CopyToAsync($out)
$k = [Threading.Tasks.Task]::WaitAny(@($t1, $t2))
if ($k -eq 0) { try { $c.Client.Shutdown([Net.Sockets.SocketShutdown]::Send) } catch {}; [void]$t2.Wait(5000) }
$out.Flush(); $c.Close()
"#;

/// 호스트에 접속하는 명령줄. 이 PC 는 셸, ssh 는 대화형 ssh
pub fn command_line(h: &Host) -> String {
    command_line_with(h, &HostOpts::default())
}

/// 호스트 설정(연결 유지·압축·전달·환경 변수·프록시)을 넣은 명령줄
pub fn command_line_with(h: &Host, o: &HostOpts) -> String {
    if h.kind.trim() != "ssh" {
        let sh = h.shell.trim();
        return match sh {
            "cmd" => "cmd.exe".into(),
            "pwsh" => "pwsh.exe -NoLogo".into(),
            "powershell" | "" if cfg!(windows) => "powershell.exe -NoLogo".into(),
            "" => String::new(),
            other => other.to_string(),
        };
    }
    let mut a = vec!["ssh".to_string()];
    let ro = crate::proc::route_opts(h);
    let mut i = 0;
    while i + 1 < ro.len() {
        a.push(ro[i].clone());
        a.push(quote(&ro[i + 1]));
        i += 2;
    }
    if o.keepalive > 0 {
        a.push("-o".into());
        a.push(format!("ServerAliveInterval={}", o.keepalive));
    }
    if o.compress {
        a.push("-C".into());
    }
    if o.agent {
        a.push("-A".into());
    }
    if o.x11 {
        a.push("-X".into());
    }
    for (t, src, dst) in &o.forwards {
        a.push(format!("-{t}"));
        a.push(if t == "D" { src.clone() } else { format!("{src}:{dst}") });
    }
    if !o.env.is_empty() {
        let pairs: Vec<String> = o.env.iter().map(|(k, v)| if v.contains(' ') { format!("{k}=\"{v}\"") } else { format!("{k}={v}") }).collect();
        a.push("-o".into());
        a.push(quote(&format!("SetEnv={}", pairs.join(" "))));
    }
    // 프록시. 경유 호스트가 있으면 경유가 우선. macOS·Linux 는 nc, Windows 는 기본 ssh 에 nc 가 없어 설정 앱이 쓰는 proxy.ps1(%d 는 ssh 가 홈 폴더로 바꾼다)
    if !o.proxy_type.is_empty() && h.jump_via.is_none() {
        a.push("-o".into());
        a.push(quote(&proxy_command(&o.proxy_type, &o.proxy, cfg!(windows))));
    }
    let port = h.port.trim();
    if !port.is_empty() && port != "22" {
        a.push("-p".into());
        a.push(port.into());
    }
    let id = h.identity_file.trim();
    if !id.is_empty() {
        a.push("-i".into());
        a.push(quote(id));
    }
    a.push(format!("{}@{}", h.user.trim(), h.host.trim()));
    a.join(" ")
}

fn utf16_b64(s: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>())
}

/// Claude 에 줄 권한 인자. 호스트에 적어 둔 값만 쓰고, 비어 있으면 그 창에서 Claude 가 묻게 둔다
fn claude_flags(h: &Host) -> &'static str {
    match h.claude_permissions.trim() {
        "skip" => " --dangerously-skip-permissions",
        "accept_edits" => " --permission-mode acceptEdits",
        _ => "",
    }
}

/// 접속 후 명령(ssh 만). 빈 줄과 주석은 뺀다
pub fn startup_lines(h: &Host) -> Vec<&str> {
    if h.kind.trim() != "ssh" {
        return Vec::new();
    }
    h.startup.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
}

/// ~/ 로 시작하면 홈으로 풀리게 두고 나머지는 인용한다
fn sh_path(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(r) => format!("\"$HOME\"/{}", crate::proc::sh_quote(r)),
        None if p == "~" => "\"$HOME\"".into(),
        None => crate::proc::sh_quote(p),
    }
}

/// 작업 폴더로 가서 Claude Code 를 열고, 끝나면 셸로 남는 스크립트(macOS·Linux)
fn claude_sh(h: &Host) -> String {
    let bin = if h.claude.trim().is_empty() { "claude" } else { h.claude.trim() };
    let mut s = String::from("unset CLAUDY_RUN\nPATH=\"$HOME/.local/bin:$HOME/.claude/local:$PATH:/opt/homebrew/bin:/usr/local/bin\"; export PATH\nok=1\n");
    if !h.workdir.trim().is_empty() {
        s.push_str(&format!("cd {} || ok=0\n", sh_path(h.workdir.trim())));
    }
    let up = startup_lines(h);
    if !up.is_empty() {
        s.push_str(&format!("[ $ok = 1 ] && {{\n{}\n}} || ok=0\n", up.join(" &&\n")));
    }
    s.push_str(&format!(
        "if [ $ok = 1 ]; then\n{}{}\n[ $? = 127 ] && echo 'Claude Code 가 없습니다. Claudy 의 「연결」에서 「설치」를 누르거나, 「Claude Code」 화면에 적은 실행 파일이 맞는지 보세요.'\nelse echo '작업 폴더나 접속 후 명령에서 멈춰 Claude Code 를 열지 않았습니다.'\nfi\nexec \"${{SHELL:-/bin/sh}}\" -l\n",
        sh_path(bin),
        claude_flags(h)
    ));
    s
}

fn claude_sh_line(h: &Host) -> String {
    login_sh(&claude_sh(h))
}

/// 스크립트를 어떤 로그인 셸에서도 그대로 전해지는 한 줄로. 로그인 셸로 돌려 사용자의 PATH 를 쓴다
pub fn login_sh(script: &str) -> String {
    use base64::Engine;
    let outer = format!(
        "CLAUDY_RUN={}; export CLAUDY_RUN\ncase \"$SHELL\" in */bash|*/zsh) S=$SHELL;; *) S=/bin/sh;; esac\nexec \"$S\" -lc 'eval \"$CLAUDY_RUN\"'\n",
        crate::proc::sh_quote(script)
    );
    format!("/bin/sh -c 'eval \"$(echo {} | base64 -d)\"'", base64::engine::general_purpose::STANDARD.encode(outer))
}

/// Windows 쪽 스크립트. 창은 -NoExit 로 남는다
fn claude_ps(h: &Host) -> String {
    let sq = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let bin = if h.claude.trim().is_empty() { "claude" } else { h.claude.trim() };
    let mut s = String::from("$env:Path = \"$env:USERPROFILE\\.local\\bin;$env:Path\"\n$ok = $true\n");
    if !h.workdir.trim().is_empty() {
        s.push_str(&format!("try {{ Set-Location -LiteralPath {} -ErrorAction Stop }} catch {{ $ok = $false }}\n", sq(h.workdir.trim())));
    }
    for l in startup_lines(h) {
        s.push_str(&format!("if ($ok) {{\n{l}\nif (-not $?) {{ $ok = $false }}\n}}\n"));
    }
    s.push_str(&format!(
        "if (-not $ok) {{ Write-Host '작업 폴더나 접속 후 명령에서 멈춰 Claude Code 를 열지 않았습니다.' }}\nelseif (-not (Get-Command {b} -ErrorAction SilentlyContinue)) {{ Write-Host 'Claude Code 가 없습니다. Claudy 의 「연결」에서 「설치」를 누르거나, 「Claude Code」 화면에 적은 실행 파일이 맞는지 보세요.' }}\nelse {{ & {b}{} }}\n",
        claude_flags(h),
        b = sq(bin)
    ));
    s
}

/// 접속 후 명령을 실행하고 셸로 남는 원격 명령. 없으면 빈 글(그냥 셸)
pub fn startup_command(h: &Host) -> String {
    let up = startup_lines(h);
    if up.is_empty() {
        String::new()
    } else if h.remote_windows() {
        format!("powershell -NoLogo -NoExit -EncodedCommand {}", utf16_b64(&up.join("\n")))
    } else {
        format!("{}\nexec \"${{SHELL:-/bin/sh}}\" -l", up.join(" &&\n"))
    }
}

/// 그 PC 에서 실행할 Claude Code 명령. 작업 폴더, 접속 후 명령, 권한 설정이 들어 있다
pub fn claude_remote(h: &Host) -> String {
    // 승인한 기기에는 그 PC 에 정해 둔 작업 폴더, 접속 후 명령, 권한으로 열게 한다
    if h.link().is_some() && h.workdir.trim().is_empty() && startup_lines(h).is_empty() {
        return "claudy:claude".into();
    }
    if h.remote_windows() || (h.kind.trim() != "ssh" && cfg!(windows)) {
        format!("powershell -NoLogo -NoExit -EncodedCommand {}", utf16_b64(&claude_ps(h)))
    } else {
        claude_sh_line(h)
    }
}

/// 호스트에서 Claude Code 를 대화형으로 여는 명령줄. ssh 는 화면이 있는 접속(-t)으로 연다
pub fn claude_command_line(h: &Host, o: &HostOpts) -> String {
    let remote = claude_remote(h);
    if h.kind.trim() != "ssh" {
        return remote;
    }
    let base = command_line_with(h, o);
    let remote = if cfg!(windows) { quote(&remote) } else { crate::proc::sh_quote(&remote) };
    format!("ssh -t{} {remote}", base.strip_prefix("ssh").unwrap_or(&base))
}

/// 터미널 창 이름
fn title(h: &Host, claude: bool) -> String {
    format!("{PREFIX}{}{}", h.name, if claude { " · Claude" } else { "" })
}

/// Windows Terminal 조각 설정 내용
pub fn wt_fragment(cfg: &Value, dir: &Path, hosts: &[Host]) -> Value {
    let mut schemes: BTreeMap<String, Value> = BTreeMap::new();
    let mut profiles = Vec::new();
    for h in hosts {
        let t = theme_for(cfg, dir, &h.name);
        let sname = format!("{PREFIX}{}", t.name);
        let mut s = serde_json::Map::new();
        s.insert("name".into(), json!(sname));
        for (k, c) in KEYS.iter().zip(&t.colors) {
            s.insert((*k).into(), json!(c));
        }
        schemes.insert(sname.clone(), Value::Object(s));
        let mut p = json!({
            "name": title(h, false),
            "guid": guid(&h.name),
            "commandline": command_line_with(h, &opts_for(cfg, &h.name)),
            "colorScheme": sname,
            "font": {"face": if t.font.is_empty() { default_font().to_string() } else { t.font.clone() }, "size": if t.size == 0 { default_size() } else { t.size }},
            "opacity": t.opacity,
            "useAcrylic": false,
            "hidden": false,
        });
        let o = opts_for(cfg, &h.name);
        if o.history > 0 {
            p["historySize"] = json!(o.history);
        }
        if !o.cursor.is_empty() {
            p["cursorShape"] = json!(o.cursor);
        }
        if !o.bell.is_empty() {
            p["bellStyle"] = json!(if o.bell == "all" { json!(["audible", "window", "taskbar"]) } else { json!(o.bell) });
        }
        if !o.close.is_empty() {
            p["closeOnExit"] = json!(o.close);
        }
        if let Some(bp) = bg_path(dir, &t.bg_image) {
            p["backgroundImage"] = json!(bp.display().to_string());
            p["backgroundImageOpacity"] = json!((t.bg_opacity as f64) / 100.0);
            p["backgroundImageStretchMode"] = json!(t.bg_stretch);
            p["backgroundImageAlignment"] = json!(t.bg_align);
        }
        let mut c = p.clone();
        c["name"] = json!(title(h, true));
        c["guid"] = json!(guid(&format!("{}\nclaude", h.name)));
        c["commandline"] = json!(claude_command_line(h, &o));
        profiles.push(p);
        profiles.push(c);
    }
    json!({"$help": "Claudy 설정 앱이 만든 파일입니다. Claudy 의 「터미널」 화면에서 고칩니다.", "profiles": profiles, "schemes": schemes.into_values().collect::<Vec<_>>()})
}

fn wt_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Microsoft").join("Windows Terminal").join("Fragments").join("Claudy"))
}

/// macOS 프로필 파일 폴더
pub fn mac_dir(dir: &Path) -> PathBuf {
    dir.join("terminal").join("mac")
}

pub fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '.' || c == '_' { c } else { '_' }).collect()
}

/// macOS 명령. 세션 기록을 켜면 script 로 감싸 <데이터 폴더>/terminal/logs/호스트_날짜.log 에 남긴다
pub fn mac_command(dir: &Path, h: &Host, o: &HostOpts, claude: bool) -> String {
    let c = if claude { claude_command_line(h, o) } else { command_line_with(h, o) };
    if !o.log {
        return c;
    }
    let ld = dir.join("terminal").join("logs");
    let _ = fs::create_dir_all(&ld);
    let inner = if c.is_empty() { "$SHELL -l".to_string() } else { c };
    format!("/bin/zsh -c 'script -q \"{}/{}_$(date +%Y%m%d-%H%M%S).log\" {}'", ld.display(), safe_name(&h.name), inner.replace('\'', "'\\''"))
}

fn mac_file(dir: &Path, h: &Host, claude: bool) -> PathBuf {
    mac_dir(dir).join(format!("{}{}.terminal", safe_name(&h.name), if claude { "·claude" } else { "" }))
}

/// 터미널 프로그램에 적용
pub fn apply(dir: &Path, cfg: &Value, hosts: &[Host]) -> Result<(), String> {
    if cfg!(windows) {
        let Some(d) = wt_dir() else { return Err("LOCALAPPDATA 를 찾지 못했습니다".into()) };
        fs::create_dir_all(&d).map_err(|e| format!("Windows Terminal 설정 폴더를 만들지 못했습니다: {e}"))?;
        let td = dir.join("terminal");
        let _ = fs::create_dir_all(&td);
        let _ = fs::write(td.join("proxy.ps1"), format!("\u{feff}{PROXY_PS}"));
        let body = serde_json::to_string_pretty(&wt_fragment(cfg, dir, hosts)).unwrap();
        fs::write(d.join("claudy.json"), body).map_err(|e| format!("Windows Terminal 설정을 쓰지 못했습니다: {e}"))?;
        Ok(())
    } else if cfg!(target_os = "macos") {
        let spec: Vec<Value> = hosts
            .iter()
            .flat_map(|h| [(h, false), (h, true)])
            .map(|(h, claude)| {
                let t = theme_for(cfg, dir, &h.name);
                json!({
                    "file": mac_file(dir, h, claude).display().to_string(),
                    "name": title(h, claude),
                    "command": mac_command(dir, h, &opts_for(cfg, &h.name), claude),
                    "close": match opts_for(cfg, &h.name).close.as_str() { "always" => 0, "never" => 2, "graceful" => 1, _ => -1 },
                    "colors": t.colors,
                    "font": if t.font.is_empty() { default_font().to_string() } else { t.font.clone() },
                    "size": if t.size == 0 { default_size() } else { t.size },
                    "opacity": t.opacity,
                })
            })
            .collect();
        fs::create_dir_all(mac_dir(dir)).map_err(|e| e.to_string())?;
        let sp = mac_dir(dir).join("spec.json");
        fs::write(&sp, serde_json::to_string(&spec).unwrap()).map_err(|e| e.to_string())?;
        let js = mac_dir(dir).join("make.js");
        fs::write(&js, MAC_JS).map_err(|e| e.to_string())?;
        let out = std::process::Command::new("/usr/bin/osascript").arg("-l").arg("JavaScript").arg(&js).arg(&sp).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("터미널 앱 프로필을 만들지 못했습니다: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(())
    } else {
        Ok(())
    }
}

/// Linux 는 배포판마다 터미널이 달라 있는 것을 차례로 찾는다. 명령은 실행 파일로 써 두어 인용 차이를 없앤다
#[cfg(target_os = "linux")]
fn open_linux(dir: &Path, h: &Host, claude: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let o = opts_for(&load(dir), &h.name);
    let c = if claude { claude_command_line(h, &o) } else { command_line_with(h, &o) };
    let d = dir.join("terminal").join("linux");
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let f = d.join(format!("{}{}.sh", safe_name(&h.name), if claude { "-claude" } else { "" }));
    fs::write(&f, format!("#!/bin/sh\n{}\n", if c.is_empty() { "exec \"${SHELL:-/bin/sh}\" -l".to_string() } else { c })).map_err(|e| e.to_string())?;
    fs::set_permissions(&f, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    for (t, a) in [("x-terminal-emulator", "-e"), ("gnome-terminal", "--"), ("konsole", "-e"), ("xfce4-terminal", "-x"), ("xterm", "-e")] {
        if let Ok(mut c) = std::process::Command::new(t).arg(a).arg(&f).spawn() {
            std::thread::spawn(move || c.wait());
            return Ok(());
        }
    }
    Err("터미널 프로그램을 찾지 못했습니다. gnome-terminal 이나 xterm 을 설치하세요".into())
}

/// 호스트 터미널 열기. claude 면 그 안에서 Claude Code 까지 연다
pub fn open(dir: &Path, h: &Host, claude: bool) -> Result<(), String> {
    if cfg!(windows) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let r = std::process::Command::new("cmd")
                .args(["/C", "start", "", "wt.exe", "-p"])
                .arg(title(h, claude))
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            return r.map(|_| ()).map_err(|e| format!("Windows Terminal 을 열지 못했습니다: {e}"));
        }
        #[allow(unreachable_code)]
        Ok(())
    } else if cfg!(target_os = "macos") {
        let f = mac_file(dir, h, claude);
        if !f.is_file() {
            return Err("프로필 파일이 없습니다. 테마를 한 번 고르면 만들어집니다".into());
        }
        std::process::Command::new("/usr/bin/open").arg("-a").arg("Terminal").arg(&f).spawn().map(|_| ()).map_err(|e| e.to_string())
    } else {
        #[cfg(target_os = "linux")]
        return open_linux(dir, h, claude);
        #[allow(unreachable_code)]
        Err("이 운영체제에서는 터미널 열기를 지원하지 않습니다".into())
    }
}

/// 온라인 목록 받기. GitHub 저장소의 Windows Terminal 용 구성표를 curl 로 한꺼번에 받는다.
/// 허가가 확인되지 않은 구성표도 들어 있으므로 사용자가 직접 받은 것으로 두고, 배포본에는 넣지 않는다.
pub fn fetch_online(dir: &Path) -> Result<usize, String> {
    const REPO: &str = "mbadolato/iTerm2-Color-Schemes";
    let tmp = dir.join("terminal").join("dl");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let tree = curl(&[&format!("https://api.github.com/repos/{REPO}/git/trees/master?recursive=1")])?;
    let tv: Value = serde_json::from_slice(&tree).map_err(|_| "목록을 읽지 못했습니다".to_string())?;
    let have: std::collections::HashSet<String> = builtins().into_iter().map(|t| t.name).collect();
    let mut cfgf = String::new();
    let mut n = 0;
    for e in tv["tree"].as_array().cloned().unwrap_or_default() {
        let p = e["path"].as_str().unwrap_or("");
        let Some(file) = p.strip_prefix("windowsterminal/") else { continue };
        let Some(stem) = file.strip_suffix(".json") else { continue };
        if have.contains(stem) || file.contains('/') {
            continue;
        }
        let url = format!("https://raw.githubusercontent.com/{REPO}/master/windowsterminal/{}", pct(file));
        cfgf.push_str(&format!("url = \"{url}\"\noutput = \"{}\"\n", tmp.join(format!("{n}.json")).display().to_string().replace('\\', "/")));
        n += 1;
    }
    if n == 0 {
        return Err("받을 구성표가 없습니다".into());
    }
    let cf = tmp.join("list.txt");
    fs::write(&cf, cfgf).map_err(|e| e.to_string())?;
    let cfs = cf.display().to_string();
    let _ = curl(&["--parallel", "--parallel-max", "16", "-K", &cfs]);
    let mut rows: Vec<Vec<String>> = Vec::new();
    for i in 0..n {
        let Ok(s) = fs::read_to_string(tmp.join(format!("{i}.json"))) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&s) else { continue };
        let mut r = vec![v["name"].as_str().unwrap_or("").to_string()];
        for k in KEYS {
            r.push(v[k].as_str().unwrap_or("").trim_start_matches('#').to_lowercase());
        }
        if !r[0].is_empty() && r[1..].iter().all(|c| c.len() == 6 && c.chars().all(|x| x.is_ascii_hexdigit())) {
            rows.push(r);
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    rows.sort_by_key(|r| r[0].to_lowercase());
    rows.dedup_by(|a, b| a[0] == b[0]);
    fs::write(online_file(dir), serde_json::to_string(&rows).unwrap()).map_err(|e| e.to_string())?;
    Ok(rows.len())
}

fn pct(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub(crate) fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut c = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-sSL", "--fail", "--proto", "=https", "--proto-redir", "=https", "--tlsv1.2", "--max-time", "180", "-A", "Claudy"]).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let o = c.output().map_err(|e| format!("curl 을 실행하지 못했습니다: {e}"))?;
    if !o.status.success() && o.stdout.is_empty() {
        return Err(format!("내려받지 못했습니다: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(o.stdout)
}

/// macOS 터미널 앱 프로필(.terminal) 생성기. NSColor·NSFont 를 NSKeyedArchiver 로 넣어야 해서 JXA 로 만든다
const MAC_JS: &str = r#"ObjC.import('Foundation');ObjC.import('AppKit');
function run(argv){
 const spec=JSON.parse($.NSString.stringWithContentsOfFileEncodingError(argv[0],$.NSUTF8StringEncoding,null).js);
 const K=['BackgroundColor','TextColor','CursorColor','SelectionColor','ANSIBlackColor','ANSIRedColor','ANSIGreenColor','ANSIYellowColor','ANSIBlueColor','ANSIMagentaColor','ANSICyanColor','ANSIWhiteColor','ANSIBrightBlackColor','ANSIBrightRedColor','ANSIBrightGreenColor','ANSIBrightYellowColor','ANSIBrightBlueColor','ANSIBrightMagentaColor','ANSIBrightCyanColor','ANSIBrightWhiteColor'];
 const arch=o=>$.NSKeyedArchiver.archivedDataWithRootObjectRequiringSecureCodingError(o,false,null);
 spec.forEach(s=>{
  const d=$.NSMutableDictionary.dictionary;
  s.colors.forEach((h,i)=>{const n=parseInt(h.slice(1),16);const a=i===0?s.opacity/100:1;
   d.setObjectForKey(arch($.NSColor.colorWithSRGBRedGreenBlueAlpha((n>>16&255)/255,(n>>8&255)/255,(n&255)/255,a)),K[i]);});
  let f=$.NSFont.fontWithNameSize(s.font,s.size);if(f.isNil())f=$.NSFont.monospacedSystemFontOfSizeWeight(s.size,0);
  d.setObjectForKey(arch(f),'Font');
  d.setObjectForKey(s.name,'name');d.setObjectForKey('Window Settings','type');d.setObjectForKey('2.07','ProfileCurrentVersion');
  if(s.command){d.setObjectForKey(s.command,'CommandString');d.setObjectForKey(true,'RunCommandAsShell');}
  if(s.close>=0)d.setObjectForKey(s.close,'shellExitAction');
  d.writeToFileAtomically(s.file,true);
 });
 return 'ok '+spec.length;
}"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, kind: &str) -> Host {
        let mut h = Host::default();
        h.name = name.into();
        h.kind = kind.into();
        h.user = "u".into();
        h.host = "example.com".into();
        h.port = "2222".into();
        h
    }

    #[test]
    fn proxy_command_per_os() {
        assert_eq!(proxy_command("socks5", "10.0.0.1:1080", false), "ProxyCommand=nc -X 5 -x 10.0.0.1:1080 %h %p");
        assert_eq!(proxy_command("http", "p:8080", false), "ProxyCommand=nc -X connect -x p:8080 %h %p");
        let w = proxy_command("http", "p:8080", true);
        assert!(w.contains(r"%d\.claudy\terminal\proxy.ps1") && w.contains("-Type http -Proxy p:8080 -Dest %h -Port %p"));
        assert!(!PROXY_PS.contains(" RD ") && PROXY_PS.contains("ReadN"), "rd 는 Remove-Item 별칭이라 함수 이름으로 쓰지 않는다");
    }

    #[test]
    fn builtins_load() {
        let b = builtins();
        assert!(b.len() >= 260, "{}", b.len());
        assert!(b.iter().any(|t| t.name == DEFAULT_THEME));
        assert!(b.iter().all(|t| t.colors.len() == 20 && t.colors.iter().all(|c| hex_ok(c))));
    }

    #[test]
    fn guid_is_stable_and_valid() {
        let g = guid("winpc");
        assert_eq!(g, guid("winpc"));
        assert_ne!(g, guid("this-pc"));
        assert_eq!(g.len(), 38);
        assert_eq!(&g[15..16], "4");
    }

    #[test]
    fn set_validates_and_fragment_uses_host_theme() {
        let d = std::env::temp_dir().join(format!("claudy-term-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let mut c = json!({"name": "내 테마", "font": "D2Coding", "size": 14, "opacity": 90});
        for (k, col) in KEYS.iter().zip(builtins()[0].colors.iter()) {
            c[*k] = json!(col);
        }
        let hosts = vec![host("srv", "ssh"), host("this-pc", "local")];
        let bad = json!({"custom": [json!({"name": "x", "background": "red"})]});
        assert!(set(&d, &bad, &[]).is_err());
        let v = set(&d, &json!({"custom": [c], "hosts": {"srv": "내 테마", "this-pc": ""}}), &[]).unwrap();
        assert_eq!(v["hosts"]["srv"], "내 테마");
        assert!(v["hosts"].get("this-pc").is_none());
        let cfg = load(&d);
        let f = wt_fragment(&cfg, &d, &hosts);
        let p = &f["profiles"][0];
        assert_eq!(p["name"], "Claudy · srv");
        assert_eq!(p["colorScheme"], "Claudy · 내 테마");
        assert_eq!(p["font"]["face"], "D2Coding");
        assert_eq!(p["opacity"], 90);
        assert!(p["commandline"].as_str().unwrap().starts_with("ssh -p 2222 u@example.com"));
        assert_eq!(f["profiles"][2]["colorScheme"], format!("Claudy · {DEFAULT_THEME}"));
        assert_eq!(f["schemes"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn host_opts_to_command_and_profile() {
        let d = std::env::temp_dir().join(format!("claudy-termopt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let o = json!({"history": 20000, "cursor": "bar", "bell": "window", "close": "never", "keepalive": 30, "compress": true, "agent": true,
            "forwards": [{"t": "L", "src": "8080", "dst": "localhost:80"}, {"t": "D", "src": "1080"}], "env": [{"k": "LANG", "v": "ko_KR.UTF-8"}]});
        assert!(set(&d, &json!({"hostOpts": {"srv": {"forwards": [{"t": "L", "src": "x", "dst": "a:1"}]}}}), &[]).is_err());
        assert!(set(&d, &json!({"hostOpts": {"srv": {"env": [{"k": "1A", "v": "x"}]}}}), &[]).is_err());
        set(&d, &json!({"hostOpts": {"srv": o}}), &[]).unwrap();
        let cfg = load(&d);
        let h = host("srv", "ssh");
        let c = command_line_with(&h, &opts_for(&cfg, "srv"));
        for part in ["-o ServerAliveInterval=30", " -C", " -A", "-L 8080:localhost:80", "-D 1080", "SetEnv=LANG=ko_KR.UTF-8", "u@example.com"] {
            assert!(c.contains(part), "{c} / {part}");
        }
        let f = wt_fragment(&cfg, &d, &[h]);
        let p = &f["profiles"][0];
        assert_eq!(p["historySize"], 20000);
        assert_eq!(p["cursorShape"], "bar");
        assert_eq!(p["bellStyle"], "window");
        assert_eq!(p["closeOnExit"], "never");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn claude_command_keeps_permissions_explicit() {
        let mut h = host("a", "local");
        h.claude_permissions = String::new();
        assert!(!claude_sh(&h).contains("permission"));
        h.claude_permissions = "skip".into();
        assert!(claude_sh(&h).contains("--dangerously-skip-permissions"));
        h.claude_permissions = "accept_edits".into();
        assert!(claude_ps(&h).contains("--permission-mode acceptEdits"));
        h.startup = "exit 1".into();
        assert!(!claude_sh(&h).contains("exit 1"), "접속 후 명령은 ssh 에서만");
        let mut r = host("b", "ssh");
        r.claude_permissions = String::new();
        let c = claude_command_line(&r, &HostOpts::default());
        assert!(c.starts_with("ssh -t ") && c.contains("base64 -d"), "{c}");
        r.shell = "powershell".into();
        assert!(claude_command_line(&r, &HostOpts::default()).contains("-NoExit -EncodedCommand"));
    }

    /// 만든 한 줄을 실제 셸 두 겹(ssh 가 하는 것처럼)으로 돌려 본다. 작업 폴더의 따옴표·공백도 그대로 전해져야 한다
    #[cfg(unix)]
    #[test]
    fn claude_line_runs_through_shells() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("claudy cl'aude-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let bin = d.join("fake claude");
        fs::write(&bin, "#!/bin/sh\necho \"RUN [$PWD] [$*]\"\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let mut h = host("a", "local");
        h.claude = bin.display().to_string();
        h.workdir = d.display().to_string();
        h.claude_permissions = "accept_edits".into();
        let run = |h: &Host| {
            let mut out = String::new();
            for sh in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
                if !Path::new(sh).exists() {
                    continue;
                }
                let o = std::process::Command::new("/bin/sh").arg("-c").arg(format!("{sh} -c {}", crate::proc::sh_quote(&claude_sh_line(h)))).env("SHELL", sh).stdin(std::process::Stdio::null()).output().unwrap();
                let t = String::from_utf8_lossy(&o.stdout).to_string();
                out.push_str(&format!("{sh}: {t}{}\n", String::from_utf8_lossy(&o.stderr)));
            }
            out
        };
        let real = fs::canonicalize(&d).unwrap();
        let o = run(&h);
        let shells = ["/bin/sh", "/bin/bash", "/bin/zsh"].iter().filter(|s| Path::new(s).exists()).count();
        let hit = o.lines().filter(|l| l.contains("RUN [") && l.contains("--permission-mode acceptEdits") && (l.contains(&d.display().to_string()) || l.contains(&real.display().to_string()))).count();
        assert_eq!(hit, shells, "{o}");
        h.workdir = "/없는/폴더".into();
        let o = run(&h);
        assert!(!o.contains("RUN [") && o.contains("열지 않았습니다"), "{o}");
        h.workdir = String::new();
        h.claude = "claudy-no-such-claude".into();
        assert!(run(&h).contains("Claude Code 가 없습니다"));
        let _ = fs::remove_dir_all(&d);
    }

    /// 실제 ssh 로 확인한다. files.rs 의 real_round_trip 과 같은 환경 변수를 쓴다
    #[cfg(unix)]
    #[test]
    fn claude_line_runs_over_real_ssh() {
        let Ok(v) = std::env::var("CLAUDY_SFTP_TEST") else { return };
        let p: Vec<&str> = v.split(':').collect();
        let (user, addr) = p[0].split_once('@').unwrap();
        let mut h = host("t", "ssh");
        (h.host, h.user, h.port, h.identity_file) = (addr.into(), user.into(), p[1].into(), p[2].into());
        h.claude = "/bin/echo".into();
        h.claude_permissions = "accept_edits".into();
        h.workdir = "/usr".into();
        h.startup = "cd lib\nA='공백 있는 값'".into();
        let c = claude_command_line(&h, &HostOpts::default()).replacen("ssh -t", "ssh -tt -o StrictHostKeyChecking=accept-new", 1);
        // 작업 폴더에서 시작해 접속 후 명령까지 지난 뒤 claude 자리의 echo 가 돈다. 끝난 셸에는 pwd 를 보낸다
        let mut ch = std::process::Command::new("/bin/sh").arg("-c").arg(c).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        use std::io::Write;
        ch.stdin.take().unwrap().write_all(b"echo \"[$PWD]\"; exit\n").unwrap();
        let o = String::from_utf8_lossy(&ch.wait_with_output().unwrap().stdout).to_string();
        assert!(o.contains("--permission-mode acceptEdits") && o.contains("[/usr/lib]"), "{o}");
    }

    #[test]
    fn bg_import_and_path_guard() {
        let d = std::env::temp_dir().join(format!("claudy-termbg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let src = d.join("a.png");
        fs::write(&src, b"\x89PNG....").unwrap();
        let n = import_bg(&d, &src).unwrap();
        assert!(bg_path(&d, &n).is_some());
        assert!(bg_path(&d, "../terminal.json").is_none());
        assert!(import_bg(&d, &d.join("x.txt")).is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
