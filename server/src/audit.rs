use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use serde_json::json;

use crate::safety;
use crate::util;

pub struct Entry<'a> {
    pub tool: &'a str,
    pub host: &'a str,
    pub text: &'a str,
    pub exit_code: Option<i32>,
    pub duration_ms: u128,
    pub denied: bool,
}

/// <base>/logs/YYYY-MM-DD.jsonl 에 한 줄을 덧붙인다. sid 는 세션(서버 프로세스) ID, start·end 는 호출 시작·끝 시각이다. 명령과 프롬프트는 가린 뒤 앞 500자만 남긴다.
pub fn record(base: &Path, ent: Entry) {
    let dir = base.join("logs");
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("claudy: 감사 로그 폴더 생성 실패: {e}");
        return;
    }
    let file = dir.join(format!("{}.jsonl", crate::util::local_now().format("%Y-%m-%d")));
    let text: String = safety::redact(ent.text).chars().take(500).collect();
    let end = util::local_now();
    let start = end - chrono::Duration::milliseconds(ent.duration_ms.min(i64::MAX as u128) as i64);
    let line = json!({
        "ts": end.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        "start": start.to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
        "end": end.to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
        "sid": util::session_id(),
        "pid": std::process::id(),
        "tool": ent.tool,
        "host": ent.host,
        "text": text,
        "exit_code": ent.exit_code,
        "duration_ms": ent.duration_ms,
        "denied": ent.denied,
    });
    match OpenOptions::new().create(true).append(true).open(&file) {
        Ok(mut f) => {
            let _ = writeln!(f, "{line}");
        }
        Err(e) => eprintln!("claudy: 감사 로그 쓰기 실패: {e}"),
    }
}
