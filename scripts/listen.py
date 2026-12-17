"""Build an offline playback sheet next to the recordings."""
import json
import sys
from html import escape
from pathlib import Path

folder = Path(sys.argv[1])
clips = json.loads((folder / "manifest.json").read_text())
results = {}
for model in ("whisper", "nano", "cohere", "qwen", "qwen-glossary", "beam", "bias", "tuned"):
    path = folder / f"{model}.json"
    if path.exists():
        results[model] = json.loads(path.read_text())["results"][:len(clips)]
html = ['''<!doctype html><html lang="ko"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>NIRM · 녹음 확인</title>
<style>
body{max-width:780px;margin:4vh auto;padding:0 16px;background:#f4f7fb;color:#1a2744;font:16px/1.6 system-ui}
section{border-top:1px solid #aabbd0;padding:12px 0 28px}audio{width:100%}
strong{display:inline-block;color:#1b4f9c;min-width:90px}h2{font-size:19px}
</style><h1>마이크 녹음 확인</h1><p>제목은 읽기 예문입니다. 원본을 듣고 실제 발화와 인식 결과를 비교하세요.</p>''']
for i, (_, path, prompt) in enumerate(clips):
    html.append(f'<section><h2>{i+1:02}　{escape(prompt)}</h2>'
                f'<audio controls preload="metadata" src="{escape(Path(path).name)}"></audio>')
    for name, rows in results.items():
        html.append(f'<div><strong>{name}</strong>{escape(rows[i]["text"])}</div>')
    html.append('</section>')
(folder/"listen.html").write_text("\n".join(html)+"</html>")
