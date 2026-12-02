# 디자인 검증

## 세션 탐색기 개편 · 2026-12-03

시각 기준은 [선택한 3번 시안](target/aitm-pinterest-2026-12-03/concepts/03-session-explorer.png)이다. [전체 비교](target/aitm-explorer-redesign/reference-comparison.png)에서는 시안을 왼쪽, GPUI 실화면을 오른쪽에 배치했다. [표 비교](target/aitm-explorer-redesign/row-comparison.png)에서는 시안을 위, GPUI 실화면을 아래에 배치했다.

시안은 1487×1058px이다. macOS 앱은 1440×900pt와 820×540pt 창에서 캡처했다. Retina 캡처는 각각 2880×1800px와 1640×1080px이며 창 장식을 제외한 앱 내용이다. 전체 비교는 각각 너비 840px, 표 비교는 990px로 같은 가로 배율에 맞췄다. 세션 트리를 펼치고 승인 대기 하위 세션을 선택한 상태에서 비교했다. 실제 관측을 재현한 예시에는 시안보다 많은 독립 세션이 들어 있다.

| 검토 항목 | 확인한 결과 |
| --- | --- |
| 글꼴과 가독성 | 시스템 글꼴, 세션명 강조, 브랜치의 고정폭 글꼴을 적용했다. 820pt에서 긴 부모 제목과 접힌 하위 작업 수가 함께 보인다. |
| 배치와 간격 | 4열 표와 하단 동작을 맞췄다. 좁은 창은 모니터와 상세를 전환하며 넓은 창은 상세를 우측에 연다. 앱 탐색 탭과 타임라인 전환은 계속 접근할 수 있다. |
| 색상과 상태 | 슬레이트 바탕과 청록 선택을 적용했다. 응답 대기, 결과, 실행, 관측 문제에는 색과 텍스트를 함께 쓴다. 필터 맥락용 상위 행은 상태 색을 낮춘다. |
| 에셋 | 운영체제 창 장식과 기존 GPUI 아이콘을 사용했다. 실화면에서 아이콘 정렬과 선 굵기를 확인했다. |
| 내용과 동작 | 부모 상태는 별도 표시한다. 브랜치가 관측된 행에만 브랜치가 표시된다. 접기와 펼치기, 필터 맥락, 원본 미확인 행에서 Enter로 상세 열기, 결과 확인 후 남은 건수를 검증했다. |

### 시안 대조 후 수정

- 처음에는 820pt에서 접힌 부모의 건수 배지가 제목을 잘랐다. 건수를 제목 아래로 이동했다. [접힘 화면](target/aitm-explorer-redesign/review-compact/16-collapsed.png)
- 필터에 직접 일치하지 않는 부모가 실행 중 색을 유지했다. 상태를 중립색으로 표시하고 상위 맥락과 표시된 하위 수를 명시했다. [필터 화면](target/aitm-explorer-redesign/review-compact/17-filtered.png)
- 온보딩 마무리에서 전역 목록 진입점이 스크롤 아래에 있었고 좁은 창에서 카드 설명이 걸렸다. 진입점을 위로 옮겨 단축키를 함께 표시하고 카드 높이를 줄였다. [온보딩 마무리](target/aitm-explorer-redesign/review-compact/04-finish.png)
- 팝업에서 하위 세션 사유와 상위명이 한 줄에 겹치던 문제를 수정했다. 관측 문제와 결과 그룹이 이어질 때 스크롤바를 표시하며 결과 확인 후 남은 건수를 표시한다. [확인 목록](target/aitm-explorer-redesign/review-compact/14-attention-panel.png)
- Chrome 세션의 원본 이동을 좁은 상세 상단 고정 영역에 배치했다. [결과 상세](target/aitm-explorer-redesign/review-compact/07-result-detail.png)
- 첫 연결 전 빈 화면에서 안내와 연결 동작이 겹치던 배치를 정리했다. 팝업에서 결과를 확인한 뒤에도 선택이 보이고 미확인 2건이 1건으로 바뀌는 것을 확인했다. [빈 탐색기](target/aitm-explorer-redesign/last-check/05-monitor-empty.png), [결과 확인](target/aitm-explorer-redesign/last-check/19-result-feedback.png)

