//! The transcript belongs to the compositor, never to the client's framebuffer.
use cairo::{Context, FontSlant, FontWeight, Format, ImageSurface, LineCap};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::{
    element::{
        memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
        Kind,
    },
    gles::GlesRenderer,
};
use smithay::utils::{Logical, Point, Size, Transform};
use std::time::{Duration, Instant};

#[derive(serde::Serialize, serde::Deserialize, Debug, Copy, Clone)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Listen,
    Decode,
    Run,
    Done,
    Stop,
}

pub enum Hit {
    History,
    Dismiss,
}

pub struct Hud {
    buffer: MemoryRenderBuffer,
    width: i32,
    stage: Stage,
    detail: String,
    speech: String,
    until: Option<Instant>,
}

const HEIGHT: i32 = 78;
const BOTTOM: i32 = 22;

fn line(c: &Context, value: &str, x: f64, limit: f64, y: f64, size: f64, bold: bool) -> Option<()> {
    c.select_font_face(
        "Noto Sans CJK KR",
        FontSlant::Normal,
        if bold {
            FontWeight::Bold
        } else {
            FontWeight::Normal
        },
    );
    c.set_font_size(size);
    let mut text: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(180)
        .collect();
    if c.text_extents(&text).ok()?.x_advance() > limit - x {
        while !text.is_empty() && c.text_extents(&text).ok()?.x_advance() > limit - x - size - 2. {
            text.pop();
        }
        text.push('…');
    }
    c.move_to(x, y);
    c.show_text(&text).ok()
}

fn position(width: i32, screen: Size<i32, Logical>) -> (i32, i32) {
    ((screen.w - width) / 2, (screen.h - HEIGHT - BOTTOM).max(0))
}

impl Hud {
    pub fn new(stage: Stage, detail: &str, speech: &str, screen: i32) -> Option<Self> {
        let width = Self::width_for(screen);
        let w = width as f64;
        let mut image = ImageSurface::create(Format::ARgb32, width, HEIGHT).ok()?;
        let c = Context::new(&image).ok()?;
        let q = std::f64::consts::FRAC_PI_2;
        for (x, y, i) in [
            (w - 18., 18., -1.),
            (w - 18., 60., 0.),
            (18., 60., 1.),
            (18., 18., 2.),
        ] {
            c.arc(x, y, 16., i * q, (i + 1.) * q);
        }
        c.close_path();
        c.set_source_rgba(0.052, 0.069, 0.094, 0.985);
        c.fill_preserve().ok()?;
        c.set_source_rgba(0.64, 0.74, 0.86, 0.36);
        c.set_line_width(1.2);
        c.stroke().ok()?;
        let sticky = matches!(stage, Stage::Done | Stage::Stop) && !speech.is_empty();
        let (seconds, (r, g, b)) = match stage {
            Stage::Listen => (12, (0.37, 0.91, 0.78)),
            Stage::Decode | Stage::Run => (32, (0.64, 0.75, 1.)),
            Stage::Done => (5, (0.47, 0.93, 0.80)),
            Stage::Stop => (5, (1., 0.71, 0.40)),
        };
        c.set_source_rgba(r, g, b, 0.13);
        c.arc(36., 39., 18., 0., 4. * q);
        c.fill().ok()?;
        c.set_source_rgb(r, g, b);
        c.set_line_cap(LineCap::Round);
        c.set_line_width(2.4);
        match stage {
            Stage::Done => {
                c.move_to(28.5, 39.);
                c.line_to(34., 44.);
                c.line_to(43.5, 33.);
            }
            Stage::Stop => {
                c.move_to(36., 31.);
                c.line_to(36., 40.);
                c.move_to(36., 46.);
                c.line_to(36., 46.2);
            }
            Stage::Listen => {
                for (i, h) in [3., 7., 10., 5., 3.].iter().enumerate() {
                    let x = 28. + 4. * i as f64;
                    c.move_to(x, 39. - h);
                    c.line_to(x, 39. + h);
                }
            }
            _ => {
                for x in [30., 36., 42.] {
                    c.move_to(x, 39.);
                    c.line_to(x, 39.3);
                }
            }
        }
        c.stroke().ok()?;
        let limit = if sticky { w - 106. } else { w - 20. };
        let (main, secondary) = match stage {
            Stage::Listen if speech.is_empty() => {
                ("말씀하세요", "한 문장이 끝나면 마이크가 꺼집니다")
            }
            Stage::Listen => (speech, "듣는 중"),
            Stage::Decode if speech.is_empty() => ("잠시만요", "마이크가 꺼졌습니다"),
            Stage::Decode => (speech, "마이크 꺼짐"),
            _ if speech.is_empty() => (detail, ""),
            _ => (speech, detail),
        };
        c.set_source_rgb(0.96, 0.98, 1.);
        line(
            &c,
            main,
            68.,
            limit,
            if secondary.is_empty() { 45. } else { 34. },
            18.,
            true,
        )?;
        c.set_source_rgb(0.68, 0.75, 0.83);
        line(&c, secondary, 68., limit, 57., 13., false)?;
        if sticky {
            c.set_source_rgba(0.72, 0.78, 0.87, 0.25);
            c.set_line_width(1.);
            c.move_to(w - 94., 23.);
            c.line_to(w - 94., 55.);
            c.stroke().ok()?;
            c.set_source_rgb(0.78, 0.84, 0.90);
            line(&c, "기록", w - 79., w - 40., 44., 14., false)?;
            c.set_line_width(1.7);
            c.move_to(w - 33., 34.);
            c.line_to(w - 23., 44.);
            c.move_to(w - 23., 34.);
            c.line_to(w - 33., 44.);
            c.stroke().ok()?;
        }
        drop(c);
        let buffer = MemoryRenderBuffer::from_slice(
            &image.data().ok()?,
            Fourcc::Argb8888,
            (width, HEIGHT),
            1,
            Transform::Normal,
            None,
        );
        Some(Self {
            buffer,
            width,
            stage,
            detail: detail.to_owned(),
            speech: speech.to_owned(),
            until: (!sticky).then(|| Instant::now() + Duration::from_secs(seconds)),
        })
    }

