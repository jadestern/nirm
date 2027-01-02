//! A tap opens a local question preview. No text is sent by the dictation path.
mod a2ui;
mod activity;
mod agent;
mod badge;
pub(crate) use badge::Badge;
mod codex;
mod garden;
mod inline;
mod models;
mod motion;
mod presentation;
mod progress;
mod provider;
mod reading;
mod recovery;
pub use recovery::restore;
mod screen;
mod selection;
pub(crate) mod speech;
mod threads;
mod tutor;
pub use tutor::trigger as reader_trigger;
mod weather;
use agent::Update;
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};
use progress::Progress;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use threads::{HUB, Route};
pub use threads::{forget, poll, prepare_question, reset, resume};

use crate::{
    curves::*,
    ink::{self, Ink, MINT, MUTED},
};
#[derive(PartialEq, Copy, Clone)]
enum Phase {
    Listening,
    Finishing,
    Preview,
    Working,
    Approval,
    Answer,
    Failed,
}

pub struct Panel {
    departure: ink::Departure,
    opened: Instant,
    meter: ink::Meter,
    voice: presentation::Voice,
    height: ink::Extent,
    width: ink::Extent,
    region: Vec<Bounds<Pixels>>,
    measure: bool,
    previous: Option<reading::Previous>,
    reduced: bool,
    shown: Phase,
    composing: Option<Instant>,
    changed: Instant,
    focus: FocusHandle,
    phase: Phase,
    draft: String,
    selection: selection::Selection,
    reader: Option<tutor::Reader>,
    handed_off: bool,
    prompt: String,
    bullets: Option<bool>,
    scroll: ScrollHandle,
    glide: Option<Task<()>>,
    question: String,
    inline: Option<inline::Inline>,
    surface: Option<a2ui::Surface>,
    answer: String,
    bound: Option<String>,
    progress: Progress,
    clock: Option<Task<()>>,
    approval: Option<mpsc::Sender<bool>>,
    updated: Instant,
}

