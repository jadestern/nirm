"""Run in the dedicated CPU environment, no remote requests or text logs."""
import json
import os
import sys
from pathlib import Path

os.nice(7)
os.environ["OPENBLAS_NUM_THREADS"] = "1"
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["CUDA_VISIBLE_DEVICES"] = ""
from supertonic import TTS

job = json.loads(Path(sys.argv[1]).read_text())["items"][0]
tts = TTS(
    model_dir="target/supertonic-3",
    auto_download=False,
    intra_op_num_threads=2,
    inter_op_num_threads=1,
)
style = tts.get_voice_style(job["voice"])
audio, _ = tts.synthesize(
    job["text"], voice_style=style, lang="ko", total_steps=6, speed=1.05
)
tts.save_audio(audio, job["wav"])
