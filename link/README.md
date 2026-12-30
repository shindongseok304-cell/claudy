# claudy-link

같은 구글(또는 네이버) 계정으로 로그인한 PC 끼리, 상대 주소를 몰라도 양방향으로 통신하게 해 주는 Claudy 구성요소.
로그인하지 않으면 아무 일도 하지 않으며 Claudy 의 기존 SSH 기능은 그대로 동작한다.

## 구조

- `claudy-link agent` 각 PC 에서 도는 실행기. 설정 앱(ClaudyManager)이 켜고 끈다.
- `claudy-link relay` 중개 서버. 구글 ID 토큰의 서명·발급 대상·만료를 확인하고, 같은 계정 기기끼리만 짝지어 암호문을 전달한다.
- `claudy-link mock-idp` 로컬 시험용 모의 로그인 서버. 127.0.0.1 에서만 돈다.

두 PC 는 모두 중개 서버로 나가는 연결(WebSocket)만 맺는다. 그 위에 Noise XX(X25519, ChaCha20-Poly1305, BLAKE2s) 로
종단간 암호화 통로를 만들고 TCP 를 실어 나른다. 중개 서버는 내용을 읽지 못한다.

접속하는 쪽은 `127.0.0.1:<포트>`(47100 부터, 기기와 서비스마다 고정)에 접속하면 상대 PC 의 서비스로 이어진다.
전달 가능한 서비스는 `ssh`, `rdp`, `desk`, `phone` 으로 고정이며 받는 쪽이 켠 것만 열린다. 앞의 셋은 받는 쪽 대상이 항상 127.0.0.1 이다.

`phone` 은 휴대폰만 내준다. 휴대폰 Claudy 의 「PC 에서 이 휴대폰 조작」 스위치와 접근성 권한이 켜져 있고 휴대폰에서 그 PC 를 막지 않았을 때만 받는다.
이 포트에 붙는 프로그램은 첫 줄에 `phone.key`(권한 600, 실행기를 켤 때마다 새로 만듦)의 값을 보내야 한다. 그 뒤의 규격은 `src/phone.rs` 에 있다.

## 접속이 성립하는 조건

1. 두 PC 가 같은 구글 계정으로 로그인함
2. 어느 쪽도 상대를 끊지 않음(같은 계정의 기기는 저절로 이어지고, 새 기기가 들어오면 화면에 알린다)
3. 받는 PC 가 「받기 허용」을 켬(로그인하면 켜지고, 직접 끌 수 있다)
4. 받는 PC 가 그 서비스를 켬(기본은 ssh 만, rdp 와 desk 는 꺼짐)
5. 연결 시 상대가 중개 서버가 알려 준 기기 키를 가졌음을 Noise 핸드셰이크로 증명함

## 비밀값

- 갱신 토큰, 기기 개인키, OAuth 클라이언트 비밀값은 Windows 자격 증명 관리자에만 둔다(`Claudy/link/...`).
  다른 운영체제와 시험에서는 권한 600 파일을 쓴다(`--file-secrets`).
- ID 토큰은 메모리에만 둔다.
- 휴대폰은 화면이 꺼져 있으면 ID 토큰을 새로 받지 못한다. 그래서 로그인을 확인한 뒤 중개 서버가 「이어 붙기 표」를 준다.
  표는 그 기기의 열쇠와 함께일 때만 통하고 90일 뒤에는 다시 로그인해야 한다. 서버는 표의 해시만 둔다. 등록 해제하면 함께 없어진다.
- 소스, 설정 파일(`~/.claudy/link/settings.json`), 기록, 화면에 비밀값을 남기지 않는다.
- 클라이언트 ID 와 중개 서버 주소는 `set` 명령이나 빌드 환경 변수(`CLAUDY_GOOGLE_CLIENT_ID`, `CLAUDY_RELAY_URL`)로 넣는다.

## 명령

