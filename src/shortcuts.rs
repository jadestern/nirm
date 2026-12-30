//! Native local snippet editor. Editing never sends anything to an input context.
use crate::usage::{self, Key};
use crate::{
    review::{Guard, Sheet},
    snippets::{Book, FILE, Snippet},
};
use anyhow::{Result, ensure};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use std::{rc::Rc, time::Instant};

pub async fn open(cx: &mut AsyncApp) -> Result<Sheet> {
    let book = Book::load(FILE)?;
    Sheet::mount(
        cx,
        size(px(760.), px(522.)),
        true,
        "음성 단축 문구 관리 중",
        move |guard, w, cx| Editor::new(book, guard, w, cx),
    )
    .await
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Select(Option<usize>),
    Example,
    Save,
    Copy,
    Delete,
    Close,
}
struct Editor {
    book: Book,
    guard: Rc<Guard>,
    trigger: Entity<InputState>,
    body: Entity<TextareaState>,
    current: Option<usize>,
    confirm: Option<Action>,
    message: String,
    warning: bool,
}
impl Editor {
    fn new(book: Book, guard: Rc<Guard>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = (!book.entries.is_empty()).then_some(0);
        let first = book.entries.first();
        let trigger = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("예시  리뷰 양식")
                .default_value(first.map(|s| s.trigger.clone()).unwrap_or_default())
        });
        let body = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(8)
                .placeholder("입력할 내용을 적어 주세요. 줄바꿈과 문장부호가 유지됩니다.")
                .default_value(first.map(|s| s.body.clone()).unwrap_or_default())
        });
        cx.subscribe_in(&trigger, w, |this, _, ev: &InputEvent, _, c| {
            this.changed(ev, c)
        })
        .detach();
        cx.subscribe_in(&body, w, |this, _, ev: &InputEvent, _, c| {
            this.changed(ev, c)
        })
        .detach();
        Self {
            book,
            guard,
            trigger,
            body,
            current,
            confirm: None,
            message: String::new(),
            warning: false,
        }
    }
    fn changed(&mut self, e: &InputEvent, cx: &mut Context<Self>) {
        if matches!(e, InputEvent::Change) {
            self.guard.edited.set(Instant::now());
            self.confirm = None;
            self.message.clear();
            cx.notify()
        }
    }
    fn select(&mut self, i: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.current = i;
        let entry = i.and_then(|i| self.book.entries.get(i));
        self.trigger.update(cx, |t, c| {
            t.set_value(entry.map(|e| e.trigger.clone()).unwrap_or_default(), w, c)
        });
        self.body.update(cx, |t, c| {
            t.set_value(entry.map(|e| e.body.clone()).unwrap_or_default(), w, c)
        });
    }
    fn dirty(&self, cx: &App) -> bool {
        let entry = self.current.and_then(|i| self.book.entries.get(i));
        self.trigger.read(cx).value().as_ref() != entry.map_or("", |e| &e.trigger)
            || self.body.read(cx).value().as_ref() != entry.map_or("", |e| &e.body)
    }
    fn apply(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        self.guard.edited.set(Instant::now());
        self.message.clear();
        let confirmed = self.confirm.take() == Some(a);
        if !confirmed
            && (a == Action::Delete
                || (self.dirty(cx)
                    && matches!(a, Action::Select(_) | Action::Close | Action::Example)))
        {
            self.confirm = Some(a);
            anyhow::bail!(if a == Action::Delete {
                "삭제하려면 ‘삭제 확인’을 누르세요."
            } else {
                "저장하지 않은 내용이 있습니다. 버리려면 한 번 더 누르세요."
            });
        }
        match a {
            Action::Close => w.remove_window(),
            Action::Select(i) => self.select(i, w, cx),
            Action::Example => {
                self.current = None;
                self.trigger
                    .update(cx, |t, c| t.set_value("리뷰 양식", w, c));
                self.body.update(cx,|t,c|t.set_value("변경 사항을 검토해 줘.\n1. 오류와 회귀 위험을 먼저 알려 줘.\n2. 빠진 테스트를 제안해 줘.",w,c));
            }
            Action::Copy => {
                let body = self.body.read(cx).value().to_string();
                ensure!(!body.trim().is_empty(), "복사할 내용이 없습니다.");
                cx.write_to_clipboard(ClipboardItem::new_string(body));
                self.message = "본문을 클립보드에 복사했습니다.".into();
            }
            Action::Delete => {
                let i = self.current;
                self.book.change(FILE, i, None)?;
                self.select(
                    i.filter(|_| !self.book.entries.is_empty())
                        .map(|i| i.min(self.book.entries.len() - 1)),
                    w,
                    cx,
                );
                self.message = "삭제했습니다.".into();
            }
            Action::Save => {
                let item = Snippet {
                    trigger: self.trigger.read(cx).value().trim().to_owned(),
                    body: self.body.read(cx).value().replace("\r\n", "\n"),
                };
                self.book.change(FILE, self.current, Some(item))?;
                let index = self.current.unwrap_or(self.book.entries.len() - 1);
                self.current = Some(index);
                let saved = &self.book.entries[index].trigger;
                if saved != self.trigger.read(cx).value().as_ref() {
                    self.trigger
                        .update(cx, |t, c| t.set_value(saved.clone(), w, c));
                }
                self.message = "저장했습니다. 다음 받아쓰기부터 적용됩니다.".into();
            }
        }
        Ok(())
    }
    fn act(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) {
        self.warning = false;
        if let Err(e) = self.apply(a, w, cx) {
            if self.confirm.is_none() {
                usage::hit(Key::EditError)
            }
            self.warning = true;
            self.message = e.to_string();
        } else {
            match a {
                Action::Select(None) => usage::hit(Key::NewSnippet),
                Action::Example => usage::hit(Key::Example),
                Action::Copy => usage::hit(Key::CopySnippet),
                Action::Delete => usage::hit(Key::DeleteSnippet),
                Action::Save => usage::hit(Key::SaveSnippet),
                _ => {}
            }
        }
        cx.notify()
    }
    fn button(&self, label: &'static str, action: Action, cx: &Context<Self>) -> impl IntoElement {
        let primary = action == Action::Save;
        let danger = action == Action::Delete;
        div()
            .id(label)
            .cursor_pointer()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .font_weight(FontWeight::SEMIBOLD)
            .bg(rgb(if primary {
                0x00756d
            } else if danger {
                0xfcece8
            } else {
                0xe5edef
            }))
            .text_color(rgb(if primary {
                0xffffff
            } else if danger {
                0x9f361e
            } else {
                0x294653
            }))
            .hover(move |d| {
                d.bg(rgb(if primary {
                    0x00615b
                } else if danger {
                    0xf9dad2
                } else {
                    0xd4e4e6
                }))
            })
            .on_click(cx.listener(move |this, _, w, c| this.act(action, w, c)))
            .child(label)
    }
}
impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("triggers")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (i, s) in self.book.entries.iter().enumerate() {
            let selected = self.current == Some(i);
            list = list.child(
                div()
                    .id(("entry", i))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(if selected { 0xd6f1e9 } else { 0xf0f5f6 }))
                    .text_color(rgb(if selected { 0x00675f } else { 0x405a66 }))
                    .hover(|d| d.bg(rgb(0xddece9)))
                    .on_click(
                        cx.listener(move |this, _, w, c| this.act(Action::Select(Some(i)), w, c)),
                    )
                    .child(s.trigger.clone()),
            );
        }
        if self.book.entries.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_3()
                    .text_color(rgb(0x617683))
                    .child("저장한 문구가 없습니다."),
            );
        }
        let count = self.body.read(cx).value().chars().count();
        let info = if self.message.is_empty() {
            if self.dirty(cx) {
                "저장 전  ·  Ctrl+S로 저장"
            } else {
                "여러 줄 입력이 안 되면 본문을 복사하세요.  ·  편집 없이 10분 후 닫힘"
            }
        } else {
            &self.message
        };
        div()
            .size_full()
            .rounded(px(16.))
            .border_1()
            .border_color(rgb(0xd3dfe3))
            .bg(rgb(0xf8fbfb))
            .flex()
            .flex_col()
            .p(px(22.))
            .gap_3()
            .font_family("IBM Plex Sans KR")
            .text_size(px(14.))
            .text_color(rgb(0x18303a))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, c| {
                if e.keystroke.key == "escape" {
                    this.act(Action::Close, w, c)
                } else if e.keystroke.modifiers.control && e.keystroke.key == "s" {
                    this.act(Action::Save, w, c)
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(5.)).h(px(22.)).rounded_full().bg(rgb(0x00756d)))
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::BOLD)
                            .child("음성 단축 문구"),
                    )
                    .child(div().flex_1())
                    .when(self.current.is_none(), |d| {
                        d.child(self.button("예시 채우기", Action::Example, cx))
                    })
                    .child(self.button("＋ 새 문구", Action::Select(None), cx)),
            )
            .child(div().text_color(rgb(0x526a77)).child(
                "오른쪽 Ctrl을 누르고 호출어만 말한 뒤 떼세요. 저장된 본문을 그대로 입력합니다.",
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(
                        div()
                            .w(px(192.))
                            .flex()
                            .flex_col()
                            .rounded(px(10.))
                            .p_2()
                            .gap_2()
                            .bg(rgb(0xf0f5f6))
                            .child(
                                div()
                                    .px_2()
                                    .pt_1()
                                    .text_color(rgb(0x526a77))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("저장한 문구  {}", self.book.entries.len())),
                            )
                            .child(list),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("호출어"))
                            .child(Input::new(&self.trigger).aria_label("호출어"))
                            .child(
                                div()
                                    .flex()
                                    .pt_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("입력할 본문"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(rgb(if count > 4096 {
                                                0xad371f
                                            } else {
                                                0x607580
                                            }))
                                            .child(format!("{count} / 4,096")),
                                    ),
                            )
                            .child(
                                Textarea::new(&self.body)
                                    .h(px(211.))
                                    .aria_label("입력할 본문"),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(if self.warning { 0x9f361e } else { 0x42636a }))
                    .child(info.to_string()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .when(self.current.is_some(), |d| {
                        d.child(self.button(
                            if self.confirm == Some(Action::Delete) {
                                "삭제 확인"
                            } else {
                                "삭제"
                            },
                            Action::Delete,
                            cx,
                        ))
                    })
                    .child(div().flex_1())
                    .child(self.button("본문 복사", Action::Copy, cx))
                    .child(self.button("닫기", Action::Close, cx))
                    .child(self.button("저장", Action::Save, cx)),
            )
    }
}
