#!/bin/bash
# 설정 앱이 받아 대조하고 푼 새 판으로 서버와 설정 앱을 바꾼다(Linux). 바꾸는 일은 배포 파일의 install.sh 가 한다.
# 인자: <푼 폴더> <판> <지금 설정 앱의 pid, 0 이면 찾아서 끔> <설치 폴더> <기록 파일> <창 보이기 0|1>
# 새 앱이 켜지지 않으면 이전 것으로 되돌린다. 마지막 줄은 RESULT ok | rollback | fail 이다
X=$1; VER=$2; PID=$3; DST=$4; LOG=$5; SHOW=$6
exec >>"$LOG" 2>&1
say() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*"; }
fail() { say "RESULT fail $*"; exit 1; }
say "설치 시작 v$VER → $DST"
SRC=$(echo "$X"/Claudy_v"$VER"_Linux_*); APP="$DST/ClaudyManager"
[ -f "$SRC/ClaudyManager" ] && [ -f "$SRC/install.sh" ] || fail "설치 파일에 설정 앱이 없음"
"$SRC/claudy" --version 2>/dev/null | grep -qF "$VER" || fail "새 서버가 실행되지 않음"
running() { pgrep -f "^$APP" >/dev/null; }
start() { if [ "$SHOW" = 1 ]; then setsid "$APP" >/dev/null 2>&1 </dev/null & else setsid "$APP" --background >/dev/null 2>&1 </dev/null & fi; }
alive() { for _ in $(seq 20); do sleep 1; running && { sleep 5; running && return 0; return 1; }; done; return 1; }
OLD="$DST/_old/$(date +%Y%m%d-%H%M%S)"; mkdir -p "$OLD" || fail "설치 폴더에 쓸 수 없음"
for f in claudy ClaudyManager claudy-link grc-host grc-viewer-gui claudy.png MANAGER_VERSION; do [ ! -f "$DST/$f" ] || cp -p "$DST/$f" "$OLD/"; done
back() { for f in "$OLD"/*; do cp -p "$f" "$DST/.new" && mv -f "$DST/.new" "$DST/$(basename "$f")"; done; }
sh "$SRC/install.sh" || { back; fail "install.sh 실패"; }
[ "$PID" != 0 ] || PID=$(pgrep -f "^$APP" | head -1)
if [ -n "$PID" ]; then
  # 설정 앱이 띄운 연결 프로그램(ssh, claudy-link, grc-host)은 앱이 꺼져도 남으므로 함께 끈다. 이 스크립트는 뺀다
  KIDS=$(pgrep -P "$PID" | grep -vx "$$")
  kill "$PID" 2>/dev/null
  for _ in $(seq 20); do kill -0 "$PID" 2>/dev/null || break; sleep 0.5; done
  kill -9 "$PID" 2>/dev/null
  for k in $KIDS; do kill "$k" 2>/dev/null; done
fi
start
if alive; then rm -rf "$X"; say "RESULT ok v$VER"; exit 0; fi
say "새 설정 앱이 켜지지 않아 이전 판으로 되돌림"
back; start
say "RESULT rollback"
