"""One local, window command in the active nested NIRM session."""
import fcntl
import os
from pathlib import Path
import re
import select
import sqlite3
import subprocess
import sys
import time
import unicodedata

from agent_stats import Turn
from nested import Cancelled, focused, request


OUTSIDE = 10
GHOSTTY = "com.mitchellh.ghostty"


def notify(message):
    try:
        subprocess.run(["notify-send", "-a", "NIRM", "-t", "2200", "NIRM", message],
                       timeout=.5, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        pass


def stop_dictation():
    bus = "org.freedesktop.DBus"
    owner = subprocess.check_output(
        ["busctl", "--user", "call", bus, "/org/freedesktop/DBus", bus,
         "NameHasOwner", "s", "dev.nirm.Voice"], text=True, timeout=1)
    if owner.strip() != "b false":
        subprocess.run(["busctl", "--user", "call", "dev.nirm.Voice", "/Voice",
                        "dev.nirm.Voice", "Stop"], check=True, timeout=1)


SIDES = {"left": "왼쪽", "right": "오른쪽"}
COMMANDS = {f"{action}-{side}" for action in ("focus", "click") for side in SIDES}
TERMINAL = r"(?:ghostty|고스티|고스트티|고스티티|터미널)"


def intent(text):
    words = "".join(unicodedata.normalize("NFKC", text).casefold().split()).rstrip(".!?。")
    for side, prefix in SIDES.items():
        if not words.startswith(prefix):
            continue
        rest = words[len(prefix):]
        if re.fullmatch(rf"(?:{TERMINAL}로|창으로|으로)(?:옮겨|이동해)(?:줘|주세요)?|(?:창)?으로이동", rest):
            return f"focus-{side}"
        if re.fullmatch(rf"(?:{TERMINAL}|창)(?:을|를)?(?:한번)?클릭(?:해(?:줘|주세요)?)?", rest):
            return f"click-{side}"
    return "unknown"


def layout(status):
    return sorted((w["x"], w["y"], w["width"], w["height"], w["id"], w["app_id"])
                  for w in status["windows"])


def target_window(status, side):
    rows = sorted(status["windows"], key=lambda w: w["x"])
    if (len(rows) != 2 or rows[0]["x"] == rows[1]["x"]
            or any(w["app_id"] != GHOSTTY or min(w["width"], w["height"]) <= 0 for w in rows)
            or sum(w["focused"] for w in rows) != 1):
        raise Cancelled("Ghostty 두 창을 --split으로 열어 주세요")
    return rows[0 if side == "left" else 1]


def check_session(session):
    active = focused()
    path, before = session
    if (not active or path != active[0] or before["guard"] != active[1]["guard"]
            or layout(before) != layout(active[1])):
        raise Cancelled("창이나 포커스가 바뀌어 취소했습니다")


def execute(session, command):
    action, _, side = command.partition("-")
    if command not in COMMANDS:
        raise Cancelled("명령을 인식하지 못했습니다. “왼쪽으로 이동”이라고 말해 보세요", "unknown")
    check_session(session)
    path, before = session
    target = target_window(before, side)
    if action == "focus" and target["focused"]:
        return f"이미 {SIDES[side]} Ghostty가 선택돼 있습니다"
    reply = request(path, action, id=target["id"], guard=before["guard"])
    if action == "click":
        center = (target["x"] + target["width"] // 2, target["y"] + target["height"] // 2)
        if reply != dict(id=target["id"], x=center[0], y=center[1]):
            raise Cancelled("클릭 지점을 확인할 수 없습니다", "unverified")
    after = focused()
    if (not after or after[0] != path
            or after[1]["guard"]["session"] != before["guard"]["session"]
            or layout(before) != layout(after[1]) or not target_window(after[1], side)["focused"]):
        raise Cancelled("포커스 이동 결과를 확인할 수 없습니다", "unverified")
    if action == "click":
        return f"{SIDES[side]} Ghostty 가운데를 클릭했습니다"
    return f"{SIDES[side]} Ghostty로 포커스를 옮겼습니다"


def capture(session, turn):
    import numpy as np
    from voice_stream import Segmenter, start_microphone

    vad = Segmenter()
    check_session(session)
    with start_microphone(bufsize=0) as mic:
        try:
            turn.mark("listen")
            notify("듣는 중 · 한 문장만 말해 주세요")
            deadline = time.monotonic() + 10
            next_check = 0
            buf = bytearray()
            while time.monotonic() < deadline:
                if time.monotonic() >= next_check:
                    check_session(session)
                    next_check = time.monotonic() + .12
                if not select.select([mic.stdout], [], [], .1)[0]:
                    continue
                chunk = mic.stdout.read(1024 - len(buf))
                if not chunk:
                    raise Cancelled("마이크 입력을 확인해 주세요", "error")
                buf.extend(chunk)
                if len(buf) == 1024:
                    result = vad.feed(np.frombuffer(buf, "<i2").astype("float32") / 32768)
                    buf.clear()
                    if result and result[0] == "final":
                        return result[1]
            raise Cancelled("시간 안에 한 문장을 듣지 못했습니다", "timeout")
        finally:
            mic.terminate()


def decode():
    os.environ.update(HF_HUB_OFFLINE="1", OMP_NUM_THREADS="4", TRANSFORMERS_VERBOSITY="error",
                      HF_HUB_DISABLE_PROGRESS_BARS="1")
    # The worker receives only one in-memory utterance and returns a decision.
    # It has no tray, clipboard, correction database or IPC responsibilities.
    import numpy as np
    from voice_bench import load

    infer = load("cohere")
    samples = sys.stdin.buffer.read(16000 * 10 * 4)
    if not samples:
        return 1
    audio = np.frombuffer(samples, dtype=np.float32).copy()
    print(intent(infer(audio)))
    return 0


def recognize(session, turn):
    # Load weights while the user speaks. Kill the isolated worker on cancellation.
    with subprocess.Popen([sys.executable, __file__, "--decode"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as worker:
        try:
            audio = capture(session, turn).tobytes()
            turn.mark("recognize")
            notify("마이크 꺼짐 · 로컬에서 명령 확인 중")
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                check_session(session)
                try:
                    result, _ = worker.communicate(audio, timeout=.2)
                except subprocess.TimeoutExpired:
                    # communicate resumes the pending write on subsequent calls.
                    audio = None
                    continue
                if worker.returncode:
                    raise Cancelled("로컬 음성 인식 실패", "error")
                return result.decode("ascii").strip()
            raise Cancelled("음성 처리 시간이 초과됐습니다", "timeout")
        finally:
            if worker.poll() is None:
                worker.kill()


def main():
    turn = Turn()
    try:
        session = focused()
        if session is None:
            return OUTSIDE
        lock = Path(os.environ["XDG_RUNTIME_DIR"]) / "nirm-command.lock"
        with lock.open("a") as handle:
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Cancelled("이미 음성 명령을 처리하고 있습니다", "busy") from None
            stop_dictation()
            target_window(session[1], "left")
            command = recognize(session, turn)
            if command in COMMANDS:
                turn.command = command
                turn.mark("action")
            message = execute(session, command)
            target = target_window(session[1], command.split("-")[1])
            outcome = "noop" if command.startswith("focus-") and target["focused"] else "success"
    except Cancelled as exc:
        message, outcome = str(exc), exc.outcome
    except Exception as exc:
        print(f"NIRM command failed ({type(exc).__name__})", file=sys.stderr)
        message, outcome = "로컬 음성 명령을 처리할 수 없습니다", "error"
    try:
        duration = turn.finish(outcome)
        notify(f"{message} · {duration:.2f}초")
    except (OSError, sqlite3.Error):
        notify(f"{message} · 통계 저장 실패")
    return 0 if outcome in {"success", "noop"} else 1


if __name__ == "__main__":
    sys.exit(decode() if sys.argv[1:] == ["--decode"] else main())
