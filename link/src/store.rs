//! 이 기기의 보관 폴더(~/.claudy/link). 설정, 승인한 기기 목록, 상태 파일을 둔다.
//! 비밀값(기기 개인 키, 갱신 토큰, 클라이언트 보안 값)은 secret 모듈로 따로 둔다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::secret::Backend;
use crate::util;

pub const GOOGLE_AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_JWKS: &str = "https://www.googleapis.com/oauth2/v3/certs";
pub const GOOGLE_ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];

/// 로그인 서비스 하나. 새 서비스는 아래 표에 한 줄을 더하고, 연결 서비스(cloud/wrangler.toml)의 LOGINS 에도 적는다
pub struct Idp {
    pub key: &'static str,
    /// 화면에 쓰는 이름
    pub label: &'static str,
    pub auth: &'static str,
    pub token: &'static str,
    pub jwks: &'static str,
    pub issuer: &'static str,
    pub scope: &'static str,
    /// 구글 데스크톱 앱 말고는 등록한 주소로만 되돌려 준다. 그래서 포트를 고정한다. 0 이면 아무 포트나
    pub port: u16,
    /// http 주소로는 되돌려 주지 않아 연결 서비스의 /cb 를 거친다
    pub via_cloud: bool,
    /// 갱신 토큰을 주지 않는다. 첫 로그인 토큰으로 연결 서비스의 이어 붙기 표를 받아 쓴다
    pub once: bool,
    built: Option<&'static str>,
}

pub const CALLBACK_PORT: u16 = 47099;

// 네이버·카카오는 각 서비스의 /.well-known/openid-configuration, 메타는 Facebook 로그인의 OIDC 문서에 적힌 값이다
pub static IDPS: [Idp; 4] = [
    Idp { key: "google", label: "구글", auth: GOOGLE_AUTH, token: GOOGLE_TOKEN, jwks: GOOGLE_JWKS, issuer: GOOGLE_ISSUERS[0], scope: "openid email profile", port: 0, via_cloud: false, once: false, built: option_env!("CLAUDY_GOOGLE_CLIENT_ID") },
    Idp { key: "naver", label: "네이버", auth: "https://nid.naver.com/oauth2/authorize", token: "https://nid.naver.com/oauth2/token", jwks: "https://nid.naver.com/oauth2/jwks", issuer: "https://nid.naver.com", scope: "openid", port: CALLBACK_PORT, via_cloud: false, once: false, built: option_env!("CLAUDY_NAVER_CLIENT_ID") },
    Idp { key: "kakao", label: "카카오", auth: "https://kauth.kakao.com/oauth/authorize", token: "https://kauth.kakao.com/oauth/token", jwks: "https://kauth.kakao.com/.well-known/jwks.json", issuer: "https://kauth.kakao.com", scope: "openid", port: CALLBACK_PORT, via_cloud: false, once: false, built: option_env!("CLAUDY_KAKAO_CLIENT_ID") },
    Idp { key: "meta", label: "메타", auth: "https://www.facebook.com/dialog/oauth", token: "https://graph.facebook.com/oauth/access_token", jwks: "https://www.facebook.com/.well-known/oauth/openid/jwks/", issuer: "https://www.facebook.com", scope: "openid", port: CALLBACK_PORT, via_cloud: true, once: true, built: option_env!("CLAUDY_META_CLIENT_ID") },
];

/// 모르는 이름이면 구글
pub fn idp(key: &str) -> &'static Idp {
    IDPS.iter().find(|i| i.key == key.trim()).unwrap_or(&IDPS[0])
}

