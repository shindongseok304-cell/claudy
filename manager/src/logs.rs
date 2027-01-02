//! logs/YYYY-MM-DD.jsonl 한 줄을 해석한다.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Local, NaiveDate};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    /// 시각(지역 시간 HH:MM:SS)
    pub time: String,
    pub tool: String,
    pub host: String,
    pub exit_code: Option<i64>,
    pub duration_ms: Option<i64>,
    pub text: String,
    pub denied: bool,
    /// 서버 세션 번호(Claude 앱 한 번 실행마다 바뀐다). 옛 기록은 빈 문자열
    pub sid: String,
    /// 시작·끝 시각(지역 시간 HH:MM:SS). 옛 기록은 빈 문자열
    pub start: String,
    pub end: String,
    /// 다른 장치가 이 PC 로 들어온 기록. host 가 보낸 장치다
    pub incoming: bool,
}

impl LogLine {
    /// 앞 호출을 기다린 시간은 접속 건수로 세지 않는다
    pub fn counts(&self) -> bool {
        self.tool != "queue_wait"
    }

    pub fn failed(&self) -> bool {
        self.denied || self.exit_code.is_some_and(|c| c != 0)
    }
}

pub fn file_for(dir: &Path, date: NaiveDate) -> PathBuf {
    dir.join(format!("{}.jsonl", date.format("%Y-%m-%d")))
}

pub fn parse_line(raw: &str) -> Option<LogLine> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let ts = s("ts");
    let hms = |raw: &str| DateTime::parse_from_rfc3339(raw).ok().map(|t| t.with_timezone(&Local).format("%H:%M:%S").to_string());
    let time = hms(&ts).unwrap_or_else(|| ts.clone());
    Some(LogLine {
        time,
        tool: s("tool"),
        host: s("host"),
        exit_code: v["exit_code"].as_i64(),
        duration_ms: v["duration_ms"].as_i64(),
        text: s("text"),
        denied: v["denied"].as_bool().unwrap_or(false),
        sid: s("sid"),
        start: hms(&s("start")).unwrap_or_default(),
        end: hms(&s("end")).unwrap_or_default(),
        incoming: false,
    })
}

/// 기기 연결 기록(link.log) 한 줄에서 이 PC 로 들어온 접속을 읽는다
pub fn parse_incoming(raw: &str) -> Option<(NaiveDate, LogLine)> {
    let (at, msg) = raw.split_once(' ')?;
    let at = DateTime::from_timestamp(at.parse().ok()?, 0)?.with_timezone(&Local);
    let (host, tool, text, exit_code) = if let Some(m) = msg.strip_prefix("들어옴 시작 ") {
        let (who, service) = m.rsplit_once(") ")?;
        let (name, _) = who.rsplit_once(" (")?;
        let (service, via) = service.split_once(' ').unwrap_or((service, ""));
        (name, service, if via.is_empty() { String::new() } else { format!("{via} 로 거쳐 감") }, None)
    } else {
        let (name, why) = msg.strip_prefix("들어오는 통로 거절 또는 실패: ")?.split_once(" 의 요청을 거절(")?;
        (name, "refused", why.trim_end_matches(')').to_string(), Some(1))
    };
    let line = LogLine { time: at.format("%H:%M:%S").to_string(), tool: tool.into(), host: host.into(), exit_code, duration_ms: None, text, denied: false, sid: String::new(), start: String::new(), end: String::new(), incoming: true };
    Some((at.date_naive(), line))
}

/// 하루의 기록. 이 PC 에서 나간 것과 들어온 것을 최근 것부터 준다
pub fn day(dir: &Path, link_log: &str, date: NaiveDate, query: &str) -> Vec<LogLine> {
    let out = read_raw(&file_for(dir, date)).unwrap_or_default();
    let mut v: Vec<LogLine> = out.iter().filter(|r| matches(r, query)).filter_map(|r| parse_line(r)).collect();
    v.extend(link_log.lines().filter(|r| matches(r, query)).filter_map(parse_incoming).filter(|(d, _)| *d == date).map(|(_, l)| l));
    v.reverse();
    v.sort_by(|a, b| b.time.cmp(&a.time));
    v
}

/// 기록이 있는 날. 최근 날부터
pub fn days(dir: &Path, link_log: &str) -> Vec<NaiveDate> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| NaiveDate::parse_from_str(e.file_name().to_str()?.strip_suffix(".jsonl")?, "%Y-%m-%d").ok());
    let mut v: Vec<NaiveDate> = files.chain(link_log.lines().filter_map(parse_incoming).map(|(d, _)| d)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.dedup();
    v
}

