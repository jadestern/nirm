"""stt/1. A private JSON-lines subprocess. No UI, sockets on the network or text injection."""

import base64
from collections import deque
import json
import os
from pathlib import Path
import queue
import select
import socket
import subprocess
import threading
import time

import numpy as np
from .generation import Incomplete
from .worker import Segmenter, start_microphone
from .inference_client import Connection, connect, Overload

VERSION = 1
MAX_OUTSTANDING = 4
MAX_LINE_BYTES = 65536
CONFIG = Path(__file__).resolve().parents[1] / "config/phrases.local.json"


def encode_line(event):
    return (json.dumps(event, ensure_ascii=False) + "\n").encode("utf-8")


class OutputClosed(Exception):
    """The host cannot read this session. Stop capture without sending more."""


def write_line(fd, data, timeout=1.0):
    if len(data) > MAX_LINE_BYTES:
        raise OutputClosed
    deadline = time.monotonic() + timeout
    while data:
        left = deadline - time.monotonic()
        try:
            if left <= 0 or not select.select([], [fd], [], left)[1]:
                raise OutputClosed
            # PIPE_BUF bytes can be written without blocking to a writable pipe.
            sent = os.write(fd, data[: select.PIPE_BUF])
        except OSError as exc:
            raise OutputClosed from exc
        if not sent:
            raise OutputClosed
        data = data[sent:]


def send(kind, **fields):
    write_line(1, encode_line(dict(kind=kind, **fields)))


class Decoder:
    """Ordered finals, one replaceable preview, one inference connection."""

    def __init__(self, infer):
        self.infer = infer
        self.cv = threading.Condition()
        self.pending = deque()
        self.results = queue.SimpleQueue()
        self.reader, self.writer = socket.socketpair()
        self.closed = False
        self.cache = None
        self.generation = 0
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def clear(self):
        with self.cv:
            self.pending.clear()
            self.generation += 1
            self.cache = None

    def submit(self, meta, samples, terms):
        with self.cv:
            if self.pending and self.pending[-1][0]["kind"] == "preview":
                self.pending.pop()
            if len(self.pending) >= MAX_OUTSTANDING:
                return meta["kind"] == "preview"
            self.pending.append((meta, samples, terms))
            self.cv.notify()
            return True

    def run(self):
        while True:
            with self.cv:
                self.cv.wait_for(lambda: self.closed or self.pending)
                if self.closed:
                    return
                meta, samples, terms = self.pending.popleft()
                generation, cached = self.generation, self.cache
                self.cache = None
            self.decode(meta, samples, terms, generation, cached)
            del meta, samples, terms, cached

    def decode(self, meta, samples, terms, generation, cached):
        key = meta["epoch"], meta["utterance"], meta["start"], meta["end"]
        try:
            if cached and cached[0] == key:
                text = cached[1]
            else:
                text = self.infer(meta, samples, terms).strip()
            meta.pop("mic", None)
            result = dict(meta, text=text)
        except Exception as exc:
            code = "incomplete" if isinstance(exc, Incomplete) else "inference"
            if isinstance(exc, Overload):
                code = "overload"
            result = dict(kind="error", epoch=meta["epoch"], code=code)
        with self.cv:
            if self.closed or generation != self.generation:
                return
            if meta["kind"] == "preview":
                # A failed speculative job cannot end the live recording.
                if result["kind"] == "error":
                    return
                # Periodic greedy captions must never replace a glossary final.
                if not meta.get("partial"):
                    self.cache = (key, text)
                if not meta.get("caption"):
                    return
            self.results.put(result)
        self.writer.sendall(b".")

    def close(self):
        with self.cv:
            self.closed = True
            self.pending.clear()
            self.cv.notify()

        if isinstance(self.infer, Connection):
            self.infer.close()
        self.thread.join()
        self.reader.close()
        self.writer.close()


