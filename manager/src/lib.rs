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
    /// 메뉴와 모드의 이름은 shared/words.json 하나로 정한다. 어느 한 판만 바뀌면 여기서 걸린다
    #[test]
    fn every_edition_uses_the_same_words() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |p: &str| std::fs::read_to_string(root.join(p)).ok();
        let w: serde_json::Value = serde_json::from_str(&read("shared/words.json").unwrap()).unwrap();
        let list = |k: &str| w[k].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>();
        // 휴대기기판은 비공개 저장소에만 있다
        let android = "mobile/android/app/src/main/java/com/genealogypost/claudy/MainActivity.kt";
        for (file, from, to) in [("manager/ui/index.html", "const CATS=", "];"), ("mobile/ios/Claudy/App.swift", "enum Tab", "var id"), (android, "enum class Tab", "\n}")] {
            let Some(text) = read(file) else { assert!(file.starts_with("mobile/")); continue };
            let part = &text[text.find(from).unwrap()..];
            let part = &part[..part.find(to).unwrap()];
            let at: Vec<_> = list("menu").iter().map(|m| part.find(&format!("\"{m}\"")).or_else(|| part.find(&format!("'{m}'"))).unwrap_or_else(|| panic!("{file}: 메뉴 {m}"))).collect();
            assert!(at.is_sorted(), "{file}: 메뉴 차례");
            for m in list("modes") {
                assert!(text.contains(&format!("\"{m}\"")) || text.contains(&format!("'{m}'")), "{file}: 모드 {m}");
            }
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
