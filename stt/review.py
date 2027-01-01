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
    QListWidget,
    QListWidgetItem,
    QPlainTextEdit,
    QPushButton,
    QVBoxLayout,
    QTextEdit,
)

from . import formatting
from .review_style import style_review


class Review(QDialog):
    def __init__(self, original, *, recent_count=0, warning=""):
        super().__init__()
        self.setAttribute(Qt.WA_DeleteOnClose)
        self.setAttribute(Qt.WA_ShowWithoutActivating)
        self.setWindowTitle("nirm · 초안 검토")
        self.resize(680, 480)
        self.recent_count = recent_count
        self.original = self.baseline = original
        self.committed = self.candidate = None
        self.saved = ""
        layout = QVBoxLayout(self)
        layout.setContentsMargins(22, 16, 22, 18)
        layout.setSpacing(10)
        header = QHBoxLayout()
        layout.addLayout(header)
        self.logo = QLabel()
        header.addWidget(self.logo)
        self.title = QLabel("초안 검토", objectName="title")
        header.addWidget(self.title, 1)
        self.tools = QPushButton("문장 정리", checkable=True)
        self.edit_rules = QPushButton("표기 사전", checkable=True)
        self.tools.setToolTip("목록 정리, 반복·추임새 제거, 저장한 사전 다시 적용")
        self.edit_rules.setToolTip("저장한 표기를 확인하거나 직접 수정합니다")
        header.addWidget(self.tools)
        header.addWidget(self.edit_rules)
        self.heading = QLabel("받아쓴 내용을 고친 뒤 복사해 원하는 곳에 붙여넣으세요.")
        self.heading.setWordWrap(True)
        layout.addWidget(self.heading)

        actions = QHBoxLayout()
        layout.addLayout(actions)
        self.apply_rules = QPushButton("사전 적용")
        self.apply_rules.clicked.connect(self.apply_dictionary)
        self.number = QPushButton("목록 정리")
        self.number.clicked.connect(
            lambda: self.transform(formatting.numbered_list, "목록 정리")
        )
        self.clean = QPushButton("반복·추임새 제거")
        self.clean.clicked.connect(
            lambda: self.transform(formatting.clean_speech, "말 정리")
        )
        self.number.setToolTip("‘첫째 로그 확인 둘째 테스트’를 번호 목록으로 바꿉니다")
        self.clean.setToolTip("‘음, 이거 이거 확인’을 ‘이거 확인’으로 바꿉니다")
        self.apply_rules.setToolTip("저장한 표기를 현재 문장에 다시 적용합니다")
        for button in (self.number, self.clean, self.apply_rules):
            actions.addWidget(button)
            button.hide()
            self.tools.toggled.connect(button.setVisible)

        self.tools.toggled.connect(
            lambda visible: visible and self.edit_rules.setChecked(False)
        )
        self.edit_rules.toggled.connect(
            lambda visible: visible and self.tools.setChecked(False)
        )
        self.rules = QPlainTextEdit()
        self.rules.setAccessibleName("표기 사전")
        self.rules.setPlaceholderText(
            "한 줄에 한 쌍씩 입력하세요. 예시\n도커 컴포즈 => Docker Compose\nPTS => TTS"
        )
        self.rules.setMaximumHeight(112)
        layout.addWidget(self.rules)
        self.save = QPushButton("사전 저장 후 적용")
        self.save.clicked.connect(self.save_dictionary)
        layout.addWidget(self.save, alignment=Qt.AlignRight)
        for widget in (self.rules, self.save):
            widget.hide()
            self.edit_rules.toggled.connect(widget.setVisible)
        self.feedback = QLabel(objectName="feedback", wordWrap=True)
        self.feedback.setTextFormat(Qt.PlainText)
        layout.addWidget(self.feedback)
        self.editor = QPlainTextEdit(original)
        self.editor.setAccessibleName("받아쓴 문장")
        self.editor.setMinimumHeight(104)
        layout.addWidget(self.editor, 1)

        changes = QHBoxLayout()
        layout.addLayout(changes)
        self.hint = QLabel(wordWrap=True)
        self.pair = QLabel(objectName="pair", wordWrap=True)
        self.declined = set()
        self.choices = QListWidget()
        self.choices.setAccessibleName("등록할 표기 선택")
        self.choices.setSelectionMode(QListWidget.NoSelection)
        self.choices.itemChanged.connect(self.choice_changed)
        for widget in (self.hint, self.pair, self.choices):
            changes.addWidget(widget, 1)
        self.learn = QCheckBox("복사 시 자동 등록", checked=True)
        changes.addWidget(self.learn)
        self.register = QPushButton("사전에 등록", objectName="register")
        self.register.setShortcut("Ctrl+S")
        self.register.setToolTip(
            "선택한 표기를 저장하고 이 초안에도 적용합니다 (Ctrl+S)"
        )
        self.register.clicked.connect(self.register_changes)
        changes.addWidget(self.register)
        self.notice = QLabel(objectName="notice", wordWrap=True)
        layout.addWidget(self.notice)
        footer = QHBoxLayout()
        layout.addLayout(footer)
        self.reset = QPushButton("원문 복원")
        self.reset.clicked.connect(self.restore)
        self.discard = QPushButton("폐기")
        self.discard.clicked.connect(self.reject)
        self.copy = QPushButton("복사 후 닫기", objectName="copy")
        self.copy.clicked.connect(self.copy_once)
        for button in self.findChildren(QPushButton):
            button.setAutoDefault(False)
        for button in (self.reset, self.discard, self.copy):
            footer.addWidget(button)
        footer.insertStretch(1)
        self.highlight = style_review(self)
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
        self.feedback.hide()
        try:
            self.saved = formatting.SPELLING.read_text(encoding="utf-8")
        except FileNotFoundError:
            pass
        except (OSError, UnicodeError):
            self.message("표기 사전을 읽을 수 없습니다. 원문을 유지합니다.")
            self.edit_rules.setEnabled(False)
            self.apply_rules.setEnabled(False)
        self.rules.setPlainText(self.saved)
        if self.recent_count:
            self.transform(formatting.polish, "문장 정리", initial=True)
        if self.saved.strip():
            self.apply_dictionary(initial=True)
        self.baseline = self.editor.toPlainText()
        self.editor.textChanged.connect(self.edited)
        self.rules.textChanged.connect(self.edited)
        self.preview_correction()
        if recent_count:
            self.mark_history(recent_count, warning)
        self.editor.setFocus()

    def message(self, text):
        self.feedback.setText(text)
        self.feedback.setVisible(bool(text))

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

    def mark_history(self, count, warning):
        if not warning:
            self.committed = self.editor.toPlainText()
        self.setWindowTitle("nirm · 최근 받아쓰기")
        self.title.setText(f"최근 받아쓰기  {count}문장")
        self.heading.setText(
            warning
            or "최근 10분 동안 받아쓴 문장입니다. 여러 줄을 고친 뒤 표기를 한 번에 등록하세요."
        )
        self.discard.setText("닫기")
        self.copy.setText("전체 복사 후 닫기")
        self.resize(self.width(), 480 + min(count - 1, 6) * 18)
        self.editor.moveCursor(QTextCursor.End)

    def can_replace(self):
        return (
            self.committed is not None
            and self.editor.toPlainText() == self.committed
            and self.rules.toPlainText() == self.saved
            and not self.edit_rules.isChecked()
        )

    def edited(self):
        self.message("")
        self.preview_correction()

    def preview_correction(self):
        text = self.editor.toPlainText()
        self.candidate = None
        self.learn.hide()
        self.editor.setExtraSelections([])
        self.choices.clear()
        self.choices.hide()
        self.pair.hide()
        self.hint.show()
        self.register.setEnabled(False)
        if not self.edit_rules.isEnabled():
            self.hint.setText("사전을 사용할 수 없습니다.")
            return
        if self.rules.toPlainText() != self.saved:
            self.hint.setText("먼저 편집 중인 사전을 저장하세요.")
            return
        try:
            rules = formatting.dictionary(self.saved)
        except ValueError:
            self.hint.setText("표기 사전의 입력 형식을 확인하세요.")
            return
        if len(rules) >= 256:
            self.hint.setText(
                "표기 사전이 가득 찼습니다. 사용하지 않는 표기를 지워 주세요."
            )
            return
        if max(len(self.baseline), len(text)) > 8192:
            self.hint.setText("긴 초안은 표기 사전에서 직접 등록하세요.")
            return
        detected = formatting.corrections(self.baseline, text)
        pairs = [p for p in detected if p[0] not in rules and p[1] not in rules]
        if not pairs:
            hint = "문장에서 단어를 고치면 바뀐 표기가 여기에 표시됩니다."
            if detected:
                hint = "이미 등록된 표기는 표기 사전에서 수정하세요."
            elif self.baseline != text:
                hint = "등록할 표기를 찾지 못했습니다. 표기 사전에서 직접 추가할 수 있습니다."
            self.hint.setText(hint)
            return
        if len(pairs) > 256 - len(rules):
            self.hint.setText("등록할 표기가 남은 사전 용량을 초과합니다.")
            return
        self.hint.hide()
        if len(pairs) == 1 and pairs[0] not in self.declined:
            self.candidate = source, target = pairs[0]
            remaining = len(formatting.term_pattern([source]).findall(text))
            suffix = f"    ·    남은 {remaining}곳도 변경" if remaining else ""
            self.pair.setText(f"{source}   →   {target}{suffix}")
            self.pair.show()
            self.learn.setVisible(
                formatting.correction(self.baseline, text) == self.candidate
            )
        else:
            for source, target in pairs:
                item = QListWidgetItem(f"{source}   →   {target}")
                item.setData(Qt.UserRole, (source, target))
                item.setCheckState(
                    Qt.Unchecked if (source, target) in self.declined else Qt.Checked
                )
                self.choices.addItem(item)
            self.choices.setFixedHeight(
                self.choices.sizeHintForRow(0) * min(len(pairs), 3) + 4
            )
            self.choices.show()
        self.update_register()

    def selected_pairs(self):
        if self.candidate:
            return [self.candidate]
        items = (self.choices.item(i) for i in range(self.choices.count()))
        return [
            item.data(Qt.UserRole) for item in items if item.checkState() == Qt.Checked
        ]

    def choice_changed(self, item):
        pair = tuple(item.data(Qt.UserRole))
        if item.checkState() == Qt.Checked:
            self.declined.discard(pair)
        else:
            self.declined.add(pair)
        self.update_register()

    def update_register(self):
        pairs = self.selected_pairs()
        self.register.setEnabled(bool(pairs))
        selections = []
        if pairs:
            text = self.editor.toPlainText()
            # Qt indexes by UTF-16 code unit, including for text after an emoji.
            pattern = formatting.term_pattern({target for _, target in pairs})
            for match in pattern.finditer(text):
                start = len(text[: match.start()].encode("utf-16-le")) // 2
                selection = QTextEdit.ExtraSelection()
                selection.cursor = self.editor.textCursor()
                selection.cursor.setPosition(start)
                selection.cursor.setPosition(
                    start + len(match[0]), QTextCursor.KeepAnchor
                )
                selection.format.setBackground(self.highlight)
                selections.append(selection)
        self.editor.setExtraSelections(selections)

    def append_rules(self, pairs):
        lines = [self.saved.rstrip()] if self.saved.strip() else []
        lines.extend(f"{source} => {target}" for source, target in pairs)
        return self.store_rules("\n".join(lines))

    def register_changes(self):
        pairs = self.selected_pairs()
        if not pairs or not self.append_rules(pairs):
            return
        self.rules.setPlainText(self.saved)
        self.transform(lambda text: formatting.spelling(text, dict(pairs)), "사전 적용")
        self.baseline = self.editor.toPlainText()
        self.preview_correction()
        label = (
            f"{pairs[0][0]} → {pairs[0][1]}"
            if len(pairs) == 1
            else f"표기 {len(pairs)}개"
        )
        self.message("")
        self.hint.setText(f"{label} 등록 완료. 다음 받아쓰기에도 적용됩니다.")
        self.editor.setFocus()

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
            self.message(str(exc))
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

    def apply_dictionary(self, *, initial=False):
        if not self.saved.strip():
            self.message("표기 사전이 비어 있습니다.")
            return
        try:
            rules = formatting.dictionary(self.saved)
        except ValueError as exc:
            self.message(str(exc))
            return
        self.transform(
            lambda text: formatting.spelling(text, rules), "사전 적용", initial
        )

    def restore(self):
        self.baseline = self.original
        self.declined.clear()
        self.editor.setPlainText(self.original)
        self.message("원문을 복원했습니다. 저장한 표기는 사전에 남습니다.")

    def transform(self, operation, label, initial=False):
        text = self.editor.toPlainText()
        if self.recent_count:
            result = "\n".join(
                line if formatting.has_warning(line) else operation(line)
                for line in text.split("\n")
            )
        elif formatting.has_warning(text):
            self.message("누락 또는 경계 표시가 있는 초안은 먼저 직접 확인하세요.")
            return
        else:
            result = operation(text)
        if text == result:
            if not initial:
                self.message(f"{label} · 바뀐 내용이 없습니다.")
            return
        cursor = self.editor.textCursor()
        cursor.select(QTextCursor.Document)
        cursor.insertText(result)
        if not initial:
            self.message(f"{label} 완료 · Ctrl+Z로 한 단계 되돌릴 수 있습니다.")
            self.editor.setFocus()

    def changed(self):
        text = self.editor.toPlainText()
        self.copy.setEnabled(bool(text.strip()))
        self.reset.setEnabled(text != self.original)
        self.notice.setText(
            "10분간 편집하지 않으면 초안이 사라집니다. 복사한 내용은 클립보드 기록에 남을 수 있습니다."
        )
        self.warning.start(540000)
        self.expiry.start(600000)

    def copy_once(self):
        if self.isVisible() and self.copy.isEnabled():
            if self.candidate and self.learn.isVisible() and self.learn.isChecked():
                if not self.append_rules([self.candidate]):
                    self.learn.setChecked(False)
                    return
            self.copy.setEnabled(False)
            QApplication.clipboard().setText(self.editor.toPlainText())
            self.accept()
