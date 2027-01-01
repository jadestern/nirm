//! Only explicit model selection can switch the transport.
// Claude is text-only. It never inherits Codex's tools or approval channel.
use super::agent::{Agent, Sink};
use anyhow::{Result, bail, ensure};
use std::{
    io::{Read, Write},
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
        let read = thread::spawn(move || {
            let mut s = String::new();
            stdout.take(1024 * 1024).read_to_string(&mut s).map(|_| s)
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
            thread::sleep(Duration::from_millis(50));
        }
        let answer = read.join().map_err(|_| anyhow::anyhow!("reader"))??;
        ensure!(
            !answer.trim().is_empty() && answer.len() < 1024 * 1024,
            "incomplete"
        );
        Ok(answer.trim().into())
    }
}
