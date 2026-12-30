# stt/1

`scripts/stt-plugin`은 Linux에서 별도 프로세스로 실행한다. manifest의 command는 manifest 기준 상대 경로다. 호스트와 워커는 UTF-8 JSON을 줄마다 하나씩 주고받는다. 로그는 stderr로만 간다. 원문과 음성을 디스크에 쓰지 않는다. 요청 본문은 신뢰된 로컬 호스트에서만 받는다.

## 시작과 중지

모델 로딩 후 `{"kind":"ready","version":1,"rate":16000}`을 확인한다. 명령은 매번 개행하고 flush한다.

```json
{"op":"start","epoch":1,"source":"mic","mode":"single","silence":23,"glossary":false}
```

- epoch는 한 프로세스 안에서 단조 증가하는 양의 정수다. 최댓값은 2^53−1이다. 새 start는 이전 세션을 취소한다. 이미 받은 이전 epoch의 결과도 호스트가 버린다.
- mode는 single 또는 continuous다. silence는 32ms 단위의 7~40프레임, 기본 23이다. glossary를 켜면 로컬 용어집을 적용한다.
- start의 `"hints":["프로젝트명","용어"]`로 이번 세션에만 가중치 2.0으로 적용할 어휘를 지정한다. 최대 32개, 항목당 48자다. 다음 start에는 유지되지 않는다. 모델이 특정 표현을 과도하게 선호할 수 있으므로 필요한 세션에만 지정한다.
- `wait_for_silence: true`를 지정하면 전환 중 발화를 버린다. 연속 10프레임(320ms) 무음 뒤 첫 프레임부터 listening과 샘플 번호를 시작한다. 마이크에서 5초 안에 준비되지 않으면 중단한다. 기본값은 false다.
- listening은 첫 PCM, speech는 발성 시작, endpoint는 구간 종료다. final의 text만 사용한다. utterance는 세션 내 발화 ID, start와 end는 16kHz 샘플 인덱스 반개구간이다. end_reason은 silence 또는 limit이다. single은 상한에 잘리면 입력 없이 error로 끝난다.
- 호스트가 `{"op":"stop","epoch":1}`을 보내면 남은 추론 결과를 무효화하고 stopped를 보낸다. single은 자동으로 끝난다. error 발생 시 code를 확인한다. 잘못된 명령은 수음 중이면 안전을 위해 세션을 종료한다. 장치가 없는 환경에서는 pcm만 사용한다.
- 실패·무음·첫 발화 대기 제한은 호스트에서도 처리한다. 종료 시 stdin을 닫는다. stdout은 지속적으로 읽고 호스트에서 시간 제한을 둔다. 장시간 상주 시 모델은 GPU에 남는다.

## 파일이나 다른 앱의 오디오

source를 pcm으로 바꾸고, 원시 S16LE 모노 16000Hz 바이트를 Base64로 만들어 아래처럼 전달한다. 한 요청에 8192바이트씩 권장한다. 빈 프레임을 덧붙여 자연 끝점을 만든다.

```json
{"op":"audio","epoch":1,"data":"AAA="}
```

단일 구간은 끝에 1초 무음을 덧붙인 뒤 drain을 보낸다. 이미 확정된 구간의 추론은 기다리고, 발성이 없으면 stopped로 끝난다. 불완전하면 incomplete 오류가 발생한다. 연속 입력은 stop까지 활성 상태이며 처리보다 빠르게 오디오를 밀어 넣으면 overload로 중지한다. 예제는 stt/client.py에 있다.

짧은 단어의 앞뒤 소리를 보존하기 위해 single과 hints를 함께 쓸 때만 발성 직전 최대 22프레임과 끝 무음 최대 12프레임을 포함한다. 무음 판정 시간은 그대로다.

연속 전사에서는 아직 final이 전송되지 않은 endpoint가 최대 4개다. 다음 확정 작업을 수락할 수 없으면 해당 endpoint를 발행하지 않고 `error`(code `overload`), `stopped` 순으로 종료한다. 해당 세대의 나머지 결과는 폐기한다.

모델이 정상적으로 생성을 끝내지 못하면 부분 전사를 final로 보내지 않는다. 안전한 무음 경계를 이용한 재시도도 불가능하면 `incomplete` 오류로 종료한다. 사전 추론 실패만으로 세션을 취소하지 않는다.
