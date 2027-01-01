"""Read-only, input-transparent live caption. No focus, clipboard or file I/O."""

from collections import deque
import ctypes
from os import getenv
from time import monotonic
from os.path import commonprefix
from pathlib import Path

import shiboken6
from PySide6.QtCore import Qt, QTimer, QRectF, QPointF
from PySide6.QtGui import (
    QColor,
    QPainter,
    QPen,
    QFont,
    QFontDatabase,
    QLinearGradient,
    QTextLayout,
    QTextOption,
)
from PySide6.QtWidgets import QApplication, QWidget, QStyle


from . import motion_curves as motion


def sample(track, elapsed):
    """Interpolate the baked fframes samples using elapsed time, never timer ticks."""
    frame = max(0.0, elapsed * motion.FPS)
    i = int(frame)
    if i >= len(track) - 1:
        return track[-1]
    return track[i] + (track[i + 1] - track[i]) * (frame - i)


def utf16(text):
    return len(text.encode("utf-16-le")) // 2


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
        self.setWindowTitle("nirm · 실시간 자막")

        self.reduced = getenv(
            "STT_REDUCED_MOTION"
        ) == "1" or not self.style().styleHint(QStyle.SH_Widget_Animation_Duration)
        self.animation = QTimer(
            self, timerType=Qt.PreciseTimer, interval=round(1000 / motion.FPS)
        )
        self.animation.timeout.connect(self.tick)
        self.fade = QTimer(self, singleShot=True, interval=1250)
        self.fade.timeout.connect(self.listening)
        if "IBM Plex Sans KR" in QFontDatabase.families():
            self.setFont(QFont("IBM Plex Sans KR"))
        self.label = QFont(self.font())
        self.label.setPixelSize(14)
        self.label.setWeight(QFont.DemiBold)
        self.body = QFont(self.font())
        self.body.setPixelSize(18)
        self.body.setWeight(QFont.Medium)
        self.levels = deque([0.0] * 7, maxlen=7)
        self.previous = list(self.levels)
        self.origin = self.target = 0.0
        self.entered = self.resized = self.measured = -10.0
        self.changed = self.revealed = -10.0
        self.until = -10.0
        self.status = self.text = ""
        self.listening()

    def open(self):
        screen = self.screen().availableGeometry()
        self.setFixedSize(min(580, screen.width() - 12), 136)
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
                screen.bottom() - self.height() - 36,
            )

        self.entered = monotonic()
        self.show()
        self.animate(self.entered, motion.ENTER)
        return True

    def hideEvent(self, event):
        self.fade.stop()
        self.animation.stop()
        super().hideEvent(event)

    def animate(self, now, track):
        if not self.reduced and self.isVisible():
            self.until = max(self.until, now + (len(track) - 1) / motion.FPS)
            if not self.animation.isActive():
                self.animation.start()
        self.update()

    def tick(self):
        if monotonic() >= self.until and not self.working:
            self.animation.stop()
        self.update()

    def listening(self):
        self.display("듣는 중", "")

    def extent(self, now):
        track = motion.EXPAND if self.target else motion.CLOSE
        t = 1 if self.reduced else sample(track, now - self.resized)
        return self.origin + t * (self.target - self.origin)

    def display(self, status, text, *, partial=False, fade=False):
        now = monotonic()
        self.fade.stop()
        self.stable = commonprefix([self.text, text]) if partial else text
        self.working = status in ("정리 중", "마무리 중")
        self.warning = status.startswith("입력 중단")
        self.done = fade
        if status != self.status:
            self.changed = now
            self.animate(now, motion.CHECK if fade else motion.REVEAL)
        if bool(text) != bool(self.target):
            self.origin = self.extent(now)
            self.target = float(bool(text))
            self.resized = now
            self.animate(now, motion.EXPAND if text else motion.CLOSE)
        if text != self.text:
            self.revealed = now
            self.animate(now, motion.REVEAL)
        self.status, self.text = status, text
        self.layout = self.make_layout() if text else None
        if fade:
            self.fade.start()
        self.update()

    def make_layout(self):
        # Shape once per hypothesis, including emoji and mixed Korean/Latin runs.
        visible = self.text[-240:]
        self.split = utf16(self.stable[max(0, len(self.text) - len(visible)) :])
        layout = QTextLayout(visible, self.body)
        option = QTextOption()
        option.setWrapMode(QTextOption.WrapAtWordBoundaryOrAnywhere)
        layout.setTextOption(option)
        layout.setCacheEnabled(True)
        layout.beginLayout()
        while (line := layout.createLine()).isValid():
            line.setLineWidth(max(1, self.width() - 64))
            line.setPosition(QPointF(0, (layout.lineCount() - 1) * 26))
        layout.endLayout()
        return layout

    def bars(self, now):
        t = 1 if self.reduced else sample(motion.LEVEL, now - self.measured)
        return [a + (b - a) * t for a, b in zip(self.previous, self.levels)]

    def meter(self, rms):
        level = min(1.0, (max(0.0, rms - 0.002) * 8) ** 0.5)
        if not level and not any(self.levels):
            return
        now = monotonic()
        self.previous = self.bars(now)
        self.levels.append(level)
        self.measured = now
        if not self.working and not self.done and not self.warning:
            self.animate(now, motion.LEVEL)

    def paintEvent(self, event):
        now = monotonic()
        intro = 1 if self.reduced else sample(motion.ENTER, now - self.entered)
        size = self.extent(now)
        w = min(self.width() - 24, 258 + (self.width() - 282) * size)
        h = 54 + size * 58
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.setOpacity(intro)
        p.translate((self.width() - w) / 2, self.height() - 12 - h + 9 * (1 - intro))
        rect = QRectF(0, 0, w, h)
        radius = 27 - 8 * size
        p.setPen(Qt.NoPen)
        for i in range(1, 9):
            p.setBrush(QColor(0, 6, 14, 16 - i * 2))
            p.drawRoundedRect(
                rect.adjusted(-i, 3 - i, i, 3 + i), radius + i, radius + i
            )
        fill = QLinearGradient(0, 0, w, h)
        fill.setColorAt(0, QColor("#1d333a"))
        fill.setColorAt(0.58, QColor("#18272f"))
        fill.setColorAt(1, QColor("#16232c"))
        p.setBrush(fill)
        p.setPen(QPen(QColor("#43555e"), 1))
        p.drawRoundedRect(rect, radius, radius)
        p.translate(0, 27 - 2 * size)
        self.draw_header(p, w, now)
        if self.layout and size > 0.54:
            p.save()
            p.setClipRect(QRectF(19, 16, w - 38, 60))
            p.setOpacity(intro * min(1, (size - 0.54) / 0.4))
            self.draw_text(p, now)
            p.restore()
        p.end()

    def draw_header(self, p, w, now):
        accent = QColor("#ffc680" if self.warning else "#87edd6")
        elapsed = now - self.changed
        p.setPen(QPen(accent, 3, Qt.SolidLine, Qt.RoundCap))
        if self.done:
            t = 1 if self.reduced else sample(motion.CHECK, elapsed)
            a, b = min(1, t / 0.32), max(0, (t - 0.32) / 0.68)
            p.drawLine(QPointF(26, 0), QPointF(26 + 5 * a, 5 * a))
            if b:
                p.drawLine(QPointF(31, 5), QPointF(31 + 11 * b, 5 - 11 * b))
        elif self.warning:
            p.drawLine(34, -7, 34, 1)
            p.drawPoint(34, 6)
        elif self.working:
            p.setPen(Qt.NoPen)
            p.setBrush(accent)
            for i in range(3):
                t = (
                    0
                    if self.reduced
                    else sample(motion.PULSE, (elapsed - i * 0.11) % 0.9)
                )
                p.drawEllipse(QPointF(25 + 9 * i, 1 - 4 * t), 2.3, 2.3)
        else:
            for i, level in enumerate(self.bars(now)):
                amp = 1.0 + level * (11 - abs(3 - i) * 1.4)
                p.drawLine(QPointF(20 + i * 5, -amp), QPointF(20 + i * 5, amp))
        p.setFont(self.label)
        p.setPen(accent)
        metrics = p.fontMetrics()
        keys = w >= 245 and metrics.horizontalAdvance(self.status) < w - 172
        width = w - (172 if keys else 80)
        p.drawText(
            62, 5, metrics.elidedText(self.status, Qt.ElideRight, int(max(1, width)))
        )
        if keys:
            p.setPen(QPen(QColor("#49606a"), 1))
            p.setBrush(QColor("#263a44"))
            p.drawRoundedRect(QRectF(w - 105, -12, 43, 24), 6, 6)
            p.setPen(QColor("#d4e1e6"))
            p.drawText(QRectF(w - 105, -12, 43, 24), Qt.AlignCenter, "트레이")
            p.setPen(QColor("#b6c7cf"))
            p.drawText(QRectF(w - 56, -12, 42, 24), Qt.AlignCenter, "마치기")

    def draw_text(self, p, now):
        layout = self.layout
        count = layout.lineCount()
        y = (32 if count == 1 else 19) - 26 * max(0, count - 2)
        p.setPen(QColor("#f6fafb"))
        selections = []
        length = utf16(layout.text()) - self.split
        if length:
            t = 1 if self.reduced else sample(motion.REVEAL, now - self.revealed)
            item = QTextLayout.FormatRange()
            item.start, item.length = self.split, length
            color = QColor("#bdcfd7")
            color.setAlphaF(0.55 + 0.45 * t)
            item.format.setForeground(color)
            selections.append(item)
        layout.draw(p, QPointF(20, y), selections)
