# 구현 검증 기록

macOS arm64에서 Rust 네이티브 앱과 Chrome 확장을 실행해 확인했다. 화면 예시와 실서비스 연결 시험은 서로 다른 임시 데이터 디렉터리를 사용했다.

| 경로 | 확인한 동작 | 검증 범위 |
| --- | --- | --- |
| 데스크톱 | 검색 가능한 세션 행·공통 시간축·그룹 접기·과거 구간·확대/축소·‘지금’ 복귀·그래프 진입·기존 테스트 조회 노드의 분기 강조·결과 확인/되돌리기·성능 화면 | macOS 네이티브 창을 직접 조작하고 화면을 캡처했다. |
| macOS 배포본 | ZIP에서 추출한 AITM.app을 LaunchServices로 열고 네이티브 창과 수집기 자동 시작을 확인했다. 앱을 종료한 뒤에도 수집기가 세션 9개를 받았다. 별도 데모의 세션 9개와 종료 시 데이터 정리도 확인했다. | Apple Silicon, 로컬 ad-hoc 서명과 번들 무결성 검사. |
| ChatGPT 실페이지 | 사용자가 지정한 앱의 완료된 turn에서 요청·응답 ID를 확인하고 수집기에 완료 상태를 전달 | 사용자 대화는 읽기만 했다. 데이터 수집 시 프롬프트와 응답 본문을 제외했다. |
| Chrome 전체 전송 경로 | 네 사이트의 생성·완료, 첫 연결의 과거 결과, 원본 탭 활성화, 관측 재개 후 누락된 완료 복구, 확장 다시 로드 후 기존 탭 재연결, 데몬 중단 중 보류된 결과 재전송, 두 탭의 개별 종료 | Chrome for Testing에서 로컬로 제공한 DOM fixture를 사용했다. 실페이지 판독 시험과 독립적으로 반복할 수 있다. |
| Claude Code | 2.1.332 CLI의 초기화 전용 실행에서 실제 시작·종료 hook 수신 | 별도 구성 디렉터리에서 실행했다. 실제 Claude 조상 프로세스의 PID·시작 시각을 확인했고 지정된 ChatGPT 세션과 같은 네이티브 화면에서 두 소스를 확인했다. 승인 이벤트와 도구 실행 전이는 hook fixture로 추가 검증했다. |
| Codex·Ollama | 실패한 턴 상태, 출력 42토큰·생성 1초·총 2초에 대한 엔진 42 tok/s와 완료 평균 21 tok/s | 실제 수집 바이너리의 표준입력에 비식별 JSONL을 전달했다. |
| Hermes | 플러그인 등록과 turn·도구·사람 입력·결과·종료 콜백의 Rust 브리지 전달 | 비식별 hook 인자를 사용했다. |
| OpenClaw | 로컬 Gateway 2026.11.11에서 세션 0개 → 1개 → 연결 중단 → 재연결, 수집기 재시작 후 목록 복원 | 별도 인증과 데이터 디렉터리를 쓴 실제 Gateway. 모델 호출 없이 세션을 만들었다. |
| Orca | 현재 저장소의 실제 로컬 세션 조회 및 수집기 재시작 후 복원 | 읽기 전용 CLI. 대기 상태가 승인 요청이나 미확인 결과를 만들지 않는 동작은 Rust 테스트로 확인했다. |
| 저장소·복구 | 같은 이벤트의 재전송, ID 충돌, 이전 실행 세대, SQLite 쓰기 실패 후 롤백·재시도, 재시작 후 확인 상태와 관측 공백 보존 | Rust 회귀 테스트와 별도 프로세스 통합 시험. |
| 관측 문제 해소 | 원인별 복구(일시 정지 인라인 재개, 수집기 즉시 재시작·재동기화, 동일 SemVer 빌드 ID 기반 구 수집기 자동 교체, Chrome 브리지 재등록·원격 스냅샷 재요청·검증된 대화 다시 열기, `rescan` 및 주기 복구를 통한 Codex 롤아웃·Antigravity `conversation_summaries.db`·Orca `done` 목록·방어적 `agent-session-domain.db` 별칭/`lastTurn` 정산, Claude Code `Stop`의 `Tool` 단계 종료 정산), 관측 문제 개별·일괄(`모두 확인함`/`ack-all-issues`) 확인/되돌리기의 SQLite 영속화·레거시 마이그레이션·새 끊김/실패 재노출, 모니터·탐색기·확인 목록·상단 바 분류 반영 | Rust 단위·수명주기 테스트, `tests/integration.py`, `tests/desktop_e2e.py --local-only`, Chrome `extension/test/native.cjs`. |
| 자동 업데이트 | 공유 엔진(`crates/aitm/src/update.rs`)의 SemVer·프리릴리즈 비교, 플랫폼 자산 선택(`AITM-macos-arm64.zip`, `AITM-macos-x64.zip`, `AITM-windows-x64.zip`), 신뢰된 GitHub HTTPS 호스트 및 리다이렉트 검증, SHA-256 무결성 검증, ZIP 경로 탐색·심볼릭 링크 차단 및 번들 구조 검사, 개발 경로·격리·읽기 전용 가드, macOS/Windows 교체 도우미 스크립트, `aitm update [--check] [--json] [--yes]` CLI, 모니터 홈 업데이트 배너(1440×900/820×540 렌더링·자세히 이동·버전별 닫기 영속화·새 버전 재표시) 및 `AITM_HOME` 시작 자동 확인 차단 | 오프라인 로컬 HTTP 목 서버 단위·CLI 통합 테스트(`crates/aitm/tests/update_cli.rs`, `tests/integration.py`) 및 네이티브 데스크톱 UI E2E. |
| Windows | x64 PE 실행 파일 세 개의 릴리스 교차 빌드와 native host·확장 포함 ZIP 생성 | Windows 11 실기기에서의 named pipe, HKCU 등록·제거, 첫 Chrome 연결, 실제 절전·복귀는 추가 검증 대상이다. |

