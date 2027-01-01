# nirm 세션 인수인계

2027-01-01 · [jadestern/nirm](https://github.com/jadestern/nirm) · main · Rust, ONNX Runtime과 GPUI 기본 실행, 실시간 자막과 문장별 자동 입력, 최근 10문장 검토

## 다음 세션에서 먼저 할 일

[Codex 입력창에서 직접 수정한 표기 감지](known-issues.md)는 보류했다. 사용자가 다시 요청할 때까지 검토창을 통한 교정만 유지한다.

nirm은 기존 STT의 Git 이력을 이어가는 **로컬 한국어 받아쓰기 앱**이다. 저장소 루트에서 `AGENTS.md`, [README](../README.md), [검증 절차](mvp.md)를 읽는다. 이전 데스크톱 제어 프로젝트는 형제 저장소 `~/dev/playground/nirm-backup`에 보관한다. 해당 프로젝트의 Goal은 재개하지 않는다. niri 설정과 시스템 설정도 그대로 둔다. 이 PC는 **CPU 전용**으로 Cohere Transcribe 2 Nano ONNX를 6스레드에서 실행한다. [CPU 설정](../README.md#cpu-설정과-디코더-양자화)은 인코더 FP32, 디코더 동적 INT8이다. 로컬 파일 `cpu.json`과 `decoder.int8.onnx`는 Git에서 제외한다. `models/nano-onnx/enabled`는 유지하고 `models/nano-onnx/cuda/enabled`는 제거했다. 트레이와 플러그인은 환경 변수 없이 CPU를 선택한다. 화면은 GPUI로 그린다. [CUDA 실행](../README.md#nvidia-gpu-사용)은 선택 사항이다. 새 설치에는 [모델 변환](../README.md#nano-onnx-준비)이 필요하다. 기존 엔진은 `STT_ENGINE=torch`로 비교한다.

[사용 통계와 메뉴 정리](../README.md#사용-통계-및-메뉴-정리)는 트레이 우클릭으로 연다. 마지막 문장 다시 입력 기능은 제거했다. 격리된 환경에서 시험용 기록으로 후보 표시, 숨김·복원·보류, 기록 일시정지와 초기화를 확인했다. 실제 사용 빈도는 새 버전 적용 후부터 집계한다.

가장 먼저 **오른쪽 Ctrl 누름 → 실물 마이크 → 실시간 자막 → 키 해제 → 정리한 문장을 Codex에 한 번 입력 → 트레이에서 최근 받아쓰기 검토**를 한 번에 검증할 것. 각 부분은 시험했으나 최신 코드로 전체 흐름을 실측하지 않았다. 현재 사용자가 검토창을 편집하고 있을 수 있다. 상태 확인 전 트레이를 종료하지 않는다.

```sh
cd ~/dev/playground/nirm
git status -sb
busctl --user --json=short call dev.stt.Dictation /Voice dev.stt.Dictation State
busctl --user introspect org.fcitx.Fcitx5 /stt dev.stt.Input1
pactl get-default-source
```

기존 PC는 사용자용 Fcitx5 애드온과 Rust 트레이를 실행 중이다. Rust 변경 후 `scripts/build-rust`로 다시 빌드한다. 실행 중인 트레이가 대기 상태일 때 종료하고 `scripts/toggle-voice --tray`로 시작한다. 종료하면 최근 기록이 비워진다. 실행 파일이 없거나 `STT_LEGACY=1`이면 기존 구현을 사용한다. 새 환경에서는 README의 환경 설정을 따른다. 빌드 산출물, 모델 캐시, 개인 사전과 녹음은 Git으로 전달하지 않는다.

## 반복 교정과 단축 문구

`src/learning.rs`는 최근 검토에서 같은 두 곳을 반복 집계하지 않고 문맥과 전체 적용을 구분한다. 복사 시 자동 등록은 기본 해제다. `src/snippets.rs`와 `src/shortcuts.rs`가 [음성 단축 문구](../README.md#음성-단축-문구) 저장과 편집을 담당한다. 설정 파일은 Git에서 제외한다. 줄바꿈을 안전하게 전달하려면 최신 STT용 Fcitx5 애드온이 필요하다. [격리 시험](mvp.md#음성-단축-문구-검증)을 참고한다.

## 사용자에게 보이는 동작

- **오른쪽 Ctrl을 200ms 미만으로 눌렀다 떼면** [질문 패널](../README.md#니름에-질문하기)이 열린다. 전송 확인 전에는 로컬에서만 처리한다. 질문은 받아쓰기와 분리한다.
- **오른쪽 Ctrl을 200ms 이상 누르고 말하다 떼면** 마지막 음성까지 처리하고 전체를 정리해 한 번에 입력한다. 누르고 있는 동안에는 입력하지 않는다. 성공 표시가 약 0.45초 후 사라진다. Rust 트레이가 떠 있어야 한다. `nirm tray`는 수음 없이 실행하고 `nirm status`로 확인한다. 기존 Super+M의 호환 호출은 무시한다. 키보드 필터는 `src/hotkey.rs`에 있다.
- 트레이 좌클릭과 Fish의 `nirm`은 연속 모드다. 첫 토글로 하단 자막을 시작하고 잠시 쉬면 정리한 문장을 Fcitx5로 한 번씩 입력한다. 무음 기준은 기본 736ms, 이어지는 표현은 1504ms, 짧은 말 모드는 224ms다. 교정은 로컬 규칙과 사전을 쓴다. 클라우드 비교는 합성문으로만 했고 앱에는 연결하지 않았다. 두 번째 토글은 미확정 꼬리만 처리하고 검토창 없이 대기한다. 우클릭 → **최근 받아쓰기 검토**를 누르면 최근 10분 이내의 최대 10문장을 한 줄씩 편집한다. 메모리의 원문은 다시 열 때 최신 사전을 적용한다. **최근 받아쓰기 지우기** 또는 Stop으로 기록을 지운다. 자동 입력, 자막과 최근 받아쓰기 기본 표시에서 문장 끝 마침표를 생략한다. 원문 복원은 기존 문장부호를 유지한다. Enter를 보내지 않는다. 말하지 않고 끄면 알림 없이 대기한다.
- 자동 입력에는 클립보드와 키 합성을 쓰지 않는다. 원래 입력창에서 고친 내용을 추적하지 않는다. 검토창 본문에서 단어와 띄어쓰기를 고치면 한글끼리의 교체를 포함해 언어에 관계없이 표기 후보가 표시된다. 단순 추가·삭제와 숫자 변경은 제외한다. 여러 후보는 선택할 수 있다. **사전에 등록**이나 Ctrl+S로 `config/spelling.local.txt`에 저장하고 남은 일치 항목에도 적용한다. 한글 발음 한 곳을 영문으로 바꾼 경우에는 기존 복사 시 자동 등록 옵션도 유지한다. **문장 정리**에서 목록, 반복·추임새, 사전 재적용을 선택한다. 전체 복사는 모든 줄을 포함한다. 한 문장은 선택 후 Ctrl+C로 옮긴다.
- 같은 발화의 “월요일 아니 화요일” 같은 요일·시각 정정은 전송 전에 적용한다. 연속 모드에서 이미 전송한 앞말을 정정하면 이후 자동 입력을 중단하고 검토창에서 수정본을 제공한다. 이미 입력된 내용은 자동 삭제하지 않는다. 일반 문장 정정은 미지원이다.
- 변경하지 않은 정상 검토창은 다음 토글로 닫고 새 녹음을 시작한다. 수정 중이거나 오류가 난 검토창은 내용을 보존한다. 트레이의 **초안 시작**은 검토 전용, **빠른 입력 시작**은 검토 없이 구간별 입력이다. 후자는 중지 시 미확정 발화를 버린다.

## 코드와 주의점

| 위치 | 역할 |
|---|---|
| `src/app.rs`, `src/dictation.rs` | Toggle, 세션 순서, 보류·확정과 발화별 전송, 최근 10문장 |
| `src/worker.rs`, `src/vad.rs` | 수음, Silero ONNX, 단독 finish, [stt/1](plugin.md)과 비공개 자막 이벤트 |
| `src/engine.rs`, `src/server.rs` | 동일 사용자 Nano 공유 서버, PyTorch 복귀 시 `stt/inference.py` |
| `src/onnx.rs`, `src/onnx/`, `scripts/export-onnx.py` | Nano 전처리, 한국어 디코딩과 용어 가중치, 오프라인 변환 |
| `src/desktop.rs`, `fcitx5/stt.cpp` | 트레이와 D-Bus, Focus와 Commit의 입력 컨텍스트 검증 |
| `src/caption.rs`, `src/curves.rs` | 하단 GPUI 자막과 fframes로 생성한 곡선. 동작 줄이기는 `STT_REDUCED_MOTION=1` |
| `src/review.rs`, `src/text.rs` | GPUI 검토창, 교정 후보, 표기 저장과 문장 정리 |

Fcitx5 애드온을 변경하면 `scripts/build-fcitx5`와 `scripts/test-fcitx5`로 먼저 검증한다. 실제 적용은 `scripts/install-fcitx5` 후 사용자 Fcitx5 재시작이 필요하다. 기존 Qt 구현에서만 `scripts/build-review-layer`가 필요하다. 트레이에 로드된 코드는 재실행해야 바뀐다.

## 검증 결과와 남은 확인

1. [CPU 최적화 시험](mvp.md#cpu-전용-기본-설정-확인)에서 한국어 380건의 정규화 문자 오류율은 4.54%에서 4.50%로 변했다. 개인 용어 적용 44쌍의 중앙값은 352→253ms였다. 모의 해제 후 완료 중앙값은 217→157ms였다. Rust 27건과 PCM 2건, Python 97건을 통과했다.

   이전 FP32 시험 기록도 남겨 둔다. [GPU 전환 시험](mvp.md#cuda와-cpu-비교)에서 개인 용어 적용 시 추론 중앙값이 358ms에서 59ms로 줄었고 전사문은 같았다. [ONNX 비교](mvp.md#nano-onnx-전환-검증)에서 한국어 380건의 전사문과 개인 용어 효과가 일치했다. 개인 용어를 적용한 추론 중앙값은 571ms에서 370ms로 줄었다. Rust 시험 25개와 PCM 통합 시험 2개, 기존 Python 시험 97개 통과. 같은 PCM 8건의 기존·Rust 전사 결과가 일치했다. 합성 한국어 음성으로 실제 Nano, 자막과 Fcitx5를 거쳐 Qt에 입력했다. 긴 반복 음성이 차단된 사례는 [실측 기록](mvp.md)을 참고한다. 격리 Xvfb에서 GTK 3 Entry, Qt 6 QLineEdit, Electron contenteditable 한영 입력을 확인했다. Electron에서는 다른 창으로 이동한 뒤 이전 컨텍스트 거부와 HTML·텍스트 클립보드 보존도 확인했다.
2. 실제 Codex 입력창에 Fcitx5로 테스트 문구를 넣고 화면에서 확인했다. 당시 두 번째 테스트는 토글 스크립트와 고정 문구를 사용했다. 물리 단축키와 실제 음성의 통합 시험은 아니다. 실제 입력 시험 시 기존 초안 보존, Enter 금지.
3. 격리된 Wayland에서 실시간 자막은 키보드와 포인터 입력 없이 표시됐다. 최근 3문장 검토 레이어를 클릭한 뒤 편집하고 Ctrl+S로 임시 사전에 저장했다. 실제 사용자 환경에서는 검토창을 닫은 다음 원래 앱에 연속 입력되는지 추가 확인한다.
4. Codex에서 주변 문장을 제공하지 않아 앞서 전송한 텍스트를 안전하게 대조하기 어렵다. Fcitx5가 요청을 수락해도 앱의 실제 반영까지 보장하지 않는다. 한 앱이 여러 입력란에 같은 컨텍스트를 쓰면 포커스 이동을 놓칠 수 있다. 터미널과 개별 웹 편집기 호환성은 미확인이다.
5. 재현 순서는 빈 입력창에 포커스 → 토글 시작 → “첫 번째 문장” → 1초 이상 쉬고 입력 확인 → “두 번째 문장” 직후 종료 → 자동 창 없이 대기 → 트레이의 최근 받아쓰기 검토 → 중복·누락·포커스 확인이다. 실패 시 마이크 스트림, 전사 결과, Fcitx5 컨텍스트, 검토창 경고를 구분한다. 음성·전사문은 진단 로그에 남기지 않는다.

## 회귀 검사

```sh
scripts/build-rust
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --release -- --include-ignored
/usr/bin/python -m unittest stt.test_tray stt.test_review
.venv/bin/python -m unittest stt.test_worker stt.test_plugin stt.test_inference stt.test_standalone
TRANSFORMERS_VERBOSITY=error .venv/bin/python stt/worker.py </dev/null
fish -n scripts/nirm.fish
fish -n scripts/stt.fish
ruff check stt fcitx5 scripts/export-onnx.py
git diff --check
```
