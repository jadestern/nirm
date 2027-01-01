//! Shape the full caption once per revision. Animate glyphs from that layout,
//! keeping every glyph in a grapheme cluster on the same clock.
use super::{REVEAL, RISE, sample};
use crate::ink;
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

pub const WIDE: f32 = 768.;
pub const CHROME: f32 = ink::HEADER + ink::FOOTER + 42.;
fn row_limit(height: f32) -> usize {
    (((height - CHROME) / ink::LIVE.line).floor() as usize).clamp(2, MAX_ROWS)
}
fn panel_width(text: &str, previous: f32, available: f32) -> f32 {
    // Keep the wider layout until this utterance clears to avoid reflow on corrections.
    let wide = !text.is_empty() && (previous > ink::WIDTH || text.chars().nth(72).is_some());
    (if wide { WIDE } else { ink::WIDTH }).min(available)
}
pub const MAX_ROWS: usize = 12;
const SIZE: f32 = ink::LIVE.size;
const TAIL: usize = 512;

fn tail(s: &str) -> &str {
    s.grapheme_indices(true)
        .rev()
        .nth(TAIL - 1)
        .map_or(s, |(i, _)| &s[i..])
}

fn matching(old: &str, new: &str) -> Vec<Option<usize>> {
    let left = old.graphemes(true).collect::<Vec<_>>();
    let right = new.graphemes(true).collect::<Vec<_>>();
    let mut map = vec![None; right.len()];
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &left, &right) {
        if op.tag() == similar::DiffTag::Equal {
            for (a, b) in op.old_range().zip(op.new_range()) {
                map[b] = Some(a);
            }
        }
    }
    map
}

#[derive(Clone, Copy)]
struct Pose {
    y: Pixels,
    alpha: f32,
    stable: f32,
}
impl Pose {
    fn blend(self, end: Self, t: f32) -> Self {
        Self {
            y: self.y + (end.y - self.y) * t,
            alpha: self.alpha + (end.alpha - self.alpha) * t,
            stable: self.stable + (end.stable - self.stable) * t,
        }
    }
}
struct Letter {
    cluster: usize,
    x: Pixels,
    font: FontId,
    id: GlyphId,
    emoji: bool,
    from: Pose,
    to: Pose,
    start: Instant,
}
impl Letter {
    fn exit(&mut self, now: Instant) {
        self.from = self.pose(now);
        self.to = self.from;
        self.to.y -= px(4.);
        self.to.alpha = 0.;
        self.start = now;
    }
    fn pose(&self, now: Instant) -> Pose {
        let age = now.saturating_duration_since(self.start).as_secs_f32();
        let t = if self.to.alpha == 0. {
            sample(REVEAL, age * 1.6)
        } else {
            sample(RISE, age)
        };
        self.from.blend(self.to, t)
    }
}

#[derive(Default)]
pub struct Lettering {
    text: String,
    split: usize,
    rows: usize,
    width: f32,
    limit: usize,
    clipped: bool,
    letters: Vec<Letter>,
    until: Option<Instant>,
}

fn delay(index: usize, count: usize) -> Duration {
    Duration::from_millis(
        (index as u64 * 18).min(106 * index as u64 / count.saturating_sub(1).max(1) as u64),
    )
}

