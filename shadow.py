"""Compare recent dictation with submitted OpenCode text, locally."""
from collections import deque
import base64
import samples
from difflib import SequenceMatcher
import json
from pathlib import Path
import re
import sqlite3
from time import monotonic
import unicodedata

from PySide6.QtCore import QStandardPaths, QTimer
from PySide6.QtNetwork import QLocalServer


def correction(original, final):
    def words(text):
        return re.findall(r"[가-힣A-Za-z0-9]+", text)

    a, b = words(original), words(final)
    edits = [op for op in SequenceMatcher(None, a, b, autojunk=False).get_opcodes()
             if op[0] != "equal"]
    if len(edits) != 1:
        return
    kind, i, j, k, l = edits[0]
    if kind != "replace" or len(a) - (j-i) < 2 or max(j-i, l-k) > 2:
        return
    old, new = "".join(a[i:j]), "".join(b[k:l])
    for suffix in ("한테", "에서", "에게", "으로", "은", "는", "이", "가", "을", "를", "에", "의"):
        if old.endswith(suffix) and new.endswith(suffix) and min(len(old), len(new)) >= len(suffix)+2:
            old, new = old[:-len(suffix)], new[:-len(suffix)]
            break
    if old == new or not all(re.fullmatch("[가-힣]{2,14}", s) for s in (old,new)):
        return
    x, y = (unicodedata.normalize("NFD", s) for s in (old,new))
    if SequenceMatcher(None, x, y).ratio() >= .65:
        return old, new


def match(chunks, text):
    # Align one contiguous edit to one utterance; don't retain adjacent speech.
    text = text.strip()
    if (" "+" ".join(chunks)).endswith(" "+text):
        return
    for start in range(len(chunks)-1, -1, -1):
        original = " ".join(chunks[start:])
        if len(original) > len(text)+15:
            break
        if abs(len(original)-len(text)) > 15:
            continue
        if original == text:
            return
        diff = SequenceMatcher(None, original, text, autojunk=False)
        if diff.ratio() < .8:
            continue
        edits = [op for op in diff.get_opcodes() if op[0] != "equal"]
        _, left, _, new_left, _ = edits[0]
        _, _, right, _, new_right = edits[-1]
        if max(right-left, new_right-new_left) > 15:
            continue
        offset = 0
        for idx in range(start, len(chunks)):
            old = chunks[idx]
            end = offset+len(old)
            if offset <= left and right <= end:
                new = text[offset:end+len(text)-len(original)]
                clean = lambda s: "".join(c for c in s if c.isalnum())
                if (clean(old) != clean(new) and len(clean(old)) >= 5
                        and SequenceMatcher(None, old, new).ratio() >= .75):
                    return idx, old, new
                return
            offset = end+1


class Shadow:
    def __init__(self):
        self.recent = deque()
        self.server = QLocalServer()
        self.server.setSocketOptions(QLocalServer.UserAccessOption)
        name = QStandardPaths.writableLocation(QStandardPaths.RuntimeLocation)+"/nirm-shadow.sock"
        QLocalServer.removeServer(name)  # tray singleton lock already held
        self.server.newConnection.connect(self.accept)
        self.server.listen(name)
        self.timer = QTimer(self.server)
        self.timer.timeout.connect(self.expire)
        self.timer.start(5000)
        self.checked = 0

    def expire(self):
        while self.recent and monotonic()-self.recent[0][0] >= 1800:
            self.recent.popleft()

    def remember(self, text, pcm):
        raw = base64.b64decode(pcm)
        self.recent.append((monotonic(), text, raw))
        try:
            with samples.connect() as db:
                db.execute("DELETE FROM live WHERE created < datetime('now','-30 minutes')")
                db.execute("INSERT INTO live(pcm,text) VALUES(?,?)", (raw, text))
        except (OSError, sqlite3.Error):
            pass

    def accept(self):
        client = self.server.nextPendingConnection()
        client.disconnected.connect(client.deleteLater)
        QTimer.singleShot(1000, client, client.abort)
        self.expire()
        if not self.recent:
            client.disconnectFromServer()
            return
        client.setReadBufferSize(16384)
        client.readyRead.connect(lambda: self.receive(client))
        client.write(b"?")

    def receive(self, client):
        if not client.canReadLine():
            return
        data = bytes(client.readLine())
        client.disconnectFromServer()
        try:
            text = json.loads(data)
            if not isinstance(text, str) or not self.recent:
                return
            self.checked += 1
            self.capture(text)
        except (ValueError, OSError, sqlite3.Error):
            return

    def save_review(self):
        self.expire()
        if not self.recent:
            return False
        _, text, pcm = self.recent.pop()
        with samples.connect() as db:
            db.execute("INSERT INTO samples(pcm,original,corrected) VALUES(?,?,?)",
                       (pcm, text, ""))
        return True

    def capture(self, text):
        self.expire()
        chunks = [s for _,s,_ in self.recent]
        result = match(chunks, text)
        if not result:
            return
        idx, old, new = result
        pair = correction(old, new)
        with samples.connect() as db:
            db.execute("INSERT INTO samples(pcm,original,corrected) VALUES(?,?,?)",
                       (self.recent[idx][2], old, new))
            if pair:
                db.execute("INSERT INTO pairs VALUES (?,?,1) ON CONFLICT(old,new) "
                           "DO UPDATE SET n=n+1", pair)
        self.recent.clear()

    def report(self):
        if not self.server.isListening():
            return "교정 수신기를 열 수 없어요."
        config = Path(__file__).parent/"config/phrases.local.json"
        key = samples.fingerprint(json.loads(config.read_text()) if config.exists() else {})
        with samples.connect() as db:
            count = db.execute("SELECT count(*) FROM samples").fetchone()[0]
            review = db.execute("SELECT count(*) FROM samples WHERE corrected=''").fetchone()[0]
            live = db.execute("SELECT count(*) FROM live WHERE created >= datetime('now','-30 minutes')").fetchone()[0]
            n, before, after = db.execute("SELECT count(*),sum(before),sum(after) FROM scores WHERE config=?", (key,)).fetchone()
            rows = db.execute("SELECT old,new,n FROM pairs ORDER BY n DESC,rowid DESC LIMIT 15")
            pairs = [f"{a} → {b}  ·  {n}회" for a,b,n in rows]
        return (f"이번 실행에서 비교한 입력: {self.checked}개\n저장된 교정 음성: {count}개 · 확인 대기: {review}개 · 재평가: {n}개\n"
                f"최근 30분 음성: {live}개\n문자 오류 합계: {before or 0} → {after or 0}\n\n"
                + ("\n".join(pairs) or "아직 교정 후보가 없어요."))
