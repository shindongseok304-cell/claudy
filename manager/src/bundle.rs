//! 함께 배포하는 실행 파일 찾기. macOS 와 Linux 판은 설정 앱 곁에 둔다.
//! Windows 판은 설정 앱 안에 담는다. 이전 판의 갱신기가 설정 앱 하나만 바꾸기 때문이다.

use std::path::PathBuf;

/// 설정 앱 곁의 파일을 먼저 보고, 없으면 담아 둔 것을 풀어 쓴다.
/// 늘 같은 이름으로 푼다. 백신의 방화벽이 파일 이름마다 연결을 물어서, 판마다 이름이 바뀌면 그때마다 멈춘다
pub fn find(name: &str, embedded: Option<&[u8]>) -> Option<PathBuf> {
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let p = std::env::current_exe().ok()?.parent()?.join(format!("{name}{ext}"));
    if p.exists() { Some(p) } else { unpack(name, embedded?, ext) }
}

fn unpack(name: &str, bin: &[u8], ext: &str) -> Option<PathBuf> {
    let dir = crate::paths::home_dir().join(".claudy").join("bin");
    put(&dir, name, bin, ext)
}

fn put(dir: &std::path::Path, name: &str, bin: &[u8], ext: &str) -> Option<PathBuf> {
    let p = dir.join(format!("{name}{ext}"));
    if std::fs::read(&p).is_ok_and(|b| b == bin) {
        return Some(p);
    }
    std::fs::create_dir_all(dir).ok()?;
    let t = dir.join(format!("{name}-{}.tmp", std::process::id()));
    std::fs::write(&t, bin).ok()?;
    // Windows 는 실행 중인 파일을 덮어쓰지 못하지만 이름은 바꿀 수 있다. 비켜 둔 것은 다음에 풀 때 지운다
    for f in std::fs::read_dir(dir).ok()?.flatten() {
        let n = f.file_name().to_string_lossy().into_owned();
        if n.starts_with(&format!("{name}.old-")) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    if std::fs::rename(&t, &p).is_err() {
        let aside = dir.join(format!("{name}.old-{}{ext}", std::process::id()));
        std::fs::rename(&p, &aside).ok()?;
        if std::fs::rename(&t, &p).is_err() {
            let _ = std::fs::rename(&aside, &p);
            return None;
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_name_stays_when_the_content_changes() {
        let d = std::env::temp_dir().join(format!("claudy-bundle-{}", std::process::id()));
        let a = super::put(&d, "x", b"one", ".exe").unwrap();
        assert_eq!(super::put(&d, "x", b"two", ".exe").unwrap(), a);
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read_dir(&d).unwrap().count()), (b"two".to_vec(), 1));
        let _ = std::fs::remove_dir_all(&d);
    }
}
