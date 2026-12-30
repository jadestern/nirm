"""Exercise native GTK and Qt editors on the private Xvfb display."""
import os
import subprocess
import sys
from pathlib import Path

assert os.environ["STT_TEST_BUS"] == os.environ["DBUS_SESSION_BUS_ADDRESS"]
expected = "오늘 도커 컴포즈로 실행. Codex STT 123!"
sender = [sys.executable, str(Path(__file__).with_name("send.py")), "single"]


def focus(window):
    subprocess.run(["xdotool", "windowfocus", str(window)], check=True)


if sys.argv[1] == "gtk":
    import gi

    gi.require_version("Gtk", "3.0")
    from gi.repository import GLib, Gtk

    win = Gtk.Window()
    edit = Gtk.Entry()
    win.add(edit)
    win.show_all()
    edit.grab_focus()
    GLib.timeout_add(150, lambda: focus(win.get_window().get_xid()))
    GLib.timeout_add(500, lambda: subprocess.Popen(sender) and False)
    GLib.timeout_add(1400, Gtk.main_quit)
    Gtk.main()
    assert edit.get_text() == expected
else:
    from PySide6.QtCore import QTimer
    from PySide6.QtWidgets import QApplication, QLineEdit, QTextEdit

    app = QApplication([])
    multi = sys.argv[1] == "multiline"
    edit = QTextEdit() if multi else QLineEdit()
    if multi:
        sender[-1] = "multiline"
    edit.show()
    QTimer.singleShot(150, lambda: focus(edit.winId()))
    QTimer.singleShot(500, lambda: subprocess.Popen(sender))
    QTimer.singleShot(1400, app.quit)
    app.exec()
    if multi:
        assert edit.toPlainText() == "첫 줄\n두 번째 줄"
    else:
        assert edit.text() == expected
print("PASS", sys.argv[1])
