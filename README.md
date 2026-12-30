# stt

Linux Wayland에서 한국어를 말하면 현재 커서 위치에 한 줄로 붙여넣는다. “창 닫아”도 그대로 글자로 입력한다.

## 사용

- `/usr/bin/python -m stt`로 트레이를 띄운다. 시작할 때 마이크는 꺼져 있다.
- 트레이 아이콘을 눌러 듣기를 켜고 끈다. Super+M에 연결하는 명령은 `scripts/toggle-voice`다. 처음 실행할 때는 모델 준비 후 바로 듣는다.
- 초록색이 되면 말하고, 입력이 끝날 때까지 대상 앱에 포커스를 둔다. 중지하면 미확정 문장은 버린다.
- 한 번에 24초를 넘기기 전에 잠시 쉬어야 한다. 단독 빠른 입력은 상한으로 끊긴 구간이나 순서가 맞지 않는 결과를 입력하지 않고 중지한다.
- 우클릭 메뉴에서 짧은 말 모드와 개인 용어집을 선택한다. 용어는 `config/phrases.local.json`에 저장한다.

## 로컬 제어

실행 중인 앱은 세션 D-Bus의 `dev.stt.Dictation` 서비스에서 `/Voice` 객체를 제공한다. 토글은 `Toggle`, 준비 중인 듣기까지 취소하려면 `Stop`을 호출한다.

```sh
busctl --user call dev.stt.Dictation /Voice dev.stt.Dictation Stop
```

## 환경

시스템 Python의 PySide6, 시스템 트레이, 세션 D-Bus, busctl, parec, pactl, flock, wl-clipboard, wtype이 필요하다. XWayland ChatGPT에는 xdotool을 사용한다.

워커는 Python 3.12와 CUDA GPU, 로컬 Hugging Face 캐시의 CohereLabs/cohere-transcribe-2.0을 사용한다. 새 환경에서는 모델을 미리 준비하고 아래 명령으로 의존성을 설치한다.

```sh
uv venv --python 3.12
uv pip install --index https://download.pytorch.org/whl/cu130 --index-strategy unsafe-best-match -r requirements.txt
```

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

명령과 본문 사이에 수음 경계를 두려면 start에 `wait_for_silence`를 지정한다. [전환 규칙](docs/plugin.md)을 참고한다.

호스트는 start의 `hints` 배열로 이번 세션에만 쓸 용어를 전달할 수 있다. single에서 이 옵션은 짧은 단어 인식을 위해 발성 앞뒤 소리를 더 보존한다.

연속 전사에서 아직 결과를 보내지 못한 발화는 실행 중인 작업을 포함해 최대 4건이다. 이후 요청을 처리할 수 없으면 다섯 번째 끝점을 보내기 전에 `overload`로 세션을 중지한다.

긴 문장의 생성 상한은 256토큰이다. 모델이 도중에 멈추거나 같은 구절을 길게 반복하면 안전한 무음 구간에서 한 번 나눠 시도한다. 복구하지 못하면 일부만 입력하지 않고 인식을 중지한다.

## 동시 실행

단독 트레이와 플러그인을 어느 쪽부터 실행해도 같은 사용자 런타임의 로컬 GPU 모델 하나를 공유한다. 마이크 점유, 세션과 용어는 각 워커가 관리한다. 별도 서비스 설치는 필요 없다. 모든 워커를 종료하면 약 30초 뒤 GPU를 해제한다. 트레이에서 듣기만 중지하면 모델은 준비 상태를 유지한다.

모델 버전이나 GPU 지정이 다른 워커는 중복 적재 없이 기동에 실패한다. 이때는 기존 워커를 모두 종료하고 30초가 지난 뒤 다시 실행한다.

단독 초안의 완료 동작은 트레이 전용 워커에만 있다. 공개 플러그인은 기존처럼 `stop`으로 취소하고, 단발 PCM에는 `drain`을 사용한다.
