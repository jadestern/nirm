"""Private SQLite history. Only the UI process imports Qt."""

import json
import os
import sqlite3
import sys
import time
from pathlib import Path

DAY = 86400


def connect(root):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if root.is_symlink() or root.stat().st_uid != os.getuid():
        raise PermissionError
    root.chmod(0o700)
    path = root / "history.sqlite"
    if path.is_symlink():
        raise PermissionError
    db = sqlite3.connect(path)
    path.chmod(0o600)
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA secure_delete=ON")
    db.executescript("""
    CREATE TABLE IF NOT EXISTS chat_models(thread TEXT PRIMARY KEY, model TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS focus(id INTEGER PRIMARY KEY, thread TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS jobs(
        id INTEGER PRIMARY KEY AUTOINCREMENT, thread TEXT NOT NULL, question TEXT NOT NULL,
        model TEXT NOT NULL, state TEXT NOT NULL, stamp INTEGER NOT NULL,
        activity TEXT NOT NULL DEFAULT '', item INTEGER UNIQUE);
    CREATE INDEX IF NOT EXISTS job_order ON jobs(thread,id);
    CREATE TABLE IF NOT EXISTS items(
        id INTEGER PRIMARY KEY AUTOINCREMENT, stamp INTEGER NOT NULL, kind TEXT NOT NULL,
        thread TEXT NOT NULL, original TEXT NOT NULL, result TEXT NOT NULL,
        edited TEXT, star INTEGER NOT NULL DEFAULT 0);
    CREATE TRIGGER IF NOT EXISTS remove_receipt AFTER DELETE ON items
    BEGIN DELETE FROM jobs WHERE item=OLD.id; END;
    CREATE INDEX IF NOT EXISTS threads ON items(thread,stamp);
    """)
    if "handoff" not in {r[1] for r in db.execute("PRAGMA table_info(items)")}:
        with db:
            db.execute("ALTER TABLE items ADD COLUMN handoff TEXT NOT NULL DEFAULT ''")
    return db


def journal(db, msg, now):
    op, *args = msg
    with db:
        db.execute("BEGIN IMMEDIATE")
        if op == "recover":
            for row in db.execute(
                "SELECT * FROM jobs WHERE state='running'"
            ).fetchall():
                finish(
                    db,
                    row["id"],
                    "failed",
                    "완료 미확인 · 자동 재실행 안 함\n" + row["activity"],
                    "",
                    now,
                )
            active = db.execute("SELECT thread FROM focus WHERE id=1").fetchone()
            if not active:
                active = db.execute(
                    "SELECT thread FROM items WHERE kind='ai' ORDER BY id DESC LIMIT 1"
                ).fetchone()
                db.execute(
                    "INSERT INTO focus VALUES(1,?)", (active[0] if active else "",)
                )
            active = active[0] if active else ""
            chats = {}
            for row in db.execute("""SELECT j.*, i.original,i.result FROM jobs j
                    LEFT JOIN items i ON i.id=j.item ORDER BY j.id"""):
                chat = chats.setdefault(row["thread"], dict(queue=[], inbox=[]))
                if row["state"] == "queued":
                    chat["queue"].append([row["id"], row["question"], row["model"]])
                else:
                    chat["inbox"].append([row["id"], row["original"], row["result"]])
            if active:
                chats.setdefault(active, dict(queue=[], inbox=[]))
            for thread, chat in chats.items():
                model = db.execute(
                    "SELECT model FROM chat_models WHERE thread=?", (thread,)
                ).fetchone()
                if model:
                    chat["model"] = model[0]
                turns = db.execute(
                    """SELECT original,result,handoff FROM items
                    WHERE thread=? AND kind='ai' ORDER BY id DESC LIMIT 10""",
                    (thread,),
                )
                chat["turns"] = [list(t) for t in turns][::-1]
            return [active, chats]
        if op == "add":
            thread, question, model = args
            return db.execute(
                """INSERT INTO jobs(thread,question,model,state,stamp)
                VALUES(?,?,?,'queued',?)""",
                (thread, question, model, now),
            ).lastrowid
        if op == "model":
            db.execute("INSERT OR REPLACE INTO chat_models VALUES(?,?)", args)
            return True
        if op == "focus":
            db.execute("INSERT OR REPLACE INTO focus VALUES(1,?)", args)
            return True
        if op == "claim":
            return (
                db.execute(
                    """UPDATE jobs SET state='running',stamp=?
                WHERE id=? AND state='queued' AND NOT EXISTS
                (SELECT 1 FROM jobs b WHERE b.thread=jobs.thread AND b.id<jobs.id
                AND b.state IN ('queued','running'))""",
                    (now, *args),
                ).rowcount
                == 1
            )
        if op == "unsent":
            return (
                db.execute(
                    "UPDATE jobs SET state='queued' WHERE id=? AND state='running'",
                    args,
                ).rowcount
                == 1
            )
        if op == "progress":
            return (
                db.execute(
                    """UPDATE jobs SET activity=?,stamp=?
                WHERE id=? AND state='running'""",
                    (args[1], now, args[0]),
                ).rowcount
                == 1
            )
        if op == "read":
            db.execute("DELETE FROM jobs WHERE id=? AND item IS NOT NULL", args)
            return True
        if op == "cancel":
            db.execute("DELETE FROM jobs WHERE thread=? AND item IS NULL", args)
            return True
        if op == "finish":
            return finish(db, *args, now)
        raise ValueError("unknown operation")


