//! A tap opens a local question preview. No text is sent by the dictation path.
mod agent;
mod codex;
mod progress;
use agent::{Session, Update};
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

const MINT: u32 = 0x87edd6;
const MUTED: u32 = 0xb6c7cf;

#[derive(PartialEq)]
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
    focus: FocusHandle,
    phase: Phase,
    draft: String,
    bullets: Option<bool>,
    scroll: ScrollHandle,
    question: String,
    answer: String,
    session: Option<Session>,
    progress: Progress,
    clock: Option<Task<()>>,
    approval: Option<mpsc::Sender<bool>>,
    updated: Instant,
}

impl Panel {
    pub fn open(cx: &mut App) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let bounds = Bounds::centered(None, size(px(576.), px(288.)), cx);
        let kind = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            WindowKind::LayerShell(LayerShellOptions {
                namespace: "nirm-ask".into(),
                anchor: Anchor::BOTTOM,
                margin: Some((px(0.), px(0.), px(36.), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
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
                        focus,
                        phase: Phase::Listening,
                        draft: String::new(),
                        bullets: None,
                        scroll: ScrollHandle::new(),
                        question: String::new(),
                        answer: String::new(),
                        session: None,
                        progress: Progress::default(),
                        clock: None,
                        approval: None,
                        updated: Instant::now(),
                    }
                })
            },
        )
    }
    pub fn expired(&self) -> bool {
        !matches!(
            self.phase,
            Phase::Listening | Phase::Finishing | Phase::Working
        ) && self.updated.elapsed() >= Duration::from_secs(300)
    }
    fn listen(&mut self, cx: &mut Context<Self>) {
        self.progress = Progress::default();
        self.draft.clear();
        self.bullets = None;
        self.question.clear();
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
        if self.phase == Phase::Listening {
            self.draft = text;
            self.format(cx);
        }
    }
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.phase == Phase::Listening {
            self.phase = Phase::Finishing;
            cx.notify();
        }
    }
    pub fn confirmed(&self) -> bool {
        self.phase == Phase::Finishing
    }
    // Only an explicit confirmation may send the drained transcript.
    pub fn complete(&mut self, text: String, cx: &mut Context<Self>) {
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
            Phase::Working | Phase::Finishing | Phase::Approval => true,
            _ => {
                self.listen(cx);
                false
            }
        }
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Preview || self.question.trim().is_empty() {
            return;
        }
        self.phase = Phase::Working;
        self.updated = Instant::now();
        cx.notify();
        self.progress.begin();
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.clock = Some(cx.spawn(async move |this, cx| {
            loop {
                async_io::Timer::after(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
        if self.session.is_none() {
            let (session, rx) = Session::open(codex::Codex::default());
            self.session = Some(session);
            cx.spawn(async move |this, cx| {
                while let Ok(update) = rx.recv().await {
                    if this
                        .update(cx, |panel, cx| panel.apply(update, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        if !self.session.as_ref().unwrap().send(self.question.clone()) {
            self.apply(Update::Failed, cx);
        }
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        self.updated = Instant::now();
        match update {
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
                self.answer = text;
                self.clock = None;
                self.progress.finish();
            }
            Update::Failed => {
                self.session = None;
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
        if let Some(reply) = self.approval.take() {
            self.answer.clear();
            self.phase = Phase::Working;
            let _ = reply.send(accept);
            cx.notify();
        }
    }
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.session.as_ref().map_or("Codex", |s| s.name);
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
        let title = format!("nirm    ·    {status}{suffix}");
        let working = self.phase == Phase::Working;
        let showing_result = working || matches!(self.phase, Phase::Answer | Phase::Failed);
        let mut body = div()
            .id("nirm-answer")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .text_size(px(16.));
        let question = if self.question.is_empty() {
            "무엇이 궁금하세요?".to_owned()
        } else {
            self.question.clone()
        };
        let writing = working && !self.progress.preview.is_empty();
        if showing_result {
            body = body.child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(question.replace('\n', "  ")),
            );
        } else {
            body = body.child(
                div()
                    .text_color(rgb(if self.question.is_empty() {
                        MUTED
                    } else {
                        0xe8f3f6
                    }))
                    .child(question),
            );
        }
        if working && !writing && !self.progress.note.is_empty() {
            body = body.child(
                div()
                    .mt_2()
                    .text_size(px(15.))
                    .line_clamp(2)
                    .child(self.progress.note.clone()),
            );
        }
        if self.progress.expanded || (working && !writing) {
            let limit = if self.progress.expanded { 32 } else { 3 };
            let mut list = div().mt_2().flex().flex_col().gap_1();
            for step in self.progress.steps.iter().rev().take(limit) {
                let (icon, color) = if step.failed {
                    ("!", 0xffbb87)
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
                        .bg(rgb(if step.done { 0x20353e } else { 0x25434a }))
                        .text_color(rgb(color))
                        .text_size(px(14.))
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
                                .text_color(rgb(0xd7e6ea))
                                .child(step.detail.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .child(format!("+{:.1}초", step.at.as_secs_f32())),
                        ),
                );
            }
            body = body.child(list);
        }
        let visible = if writing {
            &self.progress.preview
        } else {
            &self.answer
        };
        if !visible.is_empty() && !self.progress.expanded {
            body = body.child(
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(0x39525a))
                    .child(visible.clone()),
            )
        }
        let mut footer = div()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(14.))
            .text_color(rgb(MUTED))
            .child(hint);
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
                    .hover(|s| s.bg(rgb(0x304954)))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.progress.expanded = !this.progress.expanded;
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    })),
            );
        }
        if working {
            footer = footer.child(div().text_color(rgb(MUTED)).child(
                if self.progress.count == 0 {
                    "닫으면 중단을 요청합니다".to_owned()
                } else {
                    format!("활동 {}건  ·  닫으면 중단 요청", self.progress.count)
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
                        .text_color(rgb(0x192b33))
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
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .font_family("IBM Plex Sans KR")
            .bg(rgb(0x192b33))
            .text_color(rgb(0xe8f3f6))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(0x455e67))
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window()
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(15.))
                    .text_color(rgb(MINT))
                    .child(title)
                    .child(div().flex_1())
                    .when(showing_result || self.phase == Phase::Approval, |bar| {
                        bar.child(
                            div()
                                .mr_3()
                                .text_size(px(14.))
                                .text_color(rgb(MUTED))
                                .child(self.progress.time()),
                        )
                    })
                    .child(
                        div()
                            .id("close")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .text_color(rgb(MUTED))
                            .child("닫기   ×")
                            .on_click(|_, w, _| w.remove_window()),
                    ),
            )
            .child(body)
            .child(footer)
    }
}
