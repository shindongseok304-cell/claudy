#!/usr/bin/env bash
# 진짜 설치 파일로 업데이트를 끝에서 끝까지 시험한다(Linux). 사용: xvfb-run -a dbus-run-session bash scripts/test_update_linux.sh <설치 파일 폴더>
# 이전 판은 debug 빌드다. debug 빌드만 판 번호와 목록 주소를 바꿀 수 있다
set -u; cd "$(dirname "$0")/.."
REL=$(cd "$1" && pwd); VER=$(grep -m1 '^version' server/Cargo.toml | cut -d'"' -f2); K=Linux_x86_64.tar.gz; F=Claudy_v${VER}_$K
B=$(mktemp -d); mkdir "$B/bad" "$B/w"
tar -C "$B/w" -xf "$REL/$F"; printf '#!/bin/sh\nexit 1\n' > "$B/w/Claudy_v${VER}_Linux_x86_64/ClaudyManager"; tar -C "$B/w" -czf "$B/bad/$F" "Claudy_v${VER}_Linux_x86_64"
feed() { python3 -c "
import json,hashlib,sys
b=open(sys.argv[1],'rb').read()
json.dump({'schema':1,'releases':[{'version':'$VER','date':'2026-01-01','notes':['t'],'files':{'$K':{'size':len(b),'sha256':hashlib.sha256(b).hexdigest()}}}]},open(sys.argv[2],'w'))" "$1" "$2"; }
feed "$REL/$F" "$B/good.json"; feed "$B/bad/$F" "$B/bad.json"
bad=0; check() { if eval "$2"; then echo "  통과 $1"; else echo "  실패 $1"; bad=1; fi; }
scen() { # <이름> <목록> <파일 폴더> <자동 업데이트> <기다릴 초>
  H=$B/$1; D=$H/.local/share/claudy; mkdir -p "$D" "$H/.claudy"; echo "auto_update = $4" > "$H/.claudy/manager.toml"
  cp manager/target/debug/ClaudyManager "$D/"; printf '#!/bin/sh\necho old\n' > "$D/claudy"; chmod +x "$D/claudy"
  echo "== $1"
  HOME=$H CLAUDY_TEST_CURRENT=0.0.1 CLAUDY_TEST_FEED=$2 CLAUDY_TEST_FILES=file://$3 setsid "$D/ClaudyManager" --background >"$H/out" 2>&1 </dev/null &
  sleep "$5"; cat "$H/.claudy/update.log" 2>/dev/null; cat "$H/.claudy/update_state.json" 2>/dev/null; echo; tail -3 "$H/out"
  S=$(cat "$H/.claudy/update_state.json" 2>/dev/null); LOG=$(cat "$H/.claudy/update.log" 2>/dev/null); SV=$("$D/claudy" --version)
  check "설정 앱이 켜져 있음" 'pgrep -f "^$D/ClaudyManager" >/dev/null'
}
scen ok "$B/good.json" "$REL" true 45
check "교체 성공" '[[ $LOG == *"RESULT ok"* && $SV == *"$VER"* && $S == *"\"updated\":{"* ]]'
scen tamper "$B/good.json" "$B/bad" true 15
check "바뀐 파일은 설치하지 않음" '[[ -z $LOG && $SV == old ]]'
scen rollback "$B/bad.json" "$B/bad" true 60
check "이전 판으로 되돌림" '[[ $LOG == *"RESULT rollback"* && $SV == old ]]'
scen manual "$B/good.json" "$REL" false 15
check "자동을 끄면 설치하지 않고 권함" '[[ -z $LOG && $SV == old && $S == *"\"asked\":\"$VER\""* ]]'
pkill -f "^$B/"; exit $bad
