from copy import deepcopy
import os
import tempfile
import unittest
from unittest.mock import patch

import agent_voice as agent
from nested import Cancelled


def split():
    windows = [dict(app_id=agent.GHOSTTY, id=i+3, x=i*512, y=0, width=512,
                    height=750, focused=bool(i)) for i in range(2)]
    return "session.sock", dict(guard=dict(session=7, revision=10), windows=windows[::-1])


class Commands(unittest.TestCase):
    def test_only_complete_commands(self):
        for text in ("왼쪽 Ghostty로 옮겨", "왼쪽 고스티로 옮겨 줘.", "왼쪽 창으로 옮겨",
                     "왼쪽 터미널로 이동해 주세요.", "왼쪽으로 이동"):
            self.assertEqual(agent.intent(text), "focus-left", text)
        for text in ("오른쪽으로 이동", "오른쪽 Ghostty로 옮겨", "오른쪽 창으로 이동해 줘"):
            self.assertEqual(agent.intent(text), "focus-right", text)
        for text in ("", "터미널", "오른쪽에서 왼쪽으로 이동", "왼쪽 창 닫아", "왼쪽으로 이동하지 마",
                     "먼저 왼쪽으로 이동", "왼쪽으로 이동. 그 다음 엔터", "왼쪽으로 이동; exit"):
            self.assertEqual(agent.intent(text), "unknown", text)

    @patch("agent_voice.request")
    @patch("agent_voice.focused")
    def test_right_focus_uses_position_and_not_array_order(self, focused, request):
        before = split()
        for w in before[1]["windows"]:
            w["focused"] = w["x"] == 0
        focused.side_effect = [before, split()]
        agent.execute(before, agent.intent("오른쪽으로 이동"))
        request.assert_called_once_with(before[0], "focus", id=4, guard=before[1]["guard"])

    @patch("agent_voice.request")
    @patch("agent_voice.focused")
    def test_focus_then_observe_actual_result(self, focused, request):
        session = split()
        after = deepcopy(session)
        after[1]["guard"]["revision"] += 1
        for window in after[1]["windows"]:
            window["focused"] = window["x"] == 0
        focused.side_effect = [session, after, after]
        agent.execute(session, "focus-left")
        agent.execute(after, "focus-left")
        request.assert_called_once_with(session[0], "focus", id=3, guard=session[1]["guard"])

    @patch("agent_voice.request")
    @patch("agent_voice.focused")
    def test_reject_failed_or_resized_result(self, focused, request):
        for resized in (True, False):
            before, after = split(), split()
            if resized:
                after[1]["windows"][0].update(width=511, focused=False)
                after[1]["windows"][1]["focused"] = True
            focused.side_effect = [before, after]
            with self.assertRaisesRegex(Cancelled, "결과"):
                agent.execute(before, "focus-left")

    @patch("agent_voice.request")
    @patch("agent_voice.focused")
    def test_no_action_after_intervention_or_lost_target(self, focused, request):
        clicked, closed, restarted, other = split(), split(), split(), split()
        clicked[1]["guard"]["revision"] += 1
        closed[1]["windows"].pop()
        restarted[1]["guard"]["session"] += 1
        other[1]["windows"][1]["app_id"] = "other"
        for session in (None, clicked, closed, restarted, other):
            focused.return_value = session
            with self.assertRaises(Cancelled):
                agent.execute(split(), "focus-left")
        request.assert_not_called()

    @patch("agent_voice.notify")
    @patch("agent_voice.recognize")
    @patch("agent_voice.stop_dictation")
    @patch("agent_voice.focused")
    def test_only_confirmed_outside_focus_returns_to_tray(self, focused, stop, recognize, notify):
        with tempfile.TemporaryDirectory() as runtime, patch.dict(os.environ, XDG_RUNTIME_DIR=runtime, XDG_STATE_HOME=runtime):
            focused.return_value = None
            self.assertEqual(agent.main(), agent.OUTSIDE)
            stop.assert_not_called()
            recognize.assert_not_called()
            focused.return_value = split()
            recognize.return_value = "unknown"
            self.assertEqual(agent.main(), 1)
            stop.assert_called_once()
            recognize.assert_called_once()
            focused.side_effect = Cancelled()
            self.assertEqual(agent.main(), 1)
