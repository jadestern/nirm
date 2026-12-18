# NIRM · CachyOS

## 로드맵

[구현 현황과 다음 작업 순서](ROADMAP.md) · [말로 고르기 쉬운 창 설계안](docs/window-commands.md)

[제품 목표와 판정 기준](GOAL.md) · [작업과 피드백](https://github.com/jadestern/nirm/issues) · [질문과 제안](https://github.com/jadestern/nirm/discussions/new)

- **현재** — 중첩 Wayland 세션 안에서 앱 실행, 타일 배치, 전체 화면, 키보드·마우스 입력과 화면 글자 인식을 지원한다. 바깥 앱의 받아쓰기는 별도로 동작한다.
- **한 문장** — Super+M으로 안쪽 창에 명령을 내리면 NIRM이 인식한 문장과 진행 상태를 자체 화면에 표시한다.
- **여러 단계** — [에이전트 제어](#에이전트-제어)에서 창을 관찰하고 동작을 조합한다. 임의의 자연어 목표를 자동으로 계획하는 기능은 아직 없다.
- **다음 작업** — 듣는 동안 각 창에 번호를 표시한다. 이후에 “서버”처럼 역할별 이름을 붙이고, 같은 앱이 여러 개면 번호로 고를 수 있게 한다.

### 시나리오 녹화와 나중에 판정하기

로컬 저장소에서 [docs/scenarios.html](docs/scenarios.html)을 데스크톱 Chromium으로 열고 실행 환경과 시나리오를 고른다. macOS에서도 녹화와 검토를 할 수 있다. 실제 명령 실행은 별도로 준비한다.

1. 테스트 창 하나와 마이크 공유를 허용하고 한 번 말한 뒤 중지한다. 창 단위 공유를 확인할 수 없는 환경에서는 직접 만든 MP4·WebM·MOV 파일을 불러온다.
2. 새 녹화는 최대 1280×720, 15fps, 45초를 요청한다. 목표 용량은 45초에 약 6.8MB이며 실제 크기를 표시한다. 기존 파일은 재압축하지 않는다.
3. 나중에 같은 기기·브라우저 프로필·주소로 열어 판정을 저장하거나 수정한다. 영상에서 발화 종료와 최초 결과를 표시한다. 증거가 부족하면 결과 미확인으로 기록한다. 한 창으로 확인할 수 없는 다른 창의 상태를 추측하지 않는다.
4. 영상·현재 장면 PNG·OS별 집계 JSON은 각각 로컬에 저장할 수 있다. 브라우저 데이터 삭제 시 기록이 사라진다. 공개 이슈에 첨부하면 누구나 볼 수 있으므로 개인 자료를 올리지 않는다.

집계 테스트는 `node --test test_scenarios.cjs`로 실행한다. Playwright와 Chromium이 설치된 환경에서는 `node scripts/test-review.cjs`로 합성 녹화와 재생, 판정 저장 및 삭제까지 확인한다.

### 중첩 컴포지터 실행

기존 Wayland 세션에서 다음 명령으로 별도 창을 연다.

```sh
cd compositor
cargo run --release            # Ghostty 한 창
cargo run --release -- --split # Ghostty 두 창
```

- 시작 로그의 `WAYLAND_DISPLAY` 값은 중첩 세션이 자동으로 선택한 소켓이다.
- 기본 앱은 별도 프로세스로 실행되는 Ghostty다. 앱에 인자를 전달하려면 `cargo run --release -- ghostty --gtk-single-instance=false`처럼 실행한다.
- Ghostty에서 `exit`하면 nirm이 자식 프로세스를 정리하고 중첩 창은 유지한다.
- 바깥 창을 닫거나 종료 단축키를 누르면 앱에 먼저 닫기를 요청한다. 5초 후에도 앱이 남아 있으면 세션을 유지한다. 확인 창을 처리한 뒤 필요하면 다시 종료한다.
- 새 창에 키보드 포커스가 주어진다. Ghostty에서 `echo nirm123`을 입력해 확인한다. 중첩 창이 키 입력을 받는 동안 `Ctrl+Shift+Esc` 또는 `Super+Q`로 종료한다.
- `--split`은 시작 앱을 두 번 실행한다. 창은 생성 순서대로 가로로 나뉜다. 창을 클릭하면 위치를 유지하면서 키보드 포커스가 이동한다.
- 왼쪽과 오른쪽 Ghostty에 각각 `echo left`, `echo right`를 입력한다. 한쪽에서 `exit`하면 남은 창이 전체 너비를 차지하고 바로 입력을 받는다.

### 안쪽에서 한 문장 테스트

기존 받아쓰기용 `.venv`, 로컬 Cohere 2 모델 캐시와 CUDA, `parec`, `pactl`, `flock`, 세션 D-Bus가 필요하다. 트레이를 업데이트했다면 한 번 재시작해 `Stop`을 적용한다.

1. `--split`으로 실행한 NIRM 창을 선택한다. 포커스 이동만으로 마이크가 켜지지 않는다.
2. `scripts/toggle-voice`에 연결된 **Super+M**을 누르고 안쪽 화면 하단에 “말씀하세요”가 나타나면 **“전체 화면”**이라고 말한다.
3. 다시 Super+M을 눌러 **“원래대로”**라고 말한다. 두 창의 너비와 위치가 돌아오는지 확인한다.
4. 새 명령으로 **“왼쪽으로 이동”**을 말하고 직접 `abc`를 입력한다. Enter는 누르지 않는다. 키 입력은 선택한 창에서만 보여야 한다.

![NIRM 하단의 인식 문장과 클릭 결과 예시](docs/nirm-hud.png)

모델이 준비된 뒤 긴 발화에는 임시 인식 문장이 보일 수 있다. 짧은 발화는 최종 문장만 표시될 수 있다. 확정된 문장만 실행하며 한 번에 한 동작을 처리한다. 인식한 문장이 있으면 결과와 함께 하단에 남는다. 포커스를 다른 앱으로 옮기면 숨고 돌아오면 다시 보인다. 새로 명령을 시작하거나, **기록**을 열거나, **×**를 누르면 이전 표시가 사라진다. 긴 문장의 전문은 기록에서 확인한다. 명령 원음과 인식 문장은 로컬 기록에 저장한다. 클립보드로 복사하지 않는다. “입력”으로 요청한 글자는 대상 앱에 전달된다. 포커스를 바꾸거나 클릭·키 입력·스크롤을 하면 처리 중인 요청이 취소된다. 발화 시간 제한은 10초다.

| 목적 | 음성 예시 |
|---|---|
| 대상 지정 | 왼쪽으로 이동 · 2번 창 선택 · 앱 파이어폭스 선택 |
| 배치 | 현재 창 왼쪽으로 옮겨 · 오른쪽 창 넓혀 · 현재 창 좁혀 · 균등 분할 |
| 화면 모드 | 현재 창 최대화 · 풀스크린 · 전체 화면 해제 · 원래대로 |
| 포인터 | 오른쪽 창을 클릭 · 현재 창 더블 클릭 · 아래로 스크롤 · 좌표 120,80 클릭 |
| 보이는 글자 찾기 | 현재 창에서 Continue 버튼 클릭 |
| 키보드 | 전체 선택 · 입력 안녕하세요 · 단축키 컨트롤 에이 · 엔터 키 눌러 |
| 앱과 창 | 터미널 실행 · 파이어폭스 실행 · 편집기 실행 · 현재 창 닫기 확인 |

위치만 지정한 클릭은 가운데에 기본 버튼을 보낸다. “오른쪽 클릭”은 우클릭과 구분하기 위해 거부한다. “2번 창”은 `status`의 `id=2`를 뜻한다. 위치가 바뀌어도 번호는 유지된다. 왼쪽부터 센 순서는 `column`이다. 키와 텍스트는 현재 포커스가 있는 창만 받는다. 닫기와 Enter는 실제 작업에 영향을 줄 수 있다. 테스트에는 빈 창을 사용한다.

저장소 루트에서 `/usr/bin/python -m unittest test_agent_voice test_agent_control test_agent_stats test_nested test_voice`로 검사한다.

### 한 턴 소요 시간

NIRM 화면의 결과 표시에는 단축키 스크립트가 시작된 시점부터 결과 확인 또는 중단까지 걸린 초가 표시된다. 저장소 루트에서 `python agent_stats.py`로 누적 결과별 건수, 실제 조작에 성공한 요청의 P50·P95, 최근 10건을 조회한다. 통계 저장과 마지막 표시 시간은 제외한다.

- 준비 → 듣기(시작 대기와 끝 무음 포함) → 인식 대기(마이크 종료 후 남은 처리 시간) → 조작과 결과 재조회 순서로 나눠 측정한다. 모델 로딩과 녹음이 겹치는 시간은 한 번만 센다.
- `$XDG_STATE_HOME/nirm/commands.sqlite3`(기본 `~/.local/state/nirm/commands.sqlite3`)에 시각, 동작, 결과, 소요 시간, 인식 원문, 교정 문장, 원음(16kHz 16비트 모노 PCM)을 저장한다. 바깥 받아쓰기 통계와 별도로 보관한다.

### 인식 기록과 교정

하단의 **기록**을 클릭하거나 안쪽 NIRM에서 **Ctrl+Shift+H**를 누른다. 음성으로는 **“음성 기록 열어”**라고 말한다. Esc로 닫는다. 기록 창은 시스템 Python과 PyGObject·GTK 4를 사용하며, 원음은 `paplay`로 재생한다.

![합성 음성으로 만든 NIRM 기록 예시](docs/nirm-history.png)

1. **검토 전**에서 ▶를 눌러 원음을 듣는다. **명령 미인식**은 지원하는 동작과 연결되지 않은 요청이다. 발화가 정확하게 인식된 경우에도 여기에 포함될 수 있다.
2. 원문과 일치하면 **정확해요**, 다르면 **문장 교정**을 누르고 실제로 말한 내용을 저장한다. 원문과 교정 문장을 모두 검색할 수 있다. 교정은 검토용이며 자동 학습이나 명령 재실행에 쓰지 않는다.
3. **교정**에서 잘못 인식한 표현을 모아 본다. `python agent_stats.py`는 같은 원문과 교정 문장이 반복된 횟수도 집계한다. **삭제 → 삭제 확인**은 해당 문장과 교정, 원음만 지우고 동작과 시간 통계는 보존한다.

- 안쪽에서 요청해 마이크가 열린 시점부터 한 문장 종료 또는 중단까지 읽은 원음을 보존한다. 실패·미인식·취소된 요청도 포함하며, 취소 전 임시 인식만 있으면 별도로 구분한다. 바깥 받아쓰기와 마이크가 열리지 않은 요청에는 이 원음 기록을 적용하지 않는다.
- `python agent_stats.py`에서 ID를 확인하고 `python agent_stats.py --play 12`로 해당 원음을 듣는다. `python agent_stats.py --correct 12`에서 의도한 표현을 입력한다. 교정은 원문과 분리하며 자동으로 명령을 다시 실행하지 않는다.
- 이전 버전에서 수집한 시간과 결과는 보존한다. 원음과 문장은 새로 수집한 요청에만 있다. DB는 사용자 전용 권한(0600)으로 저장되며 암호화나 자동 만료는 없다. 녹음 1초당 약 32KB가 필요하다.

### 창 상태 조회와 포커스 제어

`nirm` 실행 중 다른 터미널에서 저장소의 `compositor/`로 이동해 조회한다.

```sh
./target/release/nirm msg windows
./target/release/nirm msg status
./target/release/nirm msg focus 1  # 목록에서 확인한 창 ID
./target/release/nirm msg windows
```

- 결과는 왼쪽부터 정렬한 JSON 배열이다. 창마다 세션 내 고유 `id`, `app_id`, `title`, 키보드 포커스 `focused`, 논리 좌표 `x`, `y`와 `width`, `height`가 나온다. 열린 창이 없으면 `[]`다.
- `status`는 바깥에서 중첩 창을 선택했는지 나타내는 `host_focused`, 종료 중인지 나타내는 `closing`, 세션과 변경 번호 `guard`, 창 목록 `windows`를 반환한다. `focus`는 중첩 세션 내부 키보드 포커스만 바꾼다.
- 로컬 소켓은 연결마다 JSON 요청과 응답을 하나씩 주고받는다. 쓰기 쪽을 닫아 요청의 끝을 알린다. 자동화는 `{"op":"focus","id":1,"guard":{"session":123,"revision":4}}`처럼 직전 `status`의 guard를 포함한다. 중간에 클릭, 재배치, 호스트 포커스 변경이 있으면 거부한다.
- `click` 요청은 `id`와 `guard`가 모두 필요하다. 포커스가 있는 중첩 세션에서 대상 창이 보이고 키보드와 포인터가 사용 중이 아닐 때만 동작한다. 창 가운데가 다른 표면에 가려져 있으면 거부한다. 임의 좌표와 버튼은 받지 않는다.
- nirm이 띄운 프로세스는 해당 세션의 `NIRM_SOCKET`을 상속한다. 외부에서 세션이 여러 개 보이면 시작 로그에 표시된 경로로 `NIRM_SOCKET`을 지정한다.
- `cargo test --locked`로 종료 처리, 배치, 소켓 선택과 CLI를 검사한다. 실제 창 테스트는 `--split`으로 시작하고, 양쪽을 번갈아 클릭한 뒤 같은 명령으로 포커스 이동과 남은 창의 크기를 확인한다.

### NIRM Desktop 방향

- **이름** — 저장소 `nirm`, 실행 파일 `nirm`, 조회 명령 `nirm msg windows`.
- **화면** — 지금 쓰는 사람 창이 기본 화면. 에이전트는 화면 반반을 차지하지 않고 자기 작업공간/숨은 출력에서 일한다.
  필요할 때만 요약 HUD, 라이브 타일, 승인 카드가 겹쳐 뜬다. Firefox·Netflix 같은 전체 화면·DRM 앱은 침범하지 않는다.
- **개입** — 에이전트가 막히거나 승인이 필요하면 사용자가 그 에이전트의 방으로 들어가 직접 해결하고,
  나오면 에이전트가 이어서 진행한다. 사람 입력 중에는 에이전트가 멈춘다.
- **좌석** — 에이전트마다 별도 포인터·키보드·포커스(seats)를 줄 수 있게 설계하고, 앱 호환성은 실측으로 확인한다.
- **의미 계층** — 컴포지터가 창·가시성·가림·소유 프로세스를 알고, 접근성(AT-SPI2) → OCR → 스크린샷 순으로 대상을 찾는다.
  에이전트는 좌표가 아니라 대상을 지정하고 실행 결과·거부 사유를 받는다.
- **자기 개선 루프** — `nirm-desktop` 저장소에 `AGENTS.md`와 최소 스펙을 두고, 에이전트가 코드 작성 → 빌드 →
  중첩/헤드리스 실행 → 수정을 턴 단위로 반복한다. 데일리 세션 변경·권한·삭제는 사람이 승인한다.

### 시각+음성 출력

줄글을 읽게 하지 않는다. **음성은 결론·선택지만 1~2문장, 화면은 구조로** 보여준다.

- 에이전트는 자유 텍스트 대신 `말할 것` + `카드/체크리스트/전후 비교/승인 카드` 구조로 응답한다.
- 카드·선택지·상세는 접힌 상태로 두고 “자세히”, “두 번째만”, “접어” 같은 음성으로 펼친다.
- **인라인 시각 설명** — Claude의 custom visuals, ChatGPT의 Intelligent UI처럼, 줄글이나 말보다 그림이 빠를 때
  에이전트가 흐름도·타임라인·차트·전후 비교·주석 달린 스크린샷을 그 자리에서 그려 보여준다.
  “그려줘”, “도식으로 보여줘” 같은 말로 요청하거나 에이전트가 스스로 고른다. 필요 없으면 바로 사라지는 임시 화면이 기본이고,
  “남겨줘”라고 하면 저장한다. 클릭하면 그 부분을 음성으로 더 묻는다.
  단, **승인 카드·동의 UI는 에이전트가 그린 그림을 쓰지 않는다.** 컴포지터가 직접 그리는 신뢰된 카탈로그로만 표시한다.
- [A2UI v1.0](https://a2ui.org/specification/v1.0-a2ui/)은 에이전트가 선언적 JSON으로 UI를 스트리밍하고
  렌더러가 신뢰된 카탈로그 컴포넌트만 그리는 프로토콜이다. 로컬 맞춤 카탈로그(상태 카드·체크리스트·승인 카드)로
  쓰는 안을 검토한다. 흐름도·차트 같은 자유 시각 설명은 샌드박스된 HTML/SVG 렌더러 또는
  다이어그램 DSL(Mermaid·SVG)로 그리고, A2UI는 카드·폼·승인 같은 구조화 UI에 맡기는 분담을 검토한다.
  주요 참고: [SlateOS](https://github.com/BenchGrid-dev/slate), [Perspicax](https://github.com/Awakened-Labs/Perspicax),
  [wayai](https://github.com/elketron/wayai), [ExponentialOS](https://exponential.at/blog/exponentialos/), [Cutefish](https://cutefish.org/docs/architecture/),
  [Claude custom visuals](https://support.claude.com/en/articles/13979539-custom-visuals-in-chat-and-cowork),
  [ChatGPT Intelligent UI](https://help.openai.com/en/articles/20001275-agentic-tools-in-chatgpt).

### 보류한 오케스트레이터 실험

`timeout 30 python scripts/codex-probe.py`로 추론 없이 계정·모델·세션을 확인한다.
현재 Plus에서 숨김 포함 13개 모델 중 OFF 명시 모델은 0개였다. 빈 스레드는 생성·메모리 조회가
되지만 저장 이력이 없어 ID로 재개되지 않았다. 실제 대화 재개는 미검증이다.

비교 실험에서만 Codex `gpt-6.3-astra` low를 허용했다. 동일 전사문 10개에 대한
라우팅 일치는 Codex 10/10(완료 중앙값 3.26초), GOAT DeepSeek OFF 7/10(2.29초).
별도 계획·승인 모의 입력은 양쪽 모두 2/2. 실제 도구 호출·세션 위임은 하지 않았다.
`python scripts/orch-bench.py <codex|goat> <cohere.json>`은 전사문을 선택한 서비스에 전송하고 구독 한도를 사용한다.

로컬 Qwen 용어집 비교: `PYTHONPATH=.qwen OMP_NUM_THREADS=4 .venv/bin/python voice_bench.py qwen <녹음폴더> --glossary config/glossary.txt`.
한 줄에 용어 하나씩 입력한다. 결과는 `qwen-glossary.json`으로 별도 저장한다.
숫자와 동음이의어는 전사 평가에서 같은 표기로 처리할 수 있으므로 실제 전송 대상은 별도로 확인한다.

1. **입력과 실행 분리** — 받아쓰기는 현재처럼 텍스트만 입력한다. 에이전트 모드에서는 단순 명령을 로컬에서 처리하고, 발화 조각마다 새 모델 턴을 만들지 않는다.
2. **대화 → 계획 → 승인** — `thread/start`·`thread/resume`으로 계획을 유지한다. “진행해”는 현재 계획을, “바로 진행해”는 명시한 단일 작업을 확정한다. 삭제·전송·결제·위험 셸 명령은 별도 승인을 받는다.
3. **진행 중 변경** — `turn/steer`와 `turn/interrupt`를 검증한다. 별도 Grok 작업에는 작업 ID로 변경·중단 요청을 전달하고 실제 반영 여부를 확인한다.
4. **구독 판단** — 동일한 일상·개발 명령으로 Codex와 GOAT를 비교한다. 첫 응답 P50/P95, 로컬 처리율, 위임 성공률, 승인 전 실행 건수, 하루 사용 후 남은 개발 한도를 기록한다. 승인 전 실행은 0건이어야 한다. Codex에서 추론 OFF 지원 여부도 확인한다. OFF가 확인되지 않으면 자동 전환하지 않는다.

**GOAT 제외 조건:** Codex 단독으로 대화 지연과 위임 품질이 만족스럽고 개발 한도가 충분하며, GOAT 없이도 필요한 비전 작업이 가능할 때만 제외한다.
Plus와 Pro 100의 측정 결과는 구분한다.

참고: [Codex App Server](https://developers.openai.com/codex/app-server/) · [ChatGPT 구독과 Codex](https://help.openai.com/en/articles/11369540-using-codex-with-your-chatgpt-plan)

## 실시간 받아쓰기

프로젝트 루트에서 `/usr/bin/python voice.py` 실행. PySide6 시스템 트레이와
`.venv`의 Silero ONNX + Cohere Transcribe 2 워커, 로컬 모델 캐시가 필요하다.

- 마이크 아이콘 왼쪽 클릭: 듣기 시작(민트색) / 중지(회색). 시작 시 기본 꺼짐.
- 확정 문장만 현재 포커스된 입력창에 보낸다. Enter는 입력하지 않는다.
  Ghostty에서 `wtype`이 일부 한글 음절을 떨어뜨리거나 탭·이스케이프로 바꾸는 문제가 있어
  `wl-copy`로 복사하고 기본적으로 `wtype`으로 `Ctrl+Shift+V`를 보낸다.
  XWayland에서 실행 중인 ChatGPT는 가상 키보드의 V를 Esc로 받을 수 있어,
  포커스된 X11 창 클래스가 `Chatgpt`이면 `xdotool`로 `Ctrl+V`를 보낸다.
  `xdotool`이 없거나 포커스를 확인할 수 없으면 기존 방식으로 동작한다.
  이전 클립보드는 0.6초 뒤 복원한다.
  이때 cliphist에 생긴 받아쓰기 항목은 자동 삭제하고, 복원된 기존 항목만 남긴다.
  (붙여넣기 직후 0.6초 안에 직접 복사하면 복원이 덮어쓸 수 있음)
- 오른쪽 클릭: 짧은 말(중지 중 변경), 마지막 문장 평가, 통계, 종료.
- `config/phrases.local.json`이 있으면 개인 용어집을 켜고 시작한다. 예: `{"제품명": 2}`.
  듣기를 중지하고 트레이 우클릭 → `용어 등록…`에서 정확한 표기만 입력한다.
  새 용어는 가중치 2로 저장하며 기존 설정은 유지한다. 다음 듣기부터 적용된다.
  같은 메뉴에서 개인 용어집을 끄거나 파일에서 항목을 삭제할 수 있다.
- `bash scripts/toggle-voice`로도 시작/중지한다. 앱이 꺼져 있으면 실행 후 듣기 시작.
  현재 Niri의 Super+M은 이 스크립트를 호출한다. 트레이는 세션 D-Bus의 `Toggle`과 `Stop`을 지원한다.
  중첩 NIRM 창이 선택되면 바깥 받아쓰기가 중지된다. 다시 바깥 앱에서 직접 켜야 한다.
  두 프로그램은 `flock`으로 마이크 사용을 한 번에 하나로 제한한다.
- 기본은 요청 종결 표현을 감지하면 최소 288ms, 아니면 736ms까지 기다린다.
  짧은 말은 224ms 고정. 통계의 확정 시간은 마지막 음성 프레임부터
  워커 결과까지의 추정치다. 마이크 버퍼와 앱 입력 시간은 제외된다.
- 수치는 `~/.local/state/nirm/voice.sqlite3`에 남긴다.
- OpenCode 교정 실험: 이 프로젝트의 `.opencode/plugins/nirm-shadow`가 전송 직전 입력을
  로컬 트레이에 전달한다. 입력에 성공한 발화별 음성과 전사를 메모리에 최대 약 30분간 보관하며,
  앱·세션을 구분하지 않으므로 다른 창에서 받아쓴 내용과도 비교될 수 있다.
  최근 발화와 비슷한 입력에서 한 발화 안에 짧은 수정이 있으면 그 발화의 PCM(16kHz mono s16le),
  최초 전사와 수정문을 `~/.local/state/nirm/corrections.sqlite3`에 계속 보존한다.
  의미 변경도 교정으로 잡힐 수 있다. 공백·문장부호만 바뀐 경우는 제외한다.
  유휴 시 워커가 용어집 설정별로 한 번씩 재전사한다. 트레이 → `OpenCode 교정 후보…`에서
  정규화한 문자 오류 합계와 용어 후보를 확인한다. 용어집에는 자동 반영하지 않는다.
- 전사되어 입력에 성공한 모든 발화의 PCM과 전사문은 `live` 테이블에 30분간 보관 후 자동 삭제한다.
  교정·평가 없이도 최근 발화를 바로 분석할 수 있다. 30분이 지나기 전에 트레이의
  `마지막 문장 오인식`을 누르면 `samples`로 옮겨 영구 보존된다.
- 받아쓰기가 잘린 것 같으면 트레이 우클릭 → `마지막 문장 오인식`을 누른다.
  방금 발화의 PCM과 전사문이 `samples`에 `corrected=''`로 저장된다. 확인 대기 중인
  표본은 자동 재평가하지 않는다.

설계도: `xdg-open nirm.html`

## 이전 실험 · 비전 기준선 (bench.py)

NIRM Desktop 로드맵과 별개로 남겨 둔 비교 기록이다.

```bash
python bench.py -n 30
python bench.py --live --cli-auth -n 5 > trial.jsonl
```

첫 명령은 합성 이미지 전처리만 측정한다. 두 번째는 Command Code의 기존 CLI 키를
공식 Provider API에 사용하며 구독 사용량이 차감된다. `--cli-auth` 대신
`CMD_API_KEY` 환경변수도 가능하다. `--model`로 모델을 지정한다.
`reasoning_effort=off` 고정. 미지원 시 중단한다.

같은 seed끼리 비교한다. 첫 콘텐츠와 검증 가능한 액션까지의 시간은 HTTP 요청
시작 기준이며 연결 비용을 포함한다. 각 요청은 새 연결이다. `hit`는 정규화한
좌표가 파란 버튼 안에 들어온 경우다. 실제 클릭은 하지 않는다.
`ZERO_REPORTED`는 제공자가 추론 토큰 0을 보고한 경우다.

## 이전 실험 · 격리 박스 (scripts/box)

NIRM Desktop의 승인·격리 단계에서 재사용할 수 있어 남겨 둔다.

```bash
sudo pacman -S --needed sway wayvnc tigervnc foot bubblewrap xdg-dbus-proxy jq python-pillow
bash scripts/box up
# 다른 터미널
bash scripts/box view
bash scripts/box status
bash scripts/box down
```

긴급 종료: `bash scripts/box kill`. 기본값은 `NIRM_MEMORY=4G`,
`NIRM_CPU=200%`, `NIRM_GPU=/dev/dri/renderD128`. HOME은 일회성이며
네트워크는 분리된다. 뷰어만 별도 Unix 소켓에 연결한다.

### 일반 창 제어 IPC

`status` 결과의 `screen`은 중첩 출력 크기이고 `windows`의 `column`은 왼쪽부터 1로 시작한다. `visible`, `fullscreen`, `maximized`로 확장 상태를 확인한다. `ready`는 앱이 요청된 크기와 모드를 반영한 상태인지 나타낸다. 같은 세션의 최신 `guard`와 창 ID를 넣어 `{"op":"act","id":2,"guard":{"session":123,"revision":4},"action":{"kind":"layout","change":"fullscreen"}}`처럼 호출한다. 이동은 좌우 열 교환, 크기 조절은 인접 열과의 너비 교환이다. `unfullscreen`은 이전 최대화 상태를 보존하고 `restore`는 타일로 돌아간다. 창 닫기는 클라이언트에 정상 종료를 요청한다.

`launch`는 등록된 앱 이름만 받는다. 기본 등록 앱은 `ghostty`, `editor`(Ghostty 안의 nano), `firefox`(중첩 전용 프로필), `history`(음성 기록)다. 컴포지터 시작 전에 `NIRM_APPS='{"demo":["zenity","--entry"]}'`처럼 앱 이름과 인자 배열을 추가할 수 있다. 독립 Wayland 인스턴스를 지원하는 프로그램을 지정한다. GTK 앱은 중첩 환경의 Vulkan 호환성 문제를 피하도록 Cairo를 사용한다.

`act`의 `action`에는 `{"kind":"pointer","at":[100,80],"event":{"gesture":"click"}}`, `{"kind":"key","keys":"ctrl+a"}`, `{"kind":"text","text":"한글 입력"}`도 쓸 수 있다. 좌표는 대상 창의 좌측 상단 기준이다. 키와 텍스트는 이미 포커스가 있는 창만 받는다. 한글은 활성 Wayland text-input-v3 입력란을 사용한다. 이 프로토콜을 지원하지 않는 앱에서는 영문 US 키보드 문자만 보낸다. 입력에 줄바꿈은 허용하지 않고 Enter는 별도 키 요청으로 처리한다.

### 화면 관찰과 안쪽 상태 표시

`hud`는 컴포지터가 중첩 화면 하단에 그린다. 인식 문장이 있는 결과는 계속 표시되고 **기록**과 **×**를 클릭할 수 있다. Cairo와 한글 글꼴이 필요하다. `frame`은 최신 guard와 창 ID를 받아 보이는 대상 영역을 한 프레임 읽는다. 상태 표시를 그리기 전의 중첩 화면만 읽으며, 프레임을 자동 저장하지 않는다. `vision.py`는 로컬 Tesseract(eng+kor)로 텍스트와 좌표를 추출한다. 같은 문구가 여러 곳에 있거나 두 번 읽은 위치가 다르면 실행하지 않는다. OCR 결과는 명령으로 해석하지 않는다.

### 에이전트 제어

저장소 루트에서 `python agent_control.py --status`로 포커스가 있는 중첩 세션을 조회한다. `--frame`은 현재 창의 PPM을 표준 출력으로 반환한다. 인자 없이 실행하면 표준 입력에서 JSON 동작 하나 또는 최대 16개짜리 배열을 받아 순서대로 실행한다. 단계마다 상태를 조회하며 세션이나 사용자 입력이 바뀌면 중지한다. 이미 실행한 동작은 자동으로 되돌리지 않는다.

```json
[{"do":"focus","target":"right"},{"do":"maximize"},{"do":"find","label":"Continue"},{"do":"click","label":"Continue"}]
```

- `target`은 숫자 ID, `current`(기본), `left`, `right`, `middle`, `unique`다. `app`에는 앱 ID, 마지막 이름 또는 정확한 창 제목을 지정할 수 있다. 예를 들어 `{"do":"focus","target":"unique","app":"firefox"}`로 동일한 대상이 여럿이면 중단한다.
- 창 동작은 `focus left right grow shrink equalize maximize unmaximize fullscreen unfullscreen restore`, `{"do":"close","confirm":true}`, `{"do":"launch","app":"ghostty"}`다.
- 포인터 동작은 `move click double secondary middle drag scroll`이다. `at:[x,y]` 또는 `label`을 생략하면 창 중앙을 사용한다. 드래그는 `to:[x,y]`까지, 스크롤은 `dx`·`dy`별 최대 50칸까지 가능하다. `read`로 글자와 위치를 읽고 `find`로 고유한 `label`을 확인한다.
- `{"do":"text","text":"안녕하세요"}`, `{"do":"key","keys":"ctrl+a"}`처럼 요청한다. 입력 전달 확인만으로 앱 내부 작업이 완료됐다고 판단할 수 없으므로 필요하면 `find`로 결과를 확인한다.
