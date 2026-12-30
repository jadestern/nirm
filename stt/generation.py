"""Validate generated token IDs before special tokens disappear in decoding."""

from dataclasses import dataclass
import time

import numpy as np


MAX_NEW_TOKENS = 256


class Incomplete(RuntimeError):
    """The user must never receive this partial text as a successful final."""


@dataclass(frozen=True)
class Generation:
    text: str
    count: int
    eos: bool
    reason: str


def classify(text, ids, eos_id):
    # One decoder row, excluding the language prompt and any left padding.
    eos = bool(ids) and ids[-1] == eos_id
    if len(ids) >= MAX_NEW_TOKENS:
        reason = "token_limit"
    elif not eos:
        reason = "missing_eos"
    elif any(
        ids[i : i + size] * 4 == ids[i : i + size * 4]
        for size in range(8, len(ids) // 4 + 1)
        for i in range(len(ids) - size * 4 + 1)
    ):
        reason = "repetition"
    else:
        reason = "complete"
    return Generation(text.strip(), len(ids), eos, reason)


def quiet_boundary(samples):
    """Require >=160 ms of quiet in the middle third, with sound on both sides."""
    width = 320  # 20 ms
    if len(samples) < 16000 * 3:
        return None
    frames = samples[: len(samples) // width * width].reshape(-1, width)
    rms = np.sqrt(np.mean(frames**2, axis=1))
    mid = len(rms) // 2
    for i in sorted(
        range(len(rms) // 3, 2 * len(rms) // 3), key=lambda n: abs(n - mid)
    ):
        floor = min(float(rms[: i - 4].max()), float(rms[i + 4 :].max()))
        if floor >= 0.01 and rms[i - 4 : i + 4].max() < min(0.003, floor / 30):
            return i * width
    return None


def checked_transcript(generate, samples):
    """Retry at most one split. Never splice a partial answer into the retry."""
    deadline = time.monotonic() + 4
    first = generate(samples)
    if first.reason == "complete":
        return first.text
    split = quiet_boundary(samples)
    if split is None:
        raise Incomplete(first.reason)
    parts = []
    for chunk in (samples[:split], samples[split:]):
        if time.monotonic() >= deadline:
            raise Incomplete("timeout")
        result = generate(chunk)
        if result.reason != "complete" or not result.text:
            raise Incomplete(first.reason)
        parts.append(result.text)
    return " ".join(parts)
