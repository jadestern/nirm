"""Tray-only dictation. System Qt frontend, isolated CPU worker."""

from collections import deque
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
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


from .review import Review

ROOT = Path(__file__).resolve().parent.parent
APP_NAME = "stt"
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


def paste_shortcut():
    # In XWayland Chromium, wtype's remapped V can arrive as Escape.
    if os.environ.get("DISPLAY"):
        try:
            focus = subprocess.run(
                ["xdotool", "getwindowfocus", "getwindowclassname"],
                capture_output=True,
                timeout=0.3,
            )
            if focus.returncode == 0 and focus.stdout.strip().lower() == b"chatgpt":
                return ["xdotool", "key", "ctrl+v"]
        except (OSError, subprocess.TimeoutExpired):
            pass
    return [
        "wtype",
        "-M",
        "ctrl",
        "-M",
        "shift",
        "-k",
        "v",
        "-m",
        "shift",
        "-m",
        "ctrl",
    ]


def paste_text(text):
    """Ghostty mangles some Hangul syllables typed through wtype; paste instead."""
    # Refuse to overwrite rich or unavailable selections.
    types = subprocess.run(["wl-paste", "--list-types"], capture_output=True, timeout=1)
    old = None
    if types.returncode == 0:
        if any(
            not (
                t.lower().startswith(b"text/plain")
                or t in (b"STRING", b"TEXT", b"UTF8_STRING", b"COMPOUND_TEXT")
            )
            for t in types.stdout.splitlines()
        ):
            raise OSError("클립보드에 서식 또는 파일이 있습니다")
        result = subprocess.run(
            ["wl-paste", "--no-newline"], capture_output=True, timeout=1, check=True
        )
        if len(result.stdout) >= 65536:
            raise OSError("클립보드가 너무 큽니다")
        old = result.stdout
    elif (
        b"No selection" not in types.stderr and b"Nothing is copied" not in types.stderr
    ):
        raise OSError("클립보드를 읽을 수 없습니다")
    subprocess.run(["wl-copy"], input=text.encode(), check=True, timeout=2)

    def restore():
        try:
            current = subprocess.run(
                ["wl-paste", "--no-newline"], capture_output=True, timeout=1
            )
            if current.returncode == 0 and current.stdout == text.encode():
                subprocess.run(
                    ["wl-copy"] if old is not None else ["wl-copy", "--clear"],
                    input=old,
                    timeout=2,
                )
        except (OSError, subprocess.SubprocessError):
            pass

    try:
        subprocess.run(paste_shortcut(), check=True, timeout=2)
    finally:
        QTimer.singleShot(500, restore)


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
        self.direct = False
        self.epoch = self.serial = 0
        self.order = self.lines = self.review = None
        self.finishing = False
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
        self.start_listening = False
        if self.review is not None:
            self.review.reject()
        if self.epoch:
            self.write(op="stop")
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
            self.review.raise_()
            self.review.activateWindow()
        elif self.epoch and self.lines is None:
            self.stop_dictation()
        elif self.epoch:
            self.finish_draft()
        elif self.draft_action.isEnabled():
            self.begin(draft=True, direct=True)

    def quick_or_cancel(self):
        if not self.switch.isEnabled():
            return
        if self.epoch:
            self.stop_dictation()
        else:
            self.begin(draft=False)

    def toggle_draft(self):
        if not self.epoch:
            self.begin(draft=True)
        else:
            self.finish_draft()

    def review_timeout(self):
        self.direct = False
        self.finish_draft()

    def finish_draft(self):
        if self.lines is not None and not self.finishing:
            self.limit.stop()
            self.warning.stop()
            self.finishing = True
            self.draft_action.setEnabled(False)
            self.status("마지막 문장 확인 중 · 우클릭 메뉴에서 취소", "#f9bd53")
            self.write(op="finish")

    def begin(self, *, draft, direct=False):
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
            silence=7 if self.fast.isChecked() else 23,
            glossary=self.boost.isChecked(),
        )
        for action in (self.boost, self.register, self.fast):
            action.setEnabled(False)
        self.draft_action.setEnabled(draft and not direct)
        if draft:
            self.draft_action.setText("받아쓰기 중" if direct else "초안 완료 및 검토")
        self.switch.setText(
            "녹음 취소" if direct else "초안 취소" if draft else "듣기 중지"
        )
        self.status("연결 중", "#f9bd53")

    def idle(self):
        self.epoch = 0
        self.order = self.lines = None
        self.finishing = False
        self.limit.stop()
        self.warning.stop()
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
        lines = self.lines
        if missing and lines:
            lines.append(f"[{len(lines) + 1}번째 구간부터 확인 필요]")
        if missing and self.worker.state() == QProcess.Running:
            self.write(op="stop")
        self.idle()
        if not lines:
            self.showMessage(
                APP_NAME,
                "인식을 중단했습니다." if missing else "받아쓴 내용이 없습니다.",
            )
            return
        self.review = Review(" ".join(lines))
        if (
            self.direct
            and not missing
            and not any(
                "[24초 경계 확인]" in line or "[인식되지 않은 구간]" in line
                for line in lines
            )
            and QApplication.activeWindow() is None
            and not self.menu.isVisible()
        ):
            try:
                paste_text(self.review.editor.toPlainText())
                self.review.mark_pasted()
            except (OSError, subprocess.SubprocessError):
                self.review.heading.setText(
                    "입력에 실패했을 수 있습니다. 원래 입력창을 확인하세요."
                )
        self.review.finished.connect(self.review_closed)
        self.switch.setEnabled(False)
        self.draft_action.setEnabled(False)
        self.status(
            "입력 후 검토 중" if self.review.pasted is not None else "초안 검토 중",
            "#f9bd53",
            True,
        )
        if self.review.pasted is not None:
            # Give the target time to consume the injected shortcut before mapping.
            QTimer.singleShot(250, self.review, self.review.show)
        else:
            self.review.show()

    def review_closed(self):
        self.review = None
        if not self.closing and self.worker.state() == QProcess.Running:
            self.idle()

    def on_listening(self):
        if self.lines is None:
            self.status("듣는 중 · 클릭해서 중지", "#25e0b0")
        elif not self.finishing:
            self.status(
                "녹음 중 · 클릭해서 입력"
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
                        text = single_line(event["text"]) or "[인식되지 않은 구간]"
                        if event["end_reason"] == "limit":
                            text += " [24초 경계 확인]"
                        self.lines.append(text)
            except (ValueError, TypeError, KeyError):
                if self.lines is not None:
                    self.show_review(missing=True)
                else:
                    self.stop_dictation()
                    self.status("인식 오류 · 클릭해서 재시도", "#fa736b", True)

    def deliver(self, event):
        text = single_line(event["text"]).rstrip(".").rstrip()
        if not text:
            return
        if QApplication.activeWindow() is not None or self.menu.isVisible():
            return
        try:
            paste_text(text + " ")
        except (OSError, subprocess.SubprocessError):
            self.toggle()
            self.status("입력 실패 · 클릭해서 재시도", "#fa736b", True)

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
