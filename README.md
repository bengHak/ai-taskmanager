# AITM · AI Task Manager

Chrome 대화, 터미널 에이전트, 로컬 모델, 봇의 작업 상태를 한 창에 표시하는 데스크톱 작업관리자. 창을 닫아도 사용자 계정의 수집기가 관측을 계속한다. 세션을 선택하면 도구 실행·승인 대기·응답 완료의 근거와 시간을 확인할 수 있다.

![AITM 데스크톱에서 예시 세션 9개를 타임라인으로 표시한 화면](docs/screens/gpui/monitor.png)

모니터는 기본으로 상태별 세션 목록을 보여 준다. **설정 → 일반 → 타임라인 표시**를 켜면 모든 세션의 활동 막대를 같은 시간축에서 볼 수 있다. 모니터의 **표시 설정**에서도 목록과 타임라인을 바꿀 수 있으며 선택은 앱을 다시 열어도 적용된다. [세션 상세](docs/screens/gpui/inspector.png) · [실행 흐름](docs/screens/gpui/flow.png) · [성능](docs/screens/gpui/performance.png)

## 실행

Apple Silicon Mac에서는 `target/AITM-macos-arm64.zip`을 풀고 **AITM.app**을 연다. 앱이 사용자 수집기를 자동으로 시작한다. **AITM Demo.command**를 열면 9개 예시 세션으로 목록과 실행 흐름을 살펴볼 수 있다. 배포본의 일반 실행과 데모에는 Rust·Python 설치가 필요 없다. 이 macOS 빌드는 로컬 ad-hoc 서명을 사용하며 Apple 공증은 받지 않았다.

macOS에서 **설정 → 일반 → 화면 상단 작업 상태**를 켜면 노치 양옆이나 메뉴 막대에 작업 상태를 표시한다. 상태 카드를 선택해 세션을 좁혀 볼 수 있고, 모니터 창을 닫은 뒤에도 상태를 확인할 수 있다. 데모에서는 `자동`으로 시작한다. 데모를 끝낼 때는 메뉴 막대의 AITM 아이콘을 우클릭한 뒤 **AITM 종료**를 선택한다. [화면 상단 작업 상태 설계](docs/macos-top-bar.md)

macOS에서 **Control+Option+Command+A**를 누르면 **확인 필요** 목록의 `응답 필요`와 `미확인 결과`를 볼 수 있다. `↑`/`↓` 또는 `j`/`k`로 고르고 `Enter`로 원본 세션을 연다. `R`로 선택한 세션의 가장 최근 미확인 결과를 확인 처리하고, `Shift+Enter`로 상세에서 결과별로 확인하거나 되돌릴 수 있다. `Esc`는 목록을 닫는다. Chrome은 관측한 프로필의 탭 ID와 대화 주소가 일치하는 탭을 연다. 터미널은 실행 중인 프로세스로 확인한 Terminal.app 탭이나 그 안의 tmux pane을 연다. 첫 Terminal 이동은 macOS 자동화 권한이 필요할 수 있다. 복귀 실패 시 목록에 원인과 상세 열기가 표시된다. 단축키는 모니터 창을 닫은 상태에서도 동작하며 **설정 → 일반 → 확인 필요 전역 단축키**에서 끌 수 있다.

새 macOS 앱을 열면 같은 데이터 디렉터리의 이전 버전 수집기를 확인한 뒤 번들에 포함된 수집기로 교체한다. 기존 세션과 확인한 결과는 로컬 DB에 남는다. Chrome 확장을 이미 설치했다면 기존 확장 폴더의 파일을 새 버전으로 교체하고 `chrome://extensions`에서 확장을 새로고침한다.

새 GitHub 릴리즈가 있으면 모니터 상단의 한 줄 업데이트 배너와 **설정 → 일반 → 업데이트**에서 변경 사항을 확인하고 안전하게 업데이트할 수 있다. 터미널에서도 `aitm update --check`(또는 `--json`)로 최신 릴리즈를 확인하고, 설치된 배포본에서 `aitm update`로 SHA-256 검증 후 업데이트를 적용할 수 있다. 개발 빌드 경로(`target/`)나 읽기 전용 설치 경로에서는 작업공간을 수정하지 않고 검증된 릴리즈 주소를 안내한다.

소스에서 실행할 때는 저장소에 고정한 Rust 도구 체인(rustup)과 Python 3가 있는 macOS 또는 Windows에서 저장소 루트에서 실행한다.

```sh
python3 scripts/start.py --demo
```

