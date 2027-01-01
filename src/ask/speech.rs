//! Speak only assistant-facing prose. Temporary synthesis files never enter history.
use serde_json::{Value, json};
use std::{
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
static EPOCH: AtomicU64 = AtomicU64::new(0);
static MUTED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicU64 = AtomicU64::new(0);
pub const GUIDE: &str = "화면 답변 끝에 별도 한 줄로 <nirm>{\"say\":\"곁에서 돕는 비서처럼 부드러운 존댓말로 한두 문장\",\"wait\":false}</nirm>를 붙인다. A2UI 코드 블록 밖에 쓴다. say는 글을 낭독하지 말고 상대의 말에 자연스럽게 반응한다. 결론을 먼저 말하고 필요하면 살짝 쉬어서 다음 행동 하나만 짚는다. 매번 똑같은 인사나 추임새는 생략한다. 숫자와 단위는 한국어로 읽기 쉽게 풀어 쓴다. 사용자가 지금 답해야만 진행할 수 있는 직접 질문인 경우에만 wait를 true로 지정한다. 권유나 선택적인 제안, 승인 요청, 화면에서 인용한 질문은 false다. say에는 인증 정보, 코드, URL을 넣지 않는다. 목표와 확정된 결정, 진행 상황과 남은 과제를 요약한 handoff 문자열도 500자 이내로 JSON에 포함한다. 지속적으로 유용한 비민감 선호가 새로 확인된 경우만 suggestion 키에 한 단어 제목과 내용으로 기록을 제안한다. 저장하지 말라는 요청을 따르고 저장했다고 주장하지 않는다.";
pub fn cancel() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    BUSY.store(0, Ordering::SeqCst);
}
pub fn mute(value: bool) {
    cancel();
    MUTED.store(value, Ordering::Release)
}
pub fn busy() -> bool {
    BUSY.load(Ordering::Acquire) != 0
}
pub fn metadata(raw: &str) -> Value {
    raw.trim_end()
        .rsplit_once("\n<nirm>")
        .and_then(|(_, s)| s.strip_suffix("</nirm>"))
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null)
}
pub fn split(raw: &str) -> (String, String, bool) {
    if let Some((body, meta)) = raw.trim_end().rsplit_once("\n<nirm>")
        && !body.trim().is_empty()
        && let Some(meta) = meta.strip_suffix("</nirm>")
        && let Ok(v) = serde_json::from_str::<Value>(meta)
        && let (Some(s), Some(wait)) = (v["say"].as_str(), v["wait"].as_bool())
        && !s.trim().is_empty()
        && s.chars().count() <= 220
        && !s.contains("://")
        && !s.contains('\n')
    {
        return (body.trim_end().to_string(), s.to_string(), wait);
    }
    let text = raw.split("\n<nirm>").next().unwrap_or("").trim();
    let s = if text.contains("```") {
        "답변을 확인해 주세요.".into()
    } else {
        text.split(['\n', '。'])
            .next()
            .unwrap_or("")
            .split("http")
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect()
    };
    (text.to_owned(), s, false)
}
fn run(cmd: &mut Command, epoch: u64) -> bool {
    let Ok(mut p) = cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        if EPOCH.load(Ordering::Acquire) != epoch || start.elapsed().as_secs() > 45 {
            let _ = p.kill();
            let _ = p.wait();
            return false;
        }
        match p.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(_) => return false,
        }
    }
}
static COOLDOWN: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

// The one-use token stays in an anonymous pipe, never in argv, logs or the job file.
pub type Warmup = std::sync::mpsc::Receiver<std::process::ChildStdout>;
pub fn prepare() -> Option<Warmup> {
    if MUTED.load(Ordering::Acquire)
        || std::env::var_os("NIRM_NO_TTS").is_some()
        || std::env::var_os("NIRM_LOCAL_TTS").is_some()
        || COOLDOWN
            .lock()
            .ok()?
            .is_some_and(|t| t.elapsed().as_secs() < 90)
    {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        if !std::path::Path::new("config/vertex-tts.local.json").is_file() {
            return;
        }
        if let Ok(mut child) = Command::new("/usr/bin/python")
            .args(["-I", "-c", include_str!("synthesize.py"), "--prepare"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(out) = child.stdout.take() {
                let _ = tx.send(out);
            }
            let _ = child.wait();
        }
    });
    Some(rx)
}
fn play(s: &str, epoch: u64, cloud: bool, warm: Option<Warmup>) -> Option<()> {
    let mut cmd = Command::new("/usr/bin/python");
    cmd.args(["-I", "-c", include_str!("synthesize.py")]);
    let dir = tempfile::tempdir().ok()?;
    let wav = dir.path().join("speech.wav");
    let path = dir.path().join("job.json");
    let voice = std::env::var("NIRM_VOICE").unwrap_or_else(|_| "Yerin".into());
    let allow = cloud
        && COOLDOWN
            .lock()
            .ok()?
            .is_none_or(|t| t.elapsed().as_secs() >= 90);
    let job = json!({"items":[{"voice":voice,"text":s,"wav":wav,"allow_cloud":allow}]});
    std::fs::write(&path, job.to_string()).ok()?;
    cmd.stdin(Stdio::null()).env_remove("NIRM_TTS_PIPE");
    if allow && let Some(pipe) = warm.and_then(|rx| rx.try_recv().ok()) {
        cmd.stdin(pipe).env("NIRM_TTS_PIPE", "1");
    }
    let produced = run(cmd.arg(&path), epoch);
    if path.with_extension("failed").is_file() {
        *COOLDOWN.lock().ok()? = Some(Instant::now())
    }
    if !produced {
        return None;
    }
    if EPOCH.load(Ordering::Acquire) != epoch {
        return None;
    }
    let balanced = dir.path().join("balanced.wav");
    let ok = run(
        Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-i"])
            .arg(&wav)
            .args(["-af", "loudnorm=I=-19:TP=-2:LRA=7", "-ar", "24000"])
            .arg(&balanced),
        epoch,
    );
    if EPOCH.load(Ordering::Acquire) != epoch {
        return None;
    }
    run(
        Command::new("paplay")
            .stdin(Stdio::null())
            .arg(if ok { balanced } else { wav }),
        epoch,
    )
    .then_some(())
}
pub fn speak(s: String, cloud: bool, warm: Option<Warmup>) {
    if s.trim().is_empty()
        || MUTED.load(Ordering::Acquire)
        || std::env::var_os("NIRM_NO_TTS").is_some()
    {
        return;
    }
    let epoch = EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    BUSY.store(epoch, Ordering::Release);
    thread::spawn(move || {
        let _ = play(&s, epoch, cloud, warm);
        let _ = BUSY.compare_exchange(epoch, 0, Ordering::AcqRel, Ordering::Relaxed);
    });
}
#[test]
fn separate_display_and_speech() {
    let (body, voice, wait) = split("내용\n<nirm>{\"say\":\"어떤가요?\",\"wait\":true}</nirm>");
    assert_eq!(body, "내용");
    assert_eq!(voice, "어떤가요?");
    assert!(wait);
    for s in [
        "그럴까요?",
        "승인\n<nirm>bad</nirm>",
        "문서\n<nirm>{\"say\":\"x\",\"wait\":\"true\"}</nirm>",
        "코드\n<nirm>{\"say\":\"https://secret\",\"wait\":true}</nirm>",
    ] {
        assert!(!split(s).2);
    }
}
