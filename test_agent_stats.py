import os
import tempfile
import unittest
from contextlib import closing
from unittest.mock import patch

import agent_stats
import agent_voice


class Stats(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        env = patch.dict(os.environ, XDG_STATE_HOME=tmp.name, NIRM_TOGGLE_START="")
        env.start()
        self.addCleanup(env.stop)

    def test_nonoverlapping_stages_and_persistent_report(self):
        with patch("agent_stats.time.monotonic", side_effect=[0, 0.1, 2.8, 4, 4.015]):
            turn = agent_stats.Turn()
            turn.mark("listen")
            turn.mark("recognize")
            turn.mark("action")
            turn.command = "focus-right"
            self.assertAlmostEqual(turn.finish("success"), 4.015)
        agent_stats.Turn().finish("cancelled")
        report = agent_stats.report()
        self.assertIn("전체 2건", report)
        self.assertIn("조작 및 재조회  15.0 / 15.0", report)
        self.assertIn("focus-right", report)

    @patch("agent_voice.notify")
    @patch("agent_voice.focused")
    def test_outside_is_excluded_and_cancellation_has_no_text(self, focused, notify):
        focused.return_value = None
        self.assertEqual(agent_voice.main(), agent_voice.OUTSIDE)
        focused.side_effect = agent_voice.Cancelled("private details")
        self.assertEqual(agent_voice.main(), 1)
        with closing(agent_stats.connect()) as db:
            rows = db.execute("SELECT * FROM turns").fetchall()
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["outcome"], "cancelled")
            self.assertNotIn("private", str(tuple(rows[0])))

    def test_original_and_raw_audio_survive_review_and_restart(self):
        payload = bytes(range(256)) * 125
        for outcome in ("success", "unknown", "cancelled"):
            turn = agent_stats.Turn()
            turn.pcm.extend(payload)
            turn.preview = "중간"
            turn.transcript = "왼쪽으로 이 동."
            turn.finish(outcome)
        for row in agent_stats.history():
            self.assertEqual(agent_stats.recording(row["id"]), payload)
            self.assertEqual(row["seconds"], 1)
            agent_stats.review(row["id"], "왼쪽으로 이동")
        self.assertEqual(len(agent_stats.history("이 동", "corrected")), 3)
        self.assertEqual(len(agent_stats.history("이동", "unknown")), 1)
        self.assertEqual(len(agent_stats.history(group="pending")), 0)
        self.assertIn("3회  왼쪽으로 이 동. → 왼쪽으로 이동", agent_stats.report())
        agent_stats.review(1)
        self.assertEqual(agent_stats.summary()["corrected"], 2)
        agent_stats.forget(1)
        self.assertEqual(len(agent_stats.history()), 3)
        with self.assertRaises(ValueError):
            agent_stats.recording(1)

    def test_partial_and_no_text_are_not_final_transcripts(self):
        turn = agent_stats.Turn()
        turn.preview = "저장되던 중"
        turn.pcm.extend(b"\x00\x01")
        turn.finish("cancelled")
        self.assertTrue(agent_stats.history()[0]["partial"])
        turn = agent_stats.Turn()
        turn.pcm.extend(b"\x00\x01")
        turn.finish("timeout")
        self.assertEqual(agent_stats.history()[0]["transcript"], "")
        self.assertEqual(agent_stats.recording(2), b"\x00\x01")

    def test_original_timings_are_not_replaced(self):
        import sqlite3
        from pathlib import Path

        path = Path(os.environ["XDG_STATE_HOME"]) / "nirm" / "commands.sqlite3"
        path.parent.mkdir()
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("""CREATE TABLE turns(id INTEGER PRIMARY KEY,created TEXT DEFAULT CURRENT_TIMESTAMP,
                        command TEXT,outcome TEXT,total_ms REAL,setup_ms REAL,listen_ms REAL,
                        recognize_ms REAL,action_ms REAL)""")
            db.execute(
                "INSERT INTO turns(command,outcome,total_ms,action_ms) VALUES('unknown','unknown',4200,0)"
            )
        agent_stats.Turn().finish("busy")
        previous = agent_stats.history()[-1]
        self.assertEqual(previous["total_ms"], 4200)
        self.assertIsNone(previous["transcript"])
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
