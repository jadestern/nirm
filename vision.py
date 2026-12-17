"""On-demand local observation of one nested client. No disk capture."""

import json
import re
import socket
import subprocess
import unicodedata

from nested import Cancelled


def frame(session, window):
    path, status = session
    if not window.get("visible", True):
        raise Cancelled("가려진 창은 먼저 선택해 주세요")
    data = json.dumps(dict(op="frame", id=window["id"], guard=status["guard"]))
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(2)
        client.connect(str(path))
        client.sendall(data.encode())
        client.shutdown(socket.SHUT_WR)
        with client.makefile("rb") as f:
            header = f.readline(64)
            if not re.fullmatch(rb"[0-9]+ [0-9]+\n", header):
                raise Cancelled("창 화면을 가져올 수 없습니다")
            w, h = map(int, header.split())
            if w * h > 16777216 or (w, h) != (window["width"], window["height"]):
                raise Cancelled("화면 크기가 변경되었습니다")
            pixels = f.read(w * h * 4)
    if len(pixels) != w * h * 4:
        raise Cancelled("화면이 완전히 도착하지 않았습니다")
    stride = 4 * w
    rgb = bytearray(w * h * 3)
    for y in range(h):
        row = pixels[(h - y - 1) * stride : (h - y) * stride]
        for channel in range(3):
            rgb[y * 3 * w + channel : (y + 1) * 3 * w : 3] = row[channel::4]
    return f"P6\n{w} {h}\n255\n".encode() + rgb


def words(image):
    try:
        result = subprocess.run(
            ["tesseract", "stdin", "stdout", "-l", "eng+kor", "--psm", "11", "tsv"],
            input=image,
            capture_output=True,
            timeout=4,
            check=True,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        raise Cancelled("화면 글자 인식 실패", "error") from exc
    for row in result.stdout.decode().splitlines()[1:]:
        cols = row.split("\t", 11)
        if len(cols) == 12 and cols[0] == "5" and cols[11].strip():
            yield tuple(cols[1:5]), cols[11], list(map(int, cols[6:10])), float(cols[10])


def locate(image, label):
    def normalized(s):
        return "".join(unicodedata.normalize("NFKC", s).casefold().split())

    needle = normalized(label)
    if not needle:
        raise Cancelled("화면에서 찾을 글자가 없습니다")
    items = list(words(image))
    hits = []
    for i, (line, _, box, _) in enumerate(items):
        text = ""
        x, y, w, h = box
        for group, part, (u, v, a, b), score in items[i : i + 20]:
            if group != line or score < 45:
                break
            text += normalized(part)
            if not needle.startswith(text):
                break
            if text == needle:
                hits.append([(x + u + a) // 2, (min(y, v) + max(y + h, v + b)) // 2])
                break
    if len(hits) != 1:
        raise Cancelled("일치하는 글자를 한 곳에서만 찾아야 합니다")
    return hits[0]


def label_point(session, window, label):
    # Re-read just before the click. Refuse a stale label even if the window
    # hasn't moved. Neither observed text nor pixels become executable commands.
    at = locate(frame(session, window), label)
    if locate(frame(session, window), label) != at:
        raise Cancelled("글자 위치가 바뀌어 취소했습니다")
    return at
