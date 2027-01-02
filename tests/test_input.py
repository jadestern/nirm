import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import nirm_input as ni


class Input(unittest.TestCase):
    def test_selection_wins(self):
        def read(cmd):
            self.assertIn("--primary", cmd)
            return (
                b"text/plain"
                if "--list-types" in cmd
                else b"def add(x):\n    return x+1"
            )

        self.assertEqual(
            ni.read_input(fallback=True, images=True, read=read),
            "def add(x):\n    return x+1",
        )

    def test_image_fallback(self):
        def read(cmd):
            if "--primary" in cmd:
                raise ni.sp.CalledProcessError(1, cmd)
            return b"image/png" if "--list-types" in cmd else b"image"

        self.assertEqual(ni.read_input(fallback=True, images=True, read=read), b"image")
        with self.assertRaises(ValueError):
            ni.read_input(read=read)

    def test_private_and_limits(self):
        with self.assertRaises(PermissionError):
            ni.read_input(
                fallback=True, read=lambda cmd: b"text/plain\napplication/x-secret"
            )
        with self.assertRaises(ValueError):
            ni.read_input(
                read=lambda cmd: b"text/plain" if "--list-types" in cmd else b"a" * 6001
            )

    def test_focus_and_privacy(self):
        with patch.object(ni, "read_input", return_value="sample"):
            seq = iter(["a", "b"])
            self.assertEqual(ni.preview(lambda: next(seq), lambda _: True), "")
            self.assertEqual(ni.preview(lambda: "a", lambda _: False), "")
            self.assertEqual(ni.preview(lambda: "a", lambda _: True), "sample")

    def test_explicit_copy(self):
        def read(cmd):
            self.assertNotIn("--primary", cmd)
            return b"text/plain" if "--list-types" in cmd else b"copy"

        self.assertEqual(ni.read_input(clipboard_only=True, read=read), "copy")


if __name__ == "__main__":
    unittest.main()