def finish(db, key, kind, answer, handoff, now):
    row = db.execute(
        "SELECT * FROM jobs WHERE id=? AND state='running'", (key,)
    ).fetchone()
    if not row:
        return False
    item = db.execute(
        """INSERT INTO items(stamp,kind,thread,original,result,handoff)
        VALUES(?,?,?,?,?,?)""",
        (now, kind, row["thread"], row["question"], answer, handoff),
    )
    db.execute(
        """UPDATE jobs SET state='unread',question='',activity='',item=?
        WHERE id=?""",
        (item.lastrowid, key),
    )
    return True


def purge(db, now):
    with db:
        db.execute("DELETE FROM jobs WHERE item IS NULL AND stamp<=?", (now - 7 * DAY,))
        db.execute(
            """DELETE FROM items WHERE NOT star AND
            ((kind='stt' AND stamp<=?) OR (kind='failed' AND stamp<=?) OR
            (kind='ai' AND thread IN (SELECT thread FROM items WHERE kind='ai'
            GROUP BY thread HAVING max(stamp)<=? AND max(star)=0)))""",
            (now - 30 * DAY, now - 7 * DAY, now - 180 * DAY),
        )


def insert(db, item, now):
    kind, thread, original, result, *extra = item
    if kind not in ("stt", "ai", "failed") or not original:
        return
    with db:
        db.execute(
            "INSERT INTO items(stamp,kind,thread,original,result,handoff) VALUES (?,?,?,?,?,?)",
            (now, kind, thread, original, result, extra[0] if extra else ""),
        )


def rows(db, tab, query):
    return db.execute(
        """SELECT * FROM items WHERE
        (?=0 OR (?=1 AND kind='ai') OR (?=2 AND kind='stt') OR (?=3 AND star))
        AND instr(lower(original||char(10)||result||char(10)||coalesce(edited,'')),lower(?))>0
        ORDER BY stamp DESC,id DESC""",
        (tab, tab, tab, tab, query),
    )


def corrections(db, row):
    import difflib

    def pair(a, b):
        if max(len(a), len(b)) > 1500:
            return None
        x, y = a.split(), b.split()
        edits = [
            (i, j, k, end)
            for op, i, j, k, end in difflib.SequenceMatcher(
                None, x, y, autojunk=False
            ).get_opcodes()
            if op != "equal"
        ]
        if len(edits) != 1:
            return None
        i, j, k, end = edits[0]
        if j - i != 1 or end - k != 1:
            return None
        old, new = (w.strip(".,!?") for w in (x[i], y[k]))
        if old == new or any(not w.isalpha() or len(w) > 80 for w in (old, new)):
            return None
        return old, new

    if row["kind"] != "stt" or not row["edited"]:
        return None
    p = pair(row["result"], row["edited"])
    if p and any(
        pair(*r) == p
        for r in db.execute(
            "SELECT result,edited FROM items WHERE id<>? AND kind='stt' AND edited IS NOT NULL AND instr(result,?)>0",
            (row["id"], p[0]),
        )
    ):
        return p


