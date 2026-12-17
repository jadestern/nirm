"""Private local correction samples. PCM is mono signed 16-bit LE, 16 kHz."""
import hashlib
import json
from pathlib import Path
import sqlite3


DB = Path.home()/".local/state/nirm/corrections.sqlite3"


def connect():
    DB.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    DB.touch(mode=0o600, exist_ok=True)
    db = sqlite3.connect(DB, timeout=.2)
    db.executescript("""
        CREATE TABLE IF NOT EXISTS pairs(old TEXT,new TEXT,n INTEGER,PRIMARY KEY(old,new));
        CREATE TABLE IF NOT EXISTS samples(
            id INTEGER PRIMARY KEY, created TEXT DEFAULT CURRENT_TIMESTAMP,
            pcm BLOB NOT NULL, original TEXT NOT NULL, corrected TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS scores(
            sample INTEGER, config TEXT, before INTEGER, after INTEGER,
            PRIMARY KEY(sample,config));
        CREATE TABLE IF NOT EXISTS live(
            id INTEGER PRIMARY KEY, created TEXT DEFAULT CURRENT_TIMESTAMP,
            pcm BLOB NOT NULL, text TEXT NOT NULL);
    """)
    return db


def fingerprint(phrases):
    return hashlib.sha256(json.dumps(phrases, sort_keys=True).encode()).hexdigest()


def evaluate_one(db, infer, phrases):
    import numpy as np
    from voice_bench import normalize, distance

    key = fingerprint(phrases)
    row = db.execute("""SELECT id,pcm,original,corrected FROM samples
        WHERE corrected<>'' AND NOT EXISTS (SELECT 1 FROM scores WHERE sample=samples.id AND config=?)
        ORDER BY id DESC LIMIT 1""", (key,)).fetchone()
    if not row:
        return False
    idx, pcm, old, target = row
    audio = np.frombuffer(pcm, "<i2").astype("float32") / 32768
    new = infer(audio, boost=bool(phrases), phrases=phrases)
    ref = normalize(target)
    with db:
        db.execute("INSERT OR IGNORE INTO scores VALUES (?,?,?,?)",
                   (idx, key, distance(ref, normalize(old)), distance(ref, normalize(new))))
    return True
