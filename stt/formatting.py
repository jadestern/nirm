"""Deterministic, opt-in edits for local drafts only."""

import re
from pathlib import Path

SPELLING = Path(__file__).resolve().parents[1] / "config/spelling.local.txt"
PARTICLE = r"(?:에서는|에서도|에서|에게|으로|에는|부터|까지|은|는|이|가|을|를|의|로|에|와|과|도|만|랑)?"


def dictionary(source):
    rules = {}
    for number, line in enumerate(source.splitlines(), 1):
        if not line.strip():
            continue
        parts = [part.strip() for part in line.split("=>")]
        if (
            len(parts) != 2
            or len(rules) >= 256
            or parts[0] in rules
            or any(
                not 1 <= len(p) <= 80
                or not p.isprintable()
                or not any(c.isalnum() for c in p)
                for p in parts
            )
        ):
            raise ValueError(
                f"{number}행을 확인하세요. 중복 없이 발음 => 표기 형식으로 각 80자, 최대 256개입니다."
            )
        rules[parts[0]] = parts[1]
    return rules


def spelling(text, rules):
    if not rules:
        return text
    alternatives = "|".join(map(re.escape, sorted(rules, key=len, reverse=True)))
    match = re.compile(
        r"(?<![\w/@])(" + alternatives + r")(?=" + PARTICLE + r"(?![\w/@]))"
    )
    return match.sub(lambda m: rules[m[1]], text)


ORDINALS = "첫째 둘째 셋째 넷째 다섯째 여섯째 일곱째 여덟째 아홉째 열째".split()
COUNTS = "첫 두 세 네 다섯 여섯 일곱 여덟 아홉 열".split()
MARKER = re.compile(
    r"(?<!\S)("
    + "|".join(ORDINALS + [n + r"[ \t]*번째" for n in COUNTS])
    + r")(?:[.,:、][ \t]*|[ \t]+|$)"
)


def numbered_list(text):
    """Only turn a contiguous, unambiguous ordinal sequence into a list."""
    matches = list(MARKER.finditer(text))
    if not 2 <= len(matches) <= len(ORDINALS):
        return text
    intro = text[: matches[0].start()].rstrip()
    lines = [intro] if intro else []
    for index, mark in enumerate(matches):
        label = "".join(mark[1].split())
        if label not in (ORDINALS[index], COUNTS[index] + "번째"):
            return text
        end = matches[index + 1].start() if index + 1 < len(matches) else len(text)
        item = text[mark.end() : end].strip()
        if not item or not any(c.isalnum() for c in item):
            return text
        lines.append(f"{index + 1}. {item}")
    return "\n".join(lines)


# Keep repeated numbers, negatives, corrections, and intentional emphasis intact.
FILLER = re.compile(r"(?<!\S)(?:어+|음+|으음+|으흠)[,，]?[ \t]+(?=\S)")
REPEATABLE = (
    "이거 그거 저거 이걸 그걸 저걸 제가 저는 우리 우리가 저희가 저희는 "
    "그리고 그래서 그런데 그러면 일단 우선 이제 지금 여기 거기 이게 그게 "
    "확인하고 확인해서 부탁드려요 해주세요"
).split()
REPEATED = re.compile(
    r"(?<!\S)(" + "|".join(REPEATABLE) + r")(?:,?[ \t]+\1)+(?=$|[\s,.!?])"
)


def clean_speech(text):
    return REPEATED.sub(r"\1", FILLER.sub("", text))


def correction(before, after):
    """Suggest only one reversible Korean-to-Latin term edit."""
    if before == after or len(before) > 8192 or len(after) > 8192:
        return None
    if any(
        marker in before
        for marker in (
            "구간부터 확인 필요]",
            "[24초 경계 확인]",
            "[인식되지 않은 구간]",
        )
    ):
        return None
    old, new = before.split(), after.split()
    while old and new and old[-1] == new[-1]:
        old.pop()
        new.pop()
    i = 0
    while i < min(len(old), len(new)) and old[i] == new[i]:
        i += 1
    if not (1 <= len(old) - i <= 3 and 1 <= len(new) - i <= 3):
        return None
    left, right = " ".join(old[i:]), " ".join(new[i:])
    m = re.fullmatch(
        r"([a-zA-Z][a-zA-Z0-9_+-]*(?: [a-zA-Z][a-zA-Z0-9_+-]*){0,2})("
        + PARTICLE
        + r"[.,!?]?)",
        right,
    )
    if not m or not left.endswith(m[2]):
        return None
    source, target = left.removesuffix(m[2]), m[1]
    if (
        not re.fullmatch(r"[가-힣]{2,}(?: [가-힣]+){0,2}", source)
        or len(source) > 30
        or len(target) > 30
    ):
        return None
    if spelling(before, {source: target}) != after:
        return None
    return source, target


# Only explicit restatements of the same kind. Leave ordinary negations alone.
_RESTATE = re.compile(
    r"(?<!\w)(?:(?P<day>[월화수목금토일]요일)|"
    r"(?P<time>(?:오전 |오후 )?(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시))"
    r"[.,!?]?\s+(?:아니|정정)[,.]?\s+"
    r"(?P<new>(?(day)[월화수목금토일]요일|(?:오전 |오후 )?(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시))"
    r"(?=(?:에|로|부터|까지|은|는|이야|입니다)?(?:\W|$))"
)


def restate(text):
    def replace(match):
        new = match["new"]
        old = match["time"] or ""
        if old.startswith(("오전 ", "오후 ")) and not new.startswith(
            ("오전 ", "오후 ")
        ):
            return old[:3] + new
        return new

    return _RESTATE.sub(replace, text)
