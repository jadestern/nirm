"""Local structured agent actions. Read a single request or a short plan from stdin."""

import json
import sys
import time
import unicodedata

from nested import Cancelled, focused, request
from vision import frame, words, label_point

GHOSTTY = "com.mitchellh.ghostty"
LAYOUT = {
    "left",
    "right",
    "grow",
    "shrink",
    "equalize",
    "maximize",
    "unmaximize",
    "fullscreen",
    "unfullscreen",
    "restore",
}
POINTER = {"move", "click", "double", "secondary", "middle", "drag", "scroll"}
ACTIONS = LAYOUT | POINTER | {"focus", "text", "key", "launch", "close", "read", "find"}


def normalize(s):
    return "".join(unicodedata.normalize("NFKC", s).casefold().split())


def target_window(status, target="current", app=None):
    rows = sorted(status["windows"], key=lambda w: w.get("column", w["x"]))
    if app:
        names = {normalize(app)}
        if names & {"고스티", "고스트티", "고스티티", "터미널", "ghostty"}:
            names.add(GHOSTTY)
        if names & {"파이어폭스", "firefox"}:
            names.update(("firefox", "firefoxdeveloperedition", "firefox-developer-edition"))
        rows = [
            w
            for w in rows
            if names.intersection(
                normalize(s or "")
                for s in (w["app_id"], (w["app_id"] or "").split(".")[-1], w.get("title"))
            )
        ]
    if target in ("left", "right"):
        rows = rows[:1] if target == "left" else rows[-1:]
    elif target == "current":
        rows = [w for w in rows if w["focused"]]
    elif target == "middle" and len(rows) % 2:
        rows = [rows[len(rows) // 2]]
    elif type(target) is int:
        rows = [w for w in rows if w["id"] == target]
    elif target != "unique":
        rows = []
    if len(rows) != 1 or min(rows[0]["width"], rows[0]["height"]) <= 0:
        raise Cancelled("대상 창을 하나로 정할 수 없습니다")
    return rows[0]


def layout(status):
    return sorted(
        (w["id"], w["app_id"], w["x"], w["y"], w["width"], w["height"]) for w in status["windows"]
    )


def check_session(session, *, strict=True):
    active = focused()
    path, before = session
    if (
        not active
        or path != active[0]
        or before["guard"]["session"] != active[1]["guard"]["session"]
        or before.get("human_input") != active[1].get("human_input")
        or (strict and (before["guard"] != active[1]["guard"] or layout(before) != layout(active[1])))
    ):
        raise Cancelled("창이나 포커스가 바뀌어 취소했습니다")
    return active


def observed(before, after, window, action, reply):
    op = action["do"]
    # A configure request can precede the client's committed geometry by several frames.
    if op in LAYOUT | {"launch", "close", "focus"} and any(
        not w.get("ready", True) for w in after["windows"] if w.get("visible", True)
    ):
        return False
    if op == "launch":
        old = {w["id"] for w in before["windows"]}
        return any(
            w["id"] not in old and w.get("pid") == reply["pid"] and w["width"] > 0
            for w in after["windows"]
        )
    current = next((w for w in after["windows"] if w["id"] == window["id"]), None)
    if op == "close":
        return current is None
    if current is None:
        return False
    if op == "focus":
        return current["focused"] and (
            not window.get("visible", True) or layout(before) == layout(after)
        )
    if op in LAYOUT:
        if not current["focused"]:
            return False
        if op in {"left", "right"}:
            return current["column"] == window["column"] + (1 if op == "right" else -1)
        if op in {"maximize", "fullscreen"}:
            return (
                current[op if op == "fullscreen" else "maximized"]
                and current["width"] == after["screen"][0]
            )
        if op == "unfullscreen":
            return not current["fullscreen"]
        if op == "unmaximize":
            return not current["maximized"]
        if op == "restore":
            return not current["fullscreen"] and not current["maximized"]
        if op == "equalize":
            widths = [w["width"] for w in after["windows"]]
            return max(widths) - min(widths) <= 1
        return current["width"] > window["width"] if op == "grow" else current["width"] < window["width"]
    if op == "click" and "at" not in action and "label" not in action:
        return current["focused"] and layout(before) == layout(after)
    # Input delivery is observable, application-specific semantics need a
    # separate assertion (e.g. find, read or inspecting the next frame).
    return reply["id"] == current["id"] and after["guard"]["revision"] >= reply["revision"]


def perform(session, action):
    op = action["do"]
    if op not in ACTIONS:
        raise Cancelled("지원하지 않는 동작입니다", "unknown")
    check_session(session)
    path, before = session
    guard = before["guard"]
    window = None
    if op == "launch":
        if action["app"] == "history":
            for existing in before["windows"]:
                if existing["app_id"] == "dev.nirm.History":
                    return perform(session, dict(do="focus", target=existing["id"]))
        if action["app"] not in before["apps"]:
            raise Cancelled("등록된 실행 앱을 찾지 못했습니다")
        reply = request(path, "launch", guard=guard, app=action["app"])
    else:
        window = target_window(before, action.get("target", "current"), action.get("app"))
        wid = window["id"]
        if op == "focus" and window["focused"]:
            return session, {"id": wid, "outcome": "noop"}
        if op in {"read", "find"}:
            if op == "read":
                result = [
                    {"text": t, "bounds": box, "confidence": score}
                    for _, t, box, score in words(frame(session, window))
                ]
            else:
                result = label_point(session, window, action["label"])
            return check_session(session), {"id": wid, "result": result}
        if op in {"focus", "click"} and "at" not in action and "label" not in action:
            reply = request(path, op, id=wid, guard=guard)
            if op == "click":
                center = (window["x"] + window["width"] // 2, window["y"] + window["height"] // 2)
                if reply != dict(id=wid, x=center[0], y=center[1]):
                    raise Cancelled("클릭 지점을 확인할 수 없습니다", "unverified")
        else:
            if op in POINTER:
                event = {"gesture": op}
                if op == "scroll":
                    event.update(dx=action.get("dx", 0), dy=action.get("dy", 0))
                if op == "drag":
                    event["to"] = action["to"]
                at = action.get("at")
                if "label" in action:
                    at = label_point(session, window, action["label"])
                    check_session(session)
                data = dict(kind="pointer", at=at, event=event)
            elif op in LAYOUT:
                data = dict(kind="layout", change=op)
            elif op == "close":
                if action.get("confirm") is not True:
                    raise Cancelled("창을 닫으려면 ‘현재 창 닫기 확인’이라고 말해 주세요")
                data = dict(kind="close", confirm=True)
            elif op == "key":
                data = dict(kind="key", keys=action["keys"])
            elif op == "text":
                data = dict(kind="text", text=action["text"])
            else:
                raise Cancelled("동작을 확인할 수 없습니다")
            reply = request(path, "act", guard=guard, id=wid, action=data)
    deadline = time.monotonic() + (6 if op == "launch" else 1.2)
    while True:
        active = check_session(session, strict=False)
        if observed(before, active[1], window, action, reply):
            return active, reply
        if time.monotonic() >= deadline:
            raise Cancelled("동작 결과를 확인할 수 없습니다", "unverified")
        time.sleep(0.04)


def validate(action):
    """Reject misspelled selectors and malformed parameters before a plan starts."""
    if (
        not isinstance(action, dict)
        or not isinstance(action.get("do"), str)
        or action["do"] not in ACTIONS
    ):
        raise Cancelled("지원하지 않는 동작입니다", "unknown")
    op = action["do"]
    fields = {"do", "app"}
    if op != "launch":
        fields.add("target")
    if op in POINTER:
        fields.update(("at", "label"))
    fields.update(
        {
            "key": ["keys"],
            "text": ["text"],
            "close": ["confirm"],
            "find": ["label"],
            "drag": ["to"],
            "scroll": ["dx", "dy"],
        }.get(op, [])
    )
    if set(action) - fields or ("at" in action and "label" in action):
        raise Cancelled("동작에 맞지 않는 옵션입니다")
    required = {"text": "text", "key": "keys", "find": "label", "launch": "app", "drag": "to"}.get(op)
    if required and required not in action:
        raise Cancelled("필수 옵션이 빠졌습니다")
    for key in ("label", "app", "text", "keys"):
        if key in action and (
            not isinstance(action[key], str)
            or not 0 < len(action[key]) <= 256
            or not action[key].isprintable()
        ):
            raise Cancelled("유효하지 않은 문자열입니다")
    for key in ("at", "to"):
        if key in action and not (
            isinstance(action[key], list)
            and len(action[key]) == 2
            and all(type(n) is int and 0 <= n < 65536 for n in action[key])
        ):
            raise Cancelled("유효하지 않은 좌표입니다")
    if op == "close" and action.get("confirm") is not True:
        raise Cancelled("창 닫기 확인이 필요합니다")
    if op == "scroll":
        delta = (action.get("dx", 0), action.get("dy", 0))
        if not any(delta) or any(type(v) is not int or abs(v) > 50 for v in delta):
            raise Cancelled("스크롤 범위를 확인해 주세요")


def show(session, stage, detail, speech=""):
    if not session:
        return
    try:
        path, status = focused() or (None, None)
        if path == session[0] and status["guard"]["session"] == session[1]["guard"]["session"]:
            request(path, "hud", guard=status["guard"], stage=stage, detail=detail, speech=speech)
    except (Cancelled, ValueError, OSError, KeyError):
        pass


def run(plan):
    session = focused()
    if not session:
        raise Cancelled("NIRM 창을 먼저 선택해 주세요")
    if not isinstance(plan, list):
        plan = [plan]
    if not 1 <= len(plan) <= 16:
        raise Cancelled("한 번에 1~16단계까지 실행할 수 있습니다")
    for item in plan:
        validate(item)
    results = []
    for i, item in enumerate(plan, 1):
        if len(plan) > 1:
            show(session, "run", f"{i}/{len(plan)} 단계", item["do"])
        try:
            session, result = perform(session, item)
        except (Cancelled, OSError):
            if len(plan) > 1:
                show(session, "stop", f"{i}/{len(plan)} 단계에서 중단", item["do"])
            raise
        results.append(result)
    if len(plan) > 1:
        show(session, "done", f"{len(plan)}단계 실행 완료")
    return results


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--status"]:
            selected = focused()
            print(json.dumps(selected[1] if selected else None, ensure_ascii=False))
        elif sys.argv[1:] == ["--frame"]:
            selected = focused()
            if not selected:
                raise Cancelled("선택된 세션 없음")
            sys.stdout.buffer.write(frame(selected, target_window(selected[1])))
        else:
            print(json.dumps(run(json.load(sys.stdin)), ensure_ascii=False))
    except (Cancelled, OSError, ValueError, TypeError, KeyError) as exc:
        sys.exit(str(exc))
