import importlib.util
import unittest
from pathlib import Path
from PIL import Image

spec = importlib.util.spec_from_file_location(
    "guide", Path(__file__).resolve().parents[1] / "src/ask/window.py"
)
g = importlib.util.module_from_spec(spec)
spec.loader.exec_module(g)


class Guide(unittest.TestCase):
    def test_changes(self):
        img = Image.new("RGB", (480, 320), "white")
        first = g.signature(img)
        self.assertTrue(g.changed(None, first))
        self.assertFalse(g.changed(first, first))
        img.paste("black", (0, 0, 50, 40))
        self.assertFalse(g.changed(first, g.signature(img)))
        img.paste("black", (0, 0, 400, 160))
        self.assertTrue(g.changed(first, g.signature(img)))

    def test_sparse_page_vs_small_badge(self):
        img = Image.new("L", (192, 128), 255)
        first = g.signature(img)
        img.paste(0, (10, 5, 40, 10))
        self.assertFalse(g.changed(first, g.signature(img)))
        img.paste(0, (10, 29, 32, 34))
        self.assertTrue(g.changed(first, g.signature(img)))

    def test_windows(self):
        w = {"id": 5, "app_id": "org.example.Settings", "title": "설정"}
        self.assertTrue(g.eligible(w))
        for title in [
            "Private Browsing",
            "비밀번호 입력",
            "로그인",
            "니름 · 히스토리",
            "인증번호",
            "1Password",
        ]:
            self.assertFalse(g.eligible(dict(w, title=title)))
        for app in ["org.keepassxc.KeePassXC", "Bitwarden", "pinentry", "nirm", ""]:
            self.assertFalse(g.eligible(dict(w, app_id=app)))
        self.assertFalse(g.eligible({}))


if __name__ == "__main__":
    unittest.main()
