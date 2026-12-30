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
