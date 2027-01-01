//! A tap opens a local question preview. No text is sent by the dictation path.
mod codex;
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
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
    previous: Option<(String, String)>,
    canceled: Arc<AtomicBool>,
    updated: Instant,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release)
    }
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
                        previous: None,
                        canceled: Arc::default(),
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
        if self.phase == Phase::Answer {
            self.previous = Some((
                std::mem::take(&mut self.question),
                std::mem::take(&mut self.answer),
            ));
        }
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
            Phase::Working | Phase::Finishing => true,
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
        let query =
            serde_json::json!({"previous":self.previous,"question":self.question}).to_string();
        let canceled = self.canceled.clone();
        let (tx, rx) = async_channel::bounded(1);
        thread::spawn(move || {
            let _ = tx.try_send(codex::answer(query, &canceled));
        });
        cx.spawn(async move |this, cx| {
            let Ok(reply) = rx.recv().await else { return };
            let _ = this.update(cx, |panel, cx| {
                panel.updated = Instant::now();
                match reply {
                    Ok(s) => {
                        panel.phase = Phase::Answer;
                        panel.answer = s
                    }
                    Err(_) => {
                        panel.phase = Phase::Failed;
                        panel.answer =
                            "답변을 받지 못했습니다. Codex 로그인과 연결을 확인해 주세요.".into()
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, hint) = match self.phase {
            Phase::Listening => ("질문 듣는 중", "오른쪽 Ctrl 짧게 · 완료 후 전송"),
            Phase::Finishing => ("질문 정리 중", "마지막 문장을 확인하고 있어요"),
            Phase::Preview => ("질문 확인", "오른쪽 Ctrl 짧게 · Codex로 전송"),
            Phase::Working => ("답변 준비 중", "Codex"),
            Phase::Answer => ("답변", "오른쪽 Ctrl 짧게 · 추가 질문"),
            Phase::Failed => ("연결 확인", "오른쪽 Ctrl 짧게 · 새 질문"),
        };
        let mut body = div()
            .id("nirm-answer")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .text_size(px(16.))
            .child(
                div()
                    .text_color(rgb(if self.question.is_empty() {
                        MUTED
                    } else {
                        0xe8f3f6
                    }))
                    .child(if self.question.is_empty() {
                        "무엇이 궁금하세요?".to_owned()
                    } else {
                        self.question.clone()
                    }),
            );
        if !self.answer.is_empty() {
            body = body.child(
                div()
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(0x39525a))
                    .child(self.answer.clone()),
            )
        }
        let mut footer = div()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(14.))
            .text_color(rgb(MUTED))
            .child(hint);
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
                    .child(format!("nirm    ·    {status}"))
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
