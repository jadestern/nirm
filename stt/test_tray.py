import os
import subprocess
import unittest
from unittest.mock import patch

from stt.tray import paste_shortcut


@patch.dict(os.environ, DISPLAY=":2")
@patch("stt.tray.subprocess.run")
class PasteShortcutTests(unittest.TestCase):
    default = [
        "wtype",
        "-M",
        "ctrl",
        "-M",
        "shift",
        "-k",
        "v",
        "-m",
        "shift",
        "-m",
        "ctrl",
    ]

    def test_chatgpt_on_xwayland(self, run):
        run.return_value = subprocess.CompletedProcess([], 0, b"Chatgpt\n")
        self.assertEqual(paste_shortcut(), ["xdotool", "key", "ctrl+v"])
        self.assertEqual(
            run.call_args.args[0], ["xdotool", "getwindowfocus", "getwindowclassname"]
        )

    def test_other_windows_keep_the_original_shortcut(self, run):
        for name in (b"Ghostty", b"Slack", b"Chatgpt-Other", b""):
            with self.subTest(name=name):
                run.return_value = subprocess.CompletedProcess([], 0, name)
                self.assertEqual(paste_shortcut(), self.default)

    def test_unavailable_focus_query(self, run):
        run.return_value = subprocess.CompletedProcess([], 1, b"Chatgpt")
        self.assertEqual(paste_shortcut(), self.default)
        for error in (FileNotFoundError(), subprocess.TimeoutExpired("xdotool", 0.3)):
            run.side_effect = error
            self.assertEqual(paste_shortcut(), self.default)

    def test_wayland_without_x11(self, run):
        del os.environ["DISPLAY"]
        self.assertEqual(paste_shortcut(), self.default)
        run.assert_not_called()


class DictationTests(unittest.TestCase):
    def test_no_linebreaks(self):
        from stt.tray import single_line

        self.assertEqual(single_line("  창을\n닫아\x00  "), "창을 닫아")

    def test_discard_old_transcripts_and_replayed_finals(self):
        import json
        from unittest.mock import Mock
        from stt.tray import TranscriptOrder, VoiceTray

        tray = Mock(epoch=4, order=TranscriptOrder(), lines=None, finishing=False)
        meta = dict(epoch=4, utterance=1, start=0, end=8192, end_reason="silence")
        final = dict(kind="final", text="창 닫아", **meta)
        events = [
            dict(kind="final", epoch=2),
            dict(kind="speech", epoch=4, utterance=1),
            dict(kind="endpoint", **meta),
            final,
            final,
            dict(final, text="다른 내용"),
        ]
        tray.worker.canReadLine.side_effect = [True] * len(events) + [False]
        tray.worker.readLine.side_effect = [json.dumps(e).encode() for e in events]
        VoiceTray.receive(tray)
        tray.deliver.assert_called_once_with(final)
        tray.stop_dictation.assert_called_once()

    def test_bad_metadata_never_delivered(self):
        from stt.tray import TranscriptOrder

        speech = dict(kind="speech", utterance=1)
        endpoint = dict(
            kind="endpoint", utterance=1, start=0, end=4096, end_reason="silence"
        )
        final = dict(endpoint, kind="final", text="안녕")
        for bad in [
            dict(endpoint, end_reason="limit"),
            dict(endpoint, start=-1),
            dict(endpoint, end=384001),
            dict(endpoint, utterance=True),
            dict(endpoint, utterance=2),
            dict(endpoint, end=0),
            final,
        ]:
            order = TranscriptOrder()
            order.accept(speech)
            with self.assertRaises(ValueError):
                order.accept(bad)
        for bad in [
            dict(final, end=4097),
            dict(final, end_reason="limit"),
            dict(final, utterance=2),
            dict(endpoint, utterance=2, start=4095, end=5120),
        ]:
            order = TranscriptOrder()
            order.accept(speech)
            order.accept(endpoint)
            order.accept(dict(speech, utterance=2))
            with self.assertRaises(ValueError):
                order.accept(bad)

    def test_pipelined_speech_stays_ordered(self):
        from stt.tray import TranscriptOrder

        order = TranscriptOrder()
        for n in range(1, 6):
            order.accept(dict(kind="speech", utterance=n))
            event = dict(
                kind="endpoint",
                utterance=n,
                start=512 * (n - 1),
                end=512 * n,
                end_reason="silence",
            )
            if n == 5:
                with self.assertRaises(ValueError):
                    order.accept(event)
            else:
                order.accept(event)
        for n in range(1, 5):
            self.assertTrue(
                order.accept(
                    dict(
                        kind="final",
                        utterance=n,
                        start=512 * (n - 1),
                        end=512 * n,
                        end_reason="silence",
                        text="본문",
                    )
                )
            )
