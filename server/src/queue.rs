//! 같은 PC 의 여러 Claude 세션이 화면·창을 다루는 호출을 동시에 보내면 서로의 입력을 덮는다.
//! 호스트마다 잠금 폴더 <base>/queue/<host>.lock 을 두어 이런 호출을 한 번에 하나씩 실행한다.
//! 잠금 폴더 만들기(create_dir)는 원자적이라 프로세스 사이에서도 순서가 지켜진다.
//! 주인 프로세스가 죽었거나 잠금이 오래되면 버리고 가져간다.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::util;

/// 기다리는 최대 시간. 넘으면 잠금 없이 실행하고 기록만 남긴다.
const MAX_WAIT: Duration = Duration::from_secs(300);
/// 이보다 오래된 잠금은 주인과 관계없이 버린다(도구 제한 시간 최대 1800초 + 여유).
const STALE: Duration = Duration::from_secs(1900);

pub struct Guard {
    dir: Option<PathBuf>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(d) = self.dir.take() {
            let _ = fs::remove_dir_all(d);
        }
    }
}

fn safe(host: &str) -> String {
    host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

fn owner_pid(dir: &PathBuf) -> Option<u32> {
    fs::read_to_string(dir.join("owner")).ok()?.split_whitespace().next()?.parse().ok()
}

fn stale(dir: &PathBuf) -> bool {
    let old = fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|a| a > STALE)
        .unwrap_or(false);
    if old {
        return true;
    }
    match owner_pid(dir) {
        Some(pid) => pid != std::process::id() && !util::pid_alive(pid),
        // 주인 파일을 아직 못 쓴 순간일 수 있어 2초가 지나야 버린다
        None => fs::metadata(dir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|a| a > Duration::from_secs(2))
            .unwrap_or(false),
    }
}

/// 호스트 잠금을 얻을 때까지 기다린다. 기다린 시간이 0.5초를 넘으면 감사 로그에 queue_wait 를 남긴다.
pub async fn acquire(host: &str, tool: &str) -> Guard {
    let root = util::base_dir().join("queue");
    let _ = fs::create_dir_all(&root);
    let dir = root.join(format!("{}.lock", safe(host)));
    let t0 = Instant::now();
    let mut holder = String::new();
    loop {
        match fs::create_dir(&dir) {
            Ok(()) => {
                let _ = fs::write(dir.join("owner"), format!("{} {} {}", std::process::id(), util::session_id(), tool));
                let waited = t0.elapsed().as_millis();
                if waited > 500 {
                    crate::log_audit("queue_wait", host, &format!("{tool} 앞 호출 대기 ({holder})"), Some(0), waited, false);
                }
                return Guard { dir: Some(dir) };
            }
            Err(_) => {
                if holder.is_empty() {
                    holder = fs::read_to_string(dir.join("owner")).unwrap_or_default().trim().to_string();
                }
                if stale(&dir) {
                    let _ = fs::remove_dir_all(&dir);
                    continue;
                }
                if t0.elapsed() > MAX_WAIT {
                    crate::log_audit("queue_wait", host, &format!("{tool} 대기 한도 초과, 잠금 없이 실행 ({holder})"), Some(1), t0.elapsed().as_millis(), false);
                    return Guard { dir: None };
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serializes_same_host() {
        let h = format!("t-{}", util::session_id());
        let g = acquire(&h, "a").await;
        let h2 = h.clone();
        let t = tokio::spawn(async move {
            let t0 = Instant::now();
            let _g = acquire(&h2, "b").await;
            t0.elapsed()
        });
        tokio::time::sleep(Duration::from_millis(700)).await;
        drop(g);
        let waited = t.await.unwrap();
        assert!(waited >= Duration::from_millis(600), "{waited:?}");
    }

    #[tokio::test]
    async fn takes_over_dead_owner() {
        let h = format!("d-{}", util::session_id());
        let dir = util::base_dir().join("queue").join(format!("{h}.lock"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("owner"), "999999 dead x").unwrap();
        let t0 = Instant::now();
        let _g = acquire(&h, "a").await;
        assert!(t0.elapsed() < Duration::from_secs(2));
    }
}
