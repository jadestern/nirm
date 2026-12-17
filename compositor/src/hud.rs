//! Non-interactive compositor chrome, kept out of agent observations.
use cairo::{Context, FontSlant, FontWeight, Format, ImageSurface};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::{
    element::{
        memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
        Kind,
    },
    gles::GlesRenderer,
};
use smithay::utils::Transform;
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

pub struct Hud {
    buffer: MemoryRenderBuffer,
    width: i32,
    until: Instant,
}

fn line(c: &Context, value: &str, width: f64, y: f64, size: f64, bold: bool) -> Option<()> {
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
        .take(160)
        .collect();
    if c.text_extents(&text).ok()?.x_advance() > width - 42. {
        while !text.is_empty() && c.text_extents(&text).ok()?.x_advance() > width - 66. {
            text.pop();
        }
        text.push('…');
    }
    c.move_to(21., y);
    c.show_text(&text).ok()
}

impl Hud {
    pub fn new(stage: Stage, detail: &str, speech: &str, screen: i32) -> Option<Self> {
        let width = (screen - 24).clamp(120, 572);
        let w = width as f64;
        let mut image = ImageSurface::create(Format::ARgb32, width, 106).ok()?;
        let c = Context::new(&image).ok()?;
        let q = std::f64::consts::FRAC_PI_2;
        for (x, y, i) in [
            (w - 18., 18., -1.),
            (w - 18., 88., 0.),
            (18., 88., 1.),
            (18., 18., 2.),
        ] {
            c.arc(x, y, 16., i * q, (i + 1.) * q);
        }
        c.close_path();
        c.set_source_rgba(0.045, 0.065, 0.105, 0.98);
        c.fill_preserve().ok()?;
        c.set_source_rgba(0.55, 0.67, 0.8, 0.44);
        c.set_line_width(1.5);
        c.stroke().ok()?;
        let (label, seconds, rgb) = match stage {
            Stage::Listen => ("듣는 중", 12, (0.25, 0.93, 0.81)),
            Stage::Decode => ("인식 중", 32, (0.65, 0.73, 1.)),
            Stage::Run => ("실행 중", 10, (0.65, 0.73, 1.)),
            Stage::Done => ("완료", 5, (0.25, 0.93, 0.81)),
            Stage::Stop => ("중단", 5, (1., 0.68, 0.36)),
        };
        c.set_source_rgb(rgb.0, rgb.1, rgb.2);
        line(&c, &format!("NIRM    /    {label}"), w, 26., 13., true)?;
        c.set_source_rgb(0.98, 0.99, 1.);
        line(
            &c,
            if speech.is_empty() { detail } else { speech },
            w,
            57.,
            20.,
            true,
        )?;
        c.set_source_rgb(0.73, 0.80, 0.89);
        let sub = if speech.is_empty() {
            match stage {
                Stage::Listen => "한 문장만 듣습니다    ·    창을 바꾸면 취소",
                Stage::Decode => "마이크 꺼짐    ·    이 기기에서 처리 중",
                _ => "Super+M으로 다시 요청할 수 있습니다",
            }
        } else {
            detail
        };
        line(&c, sub, w, 85., 15., false)?;
        drop(c);
        let buffer = MemoryRenderBuffer::from_slice(
            &image.data().ok()?,
            Fourcc::Argb8888,
            (width, 106),
            1,
            Transform::Normal,
            None,
        );
        Some(Self {
            buffer,
            width,
            until: Instant::now() + Duration::from_secs(seconds),
        })
    }
    pub fn expired(&self) -> bool {
        Instant::now() >= self.until
    }
    pub fn element(
        &self,
        renderer: &mut GlesRenderer,
        w: i32,
        h: i32,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (((w - self.width) / 2) as f64, (h - 132).max(0) as f64),
            &self.buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        )
        .ok()
    }
}
