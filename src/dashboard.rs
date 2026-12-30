//! Aggregate usage and a reversible, user-driven tray cleanup loop.
use crate::{
    review::{Guard, Sheet},
    usage::{self, Change, Key, OPTIONAL, Stats, Summary},
};
use gpui::{prelude::*, *};
use jiff::{ToSpan, civil::Date};
use std::{rc::Rc, time::Instant};

pub async fn open(cx: &mut AsyncApp) -> anyhow::Result<Sheet> {
    let data = usage::request(Change::Read);
    let failed = data.is_err();
    Sheet::mount(
        cx,
        size(px(796.), px(590.)),
        true,
        "사용 통계 확인 중",
        move |guard, _, _| Panel {
            guard,
            data: data.unwrap_or_else(|_| Stats::new(usage::today())),
            failed,
            period: 30,
            tab: Tab::Overview,
            confirm: false,
        },
    )
    .await
}
#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Features,
    Cleanup,
}
#[derive(Clone, Copy)]
enum Action {
    Tab(Tab),
    Period(i32),
    Save(Change),
    Close,
}
struct Panel {
    data: Stats,
    guard: Rc<Guard>,
    period: i32,
    tab: Tab,
    confirm: bool,
    failed: bool,
}
const INK: u32 = 0x18303a;
const MUTED: u32 = 0x506975;
const TEAL: u32 = 0x006c64;
fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn small(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(rgb(MUTED))
        .child(value.into())
}
fn card() -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(0xdde7e7))
        .bg(rgb(0xffffff))
        .p_3()
}
fn metric(title: &str, value: String, detail: String) -> Div {
    card()
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .child(small(title.to_owned()))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_size(px(24.))
                .text_color(rgb(TEAL))
                .child(value),
        )
        .child(small(detail))
}
impl Panel {
    fn act(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) {
        self.guard.edited.set(Instant::now());
        let confirmed = std::mem::take(&mut self.confirm);
        let change = match a {
            Action::Close => {
                w.remove_window();
                return;
            }
            Action::Tab(t) => {
                self.tab = t;
                Change::Read
            }
            Action::Period(n) => {
                self.period = n;
                Change::Read
            }
            Action::Save(Change::Reset) if !confirmed => {
                self.confirm = true;
                cx.notify();
                return;
            }
            Action::Save(cmd) => cmd,
        };
        match usage::request(change) {
            Ok(s) => {
                self.data = s;
                self.failed = false
            }
            Err(_) => self.failed = true,
        }
        cx.notify();
    }
    fn button(
        &self,
        label: impl Into<SharedString>,
        a: Action,
        on: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let label = label.into();
        let danger = matches!(a, Action::Save(Change::Reset));
        div()
            .id(label.clone())
            .cursor_pointer()
            .rounded(px(8.))
            .px(px(11.))
            .py(px(7.))
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .bg(rgb(if danger {
                0xf9ebe7
            } else if on {
                TEAL
            } else {
                0xe7eff0
            }))
            .text_color(rgb(if danger {
                0x993d24
            } else if on {
                0xffffff
            } else {
                0x314d59
            }))
            .hover(move |d| {
                d.bg(rgb(if danger {
                    0xffddd4
                } else if on {
                    0x00534c
                } else {
                    0xd5e6e5
                }))
            })
            .on_click(cx.listener(move |this, _, w, c| this.act(a, w, c)))
            .child(label)
    }
    fn overview(&self, day: Date, m: &Summary) -> Div {
        use Key::*;
        let total = m.sessions();
        let peak = m.daily.iter().copied().max().unwrap_or(0);
        let mut graph = row()
            .gap(px(if self.period == 90 { 2. } else { 5. }))
            .items_end()
            .h(px(92.))
            .w_full();
        for (i, n) in m.daily.iter().enumerate() {
            graph = graph.child(
                div()
                    .flex_1()
                    .h(px(if *n == 0 {
                        2.
                    } else {
                        (90. * *n as f32 / peak as f32).max(5.)
                    }))
                    .rounded_t(px(3.))
                    .bg(rgb(if *n == 0 {
                        0xd8e3e5
                    } else if i + 1 == m.daily.len() {
                        TEAL
                    } else {
                        0x66b6a8
                    })),
            );
        }
        let from = day - (self.period - 1).days();
        let c = |k| m.count(k);
        let mut split = row();
        for k in [Push, Live, Draft, Quick] {
            let n = c(k);
            let pct = 100. * n as f32 / total.max(1) as f32;
            split = split.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        row()
                            .child(small(k.label()))
                            .child(div().flex_1())
                            .child(format!("{n}회")),
                    )
                    .child(
                        div().h(px(5.)).bg(rgb(0xe4eeee)).rounded_full().child(
                            div()
                                .h_full()
                                .w(relative(pct / 100.))
                                .rounded_full()
                                .bg(rgb(TEAL)),
                        ),
                    ),
            );
        }
        div().flex().flex_col().gap_3()
            .child(row().child(metric("받아쓰기",format!("{total}회"),format!("사용 {}일",m.active)))
                .child(metric("입력 요청 수락률",m.acceptance(),format!("수락 {}  ·  실패 {}",c(Commit),c(Reject))))
                .child(metric("키 해제 후 평균",m.latency(),format!("입력 수락 {}회 기준",c(ReleaseCount))))
                .child(metric("단축 문구 입력",format!("{}회",c(Expanded)),format!("호출어 일치 {}회",c(Matched)))))
            .child(card().flex().flex_col().gap_1()
                .child(row().child(div().font_weight(FontWeight::SEMIBOLD).child("날짜별 받아쓰기")).child(div().flex_1())
                    .child(small(if total==0{"이 기간에 기록된 받아쓰기가 없습니다".into()}else{format!("하루 최대 {peak}회")})))
                .child(graph).child(row().child(small(from.to_string())).child(div().flex_1()).child(small(format!("{day}  오늘")))))
            .child(card().child(split))
            .child(small("입력 요청은 Fcitx5 응답을 기준으로 집계합니다. 앱에 글자가 표시되는 시간은 포함하지 않습니다."))
    }
    fn features(&self, day: Date, m: &Summary) -> Div {
        let mut keys = Key::ALL
            .iter()
            .copied()
            .filter(|k| !matches!(k, Key::ReleaseMs | Key::ReleaseCount))
            .collect::<Vec<_>>();
        keys.sort_by_key(|k| std::cmp::Reverse(m.count(*k)));
        let max = m.count(keys[0]).max(1);
        let mut items = div().id("counters").flex_1().min_h_0().overflow_y_scroll();
        for k in keys {
            let n = m.count(k);
            let label = self
                .data
                .latest(k, day)
                .map_or("—".into(), |d| d.to_string());
            items = items.child(
                row()
                    .h(px(36.))
                    .border_b_1()
                    .border_color(rgb(0xeaf0f1))
                    .child(div().w(px(234.)).child(k.label()))
                    .child(
                        div()
                            .flex_1()
                            .h(px(6.))
                            .rounded_full()
                            .bg(rgb(0xedf3f3))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(n as f32 / max as f32))
                                    .rounded_full()
                                    .bg(rgb(0x38978c)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .text_right()
                            .text_color(rgb(TEAL))
                            .child(format!("{n}회")),
                    )
                    .child(small(label).w(px(152.)).text_right()),
            );
        }
        card()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                row()
                    .pb_2()
                    .child(small(format!("기능별 사용량  ·  최근 {}일", self.period)))
                    .child(div().flex_1())
                    .child(small("횟수"))
                    .child(small("최근 사용  ·  90일 내").w(px(152.)).text_right()),
            )
            .child(items)
    }
    fn cleanup(&self, day: Date, cx: &Context<Self>) -> Div {
        let m = self.data.summary(day, 30);
        let ready = self.data.ready(day, &m);
        let mut pane=div().flex().flex_col().gap_2()
            .child(card().flex().flex_col().gap_1()
                .child(row().child(div().font_weight(FontWeight::BOLD).text_color(rgb(TEAL)).child(if self.data.paused{"기록 일시정지"}else if ready{"정리 후보 검토"}else{"사용 기록 수집 중"}))
                    .child(div().flex_1()).child(small(format!("최근 30일  ·  사용 {}일  ·  받아쓰기 {}회",m.active,m.sessions()))))
                .child(small("30일 관찰 후 7일 이상, 20회 이상 받아쓴 경우 한 번도 쓰지 않은 메뉴를 추천합니다.")));
        for k in OPTIONAL {
            let hidden = self.data.hidden(k);
            let candidate = self.data.candidate(k, day, &m);
            let name = match k {
                Key::FastToggle => "짧은 말 모드",
                Key::Term => "용어 등록",
                Key::Shortcuts => "음성 단축 문구",
                _ => k.label(),
            };
            let status = if hidden {
                "숨김".to_string()
            } else if candidate {
                "정리 후보".to_string()
            } else if let Some(date) = self.data.kept(k, day) {
                format!("{date}까지 보류")
            } else if m.uses(k) > 0 {
                "사용 중".into()
            } else {
                "관찰 중".into()
            };
            pane = pane.child(
                row()
                    .id(("menu", k as usize))
                    .rounded(px(10.))
                    .px_3()
                    .h(px(50.))
                    .bg(rgb(if candidate { 0xe0f4ed } else { 0xffffff }))
                    .child(
                        div()
                            .w(px(160.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(small(format!("{}회", m.uses(k))).w(px(72.)))
                    .child(small(status).text_color(rgb(if candidate { TEAL } else { MUTED })))
                    .child(div().flex_1())
                    .when(candidate, |d| {
                        d.child(self.button("30일 보류", Action::Save(Change::Keep(k)), false, cx))
                    })
                    .child(self.button(
                        if hidden { "복원" } else { "숨기기" },
                        Action::Save(if hidden {
                            Change::Restore(k)
                        } else {
                            Change::Hide(k)
                        }),
                        hidden,
                        cx,
                    )),
            );
        }
        pane.child(small("숨기기는 트레이 메뉴만 정리합니다. 저장한 문구와 사전은 유지되고 단축 문구도 계속 동작합니다."))
    }
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let day = usage::today();
        let mut tabs = row();
        for (label, t) in [
            ("개요", Tab::Overview),
            ("기능별", Tab::Features),
            ("메뉴 정리", Tab::Cleanup),
        ] {
            tabs = tabs.child(self.button(label, Action::Tab(t), t == self.tab, cx));
        }
        tabs = tabs.child(div().flex_1());
        if self.tab != Tab::Cleanup {
            for n in [7, 30, 90] {
                tabs = tabs.child(self.button(
                    format!("{n}일"),
                    Action::Period(n),
                    self.period == n,
                    cx,
                ));
            }
        }
        let m = self.data.summary(day, self.period);
        let content = if self.failed {
            card().child("통계 파일을 읽거나 저장할 수 없습니다. 파일을 확인한 뒤 새로고침하세요.")
        } else {
            match self.tab {
                Tab::Overview => self.overview(day, &m),
                Tab::Features => self.features(day, &m),
                Tab::Cleanup => self.cleanup(day, cx),
            }
        };
        let paused = self.data.paused;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .bg(rgb(0xf7fafa))
            .rounded(px(16.))
            .border_1()
            .border_color(rgb(0xd7e2e4))
            .text_size(px(14.))
            .font_family("IBM Plex Sans KR")
            .text_color(rgb(INK))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, c| {
                if e.keystroke.key == "escape" {
                    this.act(Action::Close, w, c)
                }
            }))
            .child(
                row()
                    .child(div().w(px(5.)).h(px(21.)).rounded_full().bg(rgb(TEAL)))
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::BOLD)
                            .child("사용 통계"),
                    )
                    .child(small(if paused {
                        "기록 꺼짐".into()
                    } else {
                        format!("로컬 기록  ·  {}부터", self.data.since)
                    }))
                    .child(div().flex_1())
                    .child(self.button("새로고침", Action::Save(Change::Read), false, cx)),
            )
            .child(tabs)
            .child(div().flex_1().min_h_0().flex().flex_col().child(content))
            .child(
                row()
                    .child(small(if self.confirm {
                        "통계만 삭제합니다. 숨긴 메뉴는 유지됩니다."
                    } else {
                        "최근 90일  ·  음성 및 문장 내용 미수집"
                    }))
                    .child(div().flex_1())
                    .when(!self.failed, |d| {
                        d.child(self.button(
                            if paused {
                                "기록 켜기"
                            } else {
                                "기록 끄기"
                            },
                            Action::Save(Change::Pause(!paused)),
                            false,
                            cx,
                        ))
                    })
                    .child(self.button(
                        if self.confirm {
                            "삭제 확인"
                        } else {
                            "통계 초기화"
                        },
                        Action::Save(Change::Reset),
                        false,
                        cx,
                    ))
                    .child(self.button("닫기", Action::Close, true, cx)),
            )
    }
}
