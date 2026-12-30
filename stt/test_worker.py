import unittest
from unittest.mock import Mock
import numpy as np
from stt.worker import Segmenter


class SpeechTests(unittest.TestCase):
    def setUp(self):
        self.vad = Segmenter()
        self.frame = np.zeros(512, np.float32)

    def feed(self, probability, count):
        self.vad.session = Mock()
        self.vad.session.run.return_value = np.array(probability), self.vad.state
        return [self.vad.feed(self.frame) for _ in range(count)]

    def test_silence_real_model(self):
        for _ in range(50):
            self.assertIsNone(self.vad.feed(self.frame))

    def test_resume_replaces_preview(self):
        self.feed(1, 5)
        self.assertEqual(self.feed(0, 5)[-1][0], "preview")
        self.feed(1, 3)
        events = [x for x in self.feed(0, 23) if x]
        self.assertEqual([x[0] for x in events], ["preview", "final"])
        self.assertEqual(len(events[-1][1]), 18 * 512)

    def test_short_mode(self):
        self.vad.silence = 7
        self.feed(1, 3)
        self.assertEqual(self.feed(0, 7)[-1][0], "final")

    def test_click_is_ignored(self):
        self.feed(1, 2)
        self.assertFalse(any(self.feed(0, 23)))


class GenerationTests(unittest.TestCase):
    def test_eos_before_limit(self):
        from .generation import classify, MAX_NEW_TOKENS

        self.assertEqual(MAX_NEW_TOKENS, 256)
        self.assertEqual(
            classify("끝", list(range(100, 222)) + [3], 3).reason, "complete"
        )
        self.assertEqual(classify("잘림", [5] * 96, 3).reason, "missing_eos")
        self.assertEqual(classify("경계", [5] * 255 + [3], 3).reason, "token_limit")
        self.assertEqual(
            classify("중략", [9] + list(range(10, 18)) * 4 + [3], 3).reason,
            "repetition",
        )
        self.assertEqual(classify("정말 정말", [9, 9, 3], 3).reason, "complete")

    def test_split_only_at_quiet_boundary(self):
        from .generation import checked_transcript, classify, Incomplete

        x = np.full(16000 * 5, 0.1, np.float32)
        partial = classify("중간까지만", [6] * 96, 3)
        good = classify("앞", [7, 3], 3)
        end = classify("배포하지 마", [8, 3], 3)
        generate = Mock(return_value=partial)
        with self.assertRaises(Incomplete):
            checked_transcript(generate, x)
        self.assertEqual(generate.call_count, 1)
        x[38000:42000] = 0
        self.assertEqual(
            checked_transcript(Mock(side_effect=[partial, good, end]), x),
            "앞 배포하지 마",
        )
        with self.assertRaises(Incomplete):
            checked_transcript(Mock(side_effect=[partial, good, partial]), x)