/// 받는 쪽이 내줄 수 있는 서비스 이름. 이 밖의 이름은 거절한다
pub const SERVICES: [&str; 4] = ["ssh", "rdp", "desk", SHELL];
/// 비밀번호 없이 터미널과 파일을 내주는 서비스. 승인한 휴대기기가 쓴다
pub const SHELL: &str = "shell";
/// 나가는 통로로 붙을 수 있는 서비스. 휴대폰 조작(phone)은 휴대폰만 내준다
pub const REACH: [&str; 5] = ["ssh", "rdp", "desk", crate::phone::SERVICE, SHELL];
const PORT_BASE: u16 = 47100;

pub const SECRET_DEVICE_KEY: &str = "device_key";
pub const SECRET_REFRESH: &str = "refresh_token";
pub const SECRET_CLIENT: &str = "client_secret";
pub const SECRET_NAVER_CLIENT: &str = "naver_client_secret";

/// 빌드할 때 넣은 값. 비어 있으면 없는 것으로 본다
fn built(v: Option<&'static str>) -> String {
    v.unwrap_or("").trim().to_string()
}

fn default_services() -> BTreeMap<String, u16> {
    BTreeMap::from([("ssh".to_string(), 22u16)])
}

/// 파일전송으로 열어 둔 폴더. 상대에게는 / 아래의 이름으로만 보인다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    pub path: String,
    /// 받기도 한다. 거짓이면 읽기만 내준다
    #[serde(default)]
    pub write: bool,
}

impl Settings {
    /// 폴더를 연다. 이미 연 폴더면 받기 여부만 바꾼다. 이름이 겹치면 번호를 붙인다
    pub fn share(&mut self, path: &str, write: bool) -> Result<(), String> {
        let p = std::fs::canonicalize(path).map_err(|e| format!("폴더를 열지 못했습니다: {e}"))?;
        if !p.is_dir() {
            return Err("폴더를 고르세요".into());
        }
        let path = p.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        if let Some(s) = self.shares.iter_mut().find(|s| s.path == path) {
            s.write = write;
            return Ok(());
        }
        let base = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.chars().filter(|c| c.is_alphanumeric()).collect());
        let base = if base.is_empty() { "폴더".to_string() } else { base };
        let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|n| self.shares.iter().all(|s| s.name != *n)).unwrap_or(base.clone());
        self.shares.push(Share { name, path, write });
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// 중개 서버 주소(wss://…/ 또는 시험용 ws://127.0.0.1:포트)
    #[serde(default)]
    pub relay_url: String,
    /// 구글 OAuth 클라이언트 ID(데스크톱 앱)
    #[serde(default)]
    pub client_id: String,
    /// 네이버 애플리케이션 Client ID
    #[serde(default)]
    pub naver_client_id: String,
    /// 로그인에 쓰는 서비스(IDPS 의 key). 비면 구글
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub auth_url: String,
    #[serde(default)]
    pub token_url: String,
    /// 다른 기기가 이 PC 로 들어오는 것을 받는다. 기본 꺼짐
    #[serde(default)]
    pub accept_incoming: bool,
    /// 받기를 사용자가 직접 켜거나 껐다. 그 뒤로는 로그인이 받기를 바꾸지 않는다
    #[serde(default)]
    pub accept_chosen: bool,
    /// 이 PC 로 들어오지 못하게 한 기기. 이 PC 에서 그 기기로 가는 것은 그대로 된다
    #[serde(default)]
    pub refused: std::collections::BTreeSet<String>,
    /// 받을 때 허용할 서비스와 이 PC 의 포트(127.0.0.1 만)
    #[serde(default = "default_services")]
    pub services: BTreeMap<String, u16>,
    /// 파일전송으로 열어 둘 폴더. 비면 이 PC 의 모든 폴더를 연다
    #[serde(default)]
    pub shares: Vec<Share>,
    /// 파일만 주고받게 한 기기. 명령 창, 원격 화면, 다른 PC 로 가는 길은 열지 않는다
    #[serde(default)]
    pub files_only: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub device_name: String,
    /// 시험용. 로그인할 계정 힌트(모의 로그인 서버에서 계정을 가른다)
    #[serde(default)]
    pub login_hint: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            relay_url: String::new(),
            client_id: String::new(),
            naver_client_id: String::new(),
            provider: String::new(),
            auth_url: String::new(),
            token_url: String::new(),
            accept_incoming: false,
            refused: Default::default(),
            accept_chosen: false,
            services: default_services(),
            shares: Vec::new(),
            files_only: Default::default(),
            device_name: String::new(),
            login_hint: String::new(),
        }
    }
}

