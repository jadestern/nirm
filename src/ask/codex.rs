//! Local Codex App Server, inheriting the user's CLI profile and tool registry.
use super::agent::{Agent, Sink};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value as V, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Codex(Option<Server>);

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: mpsc::Receiver<V>,
    thread_id: String,
    serial: u64,
    turn: Option<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take() {
            let _ = self.send(json!({"id":"stop","method":"turn/interrupt","params":{
                "threadId":self.thread_id,"turnId":turn
            }}));
        }
        // Give the server time to cancel children before forcing termination.
        let _ = self.send(json!({"id":"close","method":"thread/unsubscribe","params":{"threadId":self.thread_id}}));
        drop(self.stdin.take());
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn workspace() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("NIRM_CODEX_CWD") {
        ensure!(PathBuf::from(&path).is_absolute(), "absolute cwd required");
        return Ok(PathBuf::from(path).canonicalize()?);
    }
    let path =
        PathBuf::from(std::env::var_os("HOME").context("HOME")?).join("Documents/Codex/nirm");
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

impl Server {
    fn start(sink: &Sink) -> Result<Self> {
        sink.check()?;
        let mut child = Command::new("/usr/bin/codex")
            .args(["app-server", "--stdio", "-c", "web_search=\"live\""])
            .current_dir(workspace()?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, messages) = mpsc::sync_channel(32);
        thread::spawn(move || {
            loop {
                let mut buf = Vec::new();
                let Ok(1..) = Read::by_ref(&mut out)
                    .take(32 * 1024 * 1024)
                    .read_until(b'\n', &mut buf)
                else {
                    break;
                };
                if !buf.ends_with(b"\n") {
                    break;
                }
                let Ok(msg) = serde_json::from_slice(&buf) else {
                    break;
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            child,
            stdin: Some(stdin),
            messages,
            thread_id: String::new(),
            serial: 0,
            turn: None,
        };
        server.rpc("initialize",json!({"clientInfo":{"name":"nirm","title":"nirm","version":env!("CARGO_PKG_VERSION")}}),sink)?;
        server.send(json!({"method":"initialized","params":{}}))?;
        let started = server.rpc("thread/start",json!({
            "ephemeral":true,
            "developerInstructions":"니름은 한국어 음성 작업 패널이다. 사용자가 요청한 일을 사용 가능한 도구로 처리하고 결과부터 간결하게 표시하라. 작은 패널이므로 일반 텍스트와 • 목록을 선호한다. 날씨 등 현재 정보는 웹에서 직접 확인하고 출처명과 기준 시각을 밝혀라. 확인하지 못한 정보나 실행 결과를 지어내지 마라. 음성 인식이 모호하거나 되돌리기 어려운 작업, 결제, 외부 발송은 먼저 한 가지 확인 질문을 답변으로 남기고 다음 사용자 발화를 기다려라. 질문이 필요하면 일반 답변으로 질문하라."
        }),sink)?;
        server.thread_id = started["thread"]["id"]
            .as_str()
            .context("thread")?
            .to_owned();
        Ok(server)
    }
    fn send(&mut self, msg: V) -> Result<()> {
        writeln!(self.stdin.as_mut().context("closed")?, "{msg}")?;
        Ok(())
    }
    fn next(&mut self, sink: &Sink) -> Result<V> {
        let start = Instant::now();
        loop {
            sink.check()?;
            ensure!(start.elapsed() < Duration::from_secs(300), "agent idle");
            let msg = match self.messages.recv_timeout(Duration::from_millis(100)) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("server offline"),
            };
            if msg.get("id").is_some() && msg.get("method").is_some() {
                let response = approval(&msg, sink)?;
                sink.check()?;
                self.send(response)?;
            } else {
                return Ok(msg);
            }
        }
    }
    fn rpc(&mut self, method: &str, params: V, sink: &Sink) -> Result<V> {
        sink.check()?;
        self.serial += 1;
        self.send(json!({"id":self.serial,"method":method,"params":params}))?;
        loop {
            let mut msg = self.next(sink)?;
            if msg["id"] == self.serial {
                ensure!(msg.get("error").is_none(), "rpc failed");
                return Ok(msg["result"].take());
            }
        }
    }
    fn ask(&mut self, question: &str, sink: &Sink) -> Result<String> {
        let started = self.rpc(
            "turn/start",
            json!({"threadId":self.thread_id,"input":[{"type":"text","text":question}]}),
            sink,
        )?;
        let id = started["turn"]["id"].as_str().context("turn")?.to_owned();
        self.turn = Some(id.clone());
        let mut answer = None;
        loop {
            let msg = self.next(sink)?;
            let p = &msg["params"];
            if p["threadId"] != self.thread_id {
                continue;
            }
            let item = &p["item"];
            match msg["method"].as_str() {
                Some("item/started") if p["turnId"] == id => {
                    if let Some(status) = activity(item) {
                        sink.activity(status)
                    }
                }
                Some("item/completed") if p["turnId"] == id => {
                    if let Some(text) = answer_text(item) {
                        answer = Some(text.to_owned())
                    }
                }
                Some("turn/completed") if p["turn"]["id"] == id => {
                    self.turn = None;
                    ensure!(p["turn"]["status"] == "completed", "turn failed");
                    return answer.context("missing answer");
                }
                _ => {}
            }
        }
    }
}

fn activity(item: &V) -> Option<&'static str> {
    Some(match item["type"].as_str()? {
        "webSearch" => "웹 검색",
        "commandExecution" => "터미널 실행",
        "fileChange" => "파일 변경",
        "mcpToolCall" | "dynamicToolCall" => "연결 도구 사용",
        "imageGeneration" => "이미지 생성",
        "collabAgentToolCall" | "subAgentActivity" => "에이전트 작업",
        _ => return None,
    })
}

fn answer_text(item: &V) -> Option<&str> {
    if item["type"] != "agentMessage"
        || !(item["phase"].is_null() || item["phase"] == "final_answer")
    {
        return None;
    }
    item["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn approval(msg: &V, sink: &Sink) -> Result<V> {
    let p = &msg["params"];
    let reason = p["reason"].as_str().unwrap_or("");
    let result = match msg["method"].as_str() {
        Some("item/commandExecution/requestApproval" | "item/fileChange/requestApproval") => {
            let detail = p["command"]
                .as_str()
                .or_else(|| p["grantRoot"].as_str())
                .unwrap_or("");
            let ok = (!detail.is_empty() || !reason.is_empty())
                && sink.approve(format!(
                    "{reason}\n{detail}\n{}",
                    p["cwd"].as_str().unwrap_or("")
                ))?;
            json!({"decision":if ok {"accept"} else {"decline"}})
        }
        Some("item/permissions/requestApproval") => {
            let ok = sink.approve(format!("{reason}\n{}", p["permissions"]))?;
            json!({"permissions":if ok {p["permissions"].clone()}else{json!({})},"scope":"turn"})
        }
        Some("mcpServer/elicitation/request") => {
            let simple = p["mode"] == "form"
                && p["requestedSchema"]["properties"]
                    .as_object()
                    .is_some_and(|v| v.is_empty());
            if simple && sink.approve(format!("{}\n{}", p["serverName"], p["message"]))? {
                json!({"action":"accept","content":{}})
            } else {
                json!({"action":"decline"})
            }
        }
        _ => {
            return Ok(
                json!({"id":msg["id"],"error":{"code":-32601,"message":"Unsupported in nirm. Ask via the final answer."}}),
            );
        }
    };
    Ok(json!({"id":msg["id"],"result":result}))
}

impl Agent for Codex {
    fn name(&self) -> &'static str {
        "Codex"
    }
    fn ask(&mut self, question: &str, sink: &Sink) -> Result<String> {
        if self.0.is_none() {
            self.0 = Some(Server::start(sink)?)
        }
        self.0.as_mut().unwrap().ask(question, sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_show_final_agent_text_and_actual_tools() {
        assert_eq!(activity(&json!({"type":"webSearch"})), Some("웹 검색"));
        assert_eq!(
            activity(&json!({"type":"commandExecution"})),
            Some("터미널 실행")
        );
        for t in ["reasoning", "mcpToolCall", "webSearch"] {
            assert_eq!(answer_text(&json!({"type":t,"text":"private"})), None);
        }
        assert_eq!(
            answer_text(&json!({"type":"agentMessage","phase":"commentary","text":"checking"})),
            None
        );
        assert_eq!(
            answer_text(&json!({"type":"agentMessage","phase":"final_answer","text":"  result "})),
            Some("result")
        );
    }
}
