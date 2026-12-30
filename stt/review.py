"""Local editable transcript. Only the explicit copy action touches the clipboard."""

import ctypes
from pathlib import Path

import shiboken6
from PySide6.QtCore import Qt, QTimer, QSaveFile, QIODevice
from PySide6.QtGui import QTextCursor
from PySide6.QtWidgets import (
    QApplication,
    QCheckBox,
    QDialog,
    QHBoxLayout,
    QLabel,
    QPlainTextEdit,
    QPushButton,
    QVBoxLayout,
)


from . import formatting


class Review(QDialog):
    def __init__(self, original):
        super().__init__()
        self.setAttribute(Qt.WA_DeleteOnClose)
        self.setAttribute(Qt.WA_ShowWithoutActivating)
        self.setWindowTitle("stt · 초안 검토")
        self.resize(640, 420)
        self.original = original
        layout = QVBoxLayout(self)
        layout.setContentsMargins(18, 18, 18, 16)
        layout.setSpacing(12)
        self.committed = None
        self.heading = QLabel("받아쓴 내용을 확인하고 수정하세요.")
        self.heading.setWordWrap(True)
        layout.addWidget(self.heading)
        tools = QHBoxLayout()
        layout.addLayout(tools)
        self.edit_rules = QPushButton("표기 사전…")
        self.edit_rules.setCheckable(True)
        tools.addWidget(self.edit_rules)
        self.apply_rules = QPushButton("사전 적용")
        tools.addWidget(self.apply_rules)
        self.apply_rules.clicked.connect(self.apply_dictionary)
        self.number = QPushButton("목록 정리")
        tools.addWidget(self.number)
        self.number.clicked.connect(
            lambda: self.transform(formatting.numbered_list, "목록 정리")
        )
        self.clean = QPushButton("반복·추임새 제거")
        tools.addWidget(self.clean)
        self.clean.clicked.connect(
            lambda: self.transform(formatting.clean_speech, "말 정리")
        )
        self.rules = QPlainTextEdit()
        self.rules.setPlaceholderText(
            "한 줄에 한 쌍씩 입력하세요. 예시\n도커 컴포즈 => Docker Compose\n엔진엑스 => nginx"
        )
        self.rules.setMaximumHeight(110)
        layout.addWidget(self.rules)
        self.save = QPushButton("사전 저장 후 적용")
        self.save.clicked.connect(self.save_dictionary)
        layout.addWidget(self.save)
        for widget in (self.rules, self.save):
            widget.hide()
            self.edit_rules.toggled.connect(widget.setVisible)
        self.feedback = QLabel()
        self.feedback.setWordWrap(True)
        layout.addWidget(self.feedback)
        self.editor = QPlainTextEdit(original)
        layout.addWidget(self.editor)
        self.learn = QCheckBox()
        self.learn.hide()
        self.learn.setChecked(True)
        layout.addWidget(self.learn)
        self.candidate = None
        self.notice = QLabel()
        self.notice.setWordWrap(True)
        layout.addWidget(self.notice)
        actions = QHBoxLayout()
        layout.addLayout(actions)
        self.reset = QPushButton("원문으로 되돌리기")
        self.reset.clicked.connect(self.restore)
        self.discard = QPushButton("폐기")
        self.discard.clicked.connect(self.reject)
        self.copy = QPushButton("복사 후 닫기")
        self.copy.clicked.connect(self.copy_once)
        for button in self.findChildren(QPushButton):
            button.setAutoDefault(False)
        for button in (self.reset, self.discard, self.copy):
            actions.addWidget(button)
        actions.insertStretch(1)
        self.warning = QTimer(self, singleShot=True)
        self.warning.timeout.connect(
            lambda: self.notice.setText(
                "1분 뒤 초안을 폐기합니다. 편집하면 시간이 연장됩니다."
            )
        )
        self.expiry = QTimer(self, singleShot=True)
        self.expiry.timeout.connect(self.reject)
        self.editor.textChanged.connect(self.changed)
        self.editor.cursorPositionChanged.connect(self.changed)
        self.rules.textChanged.connect(self.changed)
        self.changed()
        try:
            self.saved = formatting.SPELLING.read_text(encoding="utf-8")
        except FileNotFoundError:
            self.saved = ""
        except (OSError, UnicodeError):
            self.feedback.setText("표기 사전을 읽을 수 없습니다. 원문을 유지합니다.")
            self.edit_rules.setEnabled(False)
            self.apply_rules.setEnabled(False)
            return
        self.rules.setPlainText(self.saved)
        self.apply_dictionary()
        self.baseline = self.editor.toPlainText()
        self.editor.textChanged.connect(self.preview_correction)
        self.rules.textChanged.connect(self.preview_correction)

    def show_passively(self):
        if QApplication.platformName() == "wayland":
            path = Path(__file__).resolve().parents[1] / "target/review-layer.so"
            try:
                self.layer = ctypes.CDLL(str(path))
            except OSError:
                # A regular Wayland toplevel may take focus despite the Qt hint.
                return False
            self.winId()
            configure = self.layer.configure_review
            configure.argtypes = [ctypes.c_void_p]
            configure.restype = None
            configure(shiboken6.getCppPointer(self.windowHandle())[0])
        self.show()
        return True

    def mark_committed(self):
        self.committed = self.editor.toPlainText()
        self.setWindowTitle("stt · 입력 후 검토")
        self.heading.setText(
            "Fcitx5로 입력을 요청했습니다. 수정했다면 복사한 뒤 원래 문장을 선택해 붙여넣으세요."
        )
        self.discard.setText("닫기")
        self.copy.setText("수정본 복사 후 닫기")

    def can_replace(self):
        return (
            self.committed is not None
            and self.editor.toPlainText() == self.committed
            and self.rules.toPlainText() == getattr(self, "saved", "")
            and not self.edit_rules.isChecked()
        )

    def preview_correction(self):
        self.candidate = None
        self.learn.hide()
        if self.rules.toPlainText() != self.saved:
            return
        pair = formatting.correction(self.baseline, self.editor.toPlainText())
        if not pair:
            return
        try:
            rules = formatting.dictionary(self.saved)
        except ValueError:
            return
        if pair[0] in rules or len(rules) >= 256:
            return
        self.candidate = pair
        self.learn.setText(f"복사할 때 사전에 저장  ·  {pair[0]} → {pair[1]}")
        self.learn.show()

    def store_rules(self, source):
        try:
            formatting.dictionary(source)
            path = formatting.SPELLING
            current = path.read_text(encoding="utf-8") if path.exists() else ""
            if current != self.saved:
                raise ValueError(
                    "외부에서 사전이 변경됐습니다. 다음 초안에서 다시 시도하세요."
                )
            path.parent.mkdir(exist_ok=True)
            file = QSaveFile(str(path))
            data = source.encode()
            if (
                not file.open(QIODevice.WriteOnly)
                or file.write(data) != len(data)
                or not file.commit()
            ):
                raise OSError(file.errorString())
        except (ValueError, OSError) as exc:
            self.feedback.setText(str(exc))
            return False
        self.saved = source
        return True

    def save_dictionary(self):
        if not self.store_rules(self.rules.toPlainText()):
            return
        self.edit_rules.setChecked(False)
        self.apply_dictionary()
        self.baseline = self.editor.toPlainText()
        self.preview_correction()

    def apply_dictionary(self):
        if not self.saved.strip():
            self.feedback.setText("표기 사전에서 발음과 원하는 표기를 등록하세요.")
            return
        try:
            rules = formatting.dictionary(self.saved)
        except ValueError as exc:
            self.feedback.setText(str(exc))
            return
        self.transform(lambda text: formatting.spelling(text, rules), "사전 적용")

    def restore(self):
        self.editor.setPlainText(self.original)
        self.feedback.setText("원문을 복원했습니다.")

    def transform(self, operation, label):
        text = self.editor.toPlainText()
        if "구간부터 확인 필요]" in text or "[24초 경계 확인]" in text:
            self.feedback.setText(
                "누락 또는 경계 표시가 있는 초안은 먼저 직접 확인하세요."
            )
            return
        result = operation(text)
        if text == result:
            self.feedback.setText(f"{label} · 바뀐 내용이 없습니다.")
            return
        cursor = self.editor.textCursor()
        cursor.select(QTextCursor.Document)
        cursor.insertText(result)
        self.feedback.setText(f"{label} 완료 · Ctrl+Z로 한 단계 되돌릴 수 있습니다.")
        self.editor.setFocus()

    def changed(self):
        text = self.editor.toPlainText()
        self.copy.setEnabled(bool(text.strip()))
        self.reset.setEnabled(text != self.original)
        self.notice.setText(
            "10분간 편집하지 않으면 폐기합니다. 복사한 내용은 클립보드 기록에 남을 수 있습니다."
        )
        self.warning.start(540000)
        self.expiry.start(600000)

    def copy_once(self):
        if self.isVisible() and self.copy.isEnabled():
            if self.candidate and self.learn.isChecked():
                source, target = self.candidate
                updated = (
                    self.saved.rstrip()
                    + ("\n" if self.saved.strip() else "")
                    + f"{source} => {target}"
                )
                if not self.store_rules(updated):
                    self.learn.setChecked(False)
                    return
            self.copy.setEnabled(False)
            QApplication.clipboard().setText(self.editor.toPlainText())
            self.accept()
