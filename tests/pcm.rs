//! Exercise the actual release protocol with the local model, without audio devices.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn exchange(mode: &str, commands: &[Value]) -> Vec<Value> {
    let mut child = Command::new("timeout")
        .env("STT_NO_USAGE", "1")
        .args(["75", env!("CARGO_BIN_EXE_nirm"), mode])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for command in commands {
        writeln!(input, "{command}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.status);
    let mut events: Vec<Value> = std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        events.remove(0),
        json!({"kind":"ready","version":1,"rate":16000})
    );
    events
}

fn silence(epoch: u64, frames: usize) -> Value {
    json!({"op":"audio","epoch":epoch,"data":STANDARD.encode(vec![0u8;1024*frames])})
}

#[test]
#[ignore = "requires offline Nano and ONNX Runtime"]
fn plugin_discards_guard_frames_and_previous_epoch() {
    let commands = [
        json!({"op":"start","source":"pcm","mode":"single","wait_for_silence":true,"epoch":1}),
        silence(1, 10),
        json!({"op":"start","source":"pcm","mode":"single","epoch":2}),
        silence(1, 1),
        json!({"op":"stop","epoch":1}),
        silence(2, 3),
        json!({"op":"drain","epoch":2}),
    ];
    assert_eq!(
        exchange("--plugin", &commands),
        vec![
            json!({"kind":"stopped","epoch":1}),
            json!({"kind":"listening","epoch":2}),
            json!({"kind":"stopped","epoch":2}),
        ]
    );
}

#[test]
#[ignore = "requires offline Nano and ONNX Runtime"]
fn private_live_silence_never_produces_text() {
    let commands = [
        json!({"op":"start","source":"pcm","mode":"continuous","live":true,"draft":true,"epoch":1}),
        silence(1, 3),
        json!({"op":"finish","epoch":1}),
        json!({"op":"finish","epoch":1}),
    ];
    assert_eq!(
        exchange("--worker", &commands),
        vec![
            json!({"kind":"listening","epoch":1}),
            json!({"kind":"level","epoch":1,"rms":0.0}),
            json!({"kind":"stopped","epoch":1}),
        ]
    );
}

#[test]
#[ignore = "requires offline Nano and ONNX Runtime"]
fn public_levels_are_opt_in() {
    let commands = [
        json!({"op":"start","source":"pcm","mode":"continuous","epoch":1}),
        silence(1, 3),
        json!({"op":"stop","epoch":1}),
        json!({"op":"start","source":"pcm","mode":"continuous","epoch":2,"levels":true}),
        json!({"op":"audio","epoch":2,"data":STANDARD.encode([0u8,8].repeat(1536))}),
        json!({"op":"stop","epoch":2}),
    ];
    assert_eq!(
        exchange("--plugin", &commands),
        vec![
            json!({"kind":"listening","epoch":1}),
            json!({"kind":"stopped","epoch":1}),
            json!({"kind":"listening","epoch":2}),
            json!({"kind":"level","epoch":2,"rms":0.0625}),
            json!({"kind":"stopped","epoch":2}),
        ]
    );
}

#[test]
#[ignore = "requires offline Nano and ONNX Runtime"]
fn presentation_yields_to_dictation_and_reopens_with_a_new_epoch() {
    for mode in ["--plugin", "--worker"] {
        let commands = [
            json!({"op":"present","source":"pcm","mode":"continuous","epoch":1}),
            silence(1, 3),
            json!({"op":"start","source":"pcm","mode":"continuous","epoch":2}),
            silence(1, 3),
            silence(2, 3),
            json!({"op":"stop","epoch":2}),
            json!({"op":"present","source":"pcm","mode":"continuous","live":true,"epoch":3}),
            silence(3, 3),
            json!({"op":"stop","epoch":3}),
        ];
        let events = exchange(mode, &commands);
        let kinds: Vec<_> = events
            .iter()
            .map(|v| (v["epoch"].as_u64().unwrap(), v["kind"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kinds,
            [
                (1, "listening"),
                (1, "level"),
                (1, "stopped"),
                (2, "listening"),
                (2, "stopped"),
                (3, "listening"),
                (3, "level"),
                (3, "stopped")
            ]
        );
    }
}
