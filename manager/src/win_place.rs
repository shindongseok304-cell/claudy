//! 설정 창의 크기와 위치. 바꾼 값을 ~/.claudy/window.json 에 적어 두고 다음에 열 때 되살린다.
//! 모니터를 떼어 창이 화면 밖에 놓이게 되면 가운데로 되돌린다.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde_json::{Value, json};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::window::Window;

pub const W: f64 = 1000.0;
pub const H: f64 = 680.0;
pub const MIN_W: f64 = 640.0;
pub const MIN_H: f64 = 440.0;

/// 화면 하나. 왼쪽, 위, 너비, 높이(실제 화소)
type Area = (i32, i32, i32, i32);

#[derive(Debug, Clone, PartialEq)]
struct Saved {
    w: f64,
    h: f64,
    x: i32,
    y: i32,
    max: bool,
}

fn file() -> PathBuf {
    crate::paths::home_dir().join(".claudy").join("window.json")
}

fn parse(t: &str) -> Option<Saved> {
    let v: Value = serde_json::from_str(t).ok()?;
    let n = |k: &str| v[k].as_f64().filter(|n| n.is_finite() && n.abs() < 100_000.0);
    Some(Saved { w: n("w")?.max(MIN_W), h: n("h")?.max(MIN_H), x: n("x")? as i32, y: n("y")? as i32, max: v["max"] == true })
}

/// 제목 막대를 잡을 수 있을 만큼 화면 안에 있는가
fn reachable(x: i32, y: i32, w: i32, areas: &[Area]) -> bool {
    areas.iter().any(|&(ax, ay, aw, ah)| (x + w).min(ax + aw) - x.max(ax) >= 120 && y >= ay - 8 && y + 40 <= ay + ah)
}

fn areas(window: &Window) -> Vec<Area> {
    window.available_monitors().map(|m| (m.position().x, m.position().y, m.size().width as i32, m.size().height as i32)).collect()
}

fn center(window: &Window) {
    let Some(m) = window.current_monitor().or_else(|| window.primary_monitor()) else { return };
    let (ms, ws, mp) = (m.size(), window.outer_size(), m.position());
    let x = mp.x + (ms.width as i32 - ws.width as i32) / 2;
    let y = mp.y + (ms.height as i32 - ws.height as i32) / 2;
    window.set_outer_position(PhysicalPosition::new(x.max(mp.x), y.max(mp.y)));
}

/// 창 바깥 크기와 안쪽 크기의 차이(제목 막대). 화면을 붙이기 전에 잰다
static FRAME: OnceLock<(u32, u32)> = OnceLock::new();

/// 안쪽 크기. macOS 에서는 화면(WebView)을 붙인 뒤 tao 의 inner_size 가 처음 크기에 머물러 바깥 크기로 셈한다
fn inner(window: &Window) -> LogicalSize<f64> {
    let mut s = window.inner_size();
    if let (true, Some((w, h))) = (cfg!(target_os = "macos"), FRAME.get()) {
        let o = window.outer_size();
        (s.width, s.height) = (o.width.saturating_sub(*w), o.height.saturating_sub(*h));
    }
    s.to_logical(window.scale_factor())
}

/// 창을 만든 뒤, 화면을 붙이기 전에 한 번 부른다
pub fn restore(window: &Window) {
    let (i, o) = (window.inner_size(), window.outer_size());
    let _ = FRAME.set((o.width.saturating_sub(i.width), o.height.saturating_sub(i.height)));
    let Some(s) = std::fs::read_to_string(file()).ok().and_then(|t| parse(&t)) else { return center(window) };
    window.set_inner_size(LogicalSize::new(s.w, s.h));
    let w = (s.w * window.scale_factor()) as i32;
    if reachable(s.x, s.y, w, &areas(window)) {
        window.set_outer_position(PhysicalPosition::new(s.x, s.y));
    } else {
        center(window);
    }
    if s.max {
        window.set_maximized(true);
    }
}

/// 다시 열 때 부른다. 화면 밖에 있으면 가운데로 옮긴다
pub fn keep_on_screen(window: &Window) {
    if let Ok(p) = window.outer_position() {
        if !reachable(p.x, p.y, window.outer_size().width as i32, &areas(window)) {
            center(window);
        }
    }
}

/// 창을 닫거나 다른 창으로 옮겨 갈 때 부른다
pub fn save(window: &Window) {
    if !window.is_visible() || window.is_minimized() || window.fullscreen().is_some() {
        return;
    }
    let old = std::fs::read_to_string(file()).ok().and_then(|t| parse(&t));
    let max = window.is_maximized();
    let s = match (max, old.clone()) {
        // 최대로 키운 동안에는 원래 크기를 남겨 둔다
        (true, Some(o)) => Saved { max, ..o },
        _ => {
            let size = inner(window);
            let Ok(p) = window.outer_position() else { return };
            Saved { w: size.width, h: size.height, x: p.x, y: p.y, max }
        }
    };
    if old.as_ref() != Some(&s) {
        let _ = std::fs::write(file(), json!({"w": s.w, "h": s.h, "x": s.x, "y": s.y, "max": s.max}).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_sane_values() {
        let s = parse(r#"{"w":900,"h":700,"x":-1200,"y":40,"max":false}"#).unwrap();
        assert_eq!((s.w, s.h, s.x, s.y, s.max), (900.0, 700.0, -1200, 40, false));
        assert_eq!(parse(r#"{"w":10,"h":10,"x":0,"y":0}"#).unwrap().w, MIN_W);
        assert!(parse("{}").is_none() && parse("깨짐").is_none());
    }

    #[test]
    fn a_window_left_on_a_removed_monitor_comes_back() {
        let one = [(0, 0, 2560, 1440)];
        let two = [(0, 0, 2560, 1440), (-2560, 0, 2560, 1440)];
        assert!(reachable(-1200, 300, 760, &two));
        assert!(!reachable(-1200, 300, 760, &one));
        assert!(!reachable(100, 1430, 760, &one));
        assert!(reachable(2400, 100, 760, &one));
    }
}
