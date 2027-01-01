//! Read-only Codex provider. An empty temporary home keeps local files and settings out of a request.
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
// Give the CLI only its login, an empty temporary home and no desktop or project.
pub(super) fn answer(query: String, canceled: &AtomicBool) -> anyhow::Result<String> {
    use anyhow::ensure;
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex")
        });
    let auth = home.join("auth.json").canonicalize()?;
    ensure!(
        auth.is_file() && !canceled.load(Ordering::Acquire),
        "unavailable"
    );
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.current_dir("/")
        .env_clear()
        .env("HOME", "/tmp/home")
        .env("CODEX_HOME", "/tmp/home/.codex")
        .env("PATH", "/usr/bin")
        .env("LANG", "C.UTF-8")
        .args(["--die-with-parent", "--unshare-pid", "--new-session"]);
    for dir in ["/usr", "/lib", "/lib64", "/etc"] {
        if std::path::Path::new(dir).is_dir() {
            cmd.args(["--ro-bind", dir, dir]);
        }
    }
    cmd.args([
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/tmp/work",
        "--ro-bind",
    ])
    .arg(auth)
    .args([
        "/tmp/home/.codex/auth.json",
        "--chdir",
        "/tmp/work",
        "/usr/bin/codex",
        "exec",
        "--ignore-user-config",
        "--ephemeral",
        "--sandbox",
        "read-only",
        "--skip-git-repo-check",
        "--effort",
        "low",
        "--web-search",
        "disabled",
    ]);
    for feature in [
        "shell_tool",
        "unified_exec",
        "in_app_browser",
        "apps",
        "memories",
        "plugins",
        "hooks",
        "multi_agent",
        "multi_agent_v2",
    ] {
        cmd.args(["--disable", feature]);
    }
    let mut child = cmd
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let read = thread::spawn(move || {
        let mut text = String::new();
        Read::by_ref(&mut output)
            .take(16385)
            .read_to_string(&mut text)?;
        std::io::Result::Ok(text)
    });
    let start = Instant::now();
    let result = (|| -> anyhow::Result<()> {
        ensure!(!canceled.load(Ordering::Acquire), "closed");
        writeln!(
            input,
            "니름의 작은 질문 패널이다. 입력은 JSON이다. previous는 직전 질문과 답변이다. question에 한국어로 핵심만 5문장 이내로 답해. 도구, 파일, 네트워크를 사용하거나 실제 작업을 실행하지 마.\n{query}"
        )?;
        drop(input);
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(45) && !canceled.load(Ordering::Acquire),
                "canceled"
            );
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "codex failed");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(40));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result?;
    let text = read.join().map_err(|_| anyhow::anyhow!("reply"))??;
    ensure!(
        !text.trim().is_empty() && text.len() <= 16384,
        "invalid reply"
    );
    Ok(text.trim().into())
}
