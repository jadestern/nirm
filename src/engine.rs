//! Local Nano model protocol. The pinned Transformers service is shared with existing clients.
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Engine {
    socket: UnixStream,
    id: u64,
    revision: u64,
}
pub fn runtime() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/tmp".into())
}
fn receive(socket: &mut UnixStream) -> Result<Value> {
    let mut header = [0; 8];
    socket.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header[..4].try_into()?) as usize;
    ensure!(
        (1..=65536).contains(&size) && header[4..] == [0; 4],
        "invalid engine header"
    );
    let mut buf = vec![0; size];
    socket.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}
impl Engine {
    pub fn connect() -> Result<Self> {
        // Same UID and private directory as stt.inference_client.
        let uid = unsafe { libc::getuid() };
        let dir = runtime().join(format!("stt-{uid}"));
        if !dir.exists() {
            DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        }
        let m = fs::symlink_metadata(&dir)?;
        ensure!(
            m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0,
            "unsafe STT directory"
        );
        let path = dir.join("asr.sock");
        let mut child = None;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(55) {
            if let Ok(mut socket) = UnixStream::connect(&path) {
                let creds = rustix::net::sockopt::socket_peercred(&socket)?;
                ensure!(creds.uid.as_raw() == uid, "invalid peer");
                socket.set_read_timeout(Some(Duration::from_secs(30)))?;
                socket.set_write_timeout(Some(Duration::from_secs(5)))?;
                let hello = receive(&mut socket)?;
                ensure!(
                    hello["engine"]
                        == json!({"protocol":1,"model":"CohereLabs/cohere-transcribe-2.0-nano","revision":"d99838e261282b5198596c33d7a106ca66230ff0","device":"cpu","dtype":"fp32"}),
                    "incompatible engine"
                );
                if let Some(mut c) = child.take() {
                    thread::spawn(move || {
                        let _ = std::process::Child::wait(&mut c);
                    });
                }
                return Ok(Self {
                    socket,
                    id: hello["id"]
                        .as_u64()
                        .ok_or_else(|| anyhow::anyhow!("missing id"))?,
                    revision: 0,
                });
            }
            if let Some(c) = child.as_mut() {
                ensure!(c.try_wait()?.is_none(), "model loading failed");
            } else {
                let lock = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(dir.join("engine.lock"))?;
                if lock.try_lock().is_ok() {
                    let fd = lock.as_raw_fd();
                    let mut cmd = Command::new(".venv/bin/python");
                    cmd.args(["-m", "stt.inference", &fd.to_string()])
                        .envs([
                            ("HF_HUB_OFFLINE", "1"),
                            ("CUDA_VISIBLE_DEVICES", ""),
                            ("PYTHONPATH", ""),
                            ("OMP_NUM_THREADS", "6"),
                            ("MKL_NUM_THREADS", "6"),
                            ("HF_HUB_DISABLE_PROGRESS_BARS", "1"),
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    // Only the model subprocess inherits the lock. No allocation after fork.
                    unsafe {
                        cmd.pre_exec(move || {
                            if libc::setsid() < 0 || libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                                return Err(std::io::Error::last_os_error());
                            }
                            Ok(())
                        });
                    }
                    child = Some(cmd.spawn()?);
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        bail!("model startup timeout")
    }

    pub fn infer(
        &mut self,
        meta: &Value,
        samples: &[f32],
        mic: bool,
        terms: &Value,
    ) -> Result<Value> {
        self.revision += 1;
        let key = json!([self.id, meta["epoch"], meta["utterance"], self.revision]);
        let data =
            serde_json::to_vec(&json!({"key":key,"mic":mic,"terms":terms,"kind":meta["kind"]}))?;
        ensure!(
            data.len() <= 65536 && (1..=384000).contains(&samples.len()),
            "bad inference size"
        );
        self.socket.write_all(&(data.len() as u32).to_be_bytes())?;
        self.socket
            .write_all(&(samples.len() as u32).to_be_bytes())?;
        self.socket.write_all(&data)?;
        let pcm: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
        self.socket.write_all(&pcm)?;
        let result = receive(&mut self.socket)?;
        ensure!(result["key"] == key, "out of order");
        Ok(result)
    }
    pub fn disconnected(&self) -> bool {
        let mut fd = libc::pollfd {
            fd: self.socket.as_raw_fd(),
            events: libc::POLLRDHUP,
            revents: 0,
        };
        unsafe { libc::poll(&mut fd, 1, 0) > 0 }
    }
}
