#!/usr/bin/env bash
# 설정 창의 크기 조절, 최소 크기, 크기와 위치 기억을 진짜 앱으로 시험한다(Linux).
# 필요: xvfb, openbox, xdotool, wmctrl, imagemagick, dbus-x11. 사용자의 ~/.claudy 는 쓰지 않는다
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(pwd)/dist/window-test; mkdir -p "$OUT"
(cd manager && cargo build --release)
B=$(pwd)/manager/target/release/ClaudyManager
export HOME=$(mktemp -d) DISPLAY=:96 LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1; unset WAYLAND_DISPLAY XDG_CONFIG_HOME
pids=(); trap 'kill "${pids[@]}" 2>/dev/null || true' EXIT
Xvfb :96 -screen 0 1600x1000x24 >/dev/null 2>&1 & pids+=($!)
sleep 1; openbox >/dev/null 2>&1 & pids+=($!)
sleep 1
start() { dbus-run-session -- "$B" > "$OUT/app.log" 2>&1 & P=$!; pids+=($P); for _ in $(seq 60); do ID=$(xdotool search --onlyvisible --name '^Claudy 설정$' 2>/dev/null | tail -1 || true); [ -n "$ID" ] && break; sleep 0.5; done; [ -n "$ID" ] || { cat "$OUT/app.log"; exit 1; }; sleep 4; }
size() { eval "$(xdotool getwindowgeometry --shell "$ID")"; echo "$WIDTH $HEIGHT"; }
start; import -window "$ID" "$OUT/linux-first.png"; echo "처음 $(size)"
xdotool windowsize --sync "$ID" 1100 800; sleep 1; echo "키움 $(size)"; [ "$(size)" = "1100 800" ]
import -window "$ID" "$OUT/linux-big.png"
xdotool windowsize "$ID" 300 200; sleep 1; echo "최소 $(size)"; [ "$(size)" = "640 440" ]
xdotool windowsize --sync "$ID" 1000 700; xdotool windowmove --sync "$ID" 300 120; sleep 1
wmctrl -i -c "$ID"; sleep 2; cat "$HOME/.claudy/window.json"; echo
kill "$P"; pkill -x ClaudyManager || true; sleep 2
start; echo "다시 켬 $(size)"; [ "$(size)" = "1000 700" ]
echo "설정 창 시험 통과"
