//! Claudy 설정 프로그램의 데이터 처리와 명령 처리. 화면은 ui/index.html(WebView2)이 맡는다.

pub mod admin;
pub mod api;
pub mod bundle;
pub mod claude;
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
pub mod phone;
pub mod proc;
pub mod remote;
pub mod routes;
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
    /// 메뉴와 모드의 이름, 아이콘, 색, 공통 낱말은 shared/ui.json 하나로 정한다. PC 판과 Android 판은 그 파일을 읽는다
    #[test]
    fn every_edition_reads_the_same_ui() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |p: &str| std::fs::read_to_string(root.join(p)).ok();
        let w: serde_json::Value = serde_json::from_str(&read("shared/ui.json").unwrap()).unwrap();
        let all = |k: &str, f: &str| w[k].as_array().unwrap().iter().map(|x| x[f].as_str().unwrap().to_string()).collect::<Vec<_>>();
        for i in all("menu", "icon").iter().chain(&all("modes", "icon")) {
            assert!(w["icons"][i].is_string(), "아이콘 {i}");
        }
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&w["colors"]["light"]), keys(&w["colors"]["dark"]));
        let pc = read("manager/ui/index.html").unwrap();
        assert!(pc.contains("src=\"ui.js\"") && pc.contains("UI.menu") && pc.contains("UI.modes"));
        // 화면이 부르는 낱말은 모두 파일에 있어야 한다
        let words = |text: &str, call: &str, end: char| text.split(call).skip(1).filter_map(|s| s.split(end).next().map(String::from)).filter(|k| k.chars().all(|c| c.is_ascii_alphabetic())).collect::<Vec<_>>();
        for k in words(&pc, "T_('", '\'') {
            assert!(w["text"][&k].is_string(), "index.html: {k}");
        }
        // 휴대기기판은 비공개 저장소에만 있다
        let dir = root.join("mobile/android/app/src/main/java/com/genealogypost/claudy");
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            for k in words(&std::fs::read_to_string(f.path()).unwrap(), "Ui.t(\"", '"') {
                assert!(w["text"][&k].is_string(), "{:?}: {k}", f.path());
            }
        }
        // iOS 판은 SF 기호를 쓰므로 이름과 차례만 대조한다
        if let Some(t) = read("mobile/ios/Claudy/App.swift") {
            let part = &t[t.find("enum Tab").unwrap()..];
            let at: Vec<_> = all("menu", "name").iter().map(|m| part.find(&format!("\"{m}\"")).unwrap_or_else(|| panic!("iOS 메뉴 {m}"))).collect();
            assert!(at.is_sorted(), "iOS 메뉴 차례");
        }
        if let (Some(k), Some(x)) = (read("mobile/android/app/build.gradle.kts"), read("mobile/ios/Claudy.xcodeproj/project.pbxproj")) {
            assert!(k.lines().any(|l| l.trim().starts_with("versionName = ") && l.contains(&format!("\"{}\"", super::VERSION))));
            assert_eq!(x.matches(&format!("MARKETING_VERSION = {};", super::VERSION)).count(), 2);
        }
        assert_eq!(super::server_version(), super::VERSION);
    }

    #[test]
    fn compares_versions() {
        assert!(super::newer("0.1.46", "0.1.45"));
        assert!(super::newer("v0.2.0", "0.1.99"));
        assert!(!super::newer("0.1.45", "0.1.45"));
        assert!(!super::newer("0.1.9", "0.1.10"));
        assert!(super::server_version().starts_with("0."));
    }
}
