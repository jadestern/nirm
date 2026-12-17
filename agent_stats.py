"""Private local history for the nested agent only. No host dictation data."""

import argparse
from collections import Counter
from contextlib import closing
import math
import os
from pathlib import Path
import sqlite3
import subprocess
import time


def connect():
    directory = Path(os.getenv("XDG_STATE_HOME") or Path.home() / ".local/state") / "nirm"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    path = directory / "commands.sqlite3"
    # Keep old timings in place. A separate table avoids fetching recordings in reports.
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        os.fchmod(fd, 0o600)
    finally:
        os.close(fd)
    db = sqlite3.connect(path, timeout=2)
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("PRAGMA secure_delete=ON")
    db.execute("""CREATE TABLE IF NOT EXISTS turns(
        id INTEGER PRIMARY KEY, created TEXT DEFAULT CURRENT_TIMESTAMP,
        command TEXT, outcome TEXT, total_ms REAL, setup_ms REAL,
        listen_ms REAL, recognize_ms REAL, action_ms REAL)""")
    db.execute("""CREATE TABLE IF NOT EXISTS utterances(
        turn_id INTEGER PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
        transcript TEXT NOT NULL, partial INTEGER NOT NULL DEFAULT 0,
        reviewed INTEGER NOT NULL DEFAULT 0, correction TEXT,
        pcm_s16le_16k BLOB)""")
    return db


class Turn:
    def __init__(self):
        # Include the shell and interpreter startup, then use monotonic time.
        start = os.getenv("NIRM_TOGGLE_START")
        boot = max(0, time.time() - float(start)) if start else 0
        self.started = time.monotonic() - boot
        self.marks = {}
        self.command = "unknown"
        self.pcm = bytearray()
        self.transcript = ""
        self.preview = ""

    def mark(self, stage):
        self.marks[stage] = time.monotonic()

    def finish(self, outcome):
        end = time.monotonic()
        total = (end - self.started) * 1000
        points = (
            [self.started] + [self.marks.get(s, end) for s in ("listen", "recognize", "action")] + [end]
        )
        durations = [(b - a) * 1000 for a, b in zip(points, points[1:])]
        with closing(connect()) as db, db:
            turn_id = db.execute(
                """INSERT INTO turns(command,outcome,total_ms,setup_ms,listen_ms,recognize_ms,action_ms)
                          VALUES(?,?,?,?,?,?,?)""",
                (self.command, outcome, total, *durations),
            ).lastrowid
            text = self.transcript or self.preview
            if text or self.pcm:
                db.execute(
                    """INSERT INTO utterances(turn_id,transcript,partial,pcm_s16le_16k)
                           VALUES(?,?,?,?)""",
                    (turn_id, text, bool(text and not self.transcript), self.pcm or None),
                )
        return total / 1000


def review(turn_id, correction=None):
    """Explicitly accept or correct the transcription, independent of action success."""
    if correction is not None:
        correction = correction.strip()
        if not correction or len(correction) > 1000:
            raise ValueError("교정 문장은 1~1000자로 입력해 주세요")
    with closing(connect()) as db, db:
        if not db.execute(
            """UPDATE utterances SET reviewed=1, correction=NULLIF(?,transcript)
                WHERE turn_id=? AND (transcript!='' OR ? IS NOT NULL)""",
            (correction, turn_id, correction),
        ).rowcount:
            raise ValueError("검토할 원문이 없습니다")


def forget(turn_id):
    with closing(connect()) as db, db:
        db.execute("DELETE FROM utterances WHERE turn_id=?", (turn_id,))


def recording(turn_id):
    with closing(connect()) as db:
        row = db.execute("SELECT pcm_s16le_16k FROM utterances WHERE turn_id=?", (turn_id,)).fetchone()
    if not row or not row[0]:
        raise ValueError("저장된 원음이 없습니다")
    return row[0]


PLAY = ["paplay", "--raw", "--rate=16000", "--channels=1", "--format=s16le"]


