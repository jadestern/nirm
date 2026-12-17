import unittest
from unittest.mock import patch

from agent_control import target_window, run, validate, observed
from voice_actions import parse, metric
from nested import Cancelled
from vision import locate


class GeneralActions(unittest.TestCase):
    def test_app_and_id_selection(self):
        rows = [
            dict(app_id=app, id=k, width=280, height=300, x=k * 280, focused=k == 2)
            for k, app in enumerate(["terminal", "org.test.NewApp", "terminal"], 1)
        ]
        status = {"windows": rows}
        self.assertEqual(target_window(status, "unique", "newapp")["id"], 2)
        self.assertEqual(target_window(status, "middle")["id"], 2)
        self.assertEqual(target_window(status, 3)["id"], 3)
        with self.assertRaises(Cancelled):
            target_window(status, "unique", "terminal")
        with self.assertRaises(Cancelled):
            target_window(status, 2, "terminal")

    def test_incomplete_or_ambiguous_input_is_rejected(self):
        for action in (
            dict(do="click", targte="left"),
            dict(do="key"),
            dict(do="click", at=[3, 2], label="Send"),
            dict(do="drag", to=[1]),
            dict(do="text", text="abc\n"),
            dict(do="scroll", dy=200),
            dict(do="close"),
        ):
            with self.assertRaises(Cancelled):
                validate(action)

    def test_restore_waits_for_client_commit(self):
        window = dict(id=7, fullscreen=False, maximized=False, focused=True, ready=False)
        status = {"windows": [window]}
        self.assertFalse(observed({}, status, window, {"do": "restore"}, {}))
        window["ready"] = True
        self.assertTrue(observed({}, status, window, {"do": "restore"}, {}))

    def test_voice_composition(self):
        for words, op in [
            ("현재 창 전체 화면", "fullscreen"),
            ("풀스크린 해제", "unfullscreen"),
            ("2번 창 최대화", "maximize"),
            ("오른쪽 창 복원", "restore"),
            ("현재 창 왼쪽으로 옮겨", "left"),
            ("현재 창 넓혀 줘", "grow"),
            ("왼쪽 창 더블 클릭", "double"),
            ("아래로 스크롤", "scroll"),
            ("왼쪽 창 Continue 버튼 클릭", "click"),
            ("터미널 실행", "launch"),
            ("현재 창 닫기 확인", "close"),
            ("엔터 키 눌러", "key"),
            ("단축키 컨트롤 에이", "key"),
            ("좌표 10,20에서 50,80까지 드래그", "drag"),
        ]:
            self.assertEqual((parse(words) or {}).get("do"), op, words)
        self.assertIsNone(parse("현재 창 닫아"))
        self.assertIsNone(parse("전체화면 하지 마"))
        self.assertEqual(parse("입력 안녕하세요 NIRM")["text"], "안녕하세요 NIRM")
        self.assertEqual(metric(parse("왼쪽 창 Continue 버튼 클릭")), "click-left")

    @patch("vision.words")
    def test_ocr_requires_a_unique_confident_match(self, words):
        item = ((0, 1), "Continue", [10, 20, 200, 40], 95)
        words.return_value = [item]
        self.assertEqual(locate(b"", "continue"), [110, 40])
        for result in ([item, item], [], [item[:-1] + (10,)]):
            words.return_value = result
            with self.assertRaises(Cancelled):
                locate(b"", "Continue")

    @patch("agent_control.focused")
    @patch("agent_control.request")
    def test_plan_stops_on_user_input(self, request, focused):
        start = {"guard": {"session": 7, "revision": 1}, "windows": [], "human_input": 1}
        focused.side_effect = [("sock", start), ("sock", dict(start, human_input=2))]
        with patch("agent_control.show"), self.assertRaises(Cancelled):
            run([{"do": "focus"}, {"do": "key", "keys": "enter"}])
        request.assert_not_called()
