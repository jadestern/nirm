//! Keep navigation local to an overflowing answer. Never intercept dictation or approvals.
use super::{Panel, Phase, Progress, a2ui::Surface, inline::Inline};
use gpui::{Pixels, ScrollHandle, Size, point, px, size};
use std::{mem, time::Instant};

pub(super) fn envelope(screen: Size<Pixels>) -> Size<Pixels> {
    size(
        (screen.width - px(32.)).max(px(1.)).min(px(840.)),
        (screen.height - px(crate::ink::BOTTOM - crate::ink::TRAVEL + 20.))
            .max(px(1.))
            .floor(),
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
    let compact = text
        .trim()
        .trim_end_matches(['.', '!', '?', '。'])
        .trim()
        .replace(' ', "");
    match compact
        .strip_prefix("스크롤")
        .unwrap_or(&compact)
        .trim_end_matches("스크롤")
    {
        "맨아래" | "맨아래로" | "맨밑으로" | "끝까지내려줘" => Some(2.),
        "맨위" | "맨위로" | "맨위로올려줘" => Some(-2.),
        "다음페이지" | "다음쪽" | "아래" | "아래로" | "내려줘" | "아래로내려줘" => {
            Some(1.)
        }
        "이전페이지" | "이전쪽" | "위" | "위로" | "올려줘" | "위로올려줘" => {
            Some(-1.)
        }
        _ => None,
    }
}
fn destination(offset: f32, height: f32, max: f32, direction: f32) -> f32 {
    if max <= 0. || direction == -2. {
        return 0.;
    }
    if direction == 2. {
        return -max;
    }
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
impl Panel {
    pub(super) fn turn_page(&mut self, dir: f32, cx: &mut gpui::Context<Self>) {
        self.updated = Instant::now();
        self.glide = None;
        let from = f32::from(self.scroll.offset().y);
        let to = destination(
            from,
            self.scroll.bounds().size.height.into(),
            self.scroll.max_offset().y.into(),
            dir,
        );
        if self.reduced || from == to {
            page(&self.scroll, dir);
            cx.notify();
            return;
        }
        let started = Instant::now();
        self.glide = Some(cx.spawn(async move |weak, cx| {
            let mut last = from;
            loop {
                async_io::Timer::after(std::time::Duration::from_millis(16)).await;
                let t = crate::ink::sample(
                    crate::curves::READER_SHIFT,
                    started.elapsed().as_secs_f32(),
                );
                if weak
                    .update(cx, |p, cx| {
                        if p.phase != Phase::Answer
                            || (f32::from(p.scroll.offset().y) - last).abs() > 1.
                        {
                            return true;
                        }
                        last = from + (to - from) * t;
                        p.scroll.set_offset(point(px(0.), px(last)));
                        cx.notify();
                        t >= 1.
                    })
                    .unwrap_or(true)
                {
                    break;
                }
            }
        }));
    }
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
        for (cmd, dir, end) in [
            ("스크롤 맨 아래로.", 2., -800.),
            ("맨 위로", -2., 0.),
            ("아래로 스크롤", 1., -668.),
            ("스크롤 올려 줘", -1., -132.),
        ] {
            assert_eq!(direction(cmd), Some(dir));
            assert_eq!(destination(-400., 300., 800., dir), end);
            assert_eq!(destination(0., 300., 0., dir), 0.);
        }
    }
    #[test]
    fn screen_limits() {
        for (w, h) in [(480., 600.), (1280., 800.), (2560., 1440.)] {
            let bounds = envelope(size(px(w), px(h)));
            assert!(bounds.width <= px(840.) && bounds.width < px(w));
            assert_eq!(bounds.height, px(h - 40.));
        }
    }
}
