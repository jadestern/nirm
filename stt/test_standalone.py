import unittest
from unittest.mock import Mock
import numpy as np

from .plugin import Session
from .standalone import TraySession
from .worker import Segmenter


class DraftTests(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.decoder = Mock()
        self.vad = Segmenter()
        self.vad.session = Mock()
        self.session = TraySession(
            self.vad,
            self.decoder,
            lambda kind, **kw: self.events.append(dict(kind=kind, **kw)),
        )
        self.session.request(
            dict(op="start", epoch=1, source="pcm", mode="continuous", draft=True)
        )
        self.finish = dict(op="finish", epoch=1)

    def frames(self, prob, n):
        self.vad.session.run.return_value = np.array(prob), self.vad.state
        self.session.feed(bytes(1024 * n))

    def kinds(self):
        return [e["kind"] for e in self.events]

    def test_private_only(self):
        public = Session(self.vad, self.decoder, Mock())
        public.request(
            dict(op="start", epoch=1, source="pcm", mode="continuous", draft=True)
        )
        with self.assertRaises(ValueError):
            public.request(self.finish)

    def test_tail_and_duplicate_finish(self):
        for n, frames in enumerate((0, 1, 3, 9), 1):
            self.frames(1, 5)
            self.session.feed(bytes(1024 * frames) + b"\x11\x22" * 123)
            self.session.request(dict(self.finish, epoch=n))
            self.session.request(dict(self.finish, epoch=n))
            last = self.events[-1]
            self.assertEqual(last["end_reason"], "finish")
            self.assertEqual(last["end"], (5 + frames) * 512 + 123)
            audio = self.decoder.submit.call_args.args[1]
            self.assertEqual(len(audio), last["end"])
            self.assertEqual(audio[-1], 0x2211 / 32768)
            self.session.complete(dict(last, kind="final", text="금요일"))
            self.assertEqual(
                self.kinds(), ["listening", "speech", "endpoint", "final", "stopped"]
            )
            self.events.clear()
            self.session.request(
                dict(
                    op="start", epoch=n + 1, source="pcm", mode="continuous", draft=True
                )
            )

    def test_finish_waits_for_earlier_endpoints(self):
        self.frames(1, 8)
        self.frames(0, 23)
        first = self.events[-1]
        self.frames(1, 5)
        self.session.request(self.finish)
        last = self.events[-1]
        self.session.complete(dict(first, kind="final", text="목요일"))
        self.assertNotIn("stopped", self.kinds())
        self.session.complete(dict(last, kind="final", text="아니 금요일"))
        self.assertEqual(self.kinds()[-3:], ["final", "final", "stopped"])

    def test_cancel_beats_finish_and_late_result(self):
        self.frames(1, 5)
        self.session.request(self.finish)
        last = self.events[-1]
        self.session.request(dict(op="stop", epoch=1))
        self.session.request(self.finish)
        self.session.complete(dict(last, kind="final", text="늦은 응답"))
        self.assertEqual(self.kinds(), ["listening", "speech", "endpoint", "stopped"])

    def test_finish_timeout(self):
        self.frames(1, 8)
        self.session.request(self.finish)
        self.session.timeout()
        self.assertEqual(self.events[-2]["code"], "incomplete")
        self.assertEqual(self.kinds()[-1], "stopped")

    def test_quiet_finish_does_not_decode(self):
        self.frames(0, 8)
        self.session.request(self.finish)
        self.decoder.submit.assert_not_called()
        self.assertEqual(self.kinds(), ["listening", "stopped"])

    def test_pause_before_cap(self):
        self.frames(1, 496)
        self.frames(0, 5)
        self.assertEqual(self.events[-1]["end_reason"], "pause")
        self.assertFalse(self.vad.active)
