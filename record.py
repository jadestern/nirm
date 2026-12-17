"""Guided microphone test. Run with the system Python on CachyOS."""
import json
import math
import os
import select
import subprocess
import sys
import time
import wave
from collections import deque
from pathlib import Path

import numpy as np

PROMPTS = [
    ("short", "멈춰"),
    ("short", "다시 보여줘"),
    ("short", "다음 곡 틀어줘"),
    ("short", "두 개 나란히 보여줘"),
    ("short", "아까 보던 영상으로 돌아가"),
    ("mixed", "슬랙에서 큐에이 삼십칠 번 열어줘"),
    ("mixed", "피그마 디자인이랑 브라우저 비교해 줘"),
    ("mixed", "그록 이 번 세션에 보내줘"),
    ("mixed", "프론트엔드 모노에서 피그마 큐에이 돌려줘"),
    ("mixed", "노션 기획이랑 백엔드 에이피아이 확인해 줘"),
]


def frame(stream):
    if not select.select([stream], [], [], 3)[0]:
        raise RuntimeError("마이크 입력 시간 초과")
    data = b""
    while len(data) < 640:
        chunk = stream.read(640-len(data))
        if not chunk:
            raise RuntimeError("마이크 연결이 종료됐습니다")
        data += chunk
    samples = np.frombuffer(data, "<i2").astype(float)
    return data, math.sqrt(np.mean(samples**2))


def capture(stream, threshold):
    pre = deque(maxlen=16)
    loud = quiet = 0
    audio = []
    for _ in range(1000):
        data, rms = frame(stream)
        if not audio:
            pre.append(data)
            loud = loud + 1 if rms >= threshold else 0
            if loud >= 3:
                audio.extend(pre)
                print("\r\033[92m● 녹음 중\033[0m     ", end="", flush=True)
        else:
            audio.append(data)
            quiet = quiet + 1 if rms < threshold * .72 else 0
            if quiet >= 40:
                return b"".join(audio[:-32]) if len(audio) >= 65 else None
            if len(audio) >= 600:
                return None
    return None


def main():
    os.umask(0o077)
    source = subprocess.check_output(["pactl", "get-default-source"], text=True).strip()
    if source.endswith(".monitor"):
        raise RuntimeError("마이크 대신 모니터 출력이 선택되어 있습니다")
    prompts = PROMPTS
    domain = "--domain" in sys.argv
    holdout = "--holdout" in sys.argv
    if holdout:
        prompts = [
            ("target", "이번 스프린트 신청 기간이 언제야"),
            ("control", "이 코드의 문제를 찾아줘"),
            ("target", "다음 달 KDT 일정을 캘린더에 표시해 줘"),
            ("control", "프린트 설정을 양면으로 바꿔줘"),
            ("target", "로그인 오류가 팀즈어드민에서도 생기는지 확인해 줘"),
            ("control", "단기 시험 준비는 어떻게 할까"),
            ("target", "코드잇 강의 목록 다시 보여줘"),
            ("control", "우리 팀 어드민 권한은 누가 갖고 있어"),
            ("target", "일반 과정이랑 단기심화 과정 차이를 정리해 줘"),
            ("control", "이번 케이티 요금제 알려줘"),
        ]
    elif domain:
        terms = Path(".audio/domain.txt").read_text().splitlines()
        templates = ["{} 상세 화면이랑 피그마 비교해 줘", "{} 배포 상태 확인해 줘",
                     "{} 모집 일정 알려줘", "{} 공고 문구 찾아줘", "{} 홈페이지 열어줘"]
        prompts = [("mixed", template.format(term)) for term, template in zip(terms, templates, strict=True)]
    print(f"NIRM   /   한국어 마이크 테스트  ·  {len(prompts)}문장\n")
    print(source, "\n\n각 문장을 읽고 잠시 쉬세요.  Ctrl+C 중지 · 완료한 녹음은 유지됩니다.")
    input("\nEnter로 시작한 뒤 1초간 조용히 기다려 주세요. ")
    prefix = "holdout-" if holdout else "domain-" if domain else "mic-"
    folder = Path(".audio") / time.strftime(prefix+"%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    manifest = []
    for i, (group, phrase) in enumerate(prompts, 1):
        while True:
            print(f"\n\n[{i:02}/{len(prompts)}]  준비 중…", flush=True)
            with subprocess.Popen(["parec", "-d", source, "--raw", "--format=s16le",
                                   "--rate=16000", "--channels=1", "--latency-msec=40"],
                                  stdout=subprocess.PIPE, bufsize=0) as proc:
                try:
                    if i == 1:
                        noise = np.median([frame(proc.stdout)[1] for _ in range(50)])
                        threshold = max(45, noise * 3)
                    print(f"\n\033[1;96m  {phrase}\033[0m\n\n● 지금 말하세요", end="", flush=True)
                    data = capture(proc.stdout, threshold)
                finally:
                    proc.terminate()
            if data:
                break
            input("\n음성이 짧거나 무음 구간을 찾지 못했습니다. Enter로 다시 시도 ")
        path = folder / f"{i:02}.wav"
        with wave.open(str(path), "wb") as wav:
            wav.setparams((1, 2, 16000, 0, "NONE", ""))
            wav.writeframes(data)
        manifest.append([group, str(path), phrase])
        (folder / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False))
        print(f"\r✓ 저장  {len(data)/32000:.2f}초   ", flush=True)
        time.sleep(.45)
    print(f"\n녹음 완료  ·  {folder}")
    if "--replay" in sys.argv:
        print("음성 인식 비교 중 · 이 창을 닫지 마세요.", flush=True)
        with (folder / "replay.log").open("w") as log:
            if holdout:
                subprocess.run([".venv/bin/python", "phrase_bench.py", "--weight", "4",
                                "--save", folder], stdout=log, stderr=subprocess.STDOUT, check=True)
                subprocess.run([sys.executable, "scripts/listen.py", folder], check=True)
            else:
                subprocess.run(["bash", "scripts/replay", folder], stdout=log,
                               stderr=subprocess.STDOUT, check=True)
        subprocess.Popen(["xdg-open", str((folder/"listen.html").resolve())],
                         start_new_session=True, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\n녹음 중지")