class Session:
    def __init__(self, vad, decoder, emit=send):
        self.vad, self.decoder, self.emit = vad, decoder, emit
        self.mic = None
        self.last = 0
        self.epoch = 0
        self.buffer = bytearray()
        self.terms = {}
        self.outstanding = deque()

    def end_capture(self, *, drain=False):
        tail = b""

        if self.mic is not None:
            mic, self.mic = self.mic, None
            mic.terminate()
            try:
                mic.wait(timeout=1)
            except subprocess.TimeoutExpired:
                mic.kill()
                mic.wait()
            if drain:
                # Read only the bounded pipe residue after capture has stopped.
                os.set_blocking(mic.stdout.fileno(), False)
                tail = mic.stdout.read(65537) or b""
            mic.stdout.close()
        return tail

    def close_audio(self):
        self.end_capture()
        self.buffer.clear()
        self.source = None
        self.vad.reset()

    def stop(self, code=None):
        e = self.epoch
        self.epoch = 0
        self.close_audio()
        self.decoder.clear()
        self.terms = {}
        self.outstanding.clear()
        if e:
            if code:
                self.emit("error", epoch=e, code=code)
            self.emit("stopped", epoch=e)

    def request(self, msg):
        e = msg.get("epoch")
        op = msg.get("op")
        if type(e) is not int or not 0 < e < 2**53:
            raise ValueError
        if op == "start":
            source = msg.get("source")
            delay = msg.get("silence", 23)
            if (
                e <= self.last
                or source not in ("mic", "pcm")
                or type(delay) is not int
                or not 7 <= delay <= 40
            ):
                raise ValueError
            if (
                msg.get("mode") not in ("single", "continuous")
                or type(msg.get("glossary", False)) is not bool
                or type(msg.get("wait_for_silence", False)) is not bool
            ):
                raise ValueError
            hints = msg.get("hints", [])
            if (
                not isinstance(hints, list)
                or len(hints) > 32
                or any(
                    not isinstance(v, str) or not v.strip() or len(v) > 48
                    for v in hints
                )
            ):
                raise ValueError
            self.stop()
            self.epoch = self.last = e
            self.source = source
            self.from_mic = source == "mic"
            self.single = msg["mode"] == "single"
            self.vad.silence = delay
            # Keep additional acoustic context for short, hinted utterances.
            short = self.single and bool(hints)
            self.vad.context_frames = 23 if short else 7
            self.vad.trailing_frames = min(delay, 12) if short else 5
            self.index = self.seq = 0
            self.guard = msg.get("wait_for_silence") is True
            self.silent_frames = 0
            self.terms = (
                json.loads(CONFIG.read_text())
                if msg.get("glossary") and CONFIG.exists()
                else {}
            )
            self.terms.update(dict.fromkeys(hints, 2.0))
            if source == "mic":
                self.mic = start_microphone(bufsize=0)
            self.deadline = time.monotonic() + 5 if source == "mic" else None
        elif e != self.epoch:
            return
        elif op == "drain" and self.single:
            if self.source == "pcm":
                self.stop("incomplete" if self.vad.active else None)
            elif self.source == "mic":
                raise ValueError
        elif op == "stop":
            self.stop()
        elif op == "audio" and self.source is None:
            return  # frames already in flight after a single endpoint
        elif op == "audio" and self.source == "pcm":
            self.feed(base64.b64decode(msg["data"], validate=True))
        else:
            raise ValueError

    def on_frame(self, frame):
        """Private tray hook. The public stt/1 session emits no partial events."""

    def feed(self, data, *, padding=0):
        self.buffer.extend(data)
        while self.source and len(self.buffer) >= 1024:
            if self.index == 0 and not self.guard:
                self.emit("listening", epoch=self.epoch)
                self.deadline = None
            frame = (
                np.frombuffer(bytes(self.buffer[:1024]), "<i2").astype("float32")
                / 32768
            )
            del self.buffer[:1024]
            if self.guard:
                self.vad.feed(frame)
                self.silent_frames = (
                    self.silent_frames + 1 if self.vad.probability < 0.35 else 0
                )
                if self.silent_frames >= 10:
                    self.vad.reset()
                    self.guard = False
                continue
            self.index += 512
            before = self.vad.speech
            count = len(self.vad.frames) + 1
            res = self.vad.feed(frame)
            if before < 3 <= self.vad.speech:
                self.seq += 1
                self.emit("speech", epoch=self.epoch, utterance=self.seq)
            self.on_frame(frame)
            if not res:
                continue
            kind, samples, quiet = res
            start = self.index - count * 512
            if padding and not self.buffer:
                if kind == "preview":
                    continue
                samples = samples[: self.index - padding - start]
            self.submit(
                kind,
                start,
                samples,
                "silence" if quiet >= self.vad.silence else "limit",
            )

    def submit(self, kind, start, samples, reason):
        meta = dict(
            epoch=self.epoch,
            utterance=self.seq,
            start=start,
            end=start + len(samples),
        )
        if kind == "final":
            if self.single:
                self.close_audio()
            # Includes the running job and completed results still in the pipe.
            if len(self.outstanding) >= MAX_OUTSTANDING:
                self.stop("overload")
                return
            if self.single and reason == "limit":
                self.emit("endpoint", **meta, end_reason=reason)
                self.stop("limit")
                return
            meta["end_reason"] = reason
            self.outstanding.append(meta)
        if not self.decoder.submit(
            dict(meta, kind=kind, mic=self.from_mic), samples, self.terms
        ):
            self.stop("overload")
            return
        # Only this thread publishes results, after the decoder accepts the job.
        if kind == "final":
            self.emit("endpoint", **meta)

    def timeout(self):
        self.stop("no_pcm")

    def complete(self, result):
        if self.epoch != result["epoch"]:
            return
        if result["kind"] == "error":
            self.stop(result["code"])
            return
        if not self.outstanding or any(
            result.get(k) != v for k, v in self.outstanding[0].items()
        ):
            self.stop("inference")
            return
        if len(encode_line(result)) > MAX_LINE_BYTES:
            self.stop("oversize")
            return
        self.emit(**result)
        self.outstanding.popleft()
        if self.single:
            self.stop()


