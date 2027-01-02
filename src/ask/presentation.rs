//! A full conversation surface routes local controls before free-form follow-ups.
use super::{HUB, Panel, Phase, reading, speech, threads};
use gpui::{Context, Window, point, px};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Voice {
    pub paused: bool,
    pub label: &'static str,
    pub voiced: bool,
    pub partial: String,
    pub queued: usize,
    pub latest: String,
    pub narration: String,
    pub receipts: Vec<(String, String)>,
    pub receipt: Option<usize>,
    pub held: Option<(String, u64)>,
    pub unread: Option<u64>,
}
use crate::presentation::followup as question;
impl Panel {
    pub fn resume_held(&mut self, cx: &mut Context<Self>) {
        if let Some((id, key)) = self.voice.held.take() {
            self.reopen(id, key, true, cx);
        }
    }
    pub fn acknowledge(&mut self, cx: &mut Context<Self>) {
        if self.voice.receipt.is_none()
            && let Some(key) = self.voice.unread
            && crate::archive::journal(serde_json::json!(["read", key])) == true
        {
            HUB.with_borrow_mut(|h| h.current().ledger.unread.retain(|r| r.0 != key));
            self.voice.unread = None;
            self.mic_state("답변 확인됨", cx);
            cx.notify();
        }
    }
    pub fn show_receipt(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if index.is_some_and(|i| i >= self.voice.receipts.len()) {
            return;
        }
        self.voice.receipt = index;
        self.measure = true;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }
    pub fn presenting(&self) -> bool {
        !self.closing() && matches!(self.phase, Phase::Working | Phase::Answer | Phase::Failed)
    }
    pub fn hands_free(&self) -> bool {
        self.presenting() && !self.voice.paused
    }
    pub fn mic_state(&mut self, label: &'static str, cx: &mut Context<Self>) {
        if self.voice.label != label || !self.voice.partial.is_empty() {
            self.voice.partial.clear();
            self.voice.label = label;
            cx.notify();
        }
    }
    pub fn present(&mut self, v: &Value, w: &mut Window, cx: &mut Context<Self>) {
        if !self.hands_free() {
            return;
        }
        match v["kind"].as_str().unwrap_or_default() {
            "listening" => self.mic_state("바로 말씀하세요", cx),
            "level" => {
                if let Some(rms) = v["rms"].as_f64() {
                    self.meter(rms as f32, cx)
                }
            }
            "speech" => {
                self.voice.voiced = speech::busy();
                self.mic_state("듣고 있어요", cx)
            }
            "preview" => {
                let text = crate::dictation::clean(v["text"].as_str().unwrap_or_default());
                if !crate::text::warning(&text) {
                    self.voice.partial = text
                        .chars()
                        .rev()
                        .take(16)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    cx.notify();
                }
            }
            "endpoint" => self.mic_state("인식 중", cx),
            "error" => match v["code"].as_str() {
                Some("locked") => self.dismiss(w, cx),
                Some("yielded") => self.mic_state("마이크 양보 중", cx),
                _ => {
                    self.voice.paused = true;
                    self.mic_state("마이크 꺼짐", cx)
                }
            },
            "final" => {
                self.mic_state("바로 말씀하세요", cx);
                let text = crate::dictation::clean(v["text"].as_str().unwrap_or_default());
                let cmd = text
                    .trim_end_matches(['.', '!', '?', '。'])
                    .replace(' ', "");
                if cmd.is_empty() {
                    return;
                }
                if self.phase == Phase::Answer
                    && !HUB.with_borrow(|h| h.picker.is_some())
                    && let Some(dir) = reading::direction(&cmd)
                {
                    if self.scroll.max_offset().y <= px(0.) {
                        self.mic_state("전체가 보입니다", cx);
                    } else {
                        self.turn_page(dir, cx);
                    }
                    return;
                }
                if self.reader.is_some()
                    && !matches!(
                        cmd.as_str(),
                        "잠깐듣지마" | "듣기중지" | "닫기" | "창닫기" | "다음페이지" | "이전페이지"
                    )
                    && !matches!(v["control"].as_str(), Some("close" | "pause"))
                {
                    if !self.voice.voiced
                        || !self.voice.narration.replace(' ', "").contains(&cmd)
                        || super::piece_number(&cmd)
                        || matches!(cmd.as_str(), "정지" | "분석" | "반복" | "다음")
                    {
                        let action = match v["control"].as_str() {
                            Some("repeat") => "반복",
                            Some("stop") => "정지",
                            _ => text.as_str(),
                        };
                        if action.chars().any(|c| ('가'..='힣').contains(&c)) {
                            self.reader_command(action, cx);
                        }
                    }
                    return;
                }
                if self.voice.voiced
                    && (self.answer.replace(' ', "").contains(&cmd)
                        || self.voice.narration.replace(' ', "").contains(&cmd))
                    && !matches!(cmd.as_str(), "정지" | "멈춰" | "잠깐듣지마")
                {
                    return;
                }
                match v["control"].as_str() {
                    Some("pause") => {
                        self.voice.paused = true;
                        self.mic_state("듣기 중지", cx);
                        return;
                    }
                    Some("stop") => {
                        speech::cancel();
                        return;
                    }
                    Some("repeat") => {
                        let summary = if let Some(i) = self.voice.receipt {
                            self.voice.receipts[i].1.chars().take(220).collect()
                        } else if !self.voice.narration.is_empty() {
                            self.voice.narration.clone()
                        } else {
                            speech::split(&self.answer).1
                        };
                        speech::speak(summary, false);
                        return;
                    }
                    Some("close") => {
                        self.dismiss(w, cx);
                        return;
                    }
                    _ => {}
                }
                if super::badge::Summary::navigate(&cmd) {
                    return;
                }
                if cmd == "대기요청이어서실행" {
                    self.resume_held(cx);
                    return;
                }
                if matches!(cmd.as_str(), "답변확인" | "답변확인했어" | "읽음처리") {
                    self.acknowledge(cx);
                    return;
                }
                let picker = HUB.with_borrow(|h| h.picker.is_some());
                if let Some(n) = cmd
                    .strip_suffix("번답변")
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1))
                {
                    self.show_receipt(Some(n), cx);
                    return;
                }
                if let Some(label) = cmd.strip_suffix("체크")
                    && let Some(ui) = &mut self.surface
                    && ui.toggle_label(label)
                {
                    cx.notify();
                    return;
                }
                if matches!(
                    cmd.as_str(),
                    "이전답변"
                        | "직전답변"
                        | "다음답변"
                        | "현재작업"
                        | "활동내역"
                        | "작업내역보여줘"
                        | "원문보기"
                        | "카드보기"
                        | "다음페이지"
                        | "이전페이지"
                ) {
                    speech::cancel();
                }
                match cmd.as_str() {
                    "이전답변" | "직전답변" | "이전답변보여줘" => {
                        let len = self.voice.receipts.len();
                        let end = self.voice.receipt.unwrap_or_else(|| {
                            len.saturating_sub(usize::from(self.phase == Phase::Answer))
                        });
                        self.show_receipt(end.checked_sub(1), cx)
                    }
                    "다음답변" => {
                        if let Some(i) = self.voice.receipt {
                            self.show_receipt(
                                (i + 1 < self.voice.receipts.len()).then_some(i + 1),
                                cx,
                            )
                        }
                    }
                    "현재작업" | "현재답변" | "현재작업으로" => {
                        self.show_receipt(None, cx)
                    }
                    "현재상태" | "진행상황" | "상태알려줘" | "진행상황알려줘" =>
                    {
                        let msg = if self.phase == Phase::Working {
                            format!(
                                "{}. 추가 요청 {}건 대기 중입니다. 마지막 활동은 {}초 전입니다.",
                                self.progress.status(),
                                self.voice.queued,
                                self.progress.since()
                            )
                        } else {
                            "응답 처리가 끝났습니다.".to_owned()
                        };
                        speech::speak(msg, false);
                    }
                    "활동내역"
                    | "작업내역보여줘"
                    | "활동내역보여줘"
                    | "답변으로"
                    | "답변으로돌아가" => {
                        self.progress.expanded = !cmd.starts_with("답변");
                        self.scroll.set_offset(point(px(0.), px(0.)));
                        self.measure = true
                    }
                    "원문보기" | "카드보기" => {
                        if let Some(ui) = &mut self.surface {
                            ui.raw = cmd == "원문보기";
                            self.measure = true;
                            self.scroll.set_offset(point(px(0.), px(0.)))
                        }
                    }
                    "다음페이지" | "이전페이지" | "다음쪽" | "이전쪽" if !picker => {
                        reading::page(&self.scroll, if cmd.starts_with("다음") { 1. } else { -1. });
                    }
                    _ => {
                        let input = if picker
                            && (threads::selection(&text).is_some()
                                || matches!(cmd.as_str(), "취소" | "다음페이지" | "이전페이지"))
                        {
                            Some(text.as_str())
                        } else {
                            question(&text, self.voice.voiced || speech::busy())
                        };
                        let Some(q) = input else {
                            self.mic_state("다시 말씀해 주세요", cx);
                            return;
                        };
                        speech::cancel();
                        self.listen(cx);
                        self.confirm(cx);
                        self.complete(q.to_owned(), cx);
                    }
                }
                cx.notify()
            }
            _ => {}
        }
    }
}
