"""Compose one action from a target and a verb. Never evaluate spoken code."""

import re
import unicodedata

from agent_control import normalize, target_window

SIDES = {"왼쪽": "left", "오른쪽": "right", "현재": "current", "가운데": "middle"}
APPS = {
    "파이어폭스": "firefox",
    "브라우저": "firefox",
    "터미널": "ghostty",
    "고스티": "ghostty",
    "고스트티": "ghostty",
    "편집기": "editor",
    "기록": "history",
    "음성기록": "history",
}
KEYS = {
    "엔터": "enter",
    "엔터키": "enter",
    "탭": "tab",
    "탭키": "tab",
    "이스케이프": "esc",
    "백스페이스": "backspace",
    "스페이스": "space",
    "전체선택": "ctrl+a",
    "실행취소": "ctrl+z",
    "복사": "ctrl+c",
    "붙여넣기": "ctrl+v",
    "저장": "ctrl+s",
    "찾기": "ctrl+f",
}
VERBS = {
    "선택": "focus",
    "포커스": "focus",
    "클릭": "click",
    "한번클릭": "click",
    "더블클릭": "double",
    "우클릭": "secondary",
    "최대화": "maximize",
    "최대화해제": "unmaximize",
    "전체화면": "fullscreen",
    "전체화면으로": "fullscreen",
    "풀스크린": "fullscreen",
    "전체화면해제": "unfullscreen",
    "풀스크린해제": "unfullscreen",
    "원래대로": "restore",
    "복원": "restore",
    "넓혀": "grow",
    "너비늘려": "grow",
    "좁혀": "shrink",
    "너비줄여": "shrink",
    "균등분할": "equalize",
    "왼쪽으로옮겨": "left",
    "오른쪽으로옮겨": "right",
    "닫기확인": "close",
}
LABELS = {
    "focus": "포커스 이동",
    "click": "클릭",
    "double": "더블 클릭",
    "secondary": "우클릭",
    "fullscreen": "전체 화면",
    "unfullscreen": "전체 화면 해제",
    "maximize": "최대화",
    "unmaximize": "최대화 해제",
    "restore": "배치 복원",
    "grow": "너비 늘리기",
    "shrink": "너비 줄이기",
    "equalize": "균등 분할",
    "left": "왼쪽으로 이동",
    "right": "오른쪽으로 이동",
    "text": "글자 입력",
    "key": "키 입력",
    "close": "닫기 요청",
    "scroll": "스크롤",
    "drag": "드래그",
    "move": "포인터 이동",
}


def parse(text):
    original = unicodedata.normalize("NFKC", text).strip().rstrip(".!?。")
    if match := re.fullmatch(r"(?:글자\s*|텍스트\s*)?입력[ ,:]+(.{1,256})", original):
        return {"do": "text", "text": match[1]}
    s = normalize(original)
    s = re.sub(r"(?:해)?(?:주세요|줘요|줘)$|해$", "", s)
    if match := re.fullmatch(r"(?:앱)?([\w.-]+?)(?:실행|열어)", s):
        return {"do": "launch", "app": APPS.get(match[1], match[1])}
    spec = {}
    if s in ("왼쪽으로스크롤", "오른쪽으로스크롤"):
        return dict(do="scroll", dx=-3 if s.startswith("왼") else 3, dy=0)
    prefix = re.match(
        r"(왼쪽|오른쪽|가운데|현재|[0-9]+번)(창|터미널|고스티|고스트티|ghostty|파이어폭스)?", s
    )
    if prefix:
        which, name = prefix.groups()
        spec["target"] = SIDES[which] if which in SIDES else int(which[:-1])
        if name and name != "창":
            spec["app"] = APPS.get(name, name)
        s = s[prefix.end() :]
        if s in ("으로이동", "으로옮겨", "로이동", "로옮겨", "이동", "선택"):
            return dict(spec, do="focus")
        if not name and s.startswith("클릭"):
            return None
        s = re.sub("^[을를]", "", s)
    elif match := re.fullmatch(r"앱(.+?)(선택|최대화|전체화면|클릭|복원)", s):
        spec = dict(target="unique", app=APPS.get(match[1], match[1]))
        s = match[2]
    s = re.sub(r"^에서", "", s)
    if match := re.fullmatch(r"(.{1,60})버튼(?:을)?클릭", s):
        return dict(spec, do="click", label=match[1])
    if match := re.fullmatch(r"(위|아래|왼쪽|오른쪽)(?:로|으로)?스크롤", s):
        dx, dy = {"위": (0, -3), "아래": (0, 3), "왼쪽": (-3, 0), "오른쪽": (3, 0)}[match[1]]
        return dict(spec, do="scroll", dx=dx, dy=dy)
    if match := re.fullmatch(r"좌표(\d+)[,에](\d+)(클릭|이동|우클릭)", s):
        return dict(
            spec,
            do={"클릭": "click", "이동": "move", "우클릭": "secondary"}[match[3]],
            at=[int(match[1]), int(match[2])],
        )
    if match := re.fullmatch(r"좌표(\d+),(\d+)에서(\d+),(\d+)(?:까지|으로)?드래그", s):
        return dict(
            spec, do="drag", at=[int(match[1]), int(match[2])], to=[int(match[3]), int(match[4])]
        )
    if s in VERBS:
        return dict(spec, do=VERBS[s], **({"confirm": True} if VERBS[s] == "close" else {}))
    key = re.sub("눌러$", "", s)
    if key in KEYS:
        return dict(spec, do="key", keys=KEYS[key])
    if key.startswith("단축키"):
        chord = key[3:].replace("컨트롤", "ctrl+").replace("시프트", "shift+").replace("알트", "alt+")
        for name, letter in {
            "에이": "a",
            "시": "c",
            "씨": "c",
            "브이": "v",
            "에스": "s",
            "에프": "f",
            "엘": "l",
            "티": "t",
        }.items():
            if chord.endswith("+" + name):
                chord = chord[: -len(name)] + letter
                break
        if re.fullmatch(
            r"(?:(?:ctrl|shift|alt|super)\+){0,4}(?:[a-z0-9]|f\d{1,2}|tab|enter|esc)", chord
        ):
            return dict(spec, do="key", keys=chord)
    return None


def describe(status, spec):
    if spec["do"] == "launch":
        if spec["app"] == "history":
            return "음성 기록 열기"
        return f"{spec['app']} 실행"
    w = target_window(status, spec.get("target", "current"), spec.get("app"))
    name = (w["app_id"] or "창").split(".")[-1]
    return f"{w['id']}번 {name}  ·  {LABELS[spec['do']]}"


def metric(spec):
    # Only fixed categories, never an app, label, key sequence, text or window ID.
    side = spec.get("target")
    return spec["do"] + ("-" + side if side in SIDES.values() else "")
