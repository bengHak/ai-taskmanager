# macOS Dynamic Island와 노치 패널

AITM의 화면 상단 작업 상태는 확인할 세션과 새 결과를 표시한다. 접힌 패널은 최우선 상태의 아이콘과 건수를 보여주고, 펼친 패널은 네 상태의 건수와 최대 네 개의 세션을 보여준다. 상태 필터를 선택하면 해당 그룹을 표시한다. 세션을 선택하면 모니터에서 바로 열린다.

## 현재 표시 방식

| 설정 | 배치와 동작 |
| --- | --- |
| **자동** | 내장 화면의 물리 노치와 같은 높이에서 왼쪽에는 상태, 오른쪽에는 건수와 펼침 표시를 배치한다. 어느 쪽을 눌러도 화면 윗변에서 상세가 열린다. 배치를 확인할 수 없으면 메뉴 막대를 사용한다. 관측 중인 작업이 없을 때는 메뉴 아이콘을 유지한다. |
| **플로팅 캡슐** | 주 화면의 안전 영역 아래에 독립된 타원형 캡슐을 표시한다. 외장 화면이나 시스템 Dynamic Island가 있는 모델에서도 선택할 수 있다. |
| **메뉴 막대** | AITM 아이콘을 눌러 같은 작업 패널을 연다. 아이콘에 최우선 상태의 건수를 표시한다. |
| **끔** | 기본값이다. 상단 작업 상태를 닫는다. |

**설정 → 일반 → 화면 상단 작업 상태**에서 모드를 바꾼다. 클릭으로 펼치며 클릭 밖이나 `Esc`로 닫을 수 있다. `자동`에서는 240ms 호버로 펼치기를 선택할 수 있다. 시스템이나 AITM에서 움직임 줄이기를 켜면 창 크기를 즉시 전환한다. 메인 창을 닫아도 패널은 갱신된다. 메뉴 막대 아이콘을 우클릭하면 모니터, 설정, AITM 종료를 선택할 수 있다.

## 시각과 상호작용

접힌 상태에는 검은 단색 영역을 물리 노치 양옆에 붙인다. 확인이나 복구가 필요한 작업과 실행 중인 작업이 동시에 있으면 오른쪽에 실행 건수도 보여준다. 펼친 패널의 윗줄은 카메라 왼쪽에 세션 수, 오른쪽에 모니터·설정·접기 조작을 배치한다. 카메라 아래에는 가로 상태 필터와 세션 행이 이어진다. 행에는 프로젝트가 포함된 세션 이름, 출처, 마지막 상태와 확인 가능한 컨텍스트·속도·활동 시점을 표시한다. 더 많은 행이 있으면 남은 건수와 모니터 링크를 표시한다. 확인 필요는 호박색, 관측 문제는 분홍색, 새 결과는 하늘색, 실행 중은 민트색을 사용한다. 선택된 상태를 다시 누르면 전체 작업의 우선순위로 돌아간다.

접힌 영역은 상태명과 건수의 글자 폭에 맞춘다. 펼친 패널에서는 필터 이름 전체를 표시하고, 폭이 좁으면 필터를 두 줄로 배치한다. 프로젝트와 세션 이름, 출처·브랜치·모델이 길면 줄바꿈한 만큼 행 높이가 늘어난다. 패널이 화면의 가용 높이에 닿으면 세션 목록만 스크롤된다.

참고한 조작은 Atoll의 압축된 상태 표시, AloeNotch의 호버 유예와 크기 전환, NotchDrop과 Boring Notch의 펼침 패널, Nosy Notch의 에이전트 상태 우선순위다. 디자인과 AppKit 구현은 AITM의 관측 분류와 세션 액션을 사용한다. [Atoll](https://github.com/Ebullioscopic/Atoll) · [AloeNotch](https://github.com/xnucade/AloeNotch) · [NotchDrop](https://github.com/Lakr233/NotchDrop) · [Boring Notch](https://github.com/TheBoredTeam/boring.notch) · [Nosy Notch](https://github.com/ddkbs/nosynotch)

## 데이터와 디스플레이 배치

```text
aitm-daemon → collector::subscribe → 앱 수준 Feed
                                        ├─ GPUI Board
                                        └─ 요약 → AppKit NSPanel / NSStatusItem
상단 패널의 세션 선택 → 확인된 (source, session) → GPUI 상세
```

모니터와 패널은 세션 분류, 정렬, 수집기 연결 상태를 공유한다. 패널의 우선순위는 **확인 필요 → 관측 문제 → 새 결과 → 실행 중**이다. 패널 집계는 현재 데이터에서 구하며 모니터의 검색어와 과거 시간축을 적용하지 않는다. 수집기와 연결이 끊기면 연결 오류를 표시한다. 상단 데이터는 상태, 건수, 화면에 필요한 세션 제목과 출처에 한정한다. 결과 열기는 기존 세션 상세로 이어지며 읽음 처리는 상세에서 한다. [앱의 수집 구독](../apps/desktop/src/feed.rs) · [상단 요약과 경로](../apps/desktop/src/top_bar.rs)

AppKit 패널의 위치는 전역 포인트 좌표에서 계산한다. `auxiliaryTopLeftArea`와 `auxiliaryTopRightArea`의 안쪽 경계에 각각 붙이고 두 패널의 높이를 카메라 영역에 맞춘다. 펼칠 때는 두 패널을 화면 맨 위에서 시작하는 하나의 패널로 전환한다. 윗줄 내용은 카메라 양옆의 안전 여백 밖에 배치한다. macOS 27의 `자동` 모드에서는 공식 모델 식별자와 실제 내장 화면의 안전 영역을 함께 확인한다. 화면 구성과 Space가 바뀌거나 절전에서 돌아오면 표시 위치를 다시 계산한다. [AppKit의 안전 영역](https://developer.apple.com/documentation/appkit/nsscreen/safeareainsets) · [Apple 모델 식별자](https://support.apple.com/en-us/108052) · [AppKit 패널 코드](../apps/desktop/src/macos/top_bar.m)

## 시스템 Dynamic Island

Apple은 PROLED XDR MacBook Pro의 시스템 Dynamic Island에 Live Activities를 배치한다. 같은 시기에 발표된 14형 M6 MacBook Pro에는 물리 노치가 있다. Mac 앱이 ActivityKit으로 자체 Live Activity를 만드는 기능은 macOS 27.3 이상에서 제공된다. 현재 앱의 `플로팅 캡슐`은 시스템 안전 영역 아래에 표시되는 AppKit 창이다. [PROLED XDR 발표](https://www.apple.com/newsroom/2026/10/apple-unveils-groundbreaking-macbook-pro-with-proled-xdr-display/) · [M6 제품 자료](https://images.apple.com/mideast/environment/pdf/products/notebooks/MacBook_Pro_14-inch_M6_PER_Oct2026.pdf) · [WidgetKit 플랫폼 지원](https://developer.apple.com/documentation/widgetkit/developing-a-widgetkit-strategy)

시스템 통합에서는 현재 요약에서 상태별 건수만 ActivityKit에 전달하고, WidgetKit 확장이 최소·접힘·펼침 화면을 그린다. 앱에 하나의 Activity만 유지하고 `모니터 열기`를 기존 창 경로에 연결한다. 기능 가용 여부, 사용자 허용, 시스템 해제, 백그라운드 최초 시작 및 확장 서명을 27.3 SDK와 PROLED XDR 실기기에서 검증한다. [ActivityKit 생명주기와 표시](https://developer.apple.com/documentation/activitykit/displaying-live-data-with-live-activities)
