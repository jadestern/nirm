use crate::ink::Ink;
// The compact surface is deliberately outside Panel. No audio lease or keyboard focus.
use super::threads::{HUB, Hub};
use crate::{app::Event, ink};
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};

#[derive(Default, PartialEq, Clone, Debug)]
pub(crate) struct Summary {
    running: Option<String>,
    held: Option<String>,
    waiting: usize,
    unread: usize,
    elapsed: String,
    latest: Option<(String, u64)>,
    warning: bool,
}
impl Summary {
    fn collect(h: &Hub) -> Self {
        let mut s = Self::default();

        for c in &h.chats {
            if c.viewing {
                continue;
            }
            if !c.pending.is_empty() {
                s.waiting += c.pending.len() - 1;
                if s.running.is_none() || c.waiting.is_some() || (!s.warning && c.id == h.active) {
                    s.elapsed = c.progress.time();
                    s.warning = c.waiting.is_some();
                    s.running = Some(c.id.clone());
                }
            }
            if !c.ledger.held.is_empty() {
                s.held.get_or_insert(c.id.clone());
                s.waiting += c.ledger.held.len();
            }

            s.unread += c.ledger.unread.len();
            if let Some((key, _, _)) = c.ledger.unread.back()
                && s.latest.as_ref().is_none_or(|(_, k)| key > k)
            {
                s.latest = Some((c.id.clone(), *key));
            }
        }
        s
    }
    fn actions(&self) -> Vec<(Mark, String, u64)> {
        let mut items = vec![];
        if let Some(id) = &self.running {
            items.push((Mark::Running, id.clone(), 0))
        }
        if self.waiting > 0
            && let Some(id) = self.held.as_ref().or(self.running.as_ref())
        {
            items.push((Mark::Waiting, id.clone(), 0))
        }
        if let Some((id, key)) = &self.latest {
            items.push((Mark::Unread, id.clone(), *key))
        }
        items
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Running,
    Waiting,
    Unread,
}
pub(crate) struct Badge {
    state: Summary,
    tx: async_channel::Sender<Event>,
}
impl Badge {
    pub async fn sync(
        handle: &mut Option<WindowHandle<Self>>,
        show: bool,
        tx: &async_channel::Sender<Event>,
        cx: &mut AsyncApp,
    ) {
        let state = if show {
            HUB.with_borrow(Summary::collect)
        } else {
            Summary::default()
        };
        let parts = state.actions().len();
        if let Some(h) = *handle {
            if h.update(cx, |badge, w, cx| {
                if badge.state == state {
                    return true;
                }
                if badge.state.width() != state.width() {
                    w.remove_window();
                    return false;
                }
                badge.state = state.clone();
                cx.notify();
                true
            })
            .unwrap_or(false)
            {
                return;
            }
            *handle = None;
        }
        if parts == 0 {
            return;
        }
        let tx = tx.clone();
        *handle = cx
            .update(move |cx| {
                let width = state.width().min(
                    cx.primary_display()
                        .map_or(376., |d| f32::from(d.bounds().size.width) - 16.),
                );
                let bounds = Bounds::centered(None, size(px(width), px(42.)), cx);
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
                            namespace: "nirm-activity".into(),
                            anchor: Anchor::BOTTOM,
                            exclusive_zone: Some(px(0.)),
                            margin: Some((px(0.), px(0.), px(ink::BOTTOM), px(0.))),
                            keyboard_interactivity: KeyboardInteractivity::None,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(|_| Self { state, tx }),
                )
            })
            .await
            .ok();
    }
}
pub(super) const SIDE: f32 = 122.;
pub(super) const STRIP: f32 = 52.;
pub(super) static EVENTS: std::sync::OnceLock<async_channel::Sender<Event>> =
    std::sync::OnceLock::new();

