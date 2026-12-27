#!/usr/bin/env bash
# Linux 에서 Linux(x86_64·arm64)·Windows 실행 파일을 만든다. 사용: scripts/build_cross.sh
# 필요: rustup 대상 x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, x86_64-pc-windows-gnu,
#       cargo-zigbuild 와 zig, mingw-w64, 설정 앱용 libwebkit2gtk-4.1-dev·libayatana-appindicator3-dev
# 결과: dist/bin/{linux-x86_64,linux-arm64,windows}/
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$(pwd)
# 실행 파일에 빌드한 컴퓨터의 경로가 들어가지 않게 한다
export RUSTFLAGS="--remap-path-prefix=$ROOT=/src --remap-path-prefix=$HOME=/build"
OUT=dist/bin
mkdir -p $OUT/linux-x86_64 $OUT/linux-arm64 $OUT/windows

# 서버. glibc 2.31(Ubuntu 20.04) 이상에서 돌도록 zigbuild 로 만든다
(cd server
 cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.31
 cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31
 cargo build --release --target x86_64-pc-windows-gnu)
cp server/target/x86_64-unknown-linux-gnu/release/claudy $OUT/linux-x86_64/
cp server/target/aarch64-unknown-linux-gnu/release/claudy $OUT/linux-arm64/
cp server/target/x86_64-pc-windows-gnu/release/claudy.exe $OUT/windows/

# 로그인과 기기 연결(claudy-link). 설정 앱이 있는 대상만 만든다. Windows 판은 설정 앱 안에 담는다
(cd link
 cargo build --release
 cargo build --release --target x86_64-pc-windows-gnu
 cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31)
cp link/target/release/claudy-link $OUT/linux-x86_64/
# arm64 판은 중개 서버용이다. 배포 파일에는 넣지 않는다
cp link/target/aarch64-unknown-linux-gnu/release/claudy-link $OUT/linux-arm64/
export CLAUDY_LINK_EXE=$ROOT/link/target/x86_64-pc-windows-gnu/release/claudy-link.exe

# 원격 화면(GRC 포크). 내주는 쪽과 보는 쪽. 공개 저장소에는 소스가 없어 건너뛰고, 그러면 원격 두 모드가 없는 판이 된다
if [[ -d grc ]]; then
(cd grc
 export CARGO_PROFILE_RELEASE_STRIP=true CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
 cargo build --locked --release -p grc-host -p grc-viewer-gui
 cargo build --locked --release -p grc-host -p grc-viewer-gui --target x86_64-pc-windows-gnu)
cp grc/target/release/{grc-host,grc-viewer-gui} $OUT/linux-x86_64/
export CLAUDY_GRC_HOST_EXE=$ROOT/grc/target/x86_64-pc-windows-gnu/release/grc-host.exe
export CLAUDY_GRC_VIEWER_EXE=$ROOT/grc/target/x86_64-pc-windows-gnu/release/grc-viewer-gui.exe
fi

# 설정 앱. Linux 판은 이 컴퓨터의 WebKitGTK 로 링크한다(x86_64 만)
(cd manager
 env -u CLAUDY_LINK_EXE -u CLAUDY_GRC_HOST_EXE -u CLAUDY_GRC_VIEWER_EXE cargo build --release
 cargo build --release --target x86_64-pc-windows-gnu)
cp manager/target/release/ClaudyManager $OUT/linux-x86_64/
cp manager/target/x86_64-pc-windows-gnu/release/ClaudyManager.exe $OUT/windows/
ls -l $OUT/*
