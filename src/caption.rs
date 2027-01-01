//! The window never takes keyboard or pointer focus. Only the native UI clock
//! interpolates the baked tracks. It has no access to the input method.
mod lettering;
use crate::curves::*;
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};
use std::time::{Duration, Instant};

pub const DONE_HOLD: Duration = Duration::from_millis(300);
pub const DONE_END: Duration = Duration::from_millis(450);

fn exit_progress(age: Duration, reduced: bool) -> f32 {
    if age >= DONE_END {
        return 1.;
    }
    if reduced || age <= DONE_HOLD {
        return 0.;
    }
    let progress = (age - DONE_HOLD).as_secs_f32() / (DONE_END - DONE_HOLD).as_secs_f32();
    sample(CLOSE, progress * (CLOSE.len() - 1) as f32 / FPS)
}

fn sample(track: &[f32], s: f32) -> f32 {
    let n = s.max(0.) * FPS;
    let i = n as usize;
    if i + 1 >= track.len() {
        return track[track.len() - 1];
    }
    track[i] + (track[i + 1] - track[i]) * n.fract()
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
    push: bool,
    stage: Stage,
    text: String,
    stable: usize,
    revision: bool,
    opened: Instant,
    changed: Instant,
    lettering: lettering::Lettering,
    resized: Instant,
    level_at: Instant,
    levels: [f32; 7],
    previous: [f32; 7],
    origin: f32,
    reduced: bool,
}
impl Caption {
    pub fn open(cx: &mut App, push: bool) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let bounds = Bounds::centered(
            None,
            size(
                px(580.),
                px(136.
                    + if push {
                        26. * (lettering::MAX_ROWS - 2) as f32
                    } else {
                        0.
                    }),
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
                    margin: Some((px(0.), px(0.), px(36.), px(0.))),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                window.set_input_region(Some(&[]));
                let now = Instant::now();
                cx.new(|_| Self {
                    push,
                    stage: Stage::Listen,
                    text: String::new(),
                    stable: 0,
                    revision: false,
                    opened: now,
                    changed: now,
                    lettering: lettering::Lettering::default(),
                    resized: now,
                    level_at: now,
                    levels: [0.; 7],
                    previous: [0.; 7],
                    origin: 0.,
                    reduced: std::env::var("STT_REDUCED_MOTION").is_ok_and(|s| s == "1"),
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
    fn bars(&self) -> [f32; 7] {
        let t = self.progress(LEVEL, self.level_at);
        std::array::from_fn(|i| self.previous[i] + t * (self.levels[i] - self.previous[i]))
    }
    pub fn meter(&mut self, rms: f32, cx: &mut Context<Self>) {
        let value = ((rms - 0.002).max(0.) * 8.).sqrt().min(1.);
        if value == 0. && self.levels == [0.; 7] {
            return;
        }
        self.previous = self.bars();
        self.level_at = Instant::now();
        self.levels.rotate_left(1);
        self.levels[6] = value;
        if matches!(self.stage, Stage::Listen | Stage::Hold) {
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
        let exit = if closing {
            exit_progress(elapsed, self.reduced)
        } else {
            0.
        };
        let working = matches!(self.stage, Stage::Process | Stage::Finish);
        if !self.reduced
            && (working
                || age < 0.26
                || (closing && elapsed < DONE_END)
                || self.resized.elapsed().as_secs_f32() < 0.36
                || self.lettering.active(now)
                || self.level_at.elapsed().as_secs_f32() < 0.11)
        {
            win.request_animation_frame();
        }
        let f = self.extent();
        let intro = self.progress(ENTER, self.opened);
        let compact = if self.push { 300. } else { 258. };
        let width = compact + (556. - compact) * f;
        let accent = if self.stage == Stage::Blocked {
            rgb(0xffc680)
        } else {
            rgb(0x87edd6)
        };
        let mut icon = div()
            .w(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.));
        if matches!(self.stage, Stage::Done | Stage::Blocked) {
            let progress = self.progress(CHECK, self.changed);
            icon = icon.child(div().text_size(px(21.)).opacity(progress).child(
                if self.stage == Stage::Done {
                    "✓"
                } else {
                    "!"
                },
            ));
        } else if working {
            for i in 0..3 {
                let v = if self.reduced {
                    0.
                } else {
                    sample(PULSE, (age - i as f32 * 0.11).rem_euclid(0.9))
                };
                icon = icon.child(
                    div()
                        .w(px(5.))
                        .mx(px(1.))
                        .rounded_full()
                        .bg(accent)
                        .h(px(5. + 7. * v)),
                );
            }
        } else {
            for (i, v) in self.bars().iter().enumerate() {
                icon = icon.child(
                    div()
                        .w(px(3.))
                        .h(px(4. + v * (22. - (i as f32 - 3.).abs() * 2.8)))
                        .rounded_full()
                        .bg(accent),
                );
            }
        }
        let mut head = div()
            .flex()
            .items_center()
            .h(px(52. - 7. * f))
            .flex_shrink_0()
            .gap(px(10.))
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(accent)
            .child(icon)
            .child(
                if self.push
                    && !self.text.is_empty()
                    && matches!(self.stage, Stage::Listen | Stage::Hold)
                {
                    if self.lettering.clipped() {
                        "입력 미리보기 · 뒷부분"
                    } else {
                        "입력 미리보기"
                    }
                } else {
                    self.stage.label()
                },
            )
            .child(div().flex_1());
        if !matches!(self.stage, Stage::Finish | Stage::Done)
            && (self.stage != Stage::Blocked || width > 400.)
        {
            head = head
                .child(
                    div()
                        .text_color(rgb(0xd4e1e6))
                        .bg(rgb(0x263a44))
                        .border_1()
                        .border_color(rgb(0x49606a))
                        .rounded(px(6.))
                        .px(px(7.))
                        .py(px(2.))
                        .child(if self.push {
                            "오른쪽 Ctrl"
                        } else {
                            "트레이"
                        }),
                )
                .child(div().text_color(rgb(0xb6c7cf)).child(if self.push {
                    if self.text.contains('\n') {
                        "여러 줄 · 미지원 시 검토"
                    } else {
                        "떼면 입력"
                    }
                } else {
                    "마치기"
                }));
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .w(px(width))
            .h(px(54. + (58. + self.lettering.extra_height()) * f))
            .px(px(19.))
            .rounded(px(27. - 8. * f))
            .bg(rgb(0x192b33))
            .border_1()
            .border_color(rgb(0x455e67))
            .shadow_lg()
            .child(head);
        if f > 0.48 {
            panel = panel.child(
                div()
                    .absolute()
                    .top(px(45.))
                    .left(px((width - lettering::WIDTH) * 0.5 - 1.))
                    .opacity(((f - 0.48) / 0.43).clamp(0., 1.))
                    .child(self.lettering.view(now)),
            );
        }
        div()
            .size_full()
            .font_family("IBM Plex Sans KR")
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .pb(px((3. + intro * 9.) * (1. - exit)))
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
