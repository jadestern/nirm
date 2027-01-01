use crate::usage::{self, Key};
use crate::{
    app::Mode,
    text::{self, Pair},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
#[derive(Default)]
pub struct Order {
    pub spoken: u64,
    pub ended: u64,
    end: u64,
    pending: VecDeque<(u64, u64, u64, String)>,
    last_preview: u64,
}
impl Order {
    pub fn complete(&self) -> bool {
        self.pending.is_empty() && self.spoken == self.ended
    }
    pub fn accept(&mut self, v: &Value) -> Result<()> {
        let n = v["utterance"].as_u64().context("sequence")?;
        match v["kind"].as_str() {
            Some("speech") => {
                ensure!(
                    n == self.spoken + 1 && self.ended == self.spoken,
                    "speech order"
                );
                self.spoken = n;
            }
            Some("endpoint" | "final") => {
                let start = v["start"].as_u64().context("start")?;
                let end = v["end"].as_u64().context("end")?;
                let reason = v["end_reason"].as_str().context("reason")?;
                let key = (n, start, end, reason.into());
                if v["kind"] == "endpoint" {
                    ensure!(
                        n == self.spoken
                            && n == self.ended + 1
                            && start >= self.end
                            && end > start
                            && end - start <= 384000
                            && self.pending.len() < 4
                            && matches!(reason, "silence" | "finish" | "pause" | "limit"),
                        "endpoint order"
                    );
                    self.pending.push_back(key);
                    self.end = end;
                    self.ended = n;
                } else {
                    ensure!(
                        self.pending.front() == Some(&key) && v["text"].is_string(),
                        "final order"
                    );
                    self.pending.pop_front();
                }
            }
            _ => anyhow::bail!("invalid event"),
        }
        Ok(())
    }
    pub fn preview(&mut self, n: u64, end: u64) -> bool {
        if n == self.spoken && n > self.ended && end > self.last_preview {
            self.last_preview = end;
            true
        } else {
            false
        }
    }
}
pub struct Transcript {
    pub mode: Mode,
    pub context: String,
    pub fast: bool,
    pub rules: Vec<Pair>,
    pub snippets: crate::snippets::Book,
    pub order: Order,
    pub held: Option<(u64, String)>,
    settled: HashMap<u64, u64>,
    pub lines: Vec<String>,
    pub last: String,
    pub formatting: crate::formatting::Options,
    pub recovery: Option<String>,
    pub multiline_failed: bool,
    pub blocked: bool,
}
impl Transcript {
    pub fn new(mode: Mode, context: String, fast: bool, rules: Vec<Pair>) -> Self {
        Self {
            mode,
            context,
            fast,
            rules,
            snippets: Default::default(),
            order: Order::default(),
            held: None,
            settled: HashMap::new(),
            lines: vec![],
            last: String::new(),
            formatting: Default::default(),
            recovery: None,
            multiline_failed: false,
            blocked: false,
        }
    }
    pub fn switch_to_question(&mut self) {
        self.mode = Mode::Ask;
        self.context.clear();
        self.snippets = Default::default();
    }
    pub fn settle(&mut self, n: u64, frames: u64) -> Option<String> {
        if n == 0 || n != self.order.spoken || n != self.order.ended || !matches!(frames, 23 | 47) {
            return None;
        }
        if let Some((seq, t)) = &self.held
            && *seq == n
        {
            if frames == 47 || !text::more(t) {
                return self.held.take().map(|p| p.1);
            }
        } else if self.order.pending.iter().any(|key| key.0 == n) {
            self.settled.insert(n, frames);
        }
        None
    }
    pub fn segment(&mut self, n: u64, reason: &str, mut raw: String) -> Option<String> {
        let unsafe_text = raw.is_empty() || reason == "limit";
        if raw.is_empty() {
            raw = "[인식되지 않은 구간]".into()
        }
        if reason == "limit" {
            raw.push_str(" [24초 경계 확인]")
        }
        if let Some((_, a)) = self.held.take() {
            raw = if self.formatting.raw || self.formatting.periods {
                format!("{a} {raw}")
            } else {
                text::join(&a, &raw)
            };
        }
        if unsafe_text {
            self.blocked = true;
        }
        let quiet = self
            .settled
            .remove(&n)
            .unwrap_or(0)
            .max(if reason == "silence" { 23 } else { 0 });
        if self.mode == Mode::Live
            && !unsafe_text
            && !self.fast
            && matches!(reason, "silence" | "pause")
            && quiet < if text::more(&raw) { 47 } else { 23 }
        {
            self.held = Some((n, raw));
            None
        } else {
            Some(raw)
        }
    }
    pub fn preview_text(&self, tail: &str) -> String {
        if self.mode == Mode::Ask {
            let raw = self
                .lines
                .iter()
                .map(String::as_str)
                .chain([tail])
                .filter(|part| !part.is_empty())
                .fold(String::new(), |mut s, part| {
                    if !s.is_empty() {
                        if s.ends_with('.') && text::more(&s) {
                            s.pop();
                        }
                        s.push(' ');
                    }
                    s.push_str(part);
                    s
                });
            return text::spell(&text::polish(&raw), &self.rules);
        }
        if self.mode != Mode::Push {
            return tail.into();
        }
        let mut raw = self.lines.join(" ");
        if !tail.is_empty() {
            if !raw.is_empty() {
                raw.push(' ');
            }
            raw.push_str(tail);
        }
        if self.blocked || raw.is_empty() {
            return raw;
        }
        self.press_output(&raw, false).0
    }

    // A preview is a dry run: no delivery, counters or snippet body on screen.
    fn press_output(&self, raw: &str, committing: bool) -> (String, bool) {
        if self.formatting.raw {
            return (raw.into(), false);
        }
        if let Some(body) = self.snippets.expand(raw) {
            if committing {
                usage::hit(Key::Matched);
                return (body.into(), true);
            }
            return (format!("단축 문구 · {raw}"), true);
        }
        let plain = self.render_input(raw, &text::polish(raw), None, committing);
        if let Some(formatted) = self.formatting.format(&plain) {
            if committing {
                usage::hit(Key::Format);
            }
            (formatted, false)
        } else {
            (plain, false)
        }
    }

    fn render_input(
        &self,
        raw: &str,
        polished: &str,
        expanded: Option<&str>,
        record: bool,
    ) -> String {
        if self.formatting.raw {
            return raw.into();
        }
        if let Some(body) = expanded {
            usage::hit(Key::Matched);
            return body.into();
        }
        if record && raw != polished {
            usage::hit(Key::Polish)
        }
        let corrected = text::spell(polished, &self.rules);
        if record && corrected != polished {
            usage::hit(Key::Spell)
        }
        if self.formatting.periods {
            corrected
        } else {
            text::for_input(&corrected)
        }
    }
    fn send(&self, output: &str, expanded: bool, commit: impl FnOnce(&str, &str) -> bool) -> bool {
        let accepted = commit(&self.context, output);
        usage::hit(if accepted { Key::Commit } else { Key::Reject });
        if accepted && expanded {
            usage::hit(Key::Expanded)
        }
        accepted
    }
    // A single commit after the worker has drained, including the last partial frame.
    pub fn commit_press(&mut self, commit: impl FnOnce(&str, &str) -> bool) -> Option<String> {
        if self.mode != Mode::Push || self.blocked || self.lines.is_empty() {
            return None;
        }
        let raw = self.lines.join(" ");
        let (result, expanded) = self.press_output(&raw, true);
        if result.is_empty() {
            return None;
        }
        if !self.send(&result, expanded, commit) {
            self.multiline_failed = result.contains('\n');
            if self.multiline_failed && !expanded {
                self.recovery = Some(result);
            }
            self.blocked = true;
            return None;
        }
        Some(if expanded {
            format!("단축 문구 · {raw}")
        } else {
            result
        })
    }
    pub fn deliver(
        &mut self,
        raw: String,
        commit: impl FnOnce(&str, &str) -> bool,
    ) -> Option<String> {
        if matches!(self.mode, Mode::Push | Mode::Ask | Mode::Draft) {
            self.lines.push(raw);
            return None;
        }
        let live = self.mode == Mode::Live;
        let polished = if live && !self.formatting.raw {
            text::polish(&raw)
        } else {
            raw.clone()
        };
        let expanded = if live && !self.formatting.raw {
            self.snippets.expand(&raw)
        } else {
            None
        };
        if live
            && !self.formatting.raw
            && expanded.is_none()
            && !self.blocked
            && !self.last.is_empty()
        {
            let together = format!("{} {}", self.last, polished);
            if text::restate(&together) != together {
                if let Some(prev) = self.lines.last_mut() {
                    *prev = text::join(prev, &raw)
                }
                self.blocked = true;
                return Some(text::restate(&together));
            }
        }
        let s = self.render_input(&raw, &polished, expanded, true);
        if live {
            self.lines.push(raw.clone());
        }
        if !self.blocked && !s.is_empty() {
            let output = if !live {
                format!("{s} ")
            } else if self.last.is_empty() {
                s.clone()
            } else {
                format!(" {s}")
            };
            if self.send(&output, expanded.is_some(), commit) {
                self.last = if expanded.is_some() {
                    raw.clone()
                } else {
                    s.clone()
                }
            } else {
                self.multiline_failed = output.contains('\n');
                self.blocked = true;
            }
        }
        if !live && self.blocked {
            self.lines.push(raw.clone())
        }
        Some(if expanded.is_some() {
            format!("단축 문구 · {raw}")
        } else {
            s
        })
    }
}
pub fn clean(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c|!c.is_control()&&!matches!(c,'\u{200b}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn live() -> Transcript {
        Transcript::new(Mode::Live, "focus".into(), false, vec![])
    }
    #[test]
    fn tap_discards_target_and_never_commits_or_expands() {
        let mut t = Transcript::new(Mode::Push, "original".into(), false, vec![]);
        t.snippets.entries.push(crate::snippets::Snippet {
            trigger: "테스트".into(),
            body: "개인 내용".into(),
        });
        t.switch_to_question();
        assert!(t.context.is_empty());
        assert!(t.snippets.entries.is_empty());
        for part in ["테스트", "질문"] {
            assert!(
                t.deliver(part.to_owned(), |_, _| panic!("question reached Fcitx"))
                    .is_none()
            );
        }
        assert_eq!(t.preview_text("입니다"), "테스트 질문 입니다");
        assert!(
            t.commit_press(|_, _| panic!("question committed"))
                .is_none()
        );
    }
    #[test]
    fn question_keeps_pauses_and_formats_the_preview_before_sending() {
        let mut t = Transcript::new(
            Mode::Push,
            "original".into(),
            false,
            text::rules("PTS => TTS").unwrap(),
        );
        t.switch_to_question();
        for (i, raw) in [
            "어 첫째, PTS 확인.",
            "둘째, 월요일.",
            "아니 화요일에 2.5%는 빼지 마.",
        ]
        .iter()
        .enumerate()
        {
            let n = i as u64 + 1;
            t.order.spoken = n;
            t.order.ended = n;
            let part = t.segment(n, "silence", raw.to_string()).unwrap();
            t.deliver(part, |_, _| panic!());
            assert_eq!(t.settle(n, 47), None);
        }
        let question = t.preview_text("");
        assert_eq!(
            text::question_list(&question, None),
            "• TTS 확인.\n• 화요일에 2.5%는 빼지 마."
        );
        assert_eq!(text::question_list(&question, Some(false)), question);
        assert_eq!(
            text::question_list("기온은? 비 와?", Some(true)),
            "• 기온은?\n• 비 와?"
        );
        assert_eq!(text::question_list("첫째 A 셋째 B", None), "첫째 A 셋째 B");
        assert_eq!(text::question_list("", Some(true)), "");
    }
    #[test]
    fn press_waits_for_release_and_polishes_across_pauses() {
        let mut t = Transcript::new(
            Mode::Push,
            "focus".into(),
            false,
            text::rules("PTS => TTS").unwrap(),
        );
        for raw in ["음, 이거 이거 PTS로.", "월요일.", "아니 화요일에 확인해."] {
            t.deliver(raw.into(), |_, _| panic!("premature commit"));
        }
        let mut output = String::new();
        t.commit_press(|ctx, s| {
            assert_eq!(ctx, "focus");
            output.push_str(s);
            true
        });
        assert_eq!(output, "이거 TTS로 화요일에 확인해");
        assert_eq!(t.lines.len(), 3);
        t.blocked = true;
        t.commit_press(|_, _| panic!("blocked"));
    }
    #[test]
    fn snippets_only_expand_complete_commits() {
        use crate::snippets::Snippet;
        let mut t = live();
        t.snippets.entries.push(Snippet {
            trigger: "리뷰 양식".into(),
            body: "PTS.\n확인해.".into(),
        });
        t.rules = text::rules("PTS => TTS").unwrap();
        let mut sent = String::new();
        let caption = t
            .deliver("리뷰 양식.".into(), |_, s| {
                sent = s.into();
                true
            })
            .unwrap();
        assert_eq!(sent, "PTS.\n확인해.");
        assert!(!caption.contains("PTS"));
        t.deliver("리뷰 양식 확인해".into(), |_, s| {
            assert_eq!(s, " 리뷰 양식 확인해");
            true
        });
        let mut push = Transcript::new(Mode::Push, "focus".into(), false, vec![]);
        push.snippets = t.snippets;
        push.deliver("리뷰 양식.".into(), |_, _| panic!());
        push.commit_press(|_, s| {
            assert_eq!(s, sent);
            false
        });
        assert!(push.blocked && push.multiline_failed);
        push.commit_press(|_, _| panic!());
    }
    #[test]
    fn ordering() {
        let mut o = Order::default();
        let s = json!({"kind":"speech","utterance":1});
        o.accept(&s).unwrap();
        assert!(o.accept(&s).is_err());
        assert!(o.preview(1, 10));
        assert!(!o.preview(1, 5));
        let mut e =
            json!({"kind":"endpoint","utterance":1,"start":0,"end":10000,"end_reason":"silence"});
        o.accept(&e).unwrap();
        assert!(!o.preview(1, 20));
        e["kind"] = json!("final");
        e["text"] = json!("한 번.");
        o.accept(&e).unwrap();
        assert!(o.accept(&e).is_err());
        assert!(o.complete());
    }
    #[test]
    fn hold_and_commit_once() {
        let mut t = live();
        assert_eq!(t.segment(1, "silence", "회의는 월요일.".into()), None);
        let combined = t
            .segment(2, "finish", "아니 화요일로 잡아 줘.".into())
            .unwrap();
        t.deliver(combined, |_, s| {
            assert_eq!(s, "회의는 화요일로 잡아 줘");
            true
        });
        t.deliver(
            "버전 v2.3.1. 값은 3.14. 괜찮아? 네! 음...".into(),
            |_, s| {
                assert_eq!(s, " 버전 v2.3.1 값은 3.14 괜찮아? 네! 음...");
                true
            },
        );
        t.deliver("실패".into(), |_, _| false);
        assert!(t.blocked);
        t.deliver("다음 문장".into(), |_, _| panic!("no retry"));
    }
    #[test]
    fn settle_once() {
        let mut t = live();
        t.order.spoken = 1;
        t.order.ended = 1;
        t.segment(1, "pause", "이거 확인하고".into());
        assert!(t.settle(1, 23).is_none());
        assert!(t.settle(1, 47).is_some());
        assert!(t.settle(1, 47).is_none());
    }
    #[test]
    fn limit_never_types() {
        let mut t = live();
        let s = t.segment(1, "limit", "미완성".into()).unwrap();
        t.deliver(s, |_, _| panic!("unsafe"));
        assert!(t.blocked);
    }
}

#[cfg(test)]
mod formatting_tests {
    use super::*;
    fn press(parts: &[&str]) -> Transcript {
        let mut t = Transcript::new(
            Mode::Push,
            "focus".into(),
            false,
            text::rules("PTS => TTS").unwrap(),
        );
        for s in parts {
            t.deliver(s.to_string(), |_, _| panic!("early commit"));
        }
        t
    }
    #[test]
    fn one_commit_after_polish_and_spelling() {
        let mut t = press(&["어 첫째 PTS 확인.", "둘째 버전 2.5."]);
        assert_eq!(t.preview_text(""), "1. TTS 확인\n2. 버전 2.5");
        let expected = "1. TTS 확인\n2. 버전 2.5";
        let result = t.commit_press(|ctx, s| {
            assert_eq!(ctx, "focus");
            assert_eq!(s, expected);
            true
        });
        assert_eq!(result.as_deref(), Some(expected));
        assert!(t.recovery.is_none());
    }
    #[test]
    fn rejection_preserves_original_and_exact_output_without_retry() {
        let mut t = press(&["불렛 목록 시작 PTS", "다음 항목 배포 목록 끝"]);
        let raw = t.lines.clone();
        assert!(t.commit_press(|_, _| false).is_none());
        assert!(t.multiline_failed && t.blocked);
        assert_eq!(t.lines, raw);
        assert_eq!(t.recovery.as_deref(), Some("- TTS\n- 배포"));
        assert!(t.commit_press(|_, _| panic!("retry")).is_none());
        let mut plain = press(&["일반 문장"]);
        plain.commit_press(|_, _| false);
        assert!(plain.recovery.is_none());
    }
    #[test]
    fn raw_periods_and_snippets() {
        let s = "어 첫째 PTS. 둘째 테스트.";
        let mut t = press(&[s]);
        t.formatting.periods = true;
        assert_eq!(t.commit_press(|_, _| true).unwrap(), "1. TTS.\n2. 테스트.");
        t.snippets.entries.push(crate::snippets::Snippet {
            trigger: s.into(),
            body: "첫째 가 둘째 나.\n고정".into(),
        });
        t.formatting.raw = true;
        assert_eq!(t.commit_press(|_, _| true).unwrap(), s);
        t.formatting.raw = false;
        t.commit_press(|_, result| {
            assert_eq!(result, "첫째 가 둘째 나.\n고정");
            false
        });
        assert!(t.recovery.is_none());
    }
    #[test]
    fn live_quick_draft_and_blocked_never_auto_commit_lists() {
        for mode in [Mode::Live, Mode::Quick, Mode::Draft] {
            let mut t = Transcript::new(mode, String::new(), false, vec![]);
            let s = "첫째 A 둘째 B";
            let result = t.deliver(s.into(), |_, v| {
                assert!(mode != Mode::Draft);
                assert_eq!(v.trim(), s);
                true
            });
            if mode == Mode::Draft {
                assert!(result.is_none());
            } else {
                assert_eq!(result.unwrap(), s);
            }
        }
        let mut t = press(&["첫째 A 둘째 B"]);
        t.blocked = true;
        assert!(t.commit_press(|_, _| panic!("unsafe commit")).is_none());
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    #[test]
    fn current_tail_and_frozen_segments_match_commit() {
        for (prefix, tail, expected) in [
            ("", "어 첫째 PTS 확인 둘째 배포.", "1. TTS 확인\n2. 배포"),
            ("어 첫째 PTS 확인.", "둘째 배포.", "1. TTS 확인\n2. 배포"),
            ("불렛 목록 시작 A", "다음 항목 B 목록 끝", "- A\n- B"),
            (
                "체크리스트 시작 A 다음 항목",
                "B 목록 끝",
                "- [ ] A\n- [ ] B",
            ),
            ("월요일", "아니 화요일에.", "화요일에"),
            ("안녕 줄바꿈 오늘", "새 문단 내일", "안녕\n오늘\n\n내일"),
        ] {
            let mut t = Transcript::new(
                Mode::Push,
                "ctx".into(),
                false,
                text::rules("PTS => TTS").unwrap(),
            );
            t.formatting.breaks = true;
            if !prefix.is_empty() {
                t.lines.push(prefix.into());
            }
            let before = t.lines.clone();
            assert_eq!(t.preview_text(tail), expected);
            assert_eq!(t.lines, before);
            t.deliver(tail.into(), |_, _| panic!());
            assert_eq!(t.preview_text(""), expected);
            assert_eq!(
                t.commit_press(|_, text| text == expected).as_deref(),
                Some(expected)
            );
        }
    }
    #[test]
    fn revision_replaces_tentative_text_without_exposing_snippets() {
        let mut t = Transcript::new(Mode::Push, String::new(), false, vec![]);
        assert_eq!(t.preview_text("첫째 A 둘째 B"), "1. A\n2. B");
        assert_eq!(t.preview_text("첫째 아이 둘째 아이"), "첫째 아이 둘째 아이");
        assert_eq!(t.preview_text("불렛 목록 시작 A"), "불렛 목록 시작 A");
        t.snippets.entries.push(crate::snippets::Snippet {
            trigger: "리뷰 양식".into(),
            body: "숨긴 문구".into(),
        });
        assert_eq!(t.preview_text("리뷰 양식"), "단축 문구 · 리뷰 양식");
        t.formatting.periods = true;
        assert_eq!(t.preview_text("첫째 A. 둘째 B."), "1. A.\n2. B.");
        t.formatting.raw = true;
        assert_eq!(t.preview_text("어 첫째 A. 둘째 B."), "어 첫째 A. 둘째 B.");
        assert_eq!(t.preview_text("리뷰 양식"), "리뷰 양식");
    }
}

#[cfg(test)]
#[test]
#[ignore = "release timing, run alone with STT_NO_USAGE=1"]
fn press_latency_sample() {
    use std::{hint::black_box, time::Instant};
    let mut t = Transcript::new(Mode::Push, "focus".into(), false, vec![]);
    t.formatting.raw = false;
    t.snippets.entries.clear();
    for s in [
        "오늘 오후 회의를 세 시로 변경해 줘.",
        "선택적일 필요 없고 그냥 계속 비서 비서가 얘기하는 것처럼 얘기하면 될 것 같아요",
        "음, 이거 이거 회의는 월요일 아니 화요일로 잡아줘.",
        "할 일 첫째 로그인 수정 둘째 테스트 작성 셋째 배포 확인",
    ] {
        t.lines = vec![s.into()];
        let mut samples = vec![];
        for i in 0..10200 {
            let start = Instant::now();
            let result = t
                .commit_press(|_, v| {
                    black_box(v);
                    true
                })
                .unwrap();
            let ns = start.elapsed().as_nanos();
            black_box(result);
            if i >= 200 {
                samples.push(ns);
            }
        }
        samples.sort_unstable();
        println!(
            "press_ns {} {} {}",
            samples[5000], samples[9500], samples[9900]
        );
    }
}

#[cfg(test)]
#[test]
fn restart_preview_matches_commit() {
    for raw in [false, true] {
        let mut t = Transcript::new(Mode::Push, "focus".into(), false, vec![]);
        t.formatting.raw = raw;
        t.snippets.entries.clear();
        t.lines.push("그냥 비서".into());
        let preview = t.preview_text("비서가 얘기해 줘");
        assert_eq!(
            preview,
            if raw {
                "그냥 비서 비서가 얘기해 줘"
            } else {
                "그냥 비서가 얘기해 줘"
            }
        );
        t.lines.push("비서가 얘기해 줘".into());
        assert_eq!(t.commit_press(|_, s| s == preview), Some(preview));
    }
}
