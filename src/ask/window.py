"""Explicit niri window guidance. Never capture an output or touch the clipboard."""

import base64
import io
import json
import subprocess
import sys
import time

from PIL import Image


def eligible(win):
    app = win.get("app_id") or ""
    title = win.get("title") or ""
    deny = (
        "keepass",
        "bitwarden",
        "1password",
        "password",
        "로그인",
        "암호",
        "비밀번호",
        "인증번호",
        "은행",
        "banking",
        "pinentry",
        "private browsing",
        "시크릿",
        "nirm",
        "니름",
        "incognito",
    )
    return bool(
        app
        and win.get("id") is not None
        and not any(x in (app + " " + title).lower() for x in deny)
    )


def active():
    win = json.loads(
        subprocess.check_output(["niri", "msg", "-j", "focused-window"], timeout=2)
    )
    if not win or not eligible(win):
        raise ValueError("no eligible window")
    return win["id"], win["app_id"]


def signature(im):
    return im.convert("L").resize((192, 128)).tobytes()


def changed(a, b):
    if a is None:
        return True
    # Text-only transitions can affect less than 1% of a full window.
    # Require separate rows of changes to ignore a cursor or a single badge.
    rows = [0] * 128
    for i, (x, y) in enumerate(zip(a, b)):
        if abs(x - y) > 28:
            rows[i // 192] += 1
    count = sum(rows)
    if count > len(b) * 0.09:
        return True
    bands = [i for i, pixels in enumerate(rows) if pixels >= 5]
    return count >= 110 and len(bands) >= 6 and bands[-1] - bands[0] >= 20


def stream(key):
    import dbus
    import dbus.mainloop.glib
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import GLib, Gst

    Gst.init(None)
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    name = "org.gnome.Mutter.ScreenCast"

    def proxy(path, suffix):
        return dbus.Interface(bus.get_object(name, path), name + suffix)

    root = proxy("/org/gnome/Mutter/ScreenCast", "")
    sess = proxy(root.CreateSession(dbus.Dictionary({}, signature="sv")), ".Session")
    pipe = None
    try:
        obj = proxy(
            sess.RecordWindow(
                {"window-id": dbus.UInt64(key[0]), "cursor-mode": dbus.UInt32(0)}
            ),
            ".Stream",
        )
        nodes = []
        loop = GLib.MainLoop()

        def added(node, *_):
            nodes.append(int(node))
            loop.quit()

        bus.add_signal_receiver(
            added,
            signal_name="PipeWireStreamAdded",
            dbus_interface=name + ".Stream",
            path=obj.object_path,
        )
        bus.add_signal_receiver(
            added,
            signal_name="PipeWireStreamAddedV2",
            dbus_interface=name + ".Stream",
            path=obj.object_path,
        )
        sess.Start()
        GLib.timeout_add_seconds(5, loop.quit)
        loop.run()
        if not nodes:
            return
        pipe = Gst.parse_launch(
            f"pipewiresrc path={nodes[0]} ! "
            "glupload ! glcolorconvert ! gldownload ! videoconvert ! video/x-raw,format=RGB ! "
            "appsink name=out max-buffers=1 drop=true sync=false async=false enable-last-sample=false"
        )
        sink = pipe.get_by_name("out")
        pipe.set_state(Gst.State.PLAYING)
        start = time.monotonic()
        end = start + 120
        last = None
        sent = 0
        while time.monotonic() < end and sent < 6:
            if active() != key:
                return
            sample = sink.emit("try-pull-sample", Gst.SECOND)
            if sample is None:
                if last is None and time.monotonic() - start > 10:
                    return
                if pipe.get_bus().pop_filtered(
                    Gst.MessageType.ERROR | Gst.MessageType.EOS
                ):
                    return
                continue
            if last is None:
                # A newly connected node may deliver its cached pre-connection
                # buffer first. Keep a lone static frame, prefer a newer one.
                time.sleep(0.15)
                sample = sink.emit("try-pull-sample", 0) or sample
            info = sample.get_caps().get_structure(0)
            w, h = info.get_value("width"), info.get_value("height")
            buf = sample.get_buffer()
            if w * h > 25000000 or buf.get_size() % h:
                return
            im = Image.frombytes(
                "RGB",
                (w, h),
                buf.extract_dup(0, buf.get_size()),
                "raw",
                "RGB",
                buf.get_size() // h,
                1,
            )
            del buf, sample
            sig = signature(im)
            if changed(last, sig) and active() == key:
                last = sig
                im.thumbnail((1440, 1080))
                out = io.BytesIO()
                im.save(out, "JPEG", quality=84)
                print(base64.b64encode(out.getvalue()).decode("ascii"), flush=True)
                sent += 1
                if not sys.stdin.readline():
                    return
            else:
                # Bound processing on animated windows. After an acknowledgement
                # consume the most recent queued frame immediately.
                time.sleep(0.08)
    finally:
        if pipe is not None:
            pipe.set_state(Gst.State.NULL)
        sess.Stop()


if __name__ == "__main__":
    if sys.argv[1] == "target":
        print(json.dumps(active()))
    else:
        key = tuple(json.loads(sys.argv[1]))
        if active() == key:
            stream(key)