/// 이 컴퓨터의 이름. macOS 는 공유 설정의 이름, Linux 는 /etc/hostname, Windows 는 COMPUTERNAME
fn computer_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let own = if cfg!(target_os = "macos") {
            std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        } else if cfg!(windows) {
            std::env::var("COMPUTERNAME").ok()
        } else {
            std::fs::read_to_string("/etc/hostname").ok().or_else(|| std::env::var("HOSTNAME").ok())
        };
        let n: String = own.unwrap_or_default().trim().chars().take(40).collect();
        if n.is_empty() { "PC".into() } else { n }
    })
    .clone()
}

impl Settings {
    /// 다른 기기를 받는다. 승인한 기기에는 비밀번호를 묻지 않고 터미널과 파일을 내준다(따로 끌 수 있다)
    pub fn accept(&mut self, on: bool) {
        self.accept_incoming = on;
        if on {
            self.services.insert(SHELL.into(), 0);
        }
    }

    pub fn relay(&self) -> String {
        if !self.relay_url.trim().is_empty() {
            return self.relay_url.trim().trim_end_matches('/').to_string();
        }
        option_env!("CLAUDY_RELAY_URL").unwrap_or("").trim_end_matches('/').to_string()
    }

    pub fn provider(&self) -> &'static str {
        idp(&self.provider).key
    }

    /// 쓸 클라이언트 ID. 프로그램에 든 값이 먼저다. 그 PC 에 잘못 저장된 값이 로그인을 막지 않게 한다.
    /// 로그인 주소를 따로 정했으면(시험) 저장된 값을 먼저 쓴다
    pub fn client_of(&self, provider: &str) -> String {
        let own = match provider {
            "google" => &self.client_id,
            "naver" => &self.naver_client_id,
            _ => "",
        };
        let built = built(idp(provider).built);
        let test = !self.auth_url.trim().is_empty();
        let order = if test { [own, self.client_id.as_str(), &built] } else { [&built, own, ""] };
        order.into_iter().map(str::trim).find(|v| !v.is_empty()).unwrap_or("").to_string()
    }

    pub fn client(&self) -> String {
        self.client_of(self.provider())
    }

    pub fn auth(&self) -> String {
        if self.auth_url.trim().is_empty() { idp(&self.provider).auth.into() } else { self.auth_url.trim().into() }
    }

    pub fn token(&self) -> String {
        if self.token_url.trim().is_empty() { idp(&self.provider).token.into() } else { self.token_url.trim().into() }
    }

    pub fn name(&self) -> String {
        let n = self.device_name.trim();
        if !n.is_empty() {
            return n.chars().take(40).collect();
        }
        computer_name()
    }

    /// 허용할 서비스 중 이름이 올바른 것만
    pub fn offers(&self) -> Vec<String> {
        if !self.accept_incoming {
            return Vec::new();
        }
        self.services.keys().filter(|k| SERVICES.contains(&k.as_str())).cloned().collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Peer {
    /// 기기 공개 키(base64url). 이 값으로만 기기를 가린다
    pub public: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub approved_at: u64,
    /// 이 기기로 나가는 통로의 이 PC 쪽 포트(서비스 이름 → 127.0.0.1 포트)
    #[serde(default)]
    pub ports: BTreeMap<String, u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Peers {
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// 사용자가 끊은 기기. 같은 계정이어도 다시 잇지 않는다
    #[serde(default)]
    pub cut: std::collections::BTreeSet<String>,
}

impl Peers {
    pub fn get(&self, public: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.public == public)
    }

    pub fn trusted(&self, public: &str) -> bool {
        self.get(public).is_some()
    }

    fn used_ports(&self) -> Vec<u16> {
        self.peers.iter().flat_map(|p| p.ports.values().copied()).collect()
    }

    /// 승인한다. 서비스마다 이 PC 쪽 포트를 정해 둔다(다시 켜도 같은 포트)
    pub fn approve(&mut self, public: &str, name: &str) -> &Peer {
        self.cut.remove(public);
        if let Some(i) = self.peers.iter().position(|p| p.public == public) {
            if !name.is_empty() {
                self.peers[i].name = name.to_string();
            }
            return &self.peers[i];
        }
        self.peers.push(Peer { public: public.to_string(), name: name.to_string(), approved_at: util::now_secs(), ports: BTreeMap::new() });
        self.fill_ports();
        self.peers.last().unwrap()
    }

    /// 포트가 없는 서비스에 정해 준다. 이전 판에서 승인한 기기에는 새 서비스의 포트가 없다. 바뀐 것이 있으면 true
    pub fn fill_ports(&mut self) -> bool {
        let mut used = self.used_ports();
        let mut changed = false;
        for peer in &mut self.peers {
            for s in REACH {
                if !peer.ports.contains_key(s) {
                    let p = (PORT_BASE..).find(|p| !used.contains(p)).unwrap_or(PORT_BASE);
                    used.push(p);
                    peer.ports.insert(s.to_string(), p);
                    changed = true;
                }
            }
        }
        changed
    }

    /// 같은 계정으로 로그인한 기기를 받아들인다. 끊은 기기는 빼고, 새로 들어온 기기의 이름을 돌려준다
    pub fn join<'a>(&mut self, devices: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
        let mut new = Vec::new();
        for (public, name) in devices {
            if !self.trusted(public) && !self.cut.contains(public) {
                self.approve(public, name);
                new.push(name.to_string());
            }
        }
        new
    }

    /// 끊는다. 다시 이을 때까지 같은 계정이어도 받지 않는다
    pub fn cut(&mut self, public: &str) {
        self.remove(public);
        self.cut.insert(public.to_string());
    }

    pub fn remove(&mut self, public: &str) -> bool {
        let n = self.peers.len();
        self.peers.retain(|p| p.public != public);
        self.peers.len() != n
    }
}

