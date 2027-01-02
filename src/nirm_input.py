"""One-shot Wayland input shared by Nirm and shortcut consumers."""

import subprocess as sp


def _read(command):
    return sp.check_output(command, timeout=1, stderr=sp.DEVNULL)


def read_input(*, fallback=False, images=False, clipboard_only=False, read=_read):
    """Primary selection first. Never fall through on sensitive/oversize content."""
    for primary in [False] if clipboard_only else [True, False] if fallback else [True]:
        base = ["wl-paste"] + (["--primary"] if primary else [])
        try:
            types = read([*base, "--list-types"]).decode().splitlines()
        except sp.CalledProcessError:
            if primary:
                continue
            raise
        if any(
            any(key in t.lower() for key in ("password", "secret", "sensitive"))
            for t in types
        ):
            raise PermissionError
        formats = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
        if images and not primary:
            formats.extend(["image/png", "image/jpeg"])
        for mime in formats:
            if mime not in types:
                continue
            data = read([*base, "-n", "-t", mime])
            if mime.startswith("image/"):
                if len(data) > 12_000_000:
                    raise ValueError
                return data
            text = data.decode().strip()
            if len(text) > 6000 or any(ord(c) < 32 and c not in "\n\t\r" for c in text):
                raise ValueError
            if text:
                return text
            break
    raise ValueError("no selection")


def preview(active, safe, clipboard=False):
    try:
        target = active()
        text = read_input(clipboard_only=clipboard)
        if target == active() and all(
            safe(text[i : i + 220]) for i in range(0, len(text), 180)
        ):
            return text
    except (OSError, sp.SubprocessError, ValueError):
        pass
    return ""
