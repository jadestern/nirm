"""Query nested NIRM sessions without consulting the host compositor."""
import json
import os
from pathlib import Path
import re
import socket


class Cancelled(Exception):
    def __init__(self, message="", outcome="cancelled"):
        super().__init__(message)
        self.outcome = outcome


def request(path, op, **fields):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(.35)
        client.connect(str(path))
        client.sendall(json.dumps(dict(op=op, **fields)).encode())
        client.shutdown(socket.SHUT_WR)
        with client.makefile("rb") as response:
            result = json.loads(response.read(4 * 1024 * 1024))
    if not isinstance(result, dict) or "error" in result:
        raise Cancelled("NIRM 요청이 거부됐습니다")
    return result


def focused():
    """None means outside. Unknown or conflicting focus must never start dictation."""
    selected = None
    for path in Path(os.environ["XDG_RUNTIME_DIR"]).glob("nirm-wayland-*.sock"):
        if not re.fullmatch(r"nirm-wayland-[0-9]+\.sock", path.name) or not path.is_socket():
            continue
        try:
            status = request(path, "status")
        except (ConnectionRefusedError, FileNotFoundError):
            continue  # stale socket
        except (OSError, ValueError) as exc:
            raise Cancelled("NIRM 포커스 확인 실패") from exc
        if status.get("host_focused") is False:
            continue
        if (status.get("host_focused") is not True or status.get("closing") is not False
                or selected is not None):
            raise Cancelled("활성 NIRM 세션을 확인할 수 없습니다")
        selected = path, status
    return selected


def allow_dictation():
    try:
        return focused() is None
    except (Cancelled, OSError, KeyError):
        return False