임시 SQLite와 9개 예시 세션이 열린다. Codex 예시 두 행은 각각 별도의 출력 토큰 스트림을 받는다. ‘테스트 보강’ 행을 선택해 실행 흐름을 열거나 ‘성능’에서 소스를 펼쳐 볼 수 있다. 창을 닫으면 이 데모의 수집기와 임시 DB도 정리된다.

```sh
python3 scripts/start.py
```

평상시 실행은 사용자 앱 데이터 디렉터리에 저장한다. Windows에서는 위 명령의 `python3` 대신 `py`를 쓸 수 있다. 수집기와 데스크톱을 별도 터미널에서 실행하려면 각각 `cargo run --bin aitm-daemon`, `cargo run --bin aitm-desktop`을 사용한다. `AITM_HOME`을 지정하면 같은 경로를 사용하는 프로세스끼리 연결된다.

Windows 배포본은 ZIP 전체를 한 폴더에 풀고 `Start AITM.cmd`를 실행한다. 패키지에는 AITM, 로컬 관측 및 사용량 수집 도구, Chrome 확장, Hermes 플러그인, 연결 설정 도구가 들어 있다.

### 토큰 사용량

**사용량** 탭에서 전체 기간의 클라이언트별 입력·출력·캐시·추론 토큰과 추정 비용(USD)을 확인한다. 클라이언트를 선택하면 세션과 모델별 집계를 보고 검색할 수 있다. **새로 수집**을 누르면 로컬 기록을 다시 읽는다.

macOS와 Windows x64 배포본은 64개 클라이언트의 사용량을 각 앱의 로컬 로그와 기존 캐시에서 오프라인으로 읽는다. Cursor·Warp·Hindsight·Capy처럼 별도 계정 동기화가 필요한 소스는 동기화된 로컬 캐시가 있어야 표시된다. Warp는 집계된 요청 수를 표시하며, 비용은 사용량 보고서에 있는 경우 표시한다. 실시간 작업 상태와 노치 알림은 아래 표의 관측 연결을 사용한다.

소스 빌드에서는 `python3 scripts/install_tokscale.py target/debug`로 고정 버전 바이너리를 내려받을 수 있다. 이미 설치한 같은 버전을 사용하려면 수집기를 시작할 때 `AITM_TOKSCALE_BIN`에 실행 파일의 절대 경로를 지정한다. `AITM_TOKSCALE=0`으로 사용량 수집을 끌 수 있다.

## 이미 실행 중인 세션 보기

**AITM → 모니터**를 열면 수집기가 로컬 세션과 Orca에서 관측한 세션을 표시한다. 행을 선택하고 **로컬 세션 추적**에서 클라이언트가 제공한 프로젝트, 모델, 마지막 동작 또는 토큰을 확인한다. 프로젝트 이름·모델·Git 브랜치로 검색할 수 있다. `⌘K`로 검색한 뒤 `↓`를 누르면 첫 세션으로 이동한다. `Enter`는 상세, `Shift+Enter`는 실행 흐름을 연다.

Codex·OpenCode·Hermes의 로컬 메타데이터에 상위 세션 ID가 있는 세션은 모니터와 **확인 필요** 목록에 **상위 세션**을 표시한다. 상위 세션도 관측했다면 이름이 표시되며 상세에서 해당 세션을 열 수 있다. 아직 관측하지 않은 상위 세션은 ID로 표시한다.

- **Codex**는 열린 rollout과 스레드 ID를 대조해 컨텍스트 사용률, 입력·출력·캐시 토큰, 계정 한도와 초기화 시각을 표시한다.
- **Antigravity**는 열린 대화 DB의 응답별 사용량을 집계한다. 동일 응답의 중복 기록을 제외한다.
- **Hermes**는 현재 Gateway 연결에 등록된 세션을 표시한다. 활성 턴을 확인할 수 있으면 작업 중으로 표시한다. 그 외에는 마지막 활동 시각과 상태 확인 여부를 보여 준다.
- **Copilot CLI·Gemini CLI·Cursor IDE·Droid·Pi·Qwen CLI·Grok Build 등**은 해당 클라이언트 프로세스와 함께 확인된 세션 파일에서 감지한다. 파일이 잠깐만 열리는 클라이언트는 프로세스가 시작된 뒤 최근 2분 안에 갱신된 세션 파일을 확인한다. 파일로 세션만 확인되면 `관측됨`으로 표시한다.
- **Orca**가 클라이언트의 세션과 작업 상태를 제공하면 해당 클라이언트 이름으로 모니터에 표시한다. 실행과 대기를 구분하고, 이미 관측한 세션의 종료 신호도 반영한다.
- 프로세스 하나를 세션 하나에 귀속할 수 있으면 PID, 자식 프로세스와 수신 중인 TCP 포트를 확인할 수 있다. 공유 프로세스의 자원은 성능 화면에서 소스 단위로 본다.

