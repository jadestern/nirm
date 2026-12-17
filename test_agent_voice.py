from copy import deepcopy
import os
import tempfile
import unittest
from unittest.mock import patch

import agent_voice as agent
from agent_control import GHOSTTY, perform
from voice_actions import parse, metric
from nested import Cancelled


def intent(text):
    action = parse(text)
    return metric(action) if action else "unknown"


def split():
    windows = [
        dict(app_id=GHOSTTY, id=i + 3, x=i * 512, y=0, width=512, height=750, focused=bool(i))
        for i in range(2)
    ]
    return "session.sock", dict(guard=dict(session=7, revision=10), windows=windows[::-1])


class Commands(unittest.TestCase):
    def test_only_complete_commands(self):
        for text in (
            "왼쪽 Ghostty로 옮겨",
            "왼쪽 고스티로 옮겨 줘.",
            "왼쪽 창으로 옮겨",
            "왼쪽 터미널로 이동해 주세요.",
            "왼쪽으로 이동",
        ):
            self.assertEqual(intent(text), "focus-left", text)
        for text in ("오른쪽으로 이동", "오른쪽 Ghostty로 옮겨", "오른쪽 창으로 이동해 줘"):
            self.assertEqual(intent(text), "focus-right", text)
        for text in (
            "",
            "터미널",
            "오른쪽에서 왼쪽으로 이동",
            "왼쪽 창 닫아",
            "왼쪽으로 이동하지 마",
            "먼저 왼쪽으로 이동",
            "왼쪽으로 이동. 그 다음 엔터",
            "왼쪽으로 이동; exit",
        ):
            self.assertEqual(intent(text), "unknown", text)

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_open_history_reuses_existing_window(self, focused, request):
        action = parse("음성 기록 열어 줘.")
        self.assertEqual(action, dict(do="launch", app="history"))
        self.assertEqual(parse("기록 열어"), action)
        session = split()
        session[1]["windows"][0]["app_id"] = "dev.nirm.History"
        focused.return_value = session
        self.assertEqual(perform(session, action)[1]["outcome"], "noop")
        request.assert_not_called()

    def test_click_needs_explicit_window_and_one_action(self):
        for text in (
            "오른쪽 Ghostty 클릭",
            "오른쪽 고스티 클릭해 줘",
            "오른쪽 창을 클릭.",
            "오른쪽 터미널 한 번 클릭",
        ):
            self.assertEqual(intent(text), "click-right")
        self.assertEqual(intent("왼쪽 창 클릭"), "click-left")
        for text in (
            "오른쪽 클릭",
            "왼쪽 창 클릭하지 마",
            "왼쪽 창 클릭 후 오른쪽 창 클릭",
            "오른쪽 창 두 번 클릭",
        ):
            self.assertEqual(intent(text), "unknown")

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_click_already_focused_window_once_and_verify_center(self, focused, request):
        focused.return_value = split()
        request.return_value = dict(id=4, x=768, y=375)
        perform(split(), parse("오른쪽 창 클릭"))
        request.assert_called_once_with("session.sock", "click", id=4, guard=split()[1]["guard"])
        request.return_value["x"] = 0
        with self.assertRaisesRegex(Cancelled, "클릭 지점"):
            perform(split(), parse("오른쪽 창 클릭"))

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_right_focus_uses_position_and_not_array_order(self, focused, request):
        before = split()
        for w in before[1]["windows"]:
            w["focused"] = w["x"] == 0
        focused.side_effect = [before, split()]
        perform(before, parse("오른쪽으로 이동"))
        request.assert_called_once_with(before[0], "focus", id=4, guard=before[1]["guard"])

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_focus_then_observe_actual_result(self, focused, request):
        session = split()
        after = deepcopy(session)
        after[1]["guard"]["revision"] += 1
        for window in after[1]["windows"]:
            window["focused"] = window["x"] == 0
        focused.side_effect = [session, after, after]
        perform(session, parse("왼쪽으로 이동"))
        perform(after, parse("왼쪽으로 이동"))
        request.assert_called_once_with(session[0], "focus", id=3, guard=session[1]["guard"])

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_reject_failed_or_resized_result(self, focused, request):
        for resized in (True, False):
            before, after = split(), split()
            if resized:
                after[1]["windows"][0].update(width=511, focused=False)
                after[1]["windows"][1]["focused"] = True
            focused.side_effect = [before, after]
            with (
                patch("agent_control.time.monotonic", side_effect=[0, 3]),
                self.assertRaisesRegex(Cancelled, "결과"),
            ):
                perform(before, parse("왼쪽으로 이동"))

    @patch("agent_control.request")
    @patch("agent_control.focused")
    def test_no_action_after_intervention_or_lost_target(self, focused, request):
        clicked, closed, restarted, other = split(), split(), split(), split()
        clicked[1]["guard"]["revision"] += 1
        closed[1]["windows"].pop()
        restarted[1]["guard"]["session"] += 1
        other[1]["windows"][1]["app_id"] = "other"
        for session in (None, clicked, closed, restarted, other):
            focused.return_value = session
            with self.assertRaises(Cancelled):
                perform(split(), parse("왼쪽으로 이동"))
        request.assert_not_called()

    @patch("agent_voice.notify")
    @patch("agent_voice.recognize")
    @patch("agent_voice.stop_dictation")
    @patch("agent_voice.focused")
    def test_only_confirmed_outside_focus_returns_to_tray(self, focused, stop, recognize, notify):
        with (
            tempfile.TemporaryDirectory() as runtime,
            patch.dict(os.environ, XDG_RUNTIME_DIR=runtime, XDG_STATE_HOME=runtime),
        ):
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
