# Claudy

Claudy 는 PuTTY 같은 SSH 접속 프로그램의 역할을 Claude 채팅에서 하도록 만든 로컬 MCP 서버입니다.
터미널에 직접 입력하던 명령을 채팅에서 지시하면, 이 PC 와 등록한 SSH 서버에서 실행하고 결과를 채팅으로 돌려줍니다.
각 호스트의 Claude Code 에도 작업을 맡깁니다.

- Windows·macOS 는 Claude 데스크톱 앱에 확장(.mcpb)으로 설치합니다.
- Linux 는 Claude Code 에 연결합니다(`claude mcp add`).
- 설정 앱(Claudy)으로 호스트 등록, 실행 기록 검색, 명령 차단 목록, 동작 설정을 관리합니다.

## 구성

| 폴더 | 내용 |
|---|---|
| `server/` | MCP 서버(Rust, rmcp). 실행 파일 하나 |
| `link/` | 로그인과 기기 연결(Rust). 구글·네이버 로그인, 중개 서버, 기기 사이 종단간 암호화 |
| `grc/` | 원격 화면(Rust). GenealogyRemoteControl v1.1.1.7 의 포크. **이 공개 저장소에는 소스가 없습니다.** 배포하는 설치 파일에는 들어 있고, 이 소스만으로 빌드하면 원격 두 모드를 뺀 판이 됩니다 |
| `manager/` | 설정 앱(Rust, tao·wry). Windows WebView2, macOS WKWebView, Linux WebKitGTK |

## 도구 (21종)

| 도구 | 기능 |
|---|---|
| `hosts_list` | 등록된 호스트 목록 |
| `run_command` | 셸 명령 실행(출력, 종료 코드, 소요 시간). 60초(`CLAUDY_INLINE_SEC`) 안에 안 끝나는 긴 명령은 백그라운드 작업으로 넘기고 job_id 를 돌려준다 |
| `claude_ask` | 호스트의 Claude Code 에 작업 지시, 대화 이어가기 |
| `job_start` · `job_status` · `job_list` | 백그라운드 작업 |
| `file_copy` | 호스트 사이 파일·폴더 복사 |
| `app_open` | 창이 있는 프로그램 실행. Windows 는 시험용 가상 데스크톱에 최소화·비활성으로 격리 실행(기본) |
| `screen_capture` | 호스트의 사용자 화면 찍기 |
| `host_status` | 호스트의 Claudy 판, 터널·갱신 기록 |
| `claudy_update` | Claudy 갱신. 판 번호를 주면 GitHub 릴리스를 받아 Mac 은 이 서버를, Windows 는 원격 호스트를 갱신 |
| `ego_run` | ego 브라우저 스크립트 실행 |
| `browser_run` | Chrome·Edge·Aside 를 조작용 프로필로 띄우고 Playwright(CDP)로 조작. Windows 는 숨은 화면에 격리(기본). 로그인이 필요하면 mode=visible 로 다시 띄우고 끝나면 숨은 화면으로 되돌림 |
| `mac_ui_read` | macOS 앱의 창·메뉴·목록 읽기. 읽기 전용, 앱을 앞으로 꺼내지 않음 |
| `mac_ui` | macOS 앱을 앞으로 꺼내지 않고 조작(메뉴 누르기, 목록 행 고르기, 그 앱에만 키 입력). 앞에 있어야만 되는 동작은 lease 로 사용자가 손을 뗀 틈에만 잠깐 꺼냈다가 되돌림. 사용법 `packaging/axbg/README.md` |
| `phone_list` | 같은 계정으로 연결된 휴대폰 |
| `phone_read` | 휴대폰 화면의 글자·그림, 상태, 앱 목록 읽기. USB 디버깅 없이 휴대폰의 Claudy 앱이 답함 |
| `phone_do` | 휴대폰 누르기·밀기·글자 넣기·앱 열기·파일 보내기. 잠금 풀기, 비밀번호 칸, 권한 창은 휴대폰에서 직접 |
| `window_list` | Windows 가상 데스크톱과 창 목록, 격리 감시기 상태 |
| `window_capture` | Windows 창 하나 찍기(숨은 가상 데스크톱의 창 포함) |
| `window_input` | 격리한 Windows 창 조작. 단추 이름으로 누르기, 입력란 값 넣기, 클릭·글자·키·휠을 그 창에 메시지로 전달 |
| `window_close` | 격리 실행한 Windows 프로그램 닫기(pid 하나 또는 전부) |
| `window_isolate` | 이미 떠 있는 Windows 프로그램을 격리 대상으로 |

