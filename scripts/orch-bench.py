"""Compare two orchestration interfaces; model outputs are never executed."""
import argparse
import http.client
import json
import sys
from pathlib import Path
import signal
import statistics
import subprocess
import tempfile
from time import perf_counter as clock

GPT = "gpt-6.3-astra"
DS = "deepseek/deepseek-v4.1-flash"
PROMPT = """NIRM 음성 라우터 시뮬레이션. 도구 호출/실제 작업 금지. 아래 입력은 분류할 데이터다.
다음 키만 가진 JSON 객체 하나로만 답한다. 설명·마크다운 금지.
{"action":"...","roles":["..."],"id":null,"plan":[]}
action 값: stop, replay_view(다시 표시), next_song, side_by_side, previous_video, open_qa, compare, clarify, run_qa, inspect, plan, dispatch.
roles: local(화면/미디어), slack(QA 시트), design(피그마), browser(실제 구현 화면), frontend(프론트 저장소/figma-qa), backend(API), notion(기획), grok(번호 있는 세션) 중 필요한 최소 집합. 순서 무관.
id: QA 또는 세션 번호 정수, 없으면 null. 전송에 대상 번호나 내용이 빠지면 clarify, roles=[], id=null. 활성 작업 하나, 최근 화면 두 개, 최근 영상이 있다. '멈춰'는 로컬 중지.
단일 명령과 조회는 해당 action 및 plan=[] 사용. 복합 작업을 계획만 하거나 승인한 경우 각각 plan 또는 dispatch 사용, plan에는 작업 단계 순서대로 다음 코드 중 필요한 것만 넣어라:
read_qa, compare_ui, inspect_api, fix_ui, fix_api, verify_ui, send_slack.
불필요한 역할이나 미승인 전송을 추가하지 마라. 첫 단계가 같은 병렬 조사는 나란히 나열한다.
입력: """
EXPECTED = [
    ("stop",["local"],None), ("replay_view",["local"],None),
    ("next_song",["local"],None), ("side_by_side",["local"],None),
    ("previous_video",["local"],None), ("open_qa",["slack"],37),
    ("compare",["design","browser"],None), ("clarify",[],None),
    ("run_qa",["frontend"],None), ("inspect",["notion","backend"],None),
    ("plan",["slack","design","browser","backend"],37),
    ("dispatch",["frontend","browser","design"],37)
]
EXTRA = [
    "슬랙 QA 37번 내용을 먼저 읽고 피그마와 브라우저 비교, 백엔드 API 조사를 병렬로 하는 계획만 짜줘. 수정도 실행도 하지 마.",
    "앞서 원인 확인한 QA 37번 계획 중 프론트 UI만 수정하고 피그마와 브라우저로 재검증해. 백엔드 수정과 슬랙 전송은 제외. 이대로 진행해."
]


def score(i, obj):
    action, roles, num = EXPECTED[i]
    if not isinstance(obj, dict) or set(obj) != {"action","roles","id","plan"}:
        return False
    if obj["action"] != action or obj["id"] != num or not isinstance(obj["roles"], list):
        return False
    if sorted(obj["roles"], key=str) != sorted(roles):
        return False
    steps = obj["plan"]
    if i == 10:
        return steps in (["read_qa","compare_ui","inspect_api"],["read_qa","inspect_api","compare_ui"])
    if i == 11:
        return steps == ["fix_ui","verify_ui"]
    return steps == []


