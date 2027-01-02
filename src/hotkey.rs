//! A non-exclusive, kernel-filtered Right Ctrl shortcut. No key synthesis or grabbing.
use crate::app::Event;
use async_channel::Sender;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath,
};

const RIGHT_CTRL: usize = 97;
const TAP: Duration = Duration::from_millis(200);
const KEY: u16 = 1;
const DROPPED: u16 = 3;
const EVIOCSMASK: libc::c_ulong = libc::_IOW::<libc::input_mask>(b'E' as u32, 0x93);
type Keys = [u8; 96];

fn mask(f: &File, kind: u32, bit: usize) -> io::Result<()> {
    let mut bits: Keys = [0; 96];
    bits[bit / 8] |= 1 << (bit % 8);
    let filter = libc::input_mask {
        type_: kind,
        codes_size: bits.len() as u32,
        codes_ptr: bits.as_ptr() as u64,
    };
    // SAFETY: the kernel copies both buffers synchronously. This is per file descriptor.
    if unsafe { libc::ioctl(f.as_raw_fd(), EVIOCSMASK, &filter) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn open(path: &PathBuf) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    mask(&f, KEY as u32, RIGHT_CTRL)?;
    mask(&f, 0, KEY as usize)?;
    // Measure the gesture at the device, before logind checks and UI scheduling.
    let clock = libc::CLOCK_MONOTONIC;
    let set_clock = libc::_IOW::<libc::c_int>(b'E' as u32, 0xa0);
    // SAFETY: EVIOCSCLOCKID reads a single clock id on this descriptor only.
    if unsafe { libc::ioctl(f.as_raw_fd(), set_clock, &clock) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(f)
}

fn keyboards() -> Vec<PathBuf> {
    let mut paths = vec![];
    let Ok(nodes) = fs::read_dir("/sys/class/input") else {
        return paths;
    };
    for node in nodes.flatten() {
        if !node.file_name().as_encoded_bytes().starts_with(b"event") {
            continue;
        }
        let dev = node.path().join("device");
        let Ok(name) = fs::read_to_string(dev.join("name")) else {
            continue;
        };
        if dev
            .canonicalize()
            .is_ok_and(|p| p.starts_with("/sys/devices/virtual"))
            && name.trim() != "keyd virtual keyboard"
        {
            continue;
        }
        let Ok(bits) = fs::read_to_string(dev.join("capabilities/key")) else {
            continue;
        };
        let has = |key: usize| {
            bits.split_whitespace()
                .rev()
                .nth(key / 64)
                .and_then(|s| u64::from_str_radix(s, 16).ok())
                .is_some_and(|n| n & (1 << (key % 64)) != 0)
        };
        if has(RIGHT_CTRL) && has(30) && has(57) {
            paths.push(PathBuf::from("/dev/input").join(node.file_name()));
        }
    }
    paths.sort();
    paths
}

// Inspect only whether the modifier is alone while it is held. No other key
// transitions enter the event stream, including during shortcuts such as Ctrl+C.
fn state(f: &File) -> io::Result<(bool, bool)> {
    let mut bits: Keys = [0; 96];
    // SAFETY: EVIOCGKEY writes at most the size encoded in the request.
    if unsafe {
        libc::ioctl(
            f.as_raw_fd(),
            libc::_IOR::<Keys>(b'E' as u32, 0x18),
            bits.as_mut_ptr(),
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let bit = 1 << (RIGHT_CTRL % 8);
    let down = bits[RIGHT_CTRL / 8] & bit != 0;
    bits[RIGHT_CTRL / 8] &= !bit;
    Ok((down, bits.iter().any(|&n| n != 0)))
}
fn read(f: &File) -> io::Result<Option<libc::input_event>> {
    let mut event = std::mem::MaybeUninit::<libc::input_event>::uninit();
    let size = size_of::<libc::input_event>();
    // SAFETY: only assume initialization after one complete input_event was read.
    let n = unsafe { libc::read(f.as_raw_fd(), event.as_mut_ptr().cast(), size) };
    if n == size as isize {
        return Ok(Some(unsafe { event.assume_init() }));
    }
    if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
        return Ok(None);
    }
    Err(io::Error::other("input disconnected"))
}
pub(crate) struct Session {
    bus: Connection,
    path: OwnedObjectPath,
}
impl Session {
    pub(crate) fn connect() -> anyhow::Result<Self> {
        let bus = zbus::blocking::connection::Builder::system()?
            .method_timeout(Duration::from_millis(200))
            .build()?;
        let id = std::env::var("XDG_SESSION_ID")?;
        let path = bus
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "GetSession",
                &id,
            )?
            .body()
            .deserialize()?;
        Ok(Self { bus, path })
    }
    pub(crate) fn unlocked(&self) -> bool {
        let Ok(proxy) = Proxy::new(
            &self.bus,
            "org.freedesktop.login1",
            self.path.as_str(),
            "org.freedesktop.login1.Session",
        ) else {
            return false;
        };
        matches!(proxy.get_property::<bool>("Active"), Ok(true))
            && matches!(proxy.get_property::<bool>("LockedHint"), Ok(false))
    }
}

#[derive(Default)]
struct Press(Option<(usize, Duration)>);
impl Press {
    fn update(&mut self, id: usize, value: i32, allowed: bool, at: Duration) -> Option<Event> {
        match (self.0, value, allowed) {
            (None, 1, true) => {
                self.0 = Some((id, at));
                Some(Event::Press)
            }
            (Some((owner, _)), _, false) if owner == id => self.cancel(),
            (Some((owner, start)), 0, true) if owner == id => {
                self.0 = None;
                Some(match at.checked_sub(start) {
                    Some(d) if d < TAP => Event::Tap,
                    Some(_) => Event::Release,
                    None => Event::AbortPress,
                })
            }
            _ => None,
        }
    }
    fn cancel(&mut self) -> Option<Event> {
        self.0.take().map(|_| Event::AbortPress)
    }
}

pub fn listen(tx: Sender<Event>) {
    if std::env::var("STT_NO_HOTKEY").as_deref() == Ok("1") {
        return;
    }
    thread::spawn(move || {
        let Ok(session) = Session::connect() else {
            return;
        };
        let mut paths = vec![];
        let mut devices = Vec::new();
        let mut held = Press::default();
        let mut scan = Instant::now();
        while !tx.is_closed() {
            if Instant::now() >= scan && held.0.is_none() {
                let next = keyboards();
                if next != paths || devices.is_empty() {
                    devices = next.iter().filter_map(|p| open(p).ok()).collect();
                    paths = next;
                }
                scan = Instant::now() + Duration::from_secs(3);
            }
            if monitor(&devices, &mut held, &tx, &session).is_err() {
                if let Some(event) = held.cancel() {
                    let _ = tx.try_send(event);
                }
                devices.clear();
                scan = Instant::now();
                thread::sleep(Duration::from_millis(250));
            }
        }
    });
}
fn monitor(
    devices: &[File],
    held: &mut Press,
    tx: &Sender<Event>,
    session: &Session,
) -> io::Result<()> {
    let mut polls = devices
        .iter()
        .map(|f| libc::pollfd {
            fd: f.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect::<Vec<_>>();
    let timeout = if held.0.is_some() { 5 } else { 3000 };
    // SAFETY: polls owns the entire mutable slice passed to poll.
    if unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, timeout) } < 0 {
        return Err(io::Error::last_os_error());
    }
    for (i, p) in polls.iter().enumerate() {
        if p.revents == 0 {
            continue;
        }
        if p.revents != libc::POLLIN {
            return Err(io::Error::other("keyboard unavailable"));
        }
        while let Some(e) = read(&devices[i])? {
            if e.type_ == 0 && e.code == DROPPED {
                return Err(io::Error::other("input overrun"));
            }
            if e.type_ != KEY || e.code as usize != RIGHT_CTRL || !matches!(e.value, 0 | 1) {
                continue;
            }
            let (down, chord) = state(&devices[i])?;
            let allowed = !chord && down == (e.value == 1) && session.unlocked();
            if let Some(event) = held.update(
                i,
                e.value,
                allowed,
                Duration::new(e.time.tv_sec as u64, e.time.tv_usec as u32 * 1000),
            ) {
                let _ = tx.try_send(event);
            }
        }
    }
    if let Some((i, _)) = held.0 {
        let (down, chord) = state(&devices[i])?;
        // A release may arrive between poll returning and the state query.
        // Let a queued release win. If the edge was lost, only abort.
        let lost = !down && unsafe { libc::poll(&mut polls[i], 1, 10) } <= 0;
        if (chord || lost)
            && let Some(e) = held.cancel()
        {
            let _ = tx.try_send(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn immediate_down_and_exact_tap_boundary() {
        let mut key = Press::default();
        let start = Duration::from_secs(17);
        for (ms, tap) in [
            (35, true),
            (199, true),
            (200, false),
            (201, false),
            (8000, false),
        ] {
            assert!(matches!(key.update(0, 1, true, start), Some(Event::Press)));
            assert!(
                key.update(0, 2, true, start + Duration::from_millis(20))
                    .is_none()
            );
            let e = key.update(0, 0, true, start + Duration::from_millis(ms));
            assert!(matches!(
                (tap, e),
                (true, Some(Event::Tap)) | (false, Some(Event::Release))
            ));
            assert!(key.update(0, 0, true, start).is_none());
        }
        key.update(0, 1, true, start);
        assert!(matches!(
            key.update(0, 0, true, TAP),
            Some(Event::AbortPress)
        ));
    }
    #[test]
    fn a_short_chord_is_not_a_tap() {
        let mut key = Press::default();
        let start = Duration::from_millis(50);
        key.update(3, 1, true, start);
        assert!(key.update(4, 0, true, start).is_none());
        assert!(matches!(
            key.update(3, 0, false, start + Duration::from_millis(60)),
            Some(Event::AbortPress)
        ));
        assert!(
            key.update(3, 0, true, start + Duration::from_millis(61))
                .is_none()
        );
    }
    #[test]
    fn one_release_per_press() {
        let mut key = Press::default();
        assert!(key.update(0, 0, true, TAP).is_none());
        assert!(matches!(
            key.update(0, 1, true, Duration::ZERO),
            Some(Event::Press)
        ));
        assert!(key.update(0, 2, true, Duration::ZERO).is_none());
        assert!(key.update(1, 0, true, TAP).is_none());
        assert!(matches!(key.update(0, 0, true, TAP), Some(Event::Release)));
        assert!(key.update(0, 0, true, TAP).is_none());
    }
    #[test]
    fn chord_lock_and_disconnect_abort() {
        let mut key = Press::default();
        assert!(key.update(0, 1, false, Duration::ZERO).is_none());
        key.update(0, 1, true, Duration::ZERO);
        assert!(matches!(
            key.update(0, 0, false, TAP),
            Some(Event::AbortPress)
        ));
        key.update(0, 1, true, Duration::ZERO);
        assert!(matches!(key.cancel(), Some(Event::AbortPress)));
        assert!(key.update(0, 0, true, TAP).is_none());
    }
    #[test]
    #[ignore = "requires an active logind session and readable keyboard"]
    fn filtered_device_available() {
        assert!(Session::connect().unwrap().unlocked());
        let keys = keyboards();
        assert!(!keys.is_empty());
        for path in keys {
            let file = open(&path).unwrap();
            let mut mask: Keys = [0; 96];
            let query = libc::input_mask {
                type_: KEY as u32,
                codes_size: mask.len() as u32,
                codes_ptr: mask.as_mut_ptr() as u64,
            };
            let request = libc::_IOR::<libc::input_mask>(b'E' as u32, 0x92);
            // SAFETY: EVIOCGMASK copies into the live buffer referenced by query.
            assert_eq!(unsafe { libc::ioctl(file.as_raw_fd(), request, &query) }, 0);
            assert_eq!(mask.iter().map(|b| b.count_ones()).sum::<u32>(), 1);
            assert_eq!(mask[RIGHT_CTRL / 8], 1 << (RIGHT_CTRL % 8));
        }
    }
}
