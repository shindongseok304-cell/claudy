#!/usr/bin/env bash
# 연결 서비스(cloud)를 Cloudflare 에 올린다. 먼저 cloud 에서 worker-build --release 를 돌린다
# 환경 변수: CLOUDFLARE_ACCOUNT_ID, CLOUDFLARE_API_TOKEN(Workers Scripts 쓰기 권한만). 토큰은 파일이나 기록에 남기지 않는다
# --dry 는 올릴 것만 보여 준다
set -euo pipefail
cd "$(dirname "$0")/../cloud/build"
NAME=claudy-link; API=https://api.cloudflare.com/client/v4/accounts
req() { curl -fsS --proto '=https' -H @<(printf 'Authorization: Bearer %s' "$CLOUDFLARE_API_TOKEN") "$@"; }
TAG=
[ "${1:-}" = --dry ] || TAG=$(req "$API/$CLOUDFLARE_ACCOUNT_ID/workers/scripts" | python3 -c 'import json,sys; print(next((s.get("migration_tag") or "" for s in json.load(sys.stdin)["result"] if s["id"]==sys.argv[1]), ""))' $NAME)
META=$(python3 - "$TAG" <<'P'
import json, sys
m = {"main_module": "index.js", "compatibility_date": "2026-12-01", "bindings": [
    {"type": "plain_text", "name": "LOGINS", "text": json.dumps(json.load(open("../logins.json")))},
    {"type": "durable_object_namespace", "name": "ROOMS", "class_name": "Room"}]}
if not sys.argv[1]:
    m["migrations"] = {"new_tag": "v1", "new_sqlite_classes": ["Room"]}
print(json.dumps(m))
P
)
F=()
while read -r f; do
  f=${f#./}
  case $f in *.wasm) t=application/wasm ;; *) t=application/javascript+module ;; esac
  F+=(-F "$f=@$f;filename=$f;type=$t")
done < <(find . -path ./.tmp -prune -o \( -name '*.js' -o -name '*.wasm' \) -print)
if [ "${1:-}" = --dry ]; then echo "$META"; printf '%s\n' "${F[@]}" | grep -v '^-F$'; exit; fi
req -X PUT "$API/$CLOUDFLARE_ACCOUNT_ID/workers/scripts/$NAME" -F "metadata=<-;type=application/json" "${F[@]}" <<<"$META" >/dev/null
req -X POST "$API/$CLOUDFLARE_ACCOUNT_ID/workers/scripts/$NAME/subdomain" -H 'Content-Type: application/json' -d '{"enabled":true}' >/dev/null
echo "올렸습니다: $NAME.$(req "$API/$CLOUDFLARE_ACCOUNT_ID/workers/subdomain" | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["subdomain"])').workers.dev"
