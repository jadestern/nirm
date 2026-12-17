import os
from pathlib import Path
import socket
import tempfile
import unittest
from unittest.mock import Mock, patch

from nested import allow_dictation, focused, Cancelled
from voice import VoiceTray


class RoutingTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        env = patch.dict(os.environ, XDG_RUNTIME_DIR=directory.name)
        env.start()
        self.addCleanup(env.stop)

    def bind(self, number):
        sock = socket.socket(socket.AF_UNIX)
        self.addCleanup(sock.close)
        sock.bind(str(self.root / f"nirm-wayland-{number}.sock"))
        return sock

    def test_stale_socket_does_not_block_external_dictation(self):
        self.bind(1).close()
        self.assertTrue(allow_dictation())

    @patch("nested.request")
    def test_exactly_one_focused_host(self, request):
        self.bind(1)
        self.bind(2)
        request.side_effect = lambda p, op: dict(host_focused=p.name.endswith("2.sock"), closing=False)
        self.assertEqual(focused()[0].name, "nirm-wayland-2.sock")
        self.assertFalse(allow_dictation())
        request.side_effect = None
        request.return_value = dict(host_focused=False, closing=False)
        self.assertTrue(allow_dictation())
        request.return_value["host_focused"] = True
        with self.assertRaises(Cancelled):
            focused()
        self.assertFalse(allow_dictation())
        request.side_effect = TimeoutError
        self.assertFalse(allow_dictation())

    @patch("voice.allow_dictation", return_value=False)
    @patch("voice.paste_text")
    def test_late_result_cannot_paste_in_nested_session(self, paste, allowed):
        tray = Mock()
        VoiceTray.deliver(tray, {"text": "테스트"})
        tray.stop_dictation.assert_called_once()
        tray.log.assert_not_called()
        paste.assert_not_called()

    def test_stop_during_loading_cancels_deferred_start(self):
        tray = Mock(epoch=0, start_listening=True)
        VoiceTray.stop_dictation(tray)
        self.assertFalse(tray.start_listening)
        tray.toggle.assert_not_called()
