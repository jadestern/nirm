"""Use paper-read's 24 kHz Korean Phonon service, or its offline CPU plugin."""

import base64
import http.client
import io
import json
import os
import sys
import wave
from pathlib import Path


def synthesize(job):
    item = json.loads(job.read_text())["items"][0]
    dest = Path(item["wav"])
    if item["voice"] not in {
        "Yerin",
        "Jinwoo",
        "Mijin",
        "Hyesun",
        "Hyunwoo",
        "Kyungmin",
        "default",
    }:
        raise ValueError("unsupported Phonon voice")
    conn = http.client.HTTPConnection("127.0.0.1", 8765, timeout=3)
    try:
        body = {"voice": "phonon:" + item["voice"], "texts": [item["text"]]}
        conn.request(
            "POST",
            "/tts",
            json.dumps(body),
            {"X-Local-TTS": "1", "Content-Type": "application/json"},
        )
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError("local synthesis failed")
        data = base64.b64decode(
            json.loads(response.read(8_000_000))["clips"][0], validate=True
        )
        with wave.open(io.BytesIO(data), "rb") as wav:
            if (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) != (
                24000,
                1,
                2,
            ) or wav.getnframes() == 0:
                raise ValueError("bad PCM")
        dest.write_bytes(data)
    except (
        OSError,
        ValueError,
        KeyError,
        IndexError,
        http.client.HTTPException,
        wave.Error,
        EOFError,
    ):
        plugin = Path("../paper-read/plugins/tts/phonon")
        os.environ["LOCAL_TTS_PHONON_THREADS"] = "2"
        os.execv(plugin, [str(plugin), "reading", str(job)])
    finally:
        conn.close()


if __name__ == "__main__":
    synthesize(Path(sys.argv[1]))
