"""Vertex streaming transport and isolated Phonon fallback."""

import base64
import http.client
import io
import json
import os
import re
import signal
import subprocess
import sys
import time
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


def collect(response, emit=None):
    sent = 0
    pcm = bytearray()
    complete = False
    for line in response:
        if not line.startswith(b"data:"):
            continue
        data = json.loads(line[5:])
        if "error" in data:
            raise ValueError("response error")
        for result in data.get("candidates", []):
            if complete:
                raise ValueError("unexpected data after STOP")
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
                block = base64.b64decode(clip["data"], validate=True)
                if not block or len(block) % 2:
                    raise ValueError("bad sample")
                pcm.extend(block)
                if len(pcm) > 24000 * 2 * 38:
                    raise ValueError("audio too long")
                if emit and len(pcm) - sent >= (1920 if sent else 9600):
                    emit(pcm[sent:])
                    sent = len(pcm)
    if not complete or len(pcm) < 4800 or len(pcm) % 2:
        raise ValueError("incomplete audio")
    if emit:
        if sent < len(pcm):
            emit(pcm[sent:])
        return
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


def vertex(text, config, *, session=None, emit=None):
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
    if session is not None:
        session.prepare()
        token = session.token
    else:
        token = access_token()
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
    conn = (
        session.conn
        if session
        else http.client.HTTPSConnection("aiplatform.googleapis.com", timeout=2.8)
    )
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
        return collect(response, emit)
    finally:
        if not session:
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
    validate_voice(item)
    try:
        Path(item["wav"]).write_bytes(phonon(item))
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


def validate_voice(item):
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


def phonon(item):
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
        return data
    finally:
        conn.close()


def serve_local():
    # Never initialize a cloud session in local-only mode.
    for line in sys.stdin:
        if line.strip() == "warm":
            continue
        try:
            item = {"voice": os.getenv("NIRM_VOICE", "Yerin"), "text": json.loads(line)}
            validate_voice(item)
            data = phonon(item)
            with wave.open(io.BytesIO(data), "rb") as wav:
                pcm = wav.readframes(wav.getnframes())
                if len(pcm) != 2 * wav.getnframes():
                    raise ValueError("short audio")
        except (OSError, ValueError, KeyError, IndexError, TypeError,
                http.client.HTTPException, wave.Error, EOFError):
            print("failed", flush=True)
            continue
        for start in range(0, len(pcm), 9600):
            block = pcm[start:start + 9600]
            print("pcm " + base64.b64encode(block).decode("ascii"), flush=True)
        print("done", flush=True)


class VertexSession:
    def __init__(self):
        self.conn = http.client.HTTPSConnection(
            "aiplatform.googleapis.com", timeout=2.8
        )
        self.expires = 0
        self.token = ""

    def prepare(self):
        if time.monotonic() >= self.expires:
            self.token = access_token()
            self.expires = time.monotonic() + 180
        if self.conn.sock is None:
            self.conn.connect()

    def reset(self):
        self.conn.close()
        self.token = ""
        self.expires = 0


def serve():
    session = VertexSession()
    retry_at = 0
    signal.signal(signal.SIGALRM, timeout)

    def send(block):
        print("pcm " + base64.b64encode(block).decode("ascii"), flush=True)

    while True:
        try:
            if session.token:
                signal.setitimer(
                    signal.ITIMER_REAL, max(0.01, session.expires - time.monotonic())
                )
            line = sys.stdin.readline()
        except TimeoutError:
            session.reset()
            continue
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        if not line:
            return
        warm = line.strip() == "warm"
        try:
            signal.setitimer(signal.ITIMER_REAL, 4.5)
            if not CONFIG.is_file() or os.getenv("NIRM_LOCAL_TTS"):
                if not warm:
                    print("local", flush=True)
                continue
            if time.monotonic() < retry_at:
                if not warm:
                    print("failed", flush=True)
                continue
            if warm:
                session.prepare()
                continue
            text = json.loads(line)
            if not safe(text):
                print("local", flush=True)
                continue
            vertex(text, json.loads(CONFIG.read_text()), session=session, emit=send)
            print("done", flush=True)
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
            session.reset()
            if warm:
                retry_at = time.monotonic() + 90
            if not warm:
                print("failed", flush=True)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)


if __name__ == "__main__":
    if sys.argv[1] == "--serve":
        if "NIRM_LOCAL_TTS" in os.environ:
            serve_local()
        else:
            serve()
    else:
        render(Path(sys.argv[1]))