## GPUI 전환

현재 GPUI 화면은 격리된 데모 DB를 실제 수집기에 연결해 캡처했다. macOS에서 다른 창에 가려진 경우에도 실제 GPUI 장면을 Metal 텍스처로 렌더해 검수할 수 있다. 화면 캡처 기능은 `visual-tests`를 켠 테스트 빌드에서만 사용한다.

[모니터](screens/gpui/monitor.png) · [상세](screens/gpui/inspector.png) · [실행 흐름](screens/gpui/flow.png) · [성능](screens/gpui/performance.png) · [기록](screens/gpui/history.png) · [연결](screens/gpui/connections.png) · [820px 모니터](screens/gpui/compact-monitor.png) · [820px 실행 흐름](screens/gpui/compact-flow.png)

2026년 11월 28일 macOS 배포 ZIP에서 추출한 실행 파일로 검색·키보드 이동·이름 편집·결과 확인과 되돌리기·흐름 복귀·소스 일시 정지와 재시작을 시험했다. 같은 빌드를 기본 DB에 연결하자 모니터에 Codex 6개, Antigravity 4개, Hermes 1개가 표시됐다. 임시 DB에서 처음 시작할 때 0.64초, 수집기를 재시작한 뒤 0.65초에 같은 세 소스를 확인했다.

820px 창에서 세션 상세를 아래로 스크롤해 차트 뒤의 이벤트를 확인했다. 같은 폭의 목록에서 승인 대기 웹 세션의 원본 열기 버튼도 한 줄로 표시됐다. [상세 상단](screens/gpui/compact-inspector.png) · [스크롤 후 이벤트](screens/gpui/compact-inspector-events.png) · [웹 세션 동작](screens/gpui/compact-browser-action.png)

```sh
cargo build --workspace --locked
cargo build -p aitm-desktop --features visual-tests --locked
AITM_QA_CAPTURE=1 python3 tests/desktop_e2e.py --local-only --captures /tmp/aitm-local-screens
python3 tests/desktop_e2e.py
```

