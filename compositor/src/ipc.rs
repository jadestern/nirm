//! One JSON request and response per local stream, each terminated by EOF.
use serde::{Deserialize, Serialize};
use smithay::backend::{
    allocator::Fourcc,
    renderer::{
        gles::{GlesRenderer, GlesTarget},
        ExportMem,
    },
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Rectangle, SERIAL_COUNTER};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
        let id = window_id(&window).0;
        let index = state.arrangement.index(id);
        let committed = top.current_state();
        let ready = state
            .space
            .outputs()
            .next()
            .and_then(|o| state.space.output_geometry(o))
            .is_some_and(|area| committed.size == Some(state.tile(area, id, index).size))
            && committed.states.contains(State::Maximized)
                == (state.arrangement.maximized == Some(id))
            && committed.states.contains(State::Fullscreen)
                == (state.arrangement.fullscreen == Some(id));
        rows.push(json!({
            "ready":ready,
            "id": window_id(&window).0,
            "pid":surface.client().and_then(|c|c.get_credentials(&state.display_handle).ok()).map(|c|c.pid),
            "app_id": app_id,
            "title": title,
            "column": state.arrangement.index(window_id(&window).0) + 1,
            "maximized": state.arrangement.maximized == Some(window_id(&window).0),
            "fullscreen": state.arrangement.fullscreen == Some(window_id(&window).0),
            "visible": state.arrangement.expanded().is_none_or(|id| id == window_id(&window).0),
            "focused": focus.as_ref() == Some(surface),
            "x": pos.x, "y": pos.y, "width": size.w, "height": size.h,
        }));
    }
    Value::Array(rows)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Guard {
    session: u32,
    revision: u64,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Windows,
    Status,
    Hud {
        guard: Guard,
        stage: crate::hud::Stage,
        detail: String,
        speech: String,
    },
    Frame {
        guard: Guard,
        id: u64,
    },
    Focus {
        id: u64,
        guard: Option<Guard>,
    },
    Click {
        id: u64,
        guard: Guard,
    },
    Launch {
        app: String,
        guard: Guard,
    },
    Act {
        id: u64,
        guard: Guard,
        action: Action,
    },
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Pointer {
        at: Option<[i32; 2]>,
        event: crate::input::Gesture,
    },
    Key {
        keys: String,
    },
    Text {
        text: String,
    },
    Layout {
        change: crate::arrangement::Change,
    },
    Close {
        confirm: bool,
    },
}

fn act(state: &mut NirmState, id: u64, action: Action) -> Result<Value, &'static str> {
    let window = state
        .ordered_windows()
        .into_iter()
        .find(|w| window_id(w).0 == id)
        .ok_or("Unknown window")?;
    if !state.seat_idle() {
        return Err("Seat busy");
    }
    if !matches!(action, Action::Layout { .. })
        && state
            .arrangement
            .expanded()
            .is_some_and(|other| other != id)
    {
        return Err("Hidden window");
    }
    match action {
        Action::Pointer { at, event } => {
            state
                .gesture(&window, at, event)
                .ok_or("Invalid point or event")?;
        }
        Action::Key { keys } => state.send_keys(&window, &keys, false)?,
        Action::Text { text } => state.send_keys(&window, &text, true)?,
        Action::Layout { change } => {
            state.arrangement.change(id, change)?;
            state.relayout();
            state.focus_window(Some(&window), SERIAL_COUNTER.next_serial());
        }
        Action::Close { confirm: true } => {
            window.toplevel().ok_or("No toplevel")?.send_close();
            state.revision += 1;
        }
        Action::Close { .. } => return Err("Confirm close first"),
    }
    Ok(json!({"id": id, "revision": state.revision}))
}

