"""Local audio worker: Silero endpoints and incremental Cohere previews."""

import json
import os
from pathlib import Path
import queue
import select
import subprocess
import sys
import threading

import numpy as np
import onnxruntime as ort


def prefixes(tokenizer, terms, weight):
    result = {}
    for term in terms:
        for form in (term, " " + term):
            ids = tokenizer.encode(form, add_special_tokens=False)
            if len(ids) == 1:
                result[tuple(ids)] = min(1.0, float(weight))
            for end in range(2, len(ids) + 1):
                result[tuple(ids[:end])] = float(weight)
    return result


def load(weights):
    import torch

    model_id = "CohereLabs/cohere-transcribe-2.0"
    from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor

    processor = AutoProcessor.from_pretrained(model_id)
    model = (
        AutoModelForSpeechSeq2Seq.from_pretrained(model_id, dtype=torch.bfloat16)
        .to("cuda")
        .eval()
    )

    bias = {}
    for term, weight in (weights or {}).items():
        bias.update(prefixes(processor.tokenizer, [term], weight))

    def infer(x, *, boost=False, phrases=None):
        nonlocal bias, weights
        if phrases is not None and phrases != weights:
            updated = {}
            for term, weight in phrases.items():
                updated.update(prefixes(processor.tokenizer, [term], weight))
            bias, weights = updated, phrases
        inputs = processor.apply_transcription_request(x, language="ko").to(
            model.device, dtype=model.dtype
        )
        options = dict(num_beams=5, sequence_bias=bias) if boost and bias else {}
        outputs = model.generate(**inputs, max_new_tokens=96, **options)
        return processor.decode(
            outputs,
            skip_special_tokens=True,
            audio_chunk_index=inputs["audio_chunk_index"],
        )[0]

    return torch.inference_mode()(infer)


def emit(kind, **fields):
    print(json.dumps(dict(kind=kind, **fields)), flush=True)


class Segmenter:
    # 512 samples = 32 ms; allow short pauses between Korean and English.
    def __init__(self, silence=23):
        self.silence = silence
        options = ort.SessionOptions()
        options.intra_op_num_threads = 1
        path = (
            Path(ort.__file__).parent.parent
            / "silero_vad/data/silero_vad_16k_op15.onnx"
        )
        self.session = ort.InferenceSession(
            str(path), options, providers=["CPUExecutionProvider"]
        )
        self.reset()

    def reset(self):
        self.state = np.zeros((2, 1, 128), np.float32)
        self.tail = np.zeros(64, np.float32)
        self.frames = []
        self.active = False
        self.speech = self.quiet = 0

    def feed(self, frame):
        prob, self.state = self.session.run(
            None,
            {
                "input": np.concatenate((self.tail, frame))[None, :],
                "state": self.state,
                "sr": np.array(16000, np.int64),
            },
        )
        self.tail = frame[-64:]
        self.frames.append(frame)
        if not self.active:
            self.frames = self.frames[-7:]
            if prob.item() < 0.5:
                return
            self.active = True
        if prob.item() >= 0.35:
            self.speech += 1
            self.quiet = 0
        else:
            self.quiet += 1
        if self.quiet >= self.silence or len(self.frames) >= 750:
            end = len(self.frames) - max(0, self.quiet - 5)
            result = (
                ("final", np.concatenate(self.frames[:end]), self.quiet)
                if self.speech >= 3
                else None
            )
            self.reset()
            return result
        if self.quiet == 5 and self.speech >= 3:
            return "preview", np.concatenate(self.frames), 0


def decode(jobs, infer, config=None):
    previous = None
    loaded_epoch = None
    phrases = {}
    while True:
        epoch, kind, audio = jobs.get()
        try:
            if (
                previous is None
                or previous[0] != epoch
                or not np.array_equal(previous[1], audio)
            ):
                if epoch & 128 and loaded_epoch != epoch:
                    phrases = json.loads(config.read_text()) if config.is_file() else {}
                loaded_epoch = epoch
                text = (
                    infer(audio, boost=True, phrases=phrases)
                    if epoch & 128
                    else infer(audio)
                ).strip()
            previous = (epoch, audio) if kind == "preview" else None
            if kind == "preview":
                continue
            emit(kind, epoch=epoch, text=text)
        except Exception as exc:
            emit("error", text=str(exc))


def start_microphone(*, bufsize=1024):
    source = subprocess.check_output(
        ["pactl", "get-default-source"], text=True, timeout=2
    ).strip()
    if not source or source.endswith(".monitor"):
        raise RuntimeError("마이크 입력을 선택하세요")
    # Keep the lock for exactly the lifetime of parec, including tray handoff.
    lock = Path(os.environ["XDG_RUNTIME_DIR"]) / "stt-microphone.lock"
    return subprocess.Popen(
        [
            "flock",
            "--no-fork",
            "--wait",
            "0.6",
            str(lock),
            "parec",
            "-d",
            source,
            "--raw",
            "--format=s16le",
            "--rate=16000",
            "--channels=1",
            "--latency-msec=32",
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        bufsize=bufsize,
    )


def main():
    os.environ["HF_HUB_OFFLINE"] = "1"
    vad = Segmenter()
    config = Path(__file__).resolve().parent.parent / "config/phrases.local.json"
    weights = json.loads(config.read_text()) if config.is_file() else {}
    infer = load(weights)
    infer(np.zeros(16000, np.float32), boost=bool(weights))
    jobs = queue.Queue(maxsize=4)
    threading.Thread(target=decode, args=(jobs, infer, config), daemon=True).start()
    emit("ready")
    mic = None
    try:
        while True:
            inputs = [sys.stdin] + ([mic.stdout] if mic else [])
            ready, _, _ = select.select(inputs, [], [])
            if sys.stdin in ready:
                command = sys.stdin.buffer.raw.read(4096)
                if not command:
                    break
                # 0 pauses, bit 0 selects short endpoints, bit 7 enables phrase bias.
                epoch = command[-1]
                vad.silence = 7 if epoch & 1 else 23
                if mic:
                    mic.terminate()
                    mic.wait()
                    mic = None
                vad.reset()
                if epoch:
                    try:
                        mic = start_microphone()
                    except (OSError, RuntimeError, subprocess.SubprocessError):
                        emit("error")
                        continue
                    emit("listening", epoch=epoch)
                continue
            raw = mic.stdout.read(1024)
            if len(raw) != 1024:
                mic.terminate()
                mic.wait()
                mic = None
                emit("error")
                continue
            frame = np.frombuffer(raw, "<i2").astype("float32") / 32768
            result = vad.feed(frame)
            if result:
                kind, audio, _ = result
                if kind == "preview" and not jobs.empty():
                    continue
                if jobs.full():
                    raise RuntimeError("인식 대기열이 가득 찼습니다")
                jobs.put((epoch, kind, audio))
    finally:
        if mic:
            mic.terminate()
            mic.wait()


if __name__ == "__main__":
    main()