```
claudy-link login | logout | status [--json]
claudy-link approve <확인번호|지문>      끊은 기기를 다시 연결
claudy-link remove  <확인번호|지문>      기기를 끊음
claudy-link forget  <확인번호|지문|me>   기기 등록 해제(중개 서버가 그 키를 거부)
claudy-link accept on|off                받기 허용
claudy-link service <ssh|rdp|desk> <포트|off>
claudy-link set relay|client-id|name|login-hint|auth-url|token-url <값>
claudy-link set-client-secret            표준 입력으로 받음
claudy-link reset-device                 새 기기 키 생성(등록 해제된 뒤)
claudy-link relay --listen <주소:포트> [--client-id <구글 ID>] [--naver-client-id <네이버 ID>] [--state <파일>] [--max-conns <수>]
claudy-link mock-idp --listen 127.0.0.1:<포트>
```

공통 옵션은 `--dir <폴더>`(기본 `~/.claudy/link`)와 `--file-secrets`.

## 구글 OAuth 클라이언트

- 유형은 「데스크톱 앱」, 범위는 `openid email profile`.
- 게시 상태가 「테스트」이면 갱신 토큰이 7일 뒤 만료되어 다시 로그인해야 한다. 「프로덕션」으로 게시하면 제한이 없다.

## 로그인 앱 등록과 켜기

등록은 앱 소유자가 한다. 끝나면 아래 두 곳에 클라이언트 ID 를 적는 것으로 모든 PC 의 로그인이 켜진다.

| | 구글 | 네이버 |
|---|---|---|
| 곳 | console.cloud.google.com 의 Google Auth Platform | developers.naver.com 의 애플리케이션 등록 |
| 유형 | 클라이언트 만들기, 「데스크톱 앱」 | 네이버 로그인, 「PC 웹」 |
| 주소 | 없음 | 서비스 URL https://genealogypost.com , Callback URL http://127.0.0.1:47099/callback |
| 받는 값 | 클라이언트 ID 와 보안 비밀번호 | Client ID (Client Secret 은 쓰지 않아도 된다) |
| 다른 사람도 쓰게 하려면 | 대상(Audience)에서 「앱 게시」 | 검수 요청. 그 전에는 멤버관리에 올린 계정만 된다 |

1. 홈페이지의 `wp-content/uploads/claudy/login.json` 에 `{"google": "…", "naver": "…"}` 로 적는다. 설정 앱의 「계정·기기」 화면이 열릴 때마다 읽는다. 휴대기기판은 `google_ios`, `google_web`(Android 가 쓰는 「웹」 유형), `naver` 를 읽는다.
2. 중개 서버의 `/etc/claudy-relay.env` 에 같은 ID 를 적고 `systemctl start claudy-relay`. 구글은 PC, `google_ios`, `google_web` 의 ID 를 쉼표로 이어 적는다.
3. 구글의 보안 비밀번호는 비공개 저장소의 비밀 값 `CLAUDY_GOOGLE_CLIENT_SECRET` 로 넣고 새 판을 만든다. login.json 과 중개 서버에는 적지 않는다.

## 중개 서버 운영

- TLS 는 앞단 프록시(nginx, caddy 등)에 맡기고 `relay` 는 127.0.0.1 에서 듣게 한다. 클라이언트는 `wss://` 만 받는다(`ws://` 는 127.0.0.1 시험용).
- 동시에 받는 연결은 40개까지다(`--max-conns`). apache prefork 처럼 연결마다 프로세스를 쓰는 웹 서버에서 홈페이지 몫을 남기려는 값이다.
- 저장하는 것은 계정 식별자의 해시, 기기 공개키, 기기 이름, 해제된 키 목록뿐이다.

## 시험

```
cargo test -j 4
```

`tests/e2e.rs` 가 모의 로그인 서버, 중개 서버, 실행기 여러 개를 한 프로세스에서 띄워 양방향 전달, 끊은 기기와 다른 계정의 접속 거부,
다른 계정 차단, 등록 해제, 갱신 토큰 만료, ID 토큰 갱신을 확인한다.
