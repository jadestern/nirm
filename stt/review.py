"""Local editable transcript. Only the explicit copy action touches the clipboard."""

from PySide6.QtCore import Qt, QTimer
from PySide6.QtWidgets import (
    QApplication,
    QDialog,
    QHBoxLayout,
    QLabel,
    QPlainTextEdit,
    QPushButton,
    QVBoxLayout,
)


class Review(QDialog):
    def __init__(self, original):
        super().__init__()
        self.setAttribute(Qt.WA_DeleteOnClose)
        self.setWindowTitle("stt · 초안 검토")
        self.resize(590, 340)
        self.original = original
        layout = QVBoxLayout(self)
        layout.setContentsMargins(18, 18, 18, 16)
        layout.setSpacing(12)
        layout.addWidget(QLabel("받아쓴 내용을 확인하고 수정하세요."))
        self.editor = QPlainTextEdit(original)
        layout.addWidget(self.editor)
        self.notice = QLabel()
        self.notice.setWordWrap(True)
        layout.addWidget(self.notice)
        actions = QHBoxLayout()
        layout.addLayout(actions)
        self.reset = QPushButton("원문으로 되돌리기")
        self.reset.clicked.connect(lambda: self.editor.setPlainText(self.original))
        discard = QPushButton("폐기")
        discard.clicked.connect(self.reject)
        self.copy = QPushButton("복사 후 닫기")
        self.copy.clicked.connect(self.copy_once)
        for button in (self.reset, discard, self.copy):
            button.setAutoDefault(False)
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
        self.changed()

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
            self.copy.setEnabled(False)
            QApplication.clipboard().setText(self.editor.toPlainText())
            self.accept()
