"""Use only the Fcitx context captured at the start of dictation."""

from PySide6.QtDBus import QDBus, QDBusConnection, QDBusMessage


def request(method, *args):
    msg = QDBusMessage.createMethodCall(
        "org.fcitx.Fcitx5", "/stt", "dev.stt.Input1", method
    )
    msg.setAutoStartService(False)
    msg.setArguments(list(args))
    reply = QDBusConnection.sessionBus().call(msg, QDBus.Block, 400)
    if reply.type() == QDBusMessage.ReplyMessage and len(reply.arguments()) == 1:
        return reply.arguments()[0]
    return None


def focused_context():
    value = request("Focus")
    return value if isinstance(value, str) else ""


def commit_text(context, text):
    if not context or request("Commit", context, text) is not True:
        raise OSError("Fcitx5 입력을 확인할 수 없습니다.")
