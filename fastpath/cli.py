"""CLI for testing the NIRM fastpath MVP."""
from __future__ import annotations

import argparse
from pathlib import Path
import sys

from .engine import CATALOG, FastPathEngine
from .store import Store


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m fastpath",
        description="NIRM 비동기 고속 경로 학습 (Fast-Path Distillation) MVP",
    )
    parser.add_argument("--db", type=Path, default=None, help="SQLite DB 경로 (기본: ~/.local/state/nirm/fastpath.sqlite3)")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_run = sub.add_parser("run", help="액션 실행 (학습된 고속 경로 우선, 실패 시 자동 폴백)")
    p_run.add_argument("intent", choices=sorted(CATALOG), help="실행할 의도")
    p_run.add_argument("--app", default="browser", help="대상 앱 컨텍스트 (기본: browser)")
    p_run.add_argument("--dry-run", action="store_true", help="실제 OS 명령 대신 시뮬레이션 실행")
    p_run.add_argument("--no-learn", action="store_true", help="실행 후 비동기 학습 생략")

    p_learn = sub.add_parser("learn", help="수동으로 고속 경로 승격 탐색 실행")
    p_learn.add_argument("intent", choices=sorted(CATALOG))
    p_learn.add_argument("--app", default="browser")

    sub.add_parser("status", help="학습된 고속 경로와 최근 실행 이력 확인")
    sub.add_parser("reset", help="학습된 경로 및 실행 이력 초기화")

    args = parser.parse_args(argv)
    store = Store(args.db)
    engine = FastPathEngine(store)

    if args.cmd == "run":
        res = engine.run(
            intent=args.intent,
            app=args.app,
            dry_run=args.dry_run,
            async_learn=not args.no_learn,
        )
        fb = " (폴백)" if res["fallback_used"] else ""
        print(
            f"[{'OK' if res['ok'] else 'FAIL'}] {res['intent']} ({res['app']}) "
            f"-> L{res['level']} {res['strategy']}{fb} | {res['duration_ms']:.1f}ms | {res['detail']}"
        )
        engine.wait_learning()
        promoted = store.get_route(args.intent, args.app)
        if promoted and promoted["strategy"] != res["strategy"]:
            print(
                f"  ↳ [비동기 학습 완료] 다음 실행부터 L{promoted['level']} '{promoted['strategy']}' 경로로 자동 승격됩니다."
            )
        return 0 if res["ok"] else 1

    if args.cmd == "learn":
        result = engine.learn_one(args.intent, args.app)
        if result:
            print(
                f"[승격] {result['intent']} ({result['app']}): "
                f"L{result['from_level']} -> L{result['to_level']} ({result['strategy']})"
            )
        else:
            print("더 빠른 사용 가능한 경로를 찾지 못했거나 이미 최적 경로입니다.")
        return 0

    if args.cmd == "status":
        routes = store.list_routes()
        print("=== 학습된 고속 경로 (routes) ===")
        if not routes:
            print("(없음)")
        for r in routes:
            print(
                f"- {r['intent']} ({r['app']}): L{r['level']} {r['strategy']} "
                f"| 평균 {r['avg_ms']:.1f}ms | 성공 {r['successes']} / 실패 {r['failures']}"
            )
        print("\n=== 최근 실행 이력 (runs) ===")
        runs = store.recent_runs(10)
        if not runs:
            print("(없음)")
        for row in runs:
            mark = "OK" if row["ok"] else "FAIL"
            print(
                f"- #{row['id']} [{mark}] {row['intent']} ({row['app']}) "
                f"L{row['level']} {row['strategy']} | {row['duration_ms']:.1f}ms"
            )
        return 0

    if args.cmd == "reset":
        store.reset()
        print("초기화 완료.")
        return 0

    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
