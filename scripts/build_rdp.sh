#!/bin/zsh
# 다른 PC 의 원격 데스크톱을 여는 창(IronRDP, MIT/Apache-2.0)을 만든다. 사용: scripts/build_rdp.sh <IronRDP 소스 폴더>
# 소스: https://github.com/Devolutions/IronRDP 의 c97ed26535d3e1d68cfadcf648d63c02cc4e4201. cmake 가 있어야 한다
# 결과: dist/rdp/claudy-rdp
set -euo pipefail
OUT=$(cd "$(dirname "$0")/.." && pwd)/dist/rdp
cd "$1"
[[ $(git rev-parse HEAD) == c97ed26535d3e1d68cfadcf648d63c02cc4e4201 ]] || { echo "정한 판의 소스가 아니다"; exit 1 }
# xrdp 는 표준 보안용 RSA 공개 키의 앞자리가 0 일 수 있다. 휴대기기판의 사본(mobile/vendor)과 같게 505비트부터 받는다
sed -i '' 's/^const MIN_MODULUS_BITS: u64 = 512;/const MIN_MODULUS_BITS: u64 = 505;/' crates/ironrdp-pdu/src/crypto/rsa.rs
grep -q 'MIN_MODULUS_BITS: u64 = 505;' crates/ironrdp-pdu/src/crypto/rsa.rs
# strip 을 켜면 이 컴퓨터의 Xcode 가 빌드 도구(proc-macro)까지 망가뜨린다. 다 만든 뒤에 줄인다
CARGO_PROFILE_RELEASE_STRIP=none cargo build --release --locked -p ironrdp-viewer --features openh264
mkdir -p "$OUT"
cp "${CARGO_TARGET_DIR:-target}/release/ironrdp-viewer" "$OUT/claudy-rdp"
strip -x "$OUT/claudy-rdp"
codesign --force --sign - "$OUT/claudy-rdp"
