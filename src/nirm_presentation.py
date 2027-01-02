"""Qt binding for Nirm's presentation protocol. No domain commands or storage."""

import json
from html import escape
from pathlib import Path
from PySide6.QtCore import QTimer, QProcess
from PySide6.QtWidgets import QWidget

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "src/presentation"
CONTROLS = {"pause": "듣기 중지", "close": "닫기", "stop": "정지", "repeat": "반복"}


def voice_bar(panel):
    paused = panel.voice_state in ("off", "paused")
    action = "듣기 재개" if paused else "듣기 중지"
    return f'<button class="voice" data-state="{panel.voice_state}" data-voice="{action}" data-a="{action}" title="{action}"><span class="meter" aria-hidden="true">{"<i></i>" * 13}</span><span role="status">{escape(panel.voice)}</span></button>'


class Presentation(QWidget):
    hints = ()

    def __init__(self):
        super().__init__()
        self.mic = QProcess(self)
        self.mic.readyReadStandardOutput.connect(self.hear)
        self.mic.finished.connect(lambda *_: self.offline())
        self.mic.errorOccurred.connect(lambda *_: self.offline())
        self.mic.setWorkingDirectory(str(ROOT))
        self.voice = "마이크 준비 중"
        self.voice_state = "starting"
        self.voice_reset = QTimer(self)
        self.voice_reset.setSingleShot(True)
        self.voice_reset.timeout.connect(lambda: self.indicate("idle", "명령 대기"))
        self.retry = QTimer(self)
        self.retry.setSingleShot(True)
        self.retry.timeout.connect(self.capture)
        self.epoch = 0
        self.paused = False
        self.closed = False
        self.current_utterance = None

    def start_voice(self):
        if self.closed:
            return
        self.paused = False
        self.indicate("starting", "마이크 준비 중")
        if self.mic.state() == QProcess.NotRunning:
            self.mic.start(str(ROOT / "target/release/nirm"), ["--plugin"])
        else:
            self.capture()

    def send(self, op, **fields):
        self.mic.write(
            (json.dumps(dict(op=op, epoch=self.epoch, **fields)) + "\n").encode()
        )

    def capture(self):
        if self.paused or self.closed:
            return
        self.epoch += 1
        self.current_utterance = None
        hints = list(
            dict.fromkeys(["잠깐 듣지 마", "닫기", "반복", "정지", *self.hints])
        )[:32]
        self.send(
            "present",
            mode="continuous",
            source="mic",
            hints=hints,
            levels=True,
            live=True,
        )

    def indicate(self, state, label, delay=0):
        self.voice_reset.stop()
        self.voice_state, self.voice = state, label
        if self.reader.loaded:
            self.reader.web.page().runJavaScript(
                "voiceState(" + json.dumps(state) + "," + json.dumps(label) + ")"
            )
        if delay:
            self.voice_reset.start(delay)

    def offline(self):
        self.retry.stop()
        self.paused = True
        if not self.closed:
            self.indicate("off", "마이크 꺼짐 · 듣기 재개")

    def voice_control(self, action):
        if action == "듣기 중지":
            self.paused = True
            self.retry.stop()
            if self.epoch:
                self.send("stop")
            self.indicate("paused", "듣기 재개")
            return True
        if action == "듣기 재개":
            if self.paused:
                self.start_voice()
            return True
        return False

    def hear(self):
        while not self.closed and self.mic.canReadLine():
            event = json.loads(bytes(self.mic.readLine()))
            kind = event["kind"]
            if self.paused or event.get("epoch", self.epoch) != self.epoch:
                continue
            if kind == "ready":
                self.capture()
            elif kind == "listening":
                self.indicate("idle", "명령 대기")
            elif kind == "level":
                if self.reader.loaded and self.voice_state == "speech":
                    value = min(1, (max(0, event["rms"] - 0.002) * 8) ** 0.5)
                    self.reader.web.page().runJavaScript(f"voiceLevel({value:.3f})")
            elif kind == "speech":
                self.current_utterance = event.get("utterance")
                self.indicate("speech", "듣고 있어요")
            elif kind == "preview" and event.get("utterance") == self.current_utterance:
                text = " ".join(event.get("text", "").split())
                if (
                    text
                    and not self.echo(text)
                    and any("가" <= c <= "힣" for c in text)
                ):
                    self.indicate("speech", text[-14:])
            elif kind == "endpoint":
                self.indicate("processing", "인식 중")
            elif kind == "final":
                text = event.get("text", "")
                control = CONTROLS.get(event.get("control"))
                action = (control, "") if control else self.interpret(text)
                if self.echo(text) and control not in ("pause", "stop"):
                    action = None
                if event.get("utterance") == self.current_utterance:
                    if action:
                        self.indicate("heard", self.voice_label(*action), 1400)
                    elif not any("가" <= c <= "힣" for c in text):
                        self.indicate("idle", "명령 대기")
                    else:
                        self.indicate("retry", "다시 말씀해 주세요", 1500)
                if action:
                    self.interrupt()
                    self.act(*action)
            elif kind == "error" and event.get("code") == "yielded":
                self.interrupt()
                self.indicate("yield", "받아쓰기 중 · 대기")
                self.retry.start(400)
            elif kind == "error" and event.get("code") == "locked":
                self.close()
            elif kind in ("error", "stopped") and not self.retry.isActive():
                self.offline()

    def interpret(self, text):
        return None

    def echo(self, text):
        return False

    def interrupt(self):
        pass

    def voice_label(self, a, b):
        return a

    def act(self, a, b=""):
        if a == "닫기":
            self.close()
        else:
            self.voice_control(a)

    def closeEvent(self, e):
        self.closed = True
        self.retry.stop()
        self.voice_reset.stop()
        self.mic.blockSignals(True)
        if self.mic.state() != QProcess.NotRunning:
            if self.epoch:
                self.send("stop")
            self.mic.closeWriteChannel()
            if not self.mic.waitForFinished(1000):
                self.mic.kill()
                self.mic.waitForFinished(1000)
        e.accept()
