use std::process::Child;
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::state::NirmState;

const CLOSE_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Lifecycle {
    children: Vec<Child>,
    deadline: Option<Instant>,
}

impl Lifecycle {
    pub fn track(&mut self, child: Child) {
        self.children.push(child);
    }

    fn begin(&mut self, now: Instant) -> bool {
        if self.deadline.is_some() {
            return false;
        }
        self.deadline = Some(now + CLOSE_GRACE);
        true
    }

    pub fn closing(&self) -> bool {
        self.deadline.is_some()
    }

    // Wayland has no acknowledgement for a rejected close. Leave the session
    // intact when a client ignores the request or is waiting for confirmation.
    pub fn tick(&mut self, now: Instant, windows_open: bool) -> bool {
        self.children.retain_mut(|child| match child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                info!(pid = child.id(), %status, "Client exited");
                false
            }
            Err(err) => {
                warn!(pid = child.id(), %err, "Could not poll client");
                true
            }
        });
        let Some(deadline) = self.deadline else {
            return false;
        };
        if !windows_open && self.children.is_empty() {
            return true;
        }
        if now >= deadline {
            self.deadline = None;
            warn!("Close timed out. Session kept open for pending work or confirmation");
        }
        false
    }
}

impl NirmState {
    pub fn request_shutdown(&mut self) {
        if self.lifecycle.begin(Instant::now()) {
            self.revision += 1;
            info!("Requesting a clean shutdown");
            for window in self.space.elements() {
                if let Some(surface) = window.toplevel() {
                    surface.send_close();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn client_first_reaps_child_without_stopping_compositor() {
        let mut life = Lifecycle::default();
        life.track(Command::new("true").spawn().unwrap());
        let limit = Instant::now() + Duration::from_secs(2);
        while !life.children.is_empty() {
            assert!(Instant::now() < limit);
            assert!(!life.tick(Instant::now(), false));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(life.begin(Instant::now()));
        assert!(life.tick(Instant::now(), false));
    }

    #[test]
    fn host_first_waits_for_client_even_after_last_window_disappears() {
        use std::process::Stdio;
        let mut life = Lifecycle::default();
        let mut child = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
        let pipe = child.stdin.take().unwrap();
        life.track(child);
        let now = Instant::now();
        assert!(life.begin(now));
        assert!(!life.tick(now, false));
        drop(pipe);
        let limit = now + Duration::from_secs(2);
        while !life.tick(Instant::now(), false) {
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn ignored_close_keeps_session_and_allows_retry() {
        let mut life = Lifecycle::default();
        let now = Instant::now();
        assert!(life.begin(now));
        assert!(!life.begin(now + Duration::from_secs(1)));
        assert!(!life.tick(now, true));
        assert!(!life.tick(now + CLOSE_GRACE, true));
        assert!(!life.tick(now + CLOSE_GRACE, false));
        assert!(life.begin(now + CLOSE_GRACE));
        assert!(life.tick(now + CLOSE_GRACE, false));
    }
}
