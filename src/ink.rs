//! Shared lower overlay design tokens and display-only motion. No audio or agent work here.
use crate::curves::*;
use gpui::{prelude::*, *};
use std::{
    borrow::Cow,
    time::{Duration, Instant},
};

pub const PANEL: u32 = 0x141416;
pub const ACTION: u32 = 0x1d1d21;
pub const EDGE: u32 = 0x37373c;
pub const TEXT: u32 = 0xf7f7f9;
pub const MUTED: u32 = 0xb7b7bf;
pub const MINT: u32 = 0x82e4c5;
pub const WARNING: u32 = 0xffd499;
pub const WIDTH: f32 = 576.;
pub const RADIUS: f32 = 18.;
pub const INSET: f32 = 20.;
pub const BOTTOM: f32 = 36.;
pub const HEADER: f32 = 50.;
pub const FOOTER: f32 = 46.;
pub const GAP: f32 = 8.;

#[derive(Clone, Copy)]
pub struct Type {
    pub family: &'static str,
    pub size: f32,
    pub line: f32,
    pub weight: FontWeight,
}
impl Type {
    const fn new(family: &'static str, size: f32, line: f32, weight: FontWeight) -> Self {
        Self {
            family,
            size,
            line,
            weight,
        }
    }
    pub fn font(self) -> Font {
        Font {
            weight: self.weight,
            ..font(self.family)
        }
    }
}
const SANS: &str = "Pretendard";
pub const LIVE: Type = Type::new(SANS, 19., 28., FontWeight::MEDIUM);
pub const VALUE: Type = Type::new(SANS, 28., 34., FontWeight::SEMIBOLD);
pub const QUESTION: Type = Type::new(SANS, 20., 30., FontWeight::SEMIBOLD);
pub const ANSWER: Type = Type::new(SANS, 17., 27., FontWeight::NORMAL);
pub const TITLE: Type = Type::new("Wanted Sans", 15., 22., FontWeight::SEMIBOLD);
pub const LABEL: Type = Type::new(SANS, 14., 22., FontWeight::MEDIUM);
pub const TIME: Type = Type::new("IBM Plex Mono", 13., 20., FontWeight::MEDIUM);

pub trait Ink: Styled + Sized {
    fn type_style(self, t: Type) -> Self {
        self.font_family(t.family)
            .font_weight(t.weight)
            .text_size(px(t.size))
            .line_height(px(t.line))
    }
    fn surface(self) -> Self {
        self.flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(EDGE))
            .bg(rgb(PANEL))
            .text_color(rgb(TEXT))
            .type_style(ANSWER)
    }
    fn actions(self) -> Self {
        self.flex()
            .items_center()
            .justify_between()
            .h(px(FOOTER))
            .rounded_b(px(RADIUS - 1.))
            .flex_shrink_0()
            .px(px(INSET))
            .type_style(LABEL)
            .text_color(rgb(MUTED))
            .border_t_1()
            .border_color(rgb(EDGE))
            .bg(rgb(PANEL))
    }
}
impl<T: Styled> Ink for T {}

// Register once at UI startup, before any caption, never in the decoder or a key event.
pub fn install(cx: &mut App) {
    let faces: &[&'static [u8]] = &[
        include_bytes!("../assets/fonts/Pretendard-Regular.otf"),
        include_bytes!("../assets/fonts/Pretendard-Medium.otf"),
        include_bytes!("../assets/fonts/Pretendard-SemiBold.otf"),
        include_bytes!("../assets/fonts/WantedSans-SemiBold.otf"),
        include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
    ];
    if let Err(err) = cx
        .text_system()
        .add_fonts(faces.iter().copied().map(Cow::Borrowed).collect())
    {
        eprintln!("nirm: UI fonts: {err}");
    }
}

pub fn reduced() -> bool {
    std::env::var("STT_REDUCED_MOTION").is_ok_and(|s| s == "1")
}
pub fn sample(track: &[f32], s: f32) -> f32 {
    let n = s.max(0.) * FPS;
    let i = n as usize;
    if i >= track.len() - 1 {
        return track[track.len() - 1];
    }
    track[i] + (track[i + 1] - track[i]) * n.fract()
}

pub const EXIT: Duration = Duration::from_millis(200);
pub const TRAVEL: f32 = 16.;

/// Close input immediately. The timer owns only this window, never the next turn.
#[derive(Default)]
pub struct Departure(Option<Instant>);
impl Departure {
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
    pub fn freeze(&self, now: Instant) -> Instant {
        self.0.unwrap_or(now)
    }
    pub fn progress(&self, now: Instant) -> f32 {
        self.0.map_or(0., |at| {
            sample(LEAVE, now.saturating_duration_since(at).as_secs_f32())
        })
    }
    pub fn begin(&mut self, reduced: bool, win: &mut Window, cx: &mut App) {
        if self.active() {
            return;
        }
        self.0 = Some(Instant::now());
        if reduced {
            win.remove_window();
            return;
        }
        win.set_input_region(Some(&[]));
        win.spawn(cx, async move |cx| {
            async_io::Timer::after(EXIT).await;
            let _ = cx.update(|win, _| win.remove_window());
        })
        .detach();
        win.refresh();
    }
}