impl Panel {
    pub fn open(cx: &mut App) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let screen = cx
            .primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| d.bounds().size)
            .unwrap_or(size(px(1024.), px(768.)));
        let bounds = Bounds::centered(None, reading::envelope(screen), cx);
        let kind = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            WindowKind::LayerShell(LayerShellOptions {
                namespace: "nirm-ask".into(),
                anchor: Anchor::BOTTOM,
                margin: Some((px(0.), px(0.), px(ink::BOTTOM - ink::TRAVEL), px(0.))),
                // OnDemand makes niri report no focused window. Retain the source
                // app's selection and keep the normal window privacy checks.
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            })
        } else {
            WindowKind::Normal
        };
        cx.open_window(
            WindowOptions {
                kind,
                titlebar: None,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |w, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    w.focus(&focus, cx);
                    Self {
                        departure: Default::default(),
                        opened: Instant::now(),
                        focus,
                        phase: Phase::Listening,
                        meter: Default::default(),
                        voice: Default::default(),
                        height: ink::Extent::new(142.),
                        width: ink::Extent::new(ink::WIDTH),
                        region: vec![],
                        measure: true,
                        previous: None,
                        reduced: ink::reduced(),
                        shown: Phase::Listening,
                        composing: None,
                        changed: Instant::now(),
                        draft: String::new(),
                        selection: Default::default(),
                        reader: None,
                        handed_off: false,
                        prompt: String::new(),
                        bullets: None,
                        scroll: ScrollHandle::new(),
                        glide: None,
                        question: String::new(),
                        inline: None,
                        surface: None,
                        answer: String::new(),
                        bound: None,
                        progress: Progress::default(),
                        clock: None,
                        approval: None,
                        updated: Instant::now(),
                    }
                })
            },
        )
    }
    pub fn reading_active(&self) -> bool {
        self.reader.is_some()
    }
    pub fn closing(&self) -> bool {
        self.departure.active()
    }
    pub fn dismiss(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        speech::cancel();
        self.glide = None;
        self.reader = None;
        threads::discard_standby();
        HUB.with_borrow_mut(|h| {
            h.recent = None;
            h.listen = false;
            h.picker = None;
            h.garden = Default::default();
            h.end_guide();
            h.target = None;
        });
        self.bound = None;
        self.clock = None;
        self.approval = None;
        win.blur(cx);
        self.departure.begin(self.reduced, win, cx);
    }
    pub fn meter(&mut self, rms: f32, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        if !self.reduced
            && (self.phase == Phase::Listening || self.hands_free())
            && self.meter.set(rms)
        {
            cx.notify()
        }
    }
    pub fn expired(&self) -> bool {
        self.handed_off
            || self.closing()
            || !matches!(
                self.phase,
                Phase::Listening
                    | Phase::Finishing
                    | Phase::Working
                    | Phase::Answer
                    | Phase::Failed
            ) && self.updated.elapsed() >= Duration::from_secs(300)
    }
    fn listen(&mut self, cx: &mut Context<Self>) {
        self.glide = None;
        self.reader = None;
        HUB.with_borrow_mut(|h| {
            h.recent = None;
            h.listen = false;
            h.end_guide();
        });
        self.bound = None;
        self.approval = None;
        self.voice.receipt = None;
        self.voice.held = None;
        self.voice.unread = None;
        self.voice.receipts.clear();
        self.voice.narration.clear();
        self.previous = if self.phase == Phase::Answer {
            Some(reading::Previous::take(self))
        } else {
            None
        };
        self.progress = Progress::default();
        self.selection.clear();
        self.draft.clear();
        self.prompt.clear();
        self.bullets = None;
        self.question.clear();
        self.inline = None;
        self.surface = None;
        self.answer.clear();
        self.phase = Phase::Listening;
        self.updated = Instant::now();
        cx.notify()
    }
    fn format(&mut self, cx: &mut Context<Self>) {
        self.question = crate::text::question_list(&self.draft, self.bullets);
        self.updated = Instant::now();
        self.scroll.scroll_to_bottom();
        cx.notify()
    }
    pub fn update_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        if self.phase == Phase::Listening {
            threads::preview(&text);
            self.draft = text;
            self.format(cx);
        }
    }
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        if self.phase == Phase::Listening {
            HUB.with_borrow_mut(|h| h.prepare_list(&self.question));
            self.phase = Phase::Finishing;
            cx.notify();
        }
    }
    pub fn confirmed(&self) -> bool {
        !self.closing() && self.phase == Phase::Finishing
    }
    // Only an explicit confirmation may send the drained transcript.
    pub fn complete(&mut self, text: String, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        self.prompt.clear();
        let confirmed = self.confirmed();
        self.draft = text;
        self.format(cx);
        self.phase = Phase::Preview;
        if confirmed {
            self.submit(cx);
        }
    }
    pub fn tap(&mut self, cx: &mut Context<Self>) -> bool {
        match self.phase {
            Phase::Preview => {
                self.submit(cx);
                true
            }
            Phase::Finishing => true,
            _ => {
                self.listen(cx);
                false
            }
        }
    }
    fn try_shortcut(&mut self, cx: &mut Context<Self>) -> bool {
        if self.selection.omitted || self.handed_off {
            return false;
        }
        let source = if self.selection.clipboard {
            b'C'
        } else if !self.selection.text.is_empty() {
            b'S'
        } else {
            b'1'
        };
        if reader_trigger(&self.question)
            || (self.question.trim_end_matches(['.', '!', '?']).trim() == "분석"
                && !self.selection.text.is_empty())
        {
            self.start_reader(if self.selection.clipboard { b'C' } else { b'S' }, cx);
            return true;
        }
        if !crate::snippets::panel_action(&self.question, source) {
            return false;
        }
        self.selection.clear();
        self.handed_off = true;
        self.voice.paused = true;
        self.apply(Update::Answer("단축 문구로 전달했습니다.".into()), cx);
        true
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        if self.phase != Phase::Preview || self.question.trim().is_empty() {
            return;
        }
        if self.question.contains("선택 제외") || self.question.contains("선택한 텍스트 제외")
        {
            self.selection.omit();
            self.question = self
                .question
                .replace("선택한 텍스트 제외", "")
                .replace("선택 제외", "")
                .trim_matches([' ', '.', ','])
                .to_owned();
            if self.question.is_empty() {
                self.apply(Update::Answer("선택 내용을 제외했습니다.".into()), cx);
                return;
            }
        }
        if self.await_input(cx) {
            return;
        }
        if self.try_shortcut(cx) {
            return;
        }
        if let Some(last) = self.previous.take()
            && !HUB.with_borrow(|h| h.picker.is_some())
        {
            let cmd = self
                .question
                .trim_end_matches(['.', '!', '?'])
                .replace(' ', "");
            if matches!(
                cmd.as_str(),
                "작업내역보여줘" | "활동내역보여줘" | "답변으로돌아가"
            ) {
                last.restore(self, 0.);
                self.progress.expanded = cmd != "답변으로돌아가";
                self.scroll.set_offset(point(px(0.), px(0.)));
                self.measure = true;
                cx.notify();
                return;
            }
            if let Some(dir) = reading::direction(&self.question) {
                last.restore(self, dir);
                cx.notify();
                return;
            }
        }
        let route = HUB.with_borrow_mut(|h| h.route(&self.question));
        match route {
            Route::Message(msg) => {
                self.apply(Update::Answer(msg), cx);
                return;
            }
            Route::Guide => {
                self.bound = Some(HUB.with_borrow(|h| h.active.clone()));
                self.apply(Update::Answer("선택한 창을 확인하고 있어요.".into()), cx);
                return;
            }
            Route::Show => {}
            Route::Pass | Route::Send(_) | Route::Corrected(_) => {
                let prior = match route {
                    Route::Send(q) => {
                        self.question = q;
                        None
                    }
                    Route::Corrected(previous) => Some(previous),
                    _ => None,
                };
                if !HUB.with_borrow_mut(|h| {
                    h.touch();
                    h.current()
                        .submit_with_prior(self.selection.attach(&self.question), prior)
                }) {
                    self.apply(Update::Failed, cx);
                    return;
                }
            }
        }
        self.bound = Some(HUB.with_borrow(|h| h.active.clone()));
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.refresh(cx);
    }
    pub fn reopen(&mut self, id: String, key: u64, run: bool, cx: &mut Context<Self>) {
        let selected = HUB.with_borrow_mut(|h| {
            let c = h.chats.iter_mut().find(|c| c.id == id)?;
            let mut answer = None;
            if run {
                if !c.restart_queue(key) {
                    return None;
                }
            } else if key==0 && let Some((first,_,_))=c.ledger.held.front(){
                self.voice.held=Some((id.clone(),*first));
                let list=c.ledger.held.iter().enumerate().map(|(i,(_,q,_))|format!("{} · {}",i+1,q)).collect::<Vec<_>>().join("\n");
                answer=Some((format!("대기 요청 {}건",c.ledger.held.len()),format!("실행을 시작하지 않은 요청입니다. 앞선 작업의 결과를 확인한 뒤 이어서 실행하세요.\n\n{list}")));
            } else if key != 0 {
                let i = c.ledger.unread.iter().position(|r| r.0 == key)?;
                let (_, q, a) = c.ledger.unread[i].clone();
                answer = Some((q, a));
            }
            h.switch(id.clone());
            h.touch();
            Some(answer)
        });
        match selected {
            None => self.apply(
                Update::Answer("작업 상태가 바뀌었습니다. 트레이에서 다시 확인하세요.".into()),
                cx,
            ),
            Some(Some((q, a))) => {
                self.question = q;
                self.apply(Update::Answer(a), cx);
                self.voice.unread = (key != 0).then_some(key);
                // Only an explicitly opened answer consumes its own unread badge.
                if key != 0 {
                    self.acknowledge(cx);
                }
            }
            Some(None) => {
                self.bound = Some(id);
                self.refresh(cx);
            }
        }
    }
    pub fn tracking(&self) -> bool {
        self.bound.is_some() && !self.closing()
    }
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.tracking() {
            return;
        }
        HUB.with_borrow_mut(|h| {
            if self.bound.as_ref() != Some(&h.active) {
                return;
            }
            let c = h.current();
            self.question = c.question.clone();
            self.voice.queued = c.pending.len().saturating_sub(1);
            self.voice.latest = c.pending.back().cloned().unwrap_or_default();
            self.voice.narration = c.narration.clone();
            if c.receipts.len() != self.voice.receipts.len()
                || c.receipts.back().map(|r| &r.0) != self.voice.receipts.last().map(|r| &r.0)
            {
                self.voice.receipts = c
                    .receipts
                    .iter()
                    .map(|(q, a)| {
                        (
                            q.clone(),
                            a2ui::Surface::parse(a).map_or_else(|| a.clone(), |ui| ui.plain()),
                        )
                    })
                    .collect();
                self.voice.receipt = None;
            }
            self.progress = c.progress.clone();
            self.approval = None;
            if let Some((_, message, tx, _)) = &c.waiting {
                self.apply(Update::Approval(message.clone(), tx.clone()), cx);
            } else if c.pending.is_empty() && !(c.viewing && c.answer.is_empty()) {
                self.voice.unread = c
                    .ledger
                    .unread
                    .iter()
                    .rev()
                    .find(|(_, q, a)| q == &c.question && a == &c.answer)
                    .map(|r| r.0);
                self.apply(Update::Answer(c.answer.clone()), cx);
                self.prompt = c.offer.clone().unwrap_or_default();
            } else {
                self.phase = Phase::Working;
                self.updated = Instant::now();
                cx.notify();
            }
        });
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        self.updated = Instant::now();
        match update {
            Update::Turn(_) | Update::Usage(..) => {}
            Update::Progress(event) => {
                let first = self.progress.preview.is_empty();
                self.progress.apply(event);
                if first && !self.progress.preview.is_empty() {
                    self.scroll.set_offset(point(px(0.), px(0.)));
                }
            }
            Update::Approval(message, reply) => {
                self.phase = Phase::Approval;
                self.answer = message;
                self.approval = Some(reply);
                self.scroll.scroll_to_item(1);
            }
            Update::Answer(text) => {
                self.phase = Phase::Answer;
                self.surface = a2ui::Surface::parse(&text);
                self.inline = if self.surface.is_none() && !a2ui::pending(&text) {
                    inline::Inline::parse(&text)
                } else {
                    None
                };
                if self.surface.is_some() {
                    self.scroll.set_offset(point(px(0.), px(0.)));
                }
                self.answer = text;
                self.clock = None;
                self.progress.finish();
            }
            Update::Failed => {
                self.bound = None;
                self.clock = None;
                self.progress.finish();
                self.phase = Phase::Failed;
                self.answer =
                    "작업 완료를 확인하지 못했습니다. 다시 요청하기 전에 실행 결과를 확인하세요."
                        .into();
            }
        }
        cx.notify();
    }
    fn decide(&mut self, accept: bool, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        if self.approval.take().is_some() {
            self.inline = None;
            self.surface = None;
            self.answer.clear();
            self.phase = Phase::Working;
            HUB.with_borrow_mut(|h| {
                if self.bound.as_ref() == Some(&h.active) {
                    h.current().decide(accept)
                }
            });
            cx.notify();
        }
    }
}
impl Render for Panel {
    fn render(&mut self, win: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = HUB.with_borrow(|h| {
            h.chats
                .iter()
                .find(|c| c.id == h.active)
                .map_or("Codex", threads::Chat::name)
        });
        let (status, hint) = match self.phase {
            Phase::Listening => ("질문 듣는 중", "오른쪽 Ctrl 짧게 · 완료 후 전송"),
            Phase::Finishing => ("질문 정리 중", "마지막 문장을 확인하고 있어요"),
            Phase::Preview => ("질문 확인", "오른쪽 Ctrl 짧게 · 전송"),
            Phase::Working => (self.progress.status(), name),
            Phase::Approval => ("승인 요청", "이번 요청만 허용할까요?"),
            Phase::Answer => ("답변", "오른쪽 Ctrl 짧게 · 추가 질문"),
            Phase::Failed => ("연결 확인", "오른쪽 Ctrl 짧게 · 새 질문"),
        };
        let suffix = if self.phase == Phase::Working && !status.ends_with("중") {
            " 중"
        } else {
            ""
        };
        let guide = HUB.with_borrow(|h| h.guide.as_ref().map(|g| g.label.clone()));
        let title = if self.reader.is_some() {
            "니름   ·   상변식 독해".into()
        } else if let Some(label) = &guide {
            format!("화면 안내 · {label}")
        } else {
            format!("니름 AI   ·   {status}{suffix}")
        };
        let working = self.phase == Phase::Working;
        let frame = Instant::now();
        let now = self.departure.freeze(frame);
        let intro = if self.reduced {
            1.
        } else {
            ink::sample(ENTER, now.duration_since(self.opened).as_secs_f32())
        };
        let opacity = intro * (1. - self.departure.progress(frame));
        let inset = (ink::TRAVEL * opacity).round();
        if self.shown != self.phase {
            self.measure = true;
            self.shown = self.phase;
            self.changed = now;
        }
        let age = now.duration_since(self.changed).as_secs_f32();
        let composing = working && a2ui::pending(speech::display(&self.progress.preview));
        if composing {
            self.composing.get_or_insert(now);
        } else {
            self.composing = None;
        }
        let busy = working || self.phase == Phase::Finishing;
        let view = win.viewport_size();
        let answer = matches!(self.phase, Phase::Answer | Phase::Failed | Phase::Approval);
        let dock = if guide.is_none() {
            badge::Summary::snapshot()
        } else {
            Default::default()
        };
        let count = dock.count();
        let side = count > 0 && view.width >= px(ink::WIDTH + badge::SIDE);
        let stacked = count > 0 && !side;
        let reserve = if side { badge::SIDE } else { 0. };
        let strip = if stacked { badge::STRIP } else { 0. };
        let available = f32::from(view.width) - reserve;
        let target_width = if guide.is_some() {
            460.
        } else if !answer {
            ink::WIDTH
        } else if self.progress.expanded || self.reader.is_some() {
            760.
        } else if let Some(ui) = &self.surface {
            ui.preferred_width()
        } else if self.answer.chars().count() > 130 {
            720.
        } else {
            ink::WIDTH
        };
        let width = self
            .width
            .target(target_width.min(available), now, self.reduced)
            .round()
            .min(available);
        let cap = (f32::from(view.height) - ink::TRAVEL - strip).max(1.);
        let measured = reading::content_height(&self.scroll);
        let desired = if guide.is_some() {
            (measured + ink::HEADER + ink::FOOTER + 18.).clamp(150., 232.)
        } else if answer || !self.prompt.is_empty() {
            (measured + ink::HEADER + ink::FOOTER + 22.).max(204.)
        } else if busy {
            (measured + 124.).clamp(240., 420.)
        } else if self.question.lines().count() > 2 || self.question.len() > 140 {
            264.
        } else {
            182.
        };
        let h = self
            .height
            .target(desired.min(cap), now, self.reduced)
            .round()
            .min(cap);
        let left = (view.width - px(width + reserve)) / 2.;
        let bottom = view.height - px(inset);
        let mut regions = vec![Bounds::new(
            point(left, bottom - px(h + strip)),
            size(px(width), px(h)),
        )];
        let dock_width = if side {
            badge::SIDE - 10.
        } else {
            dock.width().min(width)
        };
        if count > 0 {
            let dh = if side { 5. + 37. * count as f32 } else { 42. };
            let x = if side {
                left + px(width + 10.)
            } else {
                (view.width - px(dock_width)) / 2.
            };
            regions.push(Bounds::new(
                point(x, bottom - px(dh)),
                size(px(dock_width), px(dh)),
            ));
        }
        if !self.closing() && self.region != regions {
            win.set_input_region(Some(&regions));
            self.region = regions;
        }
        let paging = self.phase == Phase::Answer
            && measured + ink::HEADER + ink::FOOTER + 22. > cap
            && h >= cap
            && self.scroll.max_offset().y > px(0.);
        if std::mem::take(&mut self.measure)
            || (!self.reduced
                && (self.closing()
                    || busy
                    || age < 0.78
                    || self.surface.as_ref().is_some_and(|s| s.animating(now))
                    || self.height.moving(now)
                    || self.width.moving(now)
                    || self.meter.moving()))
        {
            win.request_animation_frame();
        }
        let enter = if self.reduced {
            1.
        } else {
            ink::sample(SETTLE, age)
        };
        let icon = if busy {
            ink::pulse(age, self.reduced)
        } else if self.phase == Phase::Listening {
            self.meter.wave(self.reduced)
        } else {
            ink::mark(
                matches!(self.phase, Phase::Failed | Phase::Approval),
                if self.reduced {
                    1.
                } else {
                    ink::sample(CHECK, age).clamp(0., 1.)
                },
            )
        };
        let showing_result = working || matches!(self.phase, Phase::Answer | Phase::Failed);
        let mut body = div()
            .id("nirm-answer")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .type_style(ink::ANSWER)
            .mx(px(ink::INSET))
            .mt(px(6. * (1. - enter)))
            .mb(px(12.))
            .opacity(0.75 + 0.25 * enter);
        let question = if self.question.is_empty() {
            "무엇이 궁금하세요?".to_owned()
        } else {
            self.question.clone()
        };
        if !self.prompt.is_empty() {
            body = body.child(
                div()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MUTED))
                    .child(self.prompt.clone()),
            );
        }
        if !self.selection.text.is_empty()
            && matches!(
                self.phase,
                Phase::Listening | Phase::Finishing | Phase::Preview
            )
        {
            let name = if self.selection.clipboard {
                "복사한 내용"
            } else {
                "선택한 텍스트"
            };
            let text = self
                .selection
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_2()
                    .px_2()
                    .py_1()
                    .rounded(px(8.))
                    .bg(rgb(ink::ACTION))
                    .type_style(ink::LABEL)
                    .child(div().text_color(rgb(MINT)).child(format!(
                        "{name} · {}자",
                        self.selection.text.chars().count()
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .child(text),
                    )
                    .child(
                        div()
                            .id("omit-selection")
                            .cursor_pointer()
                            .px_2()
                            .child("제외 ×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selection.omit();
                                cx.notify()
                            })),
                    ),
            );
        }
        let writing = working && !speech::display(&self.progress.preview).is_empty();
        if let Some(reader) = &mut self.reader {
            body = body.child(reader.view(self.reduced, win, cx));
        } else if showing_result {
            body = body.child(
                div()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(
                        question
                            .split("\n\n아래 JSON 문자열은 사용자가 지정한 자료다.")
                            .next()
                            .unwrap_or_default()
                            .replace('\n', "  "),
                    ),
            );
        } else {
            body = body.child(
                div()
                    .type_style(ink::QUESTION)
                    .text_color(rgb(if self.question.is_empty() {
                        MUTED
                    } else {
                        ink::TEXT
                    }))
                    .child(question),
            );
        }
        if working && (self.voice.queued > 0 || self.progress.since() >= 15) {
            body = body.child(
                div()
                    .mt_2()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "현재 작업 진행 중  ·  추가 요청 {}건 대기  ·  마지막 활동 {}초 전",
                        self.voice.queued,
                        self.progress.since()
                    )),
            );
        }
        if working && self.voice.queued > 0 {
            body = body.child(
                div()
                    .mt_1()
                    .truncate()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MINT))
                    .child(format!(
                        "접수됨  ·  {}",
                        self.voice.latest.replace('\n', " ")
                    )),
            );
        }
        if self.presenting() && !self.voice.receipts.is_empty() {
            let count = self.voice.receipts.len();
            let index = self.voice.receipt.unwrap_or(count - 1);
            let (q, a) = &self.voice.receipts[index];
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .mt_2()
                .type_style(ink::LABEL)
                .text_color(rgb(MINT));
            for (id, label, to) in [
                ("prior", "‹ 이전", index.checked_sub(1)),
                ("newer", "다음 ›", (index + 1 < count).then_some(index + 1)),
            ] {
                if let Some(n) = to {
                    row = row.child(div().id(id).cursor_pointer().child(label).on_click(
                        cx.listener(move |this, _, _, cx| this.show_receipt(Some(n), cx)),
                    ))
                }
            }
            let selected = self.voice.receipt.is_some();
            let target = (!selected).then_some(index);
            row = row.child(
                div()
                    .id("receipt")
                    .cursor_pointer()
                    .truncate()
                    .child(format!(
                        "답변 {}/{}  ·  {}  ·  {}",
                        index + 1,
                        count,
                        if selected {
                            "현재 작업으로"
                        } else {
                            "열기"
                        },
                        q
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_receipt(target, cx))),
            );
            body = body.child(row);
            if selected || working {
                body = body.child(
                    div()
                        .mt_1()
                        .when(!selected, |d| d.line_clamp(2))
                        .child(a.clone()),
                );
            }
        }
        if working && !writing && !self.progress.note.is_empty() {
            body = body.child(
                div()
                    .mt_2()
                    .type_style(ink::TITLE)
                    .line_clamp(2)
                    .child(self.progress.note.clone()),
            );
        }
        if self.voice.receipt.is_none() && (self.progress.expanded || (working && !writing)) {
            let limit = if self.progress.expanded { 32 } else { 3 };
            let mut list = div().mt_2().flex().flex_col().gap_1();
            for step in self.progress.steps.iter().rev().take(limit) {
                let (icon, color) = if step.failed {
                    ("!", ink::WARNING)
                } else if step.done {
                    ("✓", MUTED)
                } else {
                    ("●", MINT)
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(7.))
                        .opacity(if self.reduced || !working {
                            1.
                        } else {
                            0.35 + 0.65 * ink::sample(REVEAL, age)
                        })
                        .bg(rgb(if step.done { ink::ACTION } else { ink::EDGE }))
                        .text_color(rgb(color))
                        .type_style(ink::LABEL)
                        .child(div().w(px(14.)).child(icon))
                        .child(
                            div()
                                .flex_shrink_0()
                                .child(format!("{}  {}", step.number, step.label)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(rgb(ink::TEXT))
                                .child(step.detail.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .type_style(ink::TIME)
                                .child(format!("+{:.1}s", step.at.as_secs_f32())),
                        ),
                );
            }
            body = body.child(list);
        }
        let visible: &str = if composing
            || (working
                && !writing
                && self.progress.note.is_empty()
                && self.progress.steps.is_empty())
        {
            let t = self.composing.map_or(age, |start| {
                now.saturating_duration_since(start).as_secs_f32()
            });
            body = body.child(
                div()
                    .mt_2()
                    .child(motion::composing(t, self.reduced, composing)),
            );
            ""
        } else if writing {
            speech::display(&self.progress.preview)
        } else {
            &self.answer
        };
        if !visible.is_empty() && !self.progress.expanded && self.voice.receipt.is_none() {
            body = body.child(
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(ink::EDGE))
                    .child(match &self.surface {
                        Some(surface) if !surface.raw && self.phase == Phase::Answer => {
                            surface.view("root", if self.reduced { 1. } else { age }, cx)
                        }
                        None if self.phase == Phase::Answer && self.inline.is_some() => {
                            self.inline.as_ref().unwrap().view("plain")
                        }
                        _ => div().child(visible.to_owned()).into_any_element(),
                    }),
            )
        }
        let mut footer = if self.presenting() {
            let paused = self.voice.paused;
            let label = if paused {
                "듣기 재개"
            } else if !self.voice.partial.is_empty() {
                self.voice.partial.as_str()
            } else if self.voice.label.is_empty() {
                "마이크 준비 중"
            } else {
                self.voice.label
            };
            div().actions().child(
                div()
                    .id("presentation-voice")
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .text_color(rgb(if paused { ink::WARNING } else { MINT }))
                    .when(!paused, |d| d.child(self.meter.wave(self.reduced)))
                    .child(label.to_owned())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.voice.partial.clear();
                        this.voice.paused = !this.voice.paused;
                        this.voice.label = "";
                        cx.notify()
                    })),
            )
        } else {
            div().actions().child(if paging {
                "위로 · 아래로 · 맨 위로 · 맨 아래로"
            } else {
                hint
            })
        };
        if paging && self.reader.is_some() {
            let mut buttons = div().flex().gap_3();
            for (id, label, dir) in [("page-up", "↑ 위로", -1.), ("page-down", "↓ 아래로", 1.)]
            {
                buttons = buttons.child(
                    div()
                        .id(id)
                        .cursor_pointer()
                        .text_color(rgb(MINT))
                        .py_1()
                        .child(label)
                        .on_click(cx.listener(move |p, _, _, cx| p.turn_page(dir, cx))),
                );
            }
            footer = footer.child(buttons);
        }
        if self.voice.held.is_some() {
            footer = footer.child(
                div()
                    .id("resume-held")
                    .cursor_pointer()
                    .text_color(rgb(MINT))
                    .child("대기 요청 이어서 실행")
                    .on_click(cx.listener(|this, _, _, cx| this.resume_held(cx))),
            );
        }
        if self.phase == Phase::Answer
            && self.voice.unread.is_some()
            && self.voice.receipt.is_none()
        {
            footer = footer.child(
                div()
                    .id("acknowledge")
                    .cursor_pointer()
                    .text_color(rgb(MINT))
                    .child("답변 확인")
                    .on_click(cx.listener(|this, _, _, cx| this.acknowledge(cx))),
            );
        }
        if let Some(surface) = &self.surface
            && !self.progress.expanded
            && self.phase == Phase::Answer
        {
            footer = footer.child(
                div()
                    .id("toggle-source")
                    .cursor_pointer()
                    .text_color(rgb(MINT))
                    .child(if surface.raw {
                        "카드 보기"
                    } else {
                        "원문 보기"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ui) = &mut this.surface {
                            ui.raw = !ui.raw;
                            this.measure = true;
                            this.scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    })),
            );
        }
        if matches!(self.phase, Phase::Answer | Phase::Failed) && self.progress.count > 0 {
            let label = if self.progress.expanded {
                "답변으로".to_string()
            } else {
                format!("활동 {}건  ›", self.progress.count)
            };
            footer = footer.child(
                div()
                    .id("history")
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(MINT))
                    .hover(|s| s.bg(rgb(ink::EDGE)))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.progress.expanded = !this.progress.expanded;
                        this.measure = true;
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    })),
            );
        }
        if working {
            footer = footer.child(div().text_color(rgb(MUTED)).child(
                if self.progress.count == 0 {
                    "닫아도 계속 진행합니다".to_owned()
                } else {
                    format!("활동 {}건  ·  닫아도 계속 진행", self.progress.count)
                },
            ));
        }
        if self.phase == Phase::Approval {
            for (id, label, accept) in [("deny", "거절", false), ("approve", "한 번 허용", true)]
            {
                footer = footer.child(
                    div()
                        .id(id)
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .text_color(rgb(if accept { MINT } else { MUTED }))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.decide(accept, cx))),
                );
            }
        }
        if matches!(self.phase, Phase::Listening | Phase::Preview) {
            let active = self.bullets.unwrap_or(self.question != self.draft);
            footer = footer
                .child(
                    div()
                        .id("bullets")
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .text_color(rgb(if active { MINT } else { MUTED }))
                        .child(if active {
                            "문장으로"
                        } else {
                            "• 목록으로"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bullets = Some(!active);
                            this.format(cx);
                        })),
                )
                .child(
                    div()
                        .id("send")
                        .cursor_pointer()
                        .rounded(px(10.))
                        .px_3()
                        .py_1()
                        .bg(rgb(MINT))
                        .text_color(rgb(ink::PANEL))
                        .child("질문 보내기")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.phase == Phase::Listening {
                                this.confirm(cx);
                            } else {
                                this.submit(cx);
                            }
                        })),
                )
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .pb(px(inset))
            .opacity(opacity)
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .when(side, |d| d.items_end())
                    .when(!side, |d| d.flex_col().items_center())
                    .child(
                        div()
                            .surface()
                            .w(px(width))
                            .h(px(h))
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                                match e.keystroke.key.as_str() {
                                    "tab" if this.reader.is_some() => {
                                        if e.keystroke.modifiers.shift {
                                            w.focus_prev(cx)
                                        } else {
                                            w.focus_next(cx)
                                        }
                                        cx.stop_propagation();
                                    }
                                    "escape" => this.dismiss(w, cx),
                                    key @ ("pageup" | "pagedown")
                                        if this.phase == Phase::Answer =>
                                    {
                                        reading::page(
                                            &this.scroll,
                                            if key == "pageup" { -1. } else { 1. },
                                        );
                                        this.updated = Instant::now();
                                        cx.notify();
                                    }
                                    _ => {}
                                }
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .type_style(ink::TITLE)
                                    .px(px(ink::INSET))
                                    .h(px(ink::HEADER))
                                    .flex_shrink_0()
                                    .gap(px(ink::GAP))
                                    .child(icon)
                                    .text_color(rgb(MINT))
                                    .child(title)
                                    .child(div().flex_1())
                                    .when(
                                        (showing_result && self.reader.is_none())
                                            || self.phase == Phase::Approval,
                                        |bar| {
                                            bar.child(
                                                div()
                                                    .mr_3()
                                                    .type_style(ink::LABEL)
                                                    .text_color(rgb(MUTED))
                                                    .child(self.progress.time()),
                                            )
                                        },
                                    )
                                    .child(
                                        div()
                                            .id("close")
                                            .cursor_pointer()
                                            .px_2()
                                            .py_1()
                                            .text_color(rgb(MUTED))
                                            .child("닫기   ×")
                                            .on_click(
                                                cx.listener(|this, _, w, cx| this.dismiss(w, cx)),
                                            ),
                                    ),
                            )
                            .child(body)
                            .child(footer),
                    )
                    .when(count > 0, |d| {
                        d.child(dock.dock(
                            side,
                            dock_width,
                            if self.presenting() {
                                badge::EVENTS.get()
                            } else {
                                None
                            },
                        ))
                    }),
            )
    }
}

