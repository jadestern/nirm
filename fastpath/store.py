"""SQLite storage for fastpath action runs and promoted routes."""
from __future__ import annotations

import os
from pathlib import Path
import sqlite3


def default_db_path() -> Path:
    env = os.getenv("NIRM_FASTPATH_DB")
    if env:
        return Path(env)
    root = Path(os.getenv("XDG_STATE_HOME") or Path.home() / ".local/state") / "nirm"
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    return root / "fastpath.sqlite3"


class Store:
    def __init__(self, path: Path | None = None):
        self.path = path or default_db_path()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.db = sqlite3.connect(self.path, timeout=1.0, check_same_thread=False)
        self.db.row_factory = sqlite3.Row
        self._init_schema()

    def _init_schema(self) -> None:
        with self.db:
            self.db.execute(
                """CREATE TABLE IF NOT EXISTS runs (
                    id INTEGER PRIMARY KEY,
                    created_at TEXT DEFAULT (datetime('now')),
                    intent TEXT NOT NULL,
                    app TEXT NOT NULL,
                    level INTEGER NOT NULL,
                    strategy TEXT NOT NULL,
                    duration_ms REAL NOT NULL,
                    ok INTEGER NOT NULL,
                    detail TEXT DEFAULT ''
                )"""
            )
            self.db.execute(
                """CREATE TABLE IF NOT EXISTS routes (
                    intent TEXT NOT NULL,
                    app TEXT NOT NULL,
                    level INTEGER NOT NULL,
                    strategy TEXT NOT NULL,
                    avg_ms REAL DEFAULT 0,
                    successes INTEGER DEFAULT 0,
                    failures INTEGER DEFAULT 0,
                    promoted_at TEXT DEFAULT (datetime('now')),
                    PRIMARY KEY (intent, app)
                )"""
            )

    def record_run(
        self,
        intent: str,
        app: str,
        level: int,
        strategy: str,
        duration_ms: float,
        ok: bool,
        detail: str = "",
    ) -> None:
        with self.db:
            self.db.execute(
                """INSERT INTO runs(intent, app, level, strategy, duration_ms, ok, detail)
                   VALUES(?, ?, ?, ?, ?, ?, ?)""",
                (intent, app, level, strategy, round(duration_ms, 2), int(ok), detail),
            )

    def get_route(self, intent: str, app: str) -> sqlite3.Row | None:
        return self.db.execute(
            "SELECT * FROM routes WHERE intent=? AND app=?", (intent, app)
        ).fetchone()

    def set_route(self, intent: str, app: str, level: int, strategy: str, avg_ms: float = 0.0) -> None:
        with self.db:
            self.db.execute(
                """INSERT INTO routes(intent, app, level, strategy, avg_ms, successes, failures, promoted_at)
                   VALUES(?, ?, ?, ?, ?, 0, 0, datetime('now'))
                   ON CONFLICT(intent, app) DO UPDATE SET
                       level=excluded.level,
                       strategy=excluded.strategy,
                       avg_ms=excluded.avg_ms,
                       failures=0,
                       promoted_at=datetime('now')""",
                (intent, app, level, strategy, round(avg_ms, 2)),
            )

    def update_route_stats(self, intent: str, app: str, duration_ms: float, ok: bool) -> None:
        row = self.get_route(intent, app)
        if not row:
            return
        with self.db:
            if ok:
                n = row["successes"] + 1
                avg = ((row["avg_ms"] * row["successes"]) + duration_ms) / n if row["successes"] else duration_ms
                self.db.execute(
                    "UPDATE routes SET successes=?, avg_ms=?, failures=0 WHERE intent=? AND app=?",
                    (n, round(avg, 2), intent, app),
                )
            else:
                self.db.execute(
                    "UPDATE routes SET failures=failures+1 WHERE intent=? AND app=?",
                    (intent, app),
                )

    def delete_route(self, intent: str, app: str) -> None:
        with self.db:
            self.db.execute("DELETE FROM routes WHERE intent=? AND app=?", (intent, app))

    def list_routes(self) -> list[sqlite3.Row]:
        return self.db.execute("SELECT * FROM routes ORDER BY intent, app").fetchall()

    def recent_runs(self, limit: int = 20) -> list[sqlite3.Row]:
        return self.db.execute(
            "SELECT * FROM runs ORDER BY id DESC LIMIT ?", (limit,)
        ).fetchall()

    def reset(self) -> None:
        with self.db:
            self.db.execute("DELETE FROM routes")
            self.db.execute("DELETE FROM runs")