def history(query="", group="all", limit=40, offset=0):
    where = {
        "all": "1",
        "pending": "u.reviewed=0",
        "corrected": "u.correction IS NOT NULL",
        "unknown": "t.outcome='unknown'",
    }[group]
    with closing(connect()) as db:
        return db.execute(
            f"""SELECT t.id,datetime(t.created,'localtime') AS local_time,
                t.command,t.outcome,t.total_ms,t.action_ms,u.transcript,u.partial,u.reviewed,u.correction,
                coalesce(length(u.pcm_s16le_16k),0)/32000.0 AS seconds
            FROM turns t LEFT JOIN utterances u ON t.id=u.turn_id
            WHERE {where} AND (?='' OR instr(lower(u.transcript),lower(?)) OR instr(lower(u.correction),lower(?)))
            ORDER BY t.id DESC LIMIT ? OFFSET ?""",
            (query, query, query, limit, offset),
        ).fetchall()


def summary():
    with closing(connect()) as db:
        return db.execute("""SELECT count(*) AS n, count(correction) AS corrected,
            coalesce(sum(reviewed),0) AS reviewed, coalesce(sum(length(pcm_s16le_16k)),0) AS bytes
            FROM utterances""").fetchone()


def printable(value):
    return "".join(c if c.isprintable() else " " for c in value)


def report():
    with closing(connect()) as db:
        rows = db.execute("SELECT * FROM turns ORDER BY id DESC").fetchall()
        pairs = db.execute("""SELECT transcript, correction, count(*) AS n FROM utterances
            WHERE correction IS NOT NULL AND partial=0 AND transcript!=''
            GROUP BY transcript,correction ORDER BY n DESC,max(turn_id) DESC LIMIT 8""").fetchall()
    if not rows:
        return "아직 기록된 음성 명령이 없습니다."
    counts = Counter(row["outcome"] for row in rows)
    lines = [f"전체 {len(rows)}건 · " + " · ".join(f"{k} {v}" for k, v in counts.items())]
    sums = summary()
    lines.append(
        f"검토 {sums['reviewed']}건 · 교정 {sums['corrected']}건 · 원음 {sums['bytes'] / 1e6:.2f} MB"
    )
    if pairs:
        lines.append("교정한 표현 · 인식 원문 → 의도한 문장")
        for pair in pairs:
            lines.append(
                f"{pair['n']}회  {printable(pair['transcript'])} → {printable(pair['correction'])}"
            )
    done = [r for r in rows if r["outcome"] == "success"]
    if done:
        lines.append(f"실제 조작 성공 {len(done)}건 · P50 / P95 (ms)")
        for field, label in (
            ("total", "전체"),
            ("setup", "준비"),
            ("listen", "듣기"),
            ("recognize", "인식 대기"),
            ("action", "조작 및 재조회"),
        ):
            values = sorted(row[field + "_ms"] for row in done)
            median, high = (values[math.ceil(len(values) * p) - 1] for p in (0.5, 0.95))
            lines.append(f"{label}  {median:.1f} / {high:.1f}")
    lines.append("최근 10건 · 현지 시간 / 명령 / 결과 / 총 시간 / 조작 및 재조회")
    for r in history(limit=10):
        text = printable(r["transcript"] or "")
        if r["partial"]:
            text = "(임시) " + text
        if r["correction"]:
            text += " → " + printable(r["correction"])
        lines.append(
            f"#{r['id']}  {r['local_time']}  {r['command']}  {r['outcome']}  "
            f"{r['total_ms'] / 1000:.2f}초  {r['action_ms']:.1f}ms  {text}"
        )
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--play", type=int, metavar="ID")
    action.add_argument("--correct", type=int, metavar="ID")
    args = parser.parse_args()
    try:
        if args.play:
            subprocess.run(PLAY, input=recording(args.play), check=True)
        else:
            if args.correct:
                review(args.correct, input("의도한 문장 > "))
            print(report())
    except (OSError, sqlite3.Error, ValueError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))
