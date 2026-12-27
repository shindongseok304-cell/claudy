#!/bin/bash
# 설정 앱이 받아 대조하고 푼 새 판으로 서버와 설정 앱을 바꾼다(macOS).
# 인자: <푼 폴더> <판> <지금 설정 앱의 pid, 0 이면 찾아서 끔> <바꿀 앱> <기록 파일> <창 보이기 0|1>
# 새 앱이 켜지지 않으면 앱과 서버를 이전 것으로 되돌린다. 마지막 줄은 RESULT ok | rollback | fail 이다
X=$1; VER=$2; PID=$3; DST=$4; LOG=$5; SHOW=$6
exec >>"$LOG" 2>&1
say() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*"; }
fail() { say "RESULT fail $*"; rm -rf "$DST.new"; exit 1; }
say "설치 시작 v$VER → $DST"
SRV="$X/mc/server/claudy"; APP="$X/Claudy_v${VER}_Mac/Claudy.app"
[ -f "$SRV" ] && [ -d "$APP" ] || fail "설치 파일에 서버나 설정 앱이 없음"
SIGN="$HOME/.claudy/sign/sign.sh"
# 배포본의 고정 서명은 그대로 둔다. 다시 서명하면 판마다 다른 앱으로 보여 사용자가 켜 둔 macOS 권한이 풀린다
kept() { codesign --verify "$1" 2>/dev/null && ! codesign -dvv "$1" 2>&1 | grep -q '^Signature=adhoc'; }
sign() { if [ -x "$SIGN" ]; then "$SIGN" "$1" "$2" >/dev/null 2>&1; elif ! kept "$1"; then codesign --force --deep --sign - --identifier "$2" "$1" >/dev/null 2>&1; fi; }
# 확장 묶음(zip)은 실행 권한을 담지 않는다(12.09 실측: 교체한 서버가 Permission denied)
chmod +x "$SRV"; sign "$SRV" com.claudy.server
[ -f "$X/mc/server/axbg" ] && { chmod +x "$X/mc/server/axbg"; sign "$X/mc/server/axbg" com.claudy.axbg; }
"$SRV" --version 2>/dev/null | grep -qF "$VER" || fail "새 서버가 실행되지 않음"
sign "$APP" com.claudy.manager
codesign --verify "$APP" || fail "새 설정 앱의 서명이 맞지 않음"
# 쓸 수 없는 자리면 아무것도 바꾸기 전에 멈춘다
# 옛 앱이 Spotlight 검색에 함께 나오지 않게 이름이 .noindex 로 끝나는 폴더에 둔다
OA="$HOME/Claudy/_old_app"; [ -d "$OA" ] && [ ! -L "$OA" ] && [ ! -e "$OA.noindex" ] && mv "$OA" "$OA.noindex"
mkdir -p "$(dirname "$DST")" "$OA.noindex"
rm -rf "$DST.new"; ditto "$APP" "$DST.new" || fail "앱을 둘 자리에 쓸 수 없음"

OLD="$OA.noindex/$(date +%Y%m%d-%H%M%S)"; mkdir -p "$OLD"
put() { cp "$1" "$2.new" && chmod "$3" "$2.new" && mv -f "$2.new" "$2"; }
E=""
for d in "$HOME/Library/Application Support/Claude/Claude Extensions"/*/; do
  if [ -x "$d/server/claudy" ] && grep -q '"name"[[:space:]]*:[[:space:]]*"claudy"' "$d/manifest.json" 2>/dev/null; then E="${d%/}"; break; fi
done
if [ -n "$E" ]; then
  mkdir "$OLD/ext"; cp -p "$E/server/claudy" "$E/manifest.json" "$OLD/ext/"; [ -f "$E/server/axbg" ] && cp -p "$E/server/axbg" "$OLD/ext/"
  put "$SRV" "$E/server/claudy" 755 && put "$X/mc/manifest.json" "$E/manifest.json" 644 || fail "서버를 바꾸지 못함"
  # mac_ui 가 부르는 axbg 는 서버와 같은 폴더에 둔다(0.1.55 부터 묶음에 들어 있다)
  [ -f "$X/mc/server/axbg" ] && put "$X/mc/server/axbg" "$E/server/axbg" 755
  say "서버 교체 v$VER (Claude 앱을 다시 켜면 적용)"
else
  say "Claude 확장 폴더를 찾지 못해 서버는 바꾸지 않음"
fi

running() { pgrep -f "^$DST/Contents/MacOS/Claudy" >/dev/null; }
start() { if [ "$SHOW" = 1 ]; then open "$DST"; else open -g "$DST" --args --background; fi; }
alive() { # 켜진 뒤 5초를 버티는지 본다
  for _ in $(seq 20); do sleep 1; running && { sleep 5; running && return 0; return 1; }; done; return 1
}
[ "$PID" != 0 ] || PID=$(pgrep -f "^$DST/Contents/MacOS/Claudy" | head -1)
if [ -n "$PID" ]; then
  # 설정 앱이 띄운 연결 프로그램(ssh, claudy-link, grc-host)은 앱이 꺼져도 남으므로 함께 끈다. 이 스크립트는 뺀다
  KIDS=$(pgrep -P "$PID" | grep -vx "$$")
  kill "$PID" 2>/dev/null
  for _ in $(seq 20); do kill -0 "$PID" 2>/dev/null || break; sleep 0.5; done
  kill -9 "$PID" 2>/dev/null
  for k in $KIDS; do kill "$k" 2>/dev/null; done
fi
[ ! -d "$DST" ] || mv "$DST" "$OLD/Claudy.app" || { start; fail "이전 앱을 옮기지 못함"; }
mv "$DST.new" "$DST"
start
if alive; then rm -rf "$X"; say "RESULT ok v$VER"; exit 0; fi
say "새 설정 앱이 켜지지 않아 이전 판으로 되돌림"
mv "$DST" "$OLD/Claudy_failed.app"
[ -d "$OLD/Claudy.app" ] && mv "$OLD/Claudy.app" "$DST"
if [ -n "$E" ]; then
  put "$OLD/ext/claudy" "$E/server/claudy" 755; put "$OLD/ext/manifest.json" "$E/manifest.json" 644
  [ -f "$OLD/ext/axbg" ] && put "$OLD/ext/axbg" "$E/server/axbg" 755
fi
start
say "RESULT rollback"
