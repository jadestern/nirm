//! Native multiline review, with an explicit selection for every dictionary edit.
use crate::text::{self, Pair, SPELL, TERMS};
use anyhow::{Result, ensure};
use gpui::{
    layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions},
    prelude::*,
    *,
};
use gpui_component::{
    Root,
    input::{InputEvent, Textarea, TextareaState},
};
use std::{cell::Cell, collections::HashSet, rc::Rc, time::Instant};

pub struct Guard {
    pub edited: Cell<Instant>,
    pub dirty: Cell<bool>,
}
pub struct Sheet {
    pub handle: WindowHandle<Root>,
    pub guard: Rc<Guard>,
}
impl Sheet {
    pub fn close(&self, cx: &mut AsyncApp) {
        let _ = self.handle.update(cx, |_, w, _| w.remove_window());
    }
    pub async fn open(
        cx: &mut AsyncApp,
        original: String,
        recent: bool,
        warning: bool,
        term: bool,
    ) -> Result<Self> {
        let guard = Rc::new(Guard {
            edited: Cell::new(Instant::now()),
            dirty: Cell::new(!recent || warning),
        });
        let state = guard.clone();
        let handle = cx
            .update(move |cx| {
                let bounds = Bounds::centered(
                    None,
                    size(
                        px(if term { 480. } else { 760. }),
                        px(if term { 218. } else { 540. }),
                    ),
                    cx,
                );
                let kind = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                    WindowKind::LayerShell(LayerShellOptions {
                        namespace: "stt-review".into(),
                        anchor: Anchor::TOP | Anchor::RIGHT,
                        margin: Some((px(28.), px(24.), px(0.), px(0.))),
                        keyboard_interactivity: KeyboardInteractivity::OnDemand,
                        ..Default::default()
                    })
                } else {
                    WindowKind::Normal
                };
                cx.open_window(
                    WindowOptions {
                        kind,
                        titlebar: None,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_background: WindowBackgroundAppearance::Transparent,
                        ..Default::default()
                    },
                    move |win, cx| {
                        let view = cx
                            .new(|cx| Review::new(original, recent, warning, term, state, win, cx));
                        cx.new(|cx| Root::new(view, win, cx))
                    },
                )
            })
            .await?;
        Ok(Self { handle, guard })
    }
}
struct Review {
    edit: Entity<TextareaState>,
    dictionary: Entity<TextareaState>,
    guard: Rc<Guard>,
    original: String,
    baseline: String,
    saved: String,
    notice: String,
    heading: String,
    pairs: Vec<Pair>,
    ignored: HashSet<Pair>,
    term: bool,
    dict: bool,
    tools: bool,
    learn: bool,
}
#[derive(Clone, Copy)]
enum Action {
    Close,
    Copy,
    Learn,
    Reset,
    Tools,
    Dict,
    Apply,
    Polish,
    List,
    Register,
    Save,
    Choice(usize),
}
impl Review {
    fn new(
        original: String,
        recent: bool,
        warning: bool,
        term: bool,
        guard: Rc<Guard>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved = text::read(SPELL).unwrap_or_default();
        let rules = text::rules(&saved).unwrap_or_default();
        let baseline = original
            .lines()
            .map(|line| {
                if recent {
                    text::for_input(&text::spell(&text::polish(line), &rules))
                } else {
                    text::spell(line, &rules)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let edit = cx.new(|cx| {
            TextareaState::new(win, cx)
                .rows(if term { 1 } else { 10 })
                .default_value(baseline.clone())
        });
        let dictionary = cx.new(|cx| {
            TextareaState::new(win, cx)
                .rows(10)
                .default_value(saved.clone())
        });
        for e in [&edit, &dictionary] {
            cx.subscribe_in(e, win, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.guard.dirty.set(true);
                    this.guard.edited.set(Instant::now());
                    this.notice.clear();
                    this.detect(cx);
                    cx.notify();
                }
            })
            .detach();
        }
        let heading = if term {
            "용어 등록".into()
        } else if recent {
            format!("최근 받아쓰기  {}문장", original.lines().count())
        } else {
            "초안 검토".into()
        };
        let notice = if warning {
            "입력이 중단된 구간이 있습니다. 원래 입력창과 비교하세요."
        } else {
            ""
        }
        .into();
        Self {
            edit,
            dictionary,
            guard,
            original,
            baseline,
            saved,
            heading,
            notice,
            pairs: vec![],
            ignored: HashSet::new(),
            term,
            dict: false,
            tools: false,
            learn: true,
        }
    }
    fn can_learn(&self, cx: &App) -> bool {
        let [pair] = self.pairs.as_slice() else {
            return false;
        };
        !self.ignored.contains(pair)
            && self.saved == self.dictionary.read(cx).value().as_ref()
            && text::copy_candidate(&self.baseline, &self.edit.read(cx).value(), pair)
    }
    fn detect(&mut self, cx: &App) {
        let rules = text::rules(&self.saved).unwrap_or_default();
        self.pairs = text::candidates(&self.baseline, &self.edit.read(cx).value())
            .into_iter()
            .filter(|(a, b)| !rules.iter().any(|(k, _)| k == a || k == b))
            .collect();
    }
    fn set(&self, value: String, w: &mut Window, cx: &mut Context<Self>) {
        self.edit.update(cx, |s, c| s.set_value(value, w, c));
    }
    fn apply(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        self.guard.edited.set(Instant::now());
        let value = self.edit.read(cx).value().to_string();
        let raw = self.dictionary.read(cx).value().to_string();
        match a {
            Action::Choice(i) => {
                if let Some(pair) = self.pairs.get(i)
                    && !self.ignored.remove(pair)
                {
                    self.ignored.insert(pair.clone());
                }
            }
            Action::Close => w.remove_window(),
            Action::Learn => self.learn = !self.learn,
            Action::Copy => {
                ensure!(!value.trim().is_empty(), "복사할 문장이 없습니다.");
                if self.learn && self.can_learn(cx) {
                    self.apply(Action::Register, w, cx)?;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                w.remove_window();
            }
            Action::Reset => {
                self.baseline = self.original.clone();
                self.set(self.original.clone(), w, cx);
                self.ignored.clear();
                self.detect(cx);
            }
            Action::Tools => {
                self.tools = !self.tools;
                self.dict = false;
            }
            Action::Dict => {
                self.dict = !self.dict;
                self.tools = false;
                self.guard.dirty.set(true);
            }
            Action::Save if self.term => {
                let word = value.trim();
                ensure!(
                    !word.is_empty()
                        && word.chars().count() <= 40
                        && !word.chars().any(char::is_control)
                        && word.chars().any(char::is_alphanumeric),
                    "40자 이내의 용어를 적어 주세요."
                );
                let old = text::read(TERMS)?;
                let mut terms = if old.is_empty() {
                    serde_json::Map::new()
                } else {
                    serde_json::from_str(&old)?
                };
                terms
                    .entry(word.to_string())
                    .or_insert(serde_json::json!(2));
                text::save(TERMS, &old, &serde_json::to_string_pretty(&terms)?)?;
                crate::desktop::notify("용어를 저장했습니다.");
                w.remove_window();
            }
            Action::Save | Action::Register => {
                let mut next = raw.clone();
                if matches!(a, Action::Register) {
                    ensure!(raw == self.saved, "편집한 표기 사전을 먼저 저장하세요.");
                    let selected: Vec<_> = self
                        .pairs
                        .iter()
                        .filter(|p| !self.ignored.contains(*p))
                        .collect();
                    ensure!(!selected.is_empty(), "등록할 단어나 구절을 선택하세요.");
                    for (src, dst) in selected {
                        if !next.is_empty() && !next.ends_with('\n') {
                            next.push('\n');
                        }
                        next.push_str(&format!("{src} => {dst}"));
                    }
                }
                let rules = text::rules(&next)?;
                text::save(SPELL, &self.saved, &next)?;
                self.saved = next.clone();
                self.dict = false;
                self.ignored.clear();
                self.dictionary.update(cx, |s, c| s.set_value(next, w, c));
                self.baseline = value
                    .lines()
                    .map(|l| text::spell(l, &rules))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.set(self.baseline.clone(), w, cx);
                self.detect(cx);
                self.notice = "저장했습니다. 다음 받아쓰기에도 적용됩니다.".into();
            }
            Action::Apply | Action::List | Action::Polish => {
                let rules = text::rules(&self.saved)?;
                let updated = value
                    .lines()
                    .map(|l| {
                        if text::warning(l) {
                            l.into()
                        } else {
                            match a {
                                Action::Apply => text::spell(l, &rules),
                                Action::List => text::list(l),
                                _ => text::polish(l),
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                self.set(updated, w, cx);
            }
        }
        Ok(())
    }
    fn act(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) {
        self.notice.clear();
        if let Err(e) = self.apply(a, w, cx) {
            self.notice = e.to_string()
        }
        cx.notify();
    }
    fn button(
        &self,
        label: impl Into<SharedString>,
        action: Action,
        primary: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let label = label.into();
        div()
            .id(label.clone())
            .rounded(px(8.))
            .px(px(12.))
            .py(px(8.))
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .bg(rgb(if primary { 0x00756d } else { 0xe3ecee }))
            .text_color(rgb(if primary { 0xffffff } else { 0x253d49 }))
            .hover(move |d| d.bg(rgb(if primary { 0x00615b } else { 0xd4e4e6 })))
            .on_click(cx.listener(move |this, _, w, c| this.act(action, w, c)))
            .child(label)
    }
}
impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(5.)).h(px(22.)).rounded_full().bg(rgb(0x00756d)))
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::BOLD)
                    .child(self.heading.clone()),
            )
            .child(div().flex_1());
        if !self.term {
            header = header
                .child(self.button("문장 정리", Action::Tools, self.tools, cx))
                .child(self.button("표기 사전", Action::Dict, self.dict, cx));
        }
        let mut pane = div()
            .size_full()
            .bg(rgb(0xf8fbfb))
            .border_1()
            .border_color(rgb(0xd3dfe3))
            .rounded(px(16.))
            .p(px(22.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .font_family("IBM Plex Sans KR")
            .text_size(px(14.))
            .text_color(rgb(0x18303a))
            .child(header)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, c| {
                if e.keystroke.key == "escape" {
                    this.act(Action::Close, w, c)
                }
                if e.keystroke.modifiers.control && e.keystroke.key == "s" {
                    this.act(
                        if this.term || this.dict {
                            Action::Save
                        } else {
                            Action::Register
                        },
                        w,
                        c,
                    );
                }
            }));
        if self.tools {
            pane = pane.child(
                div()
                    .flex()
                    .gap_2()
                    .child(self.button("반복·추임새 정리", Action::Polish, false, cx))
                    .child(self.button("목록 정리", Action::List, false, cx))
                    .child(self.button("사전 적용", Action::Apply, false, cx)),
            );
        }
        let hint = if self.dict {
            "한 줄에 하나씩 ‘원문 => 표기’ 형식으로 적어 주세요."
        } else if self.term {
            "음성 인식에 사용할 단어나 짧은 구절을 적어 주세요."
        } else {
            "문장에서 표기를 고치고 등록할 항목을 선택하세요. 10분 동안 편집하지 않으면 사라집니다."
        };
        pane = pane.child(
            div()
                .text_color(rgb(if self.notice.is_empty() {
                    0x526a77
                } else {
                    0xa74b15
                }))
                .child(if self.notice.is_empty() {
                    hint.to_string()
                } else {
                    self.notice.clone()
                }),
        );
        let height = if self.term {
            48.
        } else if self.tools {
            222.
        } else if self.dict {
            310.
        } else {
            276.
        };
        pane = pane.child(
            Textarea::new(if self.dict {
                &self.dictionary
            } else {
                &self.edit
            })
            .h(px(height))
            .aria_label("받아쓰기 편집"),
        );
        let mut footer = div().flex().items_center().gap_2();
        if self.dict || self.term {
            footer = footer
                .child(div().flex_1())
                .child(self.button("닫기", Action::Close, false, cx))
                .child(self.button("저장", Action::Save, true, cx));
        } else {
            let mut choices = div()
                .id("pairs")
                .flex_1()
                .flex()
                .gap(px(6.))
                .overflow_x_scroll();
            for (i, p) in self.pairs.iter().enumerate() {
                let on = !self.ignored.contains(p);
                choices = choices.child(div().flex_shrink_0().child(self.button(
                    format!("{} {} → {}", if on { "✓" } else { "○" }, p.0, p.1),
                    Action::Choice(i),
                    on,
                    cx,
                )));
            }
            let any = self.pairs.iter().any(|p| !self.ignored.contains(p));
            if self.pairs.is_empty() {
                choices = choices.child(div().text_color(rgb(0x607580)).pt_2().child(
                    if self.baseline == self.edit.read(cx).value().as_ref() {
                        "표기를 고치면 여기에 표시됩니다."
                    } else {
                        "등록할 수 있는 교체가 없습니다. 표기 사전에서 직접 추가하세요."
                    },
                ));
            }
            pane = pane.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(choices)
                    .when(any, |d| {
                        d.child(self.button("사전에 등록", Action::Register, true, cx))
                    }),
            );
            footer = footer
                .child(self.button("원문 복원", Action::Reset, false, cx))
                .when(self.can_learn(cx), |d| {
                    d.child(self.button(
                        if self.learn {
                            "✓ 복사 시 자동 등록"
                        } else {
                            "○ 복사 시 자동 등록"
                        },
                        Action::Learn,
                        self.learn,
                        cx,
                    ))
                })
                .child(div().flex_1())
                .child(self.button("닫기", Action::Close, false, cx))
                .child(self.button("전체 복사 후 닫기", Action::Copy, true, cx));
        }
        pane.child(div().flex_1()).child(footer)
    }
}
