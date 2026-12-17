"""Tray-only dictation. System Qt frontend, isolated CUDA worker."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import threading
import time
import unicodedata

from PySide6.QtCore import QTimer, QProcess, QProcessEnvironment, Qt, QLockFile, QStandardPaths, QObject, Slot, ClassInfo, QSaveFile, QIODevice
from PySide6.QtDBus import QDBusConnection
from PySide6.QtGui import QColor, QIcon, QPainter, QPen, QPixmap
from PySide6.QtWidgets import (QApplication, QComboBox, QDialog, QLabel, QMenu,
                               QSystemTrayIcon, QVBoxLayout, QInputDialog, QMessageBox)

from nested import allow_dictation
from telemetry import Metrics
from shadow import Shadow

ROOT = Path(__file__).resolve().parent
PHRASES = ROOT/"config/phrases.local.json"


@ClassInfo(**{"D-Bus Interface": "dev.nirm.Voice"})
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
    return "".join(c for c in clean if not unicodedata.category(c).startswith("C"))


def cliphist_ids():
    try:
        result = subprocess.run(["cliphist", "list"], capture_output=True, text=True, timeout=1)
        return {line.split("\t", 1)[0] for line in result.stdout.splitlines() if "\t" in line}
    except (OSError, subprocess.SubprocessError):
        return None


def restore_clipboard(old, before):
    try:
        if old is not None:
            subprocess.run(["wl-copy"], input=old, timeout=2, stdout=subprocess.DEVNULL)
        time.sleep(.2)
        lines = subprocess.run(["cliphist", "list"], capture_output=True, text=True, timeout=1).stdout.splitlines()
        new = [line for line in lines if before is not None and line.split("\t", 1)[0] not in before]
        if old is not None and new:
            newest = max(new, key=lambda line: int(line.split("\t", 1)[0]))
            new.remove(newest)
        if new:
            subprocess.run(["cliphist", "delete"], input=("\n".join(new) + "\n").encode(),
                           timeout=2, stdout=subprocess.DEVNULL)
    except (OSError, ValueError, subprocess.SubprocessError):
        pass


def paste_shortcut():
    # In XWayland Chromium, wtype's remapped V can arrive as Escape.
    if os.environ.get("DISPLAY"):
        try:
            focus = subprocess.run(
                ["xdotool", "getwindowfocus", "getwindowclassname"],
                capture_output=True, timeout=.3,
            )
            if focus.returncode == 0 and focus.stdout.strip().lower() == b"chatgpt":
                return ["xdotool", "key", "ctrl+v"]
        except (OSError, subprocess.TimeoutExpired):
            pass
    return ["wtype", "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"]


def paste_text(text):
    """Ghostty mangles some Hangul syllables typed through wtype; paste instead."""
    old = None
    before = None
    try:
        result = subprocess.run(["wl-paste", "--no-newline"], capture_output=True, timeout=1)
        if result.returncode == 0 and len(result.stdout) < 65536:
            old = result.stdout
    except (OSError, subprocess.SubprocessError):
        pass
    before = cliphist_ids()
    subprocess.run(["wl-copy"], input=text.encode(), check=True, timeout=2)
    subprocess.run(paste_shortcut(), check=True, timeout=2)
    def restore():
        time.sleep(.6)
        restore_clipboard(old, before)
    threading.Thread(target=restore, daemon=True).start()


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
    p.drawArc(13, 9, 38, 38, 180*16, 180*16)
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


class VoiceTray(QSystemTrayIcon):
    def __init__(self):
        super().__init__()
        self.epoch = self.serial = 0
        self.closing = False
        self.focus_check = QTimer(self)
        self.focus_check.setInterval(200)
        self.focus_check.timeout.connect(self.check_focus)
        self.loading = True
        self.start_listening = "--listen" in sys.argv
        self.last_id = None
        try:
            self.metrics = Metrics()
        except (OSError, sqlite3.Error):
            self.metrics = None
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
        self.shadow = Shadow()
        self.menu.addAction("OpenCode 교정 후보…", self.show_corrections)
        self.menu.addSeparator()
        self.good = self.menu.addAction("마지막 문장 맞음", lambda: self.rate(1))
        self.bad = self.menu.addAction("마지막 문장 오인식", lambda: self.rate(0))
        self.good.setEnabled(False)
        self.bad.setEnabled(False)
        self.menu.addAction("통계", self.show_stats)
        self.menu.addSeparator()
        self.menu.addAction("종료", QApplication.quit)
        self.setContextMenu(self.menu)
        self.activated.connect(self.activate)
        self.dialog = QDialog()
        self.dialog.setWindowTitle("NIRM · 로컬 통계")
        panel = QVBoxLayout(self.dialog)
        self.period = QComboBox()
        self.period.addItems(["오늘", "최근 7일", "최근 30일"])
        self.summary = QLabel()
        panel.addWidget(self.period)
        panel.addWidget(self.summary)
        panel.addWidget(QLabel("입력 요청은 붙여넣기 명령 종료 기준 · 확정 시간은 VAD 기준 추정치"))
        self.period.currentIndexChanged.connect(self.refresh)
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
        self.worker.start(str(ROOT/".venv/bin/python"), [str(ROOT/"voice_stream.py")])
        QApplication.instance().aboutToQuit.connect(self.shutdown)

    def status(self, text, color, muted=False):
        self.setIcon(microphone(color, muted))
        self.setToolTip("NIRM · " + text)

    def activate(self, reason):
        if reason == QSystemTrayIcon.Trigger:
            self.toggle()

    def show_corrections(self):
        try:
            report = self.shadow.report()
        except (OSError, sqlite3.Error):
            report = "교정 기록을 열 수 없어요."
        QMessageBox.information(None, "NIRM · 교정 후보", report)

    def add_term(self):
        term, ok = QInputDialog.getText(None, "NIRM · 개인 용어집", "정확한 단어 또는 짧은 구문 (최대 40자)")
        term = single_line(term)
        if not ok or not term:
            return
        if len(term) > 40 or not any(c.isalnum() for c in term):
            QMessageBox.warning(None, "NIRM", "문자나 숫자가 포함된 40자 이내의 용어를 입력하세요.")
            return
        try:
            terms = json.loads(PHRASES.read_text()) if PHRASES.exists() else {}
            if not isinstance(terms, dict):
                raise ValueError("용어집 형식 오류")
            terms.setdefault(term, 2)
            data = json.dumps(terms, ensure_ascii=False, indent=2).encode()
            file = QSaveFile(str(PHRASES))
            if not file.open(QIODevice.WriteOnly) or file.write(data) != len(data) or not file.commit():
                raise OSError(file.errorString())
        except (OSError, ValueError) as exc:
            QMessageBox.warning(None, "용어 저장 실패", str(exc))
            return
        self.boost.setVisible(True)
        self.boost.setChecked(True)
        self.showMessage("NIRM", "개인 용어집에 저장했어요. 다음 듣기부터 적용됩니다.")

    def stop_dictation(self):
        self.start_listening = False
        if self.epoch:
            self.toggle()

    def check_focus(self):
        if self.epoch and not allow_dictation():
            self.stop_dictation()

    def toggle(self):
        if not self.switch.isEnabled():
            return
        if not self.epoch and not allow_dictation():
            return
        self.serial = self.serial % 63 + 1
        self.epoch = 0 if self.epoch else self.serial*2 + int(self.fast.isChecked())
        if self.epoch and self.boost.isChecked():
            self.epoch |= 128
        self.boost.setEnabled(not self.epoch)
        self.register.setEnabled(not self.epoch)
        self.worker.write(bytes([self.epoch]))
        self.fast.setEnabled(not self.epoch)
        if self.epoch:
            self.focus_check.start()
            self.switch.setText("듣기 중지")
            self.status("연결 중", "#f9bd53")
        else:
            self.idle()

    def idle(self):
        self.focus_check.stop()
        self.switch.setText("듣기 시작")
        self.switch.setEnabled(True)
        self.status("마이크 꺼짐 · 클릭해서 듣기", "#b8c3d2", True)

    def receive(self):
        while self.worker.canReadLine():
            event = json.loads(bytes(self.worker.readLine()))
            kind = event["kind"]
            if kind == "ready":
                self.loading = False
                self.idle()
                if self.start_listening:
                    self.toggle()
            elif kind == "error":
                self.log("error")
                if self.epoch:
                    self.toggle()
                self.status("인식 오류 · 클릭해서 재시도", "#fa736b", True)
            elif not self.epoch or event["epoch"] != self.epoch:
                continue
            elif kind == "listening":
                self.status("듣는 중 · 클릭해서 중지", "#25e0b0")
            elif kind == "final":
                self.deliver(event)

    def deliver(self, event):
        if not allow_dictation():
            self.stop_dictation()
            return
        text = single_line(event["text"]).rstrip(".").rstrip()
        if not text:
            self.log("empty")
            return
        self.last_id = self.log("final", chars=len(text), inference=event["inference"],
                                latency=event["latency"], peak=event["peak"])
        for button in (self.good, self.bad):
            button.setEnabled(self.last_id is not None)
        if QApplication.activeWindow() is not None or self.menu.isVisible():
            self.log("blocked")
            return
        try:
            paste_text(text+" ")
            self.shadow.remember(text, event["pcm"])
            self.log("sent")
        except (OSError, subprocess.SubprocessError):
            self.log("failed")
            self.toggle()
            self.status("입력 실패 · 클릭해서 재시도", "#fa736b", True)

    def failed(self, *_):
        self.focus_check.stop()
        if not self.closing and self.switch.text() != "인식 중단":
            self.log("error")
            self.epoch = 0
            self.switch.setEnabled(False)
            self.switch.setText("인식 중단")
            self.status("인식 중단 · 앱을 다시 실행하세요", "#fa736b", True)

    def show_stats(self):
        self.dialog.show()
        self.refresh()
        self.dialog.raise_()

    def refresh(self):
        if self.dialog.isVisible():
            try:
                if self.metrics:
                    self.summary.setText(self.metrics.report((1, 7, 30)[self.period.currentIndex()]))
                    self.dialog.adjustSize()
                    return
            except sqlite3.Error:
                pass
            self.summary.setText("통계 저장소를 열 수 없어요.")

    def log(self, kind, **fields):
        if self.metrics:
            try:
                row = self.metrics.add(kind, 1 if self.fast.isChecked() else 2, **fields)
                self.refresh()
                return row
            except sqlite3.Error:
                self.setToolTip("NIRM · 통계 기록 실패")

    def rate(self, good):
        try:
            self.metrics.rate(self.last_id, good)
            self.refresh()
        except sqlite3.Error:
            self.setToolTip("NIRM · 평가 저장 실패")
        if not good:
            try:
                if self.shadow.save_review():
                    self.showMessage("NIRM", "방금 문장의 음성을 로컬에 저장했어요.")
            except (OSError, sqlite3.Error):
                self.setToolTip("NIRM · 음성 저장 실패")

    def shutdown(self):
        self.closing = True
        self.hide()
        self.worker.closeWriteChannel()
        if not self.worker.waitForFinished(1500):
            self.worker.kill()
            self.worker.waitForFinished()


if __name__ == "__main__":
    app = QApplication(sys.argv)
    app.setApplicationName("NIRM")
    app.setQuitOnLastWindowClosed(False)
    lock = QLockFile(QStandardPaths.writableLocation(QStandardPaths.RuntimeLocation)+"/nirm-voice.lock")
    if not lock.tryLock(0):
        sys.exit("NIRM이 이미 실행 중입니다.")
    if not QSystemTrayIcon.isSystemTrayAvailable():
        sys.exit("시스템 트레이를 찾지 못했습니다.")
    tray = VoiceTray()
    bus = QDBusConnection.sessionBus()
    controls = Controls(tray)
    if not bus.registerObject("/Voice", controls, QDBusConnection.ExportAllSlots) or not bus.registerService("dev.nirm.Voice"):
        sys.exit("NIRM 제어 등록 실패")
    sys.exit(app.exec())
