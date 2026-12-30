import unittest
from unittest.mock import Mock
from .plugin import Session
from .worker import Segmenter
import numpy as np


class Contract(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.d = Mock()
        self.s = Session(
            Segmenter(),
            self.d,
            lambda kind, **kw: self.events.append(dict(kind=kind, **kw)),
        )
        self.s.request(dict(op="start", epoch=1, source="pcm", mode="single"))

    def frames(self, n, prob):
        self.s.vad.session = Mock()
        self.s.vad.session.run.return_value = np.array(prob), self.s.vad.state
        self.s.feed(b"\0" * (1024 * n))

    def test_caps(self):
        for e, q in enumerate((0, 22, 23), 2):
            self.s.request(dict(op="start", epoch=e, source="pcm", mode="single"))
            self.frames(750 - q, 1)
            self.frames(q, 0)
            reason = [x for x in self.events if x["kind"] == "endpoint"][-1][
                "end_reason"
            ]
            self.assertEqual(reason, "limit" if q < 23 else "silence")
        self.assertEqual(
            sum(
                call.args[0]["kind"] == "final" for call in self.d.submit.call_args_list
            ),
            1,
        )

    def test_no_premature_listening(self):
        self.s.feed(bytes(1023))
        self.assertFalse(self.events)
        self.s.feed(bytes(1))
        self.assertEqual(self.events[0]["kind"], "listening")

    def test_inflight(self):
        self.frames(5, 1)
        self.frames(23, 0)
        self.s.request(dict(op="audio", data="AAA=", epoch=1))
        self.s.complete(dict(self.events[-1], kind="final", text="한글"))
        self.s.complete(dict(kind="final", epoch=1, text="두 번"))
        self.assertEqual(
            [e["kind"] for e in self.events],
            ["listening", "speech", "endpoint", "final", "stopped"],
        )

    def test_utf8_byte_limit_before_final(self):
        self.frames(5, 1)
        self.frames(23, 0)
        self.s.complete(dict(self.events[-1], kind="final", text="한" * 22000))
        self.assertEqual(self.events[-2]["code"], "oversize")
        self.assertEqual(self.events[-1]["kind"], "stopped")
        self.assertFalse(any(e["kind"] == "final" for e in self.events))

    def test_unread_stdout_is_bounded(self):
        import os
        from .plugin import OutputClosed, write_line

        reader, writer = os.pipe()
        self.addCleanup(os.close, reader)
        self.addCleanup(os.close, writer)
        os.set_blocking(writer, False)
        with self.assertRaises(BlockingIOError):
            while True:
                os.write(writer, bytes(4096))
        with self.assertRaises(OutputClosed):
            write_line(writer, b"{}\n", timeout=0.02)

    def test_late(self):
        self.s.request(dict(op="stop", epoch=1))
        self.s.complete(dict(kind="final", epoch=1, text="late"))
        self.assertEqual(self.events, [dict(kind="stopped", epoch=1)])
        with self.assertRaises(ValueError):
            self.s.request(dict(op="start", epoch=1, source="mic", mode="single"))

    def test_continuous(self):
        self.s.request(dict(op="start", epoch=2, source="pcm", mode="continuous"))
        for _ in range(2):
            self.frames(4, 1)
            self.frames(23, 0)
        self.assertEqual(
            [x["utterance"] for x in self.events if x["kind"] == "endpoint"], [1, 2]
        )

    def test_guard_requires_new_boundary(self):
        self.s.request(
            dict(
                op="start", epoch=2, source="pcm", mode="single", wait_for_silence=True
            )
        )
        self.assertEqual(self.events.pop(), dict(kind="stopped", epoch=1))
        self.frames(9, 0)
        self.frames(8, 1)
        self.frames(10, 0)
        self.assertFalse(self.events)
        self.frames(5, 1)
        self.frames(23, 0)
        self.assertEqual(
            [x["kind"] for x in self.events], ["listening", "speech", "endpoint"]
        )
        self.assertEqual(self.events[-1]["start"], 0)

    def test_noise_does_not_consume_utterance(self):
        self.frames(2, 1)
        self.frames(23, 0)
        self.frames(4, 1)
        self.frames(23, 0)
        self.assertEqual(
            [x["utterance"] for x in self.events if x["kind"] == "endpoint"], [1]
        )

    def test_ephemeral_hints(self):
        start = dict(op="start", source="pcm", mode="single")
        self.s.request(dict(start, epoch=2, hints=["로컬"]))
        self.assertEqual(self.s.terms, {"로컬": 2.0})
        self.s.request(dict(start, epoch=3))
        self.assertFalse(self.s.terms)
        for invalid in [[""], [123], ["수"] * 33, "잘못"]:
            with self.assertRaises(ValueError):
                self.s.request(dict(start, epoch=4, hints=invalid))

    def test_hinted_single_preserves_context(self):
        start = dict(op="start", source="pcm", mode="single", silence=12)
        self.s.request(dict(start, epoch=2, hints=["텍스트"]))
        self.frames(28, 0)
        self.frames(6, 1)
        self.frames(12, 0)
        self.assertEqual(self.events[-1]["start"], 6 * 512)
        self.assertEqual(self.events[-1]["end"], 46 * 512)
        self.s.request(dict(start, epoch=3))
        self.assertEqual(
            (self.s.vad.context_frames, self.s.vad.trailing_frames), (7, 5)
        )

    def test_limit_counts_running_and_completed_but_unsent_jobs(self):
        self.s.request(dict(op="start", epoch=2, source="pcm", mode="continuous"))
        for _ in range(5):
            self.frames(4, 1)
            self.frames(23, 0)
        ends = [x for x in self.events if x["kind"] == "endpoint"]
        self.assertEqual([x["utterance"] for x in ends], [1, 2, 3, 4])
        self.assertEqual(
            self.events[-2:],
            [
                dict(kind="error", epoch=2, code="overload"),
                dict(kind="stopped", epoch=2),
            ],
        )
        self.s.complete(dict(ends[0], kind="final", text="늦은 결과"))
        self.assertEqual(self.events[-1]["kind"], "stopped")

    def test_no_endpoint_when_submit_fails(self):
        self.d.submit.side_effect = lambda meta, *_: meta["kind"] == "preview"
        self.frames(5, 1)
        self.frames(23, 0)
        self.assertNotIn("endpoint", [x["kind"] for x in self.events])
        self.assertEqual(self.events[-2]["code"], "overload")

    def test_return_credit_on_final(self):
        self.s.request(dict(op="start", epoch=2, source="pcm", mode="continuous"))
        for _ in range(4):
            self.frames(5, 1)
            self.frames(23, 0)
        result = next(e for e in self.events if e["kind"] == "endpoint")
        self.s.complete(dict(result, kind="final", text="좋아요"))
        self.frames(5, 1)
        self.frames(23, 0)
        self.assertEqual(self.events[-1]["kind"], "endpoint")
        self.assertEqual(self.events[-1]["utterance"], 5)


class DecoderTests(unittest.TestCase):
    def test_incomplete_preview_then_successful_final(self):
        from .plugin import Decoder
        from .generation import Incomplete
        from threading import Event
        import select

        started = Event()

        def infer(meta, samples, terms):
            if not started.is_set():
                started.set()
                raise Incomplete("token_limit")
            return "배포하지 마"

        d = Decoder(infer)
        self.addCleanup(d.close)
        meta = dict(epoch=1, utterance=1, start=0, end=512)
        d.submit(dict(meta, kind="preview"), np.zeros(512), {})
        self.assertTrue(started.wait(1))
        d.submit(dict(meta, kind="final"), np.zeros(512), {})
        self.assertTrue(select.select([d.reader], [], [], 2)[0])
        self.assertEqual(d.results.get(timeout=1)["text"], "배포하지 마")

    def test_periodic_hypothesis_cannot_become_final(self):
        from .plugin import Decoder

        infer = Mock(side_effect=["임시", "최종"])
        decoder = Decoder(infer)
        self.addCleanup(decoder.close)
        meta = dict(epoch=1, utterance=1, start=0, end=512)
        decoder.submit(
            dict(meta, kind="preview", partial=True, caption=True), np.zeros(512), {}
        )
        self.assertEqual(decoder.results.get(timeout=2)["text"], "임시")
        decoder.submit(dict(meta, kind="final"), np.zeros(512), {"최종": 2})
        self.assertEqual(decoder.results.get(timeout=2)["text"], "최종")
        self.assertEqual(infer.call_count, 2)