Windows 네이티브 릴리스 빌드는 SDK의 `fxc.exe`로 셰이더를 컴파일한다. macOS에서 LLVM-MinGW로 교차 빌드할 때는 Cargo에 `--config 'profile.release.package.gpui-pre-windows.debug-assertions=true'`를 전달해 GPUI의 Direct3D 런타임 셰이더 컴파일 경로를 사용했다. x64 실행 파일과 ZIP을 검사했으며 Windows 11과 VoiceOver 실기기 검증은 별도다.

## 기존 로컬 세션 자동 감지

Apple Silicon Mac에서 에이전트를 실행해 둔 상태로 빈 전용 AITM DB에서 수집기를 시작했다. Finder와 같은 기본 PATH에서 Codex 2개, Antigravity CLI 2개, Hermes Gateway 라우팅 세션 1개를 1.42초에 발견했다. 같은 DB에서 수집기를 재시작한 뒤 0.80초에 다시 연결했다. 각 소스의 실제 입력·출력 수치, Codex 컨텍스트·계정 한도, Antigravity 자식 프로세스와 수신 포트를 확인했다. Hermes의 활성 턴을 입증할 수 없는 시점에는 상태 미확인으로 표시했다. 발견만으로 생성된 실행이나 미확인 결과는 0건이었다. 시간과 개수는 이 맥에서 그 시점에 관측한 값이다.

배포본을 기존 AITM 창과 기본 사용자 DB에 적용한 뒤 모니터에서 Codex 6개·Antigravity 4개·Hermes 1개를 확인했다. Codex 상세를 열어 토큰, 컨텍스트, 계정 한도, 자식 프로세스, 프로젝트 폴더 열기를 확인했다. Orca가 관리하는 세션과 Hermes Gateway가 실행 중이던 시점의 관측이다.

비식별 로컬 메타데이터를 실제 데몬으로 전달한 배포용 GUI 시험에서는 대기·유휴 필터, 프로젝트별 상세, 출력 증가율 및 누적 토큰, Hermes 상태 미확인, 연결 끊김에서 소스별 일시 정지까지 확인했다. [추적 상세](screens/review/local-inspector.png) · [일시 정지 진단](screens/review/local-paused.png) · [820px 추적 상세](screens/review/compact-local-inspector.png) · [820px 일시 정지 진단](screens/review/compact-local-paused.png)

같은 환경에서 다시 시험하려면 에이전트를 실행해 둔 채 아래 명령을 사용한다. 시험은 임시 DB를 만들고 종료할 때 수집기를 정리한다. 실행 중인 소스만 인자로 적는다.

```sh
python3 tests/live_discovery.py Codex Antigravity Hermes
python3 tests/desktop_e2e.py --local-only --bin-dir target/AITM.app/Contents/MacOS
```

AITM은 보조 수집기의 스냅숏에서 PID와 에이전트 종류를 검증한 뒤 세션 메타데이터를 병합한다. Git·턴·도구 이름·자식 포트를 읽으며, 채팅 본문·요약·도구 인수는 저장 대상에서 제외한다. Antigravity의 로컬 사용량 인식과 응답 ID 중복 제거를 확인했다.

## 이전 egui 버전의 동작 기록

- [모니터](screens/monitor.jpg) · [실행 경로 강조](screens/flow.jpg) · [관측 끊김](screens/recovery.jpg) · [성능](screens/performance.jpg)
- [네이티브 창의 실제 동작 녹화](screens/motion.mp4). 데모 세션에서 시간축 확대·이동·복귀, 그룹 접기와 펼치기, 실행 그래프 분기 선택을 조작한 12초 영상이다.

```sh
cargo test --workspace
cargo build --workspace
python3 tests/integration.py
cd extension
npm ci
npm run build
CHROME_BIN="/path/to/Chrome for Testing" node test/native.cjs
```

Chrome 검사는 macOS에서 실행했다. 임시 프로필과 native host 등록을 사용하고 종료할 때 정리한다. Windows·macOS에서 빌드, 프로세스 통합 검사, Chrome 전송 시험, 패키징을 실행하는 CI 구성을 포함했다. 이 저장소에는 연결된 원격 CI 실행 결과가 없다.

## 이전 버전의 데스크톱 사용성 E2E와 스크린샷

