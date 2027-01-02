"""Offline English and Korean narration for the reading panel."""

import json
import os
import re
import sys
from pathlib import Path


def segments(text):
    text = text.translate(str.maketrans("‘’“”", "''\"\""))
    text = re.sub(r"\bChatGPT\b", "Chat G P T", text)
    text = re.sub(r"\bOpenAI\b", "Open A I", text)
    for sentence in re.split(r"(?<=[.!?])\s+|\n+", text.strip()):
        if not sentence.strip():
            continue
        if not re.search("[가-힣]", sentence):
            yield "en", sentence
            continue
        # Keep short English terms with their Korean particles. Read longer
        # quotations with the same speaker's English pronunciation.
        for part in re.split(
            r"([a-zA-Z][a-zA-Z'-]*(?: +[a-zA-Z][a-zA-Z'-]*){2,})", sentence
        ):
            part = part.strip()
            if re.search("[가-힣A-Za-z0-9]", part):
                yield ("ko" if re.search("[가-힣]", part) else "en"), part


def render(job):
    import numpy as np
    from supertonic import TTS

    model = os.getenv("NIRM_READER_MODEL", "../ieo-reader/public/models/supertonic-3")
    engine = TTS(
        model_dir=model,
        auto_download=False,
        intra_op_num_threads=4,
        inter_op_num_threads=1,
    )
    style = engine.get_voice_style(os.getenv("NIRM_READER_VOICE", "F5"))
    audio = []
    for lang, part in segments(job["text"]):
        wav, _ = engine.synthesize(
            part,
            voice_style=style,
            lang=lang,
            total_steps=8,
            speed=1.02 if lang == "en" else 1.06,
            max_chunk_length=260 if lang == "en" else 110,
            silence_duration=0.19,
        )
        if audio:
            audio.append(
                np.zeros((1, int(0.09 * engine.sample_rate)), dtype=np.float32)
            )
        audio.append(wav)
    engine.save_audio(np.concatenate(audio, axis=1), job["wav"])


if __name__ == "__main__":
    render(json.loads(Path(sys.argv[1]).read_text())["items"][0])
