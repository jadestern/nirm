"""Tray-only dictation. System Qt frontend, isolated CPU worker."""

from collections import deque
from hashlib import sha256
import json
import re
from pathlib import Path
import sys
from time import monotonic
import unicodedata

from PySide6.QtCore import (
    QTimer,
    QProcess,
    QProcessEnvironment,
    Qt,
    QLockFile,
    QStandardPaths,
    QObject,
    Slot,
    SLOT,
    ClassInfo,
    QSaveFile,
    QIODevice,
)
from PySide6.QtDBus import QDBusConnection
from PySide6.QtGui import QColor, QIcon, QPainter, QPen, QPixmap
from PySide6.QtWidgets import (
    QApplication,
    QMenu,
    QSystemTrayIcon,
    QInputDialog,
    QMessageBox,
)


from . import formatting
from .input_method import commit_text, focused_context
from .review import Review
from .caption import Caption

ROOT = Path(__file__).resolve().parent.parent
APP_NAME = "nirm"
BUS_NAME = "dev.stt.Dictation"
PHRASES = ROOT / "config/phrases.local.json"


@ClassInfo(**{"D-Bus Interface": BUS_NAME})
class Controls(QObject):
    @Slot(result=str)
    def State(self):
        return self.parent().toolTip()

    @Slot()
    def Stop(self):
        self.parent().stop_dictation()

    @Slot()
    def Toggle(self):
        tray = self.parent()
        if tray.loading:
            tray.start_listening = not tray.start_listening
        else:
            tray.toggle()


class Privacy(QObject):
    """Discard pending text when the desktop announces a lock or suspend."""

    def __init__(self, tray):
        super().__init__(tray)
        QDBusConnection.sessionBus().connect(
            "org.freedesktop.ScreenSaver",
            "",
            "org.freedesktop.ScreenSaver",
            "ActiveChanged",
            self,
            SLOT("active(bool)"),
        )
        system = QDBusConnection.systemBus()
        system.connect(
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            self,
            SLOT("active(bool)"),
        )
        system.connect(
            "org.freedesktop.login1",
            "",
            "org.freedesktop.login1.Session",
            "Lock",
            self,
            SLOT("locked()"),
        )

    @Slot(bool)
    def active(self, value):
        if value:
            self.locked()

    @Slot()
    def locked(self):
        self.parent().stop_dictation()


def single_line(text):
    clean = " ".join(text.split())
    return "".join(
        c for c in clean if c == "\u200d" or not unicodedata.category(c).startswith("C")
    )


def microphone(color, muted=False):
    pix = QPixmap(64, 64)
    pix.fill(Qt.transparent)
    p = QPainter(pix)
    p.setRenderHint(QPainter.Antialiasing)
    ink = QColor(color)
    p.setPen(Qt.NoPen)
    p.setBrush(ink)
    p.drawRoundedRect(22, 4, 20, 34, 10, 10)
    p.setBrush(Qt.NoBrush)
    p.setPen(QPen(ink, 5, Qt.SolidLine, Qt.RoundCap))
    p.drawArc(13, 9, 38, 38, 180 * 16, 180 * 16)
    p.drawLine(32, 47, 32, 57)
    p.drawLine(22, 58, 42, 58)
    if muted:
        p.setCompositionMode(QPainter.CompositionMode_Clear)
        p.setPen(QPen(ink, 12))
        p.drawLine(8, 6, 56, 54)
        p.setCompositionMode(QPainter.CompositionMode_SourceOver)
        p.setPen(QPen(ink, 5, Qt.SolidLine, Qt.RoundCap))
        p.drawLine(8, 6, 56, 54)
    p.end()
    return QIcon(pix)