macOS의 실제 앱 창을 별도 데이터 디렉터리에서 열었다. 기본 크기에서 다음 경로를 조작하고, 820px 폭에서 상세·실행 흐름·검색 복귀를 추가 확인했다. 캡처는 예시 세션과 테스트용 확장 ID를 사용한다.

| 순서 | 사용자가 한 일 | 확인한 결과 |
| --- | --- | --- |
| 1 | 빈 모니터에서 연결 설정 열기 | 설치할 폴더와 등록 순서가 보인다. 잘못된 ID에는 이유를 표시하고, 유효한 32자를 입력하면 명령 복사가 가능하다. [수정 전](screens/e2e/before-connections.png) · [수정 후](screens/e2e/01-connect.png) |
| 2 | 기록이 없는 상태에서 기록 열기 | 빈 이유와 연결 설정으로 이동하는 버튼이 보인다. 세션이 생긴 후에는 검색 결과 없음과 빈 기록을 구분한다. [빈 기록](screens/e2e/02-empty-history.png) |
| 3 | 목록·시간축 전환, 과거 탐색, 확대, 검색 | 목록에서는 시간 조작을 숨긴다. 다음 구간이 현재에 닿으면 실시간 추적이 재개된다. 15분에서 한 단계 확대하면 ‘7분 30초’가 표시된다. 성능에서 ⌘K로 검색해 모니터로 이동할 수 있다. [모니터](screens/e2e/03-monitor.png) |
| 4 | 상세에서 이름을 편집하고 결과 확인·되돌리기 | Enter로 저장한 이름이 검색에 반영된다. 결과 상태는 두 방향으로 바뀌며 상세를 연 채로도 다시 검색할 수 있다. [세션 상세](screens/e2e/04-result.png) |
| 5 | 성능과 기록에서 세션 선택 → 실행 흐름 → 뒤로 | 선택한 세션과 출발 화면이 복원된다. 단계 고정과 Esc 해제를 확인했다. [실행 흐름](screens/e2e/05-flow.png) · [성능으로 복귀](screens/e2e/06-performance.png) |
| 6 | 끊긴 세션에서 연결 확인 → 일시 정지·재개 → 앱 재시작 | 해당 소스만 표시되며 동작 결과를 바로 확인할 수 있다. 재시작 뒤에도 표시 이름과 ‘움직임 줄이기’ 설정이 유지된다. [연결 복구](screens/e2e/07-recovery.png) |
| 7 | 작은 창에서 상세·그래프 열기 → 검색 | 상세가 창 너비를 사용하고 스크롤된다. 긴 그래프에는 좌우 탐색 안내가 나온다. 상세에서 ⌘K를 누르면 검색 결과가 보인다. [820px 창](screens/e2e/08-compact-flow.png) |

재현하려면 Orca Computer Use가 로컬 앱 창을 조작할 수 있는 macOS에서 다음 명령을 실행한다.

```sh
cargo build --locked --workspace
python3 tests/desktop_e2e.py
```

`--captures DIR`을 지정하면 단계별 스크린샷을 저장한다. Chrome for Testing과 확장 의존성이 준비된 환경에서 `AITM_DESKTOP_E2E=1 node extension/test/native.cjs`를 실행하면 원본 탭 이동과 결과 확인을 **패널 버튼**으로 수행한다. 실제 Chrome과 SQLite 사이의 경로를 사용하며 웹 대화 화면은 로컬 fixture다. macOS 접근성 트리의 입력 필드 값 설정과 버튼 조작을 확인했다. VoiceOver 음성 낭독 순서와 Windows 실기기 조작은 검증 범위 밖이다.

## 호환성 범위

Gemini·Claude·Grok 웹 어댑터는 제한된 DOM 신호를 사용하는 실험 구현이다. 각 서비스의 로그인된 실페이지에서 생성·완료·재연결까지 확인해야 호환 버전을 확정할 수 있다. 탭의 freeze·resume 이벤트와 5분간 신호가 없는 상태는 각각 브라우저 이벤트 주입과 가상 시각으로 시험했다. 실제 PC 절전·복귀는 미검증이다. 세션별 전용 PID 귀속을 입증할 수 없는 자원은 소스 화면에서 확인한다.
