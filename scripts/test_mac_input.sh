#!/usr/bin/env bash
# Mac 화면 내주기의 보기와 조작을 실제로 시험한다. 뷰어 → grc-host → CGEvent → 시험용 창.
# 진짜 마우스와 키보드를 움직이므로 쓰고 버리는 실행기에서만 돌린다
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "쓰고 버리는 실행기에서만 돌립니다" >&2; exit 2; }
cd "$(dirname "$0")/.."
OUT=$PWD/dist/mac-input; W=$(mktemp -d); mkdir -p "$OUT"
(cd grc && cargo build --locked --release -p grc-host -p grc-viewer && cargo build --locked --release -p grc-platform --example mac_input)
R=$PWD/grc/target/release
"$R/grc-host" --permissions
swiftc -O scripts/mac_input/receiver.swift -o "$W/receiver"
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true; screencapture -x "$OUT/end.png" || true' EXIT
"$W/receiver" "$OUT/events.jsonl" "$OUT/text.txt" "$W/at" & pids+=($!)
for _ in $(seq 50); do [ -s "$W/at" ] && break; sleep 0.2; done
sleep 1; cat "$W/at"; echo
read -r X Y _ < "$W/at" || true  # 줄 끝이 없으면 read 는 1 로 끝난다

printf 'test password 0123' > "$W/pw"
serve() { # 정책
  rm -f "$W/host.json"
  "$R/grc-host" --bind 127.0.0.1 --port 47861 --policy "$1" --clipboard off --data-dir "$W/h" --status-file "$W/host.json" --unattended-file "$W/pw" & H=$!; pids+=($H)
  for _ in $(seq 50); do [ -s "$W/host.json" ] && break; sleep 0.2; done
}
view() {
  "$R/grc-viewer" --id "$(jq -r .id "$W/host.json")" --addr 127.0.0.1:47861 --pin "$(jq -r .fingerprint "$W/host.json")" \
    --mode unattended --password-file "$W/pw" --data-dir "$W/v" "$@"
}
# 1. 보기만 허용이면 누르기와 글자가 들어오지 않는다
serve view
view --wait 2 --click "$((X + 300)),$((Y + 60))" --type 'no' || true
sleep 1; kill $H; wait $H 2>/dev/null || true
cp "$OUT/events.jsonl" "$OUT/events_view.jsonl"
# 2. 조작을 허용하면 뷰어가 누르고 친 것이 창에 들어온다
serve default
view --wait 3 --save-frame "$OUT/frame.bmp" --stats --click "$((X + 300)),$((Y + 60))" --type $'Claudy 0158 한글 가나\nok'
sleep 1; kill $H; wait $H 2>/dev/null || true
wc -l < "$OUT/events.jsonl" > "$W/n"
# 3. 두 번 누르기, 끌기, 휠, 조합 키
"$R/examples/mac_input" $((X + 100)) $((Y + 350)) $((X + 400)) $((Y + 450))
sleep 1
python3 - "$OUT" "$X" "$Y" "$(cat "$W/n")" <<'P'
import json, sys
o, X, Y, n = sys.argv[1], *map(int, sys.argv[2:])
load = lambda f: [json.loads(l) for l in open(f"{o}/{f}")]
bad = []
def ok(name, c, got=""):
    print("통과" if c else "실패", name, "" if c else got)
    if not c: bad.append(name)
near = lambda e, x, y: abs(e["x"] - x) <= 1 and abs(e["y"] - y) <= 1
v = [e for e in load("events_view.jsonl") if e["t"] in ("down", "key")]
ok("보기만 허용이면 조작을 받지 않음", not v, v)
ev = load("events.jsonl"); a, b = ev[len(load("events_view.jsonl")):n], ev[n:]
d = [e for e in a if e["t"] == "down"]
ok("뷰어의 누르기가 맞는 자리에 옴", len(d) == 1 and near(d[0], X + 300, Y + 60), d)
t = open(f"{o}/text.txt").read()
ok("뷰어가 친 영문, 한글, 줄바꿈", t.startswith("Claudy 0158 한글 가나\nok"), repr(t))
P, Q = (X + 100, Y + 350), (X + 400, Y + 450)
d = [e for e in b if e["t"] == "down"]
ok("한 번, 두 번 누르기", [e["n"] for e in d[:2]] == [1, 2] and all(near(e, *P) for e in d[:2]), d)
ok("오른쪽과 가운데 단추", [e["b"] for e in d[2:4]] == [1, 2], d)
g = [e for e in b if e["t"] == "drag"]; u = [e for e in b if e["t"] == "up"]
ok("끌어 놓기", g and near(g[-1], *Q) and near(u[-1], *Q), (g, u))
w = [e for e in b if e["t"] == "wheel"]
ok("세로와 가로 휠", any(e["dy"] < 0 for e in w) and any(e["dx"] < 0 for e in w), w)
k = [(e["code"], e["mods"] & 0x1e) for e in b if e["t"] == "key"]
# Shift 2, Control 4, Option 8, Command 16
ok("글자, Shift, Command, Option 조합", k == [(0, 0), (0, 2), (40, 16), (123, 8)], k)
f = [e for e in b if e["t"] == "flags"]
ok("끝나면 눌린 키를 놓음", f and f[-1]["mods"] & 0x1e == 0, f)
sys.exit(1 if bad else 0)
P
