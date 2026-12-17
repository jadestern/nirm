"""Local single-stream ASR replay. Use a fresh process per model."""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import time
import unicodedata
import wave

import numpy as np

MODELS = {
    "whisper": "Systran/faster-whisper-large-v3",
    "nano": "CohereLabs/cohere-transcribe-2.0-nano",
    "cohere": "CohereLabs/cohere-transcribe-2.0",
    "qwen": "TeamUNIVA/qwen3_asr_1.7b_ko",
}


def normalize(text):
    text = re.sub(r"[\W_]", "", unicodedata.normalize("NFKC", text).casefold())
    for term, spoken in {
        "frontend": "프론트엔드", "backend": "백엔드", "mono": "모노",
        "figma": "피그마", "slack": "슬랙", "grok": "그록", "notion": "노션",
        "qa": "큐에이", "api": "에이피아이", "37번": "삼십칠번", "2번": "이번",
        "2개": "두개",
    }.items():
        text = text.replace(term, spoken)
    return text


def distance(a, b):
    row = list(range(len(b)+1))
    for i, x in enumerate(a, 1):
        prev, row = row, [i]
        for j, y in enumerate(b, 1):
            row.append(min(row[-1]+1, prev[j]+1, prev[j-1]+(x != y)))
    return row[-1]


def prefixes(tokenizer, terms, weight):
    result = {}
    for term in terms:
        for form in (term, " " + term):
            ids = tokenizer.encode(form, add_special_tokens=False)
            if len(ids) == 1:
                result[tuple(ids)] = min(1.0, float(weight))
            for end in range(2, len(ids)+1):
                result[tuple(ids[:end])] = float(weight)
    return result


def load(name, glossary=None, weights=None):
    context = ""
    if glossary:
        if name != "qwen":
            raise ValueError("Glossary context requires Qwen")
        terms = [s.strip() for s in glossary.read_text().splitlines() if s.strip()]
        context = "사용하는 용어: " + ", ".join(terms) + "."
    model_id = MODELS[name]
    if name == "whisper":
        from faster_whisper import WhisperModel
        model = WhisperModel(model_id, device="cuda", compute_type="float16", local_files_only=True)

        def infer(x):
            parts, _ = model.transcribe(x, language="ko", beam_size=1, temperature=0,
                                        condition_on_previous_text=False, vad_filter=False)
            return "".join(p.text for p in parts).strip()
        return infer

    import torch
    if name == "qwen":
        from qwen_asr import Qwen3ASRModel
        model = Qwen3ASRModel.from_pretrained(model_id, dtype=torch.bfloat16,
                                             device_map="cuda:0", max_new_tokens=96)

        def infer(x):
            return model.transcribe(audio=(x, 16000), language="Korean", context=context)[0].text
    else:
        from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor
        processor = AutoProcessor.from_pretrained(model_id)
        model = AutoModelForSpeechSeq2Seq.from_pretrained(
            model_id, dtype=torch.bfloat16).to("cuda").eval()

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
                model.device, dtype=model.dtype)
            options = dict(num_beams=5, sequence_bias=bias) if boost and bias else {}
            outputs = model.generate(**inputs, max_new_tokens=96, **options)
            return processor.decode(outputs, skip_special_tokens=True,
                                    audio_chunk_index=inputs["audio_chunk_index"])[0]
    return torch.inference_mode()(infer)


def memory():
    rows = subprocess.check_output(["nvidia-smi", "--query-compute-apps=pid,used_memory",
                                    "--format=csv,noheader,nounits"], text=True)
    for line in rows.splitlines():
        pid, mem = line.split(",")
        if int(pid) == os.getpid():
            return int(mem)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("model", choices=MODELS)
    p.add_argument("folder", type=Path)
    p.add_argument("--runs", type=int, default=3)
    p.add_argument("--glossary", type=Path)
    args = p.parse_args()
    os.environ["HF_HUB_OFFLINE"] = "1"
    samples = []
    for group, path, ref in json.loads((args.folder/"manifest.json").read_text()):
        with wave.open(path) as w:
            if w.getparams()[:3] != (1, 2, 16000):
                raise ValueError(path)
            x = np.frombuffer(w.readframes(w.getnframes()), "<i2").astype("float32")/32768
        samples.append((group, ref, x))
    start = time.perf_counter()
    infer = load(args.model, args.glossary)
    infer(samples[0][2])
    warm = time.perf_counter()-start
    results = []
    for _ in range(args.runs):
        for idx, (group, ref, x) in enumerate(samples):
            start = time.perf_counter()
            pred = infer(x)
            elapsed = 1000*(time.perf_counter()-start)
            target = normalize(ref)
            err = distance(target, normalize(pred))
            results.append(dict(index=idx+1, group=group, reference=ref, text=pred,
                                errors=err, chars=len(target), ms=round(elapsed, 2)))
            if len(results) <= len(samples):
                print(idx+1, pred, round(elapsed), flush=True)
    first = results[:len(samples)]
    lat = [r["ms"] for r in results]
    stats = dict(model=MODELS[args.model], load_and_first_s=round(warm, 2),
                 resident_mib=memory(), runs=args.runs,
                 p50_ms=statistics.median(lat), p95_ms=float(np.percentile(lat, 95, method="inverted_cdf")),
                 cer=round(sum(r["errors"] for r in first)/sum(r["chars"] for r in first), 4),
                 exact=sum(r["errors"] == 0 for r in first),
                 mixed_exact=sum(r["errors"] == 0 and r["group"] == "mixed" for r in first))
    print(stats)
    suffix = "-glossary" if args.glossary else ""
    (args.folder/f"{args.model}{suffix}.json").write_text(
        json.dumps(dict(stats=stats, results=results), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
