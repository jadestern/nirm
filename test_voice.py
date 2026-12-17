import os
import subprocess
import unittest
from unittest.mock import patch

from voice import paste_shortcut


@patch.dict(os.environ, DISPLAY=":2")
@patch("voice.subprocess.run")
class PasteShortcutTests(unittest.TestCase):
    default = ["wtype", "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"]

    def test_chatgpt_on_xwayland(self, run):
        run.return_value = subprocess.CompletedProcess([], 0, b"Chatgpt\n")
        self.assertEqual(paste_shortcut(), ["xdotool", "key", "ctrl+v"])
        self.assertEqual(run.call_args.args[0], ["xdotool", "getwindowfocus", "getwindowclassname"])

    def test_other_windows_keep_the_original_shortcut(self, run):
        for name in (b"Ghostty", b"Slack", b"Chatgpt-Other", b""):
            with self.subTest(name=name):
                run.return_value = subprocess.CompletedProcess([], 0, name)
                self.assertEqual(paste_shortcut(), self.default)

    def test_unavailable_focus_query(self, run):
        run.return_value = subprocess.CompletedProcess([], 1, b"Chatgpt")
        self.assertEqual(paste_shortcut(), self.default)
        for error in (FileNotFoundError(), subprocess.TimeoutExpired("xdotool", .3)):
            run.side_effect = error
            self.assertEqual(paste_shortcut(), self.default)

    def test_wayland_without_x11(self, run):
        del os.environ["DISPLAY"]
        self.assertEqual(paste_shortcut(), self.default)
        run.assert_not_called()
