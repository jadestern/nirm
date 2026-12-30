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


class LiveTests(unittest.TestCase):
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
        self.start = dict(
            op="start", epoch=1, source="pcm", mode="continuous", draft=True, live=True
        )
        self.session.request(self.start)

    def frames(self, prob, n):
        self.vad.session.run.return_value = np.array(prob), self.vad.state
        self.session.feed(b"\x00\x20" * (512 * n))

    def kinds(self):
        return [e["kind"] for e in self.events]

    def test_continuous_preview_meter_and_settle_clock(self):
        self.frames(1, 48)
        jobs = [c.args[0] for c in self.decoder.submit.call_args_list]
        self.assertEqual([job["end"] for job in jobs], [512 * 16, 512 * 32, 512 * 48])
        self.assertTrue(all(job["partial"] for job in jobs))
        self.assertEqual(self.events[-1]["rms"], 0.25)
        self.session.complete(dict(jobs[-1], text="회의는 월요일"))
        self.assertEqual(self.kinds()[-1], "preview")
        self.assertFalse(self.session.outstanding)
        self.frames(0, 23)
        self.assertEqual(self.kinds()[-1], "endpoint")
        self.session.complete(dict(jobs[-1], text="늦은 자막"))
        self.assertEqual(self.kinds().count("preview"), 1)
        self.frames(0, 23)
        self.assertNotIn("settled", self.kinds())
        self.frames(0, 1)
        self.assertEqual(self.kinds()[-1], "settled")
        self.frames(0, 50)
        self.assertEqual(self.kinds().count("settled"), 1)

    def test_resuming_speech_cancels_prior_soft_deadline(self):
        self.frames(1, 25)
        self.frames(0, 30)
        self.frames(1, 25)
        self.assertNotIn("settled", self.kinds())
        self.frames(0, 47)
        self.assertEqual(
            [e["utterance"] for e in self.events if e["kind"] == "settled"], [2]
        )

    def test_preview_never_reopens_finished_or_restarted_session(self):
        self.frames(1, 32)
        old = dict(self.decoder.submit.call_args.args[0], text="이전")
        self.session.request(dict(op="finish", epoch=1))
        self.session.complete(old)
        self.session.request(dict(self.start, epoch=2))
        self.frames(1, 32)
        self.session.complete(old)
        self.assertNotIn("preview", self.kinds())

    def test_draft_no_periodic_decoding(self):
        self.session.request(dict(self.start, epoch=2, live=False))
        self.frames(1, 64)
        self.decoder.submit.assert_not_called()
        self.assertNotIn("level", self.kinds())

    def test_live_long_split_waits_for_real_silence(self):
        self.frames(1, 220)
        self.frames(0, 5)
        self.assertEqual(self.events[-1]["end_reason"], "pause")
        self.assertNotIn("settled", self.kinds())
        self.frames(0, 18)
        self.assertEqual(self.events[-1]["frames"], 23)
        self.frames(0, 24)
        self.assertEqual(self.events[-1]["frames"], 47)

    def test_live_periodic_job_is_not_an_endpoint_and_has_no_terms(self):
        self.session.terms = {"용어": 1}
        self.frames(1, 32)
        periodic = self.decoder.submit.call_args.args
        self.assertTrue(periodic[0]["partial"])
        self.assertFalse(periodic[2])
        self.frames(0, 5)
        end = self.decoder.submit.call_args.args
        self.assertFalse(end[0]["partial"])
        self.assertEqual(end[2], self.session.terms)
        self.assertEqual(self.kinds().count("endpoint"), 0)
