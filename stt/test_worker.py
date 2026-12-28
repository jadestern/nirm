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
