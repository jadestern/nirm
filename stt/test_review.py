"""Offscreen Qt only. Tests must never use the desktop clipboard or microphone."""

import json
import os
import unittest
from unittest.mock import patch
from tempfile import TemporaryDirectory
from pathlib import Path

from PySide6.QtCore import QProcess, Qt
from PySide6.QtTest import QTest
from PySide6.QtGui import QTextCursor
from PySide6.QtWidgets import QApplication

from .tray import VoiceTray


class ReviewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, QT_QPA_PLATFORM="offscreen"):
            cls.app = QApplication.instance() or QApplication([])
        if cls.app.platformName() != "offscreen":
            raise unittest.SkipTest("Requires offscreen clipboard")
        cls.app.setQuitOnLastWindowClosed(False)

    def setUp(self):
        self.enterContext(patch("stt.tray.focused_context", return_value="ctx"))
        folder = self.enterContext(TemporaryDirectory())
        self.enterContext(patch("stt.formatting.SPELLING", Path(folder) / "rules"))
        self.app.clipboard().setText("기존")
        with patch.object(QProcess, "start"), patch.object(VoiceTray, "show"):
            self.tray = VoiceTray()
        self.tray.loading = False
        self.tray.idle()
        self.tray.write = lambda **request: None
        self.tray.toggle_draft()
        self.addCleanup(self.tray.stop_dictation)
        self.addCleanup(self.tray.deleteLater)

    def dispatch(self, *events):
        worker = self.tray.worker
        with (
            patch.object(
                worker, "canReadLine", side_effect=[True] * len(events) + [False]
            ),
            patch.object(
                worker,
                "readLine",
                side_effect=[
                    json.dumps(dict(e, epoch=self.tray.epoch)).encode() for e in events
                ],
            ),
        ):
            self.tray.receive()

    def utterance(self, reason="silence", text="배포하지 마세요."):
        seq = self.tray.order.spoken + 1
        meta = dict(
            utterance=seq, start=(seq - 1) * 16000, end=seq * 16000, end_reason=reason
        )
        self.dispatch(
            dict(kind="speech", utterance=seq),
            dict(meta, kind="endpoint"),
            dict(meta, kind="final", text=text),
        )

    @patch("stt.tray.commit_text")
    def test_edit_and_explicit_copy_only(self, commit):
        self.utterance()
        self.tray.finish_draft()
        self.dispatch(dict(kind="stopped"))
        review = self.tray.review
        QTest.keyClick(review.editor, Qt.Key_Return)
        self.assertTrue(review.isVisible())
        self.assertEqual(self.app.clipboard().text(), "기존")
        review.editor.setPlainText("수정")
        review.reset.click()
        self.assertEqual(review.editor.toPlainText(), "배포하지 마세요.")
        review.editor.setPlainText("수정")
        review.copy.click()
        self.assertIsNone(self.tray.review)
        self.assertEqual(self.app.clipboard().text(), "수정")
        commit.assert_not_called()

    def test_cancel_discards_queued_events(self):
        self.utterance()
        self.tray.finish_draft()
        self.tray.stop_dictation()
        self.dispatch(dict(kind="stopped"))
        self.tray.finish_draft()
        self.assertIsNone(self.tray.review)
        self.assertFalse(self.tray.epoch)
        self.assertEqual(self.app.clipboard().text(), "기존")

    def test_partial_review_marks_gap_and_expiry_discards(self):
        self.utterance("limit")
        self.dispatch(dict(kind="error", code="incomplete"))
        review = self.tray.review
        self.assertIn("24초 경계", review.original)
        self.assertIn("2번째 구간", review.original)
        review.expiry.timeout.emit()
        self.assertIsNone(self.tray.review)
        self.assertEqual(self.app.clipboard().text(), "기존")

    def test_dictionary_save_apply_restore_and_reload(self):
        from tempfile import TemporaryDirectory
        from pathlib import Path
        from .review import Review

        with (
            TemporaryDirectory() as root,
            patch("stt.formatting.SPELLING", Path(root) / "rules"),
        ):
            original = "도커 컴포즈로 도커 확인. 새도커는 유지."
            r = Review(original)
            r.edit_rules.click()
            r.rules.setPlainText(
                "도커 => Docker\n도커 컴포즈 => Docker Compose\nDocker => 다른말"
            )
            r.save.click()
            expected = "Docker Compose로 Docker 확인. 새도커는 유지."
            self.assertEqual(r.editor.toPlainText(), expected)
            r.editor.undo()
            self.assertEqual(r.editor.toPlainText(), original)
            r.rules.setPlainText("잘못된 입력")
            r.save.click()
            self.assertIn("1행", r.feedback.text())
            other = Review(original)
            self.assertEqual(other.editor.toPlainText(), expected)
            other.reset.click()
            self.assertEqual(other.editor.toPlainText(), original)
            self.assertEqual(self.app.clipboard().text(), "기존")
            r.reject()
            other.reject()

    def test_list_edit_preserves_intro_and_undo(self):
        self.utterance()
        self.tray.finish_draft()
        self.dispatch(dict(kind="stopped"))
        r = self.tray.review
        source = "이번 주 할 일. 첫째, 로그 확인 둘째 테스트 실행 셋째 결과 공유"
        r.editor.setPlainText(source)
        r.number.click()
        self.assertEqual(
            r.editor.toPlainText(),
            "이번 주 할 일.\n1. 로그 확인\n2. 테스트 실행\n3. 결과 공유",
        )
        r.editor.undo()
        self.assertEqual(r.editor.toPlainText(), source)
        self.assertEqual(self.app.clipboard().text(), "기존")

    def test_only_ordered_lists(self):
        from .formatting import numbered_list

        self.assertEqual(numbered_list("첫 번째 사과 두번째 배"), "1. 사과\n2. 배")
        for source in (
            "첫째 아이",
            "첫째 가 셋째 나",
            "첫째 둘째 나",
            "첫째 가 둘째",
            "1. 그대로\n2. 유지",
        ):
            self.assertEqual(numbered_list(source), source)

    def test_clean_draft_in_one_undo_step(self):
        self.utterance()
        self.tray.finish_draft()
        self.dispatch(dict(kind="stopped"))
        r = self.tray.review
        before = "음, 이거 이거 확인하고 어 답장 부탁드려요.\n배포하지 말고 테스트만."
        r.editor.setPlainText(before)
        r.clean.click()
        self.assertEqual(
            r.editor.toPlainText(),
            "이거 확인하고 답장 부탁드려요.\n배포하지 말고 테스트만.",
        )
        r.editor.undo()
        self.assertEqual(r.editor.toPlainText(), before)
        self.assertEqual(self.app.clipboard().text(), "기존")

    def test_preserve_meaning_and_boundaries(self):
        from .formatting import clean_speech

        for src in (
            "아니 아니 금요일 네 시",
            "안 안 돼",
            "못 못 해",
            "3 3 2",
            "세 시 세 시",
            "빨리 빨리",
            "음악 언어 어제",
            "어음 발행 금지",
            "이거 이거라도",
            "이거\n이거",
            "어?",
            "음",
        ):
            self.assertEqual(clean_speech(src), src)
        self.assertEqual(clean_speech("어 음 제가 제가 제가 할게요."), "제가 할게요.")
        self.assertEqual(clean_speech("그거, 그거 맞아요."), "그거 맞아요.")

    def test_warning_blocks_draft_edits(self):
        from .review import Review

        for suffix in ("[24초 경계 확인]", "[2번째 구간부터 확인 필요]"):
            r = Review("어 이거 이거 " + suffix)
            r.clean.click()
            self.assertEqual(r.editor.toPlainText(), r.original)
            r.reject()

    def test_combined_edits_only_copy_on_confirmation(self):
        from .review import Review
        from .formatting import SPELLING

        SPELLING.write_text("도커 컴포즈 => Docker Compose", encoding="utf-8")
        raw = "첫째 음 도커 컴포즈로 실행 둘째 이거 이거 확인"
        r = Review(raw)
        r.show()
        r.number.click()
        r.clean.click()
        self.assertEqual(
            r.editor.toPlainText(), "1. Docker Compose로 실행\n2. 이거 확인"
        )
        self.assertEqual(self.app.clipboard().text(), "기존")
        r.copy.click()
        self.assertEqual(
            self.app.clipboard().text(), "1. Docker Compose로 실행\n2. 이거 확인"
        )

    def test_repeated_silent_toggles_return_to_idle_without_notifications(self):
        from .tray import Controls

        self.tray.stop_dictation()
        controls = Controls(self.tray)
        with patch.object(self.tray, "showMessage") as notify:
            for _ in range(4):
                controls.Toggle()
                controls.Toggle()
                controls.Toggle()  # Still waiting for the worker to finish.
                self.dispatch(dict(kind="stopped"))
                self.assertFalse(self.tray.epoch)
                self.assertIsNone(self.tray.review)
            notify.assert_not_called()

    def test_worker_error_without_text_still_notifies(self):
        with patch.object(self.tray, "showMessage") as notify:
            self.dispatch(dict(kind="error"))
            notify.assert_called_once_with("nirm", "인식을 중단했습니다.")

    def test_default_toggle_finishes_and_does_not_discard(self):
        from .tray import Controls

        self.tray.stop_dictation()
        sent = []
        self.tray.write = lambda **req: sent.append(req)
        controls = Controls(self.tray)
        controls.Toggle()
        self.assertTrue(sent[-1]["draft"])
        self.tray.toggle()
        controls.Toggle()
        self.assertEqual([r["op"] for r in sent], ["start", "finish"])
        self.tray.switch.trigger()
        self.assertEqual(sent[-1]["op"], "stop")
        self.tray.switch.trigger()
        self.assertFalse(sent[-1]["draft"])
        controls.Toggle()
        self.assertEqual(sent[-1]["op"], "stop")

    def start_direct(self, text="배포하지 마세요."):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance(text=text)
        self.tray.toggle()

    @patch("stt.tray.commit_text")
    def test_commit_and_review_then_reuse_correction(self, commit):
        from .formatting import SPELLING

        self.start_direct("오늘 도커 컴포즈로 실행")
        self.dispatch(dict(kind="stopped"))
        self.tray.open_review.trigger()
        review = self.tray.review
        commit.assert_called_once_with("ctx", review.editor.toPlainText())
        self.assertTrue(review.testAttribute(Qt.WA_ShowWithoutActivating))
        self.assertTrue(review.isVisible())
        review.editor.setPlainText("오늘 Docker Compose로 실행")
        with patch.object(review, "activateWindow") as activate:
            self.tray.toggle()
            activate.assert_not_called()
        self.assertIs(self.tray.review, review)
        review.copy.click()
        self.assertEqual(commit.call_count, 1)
        self.assertEqual(self.app.clipboard().text(), "오늘 Docker Compose로 실행")
        self.assertEqual(SPELLING.read_text(), "도커 컴포즈 => Docker Compose")
        self.tray.idle()
        self.start_direct("오늘 도커 컴포즈로 실행")
        self.dispatch(dict(kind="stopped"))
        commit.assert_called_with("ctx", "오늘 Docker Compose로 실행")
        self.tray.open_review.trigger()
        self.assertTrue(self.tray.review.can_replace())
        self.tray.toggle()
        self.assertIsNone(self.tray.review)
        self.assertTrue(self.tray.epoch)
        self.assertTrue(self.tray.direct)

    @patch("stt.tray.commit_text")
    def test_live_silence_then_tail_without_duplicates(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance(text="회의는 월요일 아니 화요일에")
        commit.assert_called_once_with("ctx", "회의는 화요일에")
        self.assertIsNone(self.tray.review)
        self.tray.toggle()
        self.utterance("finish", "오후 세 시, 아니 네 시에 봐요.")
        commit.assert_called_with("ctx", " 오후 네 시에 봐요")
        self.dispatch(dict(kind="stopped"))
        self.assertEqual(commit.call_count, 2)
        self.tray.open_review.trigger()
        self.assertEqual(
            self.tray.review.editor.toPlainText(), "회의는 화요일에\n오후 네 시에 봐요."
        )

    @patch("stt.tray.commit_text")
    def test_cross_segment_restatement_keeps_user_input(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance(text="회의는 월요일.")
        self.dispatch(dict(kind="settled", frames=47, utterance=1))
        self.utterance(text="아니 화요일에")
        self.utterance(text="볼까요?")
        self.tray.toggle()
        self.dispatch(dict(kind="stopped"))
        commit.assert_called_once_with("ctx", "회의는 월요일")
        self.assertIsNone(self.tray.review)
        self.tray.open_review.trigger()
        self.assertEqual(
            self.tray.review.editor.toPlainText(), "회의는 화요일에\n볼까요?"
        )
        self.assertFalse(self.tray.review.can_replace())

    def test_negation_and_ambiguous_edits_stay_verbatim(self):
        from .formatting import restate

        for text in (
            "배포하지 마세요",
            "월요일 아니면 화요일",
            "세 시 아니 월요일",
            "아니 그건 두세요",
        ):
            self.assertEqual(restate(text), text)

    @patch("stt.tray.commit_text")
    def test_unsafe_direct_results_wait_for_menu(self, commit):
        for reason in ("missing", "limit", "timeout", "empty"):
            self.tray.idle()
            self.tray.toggle()
            self.utterance(
                "limit" if reason == "limit" else "silence",
                "" if reason == "empty" else "확인",
            )
            if reason == "timeout":
                self.tray.limit.timeout.emit()
            else:
                self.tray.toggle()
            self.dispatch(dict(kind="error" if reason == "missing" else "stopped"))
            self.assertIsNone(self.tray.review)
            self.tray.open_review.trigger()
            self.assertTrue(self.tray.review.isVisible())
            self.assertFalse(self.tray.review.can_replace())
            self.tray.review.reject()
            self.assertEqual(commit.call_count, int(reason in ("missing", "timeout")))
            commit.reset_mock()

    @patch("stt.tray.commit_text", side_effect=OSError)
    def test_failed_commit_keeps_review(self, commit):
        self.start_direct()
        with patch.object(self.tray, "showMessage") as notify:
            self.dispatch(dict(kind="stopped"))
            notify.assert_called_once()
        commit.assert_called_once()
        self.assertIsNone(self.tray.review)
        self.tray.open_review.trigger()
        self.assertTrue(self.tray.review.isVisible())
        self.assertFalse(self.tray.review.can_replace())
        self.assertIn("실패", self.tray.review.heading.text())

    @patch("stt.tray.commit_text", side_effect=OSError)
    def test_quick_failure_stops_and_preserves_text(self, commit):
        self.tray.stop_dictation()
        self.tray.quick_or_cancel()
        self.utterance()
        commit.assert_called_once_with("ctx", "배포하지 마세요 ")
        self.assertFalse(self.tray.epoch)
        self.assertEqual(self.tray.review.editor.toPlainText(), "배포하지 마세요")
        self.assertEqual(self.app.clipboard().text(), "기존")

    @patch("stt.review.Review.show_passively", return_value=False)
    def test_review_without_layer_waits_for_click(self, _):
        self.utterance()
        self.tray.finish_draft()
        self.dispatch(dict(kind="stopped"))
        review = self.tray.review
        self.assertTrue(review.testAttribute(Qt.WA_ShowWithoutActivating))
        self.assertFalse(review.isVisible())
        self.assertTrue(self.tray.open_review.isEnabled())
        self.tray.open_review.trigger()
        self.assertTrue(review.isVisible())
        review.reject()
        self.assertFalse(self.tray.open_review.isEnabled())

    def test_draft_learns_on_copy_by_default(self):
        from .review import Review
        from .formatting import SPELLING

        raw = "오늘 도커 컴포즈로 실행"
        corrected = "오늘 Docker Compose로 실행"
        self.assertNotIn(
            "초안 수정 표기 자동 등록", [a.text() for a in self.tray.menu.actions()]
        )
        for action in ("discard", "expire", "decline", "copy"):
            self.tray.lines = [raw]
            self.tray.show_review()
            r = self.tray.review
            r.editor.setPlainText(corrected)
            self.assertTrue(r.learn.isVisible())
            self.assertTrue(r.learn.isChecked())
            self.assertFalse(SPELLING.exists())
            if action == "discard":
                r.reject()
            elif action == "expire":
                r.expiry.timeout.emit()
            else:
                if action == "decline":
                    r.learn.click()
                r.copy.click()
        self.assertEqual(SPELLING.read_text(), "도커 컴포즈 => Docker Compose")
        r = Review(raw)
        self.assertEqual(r.editor.toPlainText(), corrected)
        r.reject()

    def test_ambiguous_or_sensitive_edits_are_skipped(self):
        from .formatting import correction

        self.assertEqual(
            correction("엔진엑스에서 확인", "nginx에서 확인"), ("엔진엑스", "nginx")
        )
        for a, b in [
            ("배포하지 말고", "배포해"),
            ("이거 확인", "이거 user@example.org"),
            ("비밀 키", "sk-secret-123456789012345678901234567890"),
            ("코덱스 확인 후 도커", "Codex 확인 후 Docker"),
            ("코덱스 [24초 경계 확인]", "Codex [24초 경계 확인]"),
        ]:
            self.assertIsNone(correction(a, b))

    def test_explicit_term_detection(self):
        from .formatting import corrections

        self.assertEqual(
            corrections("회의에서 ‘PTS’를 확인.", "회의에서 ‘TTS’를 확인."),
            [("PTS", "TTS")],
        )
        self.assertEqual(
            corrections(
                "이건 AA에 대한 설명. 도커를 켜고 gIT로.",
                "이건 회의에 대한 설명. Docker를 켜고 Git로.",
            ),
            [("AA", "회의"), ("도커", "Docker"), ("gIT", "Git")],
        )
        self.assertEqual(
            corrections("PTS로 읽고 PTS를 확인", "TTS로 읽고 PTS를 확인"),
            [("PTS", "TTS")],
        )
        for old, new in [
            ("PTS와 PTS", "TTS와 STT"),
            ("PTS TTS", "TTS PTS"),
            ("PTS", "PTS TTS"),
            ("주문 100개", "주문 200개"),
            ("PTS [인식되지 않은 구간]", "TTS"),
            ("user@pts.com", "user@tts.com"),
            ("https://example/PTS", "https://example/TTS"),
            ("PTS", "x" * 31),
        ]:
            with self.subTest(old=old):
                self.assertEqual(corrections(old, new), [])

    @patch("stt.tray.commit_text")
    def test_register_latin_in_place_and_reuse(self, commit):
        from .formatting import SPELLING

        raw = "🎤 PTS로 읽고 PTS를 확인, XPTS는 유지."
        self.start_direct(raw)
        self.dispatch(dict(kind="stopped"))
        self.tray.open_review.trigger()
        r = self.tray.review
        self.assertFalse(r.register.isEnabled())
        r.editor.moveCursor(QTextCursor.Start)
        self.assertTrue(r.editor.find("P"))
        QTest.keyClicks(r.editor, "T")
        self.assertIn("PTS", r.pair.text())
        self.assertIn("남은 1곳", r.pair.text())
        selections = r.editor.extraSelections()
        self.assertEqual(selections[0].cursor.selectedText(), "TTS")
        self.assertFalse(r.learn.isVisible())
        self.assertFalse(SPELLING.exists())
        r.register.click()
        expected = "🎤 TTS로 읽고 TTS를 확인, XPTS는 유지."
        self.assertTrue(r.isVisible())
        self.assertEqual(r.editor.toPlainText(), expected)
        self.assertEqual(r.rules.toPlainText(), "PTS => TTS")
        self.assertEqual(SPELLING.read_text(), "PTS => TTS")
        self.assertFalse(r.register.isEnabled())
        self.assertEqual(self.app.clipboard().text(), "기존")
        commit.assert_called_once_with("ctx", raw[:-1])
        r.editor.undo()
        self.assertEqual(r.editor.toPlainText(), raw.replace("PTS", "TTS", 1))
        self.assertFalse(r.register.isEnabled())
        r.reset.click()
        self.assertEqual(r.editor.toPlainText(), raw)
        r.reject()
        self.tray.idle()
        self.start_direct(raw)
        self.dispatch(dict(kind="stopped"))
        self.tray.open_review.trigger()
        commit.assert_called_with("ctx", expected[:-1])
        self.assertEqual(self.tray.review.editor.toPlainText(), expected)

    def test_register_selected_only_and_keep_exclusions_while_editing(self):
        from .formatting import SPELLING
        from .review import Review

        r = Review("먼저 PTS로 읽고 도커 확인. PTS는 유지.")
        self.addCleanup(r.reject)
        r.show()
        r.editor.setPlainText("먼저 TTS로 읽고 Docker 확인. PTS는 유지.")
        self.assertEqual(r.choices.count(), 2)
        r.choices.item(1).setCheckState(Qt.Unchecked)
        r.choices.item(0).setCheckState(Qt.Unchecked)
        self.assertFalse(r.register.isEnabled())
        r.choices.item(0).setCheckState(Qt.Checked)
        r.editor.insertPlainText("오늘 ")
        self.assertEqual(r.choices.item(1).checkState(), Qt.Unchecked)
        r.register.click()
        self.assertEqual(SPELLING.read_text(), "PTS => TTS")
        self.assertEqual(
            r.editor.toPlainText(), "오늘 먼저 TTS로 읽고 Docker 확인. TTS는 유지."
        )
        r.editor.appendPlainText("추가")
        self.assertFalse(r.register.isEnabled())

    def test_latin_copy_does_not_register_and_conflicts_preserve_edits(self):
        from .formatting import SPELLING
        from .review import Review

        r = Review("PTS로 읽기")
        r.show()
        r.editor.setPlainText("TTS로 읽기")
        r.copy.click()
        self.assertFalse(SPELLING.exists())
        r = Review("PTS로 읽기")
        self.addCleanup(r.reject)
        r.show()
        r.editor.setPlainText("TTS로 읽기")
        r.rules.setPlainText("도커 => Docker")
        self.assertFalse(r.register.isEnabled())
        r.rules.clear()
        self.assertTrue(r.register.isEnabled())
        SPELLING.write_text("오류 => error")
        r.register.click()
        self.assertIn("외부", r.feedback.text())
        self.assertEqual(SPELLING.read_text(), "오류 => error")
        self.assertEqual(r.editor.toPlainText(), "TTS로 읽기")
        self.assertTrue(r.isVisible())

    def test_register_shortcut_and_followup_edit(self):
        from .formatting import SPELLING
        from .review import Review

        r = Review("PTS로 도커 확인")
        self.addCleanup(r.reject)
        r.show()
        r.activateWindow()
        self.app.processEvents()
        r.editor.setPlainText("TTS로 도커 확인")
        QTest.keyClick(r.editor, Qt.Key_S, Qt.ControlModifier)
        QTest.qWait(150)  # QPushButton shortcuts animate before releasing.
        self.assertEqual(SPELLING.read_text(), "PTS => TTS")
        r.editor.setPlainText("TTS로 Docker 확인")
        r.register.click()
        self.assertEqual(SPELLING.read_text(), "PTS => TTS\n도커 => Docker")
        self.assertFalse(r.learn.isVisible())
        self.assertEqual(self.app.clipboard().text(), "기존")

    def test_cleanup_and_dictionary_disclosures_preserve_text(self):
        from .review import Review

        r = Review("첫째 음 확인 둘째 실행")
        self.addCleanup(r.reject)
        r.show()
        self.assertFalse(r.number.isVisible())
        r.tools.click()
        self.assertTrue(r.number.isVisible())
        self.assertTrue(r.clean.isVisible())
        self.assertTrue(r.apply_rules.isVisible())
        r.edit_rules.click()
        self.assertTrue(r.rules.isVisible())
        self.assertFalse(r.number.isVisible())
        self.assertEqual(r.editor.toPlainText(), r.original)
        self.assertEqual(self.app.clipboard().text(), "기존")

    @patch("stt.tray.commit_text")
    def test_recent_ten_sentences_across_toggles_only_open_from_menu(self, commit):
        self.tray.stop_dictation()
        with (
            patch.object(self.tray, "showMessage") as notify,
            patch("stt.tray.Review") as dialog,
        ):
            for i in range(6):
                self.tray.toggle()
                self.assertFalse(self.tray.open_review.isEnabled())
                self.utterance(text=f"문장 {2 * i}. 문장 {2 * i + 1}.")
                self.tray.toggle()
                self.dispatch(dict(kind="stopped"))
                self.assertIsNone(self.tray.review)
                self.assertTrue(self.tray.open_review.isEnabled())
                self.assertTrue(self.tray.switch.isEnabled())
                self.assertIn("마이크 꺼짐", self.tray.toolTip())
            self.tray.toggle()
            self.tray.toggle()
            self.dispatch(dict(kind="stopped"))
            notify.assert_not_called()
            dialog.assert_not_called()
        self.assertEqual(commit.call_count, 6)
        self.assertIn("10/10", self.tray.open_review.text())
        self.tray.open_review.trigger()
        expected = "\n".join(f"문장 {i}." for i in range(2, 12))
        self.assertEqual(self.tray.review.editor.toPlainText(), expected)
        self.tray.review.copy.click()
        self.assertEqual(self.app.clipboard().text(), expected)
        self.assertEqual(commit.call_count, 6)
        self.tray.open_review.trigger()
        self.assertEqual(self.tray.review.editor.toPlainText(), expected)
        self.tray.review.reject()
        self.tray.clear_review.trigger()
        self.assertFalse(self.tray.open_review.isEnabled())
        self.assertFalse(self.tray.recent)

    @patch("stt.tray.commit_text")
    def test_history_batch_register_and_reload(self, commit):
        from .formatting import SPELLING

        self.tray.stop_dictation()
        for text in ("PTS로 읽어 줘.", "도커 컴포즈로 실행.", "PTS로 완료."):
            self.tray.toggle()
            self.utterance(text=text)
            self.tray.toggle()
            self.dispatch(dict(kind="stopped"))
        self.tray.open_review.trigger()
        r = self.tray.review
        r.editor.setPlainText("TTS로 읽어 줘.\nDocker Compose로 실행.\nPTS로 완료.")
        self.assertEqual(r.choices.count(), 2)
        r.register.click()
        self.assertEqual(
            SPELLING.read_text(), "PTS => TTS\n도커 컴포즈 => Docker Compose"
        )
        expected = "TTS로 읽어 줘.\nDocker Compose로 실행.\nTTS로 완료."
        self.assertEqual(r.editor.toPlainText(), expected)
        r.reject()
        self.tray.open_review.trigger()
        self.assertEqual(self.tray.review.editor.toPlainText(), expected)
        self.assertEqual(commit.call_count, 3)
        self.assertEqual(self.app.clipboard().text(), "기존")

    @patch("stt.tray.commit_text")
    @patch("stt.tray.monotonic")
    def test_history_expires_individually_and_clears_on_lock(self, now, commit):
        from .tray import Privacy

        self.tray.stop_dictation()
        for t in (1, 100):
            now.return_value = t
            self.tray.toggle()
            self.utterance(text=f"{t}번")
            self.tray.toggle()
            self.dispatch(dict(kind="stopped"))
        now.return_value = 601
        self.tray.review_expiry.timeout.emit()
        self.assertIn("1/10", self.tray.open_review.text())
        self.tray.open_review.trigger()
        self.assertEqual(self.tray.review.original, "100번")
        Privacy(self.tray).locked()
        self.assertIsNone(self.tray.review)
        self.assertFalse(self.tray.recent)
        self.assertFalse(self.tray.review_expiry.isActive())
        self.assertFalse(self.tray.open_review.isEnabled())

    @patch("stt.tray.commit_text")
    @patch("stt.review.Review.show_passively", return_value=False)
    def test_manual_history_without_layer_opens_with_one_click(self, layer, commit):
        self.start_direct("한 문장")
        self.dispatch(dict(kind="stopped"))
        layer.assert_not_called()
        self.tray.open_review.trigger()
        self.assertTrue(self.tray.review.isVisible())
        self.assertFalse(self.tray.open_review.isEnabled())

    @patch("stt.tray.commit_text")
    def test_history_keeps_good_rows_editable_after_partial_or_cancelled_input(
        self, commit
    ):
        from .formatting import SPELLING

        self.start_direct("PTS로 읽기.")
        self.dispatch(dict(kind="stopped"))
        self.tray.toggle()
        self.utterance("limit", "PTS로 확인.")
        self.tray.toggle()
        self.dispatch(dict(kind="stopped"))
        self.tray.toggle()
        self.tray.quick_or_cancel()
        self.tray.open_review.trigger()
        r = self.tray.review
        self.assertEqual(r.original, "PTS로 읽기.\nPTS로 확인. [24초 경계 확인]")
        r.editor.setPlainText(r.original.replace("PTS", "TTS", 1))
        r.register.click()
        self.assertEqual(SPELLING.read_text(), "PTS => TTS")
        self.assertEqual(
            r.editor.toPlainText(), "TTS로 읽기.\nPTS로 확인. [24초 경계 확인]"
        )

    @patch("stt.tray.commit_text")
    def test_live_caption_only_final_writes_and_stale_cannot_reappear(self, commit):
        self.tray.stop_dictation()
        sent = []
        self.tray.write = lambda **req: sent.append(req)
        self.tray.toggle()
        self.assertTrue(sent[0]["live"])
        self.dispatch(dict(kind="listening"), dict(kind="speech", utterance=1))
        caption = self.tray.caption
        self.assertTrue(caption.isVisible())
        self.assertTrue(caption.windowFlags() & Qt.WindowDoesNotAcceptFocus)
        self.assertTrue(caption.windowFlags() & Qt.WindowTransparentForInput)
        self.dispatch(dict(kind="level", rms=0.1))
        self.assertGreater(caption.levels[-1], 0)
        preview = dict(kind="preview", utterance=1)
        self.dispatch(
            dict(preview, end=8192, text="이거 확인"),
            dict(preview, end=16384, text="이거 확인해 주세요"),
            dict(preview, end=4096, text="늦은 결과"),
        )
        self.assertEqual(caption.stable, "이거 확인")
        self.assertEqual(caption.text, "이거 확인해 주세요")
        self.assertFalse(self.tray.order.pending)
        commit.assert_not_called()
        event = dict(utterance=1, start=0, end=18000, end_reason="silence")
        final = dict(event, kind="final", text="음, 이거 이거 확인해 주세요 .")
        self.dispatch(
            dict(event, kind="endpoint"),
            final,
            final,
            dict(preview, end=18000, text="늦은 결과"),
        )
        commit.assert_called_once_with("ctx", "이거 확인해 주세요")
        self.assertEqual(caption.text, "이거 확인해 주세요")
        self.assertEqual(self.app.clipboard().text(), "기존")
        self.tray.toggle()
        self.dispatch(dict(kind="stopped"))
        self.assertFalse(caption.isVisible())
        self.assertIsNone(self.tray.caption)
        self.assertIsNone(self.tray.review)
        self.tray.open_review.trigger()
        self.assertEqual(self.tray.review.editor.toPlainText(), "이거 확인해 주세요.")
        self.tray.review.reset.click()
        self.assertEqual(self.tray.review.editor.toPlainText(), final["text"])

    @patch("stt.tray.commit_text")
    def test_live_hold_joins_correction_and_preserves_negation(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance(text="회의는 월요일.")
        commit.assert_not_called()
        self.utterance(text="아니, 화요일로 잡아 줘.")
        commit.assert_called_once_with("ctx", "회의는 화요일로 잡아 줘")
        self.utterance(text="그리고.")
        self.assertEqual(commit.call_count, 1)
        self.utterance(text="12개는 절대 배포하지 마세요.")
        commit.assert_called_with("ctx", " 그리고 12개는 절대 배포하지 마세요")

    @patch("stt.tray.commit_text")
    def test_live_early_and_late_settle_and_finish(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        event = dict(utterance=1, start=0, end=16000, end_reason="silence")
        self.dispatch(
            dict(kind="speech", utterance=1),
            dict(event, kind="endpoint"),
            dict(kind="settled", frames=47, utterance=1),
            dict(event, kind="final", text="내일은 월요일."),
        )
        commit.assert_called_once_with("ctx", "내일은 월요일")
        self.utterance(text="다음 주 화요일.")
        self.dispatch(dict(kind="settled", frames=47, utterance=1))
        self.assertEqual(commit.call_count, 1)
        self.dispatch(
            dict(kind="settled", frames=47, utterance=2),
            dict(kind="settled", frames=47, utterance=2),
        )
        self.assertEqual(commit.call_count, 2)
        self.utterance(text="오후 세 시")
        self.assertEqual(commit.call_count, 2)
        self.tray.toggle()
        self.dispatch(dict(kind="stopped"))
        commit.assert_called_with("ctx", " 오후 세 시")
        self.assertEqual(commit.call_count, 3)

    @patch("stt.tray.commit_text")
    def test_live_cancel_and_failed_commit_never_retry(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.dispatch(dict(kind="listening"))
        self.utterance(text="그리고")
        self.tray.stop_dictation()
        self.assertIsNone(self.tray.caption)
        self.dispatch(dict(kind="settled", frames=47, utterance=1))
        commit.assert_not_called()
        self.tray.toggle()
        commit.side_effect = OSError
        self.utterance(text="첫 문장.")
        self.utterance(text="다음 문장.")
        self.tray.toggle()
        self.dispatch(dict(kind="stopped"))
        self.assertEqual(commit.call_count, 1)
        self.assertEqual(len(self.tray.recent), 2)

    def test_polish_retains_literals_repetition_and_negatives(self):
        from .formatting import polish, needs_more

        for text in (
            "안 안 돼",
            "절대 배포하지 마세요.",
            "정말 정말 좋아요!",
            "어음 발행",
            "3.14와 14:00",
            "“이거 이거”",
            "`이거 이거`",
            "https://example.com/어",
        ):
            self.assertEqual(polish(text), text)
        for text in (
            "회의는 월요일.",
            "오후 세 시",
            "그리고",
            "예를 들어서",
            "먼저 확인하고",
        ):
            self.assertTrue(needs_more(text))
        self.assertFalse(needs_more("지금 확인해 주세요."))

    @patch("stt.tray.commit_text")
    def test_live_internal_pause_does_not_type_until_boundary(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance("pause", "먼저 확인하고")
        self.dispatch(dict(kind="settled", utterance=1, frames=23))
        commit.assert_not_called()
        self.utterance("pause", "두 번째 항목도 정리해 줘.")
        commit.assert_not_called()
        self.dispatch(dict(kind="settled", utterance=2, frames=23))
        commit.assert_called_once_with("ctx", "먼저 확인하고 두 번째 항목도 정리해 줘")
        self.dispatch(dict(kind="settled", utterance=2, frames=47))
        self.assertEqual(commit.call_count, 1)

    @patch("stt.tray.commit_text")
    def test_live_failure_keeps_held_text_out_of_input(self, commit):
        self.tray.stop_dictation()
        self.tray.toggle()
        self.utterance(text="그런데")
        self.dispatch(dict(kind="error", code="incomplete"))
        commit.assert_not_called()
        self.assertIsNone(self.tray.caption)
        self.tray.open_review.trigger()
        self.assertIn("그런데", self.tray.review.original)
        self.assertIn("확인 필요", self.tray.review.original)

    @patch("stt.tray.commit_text")
    def test_short_speech_opt_in_skips_adaptive_hold(self, commit):
        self.tray.stop_dictation()
        self.tray.fast.setChecked(True)
        self.tray.toggle()
        self.utterance(text="월요일")
        commit.assert_called_once_with("ctx", "월요일")

    @patch("stt.caption.monotonic")
    def test_caption_motion_interrupt_and_sleep(self, clock):
        from .caption import Caption

        clock.return_value = 10.0
        c = Caption()
        self.addCleanup(c.deleteLater)
        c.reduced = False
        c.open()
        c.display("듣는 중", "👋 회의는", partial=True)
        clock.return_value = 10.1
        x = c.extent(10.1)
        self.assertTrue(0 < x < 1)
        c.listening()
        self.assertAlmostEqual(x, c.extent(10.1))
        clock.return_value = 11.0
        c.tick()
        self.assertFalse(c.animation.isActive())
        c.meter(0.15)
        self.assertTrue(c.animation.isActive())
        self.assertTrue(0 < c.bars(11.05)[-1] < 1)
        c.display("듣는 중", "👋 회의는", partial=True)
        c.display("듣는 중", "👋 회의는 화요일", partial=True)
        self.assertEqual(c.split, 6)
        c.display("입력 요청 완료", "👋 회의는 화요일", fade=True)
        c.hide()
        self.assertFalse(c.animation.isActive())
        self.assertFalse(c.fade.isActive())

    @patch.dict(os.environ, STT_REDUCED_MOTION="1")
    def test_static_caption(self):
        from .caption import Caption

        c = Caption()
        self.addCleanup(c.deleteLater)
        c.open()
        c.meter(0.1)
        c.display("정리 중", "오늘은 화요일")
        self.assertFalse(c.animation.isActive())
        self.assertEqual(c.extent(0), 1)
        self.assertFalse(c.grab().isNull())
        c.hide()

    def test_hangul_edits_and_spacing_require_explicit_registration(self):
        from .formatting import SPELLING, corrections
        from .review import Review

        r = Review("현재 무선 디버킹?\n으로.", recent_count=2)
        self.addCleanup(r.reject)
        r.show()
        r.editor.setPlainText("현재 무선 디버깅?\n으로.")
        self.assertEqual(r.candidate, ("디버킹", "디버깅"))
        self.assertFalse(r.learn.isVisible())
        self.assertFalse(SPELLING.exists())
        r.register.click()
        self.assertEqual(SPELLING.read_text(), "디버킹 => 디버깅")
        self.assertEqual(
            corrections("현재 무선디버깅?", "현재 무선 디버깅?"),
            [("무선디버깅", "무선 디버깅")],
        )
        self.assertEqual(
            corrections("현재 무선 디버깅?", "현재 무선 디버깅?\n으로."), []
        )

    def test_explicit_edits_are_script_independent(self):
        from .formatting import corrections

        for a, b in [
            ("線", "선"),
            ("無線", "无线"),
            ("Αθήνα", "Athens"),
            ("подкаст", "Podcast"),
            ("Web App", "WebApp"),
            ("C++", "C#"),
            ("지피UI", "GPUI"),
            ("cafe", "café"),
        ]:
            self.assertEqual(
                corrections("앞 " + a + " 뒤.", "앞 " + b + " 뒤."), [(a, b)]
            )
        for a, b in [
            ("A", "A B"),
            ("이름", ""),
            ("example@host.kr", "abc@host.kr"),
            ("월 10일", "월 11일"),
        ]:
            self.assertEqual(corrections(a, b), [])

    def test_sentence_stops_only_removed_for_input(self):
        from .formatting import for_input

        self.assertEqual(
            for_input("안녕. v2.3.1에서 3.14를 써. 괜찮아? 네!"),
            "안녕 v2.3.1에서 3.14를 써 괜찮아? 네!",
        )
        self.assertEqual(for_input("음... 좋아。"), "음... 좋아")
