# axbg  macOS 앱을 앞으로 꺼내지 않고 조작하는 도구

Claudy 의 `mac_ui_read`, `mac_ui` 도구가 부르는 실행 파일이다. Claudy 를 새 판으로 바꾸기 전에도 `run_command` 에서 바로 쓸 수 있다.

- 위치  `~/.claudy/axbg/axbg` (소스 `axbg.swift`, 빌드 `swiftc -O axbg.swift -o axbg`)
- 원칙  앱을 앞으로 꺼내지 않는다. 실제 커서를 옮기지 않는다. 키와 클릭은 대상 프로세스에만 보낸다
- 결과  JSON. `front_changed` 와 `cursor_moved` 가 false 인지 본다. `before`, `after` 에 맨 앞 앱과 커서 위치가 남는다
- 권한  손쉬운 사용(Claudy 를 띄운 Claude 앱에 이미 켜져 있음). 화면 기록 권한은 쓰지 않는다

## 쓰는 법

```bash
~/.claudy/axbg/axbg '[{"op":"menu_list","app":"com.apple.FinalCut","path":["파일"]}]'
~/.claudy/axbg/axbg - < steps.json
```

동작 하나 또는 배열을 준다. 배열은 순서대로 실행하고 하나라도 실패하면 거기서 멈춘다. 동작마다 `wait`(초)를 주면 실행 뒤 그만큼 기다린다.

| 동작 | 인자 | 하는 일 |
|---|---|---|
| `front` | 없음 | 맨 앞 앱과 커서 위치 |
| `windows` | app | 창 목록, 앱이 앞에 있는지(active) |
| `menu_list` | app, path | 메뉴 항목 이름, 활성 여부, 단축키. path 가 비면 메뉴 막대 |
| `tree` | app, path, depth, role, match, limit | 요소 트리. role 과 match(글자 포함)로 거른다 |
| `get` | app, path | 요소 하나의 값, 속성 이름, 가능한 동작 |
| `menu_press` | app, path, expect_title | 메뉴 항목 누르기. 비활성이면 누르지 않고 오류. expect_title 과 실제 이름이 다르면 누르지 않음 |
| `row` | app, outline, name, do, suffix | 목록에서 이름으로 행 찾기. do 는 get, select, press |
| `act` | app, path, action | 요소 동작(기본 AXPress) |
| `set` | app, path, attr, value | 요소 속성 값 넣기(기본 AXValue). 입력란 채우기에 쓴다 |
| `key` | app, keys, gap | 그 앱에만 키 입력. 예 `["home","cmd+shift+e"]` |
| `type` | app, text | 그 앱에만 글자 입력 |
| `click` | app, x, y, count | 그 앱에만 클릭(실제 커서는 그대로). 앱에 따라 무시됨 |

경로(path) 쓰는 법
- `w:<창 제목>/0/3/1`  창을 제목으로 고르고 자식 번호로 내려간다. 창 번호(`w0`)는 앱이 앞에 있는지에 따라 순서가 바뀌므로 제목을 쓴다
- `w:<창 제목>//role=AXOutline,desc=사이드바/3`  창 아래를 훑어 조건에 맞는 첫 요소를 찾는다. 화면 배치가 바뀌어도 깨지지 않는다
- 메뉴 이름에는 `*` 를 쓸 수 있다. 예 `["파일","*보관함 닫기"]`

## 앞에 있어야만 되는 동작 (lease)

```json
{"lease": {"app": "com.apple.FinalCut", "idle_sec": 3, "max_wait": 60},
 "ops": [{"op": "menu_press", "app": "com.apple.FinalCut", "path": ["윈도우", "이동", "타임라인"]}]}
```

- 사용자가 idle_sec 초 이상 키보드와 마우스를 쓰지 않은 틈에만 대상 앱을 앞으로 꺼낸다. max_wait 안에 틈이 없으면 아무것도 하지 않고 오류를 낸다
- 동작이 끝나면 원래 맨 앞 앱으로 되돌린다. 결과의 `lease.held_ms` 가 앞에 나와 있던 시간이다
- 도중에 사용자 입력이 감지되면 남은 동작을 하지 않고 되돌린다(`yield_on_input`, 기본 켬). axbg 가 보낸 키가 입력으로 잡힌 적이 있으므로(1회 관찰) lease 안에서 `key` 를 쓸 때는 `"yield_on_input": false` 를 준다
- lease 는 꼭 필요한 동작만 넣어 1초 안팎으로 끝낸다

## Final Cut Pro 12.4 시험 결과 (2026-12-23, macOS 27.0.1, 시험용 보관함)

FCP 를 뒤에 둔 채(맨 앞은 Claude 앱) 한 결과다. 모든 항목에서 front_changed false, cursor_moved false.