/// Replay synthetic states without starting a microphone or an agent session.
#[cfg(debug_assertions)]
pub fn demo() {
    gpui_platform::application().run(|cx|{
 cx.set_quit_mode(gpui::QuitMode::Explicit);
 ink::install(cx);
 if std::env::var_os("NIRM_DEMO_ACTIVITY").is_some() {
    HUB.with_borrow_mut(|h| {
        let c=h.current();
        c.progress.begin();
        c.pending.extend(["합성 작업","추가 요청","다음 요청"].map(String::from));
        c.ledger.unread.push_back((1,"예시".into(),"완료".into()));
    });
    if std::env::var_os("NIRM_DEMO_DOCK").is_none(){
    cx.spawn(async move|cx|{
        let mut handle=None;
        let (tx,_rx)=async_channel::unbounded();
        for _ in 0..50 {
            Badge::sync(&mut handle,true,&tx,cx).await;
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
        }
        cx.update(|cx|cx.quit());
    }).detach();
    return;
    }
 }
 let task=Panel::open(cx);
 cx.spawn(async move|cx|{
 let h=task.await.unwrap();
 if std::env::var_os("NIRM_DEMO_SENTENCE").is_some(){
    h.update(cx,|p,_,cx|p.start_reader(b'S',cx)).unwrap();
    async_io::Timer::after(Duration::from_secs(12)).await;
    cx.update(|cx|cx.quit());
    return
 }
 if std::env::var_os("NIRM_DEMO_SELECTION").is_some(){
    h.update(cx,|p,_,cx|{p.probe(false,cx);p.update_text("선택한 텍스트를 창변식으로 분석해 줘. 장변식. 상변식.".into(),cx);}).unwrap();
    async_io::Timer::after(Duration::from_millis(2700)).await;
    h.update(cx,|p,_,cx|{
        assert!(!p.selection.text.is_empty());
        eprintln!("preview chars {}",p.selection.text.chars().count());
        assert!(p.try_shortcut(cx));
    }).unwrap();
    async_io::Timer::after(Duration::from_millis(400)).await;
    cx.update(|cx|cx.quit());
    return
 }
 for frame in 0..5 {
 h.update(cx,|v,_,cx|match frame {
 0=>{v.selection.text="We agreed to review the design and share the changes by Friday.".into();v.update_text("이거 요약해 줘.".into(),cx)},
 1=>{v.phase=Phase::Working;v.voice.label="바로 말씀하세요";v.progress.begin();v.apply(Update::Progress(progress::Event::Accepted),cx);
 for (id,label,detail,done) in [("1","문서 읽기","디자인 리뷰 회의록",true),("2","검색","후속 작업",false)]{
 v.apply(Update::Progress(progress::Event::Tool{id:id.into(),label,detail:detail.into(),done,failed:false}),cx);}
 },
 2=>v.apply(Update::Answer("금요일 배포 전까지 세 가지 작업이 남았어요.\n\n1. 로그인 화면의 오류 문구 수정\n2. 모바일에서 글자 크기와 줄바꿈 확인\n3. 수정본을 팀에 공유하고 검토 요청".into()),cx),
 3=>v.apply(Update::Approval("회의록에 작업 목록을 추가합니다.".into(),mpsc::channel().0),cx),
 _=>{v.approval=None;v.apply(Update::Answer(a2ui::example()),cx);}
 }).unwrap();
 async_io::Timer::after(std::time::Duration::from_secs(2)).await;
 }
 let _=h.update(cx,|v,w,cx|v.dismiss(w,cx));
 async_io::Timer::after(Duration::from_millis(450)).await;
 cx.update(|cx|cx.quit());
 }).detach();
 });
}

