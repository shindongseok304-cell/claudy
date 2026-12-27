//! 설정 앱에서 새 판 설치. 공개 저장소의 릴리스를 받아 서버·manifest·설정 앱을 바꾼다.
//! Windows 는 원격 갱신(claudy_update)에 쓰는 갱신기(win_update.ps1)를 그대로 쓰고,
//! macOS 는 서버 자기 갱신과 같은 순서(서명 → 서버 교체 → 설정 앱 교체·재실행)를 따로 띄운 셸이 맡는다.
//! 설정 앱 자신이 교체되므로 둘 다 이 프로세스와 떨어진 프로세스에서 돈다.

use std::path::{Path, PathBuf};

pub const REPO: &str = "shindongseok304-cell/claudy";
const WIN_UPDATER: &str = include_str!("../../server/res/win_update.ps1");

/// 판 번호 형식 확인(0.1.49 처럼 숫자와 점만)
pub fn valid_version(v: &str) -> bool {
    let p: Vec<&str> = v.split('.').collect();
    p.len() == 3 && p.iter().all(|x| !x.is_empty() && x.len() <= 4 && x.chars().all(|c| c.is_ascii_digit()))
}

pub fn zip_url(ver: &str, os: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/v{ver}/Claudy_v{ver}_{os}.zip")
}

