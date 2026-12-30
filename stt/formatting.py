"""Deterministic, opt-in edits for local drafts only."""

import re
from difflib import SequenceMatcher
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


def term_pattern(terms):
    alternatives = "|".join(map(re.escape, sorted(terms, key=len, reverse=True)))
    return re.compile(
        r"(?<![\w/@])(" + alternatives + r")(?=" + PARTICLE + r"(?![\w/@]))"
    )


def spelling(text, rules):
    if not rules:
        return text
    return term_pattern(rules).sub(lambda m: rules[m[1]], text)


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


def has_warning(text):
    return any(
        marker in text
        for marker in (
            "구간부터 확인 필요]",
            "[24초 경계 확인]",
            "[인식되지 않은 구간]",
        )
    )


def _can_compare(before, after):
    return before != after and max(len(before), len(after)) <= 8192


def correction(before, after):
    """Only this strict, single Korean-to-Latin edit may be learned on copy."""
    if not _can_compare(before, after) or has_warning(before) or has_warning(after):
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


_LATIN = re.compile(r"""([a-zA-Z][a-zA-Z0-9_+-]{1,29})([)’”'"]?""" + PARTICLE + r")")
_PUNCTUATION = ".,!?…:;()[]{}‘’“”'\""


def _phrase_pair(left, right):
    # Explicit candidates only. Do not guess where a Korean word ends
    # and a particle begins when both spellings are Korean.
    if left == right or not all(
        2 <= len(term) <= 40
        and re.fullmatch(
            r"[가-힣A-Za-z][가-힣A-Za-z0-9_+-]*(?: [가-힣A-Za-z][가-힣A-Za-z0-9_+-]*){0,3}",
            term,
        )
        for term in (left, right)
    ):
        return None
    if not re.search("[가-힣]", left + right) or re.findall(r"\d+", left) != re.findall(
        r"\d+", right
    ):
        return None
    return left, right


def _term_pair(left, right):
    # Use the Latin side to distinguish a Korean ending from part of the word.
    match = _LATIN.fullmatch(left) or _LATIN.fullmatch(right)
    if not match:
        return _phrase_pair(left, right)
    suffix = match[2]
    if not left.endswith(suffix) or not right.endswith(suffix):
        return None
    source, target = left.removesuffix(suffix), right.removesuffix(suffix)
    if not all(
        re.fullmatch(r"[가-힣]{2,30}|[a-zA-Z][a-zA-Z0-9_+-]{1,29}", term)
        for term in (source, target)
    ):
        return None
    return source, target


def corrections(before, after):
    """Find distinct term replacements for explicit review, never infer insertions."""
    if not _can_compare(before, after):
        return []
    previous, current = before.split("\n"), after.split("\n")
    if len(previous) != len(current):
        previous, current = [before], [after]
    pairs = {}
    for old_line, new_line in zip(previous, current):
        if old_line == new_line or has_warning(old_line) or has_warning(new_line):
            continue
        for source, target in _line_pairs(old_line, new_line):
            pairs[source] = target if pairs.get(source, target) == target else None
    # Do not offer a chain or swap that would rewrite the user's own edits.
    targets = set(pairs.values())
    return [
        (source, target)
        for source, target in pairs.items()
        if target and target not in pairs and source not in targets
    ]


def _line_pairs(before, after):
    single = correction(before, after)
    if single:
        yield single
        return
    old, new = (
        [word.strip(_PUNCTUATION) for word in text.split()] for text in (before, after)
    )
    # Equal-length edits stay aligned even when a word occurs several times.
    if len(old) == len(new):
        spans = [(0, len(old), 0, len(new))]
    else:
        spans = [
            (a, b, c, d)
            for op, a, b, c, d in SequenceMatcher(None, old, new).get_opcodes()
            if op == "replace"
        ]
    for a, b, c, d in spans:
        if b - a != d - c:
            if pair := _phrase_pair(" ".join(old[a:b]), " ".join(new[c:d])):
                yield pair
            continue
        for left, right in zip(old[a:b], new[c:d]):
            if left == right:
                continue
            pair = _term_pair(left, right)
            if pair:
                yield pair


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


# A decoder may add a period even to unfinished speech. Prefer explicit Korean
# continuations and easily restated dates/times over punctuation alone.
_CONTINUATION = re.compile(
    r"(?:^|\s)(?:그리고|그래서|그런데|그러니까|그러면|하지만|왜냐하면|"
    r"예를 들어(?:서)?|일단|아니|정정|[월화수목금토일]요일|"
    r"(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시|"
    r"[가-힣]+(?:하고|해서|면서|는데|지만|거나|니까|으면|을|를|은|는))$"
)


def needs_more(text):
    return text.endswith((",", "…")) or bool(_CONTINUATION.search(text.rstrip(".!? ")))


def join_speech(before, after):
    # Remove a speculative full stop at a soft break, never a question mark.
    if needs_more(before):
        before = before.removesuffix(".")
    return before + " " + after


def polish(text):
    """Conservative local edits only. Avoid rewriting quoted text and code."""
    if has_warning(text) or any(
        c in text for c in ("`", '"', "“", "”", "://", "=>", "==", "()", "{}", "‘", "’")
    ):
        return text
    result = clean_speech(restate(text))
    return re.sub(r"(?<=[가-힣]) +([,.!?])(?=\s|$)", r"\1", result)
