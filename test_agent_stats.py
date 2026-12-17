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
        with patch("agent_stats.time.monotonic", side_effect=[0, .1, 2.8, 4, 4.015]):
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