수집기는 약 8초마다 다시 확인한다. 로컬 카운터 기반 tok/s는 두 관측 사이 실제 출력 증가량이다. 세밀한 도구·승인 이벤트가 필요하면 아래 hook 또는 스트림을 함께 사용한다. 데모는 별도 DB에서 예시 세션만 보여 준다.

### 외부 클라이언트의 세션 상태 연결

`aitm monitor-clients`에서 64개 클라이언트 ID와 모니터에 표시되는 이름을 확인할 수 있다. 자체 관측기나 로컬 hook이 있는 클라이언트는 [`aitm schema`](protocol/event-v1.schema.json)의 세션 이벤트를 `aitm replay --client CLIENT_ID < events.jsonl`로 전달한다. `--client`로 지정하면 `source_id`는 생략할 수 있다. 사용량 집계만 제공하는 소스는 모니터에 표시하려면 별도의 세션 이벤트가 필요하다.

## 실제 소스 연결

| 소스 | 연결 방법 | 관측 범위 |
| --- | --- | --- |
| ChatGPT | Chrome 확장과 native host | 일반 텍스트 대화의 생성·완료, 탭 연결과 관측 공백. 현재 ChatGPT 레이아웃과 이전 turn 레이아웃을 인식한다. |
| Gemini·Claude·Grok 웹 | 같은 확장의 사이트별 DOM 어댑터 | 실험 지원. 식별 가능한 응답 요소, 생성 중 신호와 해당 응답의 복사 UI를 사용한다. 서비스·모드에 따라 지원 범위가 달라진다. |
| Claude Code | 배포본의 세션 자동 감지 또는 Claude Code 설정에 AITM hook 추가 | 제출·도구·승인·응답·세션 종료. hook을 실행한 네이티브 Claude 프로세스의 PID·시작 시각과 단일 세션 귀속을 확인하면 해당 행에 CPU·RAM을 표시한다. 패널에서 기존 터미널용 세션 복귀 명령을 복사할 수 있다. |
| Codex CLI | macOS 자동 감지. 선택 사항으로 기존 `codex exec --json …` 출력 파이프에 `aitm codex` 연결 | 스레드·명령·턴 성공/실패, 완료 사용량, 수집 구간의 응답 평균. 실시간 수신 측정에는 실제 출력 토큰 이벤트가 필요하다. |
| Antigravity CLI | macOS에서 자동 감지 | 실행 중인 CLI의 대화 ID, 상태, 모델, 입력·출력·캐시 토큰과 전용 프로세스 정보. |
| Ollama | 기존 `/api/chat` 또는 `/api/generate` 응답의 JSONL을 `aitm ollama SESSION`으로 전달 | 스트리밍 텍스트의 cl100k_base 추정 수신 TPS, 마지막 청크의 엔진 TPS·요청 평균·토큰 사용량. 토크나이저는 어댑터 메모리에서 동작한다. |
| OpenClaw | 설정된 OpenClaw CLI가 있는 환경에서 `aitm openclaw` 실행 | 5초마다 읽기 전용 Gateway sessions.list RPC를 호출한다. 서비스 연결, 세션 목록, 공급자가 노출한 활성 실행 ID를 읽는다. |
| Hermes | Gateway는 자동 감지. 상세 이벤트는 배포본의 `adapters/hermes/aitm-observer`를 사용자 플러그인 폴더에 설치·활성화 | 현재 라우팅 세션, 모델·사용량, 활성 턴을 조회한다. 선택적 observer hook의 세션·턴·모델 호출·도구·사람 입력 상태를 수집한다. `AITM_BIN`에 aitm 실행 파일의 절대 경로를 지정한다. |
| Orca | `aitm orca`, 특정 작업공간만 보려면 `aitm orca --worktree "path:$PWD"` | 로컬 Orca CLI에서 세션과 작업·대기·종료 상태를 읽는다. |
| OpenCode | 배포본의 세션 자동 감지 | 실행 중인 프로세스에 연결된 세션의 상태·모델·사용량. |
| 로컬 프로세스 | 데몬의 OS 프로세스 샘플러 | 식별 가능한 실행 파일의 CPU·상주 메모리. |