#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
    pub secrets: Backend,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn write_json<T: Serialize>(path: &Path, v: &T) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    }
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("파일을 쓰지 못했습니다: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("파일을 바꾸지 못했습니다: {e}")
    })
}

impl Store {
    /// dir 이 없으면 ~/.claudy/link. file_secrets 면 비밀값도 그 폴더의 파일에 둔다
    pub fn open(dir: Option<PathBuf>, file_secrets: bool) -> Store {
        let default = home_dir().join(".claudy").join("link");
        let custom = dir.is_some();
        let dir = dir.unwrap_or(default);
        let secrets = if file_secrets {
            Backend::File { dir: dir.clone() }
        } else if custom {
            let d = util::sha256(&[dir.to_string_lossy().as_bytes()]);
            Backend::Os { tag: d[..6].iter().map(|b| format!("{b:02x}")).collect() }
        } else {
            Backend::Os { tag: "default".into() }
        };
        Store { dir, secrets }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }
    pub fn peers_path(&self) -> PathBuf {
        self.dir.join("peers.json")
    }
    pub fn status_path(&self) -> PathBuf {
        self.dir.join("status.json")
    }
    pub fn log_path(&self) -> PathBuf {
        self.dir.join("link.log")
    }
    /// 별명과 아직 중개 서버에 보내지 못한 별명의 열쇠
    pub fn aliases_path(&self) -> PathBuf {
        self.dir.join("aliases.json")
    }

