"""One local, window command in the active nested NIRM session."""

import fcntl
import os
from pathlib import Path
import json
from concurrent.futures import ThreadPoolExecutor, TimeoutError
import select
import sqlite3
import subprocess
import sys
import time

from agent_stats import Turn
from agent_control import check_session, perform, target_window, GHOSTTY, show as notify, validate
from voice_actions import describe, metric, parse
from nested import Cancelled, focused


OUTSIDE = 10


def stop_dictation():
    bus = "org.freedesktop.DBus"
    owner = subprocess.check_output(
        [
            "busctl",
            "--user",
            "call",
            bus,
            "/org/freedesktop/DBus",
            bus,
            "NameHasOwner",
            "s",
            "dev.nirm.Voice",
        ],
        text=True,
        timeout=1,
    )
    if owner.strip() != "b false":
        subprocess.run(
            ["busctl", "--user", "call", "dev.nirm.Voice", "/Voice", "dev.nirm.Voice", "Stop"],
            check=True,
            timeout=1,
        )


def capture(session, turn, preview):
    import numpy as np
    from voice_stream import Segmenter, start_microphone

    vad = Segmenter()
    check_session(session)
    with start_microphone(bufsize=0) as mic:
        try:
            turn.mark("listen")
            notify(session, "listen", "무엇을 할까요?")
            deadline = time.monotonic() + 10
            next_check = 0
            buf = bytearray()
            while time.monotonic() < deadline:
                if time.monotonic() >= next_check:
                    check_session(session)
                    preview(None)
                    next_check = time.monotonic() + 0.12
                if not select.select([mic.stdout], [], [], 0.1)[0]:
                    continue
                chunk = mic.stdout.read(1024 - len(buf))
                if not chunk:
                    raise Cancelled("마이크 입력을 확인해 주세요", "error")
                # Preserve the source bytes before float conversion and VAD trimming.
                turn.pcm.extend(chunk)
                buf.extend(chunk)
                if len(buf) == 1024:
                    frame = np.frombuffer(buf, "<i2").astype("float32") / 32768
                    result = vad.feed(frame)
                    buf.clear()
                    if result and result[0] == "final":
                        return result[1]
                    if vad.active and (len(vad.frames) % 32 == 0 or (result and result[0] == "preview")):
                        preview(np.concatenate(vad.frames))
            raise Cancelled("시간 안에 한 문장을 듣지 못했습니다", "timeout")
        finally:
            mic.terminate()


def decode():
    os.environ.update(
        HF_HUB_OFFLINE="1",
        OMP_NUM_THREADS="4",
        TRANSFORMERS_VERBOSITY="error",
        HF_HUB_DISABLE_PROGRESS_BARS="1",
    )
    # The worker accepts in-memory audio and returns text over a private pipe.
    # It has no tray, clipboard, correction database or IPC responsibilities.
    import numpy as np
    from voice_bench import load

    infer = load("cohere")
    print("ready", flush=True)
    while header := sys.stdin.buffer.read(4):
        length = int.from_bytes(header, "little")
        if not 0 < length <= 16000 * 11 * 4:
            return 1
        samples = sys.stdin.buffer.read(length)
        if len(samples) != length:
            return 1
        audio = np.frombuffer(samples, dtype=np.float32).copy()
        print(json.dumps(infer(audio)), flush=True)
    return 0


def recognize(session, turn):
    # One bounded in-flight preview; never block the recorder on GPU startup.
    with (
        subprocess.Popen(
            [sys.executable, __file__, "--decode"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        ) as worker,
        ThreadPoolExecutor(max_workers=1) as pool,
    ):

        def infer(audio):
            data = audio.tobytes()
            worker.stdin.write(len(data).to_bytes(4, "little") + data)
            worker.stdin.flush()
            return json.loads(worker.stdout.readline())

        ready = pool.submit(worker.stdout.readline)
        partial = None

        def preview(audio):
            nonlocal partial
            if not ready.done():
                return
            if partial:
                if not partial.done():
                    return
                turn.preview = partial.result().strip()
                notify(session, "listen", "", turn.preview)
                partial = None
            if audio is not None:
                partial = pool.submit(infer, audio)

        try:
            audio = capture(session, turn, preview)
            turn.mark("recognize")
            notify(session, "decode", "", turn.preview)
            result = pool.submit(infer, audio)
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                check_session(session)
                if partial and partial.done():
                    turn.preview = partial.result().strip()
                    notify(session, "decode", "", turn.preview)
                    partial = None
                try:
                    return result.result(timeout=0.15).strip()
                except TimeoutError:
                    continue
            raise Cancelled("음성 처리 시간이 초과됐습니다", "timeout")
        finally:
            if worker.poll() is None:
                worker.kill()


def main():
    turn = Turn()
    session = None
    speech = ""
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
            speech = recognize(session, turn)
            turn.transcript = speech
            action = parse(speech)
            if not action:
                raise Cancelled("명령을 이해하지 못했습니다", "unknown")
            validate(action)
            turn.command = metric(action)
            if action["do"] == "key" and action["keys"] in {"ctrl+c", "ctrl+v"}:
                window = target_window(session[1], action.get("target", "current"), action.get("app"))
                if window["app_id"] == GHOSTTY:
                    action["keys"] = action["keys"].replace("ctrl+", "ctrl+shift+")
            detail = describe(session[1], action)
            notify(session, "run", detail, speech)
            turn.mark("action")
            _, reply = perform(session, action)
            outcome = reply.get("outcome", "success")
            message = "이미 선택된 창입니다" if outcome == "noop" else detail
    except Cancelled as exc:
        message, outcome = str(exc), exc.outcome
    except Exception as exc:
        print(f"NIRM command failed ({type(exc).__name__})", file=sys.stderr)
        message, outcome = "로컬 음성 명령을 처리할 수 없습니다", "error"
    stage = "done" if outcome in {"success", "noop"} else "stop"
    try:
        duration = turn.finish(outcome)
        if outcome != "busy":
            notify(session, stage, f"{message} · {duration:.2f}초", speech or turn.preview)
    except (OSError, sqlite3.Error):
        notify(session, stage, f"{message} · 통계 저장 실패", speech)
    return 0 if outcome in {"success", "noop"} else 1


if __name__ == "__main__":
    sys.exit(decode() if sys.argv[1:] == ["--decode"] else main())
