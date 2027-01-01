#!/bin/zsh
# Claudy.app 만들기 (macOS). 사용: tools/build_mac.sh
# 결과: dist/Claudy.app (ad-hoc 서명)
set -euo pipefail
cd "$(dirname "$0")/.."
VER=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)

# 실행 파일에 빌드한 컴퓨터의 사용자 폴더 경로가 들어가지 않게 한다
export RUSTFLAGS="--remap-path-prefix=$HOME=/build"
cargo build --release

APP=dist/Claudy.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/ClaudyManager "$APP/Contents/MacOS/Claudy"
# 로그인과 기기 연결을 맡는 실행 파일. 설정 앱은 자기 곁에서 찾는다
cp ../link/target/release/claudy-link "$APP/Contents/MacOS/claudy-link"
# 원격 화면을 내주고 보는 프로그램(GRC 포크)
[[ ! -d ../grc ]] || cp ../grc/target/release/{grc-host,grc-viewer-gui} "$APP/Contents/MacOS/"

# 다른 PC 의 원격 데스크톱을 여는 창(IronRDP 의 ironrdp-viewer). scripts/build_rdp.sh 가 만든다
[[ ! -f ../dist/rdp/claudy-rdp ]] || cp ../dist/rdp/claudy-rdp "$APP/Contents/MacOS/"

# 128픽셀 이상만 담은 파일이다. 16·32픽셀을 넣으면 macOS 27 이 회색 사각형 안에 가둬 보이므로 다시 만들지 않는다
cp res/Claudy.icns "$APP/Contents/Resources/Claudy.icns"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Claudy</string>
  <key>CFBundleDisplayName</key><string>Claudy</string>
  <key>CFBundleIdentifier</key><string>com.claudy.manager</string>
  <key>CFBundleExecutable</key><string>Claudy</string>
  <key>CFBundleIconFile</key><string>Claudy</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VER}</string>
  <key>CFBundleVersion</key><string>${VER}</string>
  <key>CFBundleDevelopmentRegion</key><string>ko</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
EOF

codesign --force --deep --sign - "$APP"
echo "완료: $APP ($VER)"
