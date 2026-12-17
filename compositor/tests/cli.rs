use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;

fn nirm() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nirm"));
    command.env_clear();
    command
}

#[test]
fn window_query_uses_selected_socket_without_starting_a_display() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let expected = serde_json::json!([{"id": 7, "focused": true, "title": "터미널"}]);
    let bytes = serde_json::to_vec(&expected).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        stream.read_to_string(&mut request).unwrap();
        assert_eq!(request, r#"{"op":"windows"}"#);
        stream.write_all(&bytes).unwrap();
    });
    let output = nirm()
        .env("NIRM_SOCKET", path)
        .args(["msg", "windows"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        expected
    );
    server.join().unwrap();
}

#[test]
fn no_session_and_unknown_commands_fail_without_spawning_a_window() {
    let dir = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (vec!["msg", "windows"], "No running nirm session"),
        (vec!["msg", "focus", "-1"], "Usage: nirm msg windows"),
        (vec!["msg", "focus"], "Usage: nirm msg windows"),
        (vec!["msg", "unknown"], "Usage: nirm msg windows"),
        (vec!["msg", "windows", "extra"], "Usage: nirm msg windows"),
    ] {
        let output = nirm()
            .env("XDG_RUNTIME_DIR", dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}