fn handle(state: &mut NirmState, request: Request) -> Value {
    let current = Guard {
        session: std::process::id(),
        revision: state.revision,
    };
    match request {
        Request::Windows => windows(state),
        Request::Frame { .. } => json!({"error":"Frame unavailable"}),
        Request::Hud {
            guard,
            stage,
            detail,
            speech,
        } => {
            if !state.host_focused || state.lifecycle.closing() || guard != current {
                return json!({"error":"Session changed"});
            }
            let width = state
                .space
                .outputs()
                .next()
                .and_then(|o| state.space.output_geometry(o))
                .map_or(600, |a| a.size.w);
            state.hud = crate::hud::Hud::new(stage, &detail, &speech, width);
            json!({"ok":state.hud.is_some()})
        }
        Request::Status => json!({
            "apps": state.apps.keys().collect::<Vec<_>>(),
            "human_input":state.human_input,
            "screen": state.space.outputs().next().and_then(|o| state.space.output_geometry(o))
                .map(|area| [area.size.w,area.size.h]),
            "guard": current, "host_focused": state.host_focused,
            "closing": state.lifecycle.closing(), "windows": windows(state),
        }),
        Request::Launch { app, guard } => {
            if state.lifecycle.closing() || !state.host_focused || guard != current {
                return json!({"error":"Session or focus changed"});
            }
            match state.launch(&app) {
                Ok(pid) => json!({"pid":pid}),
                Err(error) => json!({"error":error}),
            }
        }
        Request::Act { id, guard, action } => {
            if state.lifecycle.closing() || !state.host_focused || guard != current {
                return json!({"error": "Session or focus changed"});
            }
            act(state, id, action).unwrap_or_else(|error| json!({"error":error}))
        }
        Request::Click { id, guard } => {
            if state.lifecycle.closing() || !state.host_focused || guard != current {
                return json!({"error": "Session or focus changed"});
            }
            if state
                .arrangement
                .expanded()
                .is_some_and(|other| other != id)
            {
                return json!({"error":"Hidden window"});
            }
            let target = state
                .ordered_windows()
                .into_iter()
                .find(|w| window_id(w).0 == id);
            match target.and_then(|w| state.gesture(&w, None, crate::input::Gesture::Click)) {
                Some(point) => json!({"id": id, "x": point.x, "y": point.y}),
                None => json!({"error": "Target unavailable or seat busy"}),
            }
        }
        Request::Focus { id, guard } => {
            if state.lifecycle.closing()
                || guard.is_some_and(|g| !state.host_focused || !state.seat_idle() || g != current)
            {
                return json!({"error": "Session or focus changed"});
            }
            let Some(window) = state
                .ordered_windows()
                .into_iter()
                .find(|w| window_id(w).0 == id)
            else {
                return json!({"error": "Unknown window"});
            };
            state.focus_window(Some(&window), SERIAL_COUNTER.next_serial());
            json!({"id": id})
        }
    }
}

struct Client {
    stream: UnixStream,
    bytes: Vec<u8>,
    deadline: Instant,
}

#[derive(Default)]
pub struct Pending(
    Vec<Client>,
    Option<(Guard, u64, UnixStream)>,
    Option<std::thread::JoinHandle<()>>,
);

impl Pending {
    pub fn capturing(&self) -> bool {
        self.1.is_some()
    }

    // Return only pixels belonging to a visible nested window. The GL origin
    // is bottom-left. The client flips rows when converting to a PPM.
    pub fn frame(
        &mut self,
        state: &NirmState,
        renderer: &mut GlesRenderer,
        target: &GlesTarget<'_>,
        width: i32,
        height: i32,
    ) -> Option<()> {
        let (guard, id, mut stream) = self.1.take()?;
        if !state.host_focused
            || state.lifecycle.closing()
            || guard.session != std::process::id()
            || guard.revision != state.revision
            || state.arrangement.expanded().is_some_and(|x| x != id)
        {
            return None;
        }
        let window = state
            .ordered_windows()
            .into_iter()
            .find(|w| window_id(w).0 == id)?;
        let pos = state.space.element_location(&window)?;
        let size = window.geometry().size;
        let (w, h) = (size.w.min(width - pos.x), size.h.min(height - pos.y));
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 16_777_216 {
            return None;
        }
        let region = Rectangle::new((pos.x, height - pos.y - h).into(), (w, h).into());
        let mapping = renderer
            .copy_framebuffer(target, region, Fourcc::Abgr8888)
            .ok()?;
        let bytes = renderer.map_texture(&mapping).ok()?.to_vec();
        stream.set_nonblocking(false).ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .ok()?;
        self.2 = Some(std::thread::spawn(move || {
            let _ = writeln!(stream, "{w} {h}").and_then(|_| stream.write_all(&bytes));
        }));
        Some(())
    }

