//! Reuse one private HTTPS helper. Only the playback thread owns the audio device.
use super::{COOLDOWN, EPOCH};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};
static SERVICE: Mutex<Option<Service>> = Mutex::new(None);
struct Service {
    child: Child,
    replies: mpsc::Receiver<String>,
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Service {
    fn connect(slot: &mut Option<Self>) -> Option<&mut Self> {
        if slot
            .as_mut()
            .is_some_and(|s| matches!(s.child.try_wait(), Ok(None)))
        {
            return slot.as_mut();
        }
        let mut child = Command::new("/usr/bin/python")
            .args(["-I", "-c", include_str!("../synthesize.py"), "--serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Some(slot.insert(Service { child, replies }))
    }
    fn send(&mut self, s: &str) -> Option<()> {
        writeln!(self.child.stdin.as_mut()?, "{s}").ok()
    }
}
pub(super) fn warm() {
    if !super::local_only() && !std::path::Path::new("config/vertex-tts.local.json").is_file() {
        return;
    }
    if let Ok(mut slot) = SERVICE.try_lock()
        && let Some(s) = Service::connect(&mut slot)
    {
        let _ = s.send("warm");
    }
}

#[derive(Default)]
struct Player {
    child: Option<Child>,
    input: Option<mpsc::Sender<Vec<u8>>>,
    gain: Option<f32>,
}
impl Drop for Player {
    fn drop(&mut self) {
        if let Some(p) = self.child.as_mut() {
            let _ = p.kill();
            let _ = p.wait();
        }
    }
}
impl Player {
    fn push(&mut self, mut block: Vec<u8>) -> Option<()> {
        if block.is_empty() || !block.len().is_multiple_of(2) {
            return None;
        }
        level(&mut block, &mut self.gain);
        if self.child.is_none() {
            let mut p = Command::new("paplay")
                .args([
                    "--raw",
                    "--format=s16le",
                    "--rate=24000",
                    "--channels=1",
                    if super::local_only() {
                        "--latency-msec=40"
                    } else {
                        "--latency-msec=80"
                    },
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut pipe = p.stdin.take()?;
            let (tx, rx) = mpsc::channel::<Vec<u8>>();
            thread::spawn(move || {
                for bytes in rx {
                    if pipe.write_all(&bytes).is_err() {
                        break;
                    }
                }
            });
            self.child = Some(p);
            self.input = Some(tx);
        }
        self.input.as_ref()?.send(block).ok()
    }
    fn finish(&mut self, epoch: u64) {
        self.input = None;
        let Some(p) = self.child.as_mut() else {
            return;
        };
        let start = Instant::now();
        while current(epoch)
            && start.elapsed() < Duration::from_secs(42)
            && matches!(p.try_wait(), Ok(None))
        {
            thread::sleep(Duration::from_millis(12));
        }
    }
}
fn current(epoch: u64) -> bool {
    EPOCH.load(Ordering::Acquire) == epoch
}

// Smooth level changes between packets and reserve peak headroom. No full-clip lookahead.
fn level(bytes: &mut [u8], gain: &mut Option<f32>) {
    let count = bytes.len() / 2;
    let energy: f32 = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| f32::from(i16::from_le_bytes(*p)).powi(2))
        .sum();
    let rms = (energy / count as f32).sqrt();
    let target = if rms > 700.0 {
        (3430.0 / rms).clamp(0.22, 1.00)
    } else {
        gain.unwrap_or(0.52)
    };
    let from = gain.unwrap_or(target);
    let to = from + (target - from) * (1.0 - (-(count as f32) / 7000.0).exp());
    for (i, p) in bytes.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let x = f32::from(i16::from_le_bytes(*p)) * (from + (to - from) * i as f32 / count as f32);
        p.copy_from_slice(&(x.clamp(-26000., 26000.) as i16).to_le_bytes());
    }
    *gain = Some(to);
}

fn receive(
    s: &mut Service,
    text: &str,
    is_current: impl Fn() -> bool,
    player: &mut Player,
) -> Option<bool> {
    if !is_current() {
        return None;
    }
    s.send(&serde_json::to_string(text).ok()?)?;
    let start = Instant::now();
    while is_current() && start.elapsed() < Duration::from_millis(4500) {
        let line = match s.replies.recv_timeout(Duration::from_millis(12)) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return None,
        };
        if !is_current() {
            return None;
        }
        match line.as_str() {
            "done" if player.child.is_some() => return Some(true),
            "local" if player.child.is_none() => return Some(false),
            _ => player.push(STANDARD.decode(line.strip_prefix("pcm ")?).ok()?)?,
        }
    }
    None
}

// Local fallback is safe only before the first packet has reached the player.
pub(super) fn play(text: &str, epoch: u64) -> bool {
    if !super::local_only() && !std::path::Path::new("config/vertex-tts.local.json").is_file() {
        return false;
    }
    let mut player = Player::default();
    let Ok(mut slot) = SERVICE.lock() else {
        return false;
    };
    let outcome =
        Service::connect(&mut slot).and_then(|s| receive(s, text, || current(epoch), &mut player));
    if outcome.is_none() {
        *slot = None;
        if current(epoch)
            && let Ok(mut cooldown) = COOLDOWN.lock()
        {
            *cooldown = Some(Instant::now());
        }
    }
    drop(slot);
    if outcome == Some(true) {
        player.finish(epoch);
    }
    player.child.is_some() || !current(epoch)
}

#[test]
fn level_bounds_peaks_and_preserves_silence() {
    let mut gain = None;
    for sample in [0i16, 900, 32000, -32000, 0] {
        let mut bytes = sample.to_le_bytes().repeat(4800);
        level(&mut bytes, &mut gain);
        for p in bytes.as_chunks::<2>().0 {
            let value = i16::from_le_bytes(*p);
            assert!(value.unsigned_abs() <= 26000);
            assert_eq!(sample.signum(), value.signum());
        }
    }
}

#[test]
fn no_replay_after_partial_audio_or_cancellation() {
    // Only use inert processes. No test packet reaches a sound device.
    fn child() -> Child {
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }
    let (tx, replies) = mpsc::channel();
    let mut service = Service {
        child: child(),
        replies,
    };
    let mut player = Player::default();
    assert!(receive(&mut service, "취소", || false, &mut player).is_none());
    tx.send("local".into()).unwrap();
    assert_eq!(
        receive(&mut service, "로컬", || true, &mut player),
        Some(false)
    );
    assert!(player.child.is_none());
    let (input, played) = mpsc::channel();
    player.child = Some(child());
    player.input = Some(input);
    tx.send("pcm AQACAA==".into()).unwrap();
    tx.send("failed".into()).unwrap();
    assert!(receive(&mut service, "중단", || true, &mut player).is_none());
    assert_eq!(played.try_recv().unwrap().len(), 4);
    assert!(played.try_recv().is_err());
    assert!(player.child.is_some());
}
