//! Storage and history UI run outside the audio and GPUI event loops.
use crate::{app::Event, desktop::notify, text};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{
        OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
};
static WRITER: OnceLock<SyncSender<Option<Value>>> = OnceLock::new();
fn helper(mode: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python");
    cmd.args(["-I", "-c", include_str!("archive.py"), mode])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    cmd
}
pub fn start() {
    if std::env::var_os("NIRM_NO_HISTORY").is_some() {
        return;
    }
    let (tx, rx) = mpsc::sync_channel::<Option<Value>>(128);
    if WRITER.set(tx).is_err() {
        return;
    }
    thread::spawn(move || {
        let Ok(mut child) = helper("write").spawn() else {
            notify("기록 저장을 시작하지 못했습니다.");
            return;
        };
        let mut pipe = child.stdin.take().unwrap();
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(3600)) {
                Ok(Some(row)) => {
                    if writeln!(pipe, "{row}").is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if writeln!(pipe).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
        drop(pipe);
        let _ = child.wait();
    });
}
pub fn record(kind: &str, id: &str, original: &str, result: &str) {
    store(json!([kind, id, original, result]))
}
pub fn answer(id: &str, q: &str, a: &str, handoff: &str) {
    store(json!(["ai", id, q, a, handoff]))
}
pub fn recent() -> Vec<Value> {
    if WRITER.get().is_none() {
        return vec![];
    }
    let Ok(output) = helper("recent").output() else {
        return vec![];
    };
    output
        .stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}
fn store(item: Value) {
    if let Some(tx) = WRITER.get()
        && tx.try_send(Some(item)).is_err()
    {
        notify("기록을 저장하지 못했습니다.")
    }
}
pub fn open(tx: async_channel::Sender<Event>, spec: Value) -> anyhow::Result<Child> {
    anyhow::ensure!(WRITER.get().is_some(), "disabled");
    let mut child = helper("window").spawn()?;
    writeln!(child.stdin.take().unwrap(), "{spec}")?;
    let stdout = child.stdout.take().unwrap();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match data[0].as_str() {
                Some("deleted") => {
                    if let Some(id) = data[1].as_str() {
                        let _ =
                            tx.try_send(Event::Forget(id.into(), data[2].as_u64().unwrap_or(0)));
                    }
                }
                Some("resume") => {
                    let _ = tx.try_send(Event::Resume(data));
                }
                Some("register") => {
                    if let (Some(a), Some(b)) = (data[1].as_str(), data[2].as_str()) {
                        notify(if register(a, b).is_ok() {
                            "교정을 사전에 등록했습니다."
                        } else {
                            "중복되거나 저장할 수 없는 교정입니다."
                        });
                    }
                }
                _ => {}
            }
        }
    });
    Ok(child)
}
fn register(a: &str, b: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        a != b && a.chars().chain(b.chars()).all(char::is_alphabetic),
        "invalid"
    );
    let old = text::read(text::SPELL)?;
    let new = format!("{}\n{a} => {b}\n", old.trim_end());
    text::rules(&new)?;
    text::save(text::SPELL, &old, &new)
}

// Acknowledged writes fence delivery to an agent. Never retry a lost acknowledgement.
thread_local! {
    static JOURNAL: std::cell::RefCell<Option<(Child, BufReader<std::process::ChildStdout>)>> = const { std::cell::RefCell::new(None) };
}
pub fn journal(request: Value) -> Value {
    if WRITER.get().is_none() {
        return match request[0].as_str() {
            Some("recover") => Value::Null,
            Some("add") => json!(0),
            _ => json!(true),
        };
    }
    let result = JOURNAL
        .with_borrow_mut(|slot| -> Option<Value> {
            if slot.is_none() {
                let mut child = helper("journal").spawn().ok()?;
                let reader = BufReader::new(child.stdout.take()?);
                *slot = Some((child, reader));
            }
            let (child, reader) = slot.as_mut()?;
            writeln!(child.stdin.as_mut()?, "{request}").ok()?;
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            serde_json::from_str(&line).ok()
        })
        .unwrap_or_default();
    if result.is_null() {
        JOURNAL.with_borrow_mut(|slot| {
            if let Some((mut child, _)) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        });
        notify("작업 기록 저장소를 확인하세요. 확인되지 않은 요청은 전송하지 않습니다.");
    }
    result
}
