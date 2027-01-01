//! Keep navigation local to an overflowing answer. Never intercept dictation or approvals.
use super::{Panel, Phase, Progress, a2ui::Surface, inline::Inline};
use gpui::{Pixels, ScrollHandle, Size, point, px, size};
use std::{mem, time::Instant};

pub(super) fn envelope(screen: Size<Pixels>) -> Size<Pixels> {
    size(
        (screen.width - px(32.)).max(px(1.)).min(px(840.)),
        (screen.height * 0.78).floor() + px(crate::ink::TRAVEL),
    )
}

pub(super) fn content_height(scroll: &ScrollHandle) -> f32 {
    let Some(first) = scroll.bounds_for_item(0) else {
        return 0.;
    };
    // Direct children are the question, note, activity list and answer.
    (0..4)
        .filter_map(|i| scroll.bounds_for_item(i))
        .map(|b| f32::from(b.bottom() - first.top()))
        .fold(0., f32::max)
}

pub(super) fn direction(text: &str) -> Option<f32> {
    match text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .replace(' ', "")
        .as_str()
    {
        "다음페이지" => Some(1.),
        "이전페이지" => Some(-1.),
        _ => None,
    }
}
fn destination(offset: f32, height: f32, max: f32, direction: f32) -> f32 {
    (offset - direction * (height - 32.).max(1.)).clamp(-max, 0.)
}
pub(super) fn page(scroll: &ScrollHandle, dir: f32) {
    let y = destination(
        scroll.offset().y.into(),
        scroll.bounds().size.height.into(),
        scroll.max_offset().y.into(),
        dir,
    );
    scroll.set_offset(point(px(0.), px(y)));
}
pub(super) struct Previous {
    question: String,
    answer: String,
    progress: Progress,
    scroll: ScrollHandle,
    inline: Option<Inline>,
    surface: Option<Surface>,
}
impl Previous {
    pub fn take(p: &mut Panel) -> Self {
        Self {
            question: mem::take(&mut p.question),
            answer: mem::take(&mut p.answer),
            progress: mem::take(&mut p.progress),
            scroll: mem::take(&mut p.scroll),
            inline: p.inline.take(),
            surface: p.surface.take(),
        }
    }
    pub fn restore(self, p: &mut Panel, dir: f32) {
        page(&self.scroll, dir);
        p.question = self.question;
        p.answer = self.answer;
        p.progress = self.progress;
        p.scroll = self.scroll;
        p.inline = self.inline;
        p.surface = self.surface;
        p.phase = Phase::Answer;
        p.updated = Instant::now();
        p.measure = true;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_bounds_and_overlap() {
        assert_eq!(destination(0., 300., 800., 1.), -268.);
        assert_eq!(destination(-720., 300., 800., 1.), -800.);
        assert_eq!(destination(-20., 300., 800., -1.), 0.);
        assert_eq!(direction("다음 페이지."), Some(1.));
        assert_eq!(direction("이전페이지"), Some(-1.));
        assert_eq!(direction("다음 페이지 요약해 줘"), None);
        assert_eq!(direction("다음"), None);
    }
    #[test]
    fn screen_limits() {
        for (w, h) in [(480., 600.), (1280., 800.), (2560., 1440.)] {
            let bounds = envelope(size(px(w), px(h)));
            assert!(bounds.width <= px(840.) && bounds.width < px(w));
            assert!(bounds.height < px(h - 36.));
        }
    }
}
