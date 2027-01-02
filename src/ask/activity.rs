//! Only display known command shapes. Omit arbitrary arguments and shell programs.
use serde_json::Value;
pub(super) fn describe(item: &Value) -> (&'static str, String) {
    let actions = item["commandActions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut fallback = ("터미널 실행", String::new());
    for a in actions {
        let label = match a["type"].as_str() {
            Some("read") => "파일 읽기",
            Some("search") => "내용 검색",
            Some("listFiles") => "파일 목록 확인",
            _ => continue,
        };
        fallback = (label, String::new());
        break;
    }
    let mut labels = Vec::new();
    let mut detail = Vec::new();
    for command in std::iter::once(&item["command"]).chain(actions.iter().map(|a| &a["command"])) {
        let Some(raw) = command.as_str() else {
            continue;
        };
        let Some(mut tokens) = shlex::split(&raw.replace('\n', " ; ")) else {
            continue;
        };
        if matches!(
            tokens.first().map(|p| base(p)),
            Some("bash" | "sh" | "zsh" | "fish" | "dash")
        ) && let Some(i) = tokens
            .iter()
            .position(|s| s.starts_with('-') && s.ends_with('c'))
            && let Some(script) = tokens.get(i + 1)
        {
            tokens = shlex::split(&script.replace('\n', " ; ")).unwrap_or_default();
        }
        let pieces: Vec<_> = tokens
            .iter()
            .flat_map(|s| match s.strip_suffix(';') {
                Some(v) if !v.is_empty() => vec![v, ";"],
                _ => vec![s.as_str()],
            })
            .collect();
        for group in pieces.split(|s| matches!(*s, "&&" | "||" | ";" | "|")) {
            let Some((label, cmd)) = known(group) else {
                continue;
            };
            if !detail.contains(&cmd) {
                labels.push(label);
                detail.push(cmd);
            }
            if detail.len() == 3 {
                break;
            }
        }
        if !labels.is_empty() {
            break;
        }
    }
    match labels.first() {
        None => fallback,
        Some(label) => (*label, detail.join(" · ")),
    }
}
fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}
fn known(tokens: &[&str]) -> Option<(&'static str, String)> {
    let mut words = tokens.iter().copied().peekable();
    while words
        .peek()
        .is_some_and(|w| w.contains('=') || matches!(base(w), "env" | "command" | "exec"))
    {
        words.next();
    }
    let mut program = base(words.next()?);
    if program == "uv" && words.peek() == Some(&"run") {
        words.next();
        program = base(words.next()?);
    }
    if program == "git" && words.peek() == Some(&"-C") {
        words.next();
        words.next();
    }
    if program == "cargo" && words.peek().is_some_and(|w| w.starts_with('+')) {
        words.next();
    }
    let verb = words.next().unwrap_or_default();
    let (label, base) = match (program, verb) {
        ("python" | "python3", "-m") if matches!(words.peek(), Some(&"pytest" | &"unittest")) => {
            return Some(("테스트 실행", format!("python -m {} …", words.next()?)));
        }
        ("python" | "python3", _) => return Some(("파이썬 실행", "python …".into())),
        ("node" | "bun" | "deno", _) => return Some(("스크립트 실행", format!("{program} …"))),
        ("curl" | "wget", _) => return Some(("네트워크 요청", format!("{program} …"))),
        ("find" | "fd" | "which" | "whereis", _) => {
            return Some(("파일 찾기", format!("{program} …")));
        }
        ("stat" | "du" | "df" | "wc" | "file", _) => {
            return Some(("파일 정보 확인", format!("{program} …")));
        }
        ("ps" | "pgrep" | "systemctl" | "journalctl", _) => {
            return Some(("시스템 조회", format!("{program} …")));
        }
        ("date" | "timedatectl", _) => return Some(("시각 확인", format!("{program} …"))),
        ("jq" | "awk" | "cut" | "sort" | "tr", _) => {
            return Some(("데이터 처리", format!("{program} …")));
        }
        ("pytest" | "vitest", _) => return Some(("테스트 실행", format!("{program} …"))),
        ("ruff" | "rustfmt", _) => return Some(("코드 검사", format!("{program} …"))),
        ("git", "show") => ("변경 내용 확인", "git show"),
        ("git", "rev-parse") => ("저장소 확인", "git rev-parse"),
        ("cargo", "fmt") => ("코드 정리", "cargo fmt"),
        ("npm", "run") => ("스크립트 실행", "npm run"),
        ("cargo", "test") => ("테스트 실행", "cargo test"),
        ("cargo", "build") => ("빌드", "cargo build"),
        ("cargo", "check") => ("코드 검사", "cargo check"),
        ("cargo", "clippy") => ("코드 검사", "cargo clippy"),
        ("npm", "test") => ("테스트 실행", "npm test"),
        ("git", "diff") => ("변경 내용 확인", "git diff"),
        ("git", "status") => ("작업 상태 확인", "git status"),
        ("git", "log") => ("변경 이력 확인", "git log"),
        ("rg" | "grep", _) => return Some(("내용 검색", format!("{program} …"))),
        ("cat" | "head" | "tail" | "sed", _) => return Some(("파일 읽기", format!("{program} …"))),
        ("ls", _) => return Some(("파일 목록 확인", "ls …".into())),
        _ => return None,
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
    Some((label, detail))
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
        ("env SECRET=123 git status", "git status"),
        ("rg private-name", "rg …"),
        ("git diff && echo SECRET", "git diff"),
        ("curl https://secret", "curl …"),
    ] {
        assert_eq!(describe(&json!({"command":cmd})).1, result);
    }
}

#[test]
fn wrapped_commands_and_actions() {
    use serde_json::json;
    for (cmd, label, detail) in [
        (
            "/usr/bin/bash -lc 'cd /private; /usr/bin/git -C /private status -sb && rg SECRET file'",
            "작업 상태 확인",
            "git status -sb · rg …",
        ),
        (
            "zsh -c \"cd /home && .venv/bin/python3 -m unittest -q\"",
            "테스트 실행",
            "python -m unittest …",
        ),
        (
            "/usr/bin/bash -lc 'curl -H SECRET https://private | jq .token'",
            "네트워크 요청",
            "curl … · jq …",
        ),
        ("secret-tool --token private", "터미널 실행", ""),
    ] {
        assert_eq!(describe(&json!({"command":cmd})), (label, detail.into()));
    }
    assert_eq!(
        describe(
            &json!({"commandActions":[{"type":"unknown"},{"type":"read","command":"cat /private"}]})
        ),
        ("파일 읽기", "cat …".into())
    );
}
