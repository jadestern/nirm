"""Optional Vertex voice with one complete, locally validated playback."""

import base64
import http.client
import io
import json
import os
import re
import signal
import subprocess
import sys
import wave
from pathlib import Path

CONFIG = Path("config/vertex-tts.local.json")
STYLE = (
    "Speak Korean naturally to one person, like a thoughtful personal assistant. "
    "Warm and calm, clear and slightly brisk, with a brief pause between ideas. "
    "Avoid a broadcast or scripted tone. Read only the exact transcript."
)


def safe(text):
    return 0 < len(text) <= 220 and not re.search(
        r"(?i)https?://|[\w.+-]+@|\d{6}|\d{2,3}[- ]\d{3,4}[- ]\d{4}|비밀번호|인증\s*(코드|번호)|암호|토큰|주민등록|계좌|api[ _-]?key|secret|password|bearer",
        text,
    )


def collect(response):
    # Only publish a complete stream. A failed request must not start two voices.
    pcm = bytearray()
    complete = False
    for line in response:
        if not line.startswith(b"data:"):
            continue
        data = json.loads(line[5:])
        if "error" in data:
            raise ValueError("response error")
        for result in data.get("candidates", []):
            if result.get("finishReason"):
                if result["finishReason"] != "STOP":
                    raise ValueError("interrupted")
                complete = True
            for part in result.get("content", {}).get("parts", []):
                clip = part.get("inlineData")
                if not clip:
                    continue
                mime = clip["mimeType"].lower().replace(" ", "")
                if (
                    not mime.startswith("audio/l16;")
                    or "rate=24000" not in mime.split(";")
                    or "channels=1" not in mime.split(";")
                ):
                    raise ValueError("unsupported PCM")
                pcm.extend(base64.b64decode(clip["data"], validate=True))
                if len(pcm) > 24000 * 2 * 38:
                    raise ValueError("audio too long")
    if not complete or len(pcm) < 4800 or len(pcm) % 2:
        raise ValueError("incomplete audio")
    out = io.BytesIO()
    with wave.open(out, "wb") as wav:
        wav.setparams((1, 2, 24000, 0, "NONE", ""))
        wav.writeframes(pcm)
    return out.getvalue()


def access_token():
    token = subprocess.check_output(
        ["gcloud", "auth", "application-default", "print-access-token", "--quiet"],
        timeout=1.8,
        stderr=subprocess.DEVNULL,
        text=True,
    ).strip()
    return token


def vertex(text, config):
    if config.get("model", "gemini-3.8-flash-lite-tts") != "gemini-3.8-flash-lite-tts":
        raise ValueError("model")
    project = config["project"]
    if not re.fullmatch("[a-z][a-z0-9-]{4,28}[a-z0-9]", project):
        raise ValueError("project")
    voice = config.get("voice", "Sulafat")
    if voice not in {
        "Sulafat",
        "Callirrhoe",
        "Achird",
        "Aoede",
        "Kore",
        "Vindemiatrix",
    }:
        raise ValueError("voice")
    token = (
        sys.stdin.readline().strip()
        if os.getenv("NIRM_TTS_PIPE") == "1"
        else access_token()
    )
    if not token:
        raise ValueError("authentication")
    req = {
        "contents": [
            {
                "role": "user",
                "parts": [{"text": text, "speechMetadata": {"style": STYLE}}],
            }
        ],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {"voiceConfig": {"voice": voice}},
        },
    }
    conn = http.client.HTTPSConnection("aiplatform.googleapis.com", timeout=2.8)
    try:
        conn.request(
            "POST",
            f"/v1/projects/{project}/locations/global/publishers/google/models/gemini-3.8-flash-lite-tts:streamGenerateContent?alt=sse",
            json.dumps(req),
            {"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        )
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError("unavailable")
        return collect(response)
    finally:
        conn.close()


def timeout(*_):
    raise TimeoutError


def render(job):
    item = json.loads(job.read_text())["items"][0]
    if (
        item.get("allow_cloud")
        and not os.getenv("NIRM_LOCAL_TTS")
        and CONFIG.is_file()
        and safe(item["text"])
    ):
        old = signal.signal(signal.SIGALRM, timeout)
        try:
            signal.setitimer(signal.ITIMER_REAL, 4.5)
            data = vertex(item["text"], json.loads(CONFIG.read_text()))
            Path(item["wav"]).write_bytes(data)
            return "vertex"
        except (
            OSError,
            ValueError,
            KeyError,
            TypeError,
            AttributeError,
            IndexError,
            subprocess.SubprocessError,
            http.client.HTTPException,
        ):
            job.with_suffix(".failed").touch()
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, old)
    synthesize(job)
    return "phonon"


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
        TypeError,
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
    if sys.argv[1] == "--prepare":
        print(access_token())
    else:
        render(Path(sys.argv[1]))
