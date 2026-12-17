"""Replay isolated utterances, padding silence removed by record.py."""
import argparse
from pathlib import Path
import wave
import time
import os
import queue
import threading
import numpy as np

from voice_stream import Segmenter, decode, load


def compare(clips):
    os.environ["HF_HUB_OFFLINE"] = "1"
    infer = load("cohere")
    infer(np.zeros(16000, np.float32))
    base = Segmenter()
    vad = Segmenter(adaptive=True)
    jobs = queue.Queue()
    threading.Thread(target=decode, args=(jobs, infer), daemon=True).start()
    for idx, clip in enumerate(clips, 1):
        expected = [infer(x) for _, x in replay(base, clip, 30)]
        print(idx, expected, flush=True)
        vad.reset()
        start = time.monotonic()
        for i, frame in enumerate(clip):
            time.sleep(max(0, start+i*.032-time.monotonic()))
            job = vad.feed(frame)
            if job:
                kind, audio, quiet = job
                jobs.put((idx, kind, audio, time.monotonic()-quiet*.032, vad.endpoint))
        if vad.active or not jobs.empty():
            raise RuntimeError("Replay did not finish")


def frames(path):
    with wave.open(str(path)) as wav:
        x = np.frombuffer(wav.readframes(wav.getnframes()), "<i2").astype("float32")/32768
    x = np.pad(x, (0, 24000))
    return [x[i:i+512] for i in range(0,len(x)-511,512)]


def replay(vad, clip, silence):
    vad.silence = silence
    vad.reset()
    for i, frame in enumerate(clip):
        job = vad.feed(frame)
        if job and job[0] == "final":
            yield i, job[1]


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("folder", type=Path)
    parser.add_argument("--compare", action="store_true")
    args = parser.parse_args()
    vad = Segmenter()
    clips = [frames(p) for p in sorted(args.folder.glob("*.wav"))]
    assert clips
    if args.compare:
        compare(clips)
        raise SystemExit
    last = None
    for n in range(7,31):
        counts = [len(list(replay(vad, clip, n))) for clip in clips]
        if counts != last:
            print(n*32, counts)
            last = counts
