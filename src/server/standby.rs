//! Suspend only this isolated CUDA server, never a client or the desktop.
//! The owning thread serializes all CUDA calls, including checkpoint/restore.
use libloading::Library;
use std::time::{Duration, Instant};

// Linux CUDA Driver API, cuda.h. Null arguments select default host storage.
type Op = unsafe extern "C" fn(libc::pid_t, *mut libc::c_void) -> i32;
#[repr(C)]
struct LockArgs {
    timeout_ms: u32,
    reserved: u32,
    padding: [u64; 7],
}
struct Driver {
    lock: Op,
    save: Op,
    restore: Op,
    unlock: Op,
    _library: Library,
}
impl Driver {
    fn load() -> Option<Self> {
        // SAFETY: CUDA was initialized by ORT. Keep the driver loaded as long
        // as the function pointers, using the signatures in cuda.h.
        unsafe {
            let lib = Library::new("libcuda.so.1").ok()?;
            Some(Self {
                lock: *lib.get(b"cuCheckpointProcessLock").ok()?,
                save: *lib.get(b"cuCheckpointProcessCheckpoint").ok()?,
                restore: *lib.get(b"cuCheckpointProcessRestore").ok()?,
                unlock: *lib.get(b"cuCheckpointProcessUnlock").ok()?,
                _library: lib,
            })
        }
    }
    fn call(&self, op: Op) -> bool {
        // SAFETY: all four operations accept null optional args. Only ever
        // target the current server, which has completed its last inference.
        unsafe { op(libc::getpid(), std::ptr::null_mut()) == 0 }
    }
    fn suspend(&self) -> State {
        let mut args = LockArgs {
            timeout_ms: 100,
            reserved: 0,
            padding: [0; 7],
        };
        // SAFETY: args is a zero-reserved CUcheckpointLockArgs for this call.
        if unsafe { (self.lock)(libc::getpid(), std::ptr::from_mut(&mut args).cast()) } != 0 {
            return State::Disabled;
        }
        if self.call(self.save) {
            State::Asleep
        } else if self.call(self.unlock) {
            State::Disabled
        } else {
            State::Failed
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Disabled,
    Active,
    Asleep,
    Failed,
}

pub(super) struct Standby {
    driver: Option<Driver>,
    state: State,
    last: Instant,
    delay: Duration,
}
impl Standby {
    pub fn new(cuda: bool) -> Self {
        let delay = std::env::var("STT_CUDA_IDLE_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        let driver = (cuda && delay > 0).then(Driver::load).flatten();
        Self {
            state: if driver.is_some() {
                State::Active
            } else {
                State::Disabled
            },
            driver,
            last: Instant::now(),
            delay: Duration::from_secs(delay),
        }
    }
    pub fn idle(&mut self) {
        if self.state == State::Active
            && self.last.elapsed() >= self.delay
            && let Some(driver) = &self.driver
        {
            self.state = driver.suspend();
        }
    }
    pub fn wake(&mut self) -> bool {
        if self.state == State::Asleep
            && let Some(driver) = &self.driver
        {
            self.state = if driver.call(driver.restore) && driver.call(driver.unlock) {
                State::Active
            } else {
                State::Failed
            };
        }
        self.last = Instant::now();
        self.state != State::Failed
    }
    pub fn driver_locked(&self) -> bool {
        matches!(self.state, State::Asleep | State::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" fn success(_: libc::pid_t, _: *mut libc::c_void) -> i32 {
        0
    }
    extern "C" fn failure(_: libc::pid_t, _: *mut libc::c_void) -> i32 {
        1
    }
    fn fake() -> Standby {
        Standby {
            driver: Some(Driver {
                lock: success,
                save: success,
                restore: success,
                unlock: success,
                _library: libloading::os::unix::Library::this().into(),
            }),
            state: State::Active,
            last: Instant::now(),
            delay: Duration::from_secs(10),
        }
    }
    #[test]
    fn releases_only_after_inactivity_and_restores_once() {
        let mut s = fake();
        s.idle();
        assert!(!s.driver_locked());
        s.last -= s.delay;
        s.idle();
        assert_eq!(s.state, State::Asleep);
        assert!(s.wake());
        s.driver.as_mut().unwrap().restore = failure;
        assert!(s.wake());
        s.idle();
        assert!(!s.driver_locked());
        s.last -= s.delay;
        s.idle();
        assert!(!s.wake());
        assert!(!s.wake());
        assert!(s.driver_locked());
    }
    #[test]
    fn unsupported_save_keeps_running_only_if_unlocked() {
        let mut s = fake();
        s.driver.as_mut().unwrap().save = failure;
        s.last -= s.delay;
        s.idle();
        assert_eq!(s.state, State::Disabled);
        assert!(s.wake());
        let mut s = fake();
        let driver = s.driver.as_mut().unwrap();
        driver.save = failure;
        driver.unlock = failure;
        s.last -= s.delay;
        s.idle();
        assert!(!s.wake());
    }
}
