"""Minimal standard-library host for stt/1. Does not start audio on import."""

import base64
import json
from pathlib import Path
import subprocess


class Client:
    def __init__(self, command=None):
        self.command = (
            command or Path(__file__).resolve().parents[1] / "scripts/stt-plugin"
        )
        self.epoch = 0

    def __enter__(self):
        self.process = subprocess.Popen(
            [self.command],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        try:
            ready = self.event()
            if ready.get("version") != 1 or ready["kind"] != "ready":
                raise RuntimeError("Unsupported plugin version")
            return self
        except BaseException:
            self.__exit__()
            raise

    def __exit__(self, *_):
        try:
            self.process.stdin.close()
        except BrokenPipeError:
            pass
        self.process.stdout.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def event(self):
        line = self.process.stdout.readline()
        if not line:
            raise EOFError("stt exited")
        return json.loads(line)

    def send(self, op, **kw):
        print(
            json.dumps(dict(epoch=self.epoch, op=op, **kw)),
            file=self.process.stdin,
            flush=True,
        )

    def stop(self):
        if self.epoch:
            self.send("stop")

    def transcribe(self, pcm):
        """Transcribe one utterance (up to 23 seconds), without a microphone."""
        if not pcm or len(pcm) % 2 or len(pcm) > 23 * 32000:
            raise ValueError("Expected 1 sample to 23 seconds of 16k mono S16LE")
        self.epoch += 1
        self.send("start", source="pcm", mode="single")
        data = pcm + bytes(32000)
        for i in range(0, len(data), 8192):
            self.send("audio", data=base64.b64encode(data[i : i + 8192]).decode())
        self.send("drain")
        result = ""
        error = None
        while True:
            msg = self.event()
            if msg.get("epoch") != self.epoch:
                continue
            if msg["kind"] == "final":
                result = msg["text"]
            if msg["kind"] == "error":
                error = msg["code"]
            if msg["kind"] == "stopped":
                if error:
                    raise RuntimeError(error)
                return result
