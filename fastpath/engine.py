"""Fast-path execution engine with automatic fallback and async learning."""
from __future__ import annotations

from dataclasses import dataclass
import shutil
import subprocess
import threading
import time
from typing import Callable

from .store import Store


@dataclass(frozen=True)
class Strategy:
    level: int  # L4 (slow visual/mouse) -> L2 (hotkey) -> L1 (IPC/MPRIS) -> L0 (direct API)
    name: str
    description: str
    probe: Callable[[], bool]
    execute: Callable[[bool], tuple[bool, str]]


def _cmd_exists(cmd: str) -> bool:
    return shutil.which(cmd) is not None


def _run_cmd(args: list[str], dry_run: bool) -> tuple[bool, str]:
    if dry_run:
        return True, f"[dry-run] {' '.join(args)}"
    try:
        res = subprocess.run(args, capture_output=True, text=True, timeout=3)
        if res.returncode == 0:
            return True, (res.stdout.strip() or "ok")
        return False, (res.stderr.strip() or f"exit {res.returncode}")
    except (OSError, subprocess.SubprocessError) as exc:
        return False, str(exc)


def _probe_playerctl() -> bool:
    if not _cmd_exists("playerctl"):
        return False
    res = subprocess.run(["playerctl", "-l"], capture_output=True, text=True, timeout=2)
    return res.returncode == 0 and bool(res.stdout.strip())


def _slow_visual_sim(label: str, dry_run: bool) -> tuple[bool, str]:
    # Simulates L4 visual search + mouse move/click latency (~450ms)
    time.sleep(0.45)
    return True, f"L4 visual/mouse fallback ({label})" + (" [dry-run]" if dry_run else "")


# Built-in strategy catalog per intent (ordered from slowest baseline to fastest)
CATALOG: dict[str, list[Strategy]] = {
    "media.toggle": [
        Strategy(
            level=4,
            name="visual_mouse_click",
            description="화면에서 재생 버튼을 찾아 마우스로 클릭 (범용/느림)",
            probe=lambda: True,
            execute=lambda dry: _slow_visual_sim("play/pause button", dry),
        ),
        Strategy(
            level=2,
            name="hotkey_space",
            description="포커스된 브라우저에 Space 키 입력 (wtype)",
            probe=lambda: _cmd_exists("wtype"),
            execute=lambda dry: _run_cmd(["wtype", "-k", "space"], dry),
        ),
        Strategy(
            level=1,
            name="mpris_play_pause",
            description="MPRIS IPC로 즉시 재생/일시정지 (playerctl, 화면 전환 불필요)",
            probe=_probe_playerctl,
            execute=lambda dry: _run_cmd(["playerctl", "play-pause"], dry),
        ),
    ],
    "media.next": [
        Strategy(
            level=4,
            name="visual_mouse_next",
            description="화면에서 다음 곡 버튼을 찾아 클릭",
            probe=lambda: True,
            execute=lambda dry: _slow_visual_sim("next button", dry),
        ),
        Strategy(
            level=1,
            name="mpris_next",
            description="MPRIS IPC로 다음 미디어 이동 (playerctl)",
            probe=_probe_playerctl,
            execute=lambda dry: _run_cmd(["playerctl", "next"], dry),
        ),
    ],
    "workspace.down": [
        Strategy(
            level=4,
            name="visual_mouse_ws",
            description="작업공간 UI를 찾아 마우스로 전환",
            probe=lambda: True,
            execute=lambda dry: _slow_visual_sim("workspace switch", dry),
        ),
        Strategy(
            level=1,
            name="niri_ipc_ws_down",
            description="niri msg IPC로 즉시 아래 작업공간 이동",
            probe=lambda: _cmd_exists("niri"),
            execute=lambda dry: _run_cmd(["niri", "msg", "action", "focus-workspace-down"], dry),
        ),
    ],
}


class FastPathEngine:
    def __init__(self, store: Store | None = None):
        self.store = store or Store()
        self._learner_threads: list[threading.Thread] = []

    def _strategies_for(self, intent: str) -> list[Strategy]:
        if intent not in CATALOG:
            raise ValueError(f"알 수 없는 intent: {intent} (가능: {', '.join(CATALOG)})")
        return CATALOG[intent]

    def run(
        self,
        intent: str,
        app: str = "browser",
        dry_run: bool = False,
        async_learn: bool = True,
    ) -> dict:
        strategies = self._strategies_for(intent)
        by_name = {s.name: s for s in strategies}
        route = self.store.get_route(intent, app)

        # Build execution order: promoted route first (if any), then baseline L4 fallback
        plan: list[Strategy] = []
        if route and route["strategy"] in by_name:
            plan.append(by_name[route["strategy"]])
        # Always keep baseline (highest level / slowest) as safe fallback
        baseline = max(strategies, key=lambda s: s.level)
        if not plan or plan[0].name != baseline.name:
            plan.append(baseline)

        used: Strategy | None = None
        fallback_used = False
        last_detail = ""
        elapsed_ms = 0.0

        for idx, strat in enumerate(plan):
            t0 = time.perf_counter()
            ok, detail = strat.execute(dry_run)
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            self.store.record_run(intent, app, strat.level, strat.name, elapsed_ms, ok, detail)

            if route and strat.name == route["strategy"]:
                self.store.update_route_stats(intent, app, elapsed_ms, ok)

            if ok:
                used = strat
                last_detail = detail
                fallback_used = idx > 0
                break
            else:
                # Promoted route failed -> demote so next run re-evaluates cleanly
                if route and strat.name == route["strategy"]:
                    self.store.delete_route(intent, app)
                last_detail = detail

        if async_learn and used is not None:
            t = threading.Thread(
                target=self.learn_one,
                args=(intent, app),
                daemon=False,
            )
            t.start()
            self._learner_threads.append(t)

        return {
            "intent": intent,
            "app": app,
            "ok": used is not None,
            "level": used.level if used else None,
            "strategy": used.name if used else None,
            "duration_ms": round(elapsed_ms, 2),
            "fallback_used": fallback_used,
            "detail": last_detail,
        }

    def wait_learning(self, timeout: float = 2.0) -> None:
        for t in self._learner_threads:
            t.join(timeout=timeout)
        self._learner_threads.clear()

    def learn_one(self, intent: str, app: str = "browser") -> dict | None:
        """Asynchronously inspect faster strategies (lower L) and promote the fastest working one."""
        strategies = self._strategies_for(intent)
        current = self.store.get_route(intent, app)
        current_level = current["level"] if current else max(s.level for s in strategies)

        # Sort from fastest (lowest level) to slowest
        candidates = sorted(strategies, key=lambda s: s.level)
        for cand in candidates:
            if cand.level >= current_level:
                continue
            if cand.probe():
                self.store.set_route(intent, app, cand.level, cand.name)
                return {
                    "intent": intent,
                    "app": app,
                    "from_level": current_level,
                    "to_level": cand.level,
                    "strategy": cand.name,
                }
        return None
