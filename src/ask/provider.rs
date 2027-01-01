//! Only explicit model selection can switch the transport.
// Claude is text-only. It never inherits Codex's tools or approval channel.
use super::agent::{Agent, Sink};
use anyhow::{Result, bail, ensure};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
#[derive(Default, Clone, Copy, Eq, PartialEq, Debug)]
pub(super) enum Engine {
    #[default]
    Codex,
    Claude,
}
impl Engine {
    pub fn configured() -> Self {
        if std::env::var("NIRM_MODEL").as_deref() == Ok("claude") {
            Self::Claude
        } else {
            Self::Codex
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
        }
    }
}
pub(super) struct Claude;
impl Agent for Claude {
    fn name(&self) -> &'static str {
        "Claude"
    }
    fn ask(&mut self, question: &str, sink: &Sink) -> Result<String> {
        sink.check()?;
        let dir = tempfile::tempdir()?;
        let mut child = Command::new("claude")
            .args([
                "--bare",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "-p",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--tools",
                "",
                "--system-prompt",
            ])
            .arg(format!(
                "니름 AI다. 한국어로 간결하게 답한다. 실제 작업을 실행할 수 없다.\n{}\n{}",
                super::a2ui::GUIDE,
                super::speech::GUIDE
            ))
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let q = question.to_string();
        thread::spawn(move || {
            let _ = input.write_all(q.as_bytes());
        });
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let read = thread::spawn(move || {
            parse_stream(stdout, |text| {
                let _ = tx.send(text);
            })
        });
        let start = Instant::now();
        loop {
            if sink.check().is_err() || start.elapsed() > Duration::from_secs(180) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("cancelled")
            }
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Claude unavailable");
                break;
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(text) => {
                    if sink
                        .progress(super::progress::Event::Text {
                            kind: super::progress::Message::Answer,
                            id: "claude".into(),
                            text,
                            replace: false,
                        })
                        .is_err()
                    {
                        let _ = child.kill();
                        let _ = child.wait();
                        bail!("closed");
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(_) => {}
            }
        }
        let answer = read.join().map_err(|_| anyhow::anyhow!("reader"))??;
        ensure!(
            !answer.trim().is_empty() && answer.len() < 1024 * 1024,
            "incomplete"
        );
        Ok(answer.trim().into())
    }
}

// The CLI emits the full assistant message a second time. Only text deltas
// drive the preview and only a successful result enters history.
fn parse_stream(reader: impl Read, mut preview: impl FnMut(String)) -> Result<String> {
    let mut stream = BufReader::new(reader.take(8 * 1024 * 1024));
    let mut line = String::new();
    loop {
        line.clear();
        ensure!(stream.read_line(&mut line)? > 0, "missing result");
        let data: serde_json::Value = serde_json::from_str(&line)?;
        match data["type"].as_str() {
            Some("stream_event")
                if data["event"]["type"] == "content_block_delta"
                    && data["event"]["delta"]["type"] == "text_delta" =>
            {
                if let Some(text) = data["event"]["delta"]["text"].as_str() {
                    preview(text.into());
                }
            }
            Some("result") => {
                ensure!(
                    data["subtype"] == "success" && data["is_error"] != true,
                    "unsuccessful result"
                );
                return Ok(data["result"].as_str().unwrap_or_default().to_owned());
            }
            _ => {}
        }
    }
}

#[test]
fn cli_stream_filters_and_requires_success() {
    let lines = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","text":"private"}}}
{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"본문"}}}
{"type":"assistant","message":"duplicate"}
{"type":"result","subtype":"success","is_error":false,"result":"본문"}
"#;
    let mut seen = vec![];
    assert_eq!(
        parse_stream(lines.as_bytes(), |s| seen.push(s)).unwrap(),
        "본문"
    );
    assert_eq!(seen, ["본문"]);
    for bad in [
        "",
        "{}",
        r#"{"type":"result","subtype":"success","is_error":true}"#,
    ] {
        assert!(parse_stream(bad.as_bytes(), |_| {}).is_err());
    }
}
