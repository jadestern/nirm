//! A consented, bounded stream. There is no whole-desktop fallback.
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};
fn helper() -> Command {
    let mut c = Command::new("/usr/bin/python");
    c.args(["-I", "-c", include_str!("window.py")])
        .stderr(Stdio::null());
    c
}
pub(super) struct Target {
    pub label: String,
    pub goal: String,
    key: String,
    created: Instant,
}
impl Target {
    pub fn find(goal: &str) -> Result<Self> {
        let out = helper().arg("target").output()?;
        ensure!(out.status.success(), "window");
        let v: Value = serde_json::from_slice(&out.stdout)?;
        let app = v[1].as_str().unwrap_or("");
        ensure!(v[0].is_u64() && !app.is_empty(), "window");
        Ok(Self {
            label: app.chars().filter(|c| !c.is_control()).take(60).collect(),
            goal: goal.into(),
            key: v.to_string(),
            created: Instant::now(),
        })
    }
    pub fn begin(self) -> Result<Guide> {
        ensure!(self.created.elapsed().as_secs() < 45, "expired");
        let mut child = helper()
            .arg(self.key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let out = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line.len() > 4_000_000 || !line.starts_with("/9j/") || tx.send(line).is_err() {
                    break;
                }
                super::wake();
            }
        });
        Ok(Guide {
            goal: self.goal,
            label: self.label,
            child,
            rx,
            started: Instant::now(),
            sent: false,
        })
    }
}
pub(super) struct Guide {
    pub goal: String,
    pub label: String,
    child: Child,
    rx: mpsc::Receiver<String>,
    started: Instant,
    sent: bool,
}
impl Guide {
    pub fn next(&mut self) -> Result<Option<String>> {
        ensure!(self.started.elapsed().as_secs() < 120, "timeout");
        if self.sent {
            writeln!(self.child.stdin.as_mut().unwrap(), "next")?;
            self.sent = false;
        }
        match self.rx.try_recv() {
            Ok(frame) => {
                self.sent = true;
                Ok(Some(frame))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(_) => anyhow::bail!("disconnected"),
        }
    }
}
impl Drop for Guide {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
