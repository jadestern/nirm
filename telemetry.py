"""Local voice counters. No transcripts, raw audio, window names or exception text."""
from collections import Counter
from datetime import datetime, timedelta
import math
import os
from pathlib import Path
import sqlite3


class Metrics:
    def __init__(self):
        root = Path(os.getenv("XDG_STATE_HOME") or Path.home()/".local/state")/"nirm"
        root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = sqlite3.connect(root/"voice.sqlite3", timeout=.3)
        self.db.row_factory = sqlite3.Row
        with self.db:
            self.db.execute("""CREATE TABLE IF NOT EXISTS events(
                id INTEGER PRIMARY KEY, day TEXT, kind TEXT, mode INTEGER,
                chars INTEGER, inference INTEGER, latency INTEGER,
                peak INTEGER, rating INTEGER)""")
            self.db.execute("CREATE INDEX IF NOT EXISTS by_day ON events(day)")

    def add(self, kind, mode, chars=None, inference=None, latency=None, peak=None):
        with self.db:
            return self.db.execute(
                """INSERT INTO events(day,kind,mode,chars,inference,latency,peak)
                   VALUES(?,?,?,?,?,?,?)""",
                (datetime.now().date().isoformat(), kind, mode, chars, inference,
                 latency, peak)).lastrowid

    def rate(self, event_id, good):
        with self.db:
            self.db.execute("UPDATE events SET rating=? WHERE id=? AND kind='final'",
                            (good, event_id))

    def report(self, days=1):
        start = datetime.now().date() - timedelta(days=days-1)
        rows = self.db.execute("SELECT * FROM events WHERE day>=?", (start.isoformat(),)).fetchall()
        counts = Counter(r["kind"] for r in rows)
        finals = [r for r in rows if r["kind"] == "final"]
        rated = [r["rating"] for r in finals if r["rating"] is not None]
        lines = [
            f"확정 {len(finals)}건 · {sum(r['chars'] for r in finals):,}자",
            f"빈 결과 {counts['empty']}건 · 인식 오류 {counts['error']}건",
            f"입력 요청 성공 {counts['sent']}건 · 실패 {counts['failed']}건 · 본인 창 차단 {counts['blocked']}건",
            f"직접 평가 {len(rated)}건 · 맞음 {sum(rated)} · 오인식 {len(rated)-sum(rated)}",
            f"최대 음량 도달 {sum(r['peak'] >= 32767 for r in finals)}건",
        ]
        for mode, name in enumerate(("기존 960ms", "짧은 말", "자동 감지")):
            items = [r for r in finals if r["mode"] == mode]
            if not items:
                continue
            lines.extend(["", f"{name}  ·  {len(items)}건       P50 / P95"])
            for field, label in (("inference", "추론"), ("latency", "발화 종료 → 확정")):
                values = sorted(r[field] for r in items)
                p50, p95 = (values[math.ceil(len(items)*q)-1] for q in (.5, .95))
                lines.append(f"{label}   {p50:,} / {p95:,} ms")
        return "\n".join(lines)


if __name__ == "__main__":
    print(Metrics().report(7))