class TranscriptOrder:
    """Check one continuous session before anything can reach the clipboard."""

    def __init__(self, *, draft=False):
        self.reasons = (
            ("silence", "limit", "pause", "finish") if draft else ("silence",)
        )
        self.spoken = self.ended = self.last_end = 0
        self.pending = deque()
        self.delivered = {}

    def accept(self, event):
        kind, seq = event["kind"], event["utterance"]
        if type(seq) is not int:
            raise ValueError
        if kind == "speech":
            if self.spoken != self.ended or seq != self.spoken + 1:
                raise ValueError
            self.spoken = seq
            return False

        start, end, reason = event["start"], event["end"], event["end_reason"]
        if type(start) is not int or type(end) is not int:
            raise ValueError
        key = (seq, start, end, reason)
        if kind == "endpoint":
            if (
                seq != self.spoken
                or seq != self.ended + 1
                or start < self.last_end
                or not 0 < end - start <= 384000
                or len(self.pending) >= 4
                or reason not in self.reasons
            ):
                raise ValueError
            self.ended, self.last_end = seq, end
            self.pending.append(key)
            return False

        if kind != "final" or not isinstance(event["text"], str):
            raise ValueError
        # Do not retain the transcript for the lifetime of a listening session.
        signature = (key, sha256(event["text"].encode()).digest())
        if self.delivered.get(seq) == signature:
            return False
        if not self.pending or self.pending[0] != key:
            raise ValueError
        self.pending.popleft()
        self.delivered[seq] = signature
        return True


