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
