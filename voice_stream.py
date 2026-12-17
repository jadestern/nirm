"""Local audio worker: Silero endpoints and incremental Cohere previews."""
import json
import base64
import sqlite3
import samples
import os
from pathlib import Path
import queue
import select
import subprocess
import sys
import threading
import time

import numpy as np
import onnxruntime as ort

from voice_bench import load


def request_ended(text):
    return text.rstrip(" \n.?!…。").endswith((
        "줘", "주세요", "줄래", "줄래요", "해줘요", "멈춰", "돌아가", "닫아", "꺼줘요",
    ))


def emit(kind, **fields):
    print(json.dumps(dict(kind=kind, **fields)), flush=True)


class Segmenter:
    # 512 samples = 32 ms; allow short pauses between Korean and English.
    def __init__(self, silence=23, adaptive=False):
        self.silence = silence
        self.adaptive = adaptive
        options = ort.SessionOptions()
        options.intra_op_num_threads = 1
        path = Path(ort.__file__).parent.parent / "silero_vad/data/silero_vad_16k_op15.onnx"
        self.session = ort.InferenceSession(str(path), options, providers=["CPUExecutionProvider"])
        self.reset()

    def reset(self):
        self.state = np.zeros((2, 1, 128), np.float32)
        self.tail = np.zeros(64, np.float32)
        self.frames = []
        self.active = False
        self.speech = self.quiet = 0
        self.endpoint = None

    def feed(self, frame):
        prob, self.state = self.session.run(None, {
            "input": np.concatenate((self.tail, frame))[None, :],
            "state": self.state, "sr": np.array(16000, np.int64)})
        self.tail = frame[-64:]
        self.frames.append(frame)
        if not self.active:
            self.frames = self.frames[-7:]
            if prob.item() < .5:
                return
            self.active = True
        if prob.item() >= .35:
            self.speech += 1
            self.quiet = 0
            self.endpoint = None
        else:
            self.quiet += 1
        early = self.quiet >= 9 and self.endpoint is not None and self.endpoint.is_set()
        if early or self.quiet >= self.silence or len(self.frames) >= 750:
            end = len(self.frames) - max(0, self.quiet - 5)
            result = ("final", np.concatenate(self.frames[:end]), self.quiet) if self.speech >= 3 else None
            full = np.concatenate(self.frames)
            self.reset()
            self.last_full = full
            return result
        if self.quiet == 5 and self.speech >= 3:
            if self.adaptive:
                self.endpoint = threading.Event()
            return "preview", np.concatenate(self.frames), 0


def decode(jobs, infer, config=None):
    previous = None
    loaded_epoch = None
    phrases = {}
    db = None
    next_check = 0
    while True:
        try:
            epoch, kind, audio, ended, endpoint = jobs.get(timeout=1)
        except queue.Empty:
            if config is None or time.monotonic() < next_check:
                continue
            next_check = time.monotonic()+10
            try:
                db = db or samples.connect()
                settings = json.loads(config.read_text()) if config.exists() else {}
                if samples.evaluate_one(db, infer, settings):
                    next_check = 0
            except Exception:
                print("NIRM: correction replay failed", file=sys.stderr)
            continue
        try:
            t = time.monotonic()
            if previous is None or previous[0] != epoch or not np.array_equal(previous[1], audio):
                if epoch & 128 and loaded_epoch != epoch:
                    phrases = json.loads(config.read_text()) if config.is_file() else {}
                loaded_epoch = epoch
                text = (infer(audio, boost=True, phrases=phrases) if epoch & 128 else infer(audio)).strip()
                inference = round(1000*(time.monotonic()-t))
            previous = (epoch, audio) if kind == "preview" else None
            if endpoint is not None and request_ended(text):
                endpoint.set()
            if kind == "preview":
                continue
            now = time.monotonic()
            emit(kind, epoch=epoch, text=text, inference=inference,
                 pcm=base64.b64encode((audio*32768).astype("<i2")).decode() if config else "",
                 peak=int(np.max(np.abs(audio))*32768),
                 latency=round(1000*(now-ended)))
        except Exception as exc:
            emit("error", text=str(exc))


def start_microphone(*, bufsize=1024):
    source = subprocess.check_output(["pactl", "get-default-source"], text=True, timeout=2).strip()
    if not source or source.endswith(".monitor"):
        raise RuntimeError("마이크 입력을 선택하세요")
    # Keep the lock for exactly the lifetime of parec, including tray handoff.
    lock = Path(os.environ["XDG_RUNTIME_DIR"]) / "nirm-microphone.lock"
    return subprocess.Popen(["flock", "--no-fork", "--wait", "0.6", str(lock),
                             "parec", "-d", source, "--raw", "--format=s16le",
                             "--rate=16000", "--channels=1", "--latency-msec=32"],
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, bufsize=bufsize)


def main():
    os.environ["HF_HUB_OFFLINE"] = "1"
    vad = Segmenter()
    config = Path(__file__).parent/"config/phrases.local.json"
    weights = json.loads(config.read_text()) if config.is_file() else {}
    infer = load("cohere", weights=weights)
    infer(np.zeros(16000, np.float32), boost=bool(weights))
    jobs = queue.Queue(maxsize=4)
    threading.Thread(target=decode, args=(jobs, infer, config), daemon=True).start()
    emit("ready")
    mic = None
    try:
        while True:
            inputs = [sys.stdin] + ([mic.stdout] if mic else [])
            ready, _, _ = select.select(inputs, [], [])
            if sys.stdin in ready:
                command = sys.stdin.buffer.raw.read(4096)
                if not command:
                    break
                # 0 pauses, bit 0 selects short endpoints, bit 7 enables phrase bias.
                epoch = command[-1]
                vad.adaptive = not (epoch & 1)
                vad.silence = 23 if vad.adaptive else 7
                if mic:
                    mic.terminate()
                    mic.wait()
                    mic = None
                vad.reset()
                if epoch:
                    try:
                        mic = start_microphone()
                    except (OSError, RuntimeError, subprocess.SubprocessError):
                        emit("error")
                        continue
                    emit("listening", epoch=epoch)
                continue
            raw = mic.stdout.read(1024)
            if len(raw) != 1024:
                mic.terminate()
                mic.wait()
                mic = None
                emit("error")
                continue
            frame = np.frombuffer(raw, "<i2").astype("float32") / 32768
            result = vad.feed(frame)
            if result:
                kind, audio, quiet = result
                if kind == "preview" and not jobs.empty():
                    continue
                if jobs.full():
                    raise RuntimeError("인식 대기열이 가득 찼습니다")
                jobs.put((epoch, kind, audio, time.monotonic()-quiet*.032, vad.endpoint))
    finally:
        if mic:
            mic.terminate()
            mic.wait()


if __name__ == "__main__":
    main()