// Coalesce worker events without increasing idle polling or touching the audio worker.
static WAKE: std::sync::OnceLock<std::sync::mpsc::SyncSender<()>> = std::sync::OnceLock::new();
pub fn install_wake(tx: async_channel::Sender<crate::app::Event>) {
    let _ = badge::EVENTS.set(tx.clone());
    let (notify, rx) = std::sync::mpsc::sync_channel(1);
    if WAKE.set(notify).is_ok() {
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                if tx.try_send(crate::app::Event::Tick).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        });
    }
}
fn wake() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.try_send(());
    }
}

fn piece_number(raw: &str) -> bool {
    static NUMBER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:[1-9][0-9]{0,3}|[일이삼사오육칠팔구]|[이삼사오육칠팔구]?십[일이삼사오육칠팔구]?)번$").unwrap()
    });
    NUMBER.is_match(
        &raw.trim()
            .trim_end_matches(['.', '!', '?', '。'])
            .replace(' ', ""),
    )
}

pub(crate) fn reader_control(raw: &str) -> bool {
    static CONNECTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:[0-9일이삼사오육칠팔구십한두세네첫]+(?:번|번째)(?:덩어리)?(?:들어가|열어줘|읽어줘|듣기|해석)|연결(?:보기|설명|보여줘|해제|알려줘|취소|읽어줘|[0-9일이삼사오육칠팔구십]+번?)?|(?:다음|이전|[a-zA-Z’'-]+|[0-9일이삼사오육칠팔구십한두세네첫]+(?:번|번째)?(?:단어)?)연결(?:보여줘|알려줘|보기)?)$").unwrap()
    });
    static FEEDBACK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:(?:[0-9일이삼사오육칠팔구십한두세네첫]+번[,，·]?)+(?:은|는|뜻)?|이뜻|이단어(?:뜻)?|이건|뜻|[A-Za-z’'-]+(?:은|는|뜻)?|[0-9일이삼사오육칠팔구십한두세네첫]+(?:번|번째)?단어|단어[0-9일이삼사오육칠팔구십한두세네첫]+번?)(?:알아요|알아|다시표시(?:해줘)?|다시보여줘)$").unwrap()
    });
    piece_number(raw)
        || FEEDBACK.is_match(
            &raw.trim()
                .trim_end_matches(['.', '!', '?', '。'])
                .replace(' ', ""),
        )
        || CONNECTION.is_match(
            &raw.trim()
                .trim_end_matches(['.', '!', '?', '。'])
                .replace(' ', ""),
        )
        || reading::direction(raw).is_some()
        || matches!(
            raw.trim()
                .trim_end_matches(['.', '!', '?', '。'])
                .replace(' ', "")
                .as_str(),
            "분석"
                | "그냥넘어가자"
                | "넘어가자"
                | "답알려줘"
                | "그냥답알려줘"
                | "구문분석"
                | "다음"
                | "이전"
                | "반복"
                | "정지"
                | "분석취소"
                | "학습완료"
                | "표현보기"
                | "낭독"
                | "낭독해줘"
                | "읽어줘"
                | "원문읽어줘"
                | "뒤로"
                | "처음으로"
                | "덩어리보기"
                | "순서대로"
                | "다음덩어리"
                | "이전덩어리"
                | "들어가"
                | "한눈에보기"
                | "힌트"
                | "문장보기"
                | "문장듣기"
                | "해석"
                | "해석해줘"
                | "해석보기"
                | "해석보여줘"
                | "해석숨기기"
                | "상세보기"
        )
}
