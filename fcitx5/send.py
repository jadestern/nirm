"""Run only under scripts/test-fcitx5 in the private session."""

import os
import sys
from pathlib import Path

from PySide6.QtCore import QCoreApplication
from PySide6.QtDBus import QDBusConnection
from stt.input_method import focused_context, commit_text

app = QCoreApplication([])
assert os.environ["STT_TEST_BUS"] == os.environ["DBUS_SESSION_BUS_ADDRESS"]
assert not focused_context()
assert QDBusConnection.sessionBus().registerService("dev.stt.Dictation")
ctx = focused_context()
assert ctx
path = Path.home() / "test-context"
if sys.argv[1] == "multiline":
    commit_text(ctx, "첫 줄\n두 번째 줄")
elif sys.argv[1] == "single":
    try:
        commit_text(ctx, "not\nallowed")
    except OSError:
        pass
    else:
        raise AssertionError("single-line input accepted a newline")
    commit_text(ctx, "오늘 도커 컴포즈로 실행. Codex STT 123!")
elif sys.argv[1] == "send":
    path.write_text(ctx)
    commit_text(ctx, "오늘 도커 컴포즈로 실행. Codex STT 123!")
else:
    assert ctx != path.read_text()
    try:
        commit_text(path.read_text(), "stale")
    except OSError:
        pass
    else:
        raise AssertionError("stale context accepted")
