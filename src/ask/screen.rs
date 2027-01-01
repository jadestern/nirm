//! A consented, bounded stream. There is no whole-desktop fallback.
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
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
            .arg(&self.key)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let writer = Arc::clone(&inbox);
        let out = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line.len() > 4_000_000 || !line.starts_with("/9j/") {
                    break;
                }
                writer.lock().unwrap().replace(line, Instant::now());
                super::wake();
            }
            writer.lock().unwrap().closed = true;
            super::wake();
        });
        Ok(Guide {
            goal: self.goal,
            label: self.label,
            key: self.key,
            child,
            inbox,
            started: Instant::now(),
            sent: 0,
            seen: 0,
            verification: None,
        })
    }
}

// Only the last local frame survives a burst. Never queue a series of uploads.
#[derive(Default)]
struct Inbox {
    revision: u64,
    latest: Option<(String, Instant)>,
    previous: Option<Instant>,
    closed: bool,
}
impl Inbox {
    fn replace(&mut self, frame: String, now: Instant) {
        self.revision += 1;
        // A solitary static frame can go immediately. During a burst, avoid
        // spending the six-image grant on transitional pages.
        let delay = if self
            .previous
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_secs(1))
        {
            Duration::from_millis(480)
        } else {
            Duration::ZERO
        };
        self.previous = Some(now);
        self.latest = Some((frame, now + delay));
    }
    fn next(&mut self, seen: &mut u64, now: Instant) -> Result<Change> {
        ensure!(!self.closed, "disconnected");
        if self.revision != *seen {
            *seen = self.revision;
            return Ok(Change::Invalidate);
        }
        if self.latest.as_ref().is_some_and(|(_, at)| now >= *at) {
            return Ok(Change::Frame(self.latest.take().unwrap().0));
        }
        Ok(Change::Idle)
    }
}
pub(super) enum Change {
    Idle,
    Invalidate,
    Frame(String),
}
pub(super) struct Guide {
    pub goal: String,
    pub label: String,
    key: String,
    child: Child,
    inbox: Arc<Mutex<Inbox>>,
    started: Instant,
    sent: u8,
    seen: u64,
    verification: Option<(String, mpsc::Receiver<bool>)>,
}
impl Guide {
    pub fn next(&mut self) -> Result<Change> {
        ensure!(self.started.elapsed().as_secs() < 120, "timeout");
        let change = self
            .inbox
            .lock()
            .unwrap()
            .next(&mut self.seen, Instant::now())?;
        match change {
            Change::Invalidate => {
                self.verification = None;
                ensure!(self.sent < 6, "frame limit");
            }
            Change::Frame(_) => self.sent += 1,
            Change::Idle => {}
        }
        Ok(change)
    }
    // Re-check the grant independently, without blocking the UI or resending the JPEG.
    pub fn verify(&mut self, answer: String) {
        let key = self.key.clone();
        let (tx, rx) = mpsc::channel();
        self.verification = Some((answer, rx));
        thread::spawn(move || {
            let ok = Target::find("").is_ok_and(|target| target.key == key);
            let _ = tx.send(ok);
            super::wake();
        });
    }
    pub fn verified(&mut self) -> Result<Option<String>> {
        let Some((_, rx)) = &self.verification else {
            return Ok(None);
        };
        match rx.try_recv() {
            Ok(true) => {
                let inbox = self.inbox.lock().unwrap();
                ensure!(!inbox.closed, "disconnected");
                if self.seen != inbox.revision {
                    return Ok(None);
                }
                Ok(self.verification.take().map(|x| x.0))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            _ => anyhow::bail!("window changed"),
        }
    }
}
impl Drop for Guide {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rapid_revisions_only_release_the_latest_stable_frame() {
        for n in 2..=100 {
            let mut inbox = Inbox::default();
            let mut seen = 0;
            let mut at = Instant::now();
            for revision in 1..=n {
                inbox.replace(revision.to_string(), at);
                assert!(matches!(inbox.next(&mut seen, at), Ok(Change::Invalidate)));
                if revision > 1 {
                    assert!(matches!(
                        inbox.next(&mut seen, at + Duration::from_millis(479)),
                        Ok(Change::Idle)
                    ));
                }
                at += Duration::from_millis(100);
            }
            at += Duration::from_millis(480);
            assert!(matches!(inbox.next(&mut seen,at),Ok(Change::Frame(s)) if s==n.to_string()));
            assert!(matches!(inbox.next(&mut seen, at), Ok(Change::Idle)));
        }
    }
    #[test]
    fn a_single_frame_does_not_require_a_redraw_and_close_wins() {
        let mut inbox = Inbox::default();
        let mut seen = 0;
        let now = Instant::now();
        inbox.replace("A".into(), now);
        assert!(matches!(inbox.next(&mut seen, now), Ok(Change::Invalidate)));
        assert!(matches!(inbox.next(&mut seen,now),Ok(Change::Frame(s)) if s=="A"));
        inbox.replace("B".into(), now);
        inbox.closed = true;
        assert!(inbox.next(&mut seen, now).is_err());
    }
}