### macOS 원본 복귀와 전역 단축키

- 설치된 Google Chrome을 별도 프로필로 실행했다. 실제 확장과 네이티브 브리지를 연결한 뒤, 탐색기와 상세 화면에서 원본 복귀를 눌렀을 때 관측된 탭 ID가 활성 탭과 일치하고 창이 포커스를 얻는 것을 확인했다. 같은 대화를 연 탭이 두 개일 때에도 관측 대상이 맞는지 검증했다.
- Terminal.app에 원본과 다른 테스트 창을 열어 복귀 전후 선택된 TTY를 확인했다. 탐색기 동작과 확인 목록의 `Enter`가 원본 TTY로 돌아갔다. Terminal.app에 연결된 별도 tmux 서버에서도 다른 pane을 활성화한 후 원래 pane으로 복귀했다. 권한 있는 `/usr/bin/login`에서 부모 PID 조회가 끊기는 문제와 창 순서 변경 뒤 잘못된 창을 검증하는 문제를 수정했다.
- AITM 메인 창을 닫고 Terminal.app이 전면에 있음을 확인한 뒤 `⌃⌥⌘A`를 macOS 입력 큐에 전달했다. AITM의 확인 목록이 열리고 전면 포커스를 얻었다. `Enter`로 원본 터미널 탭에 돌아갈 때 확인 목록이 닫혔다.

격리된 데이터로 검증했으며, Chrome 프로필과 Terminal 테스트 창은 실행 후 정리했다. Rust 테스트 48개와 macOS 온보딩·로컬 세션 탐색 E2E가 통과했다. Windows GUI와 VoiceOver는 실행하지 않았다. Windows 교차 빌드 검사는 리소스 컴파일러 `x86_64-w64-mingw32-windres` 누락으로 중단됐다.

final result: passed

---

[채팅의 원본 시안](docs/reference/monitor.jpg)과 [macOS 실제 창](docs/screens/monitor.jpg)을 같은 모니터 상태에서 비교했다. 원본의 상태별 세션 목록, 고정 열, 오른쪽 시간축, 어두운 배경과 상태 색상, 하단 범례를 반영했다. 최초 렌더에서 macOS 시스템의 밝은 테마가 적용되는 문제를 수정하고 재촬영했다. 운영체제 창 장식은 플랫폼 기본 형태를 따른다.

사용자가 제공한 55.808초, 3024×1964, 60fps 영상을 2초 간격으로 검토하고, 시간축 이동·그룹 접기·경로 선택 구간을 초당 6~8장으로 다시 확인했다.

| 참조 구간 | 구현 동작 | 확인 방법 |
| --- | --- | --- |
| 약 2.5–5초 | 세션명과 수치 열은 고정한다. 시간 눈금·모든 세션 막대·현재 시각 표시가 하나의 카메라 좌표로 함께 이동한다. | 확대, 이전 구간, ‘지금’ 클릭. 이동 목표를 변경했을 때 경계를 지나치지 않는 Rust 테스트. |
| 약 9–13초 | 막대에 포인터를 올리면 상태·시작 시각·관측 근거를 표시한다. 구간을 누르면 해당 세션의 실행 흐름을 연다. | 세션 행과 상세 화면 이동, 근거 표시. |
| 약 20–24초 | 그룹 내용이 잘리며 접히고 아래 그룹이 빈 공간을 메운다. 반대 방향으로 펼친다. | 두 그룹을 차례로 접고 펼친 실제 창 녹화. |
| 약 33.5–36초 | 노드에 포인터를 올리면 조상과 자손 경로가 밝게 남고 다른 가지가 흐려진다. 시간 정보가 펼쳐지면 같은 열의 아래 노드와 곡선이 따라 움직인다. 클릭으로 고정하고 Esc로 해제한다. | 데모의 병렬 문서·테스트 조회 분기에서 테스트 쪽을 선택해 형제 경로의 감쇠를 확인했다. |

