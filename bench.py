"""Phase 0: seeded vision fixtures, streaming validation, no action execution."""
import argparse
import base64
import io
import json
import math
import os
from pathlib import Path
import random
import sys
import urllib.request
from statistics import median
from time import perf_counter as clock

from PIL import Image, ImageDraw


def fixture(seed, level):
    t = clock()
    rng = random.Random(seed)
    im = Image.new("RGB", (1280, 800), "white")
    draw = ImageDraw.Draw(im)
    cells = rng.sample(range(100), 12)
    for i, cell in enumerate(cells):
        x, y = cell % 10 * 128 + 64, cell // 10 * 80 + 40
        rect = (x-40, y-16, x+40, y+16)
        draw.rounded_rectangle(rect, 6, "#145ade" if i == 0 else "#999999")
        if i == 0:
            target = rect
    for i in range(11):
        draw.line((128*i,0,128*i,799), "#bcc7db")
        draw.line((0,80*i,1279,80*i), "#bcc7db")
        for a, b in [(128*i, 0), (0, 80*i)]:
            draw.text((min(a+3,1248), min(b+3,780)), str(100*i), fill="black")
    buf = io.BytesIO()
    start = clock()
    im.save(buf, "PNG", compress_level=level)
    encoded = clock()
    data = base64.b64encode(buf.getvalue()).decode()
    return data, target, dict(png_ms=(encoded-start)*1000, prep_ms=(clock()-t)*1000,
                              base64_bytes=len(data))


def parse(text):
    obj = json.loads(text)
    if not isinstance(obj, dict) or list(obj) != ["step_check", "action"]:
        raise ValueError("schema")
    check, act = obj.values()
    if not isinstance(check, str) or not check.strip() or len(check.splitlines()) != 1:
        raise ValueError("step_check")
    if not isinstance(act, dict) or set(act) != {"type","x","y"} or act["type"] != "click":
        raise ValueError("action")
    xy = act["x"], act["y"]
    if not all(type(v) is int and 0 <= v <= 1000 for v in xy):
        raise ValueError("coordinates")
    return xy


def consume(lines, t):
    text, usage, first, ready, finish = "", {}, None, None, None
    for line in lines:
        if not line.startswith(b"data:"):
            continue
        raw = line[5:].strip()
        if raw == b"[DONE]":
            break
        event = json.loads(raw)
        if "error" in event:
            raise ValueError("stream error")
        usage = event.get("usage") or usage
        for choice in event.get("choices", []):
            delta = choice.get("delta", {})
            if any(delta.get(k) for k in ("reasoning_content","reasoning","reasoning_details")):
                raise SystemExit("Reasoning detected; stopped.")
            finish = choice.get("finish_reason") or finish
            if delta.get("content"):
                first = first or clock()
                text += delta["content"]
                try:
                    parse(text)
                    ready = ready or clock()
                except ValueError:
                    pass
    else:
        raise ValueError("truncated SSE")
    count = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens")
    if count or usage.get("reasoning_tokens"):
        raise SystemExit("Reasoning tokens detected; stopped.")
    if finish != "stop":
        raise ValueError("incomplete output")
    xy = parse(text)
    return xy, dict(first_ms=(first-t)*1000, action_ms=(ready-t)*1000,
                    total_ms=(clock()-t)*1000, usage=usage,
                    reasoning="ZERO_REPORTED" if count == 0 else "UNVERIFIED")


def live(args, image):
    prompt = ('Locate the center of the blue button. Normalize both axes to 0..1000 '
              'from top left. Output only JSON in this order: {"step_check":"one brief '
              'visible fact","action":{"type":"click","x":integer,"y":integer}}')
    body = dict(model=args.model, stream=True, stream_options={"include_usage":True},
                response_format={"type":"json_object"}, max_tokens=160,
                messages=[dict(role="user", content=[dict(type="text",text=prompt),
                    dict(type="image_url",image_url={"url":"data:image/png;base64,"+image})])])
    body["reasoning_effort"] = "off"
    req = urllib.request.Request(args.base.rstrip("/")+"/chat/completions",
        json.dumps(body).encode(), {"Content-Type":"application/json","User-Agent":"NIRM/0.1",
        "Authorization":"Bearer "+args.key})
    t = clock()
    with urllib.request.urlopen(req, timeout=45) as stream:
        return consume(stream, t)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--live", action="store_true")
    p.add_argument("--model", default="deepseek/deepseek-v4.1-flash")
    official = "https://api.commandcode.ai/provider/v1"
    p.add_argument("--base", default=official)
    p.add_argument("--cli-auth", action="store_true")
    p.add_argument("--level", type=int, choices=range(10), default=6)
    p.add_argument("-n", type=int, default=1)
    a = p.parse_args()
    a.key = os.getenv("CMD_API_KEY")
    if a.cli_auth and a.live:
        if a.base != official:
            p.error("CLI key restricted to Command Code")
        a.key = json.loads((Path.home()/".commandcode/auth.json").read_text())["apiKey"]
    if a.n < 1 or (a.live and (not a.key or not a.base.startswith("https://"))):
        p.error("positive -n required; live needs CMD_API_KEY and HTTPS")
    rows = []
    for i in range(a.n):
        image, (l,u,r,b), row = fixture(i, a.level)
        row.update(seed=i, level=a.level, model=a.model if a.live else "local-prep")
        if a.live:
            try:
                (x,y), stats = live(a,image)
                row.update(stats, hit=l <= x*1.28 <= r and u <= y*.8 <= b)
            except (OSError, ValueError, TimeoutError) as e:
                row["error"] = str(e)
        print(json.dumps(row), flush=True)
        rows.append(row)
        if row.get("error") and "HTTP Error" in row["error"]:
            break
    for key in ("prep_ms","png_ms","base64_bytes","first_ms","action_ms","total_ms"):
        vals = sorted(row[key] for row in rows if key in row)
        if vals:
            print(f"{key}: p50={median(vals):.3f} p95={vals[math.ceil(.95*len(vals))-1]:.3f}",file=sys.stderr)
    if a.live:
        valid = sum("hit" in row for row in rows)
        print(f"valid={valid}/{len(rows)} hits={sum(bool(r.get('hit')) for r in rows)}/{len(rows)}",file=sys.stderr)
        if valid != len(rows):
            sys.exit(1)


if __name__ == "__main__":
    main()