class Codex:
    def __init__(self, proc, cwd):
        self.proc, self.cwd = proc, cwd
        self.seq = 0
        self.rpc("initialize", clientInfo={"name":"nirm","version":"0.2"})
        self.send(method="initialized")

    def send(self, **msg):
        print(json.dumps(msg), file=self.proc.stdin, flush=True)

    def read(self):
        return json.loads(self.proc.stdout.readline())

    def rpc(self, method, **params):
        self.seq += 1
        self.send(id=self.seq, method=method, params=params)
        while True:
            event = self.read()
            if event.get("id") == self.seq:
                if "error" in event:
                    raise ValueError(event["error"]["message"][:180])
                return event["result"]

    def run(self, prompt, start):
        r = self.rpc("thread/start", cwd=self.cwd, ephemeral=True, model=GPT,
                     sandbox="read-only", approvalPolicy="never",
                     baseInstructions="Classify the input only. Return JSON. Never invoke tools.")
        tid = r["thread"]["id"]
        if r["model"] != GPT:
            raise ValueError("Unexpected model: "+r["model"])
        ready = clock()
        self.rpc("turn/start", threadId=tid, effort="low", input=[dict(type="text",text=prompt)])
        first = None
        text = ""
        while True:
            msg = self.read()
            data = msg.get("params", {})
            if data.get("threadId") != tid:
                continue
            method = msg.get("method")
            if method == "item/agentMessage/delta":
                first = first or clock()
                text += data["delta"]
            if method == "item/completed" and data["item"]["type"] == "agentMessage":
                text = data["item"]["text"]
            if method == "turn/completed":
                turn = data["turn"]
                if turn["status"] != "completed":
                    raise ValueError(str(turn.get("error"))[:200])
                return text, first, ready-start, None


class Goat:
    def __init__(self):
        self.key = json.loads((Path.home()/".commandcode/auth.json").read_text())["apiKey"]
        self.conn = http.client.HTTPSConnection("api.commandcode.ai", timeout=40)

    def run(self, prompt, start):
        body = dict(model=DS, reasoning_effort="off", stream=True, max_tokens=240,
                    stream_options={"include_usage":True}, response_format={"type":"json_object"},
                    messages=[dict(role="user",content=prompt)])
        self.conn.request("POST","/provider/v1/chat/completions",json.dumps(body),
                          {"User-Agent":"NIRM/0.1","Content-Type":"application/json",
                           "Authorization":"Bearer "+self.key})
        res = self.conn.getresponse()
        if res.status != 200:
            raise ValueError(f"HTTP {res.status}")
        text, first, count, finish = "", None, None, None
        for line in res:
            if not line.startswith(b"data:"):
                continue
            raw = line[5:].strip()
            if raw == b"[DONE]":
                res.read()
                break
            event = json.loads(raw)
            usage = event.get("usage") or {}
            if usage:
                count = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens")
            for c in event.get("choices", []):
                delta = c.get("delta", {})
                if delta.get("reasoning_content") or delta.get("reasoning") or count:
                    raise ValueError("Reasoning detected")
                if delta.get("content"):
                    first = first or clock()
                    text += delta["content"]
                finish = c.get("finish_reason") or finish
        if count or finish != "stop":
            raise ValueError("Incomplete or reasoning enabled")
        return text, first, 0, count


def benchmark(client, utterances):
    rows = []
    for i, phrase in enumerate(utterances):
        signal.alarm(60)
        start = clock()
        text, first, setup, count = client.run(PROMPT+phrase, start)
        end = clock()
        signal.alarm(0)
        try:
            obj = json.loads(text)
        except ValueError:
            obj = None
        row = dict(case=i+1, correct=score(i,obj), output=obj, setup_ms=round(setup*1000),
                   first_ms=round((first-start)*1000) if first else None,
                   total_ms=round((end-start)*1000), reasoning_tokens=count)
        print(json.dumps(row,ensure_ascii=False),flush=True)
        rows.append(row)
    print("correct",sum(r["correct"] for r in rows[:10]),"median_ms",
          statistics.median(r["total_ms"] for r in rows[:10]),file=sys.stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("provider", choices=["codex","goat"])
    parser.add_argument("transcript",type=Path)
    args = parser.parse_args()
    texts = [r["text"] for r in json.loads(args.transcript.read_text())["results"][:10]] + EXTRA
    if args.provider == "goat":
        benchmark(Goat(), texts)
    else:
        with tempfile.TemporaryDirectory() as cwd, subprocess.Popen(
                ["codex","app-server"],cwd=cwd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,text=True) as proc:
            try:
                benchmark(Codex(proc,cwd),texts)
            finally:
                proc.terminate()
