//! Presentation capture policy. The ordinary microphone lock remains authoritative.
//! These advisory leases announce higher-priority requests before parec starts.
use crate::hotkey::Session;
use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Priority {
    Dictation,
    External,
    Answer,
}

pub struct Lease {
    _intent: Option<File>,
    blockers: Vec<File>,
}
impl Lease {
    pub fn new(dir: &Path, priority: Priority) -> io::Result<Self> {
        let open = |name: &str| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(dir.join(name))
        };
        let mut blockers = vec![];
        let mut intent = None;
        for (rank, name) in [
            (Priority::Dictation, "nirm-dictation.intent"),
            (Priority::External, "nirm-presentation.intent"),
        ] {
            let file = open(name)?;
            if priority == rank {
                file.lock_shared()?;
                intent = Some(file);
                break;
            }
            blockers.push(file);
        }
        Ok(Self {
            _intent: intent,
            blockers,
        })
    }
    pub fn interrupted(&self) -> bool {
        self.blockers
            .iter()
            .any(|file| file.try_lock().is_err() || file.unlock().is_err())
    }
}

pub struct Guard {
    session: Session,
    checked: Instant,
}
impl Guard {
    pub fn open() -> Option<Self> {
        let session = Session::connect().ok()?;
        session.unlocked().then(|| Self {
            session,
            checked: Instant::now(),
        })
    }
    pub fn active(&mut self) -> bool {
        if self.checked.elapsed() < Duration::from_millis(400) {
            return true;
        }
        self.checked = Instant::now();
        self.session.unlocked()
    }
}

pub fn control(text: &str) -> Option<&'static str> {
    let key = text
        .trim()
        .trim_end_matches(['.', '!', '?', '。'])
        .split_whitespace()
        .collect::<String>();
    match key.as_str() {
        "잠깐듣지마" | "듣기중지" | "듣기일시정지" | "마이크꺼" => Some("pause"),
        "정지" | "멈춰" | "낭독정지" => Some("stop"),
        "반복" | "다시읽어" | "다시읽어줘" => Some("repeat"),
        "닫기" | "창닫기" | "패널닫기" => Some("close"),
        _ => None,
    }
}
// Conversation consumers accept ordinary speech while the surface is open.
// Never turn playback into another request. Explicit controls are routed first.
pub fn followup(text: &str, playback: bool) -> Option<&str> {
    let text = text.trim();
    let key = text
        .trim_end_matches(['.', '?', '!', '。'])
        .replace(' ', "");
    if !key.chars().any(char::is_alphanumeric)
        || crate::text::warning(text)
        || matches!(key.as_str(), "승인" | "승인해줘" | "거절" | "거절해줘")
    {
        return None;
    }
    for prefix in ["니름아", "니름", "추가 질문", "방향 변경"] {
        if let Some(rest) = text.strip_prefix(prefix)
            && rest.starts_with([' ', ',', '，'])
        {
            let rest = rest.trim_start_matches([' ', ',', '，']);
            return (!rest.is_empty()).then_some(if prefix == "방향 변경" {
                text
            } else {
                rest
            });
        }
    }
    (!playback).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_conversation_does_not_require_a_prefix_or_question_ending() {
        for q in [
            "내일은?",
            "서울 말고 부산",
            "조금 더 간결하게 정리해 봐",
            "Can you explain that?",
        ] {
            assert_eq!(followup(q, false), Some(q));
        }
        for q in ["승인", "승인해줘.", "[인식되지 않은 구간]", " ... "] {
            assert_eq!(followup(q, false), None);
        }
        assert_eq!(followup("낭독 중인 문장", true), None);
        assert_eq!(followup("추가 질문, 몇 시야?", true), Some("몇 시야?"));
        assert_eq!(
            followup("방향 변경, 다시 검토해", true),
            Some("방향 변경, 다시 검토해")
        );
    }
    #[test]
    fn priority_is_released_on_drop() {
        let dir = std::env::temp_dir().join(format!("nirm-voice-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let answer = Lease::new(&dir, Priority::Answer).unwrap();
        assert!(!answer.interrupted());
        let external = Lease::new(&dir, Priority::External).unwrap();
        assert!(answer.interrupted());
        assert!(!external.interrupted());
        let typing = Lease::new(&dir, Priority::Dictation).unwrap();
        assert!(external.interrupted());
        drop(typing);
        assert!(!external.interrupted());
        drop(external);
        assert!(!answer.interrupted());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn only_complete_controls() {
        assert_eq!(control("잠깐 듣지 마."), Some("pause"));
        assert_eq!(control("잠깐 듣지 말라고 했어"), None);
        assert_eq!(control("멈춰!"), Some("stop"));
        assert_eq!(control("Read it again."), None);
    }
}
