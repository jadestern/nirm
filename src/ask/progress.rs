//! Per-turn public activity. Never store command lines, tool payloads or reasoning.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) enum Message {
    Note,
    Partial,
    Answer,
}

pub(super) enum Event {
    Accepted,
    Tool {
        id: String,
        label: &'static str,
        detail: String,
        done: bool,
        failed: bool,
    },
    Text {
        id: String,
        kind: Message,
        text: String,
        replace: bool,
    },
}

#[derive(Clone)]
pub(super) struct Step {
    id: String,
    pub label: &'static str,
    pub detail: String,
    pub done: bool,
    pub failed: bool,
    pub number: usize,
    pub at: Duration,
}

#[derive(Default, Clone)]
pub(super) struct Progress {
    start: Option<Instant>,
    last: Option<Instant>,
    elapsed: Option<Duration>,
    accepted: bool,
    pub steps: VecDeque<Step>,
    pub count: usize,
    pub expanded: bool,
    pub note: String,
    pub preview: String,
    message: Option<(String, Message)>,
}

impl Progress {
    pub fn begin(&mut self) {
        *self = Self {
            start: Some(Instant::now()),
            ..Default::default()
        };
    }
    pub fn finish(&mut self) {
        self.elapsed = self.start.map(|at| at.elapsed());
        self.preview.clear();
        self.note.clear();
        self.expanded = false;
    }
    pub fn time(&self) -> String {
        if let Some(elapsed) = self.elapsed {
            return format!("{:.1}초", elapsed.as_secs_f32());
        }
        let secs = self.start.map_or(0, |at| at.elapsed().as_secs());
        if secs < 60 {
            format!("{secs}초")
        } else {
            format!("{}분 {:02}초", secs / 60, secs % 60)
        }
    }
    pub fn since(&self) -> u64 {
        self.last
            .or(self.start)
            .map_or(0, |at| at.elapsed().as_secs())
    }
    pub fn status(&self) -> &'static str {
        if !self.accepted {
            return "Codex 연결 중";
        }
        if !self.preview.is_empty() {
            return "답변 작성 중";
        }
        if let Some(step) = self.steps.iter().rev().find(|s| !s.done) {
            return step.label;
        }
        if self.count > 0 {
            "다음 응답 대기 중"
        } else {
            "Codex 응답 대기 중"
        }
    }
    pub fn apply(&mut self, event: Event) {
        self.last = Some(Instant::now());
        self.accepted = true;
        match event {
            Event::Accepted => {}
            Event::Tool {
                id,
                label,
                detail,
                done,
                failed,
            } => {
                if let Some(step) = self.steps.iter_mut().find(|s| s.id == id) {
                    if step.done {
                        return;
                    }
                    if !detail.is_empty() {
                        step.detail = detail;
                    }
                    if label != "터미널 실행" {
                        step.label = label;
                    }
                    step.done = done;
                    step.failed = failed;
                    return;
                }
                if matches!(self.message, Some((_, Message::Partial))) {
                    self.note = std::mem::take(&mut self.preview);
                }
                if self.steps.len() >= 32 {
                    self.steps.pop_front();
                }
                self.count += 1;
                self.steps.push_back(Step {
                    id,
                    label,
                    detail,
                    done,
                    failed,
                    number: self.count,
                    at: self.start.map_or(Duration::ZERO, |t| t.elapsed()),
                });
            }
            Event::Text {
                id,
                kind,
                text,
                replace,
            } => {
                let key = (id, kind);
                let target = if kind == Message::Note {
                    &mut self.note
                } else {
                    &mut self.preview
                };
                if replace || self.message.as_ref() != Some(&key) {
                    target.clear();
                }
                self.message = Some(key);
                // The complete answer is delivered separately. Keep frame work bounded.
                let remaining = 8192usize.saturating_sub(target.len());
                target.push_str(&text[..text.floor_char_boundary(remaining.min(text.len()))]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tool(id: &str, done: bool) -> Event {
        Event::Tool {
            id: id.into(),
            label: "웹 조회",
            detail: if done {
                "example.org".into()
            } else {
                String::new()
            },
            done,
            failed: false,
        }
    }
    #[test]
    fn parallel_steps_finish_by_id_and_reset_on_followup() {
        let mut p = Progress::default();
        p.begin();
        for e in [
            tool("a", false),
            tool("b", false),
            tool("b", true),
            tool("b", true),
        ] {
            p.apply(e)
        }
        assert_eq!(p.count, 2);
        assert_eq!(p.status(), "웹 조회");
        assert_eq!(p.steps[1].detail, "example.org");
        p.apply(tool("a", true));
        assert_eq!(p.status(), "다음 응답 대기 중");
        p.finish();
        p.begin();
        assert!(p.steps.is_empty());
        assert_eq!(p.count, 0);
    }
    #[test]
    fn notes_and_streaming_text_are_separate_and_bounded() {
        let mut p = Progress::default();
        let fragment = |id: &str, kind, text: &str| Event::Text {
            id: id.into(),
            kind,
            text: text.into(),
            replace: false,
        };
        p.apply(fragment("a", Message::Note, "확인 중"));
        for s in ["현재", " 기온"] {
            p.apply(fragment("b", Message::Answer, s));
        }
        assert_eq!(p.preview, "현재 기온");
        assert_eq!(p.note, "확인 중");
        p.apply(fragment("b", Message::Answer, &"가".repeat(9000)));
        assert!(p.preview.len() <= 8192);
        p.apply(fragment("c", Message::Answer, "새 답변"));
        assert_eq!(p.preview, "새 답변");
        p.finish();
        assert!(p.preview.is_empty() && p.note.is_empty());
    }
}

#[test]
fn completion_without_description_preserves_label() {
    let mut p = Progress::default();
    for (label, detail, done) in [("파일 읽기", "cat …", false), ("터미널 실행", "", true)]
    {
        p.apply(Event::Tool {
            id: "t".into(),
            label,
            detail: detail.into(),
            done,
            failed: false,
        });
    }
    assert_eq!(p.steps[0].label, "파일 읽기");
    assert_eq!(p.steps[0].detail, "cat …");
    assert!(p.steps[0].done);
}
