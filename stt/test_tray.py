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

    def test_discard_old_transcripts(self):
        from unittest.mock import Mock
        from stt.tray import VoiceTray

        tray = Mock(epoch=4)
        tray.worker.canReadLine.side_effect = [True, True, False]
        tray.worker.readLine.side_effect = [
            b'{"kind":"final","epoch":2}',
            b'{"kind":"final","epoch":4}',
        ]
        VoiceTray.receive(tray)
        tray.deliver.assert_called_once_with({"kind": "final", "epoch": 4})
