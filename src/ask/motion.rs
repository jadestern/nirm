//! All geometry is decorative. Timing never estimates model progress.
use crate::{
    curves::*,
    ink::{self, Ink, sample},
};
use gpui::{prelude::*, *};
use std::f32::consts::{PI, TAU};

fn glide(t: f32) -> f32 {
    sample(GLIDE, t.rem_euclid(1.4))
}
pub(super) fn reveal(item: Div, age: f32) -> Div {
    item.relative()
        .top(px(12. * (1. - sample(BLOOM, age))))
        .opacity(sample(REVEAL, age))
}

fn ribbon(t: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, win, _| {
            let w = f32::from(bounds.size.width);
            let center = f32::from(bounds.size.height) * 0.5;
            let phase = TAU * t / 2.8;
            let peak = 0.23 + 0.54 * glide(t * 0.5);
            let point_at = |x: f32, y: f32| bounds.origin + point(px(x * w), px(center + y));
            for layer in 0..6 {
                let i = layer as f32;
                let line = |x: f32| {
                    let envelope = (PI * x).sin().powi(2);
                    let height = (11. + 7. * glide(t - i * 0.08)) * envelope;
                    point_at(
                        x,
                        height
                            * ((x * TAU * 1.65 - phase + i * 0.43).sin() * 0.78
                                + (x * TAU * 3. + phase * 2. - i * 0.24).sin() * 0.27),
                    )
                };
                let mut path = PathBuilder::stroke(px(if layer == 0 { 2. } else { 1. }));
                path.move_to(line(0.));
                for k in 1..=128 {
                    path.line_to(line(k as f32 / 128.));
                }
                if let Ok(path) = path.build() {
                    let a = 0.94 - i * 0.14;
                    win.paint_path(
                        path,
                        linear_gradient(
                            90.,
                            linear_color_stop(rgb(ink::MINT).opacity(a), 0.),
                            linear_color_stop(rgb(0x77beda).opacity(a * 0.65), 1.),
                        ),
                    );
                }
                let pos = line((peak + i * 0.137).fract());
                let r = if layer == 0 { 2.7 } else { 1.6 };
                for (radius, alpha) in [(r * 3., 0.08), (r, 0.95)] {
                    win.paint_quad(
                        fill(
                            Bounds::new(
                                pos - point(px(radius), px(radius)),
                                size(px(radius * 2.), px(radius * 2.)),
                            ),
                            rgb(ink::MINT).opacity(alpha),
                        )
                        .corner_radii(px(radius)),
                    );
                }
            }
        },
    )
    .w_full()
    .h(px(52.))
    .flex_shrink_0()
}

pub(super) fn composing(age: f32, reduced: bool, card: bool) -> Div {
    let t = if reduced { 0.7 } else { age };
    let mut shell = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(12.))
        .px(px(16.))
        .py(px(10.))
        .bg(linear_gradient(
            112.,
            linear_color_stop(rgb(0x192726), 0.),
            linear_color_stop(rgb(ink::ACTION), 1.),
        ))
        .child(ribbon(t));
    if card {
        let mut row = div().flex().gap(px(8.));
        for i in 0..3 {
            let at = t - i as f32 * 0.075;
            let pulse = glide(at - 0.16 * i as f32);
            let cell = div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(7.))
                .rounded(px(8.))
                .p(px(10.))
                .bg(rgb(ink::PANEL).opacity(0.76))
                .child(
                    div()
                        .rounded_full()
                        .h(px(4.))
                        .w(relative(0.28 + 0.07 * i as f32))
                        .bg(rgb(ink::MINT).opacity(0.26 + pulse * 0.46)),
                )
                .child(
                    div()
                        .rounded_full()
                        .h(px(7.))
                        .w(relative(0.50 + 0.34 * pulse))
                        .bg(rgb(ink::TEXT).opacity(0.08 + 0.11 * pulse)),
                );
            row = row.child(reveal(cell, at));
        }
        shell = shell.child(row);
    }
    shell.child(
        div()
            .type_style(ink::LABEL)
            .text_color(rgb(ink::MUTED))
            .child(if card {
                "카드를 구성하고 있어요"
            } else {
                "답변을 기다리고 있어요"
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::{BLOOM, glide, sample};
    #[test]
    fn loop_and_arrival() {
        assert_eq!(sample(BLOOM, 1.), 1.);
        for i in -100..100 {
            let t = i as f32 / 60.;
            assert!((0.0..=1.0).contains(&glide(t)));
            assert!((glide(t) - glide(t + 1.4)).abs() < 0.00001);
        }
    }
}