def serve(vad, decoder, session_type=Session):
    session = session_type(vad, decoder)
    pending = bytearray()
    try:
        send("ready", version=VERSION, rate=16000)
        while True:
            mic = session.mic
            ready, _, _ = select.select(
                [0, decoder.reader] + ([mic.stdout] if mic else []), [], [], 0.25
            )
            if decoder.infer.disconnected():
                session.stop("inference")
                raise RuntimeError("STT engine disconnected")
            if 0 in ready:
                chunk = os.read(0, 65536)
                if not chunk:
                    break
                pending.extend(chunk)
                while b"\n" in pending:
                    line, _, pending = pending.partition(b"\n")
                    try:
                        req = json.loads(line)
                        if not isinstance(req, dict):
                            raise ValueError
                        session.request(req)
                    except (KeyError, ValueError, TypeError):
                        if session.epoch:
                            session.stop("invalid_request")
                        else:
                            send("error", code="invalid_request", epoch=0)
                    except (OSError, RuntimeError, subprocess.SubprocessError):
                        session.stop("device")
                if len(pending) > 131072:
                    session.stop("oversize")
                    break
            if decoder.reader in ready:
                for _ in decoder.reader.recv(256):
                    session.complete(decoder.results.get())
            if mic and mic is session.mic and mic.stdout in ready:
                data = os.read(mic.stdout.fileno(), 1024)
                if data:
                    session.feed(data)
                else:
                    session.stop("device")
            if (
                session.epoch
                and session.deadline
                and time.monotonic() >= session.deadline
            ):
                session.timeout()
    except OutputClosed:
        # No more writes to a broken (or partially written) JSONL stream.
        session.epoch = 0
        raise SystemExit("STT output unavailable")
    finally:
        try:
            session.stop()
        finally:
            decoder.close()


def main(session_type=Session):
    os.environ["HF_HUB_OFFLINE"] = "1"
    vad = Segmenter()
    infer = connect()
    serve(vad, Decoder(infer), session_type)


if __name__ == "__main__":
    main()
