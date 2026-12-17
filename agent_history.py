"""Nested NIRM voice history. The original recording and transcript are immutable on review."""

import sqlite3
import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk, Pango  # noqa: E402

from agent_stats import PLAY, connect, forget, history, recording, review, summary  # noqa: E402

PAGE = 25
OUTCOMES = {
    "success": "완료",
    "noop": "변경 없음",
    "unknown": "명령 미인식",
    "cancelled": "취소",
    "error": "오류",
    "busy": "처리 중 요청",
    "timeout": "시간 초과",
    "unverified": "결과 미확인",
}
CSS = """
window, .root, scrolledwindow, viewport { background: #101419; color: #edf3f7; }
* { font-family: "Noto Sans CJK KR", sans-serif; font-size: 14px; }
.root { padding: 24px 30px 18px; }
.title { font-weight: 800; font-size: 26px; }
.muted { color: #a2b0c1; font-size: 13px; }
.speech { font-size: 18px; font-weight: 600; color: #f5f8fc; }
.good { color: #74e8ca; }
.warn { color: #f8bd79; }
button, entry, searchentry { background: #222933; border: 1px solid #343d49;
  color: #ecf2fa; border-radius: 9px; box-shadow: none; padding: 6px 12px; min-height: 24px; }
entry, searchentry { background: #11161d; caret-color: #76e5cb; }
entry:focus-within, searchentry:focus-within { border-color: #68cdb6; }
button:hover { background: #303c48; }
button:checked, .accent { background: #93ead5; color: #0a3329; border-color: #93ead5; font-weight: 700; }
button.accent:hover { background: #a9f6e3; }
button:disabled { color: #758397; }
button.quiet { color: #bdc9d7; background: none; border-color: transparent; }
button.quiet:hover { background: #28303a; }
button.danger { color: #ffafa4; }
.card { background: #191f27; border: 1px solid #2b333e; border-radius: 14px; padding: 15px 18px; }
.edit { padding-top: 6px; }
"""


def box(vertical=False, gap=10):
    return Gtk.Box(
        orientation=Gtk.Orientation.VERTICAL if vertical else Gtk.Orientation.HORIZONTAL, spacing=gap
    )


def label(text, style="", expand=False):
    widget = Gtk.Label(label=text, xalign=0, hexpand=expand)
    if style:
        widget.add_css_class(style)
    return widget


def button(text, callback, style=""):
    widget = Gtk.Button(label=text, valign=Gtk.Align.CENTER)
    if style:
        widget.add_css_class(style)
    widget.connect("clicked", callback)
    return widget


