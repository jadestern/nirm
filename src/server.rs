//! Per-user ONNX model server. Each client can have only one request in flight.
//! The owning thread serializes inference and gives finals priority over previews.
mod standby;
use crate::{engine, onnx::Nano};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::MetadataExt,
            net::{UnixListener, UnixStream},
        },
    },
    sync::mpsc::{self, Sender},
    thread,
    time::{Duration, Instant},
};

struct Job {
    fields: Value,
    samples: Vec<f32>,
    client: UnixStream,
    reply: Sender<Value>,
}
enum Event {
    Connected(UnixStream),
    Closed,
    Query(Job),
}
#[derive(Default)]
struct Queue {
    mic: VecDeque<Job>,
    pcm: VecDeque<Job>,
    preview: VecDeque<Job>,
    pcm_next: bool,
}
impl Queue {
    fn push(&mut self, job: Job) {
        let n = self.mic.len() + self.pcm.len();
        let preview = job.fields["kind"] == "preview";
        if n >= 8 || preview && (n > 0 || self.preview.len() >= 2) {
            let _ = job.reply.send(json!({"error":"overload"}));
        } else if preview {
            self.preview.push_back(job)
        } else if job.fields["mic"] == true {
            self.mic.push_back(job)
        } else {
            self.pcm.push_back(job)
        }
    }
    fn pop(&mut self) -> Option<Job> {
        if !self.mic.is_empty() && (!self.pcm_next || self.pcm.is_empty()) {
            self.pcm_next = true;
            self.mic.pop_front()
        } else if !self.pcm.is_empty() {
            self.pcm_next = false;
            self.pcm.pop_front()
        } else {
            self.preview.pop_front()
        }
    }
}
fn send(s: &mut UnixStream, v: Value) -> Result<()> {
    let json = serde_json::to_vec(&v)?;
    ensure!(json.len() <= 65536, "oversize");
    s.write_all(&(json.len() as u32).to_be_bytes())?;
    s.write_all(&[0; 4])?;
    s.write_all(&json)?;
    Ok(())
}
fn client(
    mut s: UnixStream,
    id: u64,
    backend: engine::Backend,
    cpu: Option<crate::onnx::CpuConfig>,
    tx: &Sender<Event>,
) -> Result<()> {
    let timeout = Some(Duration::from_secs(5));
    s.set_write_timeout(timeout)?;
    send(
        &mut s,
        json!({"engine":backend.profile(cpu),"id":id,"wake":backend == engine::Backend::Cuda}),
    )?;
    loop {
        let mut header = [0; 8];
        s.set_read_timeout(None)?;
        s.read_exact(&mut header[..1])?;
        s.set_read_timeout(timeout)?;
        s.read_exact(&mut header[1..])?;
        let size = u32::from_be_bytes(header[..4].try_into()?) as usize;
        let count = u32::from_be_bytes(header[4..].try_into()?) as usize;
        ensure!((1..=65536).contains(&size) && count <= 384000, "bad frame");
        let mut bytes = vec![0; size];
        s.read_exact(&mut bytes)?;
        let fields: Value = serde_json::from_slice(&bytes)?;
        let key = fields["key"].clone();
        ensure!(
            key[0] == id
                && fields["terms"].is_object()
                && fields["mic"].is_boolean()
                && match fields["kind"].as_str() {
                    Some("wake") => backend == engine::Backend::Cuda && count == 0,
                    Some("preview" | "final") => count > 0,
                    _ => false,
                },
            "bad request"
        );
        bytes.resize(count * 4, 0);
        s.read_exact(&mut bytes)?;
        let samples = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|x| f32::from_le_bytes(*x))
            .collect();
        let (reply, rx) = mpsc::channel();
        tx.send(Event::Query(Job {
            fields,
            samples,
            client: s.try_clone()?,
            reply,
        }))?;
        let mut result = rx.recv()?;
        result["key"] = key;
        send(&mut s, result)?;
    }
}
fn run(nano: &mut Nano, standby: &mut standby::Standby, job: Job) {
    let mut fd = libc::pollfd {
        fd: job.client.as_raw_fd(),
        events: libc::POLLRDHUP,
        revents: 0,
    };
    if unsafe { libc::poll(&mut fd, 1, 0) } != 0 {
        return;
    }
    if !standby.wake() {
        let _ = job.reply.send(json!({"error":"cuda_restore"}));
        return;
    }
    if job.fields["kind"] == "wake" {
        let _ = job.reply.send(json!({"awake":true}));
        return;
    }
    let response = match nano.infer(&job.samples, &job.fields["terms"]) {
        Ok(Some(t)) => json!({"text":t}),
        Ok(None) => json!({"error":"incomplete"}),
        Err(_) => json!({"error":"inference"}),
    };
    let _ = job.reply.send(response);
}

