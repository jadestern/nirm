"""Local audio worker: Silero endpoints and incremental Cohere previews."""

import os
from pathlib import Path
import subprocess
import sys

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


MODEL_ID = "CohereLabs/cohere-transcribe-2.0-nano"
MODEL_REVISION = "d99838e261282b5198596c33d7a106ca66230ff0"
CPU_THREADS = 6


def load(weights):
    import torch
    from .generation import MAX_NEW_TOKENS, checked_transcript, classify

    from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor

    torch.set_num_threads(CPU_THREADS)
    local = dict(revision=MODEL_REVISION, local_files_only=True)
    processor = AutoProcessor.from_pretrained(MODEL_ID, **local)
    model = (
        AutoModelForSpeechSeq2Seq.from_pretrained(
            MODEL_ID, dtype=torch.float32, **local
        )
        .to("cpu")
        .eval()
    )

    def infer(x, *, boost=False, phrases=None):
        # Only model weights are shared. Never retain another request's terms.
        bias = {}
        if boost:
            for term, weight in (
                phrases if phrases is not None else weights or {}
            ).items():
                bias.update(prefixes(processor.tokenizer, [term], weight))
        options = dict(num_beams=5, sequence_bias=bias) if boost and bias else {}

        def generate(samples):
            inputs = processor.apply_transcription_request(samples, language="ko").to(
                model.device, dtype=model.dtype
            )
            outputs = model.generate(**inputs, max_new_tokens=MAX_NEW_TOKENS, **options)
            # VAD accepts at most 24s. This model processes that in a single row.
            if len(outputs) != 1:
                raise ValueError("Unexpected audio splitting")
            ids = outputs[0, inputs["decoder_input_ids"].shape[-1] :].tolist()
            text = processor.decode(
                outputs,
                skip_special_tokens=True,
                audio_chunk_index=inputs["audio_chunk_index"],
            )[0]
            return classify(text, ids, model.generation_config.eos_token_id)

        return checked_transcript(generate, x)

    return torch.inference_mode()(infer)


class Segmenter:
    # 512 samples = 32 ms; allow short pauses between Korean and English.
    def __init__(self, silence=23):
        self.silence = silence
        self.context_frames = 7
        self.trailing_frames = 5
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
        self.probability = prob.item()
        self.frames.append(frame)
        if not self.active:
            self.frames = self.frames[-self.context_frames :]
            if prob.item() < 0.5:
                return
            self.active = True
        if prob.item() >= 0.35:
            self.speech += 1
            self.quiet = 0
        else:
            self.quiet += 1
        if self.quiet >= self.silence or len(self.frames) >= 750:
            end = len(self.frames) - max(0, self.quiet - self.trailing_frames)
            result = (
                ("final", np.concatenate(self.frames[:end]), self.quiet)
                if self.speech >= 3
                else None
            )
            self.reset()
            return result
        if self.quiet == self.trailing_frames and self.speech >= 3:
            return "preview", np.concatenate(self.frames), 0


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


if __name__ == "__main__":
    import sys

    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from stt.plugin import main

    main()