// Retarget from the interpolated size, even when two ASR updates interrupt the spring.
pub struct Extent {
    from: f32,
    to: f32,
    start: Instant,
}
impl Extent {
    pub fn new(size: f32) -> Self {
        Self {
            from: size,
            to: size,
            start: Instant::now(),
        }
    }
    pub fn at(&self, now: Instant) -> f32 {
        let track = if self.to > self.from { EXPAND } else { CLOSE };
        self.from
            + (self.to - self.from)
                * sample(
                    track,
                    now.saturating_duration_since(self.start).as_secs_f32(),
                )
    }
    pub fn target(&mut self, size: f32, now: Instant, reduced: bool) -> f32 {
        if size != self.to {
            self.from = if reduced { size } else { self.at(now) };
            self.to = size;
            self.start = now;
        }
        self.at(now)
    }
    pub fn moving(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start).as_secs_f32() < 0.36
    }
}

pub struct Meter {
    levels: [f32; 5],
    previous: [f32; 5],
    changed: Instant,
}
impl Default for Meter {
    fn default() -> Self {
        Self {
            levels: [0.; 5],
            previous: [0.; 5],
            changed: Instant::now(),
        }
    }
}
impl Meter {
    fn levels(&self, now: Instant) -> [f32; 5] {
        let f = sample(
            LEVEL,
            now.saturating_duration_since(self.changed).as_secs_f32(),
        );
        std::array::from_fn(|i| self.previous[i] + (self.levels[i] - self.previous[i]) * f)
    }
    pub fn set(&mut self, rms: f32) -> bool {
        let v = ((rms - 0.002).max(0.) * 8.).sqrt().min(1.);
        if v == 0. && self.levels == [0.; 5] {
            return false;
        }
        let now = Instant::now();
        self.previous = self.levels(now);
        self.levels.rotate_left(1);
        self.levels[4] = v;
        self.changed = now;
        true
    }
    pub fn moving(&self) -> bool {
        self.changed.elapsed().as_secs_f32() < 0.11
    }
    pub fn wave(&self, reduced: bool) -> Div {
        let levels = if reduced {
            [0.; 5]
        } else {
            self.levels(Instant::now())
        };
        let mut icon = icon_box().gap(px(2.));
        for (v, h) in levels.into_iter().zip([6., 12., 19., 10., 5.]) {
            icon = icon.child(
                div()
                    .w(px(3.))
                    .h(px(h + (22. - h) * v))
                    .rounded_full()
                    .bg(rgb(MINT)),
            );
        }
        icon
    }
}
fn icon_box() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .w(px(24.))
        .h(px(24.))
        .items_center()
        .justify_center()
}
pub fn pulse(age: f32, reduced: bool) -> Div {
    let mut icon = icon_box().gap(px(3.));
    for i in 0..3 {
        let v = if reduced {
            0.
        } else {
            sample(PULSE, (age - i as f32 * 0.11).rem_euclid(0.9))
        };
        icon = icon.child(
            div()
                .w(px(4.))
                .rounded_full()
                .bg(rgb(MINT))
                .h(px(4. + 8. * v)),
        );
    }
    icon
}
pub fn mark(warning: bool, progress: f32) -> Div {
    icon_box()
        .text_size(px(19.))
        .text_color(rgb(if warning { WARNING } else { MINT }))
        .opacity(progress)
        .child(if warning { "!" } else { "✓" })
}

#[cfg(test)]
mod tests {
    use super::{Extent, sample};
    use crate::curves::*;
    use std::time::{Duration, Instant};
    #[test]
    fn interrupted_entry_freezes_and_fades_once() {
        let start = Instant::now();
        let leave = super::Departure(Some(start));
        let mut last = 0.;
        for ms in 0..=250 {
            let now = start + Duration::from_millis(ms);
            assert_eq!(leave.freeze(now), start);
            let v = leave.progress(now);
            assert!((last..=1.).contains(&v));
            last = v;
        }
        assert_eq!(leave.progress(start + super::EXIT), 1.);
        assert_eq!(leave.progress(start + super::EXIT / 2), 0.5);
    }
    #[test]
    fn silence_stops_meter_after_five_samples() {
        let mut meter = super::Meter::default();
        assert!(!meter.set(0.));
        assert!(meter.set(0.1));
        for _ in 0..5 {
            assert!(meter.set(0.));
        }
        assert!(!meter.set(0.));
        assert_eq!(
            meter.levels(Instant::now() + Duration::from_secs(1)),
            [0.; 5]
        );
    }

    #[test]
    fn phase_transition_never_reverses_or_restarts() {
        assert!(SETTLE.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(sample(SETTLE, -0.1), 0.);
        assert_eq!(sample(SETTLE, 0.3), 1.);
        assert_eq!(sample(SETTLE, 10.), 1.);
    }

    #[test]
    fn interrupted_and_reduced() {
        let mut height = Extent::new(54.);
        let now = Instant::now();
        assert_eq!(height.target(180., now, false), 54.);
        let mid = now + Duration::from_millis(80);
        let previous = height.at(mid);
        assert!(previous > 54. && previous < 180.);
        assert_eq!(height.target(240., mid, false), previous);
        assert_eq!(height.at(now + Duration::from_secs(1)), 240.);
        assert_eq!(height.target(54., mid, true), 54.);
        assert!(!height.moving(mid));
        for track in [EXPAND, RISE, ENTER, LEVEL, CHECK, CLOSE, SETTLE, REVEAL] {
            assert_eq!(sample(track, 0.), 0.);
            assert_eq!(sample(track, 1.), 1.);
        }
    }
}
