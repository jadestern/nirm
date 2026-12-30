//! Shared Nano model protocol. Isolate A/B and rollback engines by socket and lock.
use crate::onnx::{CpuConfig, MODEL};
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
    supports_wake: bool,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Torch,
    Cpu,
    Cuda,
}
impl Backend {
    pub fn selected() -> Result<Self> {
        let dir = std::path::Path::new(MODEL);
        match std::env::var("STT_ENGINE").as_deref() {
            Ok("cuda") => Ok(Self::Cuda),
            Ok("onnx") => Ok(Self::Cpu),
            Ok("torch") => Ok(Self::Torch),
            Err(std::env::VarError::NotPresent) => Ok(if !dir.join("enabled").is_file() {
                Self::Torch
            } else if dir.join("cuda/enabled").is_file() {
                Self::Cuda
            } else {
                Self::Cpu
            }),
            _ => bail!("STT_ENGINE must be cuda, onnx or torch"),
        }
    }
    pub fn socket(self) -> &'static str {
        match self {
            Self::Torch => "asr.sock",
            Self::Cpu => "asr-onnx.sock",
            Self::Cuda => "asr-cuda.sock",
        }
    }
    pub fn lock(self) -> &'static str {
        match self {
            Self::Torch => "engine.lock",
            Self::Cpu => "onnx.lock",
            Self::Cuda => "cuda.lock",
        }
    }
    pub fn cpu_config(self) -> Result<Option<CpuConfig>> {
        (self == Self::Cpu)
            .then(|| CpuConfig::load(std::path::Path::new(MODEL)))
            .transpose()
    }
    pub fn profile(self, cpu: Option<CpuConfig>) -> Value {
        let mut v = json!({"protocol":1,"model":"CohereLabs/cohere-transcribe-2.0-nano","revision":crate::onnx::REVISION,"device":"cpu","dtype":"fp32"});
        if self != Self::Torch {
            v["backend"] = json!("onnx-v1");
        }
        if self == Self::Cuda {
            v["device"] = json!("cuda");
        }
        if let Some(config) = cpu {
            v["threads"] = json!(config.threads);
            if config.int8_decoder {
                v["dtype"] = json!("fp32-encoder-int8-decoder");
            }
        }
        v
    }
}
pub fn private_dir() -> Result<PathBuf> {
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
    Ok(dir)
}

impl Engine {
    pub fn connect() -> Result<Self> {
        let backend = Backend::selected()?;
        match Self::open(backend) {
            Err(_) if backend == Backend::Cuda && std::env::var_os("STT_ENGINE").is_none() => {
                eprintln!("STT: CUDA unavailable at startup, using ONNX CPU");
                Self::open(Backend::Cpu)
            }
            other => other,
        }
    }
    fn open(backend: Backend) -> Result<Self> {
        let uid = unsafe { libc::getuid() };
        let dir = private_dir()?;

        let cpu = backend.cpu_config()?;
        let threads = cpu.map_or(6, |c| c.threads).to_string();
        let path = dir.join(backend.socket());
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
                    hello["engine"] == backend.profile(cpu),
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
                    supports_wake: backend == Backend::Cuda && hello["wake"] == true,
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
                    .open(dir.join(backend.lock()))?;
                if lock.try_lock().is_ok() {
                    let fd = lock.as_raw_fd();
                    let mut cmd = if backend != Backend::Torch {
                        let mut c = Command::new(std::env::current_exe()?);
                        c.arg("--onnx-server");
                        if backend == Backend::Cuda {
                            let dir = std::path::Path::new(MODEL).join("cuda").canonicalize()?;
                            let mut paths = vec![dir];
                            if let Some(old) = std::env::var_os("LD_LIBRARY_PATH") {
                                paths.extend(std::env::split_paths(&old));
                            }
                            c.env("LD_LIBRARY_PATH", std::env::join_paths(paths)?)
                                .env("STT_ENGINE", "cuda");
                        } else {
                            c.env("STT_ENGINE", "onnx");
                        }
                        c
                    } else {
                        let mut c = Command::new(".venv/bin/python");
                        c.args(["-m", "stt.inference"]);
                        c
                    };
                    if backend != Backend::Cuda {
                        cmd.env("CUDA_VISIBLE_DEVICES", "");
                    }
                    cmd.arg(fd.to_string())
                        .envs([
                            ("HF_HUB_OFFLINE", "1"),
                            ("PYTHONPATH", ""),
                            ("OMP_NUM_THREADS", threads.as_str()),
                            ("MKL_NUM_THREADS", threads.as_str()),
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

    pub fn wake(&mut self) -> Result<()> {
        if self.supports_wake {
            let status = self.exchange(&json!({"kind":"wake"}), &[], true, &json!({}))?;
            if status["error"] == "cuda_restore" {
                self.fallback()?;
            }
        }
        Ok(())
    }
    fn fallback(&mut self) -> Result<()> {
        ensure!(
            self.supports_wake && std::env::var_os("STT_ENGINE").is_none(),
            "CUDA restore failed"
        );
        eprintln!("STT: cannot restore CUDA, switching to ONNX CPU");
        *self = Self::open(Backend::Cpu)?;
        Ok(())
    }
    pub fn infer(
        &mut self,
        meta: &Value,
        samples: &[f32],
        mic: bool,
        terms: &Value,
    ) -> Result<Value> {
        let result = self.exchange(meta, samples, mic, terms)?;
        // Only retry an explicit restore failure. Inference has not run yet.
        if result["error"] == "cuda_restore" {
            self.fallback()?;
            return self.exchange(meta, samples, mic, terms);
        }
        Ok(result)
    }
    fn exchange(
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
            data.len() <= 65536
                && samples.len() <= 384000
                && (samples.is_empty() == (meta["kind"] == "wake")),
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

#[cfg(test)]
mod tests {
    use super::Backend::*;

    #[test]
    fn model_identity_tracks_cpu_options() {
        let config = super::CpuConfig {
            threads: 6,
            int8_decoder: true,
        };
        let mixed = Cpu.profile(Some(config));
        assert_eq!(mixed["threads"], 6);
        assert_ne!(
            mixed,
            Cpu.profile(Some(super::CpuConfig {
                int8_decoder: false,
                ..config
            }))
        );
        assert_ne!(
            mixed,
            Cpu.profile(Some(super::CpuConfig {
                threads: 8,
                ..config
            }))
        );
    }

    #[test]
    fn device_selection_never_reuses_a_different_engine() {
        for (a, b) in [(Cpu, Cuda), (Torch, Cuda), (Torch, Cpu)] {
            assert_ne!(a.lock(), b.lock());
            assert_ne!(a.socket(), b.socket());
            assert_ne!(a.profile(None), b.profile(None));
        }
        assert_eq!(Cuda.profile(None)["device"], "cuda");
        assert_eq!(Cpu.profile(None)["device"], "cpu");
        assert_eq!(Cuda.profile(None)["dtype"], Cpu.profile(None)["dtype"]);
    }
}
