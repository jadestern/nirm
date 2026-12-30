"""Private tray worker. The public stt/1 entry point never accepts finish."""

import time
import numpy as np
from .plugin import Session, main


class TraySession(Session):
    draft = False
    finishing = False

    def stop(self, code=None):
        self.finishing = self.draft = False
        super().stop(code)

    def request(self, msg):
        if msg.get("op") == "finish" and self.draft:
            if type(msg.get("epoch")) is not int:
                raise ValueError
            if msg["epoch"] == self.epoch and not self.finishing:
                self.finish()
            return
        super().request(msg)
        if msg.get("op") == "start":
            self.draft = msg.get("draft") is True and not self.single

    def submit(self, kind, start, samples, reason):
        # In long drafts, prefer a 160 ms pause after 16 s to the 24 s hard cap.
        if self.draft and kind == "preview" and len(samples) >= 16 * 16000:
            self.vad.reset()
            kind, reason = "final", "pause"
        if kind == "preview" and self.finishing:
            return
        super().submit(kind, start, samples, reason)

    def finish(self):
        self.finishing = True
        deadline = time.monotonic() + 5
        tail = self.end_capture(drain=True)
        if len(tail) > 65536 or (len(tail) + len(self.buffer)) % 2:
            self.stop("incomplete")
            return
        self.feed(tail)
        if not self.epoch:
            return
        # Silero needs a full frame. Never send padding to ASR or count it as speech.
        padding = (1024 - len(self.buffer)) // 2 if self.buffer else 0
        if padding:
            self.feed(bytes(padding * 2), padding=padding)
        if not self.epoch:
            return
        if self.vad.speech >= 3:
            samples = np.concatenate(self.vad.frames)
            start = self.index - len(samples)
            self.submit("final", start, samples[: len(samples) - padding], "finish")
        self.index -= padding
        self.close_audio()
        self.deadline = deadline
        if not self.outstanding:
            self.stop()

    def complete(self, result):
        super().complete(result)
        if self.finishing and not self.outstanding:
            self.stop()

    def timeout(self):
        if self.finishing:
            self.stop("incomplete")
        else:
            super().timeout()


if __name__ == "__main__":
    main(TraySession)
