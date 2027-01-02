// The compact surface is deliberately outside Panel. No audio lease or keyboard focus.
use super::threads::{HUB, Hub};
use crate::{
    app::Event,
    ink::{self, Ink},
};
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};

#[derive(Default, PartialEq, Clone, Debug)]
pub(crate) struct Summary {
    running: Option<(String, String)>,
    held: Option<String>,
    waiting: usize,
    unread: usize,
    latest: Option<(String, u64)>,
    warning: bool,
}
impl Summary {
    fn collect(h: &Hub) -> Self {
        let mut s = Self::default();
        let mut count = 0;
        for c in &h.chats {
            if c.viewing {
                continue;
            }
            if !c.pending.is_empty() {
                count += 1;
                s.waiting += c.pending.len() - 1;
                if s.running.is_none() || c.waiting.is_some() || (!s.warning && c.id == h.active) {
                    let label = if c.waiting.is_some() {
                        "승인 대기"
                    } else if c.progress.since() >= 30 {
                        "응답 대기"
                    } else {
                        "진행 중"
                    };
                    s.warning = c.waiting.is_some();
                    s.running = Some((c.id.clone(), format!("{label}  {}", c.progress.time())));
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
        if count > 1
            && let Some((_, label)) = &mut s.running
        {
            *label = format!("진행 {count}건");
        }
        s
    }
    fn actions(&self) -> Vec<(String, String, u64)> {
        let mut items = vec![];
        if let Some((id, label)) = &self.running {
            items.push((label.clone(), id.clone(), 0))
        }
        if self.waiting > 0
            && let Some(id) = self.held.as_ref().or(self.running.as_ref().map(|r| &r.0))
        {
            items.push((format!("대기 {}", self.waiting), id.clone(), 0));
        }
        if let Some((id, key)) = &self.latest {
            items.push((format!("미확인 {}", self.unread), id.clone(), *key));
        }
        items
    }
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
                if badge.state.actions().len() != parts {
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
                let width = match parts {
                    1 if state.running.is_none() => 154.,
                    1 => 204.,
                    2 => 282.,
                    _ => 352.,
                };
                let bounds = Bounds::centered(None, size(px(width), px(40.)), cx);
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
impl Render for Badge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let accent = if self.state.warning {
            ink::WARNING
        } else {
            ink::MINT
        };
        let mut pill = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(rgb(ink::EDGE))
            .bg(rgb(ink::PANEL))
            .type_style(ink::LABEL)
            .child(div().size(px(7.)).rounded_full().bg(rgb(accent)));
        for (i, (label, id, key)) in self.state.actions().into_iter().enumerate() {
            let tx = self.tx.clone();
            if i > 0 {
                pill = pill.child(div().w(px(1.)).h(px(14.)).bg(rgb(ink::EDGE)))
            }
            pill = pill.child(
                div()
                    .id(("activity", i))
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(rgb(if key != 0 {
                        ink::MINT
                    } else if i == 0 {
                        accent
                    } else {
                        ink::TEXT
                    }))
                    .hover(|s| s.bg(rgb(ink::EDGE)))
                    .child(format!("{label}  ›"))
                    .on_click(move |_, _, _| {
                        let _ = tx.try_send(Event::Job(id.clone(), key, false));
                    }),
            );
        }
        pill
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
            ("대기 1".into(), id.clone(), 0),
            ("미확인 1".into(), id.clone(), 7)
        ]
    );
    let c = h.current();
    c.ledger.held.clear();
    c.pending.push_back("secret".into());
    let s = Summary::collect(&h);
    assert_eq!(s.actions()[0].1, id);
    assert!(!format!("{s:?}").contains("secret"));
    assert_eq!(s.actions().len(), 2);
}