시간축 이동의 감쇠 시간 상수는 60ms, 그래프 강조는 140ms, 노드 정보 펼침은 160ms, 그룹 접기는 180ms로 설정했다. 원본 프레임에서 보이는 반응에 맞춰 조정한 구현값이다. 연결 화면의 ‘움직임 줄이기’와 시작 시 환경 변수 AITM_REDUCED_MOTION을 지원한다. 공급자가 의존성을 제공하지 않은 실행은 관측 순서로 표시한다.

네이티브 데모 데이터로 원본 네 화면의 핵심 전환을 확인했다. [검증 캡처와 동작 영상](docs/verification.md)

## 디자인리뷰봇 교정과 검증

1차 리뷰의 15개 항목에 맞춰 관제, 세션 상세, 실행 흐름, 성능, 기록과 연결 안내를 수정했다. 원본 시안과 비교할 수 있는 실제 앱 캡처와 검증 경로는 다음과 같다.

| 경로 | 확인한 동작 | 네이티브 캡처 |
| --- | --- | --- |
| 첫 연결 | Chrome 확장 ID 검증, Claude Code·CLI 연결 안내와 표시 설정 분리 | [연결](docs/screens/e2e/01-connect.png) |
| 관제 | 데모 9개가 확인 필요 2개·실행 중 4개·새 결과 2개·관측 문제 1개로 표시된다. 상태 필터 두 개를 함께 켜면 합집합을 보여준다. 시간 막대는 호버 시 구간과 소요 시간을 표시한다. | [전체](docs/screens/e2e/03-monitor.png) · [820px 목록](docs/screens/review/compact-list.png) · [호버](docs/screens/review/timeline-hover.png) |
| 키보드 | Tab으로 세션 행에 진입하고 ↓로 다음 행, Shift+Enter로 실행 흐름을 연다. 넓은 창에서 ⌘K → Esc는 상세를 보존한다. | [포커스 링](docs/screens/review/keyboard-focus.png) |
| 실행 흐름 | 분기 선택, 완료 단계 소요 시간, 고정된 상세 카드, Esc 해제와 출발 화면 복귀를 검증했다. | [고정된 분기](docs/screens/review/wide-pinned.png) · [820px](docs/screens/e2e/08-compact-flow.png) · [동작 영상](docs/screens/motion.mp4) |
| 성능 | 계층 펼치기와 자원 선택이 독립적이다. 작은 창에서는 자원 상세를 전체 너비로 열고 닫는다. | [전체](docs/screens/e2e/06-performance.png) · [820px 표](docs/screens/review/compact-performance.png) · [820px 자원 차트](docs/screens/review/compact-resource.png) |
| 기록·결과 | 날짜별 기록에서 세션을 선택하고, 결과 확인과 되돌리기를 검증했다. | [기록](docs/screens/e2e/09-history.png) · [검색 결과 없음](docs/screens/e2e/10-no-results.png) |
| 끊김·복구 | 마지막 관측, 경로, 공백의 사유를 표시한다. 소스만 선택해 일시 정지·재개하고 기존 세션으로 돌아올 수 있다. | [상세](docs/screens/e2e/11-loss-inspector.png) · [일시 정지](docs/screens/e2e/12-paused.png) |

기본 모션, macOS 접근성 트리와 키보드 조작을 검증했다. Windows 11 실기기와 VoiceOver 실제 낭독은 미검증이다.

디자인리뷰봇은 2차 검수 뒤 실제 호버·키보드 증거와 후속 교정 4건을 다시 확인했다. 최종 판정은 **15개 항목 전부 통과, macOS 내부·알파 배포 승인**이다. [시간축 호버](docs/screens/review/timeline-hover.png) · [키보드 포커스](docs/screens/e2e/13-keyboard.png) · [움직임 줄이기 녹화](docs/screens/review/reduced-motion.mp4)
