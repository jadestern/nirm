import importlib.util
import os
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "archive", Path(__file__).resolve().parents[1] / "src/archive.py"
)
a = importlib.util.module_from_spec(spec)
spec.loader.exec_module(a)


class Archive(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "private"
        self.db = a.connect(self.root)
        self.addCleanup(self.db.close)

    def test_boundaries(self):
        for kind, id, days in [
            ("stt", "", 30),
            ("stt", "", 29),
            ("failed", "", 7),
            ("ai", "a", 180),
            ("ai", "b", 181),
            ("ai", "b", 2),
            ("stt", "", 45),
        ]:
            a.insert(self.db, (kind, id, "말", "결과"), (200 - days) * a.DAY)
        self.db.execute("UPDATE items SET star=1 WHERE id=7")
        a.purge(self.db, 200 * a.DAY)
        self.assertEqual([r["id"] for r in a.rows(self.db, 0, "")], [6, 2, 7, 5])
        self.assertEqual(len(list(a.rows(self.db, 3, ""))), 1)
        self.assertEqual(len(list(a.rows(self.db, 1, ""))), 2)
        self.assertEqual(os.stat(self.root).st_mode & 0o777, 0o700)
        self.assertEqual(os.stat(self.root / "history.sqlite").st_mode & 0o777, 0o600)

    def test_distinct(self):
        for n in range(2):
            a.insert(self.db, ("stt", "", "원문", "니름 도커"), n)
            for _ in range(3):
                self.db.execute("UPDATE items SET edited='니름 Docker'")
            r = next(a.rows(self.db, 2, "docker"))
            self.assertEqual(
                a.corrections(self.db, r), ("도커", "Docker") if n else None
            )
            self.assertEqual(r["original"], "원문")
        self.assertFalse(list(a.rows(self.db, 0, "%")))

    def test_crash_recovery_and_read_receipts(self):
        import subprocess
        import sys

        def start():
            child = subprocess.Popen(
                [sys.executable, "-I", a.__file__, "journal"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
                env={**os.environ, "XDG_STATE_HOME": str(self.root)},
            )
            self.addCleanup(child.stdout.close)
            self.addCleanup(child.stdin.close)
            self.addCleanup(child.wait)
            self.addCleanup(child.kill)
            return child

        def request(*args):
            import json

            print(json.dumps(args), file=child.stdin, flush=True)
            return json.loads(child.stdout.readline())

        child = start()
        request("focus", "t")
        request("model", "t", "Codex")
        x, y, z = [request("add", "t", q, "Codex") for q in ["첫째", "둘째", "셋째"]]
        self.assertFalse(request("claim", y))
        self.assertTrue(request("claim", x))
        self.assertFalse(request("claim", x))
        self.assertTrue(request("finish", x, "ai", "완료", "요약"))
        self.assertFalse(request("finish", x, "ai", "중복", ""))
        self.assertTrue(request("claim", y))
        request("progress", y, "승인 대기 · 활동 3건")
        child.kill()
        child.wait()
        child = start()
        active, chats = request("recover")
        self.assertEqual(active, "t")
        self.assertEqual(chats["t"]["model"], "Codex")
        self.assertEqual(chats["t"]["turns"], [["첫째", "완료", "요약"]])
        self.assertEqual(chats["t"]["queue"], [[z, "셋째", "Codex"]])
        self.assertIn("승인 대기", chats["t"]["inbox"][1][2])
        self.assertFalse(request("claim", y))
        self.assertFalse(request("claim", x))
        request("read", x)
        self.assertTrue(request("claim", z))
        request("finish", z, "ai", "새 답변", "")
        self.assertEqual([r[0] for r in request("recover")[1]["t"]["inbox"]], [y, z])
        self.assertEqual(len(request("recover")[1]["t"]["turns"]), 2)

    def test_cancel_delete_and_legacy_context(self):
        a.insert(self.db, ("ai", "old", "과거", "답변"), 1)

        def run(*args):
            return a.journal(self.db, args, 2)

        self.assertEqual(run("recover")[0], "old")
        first = run("add", "old", "취소", "Codex")
        second = run("add", "new", "독립", "Claude")
        self.assertTrue(run("claim", first))
        self.assertTrue(run("claim", second))
        run("cancel", "old")
        self.assertFalse(run("claim", first))
        run("finish", second, "ai", "결과", "")
        self.db.execute("DELETE FROM items WHERE thread='new'")
        self.db.commit()
        self.assertNotIn("new", run("recover")[1])

    def test_ui(self):
        if os.environ.get("QT_QPA_PLATFORM") != "offscreen":
            self.skipTest("requires offscreen")
        from PySide6.QtCore import QTimer
        from PySide6.QtWidgets import QApplication, QTabBar

        a.insert(self.db, ("stt", "", "원문", "결과"), 0)
        app = QApplication.instance() or QApplication([])

        def check():
            win = app.topLevelWidgets()[0]
            tabs = win.findChild(QTabBar)
            self.tabs = tabs.count()
            for i in range(self.tabs):
                tabs.setCurrentIndex(i)
            app.quit()

        QTimer.singleShot(100, check)
        a.window(self.db, {})
        self.assertEqual(self.tabs, 4)


if __name__ == "__main__":
    unittest.main()
