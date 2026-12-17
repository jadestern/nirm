"""Probe the local Codex account and thread lifecycle without running a model."""
import itertools
import json
import subprocess
import tempfile


def probe(proc, cwd):
    ids = itertools.count()

    def send(**message):
        print(json.dumps(message), file=proc.stdin, flush=True)

    def rpc(method, **params):
        request = next(ids)
        send(id=request, method=method, params=params)
        for line in proc.stdout:
            event = json.loads(line)
            if event.get("id") == request:
                if "error" in event:
                    raise RuntimeError(method, event["error"]["message"])
                return event["result"]
        raise RuntimeError("App Server closed")

    rpc("initialize", clientInfo={"name": "nirm", "version": "0.1"})
    send(method="initialized")
    limits = rpc("account/rateLimits/read")["rateLimits"]
    print("Plan:", limits.get("planType"))
    cursor = None
    models = {}
    while True:
        result = rpc("model/list", includeHidden=True, cursor=cursor)
        for model in result["data"]:
            models[model["model"]] = [x["reasoningEffort"] for x in model["supportedReasoningEfforts"]]
        cursor = result.get("nextCursor")
        if not cursor:
            break
    off = [m for m, efforts in models.items() if set(efforts) & {"none", "off"}]
    print("Models:", len(models), "explicit OFF:", off)
    options = dict(cwd=cwd, sandbox="read-only", approvalPolicy="never")
    thread = rpc("thread/start", **options)["thread"]
    print("Thread loaded:", thread["id"] in rpc("thread/loaded/list")["data"])
    try:
        resumed = rpc("thread/resume", threadId=thread["id"], **options)["thread"]
    except RuntimeError as exc:
        if "no rollout found" not in str(exc):
            raise
        print("Resume: no persisted history for empty thread")
        return
    if resumed["id"] != thread["id"] or resumed["turns"]:
        raise RuntimeError("Unexpected resumed thread")
    print("Thread: start/resume OK, 0 turns")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as cwd, subprocess.Popen(
        ["codex", "app-server"], cwd=cwd, stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True
    ) as proc:
        try:
            probe(proc, cwd)
        finally:
            proc.terminate()
