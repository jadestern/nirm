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
static READER_FAILED: AtomicBool = AtomicBool::new(false);
pub fn reader_failed() -> bool {
    READER_FAILED.load(Ordering::Acquire)
}
static BUSY: AtomicU64 = AtomicU64::new(0);
pub const GUIDE: &str = r#"최종 답변은 아래 순서를 지킨다. 화면 형식과 관계없이 첫 줄과 마지막 줄은 필수이며 코드 블록 밖에 쓴다.
<say>검증된 핵심 결론 한 문장만 자연스러운 한국어 존댓말로. 가급적 40자 이내. 단순 계산·시간 확인은 질문을 반복하지 말고 답과 단위만 짧게. 필요한 조건과 주의사항은 유지</say>
화면용 본문(일반 텍스트 또는 a2ui 블록 하나)
<nirm>{"wait":false,"handoff":"목표·결정·진행 상황·남은 일"}</nirm>
첫 줄은 필요한 조회와 검증을 끝낸 뒤에만 쓴다. 첫 줄 즉시 낭독하므로 화면 본문과 일치하게 하고 인사, 서론, 마크다운, 코드, URL, 비밀 정보는 빼라. 숫자와 단위는 읽기 쉽게 쓴다. 도구 실행 중에는 이 형식을 쓰지 않는다. 사용자의 답이 필요한 직접 질문만 wait를 true로 한다. 권유, 승인, 인용은 false다. handoff는 500자 이내로 쓴다. 지속적으로 유용한 비민감 선호가 확인된 경우만 suggestion 키에 한 단어 제목과 내용으로 기록을 제안한다. 저장하지 말라는 요청을 따르고 저장했다고 주장하지 않는다."#;