| 동작 | 방법 | 결과 |
|---|---|---|
| fcpxml 가져오기(보관함 새로 만들기 포함) | `open -g -b com.apple.FinalCut <fcpxml>` | 됨. 사이드바 선택과 열린 타임라인도 바뀌지 않음 |
| 보관함, 이벤트, 프로젝트 이름 읽기 | Apple Events(`get name of every library`) | 됨 |
| 창, 메뉴, 사이드바, 브라우저, 타임라인 클립, 재생 위치 읽기 | `windows`, `menu_list`, `tree`, `get` | 됨 |
| 사이드바에서 보관함·이벤트 고르기 | `row` do select | 됨. 1초쯤 뒤 파일 메뉴 이름이 따라 바뀜 |
| 브라우저에서 프로젝트 고르기 | `row` do select | 됨 |
| 프로젝트를 타임라인에 열기 | `row` do press | 됨. 「‘이름’ 닫기」 메뉴로 확인 |
| 메뉴 항목 누르기(하위 메뉴 포함) | `menu_press` | 됨. 활성 항목만 |
| 재생 위치를 처음·끝으로 | `menu_press` 표시 > 다음으로 이동 > 시작 지점, 끝. 또는 `key` home, end | 됨(타임라인에 초점이 있을 때) |
| 재생 위치를 한 프레임, 다음 편집 지점, 다음 마커로 | `menu_press` 표시 > 다음(이전) > 프레임, 편집, 마커 | 됨(타임라인에 초점이 있을 때) |
| 마커 추가 | `menu_press` 표시 > 마커 > 마커 추가 | 됨 |
| 보관함 닫기 | `row` select 뒤 `menu_press` `*보관함 닫기` + expect_title | 됨 |
| 경고 창, 권한 창의 단추 누르기 | `act` AXPress | 됨 |
| 공유 메뉴, Compressor로 보내기 | `menu_list` | 프로젝트를 연 뒤 활성으로 바뀜을 확인. 누르기는 하지 않음 |

앞에 있어야만 되는 동작(뒤에서는 안 됨)

| 동작 | 뒤에서 한 결과 | 대신 쓰는 방법 |
|---|---|---|
| 방향키(←, →, Shift+←, →) | 보내도 재생 위치가 안 움직임 | 메뉴 표시 > 다음(이전) > 프레임. 여러 프레임은 lease |
| 타임코드 직접 입력(Ctrl+P 뒤 숫자) | 안 먹음 | lease. 또는 fcpxml 에 마커를 넣고 다음 마커로 이동 |
| 작업 영역 초점 바꾸기(윈도우 > 이동 > 타임라인, 보관함) | 눌리지만 초점이 안 바뀜 | lease 로 한 번(0.8초). 그 뒤 home, end 와 메뉴 이동은 뒤에서 됨 |
| 프로젝트를 뒤에서 연 직후의 키 입력 | 타임라인에 초점이 없어 안 먹음 | lease 로 「윈도우 > 이동 > 타임라인」 한 번 |
| 타임라인 클립 고르기 | 접근성 속성으로는 못 고름(AXSelected 변경 불가) | 미해결. 편집은 fcpxml 로 |
| 초점에 따라 켜지는 메뉴(XML 내보내기 등) | 초점이 다른 곳이면 비활성 | lease 로 초점을 옮긴 뒤 누름. 한 번은 뒤에서 활성이었고 한 번은 앞에서도 비활성이어서 조건을 더 가려야 함 |
| 메뉴 막대만 눌러 펼치기 | 안 열림 | 항목을 바로 누른다 |
| 화면 캡처 | 화면 기록 권한이 꺼져 있음 | 렌더본에서 ffmpeg 로 프레임 추출 |

시험하지 않은 것  저장 창 채우기(XML 내보내기 저장), 공유 실행, Compressor 로 보내기, LUT 선택, 인스펙터 값 바꾸기, 끌기

## 쓰지 말 것

- `osascript` 의 `activate`, `keystroke`, `key code`, `click at`  사용자의 포커스와 키보드를 가져간다. 사용자가 치던 글자가 FCP 로 들어갈 수 있다
- `open -a`, `open -b` (g 없이)  앱을 앞으로 꺼낸다. `open -g` 를 쓴다
- Final Cut Pro Creator Studio(`com.apple.FinalCutApp`) 실행  FCP 가 떠 있으면 시작 경고 창에서 멈춘다. `tell application id "com.apple.FinalCutApp"` 는 macOS 제어 허용 창을 띄운다
- 여러 작업이 같은 FCP 를 쓸 때는 고르기와 누르기를 한 호출(배열)에 넣고 `expect_title` 로 이름을 확인한다. 선택은 다른 작업이 중간에 바꿀 수 있다