/// 「모드」에서 연 것을 서버의 기록과 같은 파일에 남긴다
pub fn append(dir: &Path, tool: &str, host: &str, ok: bool) {
    let now = Local::now();
    let line = serde_json::json!({"ts": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false), "tool": tool, "host": host, "text": "", "exit_code": if ok { None } else { Some(1) }, "duration_ms": null, "denied": false});
    let _ = fs::create_dir_all(dir);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(file_for(dir, now.date_naive())) {
        use std::io::Write;
        let _ = writeln!(f, "{line}");
    }
}

/// 파일의 빈 줄을 뺀 원문 줄들. 파일이 없으면 None.
pub fn read_raw(path: &Path) -> Option<Vec<String>> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect())
}

/// 포함 문자열 검색(대소문자 무시). 빈 검색어는 모두 통과한다.
pub fn matches(raw: &str, query: &str) -> bool {
    let q = query.trim();
    q.is_empty() || raw.to_lowercase().contains(&q.to_lowercase())
}

/// 앞 n 글자만 남기고 줄바꿈은 공백으로 바꾼다.
pub fn short(text: &str, n: usize) -> String {
    let flat: String = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    flat.chars().take(n).collect()
}

/// 「2026-11-06 (금)」 꼴의 날짜 표시
pub fn date_label(d: NaiveDate) -> String {
    let wd = ["월", "화", "수", "목", "금", "토", "일"][d.weekday().num_days_from_monday() as usize];
    format!("{} ({wd})", d.format("%Y-%m-%d"))
}

pub fn exit_text(code: Option<i64>) -> String {
    code.map(|c| c.to_string()).unwrap_or_else(|| "-".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_jsonl_line() {
        let raw = r#"{"ts":"2026-11-06T10:20:30+09:00","tool":"run_command","host":"this-pc","text":"dir\nC:","exit_code":0,"duration_ms":123,"denied":false}"#;
        let l = parse_line(raw).expect("parse");
        assert_eq!(l.tool, "run_command");
        assert_eq!(l.exit_code, Some(0));
        assert_eq!(l.duration_ms, Some(123));
        assert!(!l.denied);
        assert_eq!(l.text, "dir\nC:");
        assert_eq!(exit_text(None), "-");
        assert_eq!(l.sid, "");
        let n = parse_line(r#"{"ts":"2026-12-08T10:00:05+09:00","start":"2026-12-08T10:00:01.250+09:00","end":"2026-12-08T10:00:05.000+09:00","sid":"ab12cd34","tool":"queue_wait","host":"winpc","text":"run_command 앞 호출 대기","exit_code":0,"duration_ms":3750,"denied":false}"#).expect("new");
        assert_eq!(n.sid, "ab12cd34");
        assert!(n.start.len() == 8 && n.end.len() == 8);
    }

    #[test]
    fn incoming_lines_name_the_sender() {
        let (_, l) = parse_incoming("1798692184 들어옴 시작 Galaxy Z Flip7 (5189-d7c2-6b53) shell winpc").unwrap();
        assert_eq!((l.host.as_str(), l.tool.as_str(), l.text.as_str(), l.incoming), ("Galaxy Z Flip7", "shell", "winpc 로 거쳐 감", true));
        let (_, r) = parse_incoming("1798692184 들어오는 통로 거절 또는 실패: 집 (방) 의 요청을 거절(접속 허락 꺼짐)").unwrap();
        assert!(r.failed() && r.host == "집 (방)" && r.text == "접속 허락 꺼짐");
        assert!(parse_incoming("1798692184 들어옴 끝 Galaxy Z Flip7 shell 보냄 1 받음 2").is_none(), "한 번 들어온 것은 한 건이다");
    }

    #[test]
    fn denied_line_and_null_exit() {
        let raw = r#"{"ts":"x","tool":"claude_ask","host":"pi","text":"rm","exit_code":null,"duration_ms":5,"denied":true}"#;
        let l = parse_line(raw).unwrap();
        assert!(l.denied);
        assert_eq!(l.exit_code, None);
        assert_eq!(l.time, "x", "ts 가 시각으로 바뀌지 않으면 원문을 그대로 쓴다");
        assert!(parse_line("not json").is_none());
    }

    #[test]
    fn filter_and_short() {
        assert!(matches("{\"text\":\"ABC\"}", "abc"));
        assert!(matches("anything", "  "));
        assert!(!matches("x", "y"));
        assert_eq!(short("a\nb\rc", 10), "a b c");
        assert_eq!(short("가나다라마", 3), "가나다");
    }

    #[test]
    fn date_label_has_korean_weekday() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        assert_eq!(date_label(d), "2026-11-06 (금)");
    }

    #[test]
    fn file_name_uses_date() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        assert!(file_for(Path::new("/x"), d).ends_with("2026-11-06.jsonl"));
    }
}
