//! Only display known command shapes. Omit arbitrary arguments and shell programs.
use serde_json::Value;
pub(super) fn describe(item: &Value) -> (&'static str, String) {
    let action = &item["commandActions"][0];
    let fallback = match action["type"].as_str() {
        Some("read") => "파일 읽기",
        Some("search") => "내용 검색",
        Some("listFiles") => "파일 목록 확인",
        _ => "터미널 실행",
    };
    let raw = item["command"].as_str().unwrap_or_default();
    let cmd = [
        "/usr/bin/bash -lc ",
        "/bin/bash -lc ",
        "bash -lc ",
        "/bin/sh -c ",
        "/usr/bin/zsh -lc ",
    ]
    .iter()
    .find_map(|prefix| raw.strip_prefix(prefix))
    .map(|s| {
        s.strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .unwrap_or(s)
    })
    .unwrap_or(raw);
    let mut words = cmd.split_ascii_whitespace();
    let program = words.next().unwrap_or_default();
    let verb = words.next().unwrap_or_default();
    let (label, base) = match (program, verb) {
        ("cargo", "test") => ("테스트 실행", "cargo test"),
        ("cargo", "build") => ("빌드", "cargo build"),
        ("cargo", "check") => ("코드 검사", "cargo check"),
        ("cargo", "clippy") => ("코드 검사", "cargo clippy"),
        ("npm", "test") => ("테스트 실행", "npm test"),
        ("git", "diff") => ("변경 내용 확인", "git diff"),
        ("git", "status") => ("작업 상태 확인", "git status"),
        ("git", "log") => ("변경 이력 확인", "git log"),
        ("rg" | "grep", _) => return ("내용 검색", format!("{program} …")),
        ("cat" | "head" | "tail" | "sed", _) => return ("파일 읽기", format!("{program} …")),
        ("ls", _) => return ("파일 목록 확인", "ls …".into()),
        _ => return (fallback, String::new()),
    };
    let mut detail = base.to_owned();
    for flag in words {
        if !matches!(
            flag,
            "--locked"
                | "--release"
                | "--offline"
                | "--stat"
                | "--short"
                | "--oneline"
                | "--all-targets"
                | "-sb"
                | "--quiet"
                | "--cached"
                | "--all"
                | "--no-run"
        ) || detail.len() + flag.len() > 53
        {
            detail.push_str(" …");
            break;
        }
        detail.push(' ');
        detail.push_str(flag);
    }
    (label, detail)
}
#[test]
fn only_known_flags() {
    use serde_json::json;
    for (cmd, result) in [
        (
            "/bin/bash -lc 'cargo test --release --locked'",
            "cargo test --release --locked",
        ),
        ("git diff --stat", "git diff --stat"),
        ("git log --format=SECRET", "git log …"),
        ("cargo test -- --token SECRET", "cargo test …"),
        ("env SECRET=123 git status", ""),
        ("rg private-name", "rg …"),
        ("git diff && echo SECRET", "git diff …"),
        ("curl https://secret", ""),
    ] {
        assert_eq!(describe(&json!({"command":cmd})).1, result);
    }
}
