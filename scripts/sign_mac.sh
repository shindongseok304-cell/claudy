#!/bin/zsh
# 배포용 Mac zip 을 고정 서명으로 다시 묶는다. 사용: CLAUDY_SIGN=<서명 스크립트> scripts/sign_mac.sh <Claudy_v…_Mac.zip> <결과 zip>
# ad-hoc 서명은 판마다 달라서, 업데이트하면 사용자가 켜 둔 macOS 권한(화면 기록 등)이 풀린다.
# 서명 키는 저장소에 없으므로 실행기가 아니라 키가 있는 Mac 에서 돌린다
set -euo pipefail
SRC=${1:A}; DST=${2:A}; W=$(mktemp -d)
[[ ! -e $DST ]] || { echo "이미 있습니다: $DST" >&2; exit 1 }
ditto -xk $SRC $W; D=($W/Claudy_v*_Mac); D=$D[1]; M=($D/*.mcpb); M=$M[1]
"$CLAUDY_SIGN" $D/Claudy.app com.claudy.manager
mkdir $W/m; (cd $W/m && unzip -q $M)
"$CLAUDY_SIGN" $W/m/server/claudy com.claudy.server
"$CLAUDY_SIGN" $W/m/server/axbg com.claudy.axbg
(cd $W/m && zip -q $M server/claudy server/axbg)
(cd $W && zip -qry $DST ${D:t})
codesign -dr - $D/Claudy.app 2>&1 | tail -1
