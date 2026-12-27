//! Claudy 설정 프로그램의 데이터 처리와 명령 처리. 화면은 ui/index.html(WebView2)이 맡는다.

pub mod admin;
pub mod api;
pub mod bundle;
#[cfg(windows)]
pub mod deskrun;
#[cfg(windows)]
pub mod hwpguard;
#[cfg(windows)]
pub mod isolation;
pub mod files;
pub mod jobs;
pub mod keyinstall;
pub mod link;
pub mod logs;
pub mod model;
pub mod paths;
pub mod proc;
pub mod remote;
pub mod settings;
pub mod sys;
pub mod terminal;
pub mod tunnel;
pub mod update;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod win_place;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 같은 저장소에서 함께 배포하는 서버 판(server/Cargo.toml 의 version)
pub fn server_version() -> &'static str {
    const TOML: &str = include_str!("../../server/Cargo.toml");
    TOML.lines().find_map(|l| l.strip_prefix("version = \"").and_then(|r| r.strip_suffix('"'))).unwrap_or("")
}

/// 판 번호 비교. a 가 b 보다 새 판이면 true
pub fn newer(a: &str, b: &str) -> bool {
    let p = |v: &str| v.trim().trim_start_matches('v').split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    p(a) > p(b)
}

#[cfg(test)]
mod version_tests {
    #[test]
    fn compares_versions() {
        assert!(super::newer("0.1.46", "0.1.45"));
        assert!(super::newer("v0.2.0", "0.1.99"));
        assert!(!super::newer("0.1.45", "0.1.45"));
        assert!(!super::newer("0.1.9", "0.1.10"));
        assert!(super::server_version().starts_with("0."));
    }
}