    pub fn aliases(&self) -> Names {
        std::fs::read_to_string(self.aliases_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// 별명을 붙인다. 비우면 지운다. 실행기가 같은 계정의 기기에 알린다
    pub fn set_alias(&self, keys: &[String], name: &str) -> Result<(), String> {
        let (mut n, name) = (self.aliases(), crate::proto::clean_alias(name));
        for k in keys {
            n.names.remove(k);
            if !name.is_empty() {
                n.names.insert(k.clone(), name.clone());
            }
            n.unsent.insert(k.clone());
        }
        write_json(&self.aliases_path(), &n)
    }

    pub fn cmd_dir(&self) -> PathBuf {
        self.dir.join("cmd")
    }

    pub fn settings(&self) -> Settings {
        read_json(&self.settings_path())
    }
    pub fn save_settings(&self, s: &Settings) -> Result<(), String> {
        write_json(&self.settings_path(), s)
    }
    pub fn peers(&self) -> Peers {
        read_json(&self.peers_path())
    }
    pub fn save_peers(&self, p: &Peers) -> Result<(), String> {
        write_json(&self.peers_path(), p)
    }

    /// 기기 키(개인 키, 공개 키 base64url). 없으면 만든다
    pub fn device_key(&self) -> Result<(Vec<u8>, String), String> {
        // 보관 값은 개인 키 32바이트와 공개 키 32바이트를 이어 붙인 것
        if let Some(k) = self.secrets.get(SECRET_DEVICE_KEY).filter(|k| k.len() == 64) {
            return Ok((k[..32].to_vec(), util::b64(&k[32..])));
        }
        let (private, public) = crate::noise::generate()?;
        if private.len() != 32 || public.len() != 32 {
            return Err("기기 키 길이가 올바르지 않습니다".into());
        }
        let mut both = private.clone();
        both.extend_from_slice(&public);
        self.secrets.set(SECRET_DEVICE_KEY, &both)?;
        Ok((private, util::b64(&public)))
    }

    /// 기기 키를 버리고 새로 만든다(등록 해제된 뒤 다시 등록할 때). 승인 목록도 비운다
    pub fn reset_device(&self) -> Result<String, String> {
        self.secrets.delete(SECRET_DEVICE_KEY);
        self.save_peers(&Peers::default())?;
        Ok(self.device_key()?.1)
    }

    pub fn refresh_token(&self) -> Option<String> {
        self.secrets.get(SECRET_REFRESH).and_then(|b| String::from_utf8(b).ok()).filter(|s| !s.is_empty())
    }

    pub fn client_secret(&self, provider: &str) -> Option<String> {
        // 배포 파일에 넣은 값은 누구나 꺼내 볼 수 있다. 네이버, 카카오, 메타는 PKCE 로 보안 값 없이 교환하므로 넣지 않는다.
        // 구글 데스크톱 앱의 값은 구글 문서가 비밀로 보지 않는다고 밝힌 것이라 빌드에 넣을 수 있다
        let (name, env) = match provider {
            "google" => (SECRET_CLIENT, option_env!("CLAUDY_GOOGLE_CLIENT_SECRET")),
            "naver" => (SECRET_NAVER_CLIENT, None),
            _ => return None,
        };
        self.secrets
            .get(name)
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|s| !s.is_empty())
            .or_else(|| Some(built(env)).filter(|s| !s.is_empty()))
    }

    /// 로그인되어 있어 실행기를 켜 둘지. 설정 앱이 보는 파일이다
    pub fn mark_enabled(&self, on: bool) -> Result<(), String> {
        let p = self.dir.join("enabled");
        if on {
            let _ = std::fs::create_dir_all(&self.dir);
            return std::fs::write(p, b"").map_err(|e| e.to_string());
        }
        let _ = std::fs::remove_file(p);
        Ok(())
    }

    /// 실행 기록 한 줄. 비밀값을 넣지 않는다. 1MB 를 넘으면 비운다
    pub fn log(&self, msg: &str) {
        let path = self.log_path();
        if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
            let _ = std::fs::remove_file(&path);
        }
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = writeln!(f, "{} {msg}", util::now_secs());
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Names {
    pub names: crate::proto::Aliases,
    pub unsent: std::collections::BTreeSet<String>,
}

impl Names {
    /// 중개 서버가 아는 것을 받는다. 아직 보내지 못한 것은 이 기기의 것이 새것이다
    pub fn take(&mut self, server: crate::proto::Aliases) {
        let mine: Vec<_> = self.unsent.iter().map(|k| (k.clone(), self.names.get(k).cloned())).collect();
        self.names = server;
        for (k, v) in mine {
            match v {
                Some(v) => self.names.insert(k, v),
                None => self.names.remove(&k),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> Store {
        Store::open(Some(std::env::temp_dir().join(format!("claudy-link-store-{}", util::rand_token()))), true)
    }

    #[test]
    fn name_falls_back_to_the_computer() {
        let n = Settings::default().name();
        println!("{n}");
        assert!(!n.is_empty() && !n.contains('\n'));
        assert_eq!(Settings { device_name: " 집 ".into(), ..Settings::default() }.name(), "집");
    }

    #[test]
    fn defaults_are_closed() {
        let s = tmp().settings();
        assert!(!s.accept_incoming);
        assert!(s.offers().is_empty());
        assert_eq!(s.services.get("ssh"), Some(&22));
    }

    #[test]
    fn provider_picks_endpoints_and_client() {
        let mut s = Settings { client_id: "g".into(), naver_client_id: "n".into(), ..Settings::default() };
        for i in &IDPS {
            s.provider = i.key.into();
            assert_eq!((s.provider(), s.auth().as_str(), s.token().as_str()), (i.key, i.auth, i.token));
            // 프로그램에 든 값이 저장된 값을 이긴다
            let own = match i.key { "google" => "g", "naver" => "n", _ => "" };
            assert_eq!(s.client(), Some(built(i.built)).filter(|b| !b.is_empty()).unwrap_or(own.into()));
        }
        s.provider = "kakao".into();
        s.auth_url = "http://127.0.0.1:1/auth".into();
        assert_eq!((s.client().as_str(), s.auth().as_str()), ("g", "http://127.0.0.1:1/auth"));
        // 이전 판의 설정 파일(provider 없음, 없어진 항목 있음)은 구글로 읽는다
        let old: Settings = serde_json::from_str(r#"{"client_id":"x","found_google":"y"}"#).unwrap();
        assert_eq!(old.provider(), "google");
    }

    #[test]
    fn device_key_is_stable_and_resettable() {
        let st = tmp();
        let (k1, p1) = st.device_key().unwrap();
        let (k2, p2) = st.device_key().unwrap();
        assert_eq!((k1, &p1), (k2, &p2));
        let p3 = st.reset_device().unwrap();
        assert_ne!(p1, p3);
        let _ = std::fs::remove_dir_all(&st.dir);
    }

    #[test]
    fn approve_allocates_distinct_stable_ports() {
        let mut p = Peers::default();
        let a = p.approve("A", "pc-a").clone();
        let b = p.approve("B", "pc-b").clone();
        let all: Vec<u16> = a.ports.values().chain(b.ports.values()).copied().collect();
        let mut uniq = all.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(all.len(), uniq.len());
        assert_eq!(p.approve("A", "").ports, a.ports);
        assert!(p.remove("A"));
        assert!(!p.trusted("A"));
        assert!(p.trusted("B"));
    }

    #[test]
    fn offers_only_known_services_when_accepting() {
        let mut s = Settings::default();
        s.accept_incoming = true;
        s.services.insert("evil".into(), 1);
        assert_eq!(s.offers(), vec!["ssh".to_string()]);
    }
}
