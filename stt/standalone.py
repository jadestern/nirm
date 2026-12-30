"""Private tray worker. The public stt/1 entry point never accepts finish."""

import time
import numpy as np
from .plugin import MAX_LINE_BYTES, Session, encode_line, main


class TraySession(Session):
    live = False
    draft = False
    finishing = False

    def stop(self, code=None):
        self.finishing = self.draft = self.live = False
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
            self.live = self.draft and msg.get("live") is True
            self.settle_at = self.last_partial = 0
            self.last_level = 0.0

    def on_frame(self, frame):
        if not self.live or self.finishing:
            return
        self.last_level = max(self.last_level, float(np.sqrt(np.mean(frame * frame))))
        if self.index % (3 * 512) == 0:
            self.emit("level", epoch=self.epoch, rms=round(self.last_level, 5))
            self.last_level = 0.0
        if self.vad.speech >= 3:
            self.settle_at = 0
        elif self.settle_at and not self.vad.active:
            # A short internal split is not itself permission to type.
            if self.index == self.settle_at - (47 - 23) * 512:
                self.emit("settled", epoch=self.epoch, utterance=self.seq, frames=23)
            elif self.index >= self.settle_at:
                self.emit("settled", epoch=self.epoch, utterance=self.seq, frames=47)
                self.settle_at = 0

        # Every 512 ms of speech. A newer preview replaces any queued preview.
        if (
            self.vad.speech >= 12
            and not self.vad.quiet
            and self.index - self.last_partial >= 16 * 512
            and not self.outstanding
        ):
            self.preview(np.concatenate(self.vad.frames), partial=True)

    def preview(self, samples, *, partial):
        self.last_partial = self.index
        self.decoder.submit(
            dict(
                kind="preview",
                epoch=self.epoch,
                utterance=self.seq,
                mic=self.from_mic,
                start=self.index - len(samples),
                end=self.index,
                caption=True,
                partial=partial,
            ),
            samples,
            {} if partial else self.terms,
        )

    def submit(self, kind, start, samples, reason):
        # Bound repeated prefix decoding without cutting in the middle of speech.
        split_seconds = 7 if self.live and self.vad.silence == 23 else 16
        if self.draft and kind == "preview" and len(samples) >= split_seconds * 16000:
            self.vad.reset()
            kind, reason = "final", "pause"
        if kind == "preview":
            if self.finishing:
                return
            if self.live:
                self.preview(samples, partial=False)
                return
        if self.live and reason in ("silence", "pause"):
            # Count from the last voiced frame, independently of inference latency.
            quiet = (
                self.vad.silence if reason == "silence" else self.vad.trailing_frames
            )
            self.settle_at = self.index + (47 - quiet) * 512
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
        if result["kind"] == "preview":
            if (
                self.live
                and not self.finishing
                and result["epoch"] == self.epoch
                and result["utterance"] == self.seq
                and self.vad.active
                and result["text"]
                and len(encode_line(result)) <= MAX_LINE_BYTES
            ):
                self.emit(
                    "preview",
                    epoch=self.epoch,
                    utterance=self.seq,
                    end=result["end"],
                    text=result["text"],
                )
            return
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
