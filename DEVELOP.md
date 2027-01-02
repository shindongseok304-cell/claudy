# 개발 절차

이 저장소가 Claudy 소스의 원본이다. 원격 화면(`grc/`)만 비공개 저장소에 따로 둔다.

## 판올림

0. 시험판이라도 다른 기기에 설치할 때마다 판을 올린다. PC 판과 휴대기기판(`mobile/android/app/build.gradle.kts`, iOS 프로젝트)은 같은 번호를 쓴다
1. `server/Cargo.toml` 의 `version` 과 `server/mcpb/manifest.json`·`manifest.mac.json` 의 `version` 을 함께 올린다
2. `packaging/updates.json` 맨 앞에 새 판과 달라진 점을 적는다. 설정 앱의 「업데이트」 화면에 그대로 보인다
3. 설정 앱을 고쳤으면 `manager/Cargo.toml` 의 `version` 과 `manager/ui/index.html` 의 시연용 판 번호를 올린다
4. `main` 에 push 하면 「시험」 작업이 서버·설정 앱 시험을 돌린다
5. 원격 화면 소스(`grc/`)는 공개하지 않는다. 비공개 저장소는 이 저장소에 `grc/` 를 더한 것이고, 두 저장소의 나머지 파일은 같아야 한다
6. 비공개 저장소에서 「릴리스」 작업을 손으로 돌려 Windows·macOS·Linux 배포 파일 4종을 만들고 받는다. 같은 작업이 그 파일로 업데이트되는지도 시험한다
7. 이 저장소에 태그 `v<판>` 을 올리고, 받은 파일 4종으로 GitHub 릴리스를 `--latest=false` 로 만든다
8. `scripts/feed.sh <지금 올라가 있는 목록>` 이 만든 `updates.json` 을 그 릴리스에 파일로 올린다. 설치된 Claudy 는 최신 릴리스의 이 목록을 보고 새 판을 안다. 0.8.0 까지는 홈페이지의 목록을 보므로, 그 판이 남아 있는 동안은 홈페이지에도 같은 파일을 둔다
9. `gh release edit v<판> --latest` 로 최신 판을 바꾼다. `updates.json` 을 올리기 전에 바꾸면 새 판 확인이 실패한다

설정 앱은 GitHub 에서 받은 파일의 크기와 SHA-256 이 목록과 같을 때만 설치한다. 한 번 올린 설치 파일은 바꾸지 않는다. 고칠 일이 있으면 판을 올린다

## 설치 전 점검

다른 기기에 설치하기 전에 반드시 한다. 개발 PC 에는 지난 설정이 남아 있어 새 PC 에서만 나는 결함이 보이지 않는다.

1. `scripts/preflight.sh <claudy-link 실행 파일>` (Windows 는 `scripts/preflight.ps1`). 설정이 없는 폴더와 잘못된 설정이 남은 폴더에서 로그인 단추가 켜지는지, 로그인 서비스가 계정 고르는 화면까지 여는지, 연결 서비스가 응답하는지 본다
2. `cd link && cargo test`. 로그인한 뒤 기기 목록이 보이고 직접 연결되는 것까지 모의 로그인으로 본다
3. 사람이 할 일: 실제 계정을 골라 로그인하고 「장치」에 다른 기기가 보이는지 본다. 자동 점검은 이 단계를 대신하지 못한다

## 직접 빌드

| 위치 | 명령 | 결과 |
|---|---|---|
| Linux | `scripts/build_cross.sh` | `dist/bin/linux-x86_64`, `linux-arm64`, `windows` |
| macOS | `scripts/build_mac.sh` | `dist/bin/mac` (서명 스크립트를 `CLAUDY_SIGN` 으로 주면 그것으로 서명) |
| 어디서나 | `scripts/package.sh` | `dist/release` 의 zip·tar.gz |

실행기가 만든 macOS 판은 ad-hoc 서명이다. 공개하기 전에 서명 키가 있는 Mac 에서 `CLAUDY_SIGN=<서명 스크립트> scripts/sign_mac.sh <받은 Mac.zip> <결과 zip>` 으로 고정 서명을 입힌다. 그래야 업데이트해도 사용자가 켜 둔 macOS 권한이 풀리지 않는다. Apple 인증서는 아니므로 받은 사람의 Mac 에서 처음 열 때 「확인되지 않은 개발자」 경고가 나오면 Finder 에서 오른쪽 클릭 → 열기로 연다.

## 빌드에 쓰는 Rust

GitHub 의 빌드와 시험은 Rust 1.100.1 로 고정한다. 1.101.0 으로 만든 Windows 서버(`x86_64-pc-windows-gnu`)는 시작하자마자 0xC0000005 로 끝난다
(2026-12-27 에 Ubuntu 22.04·24.04, strip 유무 조합으로 확인. 0.1.56 의 Windows 판이 이 결함으로 나갔다). 올릴 때는 `update-windows` 작업이
묶은 서버를 실제 Windows 에서 켜 보고 통과하는지 먼저 본다.
