#!/usr/bin/env bash
# 원격 화면을 끝에서 끝까지 시험한다(Linux). 가상 X11 화면 → grc-host → 진짜 sshd → 설정 앱의 통로 → 뷰어.
# 필요: xvfb, xterm, imagemagick, openssh-server. 사용자의 ~/.ssh 와 ~/.claudy 는 쓰지 않는다
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$(pwd); OUT=$ROOT/dist/remote-test; W=$(mktemp -d); mkdir -p "$OUT"
(cd grc && cargo build --locked --release -p grc-host -p grc-viewer -p grc-viewer-gui)
# 시험 파일이 놓이는 곳은 cargo 판마다 달라 cargo 가 알려 주는 값을 쓴다
D=$(cd manager && cargo test --lib --no-run --message-format=json | python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l) if l.startswith("{") else {}
    if m.get("executable"): print(m["executable"])' | tail -1)
[ -x "$D" ]
B=$(dirname "$D")
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true; rm -f "$B/grc-host" "$B/grc-viewer-gui"' EXIT

export DISPLAY=:97 LIBGL_ALWAYS_SOFTWARE=1; unset WAYLAND_DISPLAY
Xvfb :97 -screen 0 1280x800x24 >/dev/null 2>&1 & pids+=($!)
sleep 2
xterm -geometry 100x30+40+40 -bg navy -fg white -e 'while :; do date; sleep 0.3; done' & pids+=($!)

# 뷰어가 친 글자를 받는 창
LC_ALL=C.UTF-8 xterm -u8 -geometry 60x8+20+560 -e "stty -echo; cat > $OUT/typed.txt" & pids+=($!)

ssh-keygen -qt ed25519 -N '' -f "$W/hk"; ssh-keygen -qt ed25519 -N '' -f "$W/ck"
chmod 755 "$W"; mkdir -p "$W/home"
cat > "$W/sshd" <<C
Port 47223
ListenAddress 127.0.0.1
HostKey $W/hk
AuthorizedKeysFile $W/ck.pub
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PidFile none
Subsystem sftp internal-sftp
ForceCommand internal-sftp -d $W/home
C
sudo mkdir -p /run/sshd
/usr/sbin/sshd -D -f "$W/sshd" -E "$W/sshd.log" & pids+=($!)
sleep 1

# 뷰어 창 대신 명령줄 뷰어로 받은 화면을 재고 그림으로 남긴다
printf '시험용 비밀번호 0123' > "$W/pw"
install -m 755 grc/target/release/grc-host "$B/grc-host"
cat > "$B/grc-viewer-gui" <<V
#!/bin/sh
while [ \$# -gt 0 ]; do case "\$1" in --id) I=\$2;; --addr) A=\$2;; --pin) P=\$2;; esac; shift; done
exec $ROOT/grc/target/release/grc-viewer --id "\$I" --addr "\$A" --pin "\$P" --mode unattended --password-file $W/pw --stats --wait 4 --click 150,600 --type 'Claudy 한글 가나 ok
' --send-text '클립보드 한글' --save-frame $OUT/frame.bmp > $OUT/viewer.txt 2>&1
V
chmod +x "$B/grc-viewer-gui"
CLAUDY_REMOTE_TEST="$(id -un)@127.0.0.1:47223:$W/ck:$W/home" "$D" real_remote --nocapture || { cat "$W/sshd.log" "$OUT/viewer.txt"; exit 1; }
cat "$OUT/viewer.txt"
grep -q '화면 1280x800' "$OUT/viewer.txt"
cat "$OUT/typed.txt"
grep -qx 'Claudy 한글 가나 ok' "$OUT/typed.txt"
convert "$OUT/frame.bmp" "$OUT/frame.png" && rm "$OUT/frame.bmp"

# 뷰어 창의 첫 화면(비밀번호만 묻는 화면)
kill "${pids[1]}" 2>/dev/null || true
grc/target/release/grc-viewer-gui --id 531476664 --addr 127.0.0.1:1 --pin 'C57B 85C5 D6C7 D5A7 CEFC F3D4' '--brief=사무실 PC' --data-dir "$W/v" & pids+=($!)
sleep 6
import -window root "$OUT/viewer-window.png"
kill -0 "${pids[-1]}"
echo "원격 화면 시험 통과"