pub fn lead(raw: &str) -> Option<(&str, &str)> {
    let (voice, body) = raw
        .trim_start()
        .strip_prefix("<say>")?
        .split_once("</say>")?;
    let voice = voice.trim();
    (!voice.is_empty()
        && voice.chars().count() <= 220
        && !voice.contains(['<', '>', '`', '\n', '\r'])
        && !voice.contains("://")
        && (body.is_empty() || body.starts_with(['\n', '\r'])))
    .then_some((voice, body.trim_start()))
}
pub fn display(raw: &str) -> &str {
    let text = raw.trim_start();
    if "<say>".starts_with(text) {
        return "";
    }
    let body = if let Some(rest) = text.strip_prefix("<say>") {
        rest.split_once("</say>")
            .map_or("", |(_, s)| s.trim_start())
    } else {
        raw
    };
    if body.trim_start().starts_with("<nirm>") || "<nirm>".starts_with(body.trim_start()) {
        return "";
    }
    let body = body.split("\n<nirm>").next().unwrap_or("");
    if let Some((text, tail)) = body.rsplit_once('\n')
        && "<nirm>".starts_with(tail)
    {
        return text.trim_end();
    }
    body.trim_end()
}
pub fn cancel() {
    READER_FAILED.store(false, Ordering::Release);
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
    if let Some((voice, body)) = lead(raw) {
        let body = display(body);
        return (
            if body.is_empty() { voice } else { body }.into(),
            voice.into(),
            metadata(raw)["wait"] == true,
        );
    }
    let raw = if raw.trim_start().starts_with("<say>") {
        display(raw)
    } else {
        raw
    };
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
    let text = display(raw).trim();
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

mod stream;
fn enabled() -> bool {
    !MUTED.load(Ordering::Acquire) && std::env::var_os("NIRM_NO_TTS").is_none()
}
fn local_only() -> bool {
    std::env::var_os("NIRM_LOCAL_TTS").is_some()
}
fn cloud_available() -> bool {
    !local_only()
        && COOLDOWN
            .lock()
            .is_ok_and(|v| v.is_none_or(|t| t.elapsed().as_secs() >= 90))
}
pub fn prepare() {
    if enabled() && (local_only() || cloud_available()) {
        thread::spawn(stream::warm);
    }
}
fn play(s: &str, epoch: u64, cloud: bool, reader: bool) -> Option<()> {
    if !reader && (local_only() || (cloud && cloud_available())) && stream::play(s, epoch) {
        return Some(());
    }
    if EPOCH.load(Ordering::Acquire) != epoch {
        return None;
    }
    let mut cmd = Command::new("/usr/bin/python");
    cmd.args(["-I", "-c", include_str!("synthesize.py")]);
    let dir = tempfile::tempdir().ok()?;
    let wav = dir.path().join("speech.wav");
    let path = dir.path().join("job.json");
    let voice = std::env::var("NIRM_VOICE").unwrap_or_else(|_| "Yerin".into());
    let job = json!({"items":[{"voice":voice,"text":s,"wav":wav}]});
    std::fs::write(&path, job.to_string()).ok()?;
    let bilingual = reader
        && run(
            Command::new(
                std::env::var_os("NIRM_READER_PYTHON")
                    .unwrap_or_else(|| "../paper-read/.venv-tts/bin/python".into()),
            )
            .args(["-I", "-c", include_str!("reader_voice.py")])
            .arg(&path)
            .stdin(Stdio::null()),
            epoch,
        );
    if EPOCH.load(Ordering::Acquire) != epoch {
        return None;
    }
    let produced = bilingual || run(cmd.stdin(Stdio::null()).arg(&path), epoch);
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
    let played = run(
        Command::new("paplay")
            .arg("--latency-msec=40")
            .stdin(Stdio::null())
            .arg(if ok { &balanced } else { &wav }),
        epoch,
    );
    if reader && !played && EPOCH.load(Ordering::Acquire) == epoch {
        return run(
            Command::new("pw-play")
                .arg(if ok { balanced } else { wav })
                .stdin(Stdio::null()),
            epoch,
        )
        .then_some(());
    }
    played.then_some(())
}
pub fn speak(s: String, cloud: bool) {
    queue(s, cloud, false);
}
pub fn read_tutor(s: String) {
    READER_FAILED.store(!enabled(), Ordering::Release);
    queue(s, false, true);
}
fn queue(s: String, cloud: bool, reader: bool) {
    if s.trim().is_empty()
        || MUTED.load(Ordering::Acquire)
        || std::env::var_os("NIRM_NO_TTS").is_some()
    {
        return;
    }
    let epoch = EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    BUSY.store(epoch, Ordering::Release);
    thread::spawn(move || {
        let result = play(&s, epoch, cloud, reader);
        if reader && result.is_none() && EPOCH.load(Ordering::Acquire) == epoch {
            READER_FAILED.store(true, Ordering::Release);
        }
        let _ = BUSY.compare_exchange(epoch, 0, Ordering::AcqRel, Ordering::Relaxed);
        super::wake();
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

#[test]
fn speech_only_after_a_valid_lead() {
    for fragment in ["<", "<sa", "<say>네", "<say>네</say"] {
        assert!(lead(fragment).is_none());
        assert_eq!(display(fragment), "");
    }
    for bad in [
        "<say></say>",
        "<say>https://example.com</say>",
        "<say>두\n줄</say>",
        "<say>코드</say>내용",
        "본문\n<say>인용</say>",
    ] {
        assert!(lead(bad).is_none());
    }
    let reply = "<say>언제 갈까요?</say>\n일정을 정해 주세요.\n<nirm>{\"wait\":true}</nirm>";
    assert_eq!(display(reply), "일정을 정해 주세요.");
    assert_eq!(
        split(reply),
        ("일정을 정해 주세요.".into(), "언제 갈까요?".into(), true)
    );
    assert_eq!(split("<say>안내</say>\n본문\n<nirm>{bad").0, "본문");
}

#[test]
fn summary_without_a_display_body_hides_streamed_metadata() {
    let lead = "<say>분홍색이에요.</say>\n";
    for tail in [
        "<n",
        "<nirm>",
        "<nirm>{",
        r#"<nirm>{"wait":false,"handoff":"내부 요약"}</nirm>"#,
    ] {
        let raw = format!("{lead}{tail}");
        assert_eq!(display(&raw), "");
        assert_eq!(split(&raw).0, "분홍색이에요.");
        assert_eq!(split(tail).1, "");
    }
}
