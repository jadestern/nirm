"""One local inference connection per worker. No model, UI or audio device here."""

import fcntl
import json
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import sys
import threading
import time

from .generation import Incomplete
from .worker import CPU_THREADS, MODEL_ID, MODEL_REVISION

HEADER = struct.Struct(
    "!II"
)  # UTF-8 metadata length, little-endian float32 sample count
MAX_JSON = 65536
MAX_SAMPLES = 384000


class Overload(RuntimeError):
    pass


def identity():
    from huggingface_hub import try_to_load_from_cache

    for filename in ("config.json", "model.safetensors"):
        cached = try_to_load_from_cache(MODEL_ID, filename, revision=MODEL_REVISION)
        if not isinstance(cached, str) or not Path(cached).is_file():
            raise RuntimeError(f"Missing local {MODEL_ID} {filename}. See README.md")
    return dict(
        protocol=1,
        model=MODEL_ID,
        revision=MODEL_REVISION,
        dtype="fp32",
        device="cpu",
    )


def engine_env():
    # The first client starts inference for both entry points.
    return dict(
        os.environ,
        HF_HUB_OFFLINE="1",
        PYTHONPATH="",
        CUDA_VISIBLE_DEVICES="",
        OMP_NUM_THREADS=str(CPU_THREADS),
        MKL_NUM_THREADS=str(CPU_THREADS),
    )


def runtime():
    uid = os.getuid()
    root = Path(os.environ.get("XDG_RUNTIME_DIR") or "/tmp")
    path = root / f"stt-{uid}"
    path.mkdir(mode=0o700, exist_ok=True)
    stat = path.lstat()
    if (
        path.is_symlink()
        or not path.is_dir()
        or stat.st_uid != uid
        or stat.st_mode & 0o077
    ):
        raise PermissionError("Unsafe STT runtime directory")
    return path


def check_peer(sock):
    creds = sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
    if struct.unpack("3i", creds)[1] != os.getuid():
        raise PermissionError("Unexpected STT peer")


def packet(fields, count=0):
    data = json.dumps(fields, ensure_ascii=False, allow_nan=False).encode()
    if len(data) > MAX_JSON or not 0 <= count <= MAX_SAMPLES:
        raise ValueError("STT packet too large")
    return HEADER.pack(len(data), count) + data


def read_exact(sock, n):
    data = bytearray()
    while len(data) < n:
        chunk = sock.recv(n - len(data))
        if not chunk:
            raise EOFError("Inference process disconnected")
        data.extend(chunk)
    return data


def receive(sock):
    size, count = HEADER.unpack(read_exact(sock, HEADER.size))
    if count or not 0 < size <= MAX_JSON:
        raise ValueError("Invalid STT reply")
    return json.loads(read_exact(sock, size))


class Connection:
    def __init__(self, sock, expected):
        check_peer(sock)
        hello = receive(sock)
        if hello["engine"] != expected:
            raise RuntimeError(
                "Incompatible running STT engine. Close existing clients first."
            )
        self.id = hello["id"]
        self.sock = sock
        self.poll = select.poll()
        self.poll.register(sock, select.POLLRDHUP)
        self.revision = 0
        sock.settimeout(30)

    def disconnected(self):
        return self.sock.fileno() < 0 or bool(self.poll.poll(0))

    def __call__(self, meta, samples, terms):
        self.revision += 1
        key = [self.id, meta["epoch"], meta["utterance"], self.revision]
        fields = dict(
            key=key, kind=meta["kind"], mic=meta.get("mic", False), terms=terms
        )
        header = packet(fields, len(samples))
        try:
            self.sock.sendall(header)
            self.sock.sendall(samples.astype("<f4", copy=False).tobytes())
            reply = receive(self.sock)
            if reply["key"] != key:
                raise ValueError("Unexpected inference response")
        except (OSError, EOFError, ValueError, KeyError, TypeError):
            # A timeout can leave a partial reply on the stream. Never reuse it.
            self.close()
            raise
        if reply.get("error") == "incomplete":
            raise Incomplete
        if reply.get("error") == "overload":
            raise Overload
        if "error" in reply:
            raise RuntimeError("Inference failed")
        return reply["text"]

    def close(self):
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()


def connect():
    path = runtime()
    expected = identity()
    deadline = time.monotonic() + 55
    child = None
    while time.monotonic() < deadline:
        if child is not None and child.poll() is not None:
            raise RuntimeError("Local STT engine failed to start")
        sock = socket.socket(socket.AF_UNIX)
        sock.settimeout(max(0.1, deadline - time.monotonic()))
        try:
            sock.connect(str(path / "asr.sock"))
        except (FileNotFoundError, ConnectionRefusedError):
            sock.close()
        else:
            try:
                return Connection(sock, expected)
            except BaseException:
                sock.close()
                raise
        if child is None:
            with (path / "engine.lock").open("a") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass
                else:
                    # The inherited open file description keeps the lock until engine exit.
                    fd = lock.fileno()
                    child = subprocess.Popen(
                        [sys.executable, "-m", "stt.inference", str(fd)],
                        cwd=Path(__file__).resolve().parents[1],
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        pass_fds=(fd,),
                        start_new_session=True,
                        env=engine_env(),
                    )
                    threading.Thread(target=child.wait, daemon=True).start()
        time.sleep(0.05)
    raise TimeoutError("STT engine did not become ready")
