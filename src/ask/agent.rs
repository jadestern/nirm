//! One lazy agent session per conversation. The audio worker never sees an agent.
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(super) trait Agent: Send + 'static {
    fn prepare(&mut self, _sink: &Sink) {}
    fn renew(&mut self, sink: &Sink) {
        self.prepare(sink);
    }
    fn name(&self) -> &'static str;
    fn ask(&mut self, question: &str, sink: &Sink) -> Result<String>;
}

pub(super) enum Update {
    Progress(super::progress::Event),
    Approval(String, mpsc::Sender<bool>),
    Answer(String),
    Failed,
    Usage(u64, u64),
    Turn(String),
}

pub(super) struct Sink {
    tx: async_channel::Sender<Update>,
    pub image: Option<String>,
    pub steer: mpsc::Receiver<(String, String)>,
    closed: Arc<AtomicBool>,
}

impl Sink {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.closed.load(Ordering::Acquire), "panel closed");
        Ok(())
    }
    pub fn turn(&self, id: String) -> Result<()> {
        self.tx.send_blocking(Update::Turn(id))?;
        Ok(())
    }
    pub fn usage(&self, used: u64, limit: u64) {
        let _ = self.tx.try_send(Update::Usage(used, limit));
    }
    pub fn progress(&self, event: super::progress::Event) -> Result<()> {
        self.check()?;
        self.tx.send_blocking(Update::Progress(event))?;
        super::wake();
        Ok(())
    }
    pub fn approve(&self, description: String) -> Result<bool> {
        self.check()?;
        let (tx, rx) = mpsc::channel();
        self.tx.send_blocking(Update::Approval(description, tx))?;
        super::wake();
        loop {
            self.check()?;
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(b) => return Ok(b),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
                Err(_) => {}
            }
        }
    }
}

enum Request {
    Renew,
    Ask(String, Option<String>),
}
pub(super) struct Session {
    pub name: &'static str,
    requests: mpsc::Sender<Request>,
    pub steer: mpsc::Sender<(String, String)>,
    closed: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

impl Session {
    pub fn open(mut agent: impl Agent) -> (Self, async_channel::Receiver<Update>) {
        let (requests, rx) = mpsc::channel::<Request>();
        let (tx, updates) = async_channel::bounded(32);
        let (steer, steering) = mpsc::channel();
        let session = Self {
            steer,
            name: agent.name(),
            requests,
            closed: Arc::default(),
        };
        let mut sink = Sink {
            image: None,
            steer: steering,
            tx,
            closed: session.closed.clone(),
        };
        thread::spawn(move || {
            agent.prepare(&sink);
            for request in rx {
                if sink.check().is_err() {
                    break;
                }
                let Request::Ask(question, image) = request else {
                    agent.renew(&sink);
                    continue;
                };
                sink.image = image;
                let Ok(text) = agent.ask(&question, &sink) else {
                    let _ = sink.tx.send_blocking(Update::Failed);
                    super::wake();
                    break;
                };
                sink.image = None;
                if sink.tx.send_blocking(Update::Answer(text)).is_err() {
                    break;
                }
                super::wake();
            }
        });
        (session, updates)
    }
    pub fn renew(&self) -> bool {
        self.requests.send(Request::Renew).is_ok()
    }
    pub fn send(&self, question: String) -> bool {
        self.requests.send(Request::Ask(question, None)).is_ok()
    }
    pub fn frame(&self, question: String, image: String) -> bool {
        self.requests
            .send(Request::Ask(question, Some(image)))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake(usize);
    impl Agent for Fake {
        fn name(&self) -> &'static str {
            "Fake"
        }
        fn ask(&mut self, q: &str, sink: &Sink) -> Result<String> {
            self.0 += 1;
            let approved = sink.approve(q.to_owned())?;
            Ok(format!("{} {approved}", self.0))
        }
    }
    #[test]
    fn separate_turns_reuse_agent_but_never_reuse_approval() {
        let (session, rx) = Session::open(Fake(0));
        for (q, accept, answer) in [("first", true, "1 true"), ("next", false, "2 false")] {
            assert!(session.send(q.into()));
            let Update::Approval(s, reply) = rx.recv_blocking().unwrap() else {
                panic!()
            };
            assert_eq!(s, q);
            reply.send(accept).unwrap();
            assert!(matches!(rx.recv_blocking(), Ok(Update::Answer(s)) if s==answer));
        }
        drop(session);
        assert!(rx.recv_blocking().is_err());
    }
}
