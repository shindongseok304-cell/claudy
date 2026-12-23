//! 비밀값 보관. 기기 개인 키와 구글 갱신 토큰을 둔다.
//! Windows 는 자격 증명 관리자(일반 자격 증명)에, 그 밖은 소유자만 읽는 파일에 둔다.
//! 값은 기록이나 화면에 내보내지 않는다.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Backend {
    /// 운영체제 보관소. tag 로 보관 폴더(기기)를 가른다
    Os { tag: String },
    /// 파일(시험, 한 PC 에서 기기 여러 대를 흉내 낼 때, Windows 가 아닌 곳)
    File { dir: PathBuf },
}

impl Backend {
    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        match self {
            Backend::Os { tag } => os::get(&target(tag, name)),
            Backend::File { dir } => std::fs::read(file_path(dir, name)).ok(),
        }
    }

    pub fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
        match self {
            Backend::Os { tag } => os::set(&target(tag, name), value),
            Backend::File { dir } => write_private(&file_path(dir, name), value),
        }
    }

    pub fn delete(&self, name: &str) {
        match self {
            Backend::Os { tag } => os::delete(&target(tag, name)),
            Backend::File { dir } => {
                let _ = std::fs::remove_file(file_path(dir, name));
            }
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Backend::Os { .. } => {
                if cfg!(windows) {
                    "Windows 자격 증명 관리자"
                } else {
                    "소유자 전용 파일"
                }
            }
            Backend::File { .. } => "소유자 전용 파일",
        }
    }
}

fn target(tag: &str, name: &str) -> String {
    format!("Claudy/link/{tag}/{name}")
}

fn file_path(dir: &Path, name: &str) -> PathBuf {
    dir.join("secrets").join(format!("{name}.bin"))
}

/// 소유자만 읽고 쓰는 파일로 쓴다(유닉스 0600)
pub fn write_private(path: &Path, value: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("비밀값 파일을 열지 못했습니다: {e}"))?;
        f.write_all(value).map_err(|e| format!("비밀값 파일을 쓰지 못했습니다: {e}"))
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, value).map_err(|e| format!("비밀값 파일을 쓰지 못했습니다: {e}"))
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn get(target: &str) -> Option<Vec<u8>> {
        let t = wide(target);
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe {
            if CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) == 0 || p.is_null() {
                return None;
            }
            let c = &*p;
            let v = if c.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(p as *const core::ffi::c_void);
            Some(v)
        }
    }

    pub fn set(target: &str, value: &[u8]) -> Result<(), String> {
        if value.len() > 2560 {
            return Err("비밀값이 너무 깁니다".into());
        }
        let mut t = wide(target);
        let mut user = wide("claudy");
        let mut blob = value.to_vec();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: t.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok == 0 {
            return Err(format!("자격 증명 관리자에 저장하지 못했습니다(오류 {})", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)));
        }
        Ok(())
    }

    pub fn delete(target: &str) {
        let t = wide(target);
        unsafe {
            CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

#[cfg(not(windows))]
mod os {
    use std::path::PathBuf;

    fn path(target: &str) -> PathBuf {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let safe: String = target.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        home.join(".claudy").join("link").join("secrets").join(safe)
    }

    pub fn get(target: &str) -> Option<Vec<u8>> {
        std::fs::read(path(target)).ok()
    }

    pub fn set(target: &str, value: &[u8]) -> Result<(), String> {
        super::write_private(&path(target), value)
    }

    pub fn delete(target: &str) {
        let _ = std::fs::remove_file(path(target));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_backend_round_trip() {
        let dir = std::env::temp_dir().join(format!("claudy-link-secret-{}", crate::util::rand_token()));
        let b = Backend::File { dir: dir.clone() };
        assert!(b.get("k").is_none());
        b.set("k", b"v1").unwrap();
        assert_eq!(b.get("k").unwrap(), b"v1");
        b.delete("k");
        assert!(b.get("k").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn os_backend_round_trip() {
        let b = Backend::Os { tag: format!("test-{}", crate::util::rand_token()) };
        b.set("k", b"secret-value").unwrap();
        assert_eq!(b.get("k").unwrap(), b"secret-value");
        b.delete("k");
        assert!(b.get("k").is_none());
    }
}