class VoiceTray(QSystemTrayIcon):
    def __init__(self):
        super().__init__()
        self.caption = None
        self.held = None
        self.direct = False
        self.epoch = self.serial = 0
        self.order = self.lines = self.review = None
        self.finishing = False
        self.recent = deque(maxlen=10)
        self.review_expiry = QTimer(self, singleShot=True)
        self.review_expiry.timeout.connect(self.refresh_history)
        self.warning = QTimer(self, singleShot=True)
        self.warning.timeout.connect(
            lambda: self.showMessage(APP_NAME, "30초 뒤 초안을 마무리합니다.")
        )
        self.limit = QTimer(self, singleShot=True)
        self.limit.timeout.connect(self.review_timeout)
        self.closing = False
        self.loading = True
        self.start_listening = "--listen" in sys.argv
        self.menu = QMenu()
        self.open_review = self.menu.addAction("최근 받아쓰기 검토", self.show_pending)
        self.clear_review = self.menu.addAction(
            "최근 받아쓰기 지우기", self.clear_history
        )
        self.refresh_history()
        self.menu.addSeparator()
        self.draft_action = self.menu.addAction("초안 시작", self.toggle_draft)
        self.draft_action.setEnabled(False)
        self.switch = self.menu.addAction("준비 중…", self.quick_or_cancel)
        self.switch.setEnabled(False)
        self.fast = self.menu.addAction("짧은 말 · 224ms")
        self.fast.setCheckable(True)
        self.boost = self.menu.addAction("개인 용어집")
        self.boost.setCheckable(True)
        self.boost.setChecked(PHRASES.is_file())
        self.boost.setVisible(self.boost.isChecked())
        self.register = self.menu.addAction("용어 등록…", self.add_term)
        self.menu.addSeparator()
        self.menu.addAction("종료", QApplication.quit)
        self.setContextMenu(self.menu)
        self.activated.connect(self.activate)
        self.status("모델 준비 중", "#f9bd53")
        self.show()
        self.worker = QProcess(self)
        env = QProcessEnvironment.systemEnvironment()
        env.insert("TRANSFORMERS_VERBOSITY", "error")
        env.insert("CUDA_VISIBLE_DEVICES", "")
        env.remove("PYTHONPATH")
        env.insert("HF_HUB_OFFLINE", "1")
        env.insert("HF_HUB_DISABLE_PROGRESS_BARS", "1")
        self.worker.setWorkingDirectory(str(ROOT))
        self.worker.setProcessEnvironment(env)
        self.worker.setProcessChannelMode(QProcess.ForwardedErrorChannel)
        self.worker.readyReadStandardOutput.connect(self.receive)
        self.worker.finished.connect(self.failed)
        self.worker.errorOccurred.connect(self.failed)
        self.worker.start(str(ROOT / ".venv/bin/python"), ["-m", "stt.standalone"])
        QApplication.instance().aboutToQuit.connect(self.shutdown)

    def status(self, text, color, muted=False):
        self.setIcon(microphone(color, muted))
        self.setToolTip(f"{APP_NAME} · {text}")

    def activate(self, reason):
        if reason == QSystemTrayIcon.Trigger:
            self.toggle()

    def add_term(self):
        term, ok = QInputDialog.getText(
            None, f"{APP_NAME} · 개인 용어집", "정확한 단어 또는 짧은 구문 (최대 40자)"
        )
        term = single_line(term)
        if not ok or not term:
            return
        if len(term) > 40 or not any(c.isalnum() for c in term):
            QMessageBox.warning(
                None, APP_NAME, "문자나 숫자가 포함된 40자 이내의 용어를 입력하세요."
            )
            return
        try:
            terms = json.loads(PHRASES.read_text()) if PHRASES.exists() else {}
            if not isinstance(terms, dict):
                raise ValueError("용어집 형식 오류")
            terms.setdefault(term, 2)
            data = json.dumps(terms, ensure_ascii=False, indent=2).encode()
            PHRASES.parent.mkdir(exist_ok=True)
            file = QSaveFile(str(PHRASES))
            if (
                not file.open(QIODevice.WriteOnly)
                or file.write(data) != len(data)
                or not file.commit()
            ):
                raise OSError(file.errorString())
        except (OSError, ValueError) as exc:
            QMessageBox.warning(None, "용어 저장 실패", str(exc))
            return
        self.boost.setVisible(True)
        self.boost.setChecked(True)
        self.showMessage(
            APP_NAME, "개인 용어집에 저장했어요. 다음 듣기부터 적용됩니다."
        )

    def stop_dictation(self):
        self.clear_history()
        self.start_listening = False
        if self.review is not None:
            self.review.reject()
        self.cancel_recording()

    def cancel_recording(self):
        if self.epoch:
            self.write(op="stop")
            self.sent = []
            self.idle()

    def write(self, **request):
        request["epoch"] = self.epoch
        self.worker.write((json.dumps(request) + "\n").encode())

    def toggle(self):
        if self.review is not None and self.review.can_replace():
            self.review.reject()
            self.begin(draft=True, direct=True)
            return
        if self.review is not None:
            self.showMessage(APP_NAME, "검토창에서 수정본을 복사하거나 닫아 주세요.")
        elif self.epoch and self.lines is None:
            self.cancel_recording()
        elif self.epoch:
            self.finish_draft()
        elif self.draft_action.isEnabled():
            self.begin(draft=True, direct=True)

    def quick_or_cancel(self):
        if not self.switch.isEnabled():
            return
        if self.epoch:
            self.cancel_recording()
        else:
            self.begin(draft=False)

    def toggle_draft(self):
        if not self.epoch:
            self.begin(draft=True)
        else:
            self.finish_draft()

    def review_timeout(self):
        self.blocked = "녹음 시간 제한 · 이미 입력한 문장을 확인하세요."
        self.finish_draft()

    def finish_draft(self):
        if self.lines is not None and not self.finishing:
            self.limit.stop()
            self.warning.stop()
            self.finishing = True
            self.draft_action.setEnabled(False)
            self.status("마지막 문장 확인 중 · 우클릭 메뉴에서 취소", "#f9bd53")
            if self.caption:
                self.caption.display("마무리 중", self.caption.text)
            self.write(op="finish")

    def begin(self, *, draft, direct=False):
        self.sent = []
        self.held = None
        self.settled = {}
        self.preview_end = 0
        self.blocked = ""
        self.rules = {}
        if direct or not draft:
            try:
                self.rules = formatting.dictionary(
                    formatting.SPELLING.read_text(encoding="utf-8")
                )
            except FileNotFoundError:
                pass
            except (OSError, ValueError):
                self.showMessage(APP_NAME, "표기 사전을 읽지 못해 원문을 사용합니다.")
        self.context = focused_context() if direct or not draft else ""
        self.direct = direct
        self.serial += 1
        self.epoch = self.serial
        self.lines = [] if draft else None
        self.order = TranscriptOrder(draft=draft)
        self.write(
            op="start",
            source="mic",
            mode="continuous",
            draft=draft,
            live=direct,
            silence=7 if self.fast.isChecked() else 23,
            glossary=self.boost.isChecked(),
        )
        for action in (
            self.boost,
            self.register,
            self.fast,
            self.open_review,
            self.clear_review,
        ):
            action.setEnabled(False)
        self.draft_action.setEnabled(draft and not direct)
        if draft:
            self.draft_action.setText("받아쓰기 중" if direct else "초안 완료 및 검토")
        self.switch.setText(
            "녹음 취소" if direct else "초안 취소" if draft else "듣기 중지"
        )
        self.status("연결 중", "#f9bd53")

    def idle(self):
        if self.caption:
            self.caption.hide()
            self.caption.deleteLater()
            self.caption = None
        self.held = None
        self.epoch = 0
        self.order = self.lines = None
        self.finishing = False
        self.limit.stop()
        self.warning.stop()
        self.refresh_history()
        self.switch.setText("빠른 입력 시작")
        self.draft_action.setText("초안 시작")
        for action in (
            self.switch,
            self.draft_action,
            self.fast,
            self.boost,
            self.register,
        ):
            action.setEnabled(True)
        self.status("마이크 꺼짐 · 클릭해서 받아쓰기 시작", "#b8c3d2", True)

    def show_review(self, *, missing=False):
        if self.held:
            if missing:
                self.lines.append(self.held[1])
            else:
                self.flush_held()
        lines = self.lines
        if missing and lines:
            lines[-1] += f" [{len(lines) + 1}번째 구간부터 확인 필요]"
        if missing and self.worker.state() == QProcess.Running:
            self.write(op="stop")
        self.idle()
        if not lines:
            if missing:
                self.showMessage(APP_NAME, "인식을 중단했습니다.")
            return
        if not self.direct:
            self.open_transcript(" ".join(lines))
            return

        warning = self.blocked
        if missing and not warning:
            warning = "일부 구간이 누락되었습니다. 이미 입력한 내용을 확인하세요."
        cleaned = " ".join(formatting.polish(line) for line in lines)
        if not warning and formatting.spelling(cleaned, self.rules) != " ".join(
            self.sent
        ):
            warning = "입력 후 정정된 부분이 있습니다. 원래 문장과 비교하세요."
        self.sent = []
        # Keep original text so review can reapply the latest local dictionary.
        expires = monotonic() + 600
        for line in lines:
            for sentence in re.split(r"(?<=[.!?。！？])\s+(?!\[)", line):
                self.recent.append((expires, sentence, warning))
        self.refresh_history()
        if warning:
            self.showMessage(
                APP_NAME, "입력 내용을 확인하세요. 트레이 → 최근 받아쓰기 검토"
            )

    def clear_history(self):
        self.recent.clear()
        self.refresh_history()

    def refresh_history(self):
        now = monotonic()
        while self.recent and self.recent[0][0] <= now:
            self.recent.popleft()
        self.review_expiry.stop()
        if self.recent:
            self.review_expiry.start(max(1, round((self.recent[0][0] - now) * 1000)))
        enabled = bool(self.recent) and not self.epoch and self.review is None
        self.clear_review.setEnabled(enabled)
        if self.review is None:
            self.open_review.setText(f"최근 받아쓰기 검토 ({len(self.recent)}/10)")
            self.open_review.setEnabled(enabled)

    def show_pending(self):
        if self.epoch:
            return
        if self.review is not None:
            self.review.show()
            self.open_review.setEnabled(False)
            return
        self.refresh_history()
        if self.recent:
            text = "\n".join(line for _, line, _ in self.recent)
            warning = next((w for _, _, w in reversed(self.recent) if w), "")
            self.open_transcript(text, recent=True, warning=warning)

    def open_transcript(self, original, *, recent=False, warning=""):
        self.review = Review(
            original, recent_count=len(self.recent) if recent else 0, warning=warning
        )
        self.review.finished.connect(self.review_closed)
        self.switch.setEnabled(False)
        self.draft_action.setEnabled(False)
        self.open_review.setEnabled(False)
        self.clear_review.setEnabled(False)
        self.status("받아쓰기 검토 중" if recent else "초안 검토 중", "#f9bd53", True)
        if not self.review.show_passively():
            if recent:
                self.review.show()
            else:
                self.open_review.setText("검토창 열기")
                self.open_review.setEnabled(True)
                self.showMessage(APP_NAME, "트레이 메뉴에서 검토창을 열 수 있습니다.")

    def review_closed(self):
        self.review = None
        if not self.closing and self.worker.state() == QProcess.Running:
            self.idle()
        else:
            self.refresh_history()

    def on_listening(self):
        if self.lines is None:
            self.status("듣는 중 · 클릭해서 중지", "#25e0b0")
        elif not self.finishing:
            if self.direct and self.caption is None:
                self.caption = Caption()
                if not self.caption.open():
                    self.caption.deleteLater()
                    self.caption = None
                    self.showMessage(
                        APP_NAME,
                        "자막 모듈을 불러오지 못했습니다. 자동 입력은 계속합니다.",
                    )
            self.status(
                "실시간 받아쓰기 중 · 클릭해서 완료"
                if self.direct
                else "초안 녹음 중 · 클릭해서 완료",
                "#25e0b0",
            )
            self.warning.start(270000)
            self.limit.start(300000)

    def receive(self):
        while self.worker.canReadLine():
            try:
                line = bytes(self.worker.readLine())
                if len(line) > 65536:
                    raise ValueError
                event = json.loads(line)
                if not isinstance(event, dict):
                    raise ValueError
                kind = event["kind"]
                if kind == "ready":
                    if (
                        not self.loading
                        or event["version"] != 1
                        or event["rate"] != 16000
                    ):
                        raise ValueError
                    self.loading = False
                    self.idle()
                    if self.start_listening:
                        self.toggle()
                elif type(event["epoch"]) is not int:
                    raise ValueError
                elif not self.epoch or event["epoch"] != self.epoch:
                    continue
                elif kind == "listening":
                    self.on_listening()
                elif kind in ("level", "preview", "settled"):
                    if self.direct:
                        self.live_event(event)
                elif kind == "stopped" and self.finishing:
                    self.show_review(
                        missing=bool(
                            self.order.pending or self.order.spoken != self.order.ended
                        )
                    )
                elif kind in ("error", "stopped"):
                    raise ValueError
                elif self.order.accept(event):
                    if self.lines is None:
                        self.deliver(event)
                    else:
                        self.append_segment(event)
                elif self.direct and self.caption and not self.finishing:
                    if kind == "speech":
                        self.caption.display(
                            "듣는 중", self.held[1] if self.held else ""
                        )
                    elif kind == "endpoint":
                        self.caption.display("정리 중", self.caption.text, partial=True)
            except (ValueError, TypeError, KeyError):
                if self.lines is not None:
                    self.show_review(missing=True)
                else:
                    self.cancel_recording()
                    self.status("인식 오류 · 클릭해서 재시도", "#fa736b", True)

    def live_event(self, event):
        # Neither text hypotheses nor amplitude events consume final credits.
        if event["kind"] == "level":
            rms = event.get("rms")
            if self.caption and isinstance(rms, (float, int)) and 0 <= rms <= 1:
                self.caption.meter(rms)
            return
        seq = event.get("utterance")
        if type(seq) is not int or seq != self.order.spoken:
            return
        if event["kind"] == "settled":
            frames = event.get("frames")
            if seq != self.order.ended or seq < 1 or frames not in (23, 47):
                return
            if self.held and self.held[0] == seq:
                if frames == 47 or not formatting.needs_more(self.held[1]):
                    self.flush_held()
            elif seq not in self.order.delivered:
                self.settled[seq] = max(frames, self.settled.get(seq, 0))
            return
        end = event.get("end")
        if (
            self.caption
            and not self.finishing
            and seq > self.order.ended
            and type(end) is int
            and end > self.preview_end
            and isinstance(event.get("text"), str)
        ):
            self.preview_end = end
            text = single_line(event["text"])
            if self.held:
                text = formatting.join_speech(self.held[1], text)
            self.caption.display(
                "입력 중단 · 검토용 녹음" if self.blocked else "듣는 중",
                text,
                partial=True,
            )

    def flush_held(self):
        _, text = self.held
        self.held = None
        self.commit_sentence(text)

    def append_segment(self, event):
        text = single_line(event["text"])
        unsafe = not text or event["end_reason"] == "limit"
        text = text or "[인식되지 않은 구간]"
        if event["end_reason"] == "limit":
            text += " [24초 경계 확인]"
        if not self.direct:
            self.lines.append(text)
            return
        seq = event["utterance"]
        if self.held:
            text = formatting.join_speech(self.held[1], text)
            self.held = None
        quiet = self.settled.pop(seq, 0)
        if event["end_reason"] == "silence":
            quiet = max(quiet, 23)
        required = 47 if formatting.needs_more(text) else 23
        if (
            not unsafe
            and not self.fast.isChecked()
            and event["end_reason"] in ("pause", "silence")
            and quiet < required
        ):
            self.held = (seq, text)
            if self.caption and not self.finishing and seq == self.order.spoken:
                self.caption.display("이어 듣는 중", text)
            return
        self.commit_sentence(text, unsafe=unsafe)

    def commit_sentence(self, text, *, unsafe=False):
        cleaned = formatting.polish(text)
        if self.lines and not self.blocked and not unsafe:
            joined = self.sent[-1] + " " + cleaned
            revised = formatting.restate(joined)
            if revised != joined:
                self.lines[-1] = formatting.join_speech(self.lines[-1], text)
                self.blocked = "앞 구간을 정정했습니다. 검토창의 수정본을 복사해 원래 문장을 교체하세요."
                self.caption_result(revised)
                return
        self.lines.append(text)
        if not self.blocked:
            if (
                unsafe
                or QApplication.activeWindow() is not None
                or self.menu.isVisible()
            ):
                self.blocked = (
                    "자동 입력을 중단했습니다. 이미 입력한 구간을 확인하세요."
                )
            else:
                result = formatting.spelling(cleaned, self.rules)
                try:
                    commit_text(
                        self.context,
                        (" " if self.sent else "") + formatting.for_input(result),
                    )
                except OSError:
                    self.blocked = "Fcitx5 입력 확인 실패 · 원래 입력창을 확인한 뒤 필요하면 복사하세요."
                else:
                    self.sent.append(result)
                    self.caption_result(formatting.for_input(result))
                    return
        self.caption_result(text)

    def caption_result(self, text):
        if (
            self.caption
            and self.order.ended == self.order.spoken
            and not self.order.pending
        ):
            if self.blocked:
                self.caption.display("입력 중단 · 최근 받아쓰기에서 확인", text)
            else:
                self.caption.display("입력 요청 완료", text, fade=True)

    def deliver(self, event):
        text = formatting.for_input(single_line(event["text"]))
        if not text:
            return
        if QApplication.activeWindow() is not None or self.menu.isVisible():
            return
        try:
            commit_text(self.context, formatting.spelling(text, self.rules) + " ")
        except OSError:
            self.write(op="stop")
            self.lines = [text]
            self.show_review()
            self.review.heading.setText(
                "Fcitx5 입력 확인 실패 · 빠른 입력을 중지했습니다."
            )

    def failed(self, *_):
        if not self.closing and self.switch.text() != "인식 중단":
            if self.lines is not None:
                self.show_review(missing=True)
            self.epoch = 0
            self.order = None
            self.draft_action.setEnabled(False)
            self.switch.setEnabled(False)
            self.switch.setText("인식 중단")
            self.status("인식 중단 · 앱을 다시 실행하세요", "#fa736b", True)

    def shutdown(self):
        self.closing = True
        self.stop_dictation()
        self.hide()
        self.worker.closeWriteChannel()
        if not self.worker.waitForFinished(1500):
            self.worker.kill()
            self.worker.waitForFinished()


def main():
    app = QApplication(sys.argv)
    app.setApplicationName(APP_NAME)
    app.setQuitOnLastWindowClosed(False)
    lock = QLockFile(
        QStandardPaths.writableLocation(QStandardPaths.RuntimeLocation)
        + "/stt-dictation.lock"
    )
    if not lock.tryLock(0):
        sys.exit(f"{APP_NAME}가 이미 실행 중입니다.")
    if not QSystemTrayIcon.isSystemTrayAvailable():
        sys.exit("시스템 트레이를 찾지 못했습니다.")
    tray = VoiceTray()
    bus = QDBusConnection.sessionBus()
    controls = Controls(tray)
    tray.privacy = Privacy(tray)
    if not bus.registerObject(
        "/Voice", controls, QDBusConnection.ExportAllSlots
    ) or not bus.registerService(BUS_NAME):
        sys.exit(f"{APP_NAME} 제어 등록 실패")
    return app.exec()


if __name__ == "__main__":
    sys.exit(main())
