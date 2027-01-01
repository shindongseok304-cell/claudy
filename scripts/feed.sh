#!/usr/bin/env bash
# genealogypost 에 올릴 판 목록을 만든다. 사용: scripts/feed.sh [지금 올라가 있는 목록]
# packaging/updates.json 의 달라진 점에 dist/release 의 설치 파일 4종의 크기와 SHA-256 을 적는다.
# 지난 판의 파일 값은 지금 올라가 있는 목록에서 이어받는다. 결과: dist/release/updates.json
set -euo pipefail
cd "$(dirname "$0")/.."
VER=$(grep -m1 '^version' server/Cargo.toml | cut -d'"' -f2)
python3 - "$VER" "${1:-}" <<'P'
import hashlib, json, os, sys
ver, old = sys.argv[1:3]
new = json.load(open("packaging/updates.json", encoding="utf8"))
was = {r["version"]: r.get("files") for r in json.load(open(old, encoding="utf8"))["releases"]} if old else {}
assert new["releases"][0]["version"] == ver, "packaging/updates.json 맨 앞이 이번 판이 아니다"
for r in new["releases"]:
    if was.get(r["version"]):
        r["files"] = was[r["version"]]
files = {}
for k in ("Windows.zip", "Mac.zip", "Linux_x86_64.tar.gz", "Linux_arm64.tar.gz"):
    b = open(f"dist/release/Claudy_v{ver}_{k}", "rb").read()
    files[k] = {"size": len(b), "sha256": hashlib.sha256(b).hexdigest()}
new["releases"][0]["files"] = files
json.dump(new, open("dist/release/updates.json", "w", encoding="utf8"), ensure_ascii=False, indent=1)
print(json.dumps(files, indent=1))
P
(cd server && cargo run -q --example sign_feed -- sign "${CLAUDY_UPDATE_KEY:-$HOME/.claudy/sign/update_ed25519.key}" ../dist/release/updates.json)
