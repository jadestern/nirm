"""Colors and controls local to the STT review window."""

from PySide6.QtCore import Qt, QSize
from PySide6.QtGui import QColor, QFontDatabase, QIcon, QPainter, QPixmap
from PySide6.QtSvg import QSvgRenderer

_PATHS = {
    "voice": "M3 10v4 M7.5 6v12 M12 2v20 M16.5 7v10 M21 9v6",
    "book": "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14",
    "edit": "M3 6h18M3 12h11M3 18h6M14 17l5-5 2 2-5 5-3 1z",
    "reset": "M3 11a9 9 0 1 1 2 7M3 5v6h6",
    "copy": "M9 9h12v12H9zM15 6V3H3v12h3",
}


def icon(name, color, size=16):
    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="{_PATHS[name]}" stroke="{color}" fill="none" stroke-width="2"
              stroke-linejoin="round" stroke-linecap="round"/></svg>"""
    image = QPixmap(2 * size, 2 * size)
    image.fill(Qt.transparent)
    painter = QPainter(image)
    QSvgRenderer(svg.encode()).render(painter)
    painter.end()
    image.setDevicePixelRatio(2)
    return QIcon(image)


def style_review(dialog):
    dark = dialog.palette().window().color().lightness() < 128
    paper, ink, muted, line, accent, tint, on_primary = (
        (
            "#192126",
            "#f1f6f8",
            "#b3c2cb",
            "#43535d",
            "#80e1d2",
            "#203d3b",
            "#102c2a",
        )
        if dark
        else (
            "#ffffff",
            "#182334",
            "#526478",
            "#d3dbe4",
            "#006b62",
            "#e0f5f0",
            "#ffffff",
        )
    )
    font = dialog.font()
    if "IBM Plex Sans KR" in QFontDatabase.families():
        font.setFamily("IBM Plex Sans KR")
    dialog.setFont(font)
    dialog.logo.setPixmap(
        icon("voice", accent, 24).pixmap(QSize(24, 24), dialog.devicePixelRatioF())
    )
    for button, name in (
        (dialog.edit_rules, "book"),
        (dialog.tools, "edit"),
        (dialog.reset, "reset"),
        (dialog.copy, "copy"),
    ):
        button.setIcon(icon(name, on_primary if name == "copy" else muted))
    dialog.setStyleSheet(f"""
        QDialog {{ background: {paper}; border: 1px solid {line}; }}
        QLabel, QCheckBox, QPushButton, QListWidget, QPlainTextEdit {{
            color: {ink}; font-size: 14px;
        }}
        QLabel {{ color: {muted}; }}
        QLabel#title {{ color: {ink}; font-size: 20px; font-weight: 700; }}
        QLabel#notice {{ font-size: 13px; }}
        QLabel#pair {{ color: {accent}; font-size: 16px; font-weight: 600; }}
        QLabel#feedback {{ color: {ink}; font-weight: 500; }}
        QPlainTextEdit, QListWidget {{
            background: {paper}; selection-color: {on_primary}; selection-background-color: {accent};
            border: 1px solid {line}; border-radius: 7px; padding: 7px; font-size: 16px;
        }}
        QPlainTextEdit:focus, QListWidget:focus {{ border-color: {accent}; }}
        QListWidget {{ border: none; padding: 0; font-size: 15px; }}
        QListWidget::item {{ padding: 3px 0; }}
        QPushButton {{
            background: transparent; border: 1px solid transparent; border-radius: 6px;
            padding: 6px 10px; font-weight: 500;
        }}
        QPushButton#register {{ color: {accent}; border-color: {accent}; font-weight: 600; }}
        QPushButton:checked, QPushButton:hover {{ background: {tint}; color: {accent}; }}
        QPushButton:focus, QCheckBox:focus {{ border: 1px solid {accent}; }}
        QPushButton:pressed {{ background: {line}; }}
        QPushButton#copy {{ background: {accent}; color: {on_primary}; padding: 8px 15px; font-weight: 600; }}
        QPushButton#copy:hover {{ background: {QColor(accent).darker(115).name()}; }}
        QPushButton#copy:focus {{ border: 2px solid {ink}; padding: 7px 14px; }}
        QPushButton:disabled {{ color: {muted}; background: transparent; }}
        QPushButton#register:disabled, QPushButton#copy:disabled {{
            color: {muted}; background: {paper}; border-color: {line};
        }}
    """)
    return QColor(tint)