def plain(text):
    if not text.startswith("```a2ui"):
        import re

        if "```" in text:
            return text
        return re.sub(r"\*\*([^*\n]+)\*\*", r"\1", text)
    try:
        values = []
        for line in text.splitlines()[1:-1]:
            for node in (
                json.loads(line).get("updateComponents", {}).get("components", [])
            ):
                v = node.get("text") or node.get("label")
                if isinstance(v, str):
                    values.append(v)
        return "\n".join(values) or text
    except (ValueError, AttributeError, TypeError):
        return text


def window(db, spec):
    from PySide6.QtWidgets import (
        QApplication,
        QWidget,
        QPushButton,
        QTabBar,
        QLineEdit,
        QListWidget,
        QPlainTextEdit,
        QHBoxLayout,
        QVBoxLayout,
        QLabel,
        QMessageBox,
    )
    from PySide6.QtCore import Qt, QTimer

    app = QApplication.instance() or QApplication([])
    w = QWidget()
    w.setWindowTitle("니름 · 히스토리")
    w.resize(940, 590)
    w.setStyleSheet("""
    QWidget { background:#141416; color:#ededf1; font:15px sans-serif; }
    QLabel {color:#b4b5be; padding:6px;}
    QLineEdit, QListWidget, QPlainTextEdit {background:#1d1e21; padding:10px; border:1px solid #343539; border-radius:9px;}
    QPushButton, QTabBar::tab {background:#24252a;padding:10px 14px;border-radius:7px;margin:2px;}
    QPushButton:hover, QTabBar::tab:selected, QListWidget::item:selected { background:#213d38;color:#80ead1;}
    QListWidget::item {padding:10px 4px;}
    """)
    layout = QVBoxLayout(w)
    layout.setContentsMargins(20, 18, 20, 20)
    top = QHBoxLayout()
    layout.addLayout(top)
    tabs = QTabBar()
    for tab in ("전체", "AI 대화", "받아쓰기", "즐겨찾기"):
        tabs.addTab(tab)
    tabs.setCurrentIndex(spec.get("tab", 0))
    top.addWidget(tabs)
    search = QLineEdit()
    search.setPlaceholderText("기록 검색")
    search.setText(spec.get("query", ""))
    top.addWidget(search)
    main = QHBoxLayout()
    layout.addLayout(main, 1)
    listing = QListWidget()
    main.addWidget(listing, 2)
    right = QVBoxLayout()
    main.addLayout(right, 3)
    title = QLabel()
    right.addWidget(title)
    source = QPlainTextEdit()
    source.setReadOnly(True)
    right.addWidget(source, 1)
    label = QLabel()
    right.addWidget(label)
    body = QPlainTextEdit()
    right.addWidget(body, 2)
    actions = QHBoxLayout()
    right.addLayout(actions)

    def emit(event):
        print(json.dumps(event), flush=True)

    def button(text, callback):
        b = QPushButton(text)
        b.clicked.connect(callback)
        actions.addWidget(b)
        return b

    def current():
        item = listing.currentItem()
        if item:
            return db.execute(
                "SELECT * FROM items WHERE id=?", (item.data(Qt.UserRole),)
            ).fetchone()

    def show():
        row = current()
        body.clear()
        source.clear()
        title.setText("저장된 기록이 없습니다")
        label.clear()
        body.setReadOnly(True)
        for b in buttons:
            b.hide()
        if not row:
            return
        stt = row["kind"] == "stt"
        title.setText("인식 원문" if stt else "질문")
        label.setText(
            "수정본"
            if row["edited"] is not None
            else ("받아쓰기 결과" if stt else "답변")
        )
        source.setPlainText(row["original"])
        body.setPlainText(
            row["edited"] if row["edited"] is not None else plain(row["result"])
        )
        body.setReadOnly(not stt)
        for b in buttons:
            b.show()
        star.setText("★ 해제" if row["star"] else "☆ 보관")
        save.setVisible(stt)
        resume.setVisible(row["kind"] == "ai")
        p = corrections(db, row)
        register.setVisible(bool(p))
        if p:
            register.setText(f"{p[0]} → {p[1]} 등록")

    def refresh(keep=None):
        listing.blockSignals(True)
        listing.clear()
        index = 0
        for i, r in enumerate(rows(db, tabs.currentIndex(), search.text())):
            text = ("★ " if r["star"] else "") + {
                "stt": "받아쓰기",
                "ai": "AI",
                "failed": "미완료",
            }[r["kind"]]
            text += time.strftime("     %m.%d  %H:%M", time.localtime(r["stamp"]))
            listing.addItem(text + "\n" + r["original"].replace("\n", " ")[:40])
            listing.item(i).setData(Qt.UserRole, r["id"])
            if r["id"] == keep:
                index = i
        listing.setCurrentRow(index)
        listing.blockSignals(False)
        show()

    def action(op):
        r = current()
        if not r:
            return
        key = r["id"]
        if op == "resume":
            turns = db.execute(
                "SELECT original,result,handoff FROM items WHERE kind='ai' AND thread=? ORDER BY id DESC LIMIT 10",
                (r["thread"],),
            ).fetchall()
            emit(
                [
                    "resume",
                    r["thread"],
                    [[t[0][:2000], plain(t[1])[:4000]] for t in reversed(turns)],
                    turns[0][2] if turns else "",
                ]
            )
            w.close()
            return
        if op == "register":
            p = corrections(db, r)
            if p:
                emit(["register", *p])
            return
        with db:
            if op == "delete":
                if (
                    QMessageBox.question(w, "기록 삭제", "선택한 한 건을 삭제할까요?")
                    != QMessageBox.Yes
                ):
                    return
                receipt = db.execute(
                    "SELECT id FROM jobs WHERE item=?", (key,)
                ).fetchone()
                db.execute("DELETE FROM items WHERE id=?", (key,))
                if r["kind"] == "ai":
                    db.execute(
                        "UPDATE items SET handoff='' WHERE thread=?", (r["thread"],)
                    )
                if r["kind"] == "ai" or receipt:
                    emit(["deleted", r["thread"], receipt[0] if receipt else 0])
            if op == "save" and r["kind"] == "stt" and body.toPlainText().strip():
                db.execute(
                    "UPDATE items SET edited=? WHERE id=?", (body.toPlainText(), key)
                )
            if op == "star":
                db.execute("UPDATE items SET star=1-star WHERE id=?", (key,))
        refresh(key)

    star = button("☆ 보관", lambda: action("star"))
    copy = button("복사", lambda: app.clipboard().setText(body.toPlainText()))
    save = button("수정 저장", lambda: action("save"))
    register = button("등록", lambda: action("register"))
    resume = button("이어서 질문", lambda: action("resume"))
    delete = button("삭제", lambda: action("delete"))
    buttons = [star, copy, save, register, resume, delete]
    timer = QTimer(w)
    timer.setSingleShot(True)
    timer.timeout.connect(refresh)
    search.textChanged.connect(lambda: timer.start(160))
    tabs.currentChanged.connect(lambda: refresh())
    listing.currentRowChanged.connect(show)
    refresh()
    w.show()
    app.exec()