impl Lettering {
    pub fn width(&self) -> f32 {
        self.width
    }
    fn content_width(&self) -> f32 {
        (self.width - 2. * (ink::INSET + 1.)).max(1.)
    }
    pub fn extra_height(&self) -> f32 {
        ink::LIVE.line * self.rows.saturating_sub(2) as f32
    }
    pub fn clipped(&self) -> bool {
        self.clipped
    }
    pub fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|end| end > now)
    }

    pub fn update(&mut self, text: &str, stable: usize, reduced: bool, now: Instant, win: &Window) {
        let visible = tail(text);
        let split = stable.saturating_sub(text.len() - visible.len());
        let view = win.viewport_size();
        let width = panel_width(visible, self.width, (f32::from(view.width) - 24.).max(1.));
        let limit = row_limit(view.height.into());
        if visible == self.text && self.split == split && self.width == width && self.limit == limit
        {
            return;
        }
        self.width = width;
        self.limit = limit;
        if visible.is_empty() {
            self.text.clear();
            self.rows = 0;
            self.clipped = false;
            self.split = 0;
            self.letters.retain(|g| !reduced && g.to.alpha > 0.);
            for g in &mut self.letters {
                g.exit(now);
            }
            self.until = None;
            return;
        }
        let run = TextRun {
            len: visible.len(),
            font: ink::LIVE.font(),
            color: rgb(ink::TEXT).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let Ok(lines) = win.text_system().shape_text(
            visible.to_owned().into(),
            px(SIZE),
            &[run],
            Some(px(self.content_width())),
            None,
        ) else {
            return;
        };
        if lines.is_empty() {
            return;
        }
        let total: usize = lines.iter().map(|l| 1 + l.wrap_boundaries().len()).sum();

        self.rows = total.min(limit);
        self.clipped = total > limit || visible.len() != text.len();
        let starts: Vec<_> = visible.grapheme_indices(true).map(|(i, _)| i).collect();
        let matched = matching(&self.text, visible);
        let opening = self.text.is_empty();
        self.text = visible.into();
        self.split = split;
        let mut old = std::mem::take(&mut self.letters);
        old.retain(|g| g.to.alpha > 0.);
        let mut new = Vec::new();
        let mut offset = 0;
        let mut row = 0;
        let skip = total - self.rows;
        for line in &lines {
            let mut wraps = line.wrap_boundaries().iter().peekable();
            let mut x0 = px(0.);
            let baseline = (px(ink::LIVE.line) + line.ascent() - line.descent()) / 2.;
            for (run_ix, run) in line.runs().iter().enumerate() {
                for (glyph_ix, g) in run.glyphs.iter().enumerate() {
                    if wraps
                        .peek()
                        .is_some_and(|w| w.run_ix == run_ix && w.glyph_ix == glyph_ix)
                    {
                        wraps.next();
                        x0 = g.position.x;
                        row += 1;
                    }
                    if row < skip {
                        continue;
                    }
                    let y = baseline
                        + px(if total == 1 {
                            ink::LIVE.line / 2.
                        } else {
                            ink::LIVE.line * (row - skip) as f32
                        });
                    let cluster = starts
                        .partition_point(|&i| i <= offset + g.index)
                        .saturating_sub(1);
                    let x = g.position.x - x0;
                    let to = Pose {
                        y: y + g.position.y,
                        alpha: 1.,
                        stable: if starts[cluster] < split { 1. } else { 0. },
                    };
                    let mut letter = Letter {
                        cluster,
                        x,
                        font: run.font_id,
                        id: g.id,
                        emoji: g.is_emoji,
                        from: to,
                        to,
                        start: now,
                    };
                    // Never drag a rewrapped word horizontally through other words.
                    if let Some(i) = old.iter().position(|p| {
                        Some(p.cluster) == matched[cluster]
                            && p.id == g.id
                            && p.font == run.font_id
                            && (p.x - x).abs() < px(0.5)
                    }) {
                        let prev = old.swap_remove(i);
                        letter.from = prev.pose(now);
                    } else {
                        letter.from.alpha = 0.;
                        letter.from.y += px(6.);
                        new.push(self.letters.len());
                    }
                    self.letters.push(letter);
                }
            }
            row += 1;
            offset += line.len() + 1;
        }
        let first = new.first().map_or(0, |&i| self.letters[i].cluster);
        let count = new
            .last()
            .map_or(0, |&i| self.letters[i].cluster.saturating_sub(first) + 1);
        let pause = if opening {
            70
        } else if old.is_empty() {
            0
        } else {
            36
        };
        for i in new {
            let g = &mut self.letters[i];
            g.start += Duration::from_millis(pause)
                + delay(g.cluster.saturating_sub(first).min(count - 1), count);
        }
        if reduced {
            for g in &mut self.letters {
                g.from = g.to;
            }
            self.until = None;
        } else {
            for mut g in old {
                g.exit(now);
                self.letters.push(g);
            }
            self.until = self
                .letters
                .iter()
                .map(|g| g.start + Duration::from_millis(218))
                .max();
        }
    }

    pub fn view(&self, now: Instant) -> impl IntoElement {
        let mut glyphs = vec![];
        let mut group = div()
            .relative()
            .w(px(self.content_width()))
            .h(px(2. * ink::LIVE.line + self.extra_height()))
            .flex_shrink_0()
            .overflow_hidden();
        for letter in &self.letters {
            let pose = letter.pose(now);
            if pose.alpha < 0.004 {
                continue;
            }
            let origin = point(letter.x, pose.y);
            let (font, id) = (letter.font, letter.id);
            if letter.emoji {
                group = group.child(
                    div().absolute().size_full().opacity(pose.alpha).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, win, _| {
                                let _ = win.paint_emoji(bounds.origin + origin, font, id, px(SIZE));
                            },
                        )
                        .size_full(),
                    ),
                );
            } else {
                let color = rgb(ink::MUTED)
                    .blend(rgb(ink::TEXT).opacity(pose.stable))
                    .opacity(pose.alpha);
                glyphs.push((origin, font, id, color));
            }
        }
        group.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, win, _| {
                    win.paint_layer(|win| {
                        for (offset, font, id, color) in glyphs {
                            let _ = win.paint_glyph(
                                bounds.origin + offset,
                                font,
                                id,
                                px(SIZE),
                                color.into(),
                            );
                        }
                    })
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, TAIL, delay, matching, tail};
    #[test]
    fn paragraph_and_list_share_screen_limit() {
        use super::*;
        assert_eq!(row_limit(CHROME + ink::LIVE.line * 7.), 7);
        assert_eq!(row_limit(1000.), MAX_ROWS);
        assert_eq!(row_limit(0.), 2);
        let paragraph = "한".repeat(90);
        assert_eq!(panel_width(&paragraph, ink::WIDTH, WIDE), WIDE);
        assert_eq!(panel_width("정정", WIDE, WIDE), WIDE);
        assert_eq!(panel_width("", WIDE, WIDE), ink::WIDTH);
        assert_eq!(panel_width(&paragraph, WIDE, 430.), 430.);
    }
    #[test]
    fn keep_clusters_and_unchanged_suffix() {
        assert_eq!(matching("월요일", "화요일"), vec![None, Some(1), Some(2)]);
        assert_eq!(matching("한👩‍💻", "한👩‍💻글"), vec![Some(0), Some(1), None]);
        let long = format!("앞{}", "👩‍💻".repeat(TAIL));
        assert_eq!(tail(&long), "👩‍💻".repeat(TAIL));
    }
    #[test]
    fn bounded_stagger() {
        for n in 1..=TAIL {
            assert!(delay(n - 1, n) <= Duration::from_millis(106));
        }
        assert_eq!(delay(0, 1), Duration::ZERO);
        assert_eq!(delay(1, 5), Duration::from_millis(18));
    }
}