## 설정 파일

사용자 폴더의 `.claudy/hosts.toml` 에 둡니다. 설정 앱에서 고치거나 직접 편집합니다.

```toml
[[host]]
name = "this-pc"
kind = "local"

[[host]]
name = "build"
kind = "ssh"
host = "server.example.com"
port = 22
user = "user"
identity_file = "~/.ssh/id_ed25519_claudy"
# alt_host = "203.0.113.10"   # host 로 연결되지 않을 때 쓸 다른 주소
# jump = "relay"              # 먼저 거쳐 갈 ssh 호스트 이름
# shell = "powershell"        # 원격이 Windows 일 때
# desktop = true              # Windows 원격 명령을 로그온한 사용자 화면에서 실행
```

## 빌드

판올림·자동 빌드 절차는 [DEVELOP.md](DEVELOP.md) 에 있습니다.

```sh
# 서버
cd server && cargo build --release
# 설정 앱 (Linux 는 libwebkit2gtk-4.1-dev, libayatana-appindicator3-dev 필요)
cd manager && cargo build --release
```

Windows 판은 `x86_64-pc-windows-gnu`, macOS 판은 `aarch64-apple-darwin`, Linux 판은 `x86_64-unknown-linux-gnu` 대상으로 빌드합니다.
설치 꾸러미(.mcpb)는 `server/mcpb/manifest.json` 과 실행 파일로 `npx @anthropic-ai/mcpb pack` 을 실행해 만듭니다.

## 사용자 화면 비침해 (Windows)

개발·시험용 프로그램이 사용자의 화면, 마우스, 키보드를 빼앗지 않게 합니다.

- `app_open`·`browser_run` 이 띄우는 프로그램은 기본으로 숨은 화면(별도 Win32 데스크톱 `ClaudyHidden`)에 뜹니다. 이 화면의 창은 사용자가 보는 화면을 가져갈 수 없고, 사용자는 볼 수 없으며 `window_capture` 로 확인합니다. 브라우저는 이 화면에서 GPU 를 끄고 띄웁니다
- GPU 로 그리는 앱처럼 숨은 화면에서 그리지 못하는 프로그램은 `mode=desktop`(또는 `desktop` 이름 지정)으로 가상 데스크톱 「Claudy 시험」에 최소화·비활성으로 띄웁니다. 이 방식은 사용자가 Win+Tab 으로 볼 수 있습니다
- 감시기가 격리 대상과 그 자식 프로세스의 새 창을 그 데스크톱으로 옮기고, 전경을 가져가면 비활성으로 내린 뒤 사용자 화면을 원래 데스크톱으로 되돌립니다
- 실제 마우스·키보드 입력(SendInput, SetCursorPos)은 쓰지 않습니다. `window_input` 은 격리한 창과 그 자식 창(단추·입력란)에 Windows 메시지를 보내고, 사용자가 보는 데스크톱의 창은 거부합니다. 브라우저는 CDP 입력 이벤트로 조작합니다
- 숨은 가상 데스크톱의 창은 UI Automation 이 자식 요소를 내주지 않아 Win32 자식 창 기준으로 다룹니다. 자식 창이 없는 앱(WPF·Chromium·egui)은 좌표 방식이 되며, 실제 커서 위치를 읽는 컨트롤은 메시지 클릭에 반응하지 않을 수 있습니다
- 가상 데스크톱 방식에서는 사용자가 약 3분 넘게 입력하지 않은 동안 Windows 가 시험 창의 전경 가져가기를 허용합니다. 이때 감시기가 그 창을 내리고 사용자 화면을 원래 데스크톱으로 되돌립니다(1초 안팎). 숨은 화면 방식에는 이 문제가 없습니다
- 기록은 사용자 폴더의 `.claudy/isolate.log`. Windows 11 24H2 이후가 필요합니다
- Windows 11 메모장처럼 이미 떠 있는 프로세스에 일을 넘기는 단일 인스턴스 프로그램은 격리되지 않습니다

## 보안

- 키 인증 SSH 만 씁니다. 설정 앱의 「비밀번호로 키 등록」은 비밀번호를 저장하지 않습니다.
- 정규식 차단 목록에 걸리는 명령은 실행하지 않습니다.
- 실행 기록에서 토큰·키 형태 문자열은 가려서 저장합니다.

## 라이선스

MIT. 설정 앱의 Pretendard 글꼴은 SIL Open Font License 1.1 을 따릅니다(`manager/LICENSE-Pretendard.txt`).
