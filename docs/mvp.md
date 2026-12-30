# stt 한국어 받아쓰기

16kHz 모노 마이크 입력을 Silero VAD로 구간 분리하고 Cohere Transcribe 2로 로컬 전사한다. 160ms 동안 말이 끊기면 미리 인식한다. 다시 말하면 이어서 처리하고, 그대로 끝나면 같은 오디오의 추론 결과를 재사용한다. 무음 기준은 기본 736ms, 짧은 말 224ms다. 이 값은 전체 입력 지연 시간이 아니다.

빠른 입력은 한 구간이 24초 상한에 걸리면 그 구간을 붙여넣지 않고 중지한다. 전사 결과는 확정된 문장만 붙여넣고 Enter를 보내지 않는다. 앱 전환을 추적하지 않으므로 확정 시점에 선택된 앱으로 들어간다.

## 검증

- `/usr/bin/python -m unittest stt.test_tray`로 입력 단축키, 한 줄 정리, 이전 세션 결과 무시를 확인한다.
- `.venv/bin/python -m unittest stt.test_worker`으로 무음과 발화 경계를 확인한다.
- `.venv/bin/python stt/worker.py </dev/null`로 마이크 없이 모델 준비를 확인한다.
- 실제 사용 검증에서는 같은 문장을 두 모드로 받아쓰고 누락, 오인식, 발화 끝부터 입력까지의 시간을 별도로 기록한다.

## 플러그인 검증

`.venv/bin/python -m unittest stt.test_worker stt.test_plugin`에서 상한 경계, 늦은 응답 폐기, 첫 프레임, 재시작 시 무음 경계, 짧은 잡음 뒤 발화 번호, 연속 전사를 확인한다. 이전 바이트 명령 인터페이스는 [stt/1](plugin.md)로 교체했다.

`test_ephemeral_hints`로 세션 간 어휘 분리와 크기 제한을 확인한다.

짧은 단어용 single + hints는 발성 앞뒤 소리를 더 포함한다. 이때 사전 추론은 무음 12프레임부터 가능하다. `test_hinted_single_preserves_context`로 확인한다.

연속 수음의 미확정 발화 제한은 디코더에서 꺼낸 작업과 전송 전 결과도 포함한다. `test_limit_counts_running_and_completed_but_unsent_jobs`와 `test_return_credit_on_final`로 4건 한도와 확정 후 재사용을 확인한다.

`stt.test_worker.GenerationTests`는 96토큰 뒤에 남은 내용을 수용하는지, 종료 토큰 누락·256토큰 경계·긴 반복·분할 실패를 거절하는지 검사한다. 음성 24초 상한과 생성 토큰 상한은 독립적이다.

트레이는 발화 번호와 끝점·확정문 구간을 대조한다. `stt.test_tray`에서 동일 결과 재수신, 충돌, 누락, 역순, 구간 중첩, 상한 종료와 네 건 동시 대기를 검사한다.

## 공유 추론 검증

`.venv/bin/python -m unittest stt.test_inference`로 모의 모델과 실제 Unix 소켓에서 동일 세대·다른 어휘, 한 연결만 종료, 헤더 크기, 버전 충돌, 우선순위와 유휴 해제를 확인한다. CUDA 확인은 동일한 런타임에서 두 워커를 동시에 시작해 두 ready 이후 `nvidia-smi`의 추론 프로세스 수를 확인한다. 한 연결을 먼저 닫고 나머지 연결로 PCM을 재전사한 다음 마지막 종료 후 약 30초에 GPU가 해제되는지 확인한다.

추론 소켓은 `$XDG_RUNTIME_DIR/stt-<uid>` 아래에 둔다. 런타임 변수가 없는 PCM 실행은 `/tmp/stt-<uid>`를 사용한다. 사용자 전용 디렉터리와 양쪽 소켓 UID를 확인한다. 동일 UID의 다른 프로그램은 신뢰 경계 안에 있다. 동시 실행 시 같은 런타임 경로와 GPU 지정이 필요하다.

## 단독 초안 종료

`.venv/bin/python -m unittest stt.test_standalone`으로 비공개 워커의 마지막 부분 프레임, 완료 중 취소, 중복 완료, 대기 중인 앞 문장, 무음, 긴 발화와 5초 제한을 확인한다. 캡처를 멈춘 뒤 파이프에서 최대 64KiB를 읽는다. 부분 프레임은 VAD에만 0을 채우고 추론과 샘플 번호에서는 뺀다. 장치 내부에 남은 데이터는 보장하지 않는다. 초안에서만 16초 이후 160ms 휴지가 오면 먼저 구간을 나눈다.
