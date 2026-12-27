//! 함께 배포하는 실행 파일 찾기. macOS 와 Linux 판은 설정 앱 곁에 둔다.
//! Windows 판은 설정 앱 안에 담는다. 이전 판의 갱신기가 설정 앱 하나만 바꾸기 때문이다.

use std::path::PathBuf;

/// 설정 앱 곁의 파일을 먼저 보고, 없으면 담아 둔 것을 풀어 쓴다.
/// 내용으로 이름을 지어 <데이터 폴더>/bin 에 풀므로 실행 중인 이전 파일을 건드리지 않는다
pub fn find(name: &str, embedded: Option<&[u8]>) -> Option<PathBuf> {
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let p = std::env::current_exe().ok()?.parent()?.join(format!("{name}{ext}"));
    if p.exists() { Some(p) } else { unpack(name, embedded?, ext) }
}

fn unpack(name: &str, bin: &[u8], ext: &str) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bin.hash(&mut h);
    let dir = crate::paths::home_dir().join(".claudy").join("bin");
    let p = dir.join(format!("{name}-{:016x}{ext}", h.finish()));
    if std::fs::read(&p).is_ok_and(|b| b == bin) {
        return Some(p);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let t = dir.join(format!("{name}-{}.tmp", std::process::id()));
    std::fs::write(&t, bin).ok()?;
    std::fs::rename(&t, &p).ok()?;
    Some(p)
}