class History(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="NIRM · 음성 기록")
        self.set_decorated(False)
        self.set_default_size(860, 700)
        self.group = "all"
        self.offset = 0
        self.player = None
        self.connect("close-request", self.on_close)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self.key)
        self.add_controller(keys)
        root = box(True, 15)
        root.add_css_class("root")
        self.set_child(root)
        heading = box()
        heading.append(label("음성 기록", "title"))
        self.counts = label("", "muted", True)
        heading.append(self.counts)
        heading.append(button("새로고침", lambda _: self.reload()))
        heading.append(button("닫기", lambda _: self.close(), "quiet"))
        root.append(heading)
        controls = box()
        first = None
        for key, name in [
            ("all", "전체"),
            ("pending", "검토 전"),
            ("unknown", "명령 미인식"),
            ("corrected", "교정"),
        ]:
            toggle = Gtk.ToggleButton(label=name)
            if first is None:
                first = toggle
                toggle.set_active(True)
            else:
                toggle.set_group(first)
            toggle.connect("toggled", lambda b, k=key: self.filter(k) if b.get_active() else None)
            controls.append(toggle)
        self.search = Gtk.SearchEntry(hexpand=True, placeholder_text="원문 또는 교정 문장 검색")
        self.search.connect("search-changed", lambda _: self.filter(self.group))
        controls.append(self.search)
        root.append(controls)
        self.scroll = Gtk.ScrolledWindow(vexpand=True, hscrollbar_policy=Gtk.PolicyType.NEVER)
        root.append(self.scroll)
        footer = box()
        self.note = label("", "muted", True)
        self.note.set_ellipsize(Pango.EllipsizeMode.END)
        footer.append(self.note)
        self.prev = button("이전", lambda _: self.page(-PAGE))
        self.next = button("다음", lambda _: self.page(PAGE))
        footer.append(self.prev)
        footer.append(self.next)
        root.append(footer)
        self.watcher = None
        self.version = None
        self.editors = set()
        self.reload()
        self.timer = GLib.timeout_add_seconds(1, self.check_changes)

    def data_version(self):
        if self.watcher is None:
            self.watcher = connect()
        return self.watcher.execute("PRAGMA data_version").fetchone()[0]

    def check_changes(self):
        # A spoken "open history" is recorded only after this window maps.
        # Don't replace the user's edit, playback or scroll position.
        if self.player or self.editors or not self.is_active():
            return True
        try:
            changed = self.version != self.data_version()
        except (OSError, sqlite3.Error):
            return True
        if changed:
            if self.offset or self.scroll.get_vadjustment().get_value() > 0:
                self.note.set_text("새 기록이 있습니다. 새로고침을 눌러 확인하세요.")
            else:
                self.reload()
        return True

    def key(self, _controller, key, *_):
        if key == Gdk.KEY_Escape:
            self.close()
            return True
        return False

    def on_close(self, *_):
        GLib.source_remove(self.timer)
        if self.watcher:
            self.watcher.close()
        self.stop()
        return False

    def stop(self):
        if self.player:
            self.player.force_exit()
            self.play_button.set_label(self.original_label)
            self.player = None

    def play(self, button, turn_id):
        same = self.player and button == self.play_button
        self.stop()
        if same:
            return
        try:
            data = GLib.Bytes.new(recording(turn_id))
            proc = Gio.Subprocess.new(
                PLAY, Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDERR_SILENCE
            )
            self.player, self.play_button, self.original_label = proc, button, button.get_label()
            button.set_label("■  정지")
            proc.communicate_async(data, None, self.finished)
        except (GLib.Error, OSError, sqlite3.Error, ValueError):
            self.stop()
            self.note.set_text("원음을 재생할 수 없습니다. 오디오 출력을 확인해 주세요.")

    def finished(self, proc, result):
        try:
            proc.communicate_finish(result)
            ok = proc.get_successful()
        except GLib.Error:
            ok = False
        if self.player == proc:
            self.player = None
            self.play_button.set_label(self.original_label)
            if not ok:
                self.note.set_text("재생할 수 없습니다. 오디오 출력을 확인해 주세요.")

    def filter(self, group):
        self.group = group
        self.offset = 0
        self.reload()

    def page(self, delta):
        self.offset = max(0, self.offset + delta)
        self.reload()

    def save(self, turn_id, text=None):
        try:
            review(turn_id, text)
        except (OSError, ValueError, sqlite3.Error):
            self.note.set_text("문장을 확인하고 다시 저장해 주세요.")
            return
        self.reload("원문은 그대로 보존하고 검토 결과를 저장했습니다.", preserve=True)

    def card(self, row):
        panel = box(True, 7)
        panel.add_css_class("card")
        tid = row["id"]
        header = box()
        header.append(
            label(f"#{tid}   ·   {row['local_time']}   ·   {row['total_ms'] / 1000:.2f}초", "muted")
        )
        state = row["outcome"]
        header.append(
            label(OUTCOMES.get(state, state), "good" if state in ("success", "noop") else "warn", True)
        )
        if row["partial"]:
            header.append(label("임시 인식", "muted"))
        if row["reviewed"]:
            header.append(label("교정함" if row["correction"] else "원문 확인", "good"))
        if row["seconds"]:
            header.append(button(f"▶  {row['seconds']:.1f}초", lambda b: self.play(b, tid)))
        panel.append(header)
        if row["transcript"] is None:
            panel.append(label("원음과 전사 기록이 없습니다", "muted"))
            return panel
        text = label(row["transcript"] or "인식된 문장 없음", "speech")
        text.set_wrap(True)
        text.set_wrap_mode(Pango.WrapMode.WORD_CHAR)
        text.set_selectable(True)
        panel.append(text)
        if row["correction"]:
            fixed = label(f"→  {row['correction']}", "good")
            fixed.set_wrap(True)
            fixed.set_wrap_mode(Pango.WrapMode.WORD_CHAR)
            panel.append(fixed)
        actions = box()
        editor = box()
        editor.add_css_class("edit")
        entry = Gtk.Entry(hexpand=True, max_length=1000, placeholder_text="실제로 말한 문장")
        entry.set_text(row["correction"] or row["transcript"])
        entry.connect("activate", lambda e: self.save(tid, e.get_text()))
        editor.append(entry)
        editor.append(button("교정 저장", lambda _: self.save(tid, entry.get_text()), "accent"))
        editor.append(button("취소", lambda _: editing(False), "quiet"))
        editor.set_visible(False)

        def editing(active):
            editor.set_visible(active)
            actions.set_visible(not active)
            if active:
                self.editors.add(tid)
                entry.grab_focus()
                entry.select_region(0, -1)
            else:
                self.editors.discard(tid)

        def remove(b):
            if b.get_label() != "삭제 확인":
                b.set_label("삭제 확인")
                self.note.set_text("한 번 더 누르면 이 기록의 문장과 원음만 삭제됩니다.")
                return
            self.stop()
            try:
                forget(tid)
                self.reload(
                    "문장과 원음을 삭제했습니다. 소요 시간과 동작 통계는 유지됩니다.", preserve=True
                )
            except (OSError, sqlite3.Error):
                self.note.set_text("삭제하지 못했습니다.")

        actions.append(
            button("교정 수정" if row["correction"] else "문장 교정", lambda _: editing(True))
        )
        if row["transcript"] and not row["reviewed"]:
            actions.append(button("정확해요", lambda _: self.save(tid), "quiet"))
        actions.append(label("", expand=True))
        actions.append(button("삭제", remove, "quiet"))
        actions.get_last_child().add_css_class("danger")
        panel.append(actions)
        panel.append(editor)
        return panel

    def reload(self, message=None, preserve=False):
        self.stop()
        try:
            version = self.data_version()
            sums = summary()
            rows = history(self.search.get_text(), self.group, PAGE + 1, self.offset)
            if self.offset and not rows:
                self.page(-PAGE)
                return
        except (OSError, sqlite3.Error):
            self.note.set_text("기록을 읽을 수 없습니다. 다시 시도해 주세요.")
            return
        self.version = version
        self.editors.clear()
        self.counts.set_text(
            f"   검토 {sums['reviewed']} / {sums['n']}    ·    교정 {sums['corrected']}건"
        )
        self.note.set_text(
            message
            or f"이 기기에만 저장   ·   원음 {sums['bytes'] / 1e6:.2f} MB   ·   교정한 문장은 실행하지 않습니다"
        )
        self.prev.set_sensitive(self.offset > 0)
        self.next.set_sensitive(len(rows) > PAGE)
        view = box(True, 10)
        if not rows:
            view.append(label("해당하는 음성 기록이 없습니다.", "muted"))
        for row in rows[:PAGE]:
            view.append(self.card(row))
        old = self.scroll.get_vadjustment().get_value()
        self.scroll.set_child(view)
        self.scroll.get_vadjustment().set_value(old if preserve else 0)


def activate(app):
    css = Gtk.CssProvider()
    css.load_from_data(CSS.encode())
    Gtk.StyleContext.add_provider_for_display(
        Gdk.Display.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    win = History(app)
    win.maximize()
    win.present()


if __name__ == "__main__":
    app = Gtk.Application(application_id="dev.nirm.History", flags=Gio.ApplicationFlags.NON_UNIQUE)
    app.connect("activate", activate)
    app.run(None)
