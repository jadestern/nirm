//! Read-only local IPC. Each connection receives one JSON snapshot, then EOF.
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use smithay::reexports::calloop::EventLoop;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use smithay::wayland::socket::ListeningSocketSource;

use crate::layout::window_id;
use crate::state::{CalloopData, NirmState};

fn runtime_dir() -> io::Result<PathBuf> {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("Set XDG_RUNTIME_DIR to an absolute path"))
}

fn windows(state: &NirmState) -> Value {
    let focus = state.seat.get_keyboard().and_then(|k| k.current_focus());
    let mut rows = Vec::new();
    for window in state.ordered_windows() {
        let Some(top) = window.toplevel() else {
            continue;
        };
        let surface = top.wl_surface();
        let (app_id, title) = with_states(surface, |states| {
            let attrs = states
                .data_map
                .get::<XdgToplevelSurfaceData>()?
                .lock()
                .ok()?;
            Some((attrs.app_id.clone(), attrs.title.clone()))
        })
        .unwrap_or_default();
        let Some(pos) = state.space.element_location(&window) else {
            continue;
        };
        let size = window.geometry().size;
        rows.push(json!({
            "id": window_id(&window).0,
            "app_id": app_id,
            "title": title,
            "focused": focus.as_ref() == Some(surface),
            "x": pos.x, "y": pos.y, "width": size.w, "height": size.h,
        }));
    }
    Value::Array(rows)
}

pub fn listen(
    event_loop: &mut EventLoop<CalloopData>,
    display: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    // Use the same lock and cleanup mechanism as the Wayland display socket.
    let name = format!("nirm-{display}.sock");
    let socket = ListeningSocketSource::with_name(&name)?;
    event_loop
        .handle()
        .insert_source(socket, |mut stream, _, data| {
            // A slow or disconnected reader must not stall keyboard and redraw events.
            if let Err(err) = stream
                .set_nonblocking(true)
                .and_then(|_| stream.write_all(windows(&data.state).to_string().as_bytes()))
            {
                tracing::debug!(%err, "Could not return window list");
            }
        })?;
    Ok(runtime_dir()?.join(name))
}

fn discover(dir: &Path) -> io::Result<UnixStream> {
    let mut found: Option<(PathBuf, UnixStream)> = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(number) = name
            .to_str()
            .and_then(|s| s.strip_prefix("nirm-wayland-"))
            .and_then(|s| s.strip_suffix(".sock"))
        else {
            continue;
        };
        if number.parse::<u32>().is_err() || !entry.file_type()?.is_socket() {
            continue;
        }
        let path = entry.path();
        match UnixStream::connect(&path) {
            Ok(stream) => {
                if let Some((previous, _)) = found {
                    return Err(io::Error::other(format!(
                        "Multiple nirm sessions. Set NIRM_SOCKET to {} or {}",
                        previous.display(),
                        path.display()
                    )));
                }
                found = Some((path, stream));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                ) =>
            {
                continue
            }
            Err(err) => return Err(err),
        }
    }
    found
        .map(|(_, stream)| stream)
        .ok_or_else(|| io::Error::other("No running nirm session found"))
}

pub fn print_windows() -> Result<(), Box<dyn std::error::Error>> {
    let stream = match env::var_os("NIRM_SOCKET") {
        Some(path) => UnixStream::connect(path)?,
        None => discover(&runtime_dir()?)?,
    };
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::new();
    stream.take(4 * 1024 * 1024).read_to_end(&mut buf)?;
    let list: Vec<Value> = serde_json::from_slice(&buf)?;
    println!("{}", serde_json::to_string_pretty(&list)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn discover_ignores_unrelated_and_stale_sockets() {
        let dir = tempfile::tempdir().unwrap();
        let _other = UnixListener::bind(dir.path().join("wayland-1")).unwrap();
        drop(UnixListener::bind(dir.path().join("nirm-wayland-1.sock")).unwrap());
        assert!(discover(dir.path()).is_err());
        let path = dir.path().join("nirm-wayland-2.sock");
        let _live = UnixListener::bind(&path).unwrap();
        let stream = discover(dir.path()).unwrap();
        assert_eq!(
            stream.peer_addr().unwrap().as_pathname(),
            Some(path.as_path())
        );
    }

    #[test]
    fn multiple_sessions_require_explicit_selection() {
        let dir = tempfile::tempdir().unwrap();
        let _one = UnixListener::bind(dir.path().join("nirm-wayland-1.sock")).unwrap();
        let _two = UnixListener::bind(dir.path().join("nirm-wayland-2.sock")).unwrap();
        assert!(discover(dir.path())
            .unwrap_err()
            .to_string()
            .contains("NIRM_SOCKET"));
    }
}