pub fn serve() -> Result<()> {
    let backend = engine::Backend::selected()?;
    ensure!(backend != engine::Backend::Torch, "invalid ONNX backend");
    let dir = engine::private_dir()?;
    let fd: i32 = std::env::args().nth(2).unwrap_or_default().parse()?;
    let inherited = fs::metadata(format!("/proc/self/fd/{fd}"))?;
    let expected = fs::symlink_metadata(dir.join(backend.lock()))?;
    ensure!(
        fd >= 3
            && expected.is_file()
            && inherited.dev() == expected.dev()
            && inherited.ino() == expected.ino(),
        "invalid model lock"
    );
    // The inherited descriptor lives until process exit.
    ensure!(
        unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "engine already running"
    );
    unsafe {
        libc::umask(0o077);
    }
    let cpu = backend.cpu_config()?;
    let mut nano = Nano::load(cpu)?;
    nano.infer(&[0.; 16000], &json!({}))?;
    let path = dir.join(backend.socket());
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    let (tx, rx) = mpsc::channel();
    let accept = tx.clone();
    thread::spawn(move || {
        for s in listener.incoming().flatten() {
            if rustix::net::sockopt::socket_peercred(&s)
                .is_ok_and(|c| c.uid.as_raw() == unsafe { libc::getuid() })
                && accept.send(Event::Connected(s)).is_err()
            {
                break;
            }
        }
    });
    let mut standby = standby::Standby::new(backend == engine::Backend::Cuda);
    let mut clients = 0;
    let mut last = Instant::now();
    let mut next_id = 0;
    let mut queue = Queue::default();
    loop {
        if clients == 0 && last.elapsed() >= Duration::from_secs(30) {
            break;
        }
        let timeout = if queue.mic.is_empty() && queue.pcm.is_empty() && queue.preview.is_empty() {
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        };
        if let Ok(event) = rx.recv_timeout(timeout) {
            for msg in std::iter::once(event).chain(rx.try_iter()) {
                match msg {
                    Event::Connected(s) if clients < 32 => {
                        clients += 1;
                        next_id += 1;
                        let tx = tx.clone();
                        thread::spawn(move || {
                            let _ = client(s, next_id, backend, cpu, &tx);
                            let _ = tx.send(Event::Closed);
                        });
                    }
                    Event::Connected(_) => {}
                    Event::Closed => {
                        clients -= 1;
                        last = Instant::now();
                    }
                    Event::Query(job) => queue.push(job),
                }
            }
        }
        if let Some(job) = queue.pop() {
            run(&mut nano, &mut standby, job)
        } else {
            standby.idle()
        }
    }
    let cleanup = fs::remove_file(path);
    if standby.driver_locked() {
        // This dedicated server has no clients left. CUDA destructors block
        // on a suspended driver, so exit without reloading the model into VRAM.
        unsafe { libc::_exit(0) }
    }
    cleanup?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(kind: &str, mic: bool) -> Job {
        Job {
            fields: json!({"kind":kind,"mic":mic}),
            samples: vec![],
            client: UnixStream::pair().unwrap().0,
            reply: mpsc::channel().0,
        }
    }
    #[test]
    fn prioritize_finals_and_limit_waiters() {
        let mut q = Queue::default();
        for _ in 0..3 {
            q.push(job("preview", true));
        }
        q.push(job("final", true));
        q.push(job("final", false));
        q.push(job("preview", false));
        for _ in 0..12 {
            q.push(job("final", true));
        }
        assert_eq!(q.mic.len() + q.pcm.len(), 8);
        assert_eq!(q.preview.len(), 2);
        assert_eq!(q.pop().unwrap().fields["mic"], true);
        assert_eq!(q.pop().unwrap().fields["mic"], false);
        for _ in 0..6 {
            assert_eq!(q.pop().unwrap().fields["kind"], "final");
        }
        assert_eq!(q.pop().unwrap().fields["kind"], "preview");
    }
}
