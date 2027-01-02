//! stt/1 stdio and the tray's private live stream. The capture thread is the only
//! event publisher. Inference can lag without blocking the microphone.
use crate::presentation::{self, Guard, Lease, Priority};
use crate::usage::{self, Key};
use crate::{
    engine::{Engine, runtime},
    vad::Vad,
};
use anyhow::{Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

fn emit(event: V) -> Result<()> {
    let mut data = serde_json::to_vec(&event)?;
    data.push(b'\n');
    ensure!(data.len() <= 65536, "oversize");
    let until = Instant::now() + Duration::from_secs(1);
    for chunk in data.chunks(4096) {
        let mut fd = libc::pollfd {
            fd: 1,
            events: libc::POLLOUT,
            revents: 0,
        };
        let ms = until.saturating_duration_since(Instant::now()).as_millis() as i32;
        ensure!(
            ms > 0 && unsafe { libc::poll(&mut fd, 1, ms) } > 0,
            "output blocked"
        );
        std::io::stdout().lock().write_all(chunk)?;
    }
    Ok(())
}
struct Job {
    meta: V,
    samples: Vec<f32>,
    mic: bool,
    terms: Arc<V>,
    partial: bool,
}
enum Task {
    Wake,
    Decode(Job),
}
type Jobs = Arc<(Mutex<VecDeque<Task>>, Condvar)>;
fn wake(jobs: &Jobs) {
    jobs.0.lock().unwrap().push_back(Task::Wake);
    jobs.1.notify_one();
}
fn decoder(mut engine: Engine, jobs: Jobs, tx: mpsc::Sender<V>) -> Result<()> {
    let mut cache = None;
    loop {
        let mut queue = jobs.0.lock().unwrap();
        while queue.is_empty() {
            queue = jobs
                .1
                .wait_timeout(queue, Duration::from_millis(500))
                .unwrap()
                .0;
            ensure!(!engine.disconnected(), "disconnected");
        }
        let task = queue.pop_front().unwrap();
        drop(queue);
        let Task::Decode(Job {
            mut meta,
            samples,
            mic,
            terms,
            partial,
        }) = task
        else {
            engine.wake()?;
            continue;
        };
        let key = json!([meta["epoch"], meta["utterance"], meta["start"], meta["end"]]);
        let preview = meta["kind"] == "preview";
        let result = match cache.take() {
            Some((k, v)) if k == key && !partial => v,
            _ => engine.infer(&meta, &samples, mic, &terms)?,
        };
        if result["text"].is_string() {
            if preview && !partial {
                cache = Some((key, result.clone()))
            }
            meta["text"] = result["text"].clone();
        } else if preview {
            continue;
        } else {
            meta = json!({"kind":"error","epoch":meta["epoch"],"code":result["error"]});
        }
        tx.send(meta)?;
    }
}

fn merge_shortcuts(terms: &mut BTreeMap<String, f32>, hints: Vec<String>) {
    let mut remaining =
        60000usize.saturating_sub(serde_json::to_vec(&terms).map_or(60000, |v| v.len()));
    for name in hints.into_iter().take(crate::snippets::MAX_HINTS) {
        if name.trim().is_empty()
            || name.chars().count() > 64
            || name.chars().any(char::is_control)
            || terms.contains_key(&name)
        {
            continue;
        }
        let cost = serde_json::to_string(&name).map_or(usize::MAX, |s| s.len() + 5);
        if cost <= remaining {
            terms.insert(name, 2.);
            remaining -= cost;
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Request {
    op: String,
    epoch: u64,
    mode: String,
    source: String,
    silence: Option<usize>,
    hints: Vec<String>,
    shortcut_hints: Vec<String>,
    glossary: bool,
    wait_for_silence: bool,
    live: bool,
    levels: bool,
    draft: bool,
    data: String,
}
#[derive(Default)]
struct Capture {
    lease: Option<Lease>,
    guard_session: Option<Guard>,
    presenting: bool,
    epoch: u64,
    mic: Option<Child>,
    from_mic: bool,
    single: bool,
    draft: bool,
    live: bool,
    levels: bool,
    finished: bool,
    closed: bool,
    deadline: Option<Instant>,
    terms: Arc<V>,
    guard: bool,
    guard_count: usize,
    buffer: Vec<u8>,
    silence: usize,
    lead: usize,
    tail: usize,
    index: usize,
    seq: usize,
    settle: usize,
    partial: usize,
    peak: f32,
    samples: Vec<f32>,
    active: bool,
    speech: usize,
    quiet: usize,
    pending: VecDeque<V>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.end_mic(false).ok();
    }
}
impl Capture {
    fn end_mic(&mut self, drain: bool) -> Result<()> {
        if let Some(mut mic) = self.mic.take() {
            let _ = mic.kill();
            mic.wait()?;
            if drain {
                let n = mic
                    .stdout
                    .take()
                    .unwrap()
                    .take(65537)
                    .read_to_end(&mut self.buffer)?;
                ensure!(
                    n <= 65536 && self.buffer.len().is_multiple_of(2),
                    "incomplete"
                );
            }
        }
        Ok(())
    }
}
struct Worker {
    cap: Capture,
    last: u64,
    jobs: Jobs,
    vad: Vad,
    private: bool,
}
impl Worker {
    fn reset(&mut self) {
        self.vad.reset();
        let c = &mut self.cap;
        c.samples.clear();
        c.speech = 0;
        c.quiet = 0;
        c.active = false;
    }
    fn stop(&mut self, code: &str) -> Result<()> {
        let epoch = self.cap.epoch;
        self.cap = Capture::default();
        self.vad.reset();
        self.jobs.0.lock().unwrap().clear();
        if !code.is_empty() {
            if !self.private {
                usage::hit(Key::PluginError);
            }
            emit(json!({"kind":"error","epoch":epoch,"code":code}))?;
        }
        if epoch > 0 {
            emit(json!({"kind":"stopped","epoch":epoch}))?;
        }
        Ok(())
    }
    fn start(&mut self, r: Request) -> Result<()> {
        let silence = r.silence.unwrap_or(23);
        if r.epoch <= self.last
            || !matches!(r.mode.as_str(), "single" | "continuous")
            || !matches!(r.source.as_str(), "pcm" | "mic")
            || !(7..=40).contains(&silence)
            || r.hints.len() > 32
            || r.hints
                .iter()
                .any(|s| s.trim().is_empty() || s.chars().count() > 48)
        {
            return self.stop("invalid_request");
        }
        self.stop("")?;
        self.last = r.epoch;
        let c = &mut self.cap;
        c.epoch = r.epoch;
        c.silence = silence;
        c.single = r.mode == "single";
        c.guard = r.wait_for_silence;
        c.from_mic = r.source == "mic";
        c.presenting = r.op == "present";
        if c.presenting && r.mode != "continuous" {
            return self.stop("invalid_request");
        }
        if c.from_mic {
            let priority = match (c.presenting, self.private) {
                (false, _) => Priority::Dictation,
                (true, true) => Priority::Answer,
                (true, false) => Priority::External,
            };
            c.lease = Lease::new(&runtime(), priority).ok();
            if c.presenting {
                if c.lease.is_none() {
                    return self.stop("device");
                }
                if c.lease.as_ref().unwrap().interrupted() {
                    return self.stop("yielded");
                }
                c.guard_session = Guard::open();
                if c.guard_session.is_none() {
                    return self.stop("locked");
                }
            }
        }
        c.draft = self.private && r.draft && !c.single;
        c.levels = r.levels || c.presenting;
        c.live = (c.draft || c.presenting) && r.live;
        if !self.private {
            usage::hit(if c.from_mic {
                Key::PluginMic
            } else {
                Key::PluginPcm
            });
            if !r.hints.is_empty() {
                usage::hit(Key::Hints);
            }
        }
        let short = c.single && !r.hints.is_empty();
        c.lead = if short { 23 } else { 7 };
        c.tail = if short { 12.min(silence) } else { 5 };
        let mut terms = BTreeMap::<String, f32>::new();
        let path = std::path::Path::new("config/phrases.local.json");
        if r.glossary && path.exists() {
            match std::fs::read(path)
                .ok()
                .and_then(|v| serde_json::from_slice(&v).ok())
            {
                Some(t) => terms = t,
                None => return self.stop("invalid_request"),
            }
        }
        terms.extend(r.hints.into_iter().map(|s| (s, 2.)));
        if self.private {
            merge_shortcuts(&mut terms, r.shortcut_hints);
        }
        if serde_json::to_vec(&terms)?.len() > 60000 {
            return self.stop("oversize");
        }
        c.terms = Arc::new(json!(terms));
        if c.from_mic {
            let Ok(out) = Command::new("timeout")
                .args(["2", "pactl", "get-default-source"])
                .output()
            else {
                return self.stop("device");
            };
            let name = String::from_utf8_lossy(&out.stdout);
            let name = name.trim();
            if !out.status.success() || name.is_empty() || name.ends_with(".monitor") {
                return self.stop("device");
            }
            let child = Command::new("flock")
                .args(["--no-fork", "--wait", "0.6"])
                .arg(runtime().join("stt-microphone.lock"))
                .args([
                    "parec",
                    "-d",
                    name,
                    "--raw",
                    "--format=s16le",
                    "--rate=16000",
                    "--channels=1",
                    "--latency-msec=32",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn();
            let Ok(child) = child else {
                return self.stop("device");
            };
            c.mic = Some(child);
            wake(&self.jobs);
            c.deadline = Some(Instant::now() + Duration::from_secs(5));
        }
        Ok(())
    }
    fn request(&mut self, line: &[u8]) -> Result<()> {
        let Ok(r) = serde_json::from_slice::<Request>(line) else {
            return self.stop("invalid_request");
        };
        if r.epoch == 0 || r.epoch >= 1 << 53 {
            return self.stop("invalid_request");
        }
        if matches!(r.op.as_str(), "start" | "present") {
            return self.start(r);
        }
        if self.cap.epoch != r.epoch {
            return Ok(());
        }
        match r.op.as_str() {
            "stop" => self.stop(""),
            "drain" if self.cap.single && !self.cap.from_mic => {
                if self.cap.closed {
                    Ok(())
                } else if self.cap.active {
                    self.stop("incomplete")
                } else {
                    self.stop("")
                }
            }
            "audio" if !self.cap.from_mic => {
                if self.cap.closed {
                    return Ok(());
                }
                let Ok(data) = STANDARD.decode(r.data) else {
                    return self.stop("invalid_request");
                };
                self.cap.buffer.extend(data);
                self.feed(false)
            }
            "finish" if self.cap.draft => {
                if self.cap.finished {
                    return Ok(());
                }
                self.cap.finished = true;
                self.cap.deadline = Some(Instant::now() + Duration::from_secs(5));
                if self.cap.end_mic(true).is_err() || !self.cap.buffer.len().is_multiple_of(2) {
                    return self.stop("incomplete");
                }
                self.feed(true)?;
                if self.cap.speech >= 3 {
                    self.submit("finish", 0)?;
                }
                self.cap.closed = true;
                if self.cap.pending.is_empty() {
                    self.stop("")?
                }
                Ok(())
            }
            _ => self.stop("invalid_request"),
        }
    }
    fn submit(&mut self, reason: &str, trim: usize) -> Result<()> {
        let c = &mut self.cap;
        let preview = matches!(reason, "preview" | "partial");
        let partial = reason == "partial";
        if preview && c.finished {
            return Ok(());
        }
        let start = c.index - c.samples.len();
        let end = c.index - trim;
        let mut meta = json!({"epoch":c.epoch,"utterance":c.seq,"start":start,"end":end});
        if !preview {
            if c.pending.len() >= 4 {
                return self.stop("overload");
            }
            meta["kind"] = json!("endpoint");
            meta["end_reason"] = json!(reason);
            emit(meta.clone())?;
            if c.single {
                if reason == "limit" {
                    return self.stop("limit");
                }
                c.end_mic(false)?;
                c.closed = true;
            }
            c.pending.push_back(meta.clone());
            if c.draft && c.live && matches!(reason, "pause" | "silence") {
                c.settle = c.index + (47 - c.quiet) * 512
            }
        } else {
            c.partial = c.index;
        }
        meta["kind"] = json!(if preview { "preview" } else { "final" });
        let mut q = self.jobs.0.lock().unwrap();
        if matches!(q.back(), Some(Task::Decode(j)) if j.meta["kind"] == "preview") {
            q.pop_back();
        }
        q.push_back(Task::Decode(Job {
            meta,
            samples: c.samples[..end - start].to_vec(),
            mic: c.from_mic,
            terms: if partial {
                Arc::new(json!({}))
            } else {
                c.terms.clone()
            },
            partial,
        }));
        self.jobs.1.notify_one();
        Ok(())
    }
    fn feed(&mut self, finish: bool) -> Result<()> {
        while self.cap.epoch > 0
            && !self.cap.closed
            && (self.cap.buffer.len() >= 1024 || finish && !self.cap.buffer.is_empty())
        {
            let c = &mut self.cap;
            let n = c.buffer.len().min(1024);
            let mut frame = [0f32; 512];
            for (v, b) in frame.iter_mut().zip(c.buffer[..n].as_chunks::<2>().0) {
                *v = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.;
            }
            c.buffer.drain(..n);
            let p = self.vad.probability(&frame)?;
            if c.guard {
                c.guard_count = if p < 0.35 { c.guard_count + 1 } else { 0 };
                if c.guard_count >= 10 {
                    self.vad.reset();
                    c.guard = false;
                }
                continue;
            }
            let epoch = c.epoch;
            if c.index == 0 {
                emit(json!({"kind":"listening","epoch":epoch}))?;
                if !finish {
                    c.deadline = None
                }
            }
            c.index += n / 2;
            c.samples.extend(&frame[..n / 2]);
            if !c.active {
                if c.samples.len() > c.lead * 512 {
                    c.samples.drain(..c.samples.len() - c.lead * 512);
                }
                c.active = p >= 0.5;
                if c.active && c.from_mic {
                    wake(&self.jobs);
                }
            }
            if c.active {
                if p >= 0.35 {
                    c.speech += 1;
                    c.quiet = 0;
                    if c.speech == 3 {
                        c.seq += 1;
                        c.settle = 0;
                        emit(json!({"kind":"speech","epoch":epoch,"utterance":c.seq}))?;
                    }
                } else {
                    c.quiet += 1
                }
            }
            if (c.live || c.levels) && !finish {
                c.peak = c
                    .peak
                    .max((frame.iter().map(|x| x * x).sum::<f32>() / 512.).sqrt());
                if c.index.is_multiple_of(1536) {
                    emit(json!({"kind":"level","epoch":epoch,"rms":c.peak}))?;
                    c.peak = 0.;
                }
                if c.live && c.settle > 0 && !c.active {
                    let frames = if c.index >= c.settle {
                        c.settle = 0;
                        47
                    } else if c.index + 24 * 512 == c.settle {
                        23
                    } else {
                        0
                    };
                    if frames != 0 {
                        emit(
                            json!({"kind":"settled","epoch":epoch,"utterance":c.seq,"frames":frames}),
                        )?;
                    }
                }
            }
            if c.quiet >= c.silence || c.samples.len() >= 384000 {
                if c.speech >= 3 {
                    let reason = if c.quiet >= c.silence {
                        "silence"
                    } else {
                        "limit"
                    };
                    let trim = c.quiet.saturating_sub(c.tail) * 512;
                    self.submit(reason, trim.saturating_sub(512 - n / 2))?;
                }
                self.reset();
            } else if c.speech >= 3 && c.quiet == c.tail && n == 1024 {
                let split = if c.live && c.silence == 23 { 7 } else { 16 };
                if c.draft && c.samples.len() >= split * 16000 {
                    self.submit("pause", 0)?;
                    self.reset();
                } else {
                    self.submit("preview", 0)?;
                }
            } else if c.live
                && c.speech >= 12
                && c.quiet == 0
                && c.index - c.partial >= 8192
                && c.pending.is_empty()
            {
                self.submit("partial", 0)?;
            }
        }
        Ok(())
    }
    fn result(&mut self, mut v: V) -> Result<()> {
        let c = &mut self.cap;
        if c.epoch == 0 || v["epoch"] != c.epoch {
            return Ok(());
        }
        if v["kind"] == "error" {
            return self.stop(v["code"].as_str().unwrap_or("inference"));
        }
        if v["kind"] == "preview" {
            if c.live && !c.finished && c.active && v["utterance"] == c.seq && v["text"] != "" {
                v.as_object_mut().unwrap().remove("start");
                if serde_json::to_vec(&v)?.len() < 65536 {
                    emit(v)?
                }
            }
            return Ok(());
        }
        let Some(expected) = c.pending.pop_front() else {
            return self.stop("inference");
        };
        if ["utterance", "start", "end", "end_reason"]
            .iter()
            .any(|k| v[*k] != expected[*k])
        {
            return self.stop("inference");
        }
        if serde_json::to_vec(&v)?.len() >= 65536 {
            return self.stop("oversize");
        }
        if c.presenting
            && let Some(control) = v["text"].as_str().and_then(presentation::control)
        {
            v["control"] = json!(control);
        }
        emit(v)?;
        if !self.private {
            usage::hit(Key::PluginResult);
        }
        if c.single || c.finished && c.pending.is_empty() {
            self.stop("")?;
        }
        Ok(())
    }
}
pub fn run(private: bool) -> Result<()> {
    let vad = Vad::load()?;
    let engine = Engine::connect()?;
    let jobs = Jobs::default();
    let (tx, rx) = mpsc::channel();
    let tasks = jobs.clone();
    thread::spawn(move || {
        let _ = decoder(engine, tasks, tx);
    });
    let mut w = Worker {
        cap: Capture::default(),
        last: 0,
        jobs,
        vad,
        private,
    };
    emit(json!({"kind":"ready","version":1,"rate":16000}))?;
    let mut buf = vec![];
    loop {
        let mic = w
            .cap
            .mic
            .as_ref()
            .and_then(|c| c.stdout.as_ref())
            .map_or(-1, AsRawFd::as_raw_fd);
        let mut fds = [0, mic].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        let epoch = w.cap.epoch;
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, if epoch == 0 { 250 } else { 10 }) } < 0 {
            continue;
        }
        if fds[0].revents != 0 {
            let mut bytes = [0u8; 65536];
            let n = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
            if n <= 0 {
                break;
            }
            buf.extend_from_slice(&bytes[..n as usize]);
            while let Some(i) = buf.iter().position(|x| *x == b'\n') {
                if i > 131072 {
                    w.stop("oversize")?;
                    bail!("oversize")
                }
                w.request(&buf[..i])?;
                buf.drain(..=i);
            }
            if buf.len() > 131072 {
                w.stop("oversize")?;
                break;
            }
        }
        if w.cap.presenting {
            if w.cap.lease.as_ref().is_some_and(Lease::interrupted) {
                w.stop("yielded")?;
                continue;
            }
            if w.cap.guard_session.as_mut().is_some_and(|g| !g.active()) {
                w.stop("locked")?;
                continue;
            }
        }
        loop {
            match rx.try_recv() {
                Ok(v) => w.result(v)?,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    w.stop("inference")?;
                    bail!("inference disconnected")
                }
            }
        }
        if fds[1].revents != 0
            && epoch == w.cap.epoch
            && let Some(child) = w.cap.mic.as_mut()
        {
            let mut bytes = [0u8; 1024];
            let n = child.stdout.as_mut().unwrap().read(&mut bytes)?;
            if n == 0 {
                w.stop("device")?
            } else {
                w.cap.buffer.extend_from_slice(&bytes[..n]);
                w.feed(false)?;
            }
        }
        if w.cap.deadline.is_some_and(|t| Instant::now() >= t) {
            w.stop(if w.cap.finished {
                "incomplete"
            } else {
                "no_pcm"
            })?;
        }
    }
    Ok(())
}

#[test]
fn shortcut_terms_preserve_existing_weights_and_limits() {
    let mut terms = BTreeMap::from([("기존".to_owned(), 4.)]);
    merge_shortcuts(
        &mut terms,
        vec!["기존".into(), "구문 분석".into(), "a".repeat(65), "".into()],
    );
    assert_eq!(terms.len(), 2);
    assert_eq!(terms["기존"], 4.);
    assert_eq!(terms["구문 분석"], 2.);
    let mut full = BTreeMap::from([("x".repeat(59990), 1.)]);
    merge_shortcuts(&mut full, vec!["추가".into()]);
    assert_eq!(full.len(), 1);
}