fn glyph(kind: Mark, tint: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, win, _| {
            let mut path = PathBuilder::stroke(px(1.65));
            let at = |x: f32, y: f32| b.origin + point(px(x), px(y));
            if kind == Mark::Unread {
                path.move_to(at(2., 14.));
                path.line_to(at(2., 5.));
                path.curve_to(at(5., 2.), at(2., 2.));
                path.line_to(at(15., 2.));
                path.curve_to(at(18., 5.), at(18., 2.));
                path.line_to(at(18., 12.));
                path.curve_to(at(15., 15.), at(18., 15.));
                path.line_to(at(9., 15.));
                path.line_to(at(4., 18.));
                path.line_to(at(4., 15.));
                path.curve_to(at(2., 14.), at(2., 15.));
                for x in [6., 10., 14.] {
                    path.move_to(at(x - 0.9, 8.5));
                    path.line_to(at(x + 0.9, 8.5));
                }
            } else {
                for i in 0..=48 {
                    let angle = std::f32::consts::TAU * i as f32 / 48.;
                    let p = at(10. + 8. * angle.cos(), 10. + 8. * angle.sin());
                    if i == 0 {
                        path.move_to(p)
                    } else {
                        path.line_to(p)
                    }
                }
                if kind == Mark::Waiting {
                    path.move_to(at(10., 5.));
                    path.line_to(at(10., 10.));
                    path.line_to(at(14., 12.));
                } else {
                    for (x, d) in [(6.5, 2.), (10., 4.), (13.5, 2.)] {
                        path.move_to(at(x, 10. - d));
                        path.line_to(at(x, 10. + d));
                    }
                }
            }
            if let Ok(p) = path.build() {
                win.paint_path(p, rgb(tint));
            }
        },
    )
    .size(px(20.))
    .flex_shrink_0()
}
impl Summary {
    pub(super) fn navigate(cmd: &str) -> bool {
        let s = Self::snapshot();
        let target = match cmd {
            "미확인열기" | "미확인답변" | "미확인답변열어줘" | "미확인답변보여줘" => {
                s.latest
            }
            "진행중열기" | "진행중인작업보여줘" => s.running.map(|id| (id, 0)),
            "대기열기" | "대기요청보여줘" => s.held.or(s.running).map(|id| (id, 0)),
            _ => return false,
        };
        if let Some((id, key)) = target
            && let Some(tx) = EVENTS.get()
        {
            let _ = tx.try_send(Event::Job(id, key, false));
        } else {
            crate::desktop::notify("해당하는 항목이 없습니다.");
        }
        true
    }
    pub(super) fn snapshot() -> Self {
        HUB.with_borrow(Self::collect)
    }
    pub(super) fn count(&self) -> usize {
        self.actions().len()
    }
    pub(super) fn width(&self) -> f32 {
        if self.count() == 0 {
            0.
        } else {
            12. + self
                .actions()
                .into_iter()
                .map(|(kind, _, _)| self.cell_width(kind) + 1.)
                .sum::<f32>()
        }
    }
    fn value(&self, kind: Mark) -> String {
        match kind {
            Mark::Running => self.elapsed.clone(),
            Mark::Waiting => self.waiting.to_string(),
            Mark::Unread => self.unread.to_string(),
        }
    }
    fn cell_width(&self, kind: Mark) -> f32 {
        50. + self
            .value(kind)
            .chars()
            .map(|c| if c.is_ascii() { 8. } else { 13. })
            .sum::<f32>()
    }
    pub(super) fn dock(
        &self,
        side: bool,
        width: f32,
        tx: Option<&async_channel::Sender<Event>>,
    ) -> Div {
        let mut row = div()
            .flex()
            .items_center()
            .justify_center()
            .w(px(width))
            .border_1()
            .border_color(rgb(ink::EDGE))
            .bg(rgb(ink::PANEL))
            .rounded(px(if side { 17. } else { 21. }))
            .when(side, |d| d.flex_col().h(px(5. + 37. * self.count() as f32)))
            .when(!side, |d| d.h(px(42.)));
        for (i, (kind, id, key)) in self.actions().into_iter().enumerate() {
            let tint = match kind {
                Mark::Running if self.warning => ink::WARNING,
                Mark::Running => ink::MINT,
                Mark::Waiting => 0xf1c484,
                Mark::Unread => 0xb9afff,
            };
            if i != 0 {
                row = row.child(
                    div()
                        .bg(rgb(ink::EDGE))
                        .when(side, |d| d.w(px(width - 26.)).h(px(1.)))
                        .when(!side, |d| d.w(px(1.)).h(px(16.))),
                );
            }
            let tx = tx.cloned();
            row = row.child(
                div()
                    .id(("activity", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(36.))
                    .w(px(if side {
                        width - 8.
                    } else {
                        self.cell_width(kind)
                    }))
                    .when(side, |d| d.justify_between().px(px(10.)))
                    .when(!side, |d| d.justify_center())
                    .rounded(px(if side { 13. } else { 18. }))
                    .when(tx.is_some(), |d| {
                        d.cursor_pointer().hover(|s| s.bg(rgb(ink::EDGE)))
                    })
                    .child(glyph(kind, tint))
                    .child(
                        div()
                            .type_style(ink::TIME)
                            .text_color(rgb(tint))
                            .child(self.value(kind)),
                    )
                    .on_click(move |_, _, _| {
                        if let Some(tx) = &tx {
                            let _ = tx.try_send(Event::Job(id.clone(), key, false));
                        }
                    }),
            );
        }
        row
    }
}
impl Render for Badge {
    fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.state
            .dock(false, w.viewport_size().width.into(), Some(&self.tx))
    }
}
#[::std::prelude::v1::test]
fn compact_surface_never_submits_or_exposes_content() {
    let mut h = Hub::default();
    assert!(Summary::collect(&h).actions().is_empty());
    let c = h.current();
    let id = c.id.clone();
    c.ledger
        .unread
        .push_back((7, "private".into(), "answer".into()));
    c.ledger
        .held
        .push_back((8, "never show".into(), "Codex".into()));
    let s = Summary::collect(&h);
    assert_eq!(
        s.actions(),
        vec![
            (Mark::Waiting, id.clone(), 0),
            (Mark::Unread, id.clone(), 7)
        ]
    );
    let c = h.current();
    c.ledger.held.clear();
    c.pending.push_back("secret".into());
    let s = Summary::collect(&h);
    assert_eq!(s.actions()[0].1, id);
    assert!(!format!("{s:?}").contains("secret"));
    assert_eq!(s.actions().len(), 2);
    assert_eq!(s.value(Mark::Unread), "1");
    h.current().ledger.unread.clear();
    let only = Summary::collect(&h);
    assert_eq!(only.value(Mark::Running), "0초");
    assert_eq!(only.actions()[0].0, Mark::Running);
    h.current().pending.clear();
    assert_eq!(Summary::collect(&h).width(), 0.);
}
