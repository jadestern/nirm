# stt

Linux Wayland에서 한국어를 한 줄씩 입력하거나 여러 문장을 한 초안으로 받아쓴다. “창 닫아”도 그대로 글자로 입력한다.

## 사용

- `/usr/bin/python -m stt`로 트레이를 띄운다. 시작할 때 마이크는 꺼져 있다.
- 트레이 아이콘을 눌러 듣기를 켜고 끈다. Super+M에 연결하는 명령은 `scripts/toggle-voice`다. 처음 실행할 때는 모델 준비 후 바로 듣는다.
- 초록색이 되면 말하고, 입력이 끝날 때까지 대상 앱에 포커스를 둔다. 중지하면 미확정 문장은 버린다.
- 한 번에 24초를 넘기기 전에 잠시 쉬어야 한다. 단독 빠른 입력은 상한으로 끊긴 구간이나 순서가 맞지 않는 결과를 입력하지 않고 중지한다.
- 우클릭 메뉴에서 짧은 말 모드와 개인 용어집을 선택한다. 용어는 `config/phrases.local.json`에 저장한다.

## 여러 문장 받아쓰기

1. 트레이를 우클릭하고 **초안 시작**을 선택한다. 초록색이 되면 문장 사이에 쉬어 가며 말한다. 녹음 중에는 다른 앱에 입력하지 않는다.
2. 우클릭 메뉴에서 **초안 완료 및 검토**를 선택한다. 5분이 되면 자동으로 마무리한다. 녹음이나 마무리 중 아이콘 클릭, **초안 취소** 또는 D-Bus `Stop`은 내용을 버린다.
3. 검토 창에서 직접 수정한 뒤 **복사 후 닫기**를 누르고 원하는 곳에 붙여넣는다. 말로 고친 내용도 원문으로 남는다. 24초 경계나 미확인 구간 표시는 복사 전에 확인한다. Esc로 폐기할 수 있고 10분 동안 편집하지 않으면 사라진다.

빠른 입력은 기존처럼 결과가 도착한 시점의 앱에 붙여넣는다. 입력란을 바꾸거나 민감한 내용을 다룰 때는 초안 검토를 사용한다.

## 로컬 제어

실행 중인 앱은 세션 D-Bus의 `dev.stt.Dictation` 서비스에서 `/Voice` 객체를 제공한다. 토글은 `Toggle`, 준비 중인 듣기까지 취소하려면 `Stop`을 호출한다.

```sh
busctl --user call dev.stt.Dictation /Voice dev.stt.Dictation Stop
```

## 환경

시스템 Python의 PySide6, 시스템 트레이, 세션 D-Bus, busctl, parec, pactl, flock, wl-clipboard, wtype이 필요하다. XWayland ChatGPT에는 xdotool을 사용한다.

워커는 Python 3.12와 Cohere Transcribe 2 Nano 하나를 사용한다. CPU FP32, 추론 6스레드로 실행한다. GPU나 API 키가 필요 없다. 아래 명령은 저장소 루트에서 실행한다. 최초 설치와 모델 다운로드에만 인터넷이 필요하다.

```sh
uv venv --python 3.12
uv pip install --index https://download.pytorch.org/whl/cpu -r requirements.txt
.venv/bin/python - <<'PYTHON'
from huggingface_hub import snapshot_download
from stt.worker import MODEL_ID, MODEL_REVISION
snapshot_download(MODEL_ID, revision=MODEL_REVISION, allow_patterns=[
    "*.json", "*.jinja", "model.safetensors"
])
PYTHON
.venv/bin/python stt/worker.py </dev/null
```

기존 설치는 실행 중인 트레이와 플러그인을 먼저 종료한다. 가상환경이 있으면 첫 줄을 건너뛰고 의존성과 모델을 갱신한다. 마지막 명령이 `ready`를 출력하면 오프라인 전사가 준비된 상태다. 캐시가 빠졌을 때 다른 모델이나 원격 API로 전환하지 않는다.

음성과 전사 결과를 앱에서 파일로 저장하지 않는다. 붙여넣기에 시스템 클립보드를 사용하므로 클립보드 관리자가 전사 내용을 기록할 수 있다. 64KiB 미만의 일반 텍스트만 복원을 시도한다. 이미지·서식 등 안전한 복원이 어려운 경우 입력을 중단한다.

[인식 동작과 검증](docs/mvp.md)

## 다른 앱에서 사용하기

[플러그인 계약](docs/plugin.md)과 [매니페스트](plugin.json)를 제공한다. 호스트는 `scripts/stt-plugin`을 자식 프로세스로 한 번 실행한다. 마이크를 쓰지 않는 앱도 16kHz 모노 PCM을 전달할 수 있다. 트레이와 독립적이고, 전사 플러그인은 키보드나 클립보드에 쓰지 않는다.

```python
from stt.client import Client

with Client() as stt:
    text = stt.transcribe(pcm_bytes)
```

호스트 쪽은 Python 표준 라이브러리만 사용한다. 별도 프로젝트에서는 이 저장소를 PYTHONPATH에 추가하거나 실행 파일과 표준 입출력으로 직접 통신한다.
호스트는 플러그인 출력을 계속 읽어야 한다. 출력 파이프가 막히면 워커가 수음을 멈추고 종료한다.

명령과 본문 사이에 수음 경계를 두려면 start에 `wait_for_silence`를 지정한다. [전환 규칙](docs/plugin.md)을 참고한다.

호스트는 start의 `hints` 배열로 이번 세션에만 쓸 용어를 전달할 수 있다. single에서 이 옵션은 짧은 단어 인식을 위해 발성 앞뒤 소리를 더 보존한다.

연속 전사에서 아직 결과를 보내지 못한 발화는 실행 중인 작업을 포함해 최대 4건이다. 이후 요청을 처리할 수 없으면 다섯 번째 끝점을 보내기 전에 `overload`로 세션을 중지한다.

긴 문장의 생성 상한은 256토큰이다. 모델이 도중에 멈추거나 같은 구절을 길게 반복하면 안전한 무음 구간에서 한 번 나눠 시도한다. 복구하지 못하면 일부만 입력하지 않고 인식을 중지한다.

## 동시 실행

단독 트레이와 플러그인을 어느 쪽부터 실행해도 같은 사용자 런타임의 로컬 CPU 모델 하나를 공유한다. 마이크 점유, 세션과 용어는 각 워커가 관리한다. 별도 서비스 설치는 필요 없다. 모든 워커를 종료하면 약 30초 뒤 추론 프로세스가 종료되고 RAM을 반환한다. 트레이에서 듣기만 중지하면 모델은 준비 상태를 유지한다.

모델 버전이나 추론 장치가 다른 워커는 중복 적재 없이 기동에 실패한다. 이때는 기존 워커를 모두 종료하고 30초가 지난 뒤 다시 실행한다.

단독 초안의 완료 동작은 트레이 전용 워커에만 있다. 공개 플러그인은 기존처럼 `stop`으로 취소하고, 단발 PCM에는 `drain`을 사용한다.

## 초안 정리

검토창의 **표기 사전…**에서 한 줄에 한 쌍씩 `도커 컴포즈 => Docker Compose`처럼 입력하고 **사전 저장 후 적용**을 누른다. 다음 초안부터 열 때 자동 적용한다. 기존 인식 힌트와 별개이며 `config/spelling.local.txt`에만 저장한다. 삭제하려면 해당 줄을 지우고 저장한다. 현재 초안에서 이미 바뀐 부분은 원문으로 되돌린 다음 사전을 다시 적용한다. 빠른 입력과 플러그인 출력은 바꾸지 않는다.
