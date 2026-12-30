"""Read-only, input-transparent live caption. No focus, clipboard or file I/O."""

from collections import deque
import ctypes
from os.path import commonprefix
from pathlib import Path

import shiboken6
from PySide6.QtCore import Qt, QTimer, QRectF
from PySide6.QtGui import QColor, QPainter, QPen, QFont, QFontDatabase, QFontMetrics
from PySide6.QtWidgets import QApplication, QWidget


class Caption(QWidget):
    def __init__(self):
        super().__init__(
            None,
            Qt.Tool
            | Qt.FramelessWindowHint
            | Qt.WindowStaysOnTopHint
            | Qt.WindowDoesNotAcceptFocus
            | Qt.WindowTransparentForInput,
        )
        self.setAttribute(Qt.WA_ShowWithoutActivating)
        self.setAttribute(Qt.WA_TranslucentBackground)
        self.setFocusPolicy(Qt.NoFocus)
        self.setWindowTitle("stt · 실시간 자막")
        self.levels = deque([0.0] * 7, maxlen=7)
        self.fade = QTimer(self, singleShot=True, interval=1250)
        self.fade.timeout.connect(self.listening)
        if "IBM Plex Sans KR" in QFontDatabase.families():
            self.setFont(QFont("IBM Plex Sans KR"))
        self.listening()

    def open(self):
        screen = self.screen().availableGeometry()
        self.setFixedSize(min(556, screen.width() - 32), 100)
        if QApplication.platformName() == "wayland":
            try:
                self.layer = ctypes.CDLL(
                    str(Path(__file__).resolve().parents[1] / "target/review-layer.so")
                )
                configure = self.layer.configure_caption
            except (OSError, AttributeError):
                return False  # A regular Wayland surface can steal the input focus.
            self.winId()
            configure.argtypes = [ctypes.c_void_p]
            configure.restype = None
            configure(shiboken6.getCppPointer(self.windowHandle())[0])
        else:
            self.move(
                screen.center().x() - self.width() // 2,
                screen.bottom() - self.height() - 48,
            )
        self.show()
        return True

    def listening(self):
        self.display("듣는 중", "")

    def display(self, status, text, *, partial=False, fade=False):
        self.fade.stop()
        self.stable = (
            commonprefix([getattr(self, "text", ""), text]) if partial else text
        )
        self.status, self.text = status, text
        if fade:
            self.fade.start()
        self.update()

    def meter(self, rms):
        self.levels.append(min(1.0, (rms * 7) ** 0.5))
        self.update(12, 8, 48, 32)

    def paintEvent(self, event):
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.setPen(QPen(QColor("#385059"), 1))
        p.setBrush(QColor(25, 42, 48, 248))
        p.drawRoundedRect(QRectF(self.rect()).adjusted(1, 1, -1, -1), 13, 13)
        accent = QColor("#90e3d4")
        p.setPen(QPen(accent, 3, Qt.SolidLine, Qt.RoundCap))
        for i, level in enumerate(self.levels):
            h = 1 + round(level * 10)
            p.drawLine(20 + i * 5, 24 - h, 20 + i * 5, 24 + h)
        font = self.font()
        font.setPixelSize(14)
        font.setWeight(QFont.DemiBold)
        p.setFont(font)
        p.setPen(accent)
        p.drawText(64, 29, self.status)
        p.setPen(QColor("#c1d0d6"))
        p.drawText(self.width() - 132, 29, "⌘ M   지금 마치기")
        font.setPixelSize(18)
        font.setWeight(QFont.Medium)
        p.setFont(font)
        metrics = QFontMetrics(font)
        width = self.width() - 40
        if not self.text:
            p.drawText(20, 71, "말씀하세요")
            return
        # Keep the latest two lines in view. Only the common prefix of
        # successive hypotheses receives the stable color.
        text = self.text[-200:]
        last = metrics.elidedText(text, Qt.ElideLeft, width)
        lines = [(text, 71)]
        if last != text:
            tail = last.removeprefix("…")
            head = text[: len(text) - len(tail)]
            lines = [(metrics.elidedText(head, Qt.ElideLeft, width), 59), (tail, 85)]
        volatile = len(self.text) - len(self.stable)
        for line, y in reversed(lines):
            split = max(0, len(line) - volatile)
            p.setPen(QColor("#ffffff"))
            p.drawText(20, y, line[:split])
            p.setPen(QColor("#b3c8ce"))
            p.drawText(20 + metrics.horizontalAdvance(line[:split]), y, line[split:])
            volatile = max(0, volatile - len(line))