    fn width_for(screen: i32) -> i32 {
        (screen - 20).clamp(168, 548)
    }

    pub fn resize(&mut self, screen: i32) {
        if self.width != Self::width_for(screen) {
            if let Some(mut resized) = Self::new(self.stage, &self.detail, &self.speech, screen) {
                resized.until = self.until;
                *self = resized;
            }
        }
    }

    pub fn expired(&self) -> bool {
        self.until.is_some_and(|t| Instant::now() >= t)
    }
    pub fn persistent(&self) -> bool {
        self.until.is_none()
    }
    pub fn hit(&self, screen: Size<i32, Logical>, point: Point<f64, Logical>) -> Option<Hit> {
        let (x, y) = position(self.width, screen);
        let (u, v) = (point.x - x as f64, point.y - y as f64);
        if !self.persistent()
            || !(0.0..self.width as f64).contains(&u)
            || !(0.0..HEIGHT as f64).contains(&v)
        {
            return None;
        }
        Some(if u >= (self.width - 45) as f64 {
            Hit::Dismiss
        } else {
            Hit::History
        })
    }

    pub fn element(
        &self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let (x, y) = position(self.width, (w, h).into());
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (x as f64, y as f64),
            &self.buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transcript_outlives_the_status_and_has_a_separate_dismiss_target() {
        let mut h = Hud::new(Stage::Stop, "지원하지 않는 표현", "전체 광명.", 1080).unwrap();
        let size = (1080, 764).into();
        assert!(h.persistent());
        assert!(matches!(
            h.hit(size, (782., 705.).into()),
            Some(Hit::Dismiss)
        ));
        assert!(matches!(
            h.hit(size, (745., 705.).into()),
            Some(Hit::History)
        ));
        assert!(h.hit(size, (745., 500.).into()).is_none());
        h.resize(360);
        assert!(matches!(
            h.hit((360, 764).into(), (322., 705.).into()),
            Some(Hit::Dismiss)
        ));
        assert!(!Hud::new(Stage::Decode, "", "임시", 1080)
            .unwrap()
            .persistent());
        assert!(!Hud::new(Stage::Done, "두 단계 완료", "", 1080)
            .unwrap()
            .persistent());
    }
}
