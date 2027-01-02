#!/usr/bin/env bash
# 설치 전 점검. 사용: scripts/preflight.sh <claudy-link 실행 파일>
# 새 PC 처럼 설정이 없을 때와 잘못된 설정이 남았을 때를 본다. 이 PC 의 설정은 건드리지 않는다
set -euo pipefail
L=$1; D=$(mktemp -d "${TMPDIR:-/tmp}/claudy-preflight.XXXXXX"); fail=0
c() { "$L" --dir "$D/$1" --file-secrets "${@:2}"; }
say() { if [ "$2" = 0 ]; then echo "통과  $1"; else echo "실패  $1"; fail=1; fi; }
mkdir "$D/new" "$D/wrong"
c wrong set client-id 1-wrong.apps.googleusercontent.com >/dev/null
for k in new wrong; do
  n=$([ $k = new ] && echo "설정 없음" || echo "잘못된 설정")
  r=0; c $k prepare | grep -q '"google":true' || r=1; say "$n: 구글 로그인 단추 켜짐" $r
  r=0; c $k check || r=1; say "$n: 계정 고르는 화면과 중개 서버" $r
done
echo "사람이 볼 것: 실제 계정으로 로그인하고 「장치」에 다른 기기가 보이는지"
exit $fail
