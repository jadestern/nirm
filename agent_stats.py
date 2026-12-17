"""Local per-turn timings. Never store audio, transcripts or window metadata."""
from collections import Counter
from contextlib import closing
import math
import os
from pathlib import Path
import sqlite3
import time


def connect():
    directory = Path(os.getenv("XDG_STATE_HOME") or Path.home()/".local/state") / "nirm"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    path = directory / "commands.sqlite3"
    path.touch(mode=0o600, exist_ok=True)
    db = sqlite3.connect(path, timeout=.5)
    db.row_factory = sqlite3.Row
    db.execute("""CREATE TABLE IF NOT EXISTS turns(
        id INTEGER PRIMARY KEY, created TEXT DEFAULT CURRENT_TIMESTAMP,
        command TEXT, outcome TEXT, total_ms REAL, setup_ms REAL,
        listen_ms REAL, recognize_ms REAL, action_ms REAL)""")
    return db


class Turn:
    def __init__(self):
        # Include the shell and interpreter startup, then use monotonic time.
        start = os.getenv("NIRM_TOGGLE_START")
        boot = max(0, time.time() - float(start)) if start else 0
        self.started = time.monotonic() - boot
        self.marks = {}
        self.command = "unknown"

    def mark(self, stage):
        self.marks[stage] = time.monotonic()

    def finish(self, outcome):
        end = time.monotonic()
        total = (end - self.started) * 1000
        points = [self.started] + [self.marks.get(s, end) for s in ("listen", "recognize", "action")] + [end]
        durations = [(b-a)*1000 for a, b in zip(points, points[1:])]
        with closing(connect()) as db, db:
            db.execute("""INSERT INTO turns(command,outcome,total_ms,setup_ms,listen_ms,recognize_ms,action_ms)
                          VALUES(?,?,?,?,?,?,?)""", (self.command, outcome, total, *durations))
        return total / 1000


def report():
    with closing(connect()) as db:
        rows = db.execute("SELECT *,datetime(created,'localtime') AS local_time FROM turns ORDER BY id DESC").fetchall()
    if not rows:
        return "아직 기록된 음성 명령이 없습니다."
    counts = Counter(row["outcome"] for row in rows)
    lines = [f"전체 {len(rows)}건 · " + " · ".join(f"{k} {v}" for k, v in counts.items())]
    done = [r for r in rows if r["outcome"] == "success"]
    if done:
        lines.append(f"실제 조작 성공 {len(done)}건 · P50 / P95 (ms)")
        for field, label in (("total", "전체"), ("setup", "준비"), ("listen", "듣기"),
                             ("recognize", "인식 대기"), ("action", "조작 및 재조회")):
            values = sorted(row[field+"_ms"] for row in done)
            median, high = (values[math.ceil(len(values)*p)-1] for p in (.5, .95))
            lines.append(f"{label}  {median:.1f} / {high:.1f}")
    lines.append("최근 10건 · 현지 시간 / 명령 / 결과 / 총 시간 / 조작 및 재조회")
    for r in rows[:10]:
        lines.append(f"{r['local_time']}  {r['command']}  {r['outcome']}  "
                     f"{r['total_ms']/1000:.2f}초  {r['action_ms']:.1f}ms")
    return "\n".join(lines)


if __name__ == "__main__":
    print(report())