/// macOS 설치 스크립트. 서버는 Claude 확장 폴더(Claude Extensions/*/server/claudy 중 manifest 이름이 claudy 인 곳)에 둔다
pub fn mac_script(ver: &str, log: &Path) -> String {
    format!(
        r#"#!/bin/bash
exec >>"{log}" 2>&1
echo "$(date '+%Y-%m-%d %H:%M:%S') 설치 시작 v{ver}"
sleep 1
T=$(mktemp -d /tmp/claudy-upd.XXXX); cd "$T" || exit 2
curl -fsSL --proto =https --proto-redir =https --tlsv1.2 -o m.zip "{url}" || {{ echo "RESULT fail 받기 실패"; exit 2; }}
ditto -x -k m.zip . || {{ echo "RESULT fail 압축 풀기 실패"; exit 2; }}
MC=$(find . -maxdepth 3 -name 'claudy-*-mac.mcpb' | head -1)
mkdir mc; ditto -x -k "$MC" mc || {{ echo "RESULT fail 확장 묶음 없음"; exit 2; }}
# 확장 묶음(zip)은 실행 권한을 담지 않는다(12.09 실측: 교체한 서버가 Permission denied)
chmod +x mc/server/claudy
SIGN="$HOME/.claudy/sign/sign.sh"
if [ -x "$SIGN" ]; then "$SIGN" mc/server/claudy com.claudy.server >/dev/null 2>&1; else codesign --force --sign - --identifier com.claudy.server mc/server/claudy; fi
E=""
for d in "$HOME/Library/Application Support/Claude/Claude Extensions"/*/; do
  if [ -x "$d/server/claudy" ] && grep -q '"name"[[:space:]]*:[[:space:]]*"claudy"' "$d/manifest.json" 2>/dev/null; then E="${{d%/}}"; break; fi
done
if [ -n "$E" ]; then
  cp mc/server/claudy "$E/server/claudy.new" && mv -f "$E/server/claudy.new" "$E/server/claudy"
  cp mc/manifest.json "$E/manifest.json.new" && mv -f "$E/manifest.json.new" "$E/manifest.json"
  chmod +x "$E/server/claudy"
  # mac_ui 가 부르는 axbg 는 서버와 같은 폴더에 둔다(0.1.55 부터 묶음에 들어 있다)
  if [ -f mc/server/axbg ]; then
    chmod +x mc/server/axbg
    if [ -x "$SIGN" ]; then "$SIGN" mc/server/axbg com.claudy.axbg >/dev/null 2>&1; else codesign --force --sign - --identifier com.claudy.axbg mc/server/axbg; fi
    cp mc/server/axbg "$E/server/axbg.new" && mv -f "$E/server/axbg.new" "$E/server/axbg"
  fi
  V=$("$E/server/claudy" --version 2>/dev/null) || {{ echo "RESULT fail 교체한 서버가 실행되지 않음"; exit 4; }}
  echo "서버 교체 $V (Claude 앱을 다시 켜면 적용)"
else
  echo "Claude 확장 폴더를 찾지 못해 서버는 바꾸지 않음"
fi
APP=$(find . -maxdepth 3 -name Claudy.app -type d | head -1)
[ -n "$APP" ] || {{ echo "RESULT fail 설정 앱 없음"; exit 3; }}
if [ -x "$SIGN" ]; then "$SIGN" "$APP" com.claudy.manager >/dev/null 2>&1; else codesign --force --deep --sign - "$APP" >/dev/null 2>&1; fi
DST="$HOME/Applications/Claudy.app"; [ -d "$DST" ] || {{ [ -d /Applications/Claudy.app ] && DST=/Applications/Claudy.app; }}
mkdir -p "$(dirname "$DST")" "$HOME/Claudy/_old_app"
osascript -e 'tell application id "com.claudy.manager" to quit' >/dev/null 2>&1
sleep 2; pkill -f "Claudy.app/Contents/MacOS/Claudy" >/dev/null 2>&1
[ -d "$DST" ] && mv "$DST" "$HOME/Claudy/_old_app/Claudy_$(date +%Y%m%d-%H%M%S).app"
ditto "$APP" "$DST"; open -g "$DST"
cd /; rm -rf "$T"
echo "RESULT ok 설정 앱 $(defaults read "$DST/Contents/Info.plist" CFBundleShortVersionString 2>/dev/null)"
"#,
        log = log.display(),
        ver = ver,
        url = zip_url(ver, "Mac"),
    )
}

/// 설치를 시작한다. 성공하면 곧 설정 앱이 꺼졌다가 새 판으로 다시 켜진다
pub fn start(data_dir: &Path, ver: &str) -> Result<String, String> {
    if !valid_version(ver) {
        return Err("판 번호가 올바르지 않습니다".into());
    }
    if cfg!(windows) {
        start_windows(ver)
    } else if cfg!(target_os = "macos") {
        let log = data_dir.join("update.log");
        let sh = std::env::temp_dir().join(format!("claudy-update-{ver}.sh"));
        std::fs::write(&sh, mac_script(ver, &log)).map_err(|e| e.to_string())?;
        let mut c = std::process::Command::new("/usr/bin/nohup");
        c.arg("/bin/bash").arg(&sh).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c.spawn().map_err(|e| format!("설치를 시작하지 못했습니다: {e}"))?;
        Ok(format!("v{ver} 설치를 시작했습니다. 설정 앱이 곧 다시 켜집니다. 기록 {}", log.display()))
    } else {
        Err("이 운영체제는 내려받기 페이지에서 직접 설치합니다".into())
    }
}

/// 명령줄 `--install-update <판>` 이면 설치를 시작하고 true. 설정 앱 화면 없이 같은 설치를 시험·실행할 때 쓴다
pub fn cli() -> bool {
    let a: Vec<String> = std::env::args().collect();
    let Some(i) = a.iter().position(|x| x == "--install-update") else { return false };
    let ver = a.get(i + 1).cloned().unwrap_or_default();
    let dir = home().join(".claudy");
    let res = start(&dir, ver.trim_start_matches('v'));
    let line = match &res {
        Ok(m) => format!("시작 {m}"),
        Err(e) => format!("실패 {e}"),
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("update_cli.txt"), &line);
    println!("{line}");
    true
}

fn home() -> PathBuf {
    crate::paths::home_dir()
}

fn run(cmd: &mut std::process::Command, what: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let o = cmd.output().map_err(|e| format!("{what}: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("{what}: {}", String::from_utf8_lossy(&o.stderr).trim())) }
}

fn start_windows(ver: &str) -> Result<String, String> {
    let tmp = std::env::temp_dir().join(format!("claudy-upd-{ver}"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("w.zip");
    run(
        std::process::Command::new("curl.exe").args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--tlsv1.2", "--max-time", "600", "-o"]).arg(&zip).arg(zip_url(ver, "Windows")),
        "내려받지 못했습니다",
    )?;
    // Windows 10 1803 이상에 있는 tar(bsdtar)는 zip 을 푼다
    run(std::process::Command::new("tar.exe").arg("-xf").arg(&zip).arg("-C").arg(&tmp), "압축을 풀지 못했습니다")?;
    let base = tmp.join(format!("Claudy_v{ver}_Windows"));
    let mcpb = base.join(format!("claudy-{ver}-windows.mcpb"));
    let mc = tmp.join("mc");
    std::fs::create_dir_all(&mc).map_err(|e| e.to_string())?;
    run(std::process::Command::new("tar.exe").arg("-xf").arg(&mcpb).arg("-C").arg(&mc), "확장 묶음을 풀지 못했습니다")?;
    let upd = home().join("Claudy").join("_upd");
    std::fs::create_dir_all(&upd).map_err(|e| e.to_string())?;
    for (src, name) in [(mc.join("server").join("claudy.exe"), "claudy.exe"), (mc.join("manifest.json"), "manifest.json"), (base.join("ClaudyManager.exe"), "ClaudyManager.exe")] {
        if !src.is_file() {
            return Err(format!("릴리스에 {name} 이 없습니다"));
        }
        std::fs::copy(&src, upd.join(name)).map_err(|e| format!("{name} 을 옮기지 못했습니다: {e}"))?;
    }
    let ps1 = home().join("Claudy").join("_upd_run.ps1");
    std::fs::write(&ps1, format!("\u{feff}{WIN_UPDATER}")).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&tmp);
    // 원격 갱신(claudy_update)에서 검증된 방식 그대로 Start-Process 로 띄운다. 설정 앱이 꺼져도 갱신기는 계속 돈다.
    // (12.09 실측: DETACHED_PROCESS 로 직접 띄운 powershell 은 갱신기 첫 줄도 쓰지 못했다)
    let inner = format!("-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"", ps1.display());
    let cmd = format!("Start-Process powershell.exe -ArgumentList '{}' -WindowStyle Hidden", inner.replace('\'', "''"));
    run(std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd]), "갱신기를 띄우지 못했습니다")?;
    Ok(format!("v{ver} 설치를 시작했습니다. 약 10초 뒤 설정 앱이 꺼졌다가 새 판으로 다시 켜집니다. 결과는 Claudy\\update.log"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_script() {
        assert!(valid_version("0.1.49"));
        assert!(!valid_version("0.1"));
        assert!(!valid_version("0.1.49; rm -rf /"));
        assert!(!valid_version("v0.1.49"));
        assert_eq!(zip_url("0.1.49", "Windows"), "https://github.com/shindongseok304-cell/claudy/releases/download/v0.1.49/Claudy_v0.1.49_Windows.zip");
        let s = mac_script("0.1.49", Path::new("/tmp/u.log"));
        assert!(s.contains("Claudy_v0.1.49_Mac.zip") && s.contains("RESULT ok") && s.contains("com.claudy.manager"));
        assert!(WIN_UPDATER.contains("RESULT $result"));
    }
}
