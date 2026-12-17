"""Offline diagnostic: compare Cohere beam decoding with and without phrase bias."""
import argparse
import json
import os
from time import perf_counter
import wave
from pathlib import Path

import numpy as np
import torch
from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor
from voice_bench import MODELS, normalize, distance, prefixes


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("folders", nargs="+", type=Path)
    parser.add_argument("--terms", type=Path, default=Path(".audio/domain.txt"))
    parser.add_argument("--weight", type=float, default=2.0)
    parser.add_argument("--save", action="store_true")
    parser.add_argument("--weights", type=Path, help="JSON object of per-term overrides")
    args = parser.parse_args()
    os.environ["HF_HUB_OFFLINE"] = "1"
    proc = AutoProcessor.from_pretrained(MODELS["cohere"], local_files_only=True)
    model = AutoModelForSpeechSeq2Seq.from_pretrained(
        MODELS["cohere"], dtype=torch.bfloat16, local_files_only=True).cuda().eval()
    terms = args.terms.read_text().splitlines()
    bias = prefixes(proc.tokenizer, terms, args.weight)
    if args.weights:
        overrides = json.loads(args.weights.read_text())
        for term, weight in overrides.items():
            bias.update(prefixes(proc.tokenizer, [term], weight))
    for folder in args.folders:
        rows = {"beam": [], "bias": []}
        manifest = json.loads((folder/"manifest.json").read_text())
        for group, filename, ref in manifest:
            path = Path(filename)
            with wave.open(str(path)) as wav:
                audio = np.frombuffer(wav.readframes(wav.getnframes()), "<i2").astype("float32")/32768
            inputs = proc.apply_transcription_request(audio, language="ko").to(model.device, dtype=model.dtype)
            for scores in (None, bias):
                start = perf_counter()
                out = model.generate(**inputs, num_beams=5, sequence_bias=scores, max_new_tokens=48)
                text = proc.decode(out, skip_special_tokens=True, audio_chunk_index=inputs["audio_chunk_index"])[0]
                found = [t for t in terms if normalize(t) in normalize(text)]
                expected = [t for t in terms if normalize(t) in normalize(ref)]
                key = "bias" if scores else "beam"
                print(path.name, key, round(1000*(perf_counter()-start)), found, text)
                rows[key].append(dict(text=text, expected=expected, found=found, group=group,
                                      errors=distance(normalize(ref), normalize(text)), chars=len(normalize(ref))))
        if args.save:
            for key, results in rows.items():
                stats = dict(weight=args.weight if key == "bias" else 0,
                             hits=sum(len(set(r["found"]) & set(r["expected"])) for r in results),
                             false_controls=sum(bool(r["found"]) for r in results if r["group"]=="control"),
                             cer=sum(r["errors"] for r in results)/sum(r["chars"] for r in results))
                if args.weights and key == "bias":
                    key = "tuned"
                    stats["overrides"] = overrides
                (folder/f"{key}.json").write_text(json.dumps(dict(stats=stats, results=results),
                                                            ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
