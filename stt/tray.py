"""Tray-only dictation. System Qt frontend, isolated CUDA worker."""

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


ROOT = Path(__file__).resolve().parent.parent
APP_NAME = "stt"
BUS_NAME = "dev.stt.Dictation"
PHRASES = ROOT / "config/phrases.local.json"


@ClassInfo(**{"D-Bus Interface": BUS_NAME})
class Controls(QObject):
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

    def __init__(self):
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
                or reason != "silence"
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
        self.epoch = self.serial = 0
        self.order = None
        self.closing = False
        self.loading = True
        self.start_listening = "--listen" in sys.argv
        self.menu = QMenu()
        self.switch = self.menu.addAction("준비 중…", self.toggle)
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
        env.insert("OMP_NUM_THREADS", "4")
        env.remove("PYTHONPATH")
        self.worker.setProcessEnvironment(env)
        self.worker.setProcessChannelMode(QProcess.ForwardedErrorChannel)
        self.worker.readyReadStandardOutput.connect(self.receive)
        self.worker.finished.connect(self.failed)
        self.worker.errorOccurred.connect(self.failed)
        self.worker.start(str(ROOT / "scripts/stt-plugin"), [])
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
        if self.epoch:
            self.toggle()

    def toggle(self):
        if not self.switch.isEnabled():
            return
        if self.epoch:
            request = dict(op="stop", epoch=self.epoch)
            self.epoch = 0
            self.order = None
        else:
            self.serial += 1
            self.epoch = self.serial
            self.order = TranscriptOrder()
            request = dict(
                op="start",
                source="mic",
                epoch=self.epoch,
                mode="continuous",
                silence=7 if self.fast.isChecked() else 23,
                glossary=self.boost.isChecked(),
            )
        self.boost.setEnabled(not self.epoch)
        self.register.setEnabled(not self.epoch)
        self.worker.write((json.dumps(request) + "\n").encode())
        self.fast.setEnabled(not self.epoch)
        if self.epoch:
            self.switch.setText("듣기 중지")
            self.status("연결 중", "#f9bd53")
        else:
            self.idle()

    def idle(self):
        self.switch.setText("듣기 시작")
        self.switch.setEnabled(True)
        self.status("마이크 꺼짐 · 클릭해서 듣기", "#b8c3d2", True)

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
                    self.status("듣는 중 · 클릭해서 중지", "#25e0b0")
                elif kind in ("error", "stopped"):
                    raise ValueError
                elif self.order.accept(event):
                    self.deliver(event)
            except (ValueError, TypeError, KeyError):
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
            self.epoch = 0
            self.order = None
            self.switch.setEnabled(False)
            self.switch.setText("인식 중단")
            self.status("인식 중단 · 앱을 다시 실행하세요", "#fa736b", True)

    def shutdown(self):
        self.closing = True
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
    if not bus.registerObject(
        "/Voice", controls, QDBusConnection.ExportAllSlots
    ) or not bus.registerService(BUS_NAME):
        sys.exit(f"{APP_NAME} 제어 등록 실패")
    return app.exec()


if __name__ == "__main__":
    sys.exit(main())