if __name__ == "__main__":
    os.umask(0o077)
    root = (
        Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state") / "nirm"
    )
    if not root.is_absolute():
        raise ValueError
    db = connect(root)
    now = int(time.time())
    purge(db, now)
    if sys.argv[1] == "journal":
        db.execute("PRAGMA busy_timeout=250")
        for line in sys.stdin:
            try:
                response = journal(db, json.loads(line), int(time.time()))
            except (ValueError, sqlite3.Error):
                response = None
            print(json.dumps(response, ensure_ascii=False), flush=True)
    elif sys.argv[1] == "recent":
        for row in db.execute(
            "SELECT * FROM items WHERE id IN (SELECT max(id) FROM items WHERE kind='ai' GROUP BY thread) ORDER BY stamp DESC,id DESC LIMIT 50"
        ):
            print(
                json.dumps(
                    [
                        row["thread"],
                        row["original"][:2000],
                        plain(row["result"])[:4000],
                        row["handoff"],
                    ]
                )
            )
    elif sys.argv[1] == "window":
        window(db, json.loads(sys.stdin.readline()))
    else:
        for line in sys.stdin:
            current = int(time.time())
            if current - now >= 3600:
                purge(db, current)
                now = current
            if line.strip():
                insert(db, json.loads(line), current)