    // Drain after input events. The compositor's lifecycle timer also wakes us
    // every 100ms even if the host has suspended redraws.
    pub fn dispatch(&mut self, state: &mut NirmState) {
        self.0.retain_mut(|client| {
            if Instant::now() >= client.deadline {
                return false;
            }
            let mut chunk = [0; 512];
            loop {
                match client.stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) if client.bytes.len() + n <= 8192 => {
                        client.bytes.extend_from_slice(&chunk[..n])
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                    _ => return false,
                }
            }
            if !client.bytes.is_empty() {
                let reply = match serde_json::from_slice(&client.bytes) {
                    Ok(Request::Frame { guard, id })
                        if self.1.is_none() && self.2.as_ref().is_none_or(|j| j.is_finished()) =>
                    {
                        if let Ok(stream) = client.stream.try_clone() {
                            self.1 = Some((guard, id, stream));
                        }
                        return false;
                    }
                    Ok(request) => handle(state, request),
                    Err(_) => json!({"error": "Invalid request"}),
                };
                if let Err(err) = client.stream.write_all(reply.to_string().as_bytes()) {
                    tracing::debug!(%err, "Could not return IPC reply");
                }
            }
            false
        });
    }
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
        .insert_source(socket, |stream, _, data| {
            if data.ipc.0.len() < 32 && stream.set_nonblocking(true).is_ok() {
                data.ipc.0.push(Client {
                    stream,
                    bytes: Vec::new(),
                    deadline: Instant::now() + Duration::from_secs(1),
                });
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

pub fn message(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let usage = "Usage: nirm msg windows | status | focus <id>";
    let request = match args.as_slice() {
        [op] if op == "windows" => Request::Windows,
        [op] if op == "status" => Request::Status,
        [op, id] if op == "focus" => Request::Focus {
            id: id.parse().map_err(|_| usage)?,
            guard: None,
        },
        _ => return Err(usage.into()),
    };
    let mut stream = match env::var_os("NIRM_SOCKET") {
        Some(path) => UnixStream::connect(path)?,
        None => discover(&runtime_dir()?)?,
    };
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&serde_json::to_vec(&request)?)?;
    stream.shutdown(Shutdown::Write)?;
    let mut buf = Vec::new();
    stream.take(4 * 1024 * 1024).read_to_end(&mut buf)?;
    let list: Value = serde_json::from_slice(&buf)?;
    if let Some(err) = list.get("error").and_then(Value::as_str) {
        return Err(err.to_owned().into());
    }
    println!("{}", serde_json::to_string_pretty(&list)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn reject_incomplete_guards_and_unknown_actions() {
        for text in [
            r#"{"op":"focus","id":1,"guard":{"session":7}}"#,
            r#"{"op":"focus","id":1,"revision":2}"#,
            r#"{"op":"click","id":1}"#,
            r#"{"op":"click","id":1,"guard":{"session":7,"revision":2},"x":0}"#,
            r#"{"op":"act","id":1,"action":{"kind":"key","keys":"enter"}}"#,
            r#"{"op":"launch","app":"app","args":["arg"],"guard":{"session":1,"revision":2}}"#,
            r#"{"op":"frame","id":1}"#,
            r#"{"op":"type","text":"abc"}"#,
        ] {
            assert!(serde_json::from_str::<Request>(text).is_err());
        }
    }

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