위의 `aitm`은 빌드한 `target/debug/aitm` 또는 Windows의 `aitm.exe`다. 소스 연결과 시험 범위는 [검증 기록](docs/verification.md)에 있다.

### Chrome

AITM 앱에서는 **설정 → 연결 → Chrome 연결 방법**에서 확장 경로를 복사하고 native host를 등록할 수 있다. 등록 후 Chrome에서 기존 ChatGPT 대화를 열면 앱에 `ChatGPT 탭 감지됨`이 표시된다. **원본 탭 열기 테스트**를 눌러 해당 탭이 활성화되는지 확인한다.

1. `chrome://extensions`에서 개발자 모드를 켜고 ‘압축해제된 확장 프로그램을 로드’로 저장소의 `extension` 폴더를 선택한다. 실행용 JavaScript가 포함돼 있다.
2. 해당 확장 ID로 사용자 계정에 native host를 등록한다. 아래의 `EXTENSION_ID`를 실제 값으로 바꾸고 Windows 빌드에서는 바이너리 경로에 `.exe`를 붙인다.
3. 수집기를 시작하고 관측할 대화를 연다. 확장은 이미 열린 대화 탭에도 연결한다. 모니터에는 대화 제목을 표시하고, 처음 발견한 과거 응답은 확인된 결과로 기록한다. **크롬 탭으로 이동**은 관측한 프로필에서 해당 탭을 활성화한다. 탭을 찾지 못하면 기본 브라우저로 주소를 여는 선택지가 나타난다.

ChatGPT 세션 상세를 열면 선택한 대화 탭의 현재 또는 최근 프롬프트를 읽는다. 본문은 최대 512글자 묶음과 2KiB 범위에서 표시하며 AITM 이벤트 DB나 확장 저장소에는 저장하지 않는다.

```sh
python3 scripts/configure.py chrome --binary target/debug/aitm --extension-id EXTENSION_ID --register
```

등록 도구는 manifest 경로를 출력한다. macOS에서는 Chrome이 실행할 브리지를 사용자 Application Support 폴더에 설치한다. 제거할 때는 `python3 scripts/configure.py chrome --unregister`를 실행하고 Chrome에서 확장을 제거한다. Windows에서도 같은 명령이 사용자 레지스트리 등록을 정리한다. 어댑터 개발 시에는 `cd extension && npm ci && npm run build`로 스크립트를 다시 빌드한다.

### Claude Code

```sh
python3 scripts/configure.py claude --binary target/debug/aitm --output aitm-hooks.json
claude --settings ./aitm-hooks.json
```

설정 파일에 실행 파일의 절대 경로가 들어간다. 다른 디렉터리에서 Claude Code를 시작할 때는 설정 파일도 절대 경로로 지정한다. 기본 수집 필드는 상태·시간·식별자·수치다. hook이 전달한 프롬프트, 도구 인수, 응답 본문은 DB에 저장하지 않는다.

## 개발 및 검증

소스에서 macOS 또는 Windows 배포본을 만들 때는 검증 워크플로에 있는 릴리스 빌드, 보조 수집기 설치, 운영체제별 패키징 명령을 사용한다. [배포 빌드 절차](.github/workflows/verify.yml)

macOS 배포용 서명과 공증에는 Developer ID Application 인증서, `notarytool` 키체인 프로필, Python 3.11 이상이 필요하다. 릴리스 바이너리를 빌드한 Mac에서 다음 명령으로 서명과 공증 티켓이 포함된 ZIP을 만든다. 배포 스크립트는 앱 서명과 공증 티켓을 검사한다. [Apple 공증 문서](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

```sh
python3 scripts/package_macos.py --abtop target/helper/bin/abtop \
  --sign-identity 'Developer ID Application: …' --notary-profile AITM
```

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
python3 tests/integration.py
```

- [설계와 이벤트 계약](docs/design.md) · [Rust 타입에서 생성한 이벤트 JSON Schema](protocol/event-v1.schema.json) (`aitm schema`)
- [원본 화면 시안](docs/reference/monitor.jpg) · [실행 흐름](docs/reference/flow.jpg) · [관측 복구](docs/reference/recovery.jpg) · [성능](docs/reference/performance.jpg)
- [동작 검증 기록](docs/verification.md) · [재생할 수 있는 이벤트 예제](fixtures/session.jsonl)

프로젝트 코드의 라이선스는 MIT다. 배포 구성 요소의 라이선스는 배포본에 동봉한다. 사용자가 제공한 화면 시안은 설계 참조 자료다.
