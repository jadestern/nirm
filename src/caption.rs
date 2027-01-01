//! The window never takes keyboard or pointer focus. Only the native UI clock
//! interpolates the baked tracks. It has no access to the input method.
use crate::ink::{self, Ink, sample};
mod lettering;
use crate::curves::*;
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};
use std::time::{Duration, Instant};

pub const DONE_HOLD: Duration = Duration::from_millis(300);
pub const DONE_END: Duration = DONE_HOLD.saturating_add(ink::EXIT);

fn exit_progress(age: Duration, reduced: bool) -> f32 {
    if age >= DONE_END {
        return 1.;
    }
    if reduced || age <= DONE_HOLD {
        return 0.;
    }
    let progress = (age - DONE_HOLD).as_secs_f32() / (DONE_END - DONE_HOLD).as_secs_f32();
    sample(LEAVE, progress * ink::EXIT.as_secs_f32())
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Stage {
    #[default]
    Listen,
    Hold,
    Process,
    Finish,
    Done,
    Blocked,
}
impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Listen => "듣는 중",
            Self::Hold => "이어 듣는 중",
            Self::Process => "정리 중",
            Self::Finish => "마무리 중",
            Self::Done => "입력 요청 완료",
            Self::Blocked => "입력 중단 · 최근 받아쓰기에서 확인",
        }
    }
}
pub struct Caption {
    departure: ink::Departure,
    push: bool,
    stage: Stage,
    text: String,
    stable: usize,
    revision: bool,
    opened: Instant,
    changed: Instant,
    lettering: lettering::Lettering,
    resized: Instant,
    meter: ink::Meter,
    height: ink::Extent,
    width: ink::Extent,
    origin: f32,
    reduced: bool,
}
impl Caption {
    pub fn dismiss(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        self.departure.begin(self.reduced, win, cx);
    }
    pub fn open(cx: &mut App, push: bool) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let screen = cx
            .primary_display()
            .map(|d| d.bounds().size)
            .unwrap_or(size(px(1024.), px(768.)));
        let max_height = lettering::CHROME + ink::LIVE.line * lettering::MAX_ROWS as f32;
        let bounds = Bounds::centered(
            None,
            size(
                screen.width.min(px(lettering::WIDE + 24.)),
                (screen.height * 0.60).floor().min(px(max_height)),
            ),
            cx,
        );
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                focus: false,
                titlebar: None,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                kind: WindowKind::LayerShell(LayerShellOptions {
                    namespace: "stt-caption".into(),
                    anchor: Anchor::BOTTOM,
                    exclusive_zone: Some(px(0.)),
                    margin: Some((px(0.), px(0.), px(ink::BOTTOM - ink::TRAVEL), px(0.))),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                window.set_input_region(Some(&[]));
                let now = Instant::now();
                cx.new(|_| Self {
                    departure: Default::default(),
                    push,
                    stage: Stage::Listen,
                    text: String::new(),
                    stable: 0,
                    revision: false,
                    opened: now,
                    changed: now,
                    lettering: lettering::Lettering::default(),
                    resized: now,
                    meter: Default::default(),
                    height: ink::Extent::new(0.),
                    width: ink::Extent::new(ink::WIDTH),
                    origin: 0.,
                    reduced: ink::reduced(),
                })
            },
        )
    }
    fn progress(&self, curve: &[f32], start: Instant) -> f32 {
        if self.reduced {
            1.
        } else {
            sample(curve, start.elapsed().as_secs_f32())
        }
    }
    fn extent(&self) -> f32 {
        let open = !self.text.is_empty();
        self.origin
            + ((open as u8) as f32 - self.origin)
                * self.progress(if open { EXPAND } else { CLOSE }, self.resized)
    }
    pub fn set(&mut self, stage: Stage, t: Option<&str>, cx: &mut Context<Self>) {
        let clean = t.filter(|_| !self.push).map(crate::text::for_input);
        if let Some(s) = clean.as_deref().or(t) {
            if s.is_empty() != self.text.is_empty() {
                self.origin = self.extent();
                self.resized = Instant::now();
            }
            self.revision = true;
            self.stable = if stage == Stage::Listen {
                self.text
                    .chars()
                    .zip(s.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(c, _)| c.len_utf8())
                    .sum()
            } else {
                s.len()
            };
            if self.text != s {
                self.text = s.into();
            }
        }
        if self.stage != stage || stage == Stage::Done {
            self.stage = stage;
            self.changed = Instant::now();
        }
        cx.notify()
    }
    pub fn meter(&mut self, rms: f32, cx: &mut Context<Self>) {
        if !self.reduced && matches!(self.stage, Stage::Listen | Stage::Hold) && self.meter.set(rms)
        {
            cx.notify()
        }
    }
}
impl Render for Caption {
    fn render(&mut self, win: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if std::mem::take(&mut self.revision) {
            self.lettering
                .update(&self.text, self.stable, self.reduced, now, win);
        }
        let elapsed = now.duration_since(self.changed);
        let age = elapsed.as_secs_f32();
        let closing = self.push && self.stage == Stage::Done;
        let exit = if self.departure.active() {
            self.departure.progress(now)
        } else if closing {
            exit_progress(elapsed, self.reduced)
        } else {
            0.
        };
        let extra = self
            .height
            .target(self.lettering.extra_height(), now, self.reduced);
        let target = if self.lettering.width() > 0. {
            self.lettering.width()
        } else {
            ink::WIDTH
        };
        let expanded = self.width.target(target, now, self.reduced);
        let working = matches!(self.stage, Stage::Process | Stage::Finish);
        if !self.reduced
            && (self.departure.active()
                || working
                || age < 0.26
                || (closing && elapsed < DONE_END)
                || self.resized.elapsed().as_secs_f32() < 0.36
                || self.lettering.active(now)
                || self.meter.moving()
                || self.width.moving(now)
                || self.height.moving(now))
        {
            win.request_animation_frame();
        }
        let f = self.extent();
        let intro = if self.reduced {
            1.
        } else {
            sample(
                ENTER,
                self.departure
                    .freeze(now)
                    .duration_since(self.opened)
                    .as_secs_f32(),
            )
        };
        let blocked = self.stage == Stage::Blocked;
        let compact = if blocked { 350. } else { 200. };
        let width = compact + (expanded - compact) * f;
        let icon = if working {
            ink::pulse(age, self.reduced)
        } else if blocked || closing || self.stage == Stage::Done {
            ink::mark(blocked, self.progress(CHECK, self.changed).clamp(0., 1.))
        } else {
            self.meter.wave(self.reduced)
        };
        let mut head = div()
            .flex()
            .items_center()
            .h(px(ink::HEADER))
            .flex_shrink_0()
            .px(px(ink::INSET))
            .gap(px(ink::GAP))
            .type_style(ink::TITLE)
            .text_color(rgb(if blocked { ink::WARNING } else { ink::MINT }))
            .child(icon)
            .child(self.stage.label());
        if width > 455. && self.push && !blocked {
            head = head.child(div().flex_1()).child(
                div()
                    .type_style(ink::TIME)
                    .text_color(rgb(ink::MUTED))
                    .child("R Ctrl"),
            );
        }
        let mut panel = div()
            .surface()
            .w(px(width))
            .h(px(ink::HEADER
                + 2.
                + (ink::FOOTER + 2. * ink::LIVE.line + 12. + extra) * f))
            .shadow_lg()
            .child(head);
        if f > 0.8 {
            let alpha = ((f - 0.8) * 5.).clamp(0., 1.);
            panel = panel
                .child(
                    div()
                        .absolute()
                        .top(px(ink::HEADER))
                        .left(px(ink::INSET))
                        .opacity(alpha)
                        .child(self.lettering.view(now)),
                )
                .child(
                    div()
                        .actions()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .opacity(alpha)
                        .child(if self.lettering.clipped() {
                            "입력 미리보기 · 뒷부분"
                        } else if self.push {
                            "입력 미리보기"
                        } else {
                            "니름  ·  받아쓰기"
                        })
                        .child(if blocked {
                            "최근 받아쓰기에서 확인"
                        } else if closing {
                            "입력 요청 완료"
                        } else if working {
                            "정리 중"
                        } else if self.push {
                            if self.text.contains('\n') {
                                "여러 줄 · 미지원 시 검토"
                            } else {
                                "키를 떼면 입력"
                            }
                        } else {
                            "연속 받아쓰기"
                        }),
                );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .pb(px(ink::TRAVEL * intro * (1. - exit)))
            .opacity(intro * (1. - exit))
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::{DONE_END, DONE_HOLD, Duration, exit_progress};

    #[test]
    fn confirmation_leaves_after_the_check_without_reversing() {
        assert_eq!(exit_progress(DONE_HOLD, false), 0.);
        assert_eq!(exit_progress(DONE_END, false), 1.);
        let mut last = 0.;
        for ms in 0..=500 {
            let age = Duration::from_millis(ms);
            let current = exit_progress(age, false);
            assert!((last..=1.).contains(&current));
            assert_eq!(
                exit_progress(age, true),
                if age < DONE_END { 0. } else { 1. }
            );
            last = current;
        }
        assert!((0.1..0.95).contains(&exit_progress(Duration::from_millis(375), false)));
    }
}
