//! Reader transport and presentation inside the ordinary Nirm answer panel.
use super::*;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    sync::Arc,
};

pub(super) struct Reader {
    socket: Arc<UnixStream>,
    model: Value,
    push_context: Option<String>,
    since: Instant,
    changed: Instant,
    command: String,
    pending_voice: String,
    direction: f32,
    hover: Option<(usize, usize)>,
    core_changed: Option<Instant>,
}
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

pub fn trigger(text: &str) -> bool {
    crate::snippets::panel_key(text).is_some_and(|name| {
        matches!(
            name.as_str(),
            "패널 해석"
                | "패널 해석해줘"
                | "패널 영어분석"
                | "패널 상변식"
                | "패널 상변식으로"
                | "패널 창변식"
                | "패널 창변식으로"
                | "패널 장변식"
                | "패널 장변식으로"
        )
    })
}

fn connect(source: u8) -> std::io::Result<UnixStream> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or(std::io::ErrorKind::NotFound)?;
    let mut stream = UnixStream::connect(Path::new(&dir).join("nirm-reader-v1.sock"))?;
    stream.set_write_timeout(Some(Duration::from_millis(20)))?;
    stream.write_all(&[source])?;
    Ok(stream)
}
impl Panel {
    pub(crate) fn bind_reader_input(&mut self, context: String) {
        if let Some(reader) = self.reader.as_mut() {
            reader.push_context = Some(context);
        }
    }

    pub(crate) fn awaiting_interpretation(&self, context: &str) -> bool {
        self.reader.as_ref().is_some_and(|r| {
            r.model["practice"] == true && r.push_context.as_deref() == Some(context)
        })
    }

    pub fn start_reader(&mut self, source: u8, cx: &mut Context<Self>) {
        if self.closing() {
            return;
        }
        speech::cancel();
        self.reader = None;
        self.bound = None;
        self.previous = None;
        self.voice = Default::default();
        self.selection.clear();
        self.progress = Default::default();
        self.question = "상변식 독해".into();
        self.prompt.clear();
        self.glide = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        let Ok(stream) = connect(source) else {
            self.apply(
                Update::Answer(
                    "독해 서비스가 꺼져 있어요. 영어 튜터를 시작한 뒤 다시 시도하세요.".into(),
                ),
                cx,
            );
            return;
        };
        self.apply(Update::Answer(String::new()), cx);
        let socket = Arc::new(stream);
        let now = Instant::now();
        self.reader = Some(Reader {
            socket: socket.clone(),
            push_context: None,
            model: serde_json::json!({"busy":true}),
            since: now,
            changed: now,
            command: "원문 확인".into(),
            pending_voice: String::new(),
            direction: 0.,
            hover: None,
            core_changed: None,
        });
        let (tx, rx) = async_channel::bounded(4);
        let conn = socket.clone();
        std::thread::spawn(move || {
            let mut input = BufReader::new(&*conn);
            loop {
                let mut line = String::new();
                if (&mut input).take(2_097_152).read_line(&mut line).is_err()
                    || !line.ends_with('\n')
                {
                    break;
                }
                let Ok(data) = serde_json::from_str::<Value>(&line) else {
                    break;
                };
                if tx.send_blocking(data).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            loop {
                let event = rx.recv().await.ok();
                let stop = weak
                    .update(cx, |p, cx| p.accept_reader(&socket, event, cx))
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
        })
        .detach();
    }

    fn accept_reader(
        &mut self,
        socket: &Arc<UnixStream>,
        event: Option<Value>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(reader) = self.reader.as_mut() else {
            return true;
        };
        if !Arc::ptr_eq(&reader.socket, socket) {
            return true;
        }
        let Some(data) = event.filter(|v| v["error"].is_null() && v["tokens"].is_array()) else {
            self.reader = None;
            speech::cancel();
            self.apply(Update::Answer("독해 입력을 확인할 수 없어요. 영어 문장을 다시 선택하고 ‘해석’이라고 말씀하세요. 복사한 글은 ‘복사한 내용 해석’으로 요청하세요.".into()),cx);
            return true;
        };
        let now = Instant::now();
        let moved = data["index"] != reader.model["index"];
        if data["busy"] == true && (reader.model["busy"] != true || moved) {
            reader.since = now;
        }
        if moved {
            speech::cancel();
        }
        if moved
            || data["depth"] != reader.model["depth"]
            || data["compact"] != reader.model["compact"]
            || data["step"] != reader.model["step"]
            || reader.model["busy"] == true
        {
            self.glide = None;
            if data["step"] == 3 && data["ref"].is_null() {
                self.scroll.scroll_to_bottom();
            } else {
                self.scroll.set_offset(point(px(0.), px(0.)));
            }
        } else if data["ref"] != reader.model["ref"] && !data["ref"].is_null() {
            self.glide = None;
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        if data["core"] != reader.model["core"] {
            reader.core_changed = Some(now);
        }
        reader.hover = None;
        reader.changed = now;
        reader.pending_voice = string(&data, "voice");
        reader.model = data;
        self.measure = true;
        cx.notify();
        false
    }

    pub(super) fn reader_command(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if text.is_empty() || text.len() > 1536 || crate::text::warning(text) {
            return;
        }
        if reader.model["practice"] == true
            || matches!(
                text.trim_end_matches(['.', '!', '?'])
                    .replace(' ', "")
                    .as_str(),
                "정지"
                    | "멈춰"
                    | "소리끄기"
                    | "다음"
                    | "다음문장"
                    | "이전문장"
                    | "뒤로"
                    | "처음으로"
                    | "학습완료"
            )
            || text.contains("들어가")
            || piece_number(text)
        {
            speech::cancel();
        }
        reader.pending_voice.clear();
        reader.changed = Instant::now();
        reader.command = text.to_owned();
        reader.direction = if text.starts_with("이전") {
            -1.
        } else if text.starts_with("다음") {
            1.
        } else {
            0.
        };
        let line = format!("{}\n", serde_json::json!(text));
        if (&*reader.socket).write_all(line.as_bytes()).is_err() {
            self.reader = None;
            self.apply(Update::Answer("독해 서비스 연결을 확인하세요.".into()), cx);
        }
        cx.notify();
    }
}
fn string(data: &Value, k: &str) -> String {
    data[k].as_str().unwrap_or_default().to_owned()
}
fn list<'a>(data: &'a Value, k: &str) -> &'a [Value] {
    data[k].as_array().map_or(&[], Vec::as_slice)
}

// Dark counterparts of the role badges in the reading template.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    Subject,
    Verb,
    Object,
    Modifier,
    Apposition,
    Head,
    Other,
}
impl Role {
    fn parse(label: &str) -> Self {
        let compact = label
            .split(['(', '（'])
            .next()
            .unwrap_or_default()
            .replace(' ', "");
        let name = compact.as_str();
        if name.contains("동격") {
            Self::Apposition
        } else if name.contains("중심명사") || name.contains("핵명사") || name.contains("선행사")
        {
            Self::Head
        } else if name.contains("목적어")
            || name.contains("보어")
            || name.contains("동사원형")
            || name.contains("원형부정사")
            || matches!(name, "O" | "C" | "OC" | "IO" | "DO")
        {
            Self::Object
        } else if name.contains("부사")
            || name.contains("수식")
            || name.contains("분사절")
            || name.contains("분사구문")
            || matches!(name, "A" | "M")
        {
            Self::Modifier
        } else if name.contains("주어") || name.contains("관계사") || name == "S" {
            Self::Subject
        } else if name.contains("서술") || name.contains("동사") || name == "V" {
            Self::Verb
        } else {
            Self::Other
        }
    }
    fn colors(self) -> (u32, u32) {
        match self {
            Self::Subject => (0x223449, 0xa6cfff),
            Self::Verb => (0x492a31, 0xffb5b9),
            Self::Object => (0x332b50, 0xc9bbff),
            Self::Apposition => (0x40294b, 0xe1b7ff),
            Self::Modifier => (0x203b32, 0x95e3bd),
            Self::Head => (0x49381f, 0xffd78e),
            Self::Other => (ink::EDGE, ink::TEXT),
        }
    }
    fn badge(self, label: String) -> Div {
        let (bg, fg) = self.colors();
        div()
            .rounded(px(5.))
            .px_2()
            .type_style(ink::LABEL)
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .child(label)
    }
}
fn button(
    id: impl Into<ElementId>,
    label: String,
    cmd: String,
    selected: bool,
    cx: &Context<Panel>,
) -> impl IntoElement {
    div()
        .id(id)
        .tab_index(0)
        .focus_visible(|s| s.border_1().border_color(rgb(MINT)))
        .cursor_pointer()
        .px_2()
        .py_1()
        .rounded(px(7.))
        .type_style(ink::LABEL)
        .bg(rgb(if selected { MINT } else { ink::ACTION }))
        .text_color(rgb(if selected { ink::PANEL } else { ink::TEXT }))
        .hover(move |s| s.bg(rgb(if selected { 0xa1efdb } else { ink::EDGE })))
        .on_click(cx.listener(move |p, _, _, cx| {
            cx.stop_propagation();
            p.reader_command(&cmd, cx)
        }))
        .child(label)
}
fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_1()
}

fn short_role(data: &Value, key: &str) -> String {
    let label = string(data, key);
    label
        .split(['(', '（', '·', ':'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}
fn piece_badge(data: &Value, form: &str, role: &str) -> Div {
    let form = short_role(data, form);
    let role = short_role(data, role);
    let label = if form.is_empty() || form == role {
        role.clone()
    } else {
        format!("{form} · {role}")
    };
    Role::parse(&role).badge(label)
}
fn next_link(ids: &[usize], locked: Option<usize>) -> Option<usize> {
    match ids.iter().position(|id| Some(*id) == locked) {
        Some(i) => ids.get(i + 1).copied(),
        None => ids.first().copied(),
    }
}
fn link_color(id: usize) -> u32 {
    [0x9dcaff, 0xe2baff, 0xffce87, 0x95e3bd][id % 4]
}
struct Links<'a> {
    model: &'a Value,
    by_word: Vec<Vec<usize>>,
    active: Option<usize>,
    locked: Option<usize>,
}
impl<'a> Links<'a> {
    fn new(m: &'a Value, hover: Option<(usize, usize)>) -> Self {
        let mut by_word = vec![vec![]; list(m, "tokens").len()];
        for (id, r) in list(m, "refs").iter().enumerate() {
            for pos in list(r, "positions") {
                if let Some(ids) = pos.as_u64().and_then(|n| by_word.get_mut(n as usize)) {
                    ids.push(id);
                }
            }
        }
        let locked = m["ref"].as_u64().map(|x| x as usize);
        Self {
            model: m,
            by_word,
            locked,
            active: locked.or_else(|| hover.map(|x| x.1)),
        }
    }
    fn line(&self, c: &Value, cx: &Context<Panel>) -> Div {
        let mut line = row();
        let positions = list(c, "positions");
        if positions.is_empty() {
            return div().child(string(c, "text"));
        }
        for pos in positions {
            let i = pos.as_u64().unwrap_or_default() as usize;
            let word = self.model["tokens"][i]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let Some(ids) = self.by_word.get(i).filter(|ids| !ids.is_empty()) else {
                line = line.child(word);
                continue;
            };
            let primary = ids[0];
            let next = next_link(ids, self.locked)
                .or(self.locked)
                .unwrap_or(primary);
            let selected = self.active.filter(|x| ids.contains(x));
            let preview = self.model["step"] != 0 && self.locked.is_none();
            let key = if c["pos"].is_null() {
                "chunk-word"
            } else {
                "inner-word"
            };
            line = line.child(
                div()
                    .id((key, i))
                    .tab_index(0)
                    .cursor_pointer()
                    .rounded(px(3.))
                    .underline()
                    .text_decoration_color(rgb(link_color(selected.unwrap_or(primary))))
                    .when_some(selected, |d, id| {
                        d.bg(rgb(link_color(id)))
                            .text_color(rgb(ink::PANEL))
                            .text_decoration_color(rgb(ink::PANEL))
                    })
                    .focus_visible(|s| s.bg(rgb(ink::EDGE)).text_color(rgb(MINT)))
                    .when(preview, |d| {
                        d.on_hover(cx.listener(move |p, over: &bool, _, cx| {
                            if let Some(r) = p.reader.as_mut() {
                                let old = r.hover;
                                if *over {
                                    r.hover = Some((i, primary));
                                } else if old == Some((i, primary)) {
                                    r.hover = None;
                                }
                                if r.hover != old {
                                    cx.notify();
                                }
                            }
                        }))
                    })
                    .on_click(cx.listener(move |p, _, _, cx| {
                        cx.stop_propagation();
                        p.reader_command(&format!("연결 {}", next + 1), cx)
                    }))
                    .child(word),
            );
        }
        line
    }
}
impl Reader {
    pub(super) fn view(&mut self, reduced: bool, win: &mut Window, cx: &mut Context<Panel>) -> Div {
        let m = &self.model;
        let age = self.changed.elapsed().as_secs_f32();
        let t = if reduced {
            1.
        } else {
            ink::sample(READER_SHIFT, age)
        };
        let core_t = self.core_changed.filter(|_| !reduced).map_or(1., |since| {
            ink::sample(READER_SHIFT, since.elapsed().as_secs_f32())
        });
        let emphasis = if m["core"] == true {
            core_t
        } else {
            1. - core_t
        };
        let busy = m["busy"] == true;
        if !reduced && (age < 0.32 || busy) {
            win.request_animation_frame();
        }
        if !self.pending_voice.is_empty() {
            let line = std::mem::take(&mut self.pending_voice);
            let stamp = self.changed;
            let weak = cx.weak_entity();
            win.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |p, cx| {
                    if !p.closing() && p.reader.as_ref().is_some_and(|r| r.changed == stamp) {
                        p.voice.narration = line.clone();
                        speech::read_tutor(line);
                        cx.notify();
                    }
                });
            });
            win.request_animation_frame();
        }
        let index = m["index"].as_u64().unwrap_or(0) + 1;
        let count = m["count"].as_u64().unwrap_or(0);
        let step = m["step"].as_u64().unwrap_or(0);
        let links = Links::new(m, self.hover);
        let mut page = div()
            .tab_group()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .pt_1();
        let cursor = m["cursor"].as_u64().map(|n| n as usize);
        let guided = cursor.is_some() && !list(m, "pieces").is_empty();
        let waiting = busy && list(m, "rows").is_empty() && m["mode"] == "syntax";
        let simple = m["compact"] == true && !list(m, "rows").is_empty();
        let deep = m["depth"].as_u64().unwrap_or(0) > 0;
        let playing = speech::busy();
        if playing {
            win.request_animation_frame();
        }
        if m["reading"] == true && count > 0 {
            let mut header = row().child(
                div()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MUTED))
                    .child(format!("영어 독해   {index} / {count}")),
            );
            if index > 1 {
                header = header.child(button(
                    "prev",
                    "‹ 이전 문장".into(),
                    "이전 문장".into(),
                    false,
                    cx,
                ));
            }
            let selected = m["selected"].as_u64().map(|v| v as usize);
            let mut sentence = row().items_start().gap_2().py_2();
            for (i, token) in list(m, "tokens").iter().enumerate() {
                let short = string(&m["words"][i], "short");
                let caption = match m["words"][i]["number"].as_u64() {
                    Some(n) if !short.is_empty() => format!("{n}  {short}"),
                    _ => short,
                };
                sentence = sentence.child(
                    div()
                        .id(("vocab", i))
                        .tab_index(0)
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(5.))
                        .py_1()
                        .when(selected == Some(i), |d| {
                            d.bg(rgb(0x24463c)).text_color(rgb(MINT))
                        })
                        .hover(|s| s.bg(rgb(ink::EDGE)))
                        .child(
                            div()
                                .type_style(ink::QUESTION)
                                .child(token.as_str().unwrap_or_default().to_owned()),
                        )
                        .when(!caption.is_empty(), |d| {
                            d.child(
                                div()
                                    .type_style(ink::LABEL)
                                    .text_color(rgb(MINT))
                                    .child(caption),
                            )
                        })
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.reader_command(&format!("단어 {}", i + 1), cx)
                        })),
                );
            }
            page = page.child(header).child(sentence);
            if let Some(i) = selected {
                let meaning = string(&m["words"][i], "meaning");
                let known = m["words"][i]["known"] == true;
                page = page.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(8.))
                        .p_3()
                        .bg(rgb(ink::ACTION))
                        .child(
                            div()
                                .type_style(ink::TITLE)
                                .text_color(rgb(MINT))
                                .child(m["tokens"][i].as_str().unwrap_or_default().to_owned()),
                        )
                        .when(!meaning.is_empty(), |d| {
                            d.child(meaning).child(
                                div().type_style(ink::LABEL).text_color(rgb(MUTED)).child(
                                    if known {
                                        "✓ 아는 뜻  ·  “뜻 다시 표시”라고 말하세요."
                                    } else {
                                        "“이 뜻 알아요”라고 말하면 다음에도 이 뜻을 숨겨요."
                                    },
                                ),
                            )
                        }),
                );
            }
            if m["practice"] == true {
                page = page.child(div().text_color(rgb(MINT)).child(string(m, "coach")));
                page = page.child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(MUTED))
                        .child("말로 답하기  ·  “답 알려줘”  ·  “넘어가자”"),
                );
            }
            let mut actions = row().child(if playing {
                button("stop", "■ 정지".into(), "정지".into(), false, cx)
            } else {
                button(
                    "listen",
                    "▶ 문장 듣기".into(),
                    "문장 듣기".into(),
                    false,
                    cx,
                )
            });
            if busy && m["mode"] != "vocabulary" {
                actions = actions.child(button(
                    "cancel",
                    "분석 취소".into(),
                    "분석 취소".into(),
                    false,
                    cx,
                ));
            } else {
                actions = actions.child(button(
                    "analyze",
                    "구문 분석".into(),
                    "구문 분석".into(),
                    false,
                    cx,
                ));
            }
            if index < count {
                actions = actions.child(button(
                    "next",
                    "다음 문장 ›".into(),
                    "다음 문장".into(),
                    true,
                    cx,
                ));
            } else if m["finished"] != true {
                actions = actions.child(button(
                    "done",
                    "학습 완료".into(),
                    "학습 완료".into(),
                    true,
                    cx,
                ));
            }
            if m["retry"] == true {
                actions = actions.child(button(
                    "retry",
                    "다시 시도".into(),
                    "다시 시도".into(),
                    false,
                    cx,
                ));
            }
            page = page.child(actions);
            let status = if busy && m["mode"] == "vocabulary" {
                "단어 뜻을 불러오는 중".to_owned()
            } else if busy && m["mode"] == "coach" {
                "해석을 확인하고 있어요".to_owned()
            } else if busy {
                format!("분석 중  {}초", self.since.elapsed().as_secs())
            } else if !string(m, "status").is_empty() {
                string(m, "status")
            } else if m["finished"] == true {
                "학습 완료".to_owned()
            } else if selected.is_none() {
                "“1번” 발음과 뜻  ·  “1번 3번 알아요” 뜻 숨기기".to_owned()
            } else {
                String::new()
            };
            if speech::reader_failed() {
                page = page.child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(ink::WARNING))
                        .child("낭독을 시작할 수 없어요. 음소거와 출력을 확인하세요."),
                );
            }
            return page.when(!status.is_empty(), |d| {
                d.child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(MUTED))
                        .child(status),
                )
            });
        }
        let mut nav = row();
        if count > 0 && !deep && m["reading"] == false {
            nav = nav.child(button(
                "sentence",
                "문장 보기".into(),
                "문장 보기".into(),
                false,
                cx,
            ));
        }
        if simple && deep {
            nav = nav
                .child(button("back", "‹ 뒤로".into(), "뒤로".into(), false, cx))
                .child(button(
                    "root",
                    "문장 전체".into(),
                    "처음으로".into(),
                    false,
                    cx,
                ));
        }

        if count > 0 {
            if (!simple && !waiting) || (!deep && count > 1) {
                nav = nav.child(
                    div()
                        .type_style(ink::TITLE)
                        .text_color(rgb(MINT))
                        .mr_2()
                        .child(format!("문장  {index} / {count}")),
                );
                if count > 1 {
                    let open = !list(m, "lines").is_empty();
                    nav = nav.child(button(
                        "overview",
                        if open {
                            "문단 접기"
                        } else {
                            "전체 원문"
                        }
                        .into(),
                        "전체 원문".into(),
                        open,
                        cx,
                    ));
                }
                if index > 1 {
                    nav = nav.child(button("prev", "이전".into(), "이전 문장".into(), false, cx));
                }
                if index < count {
                    nav = nav.child(button("next", "다음".into(), "다음 문장".into(), false, cx));
                }
                if index == count && !busy && m["finished"] != true {
                    nav = nav.child(button(
                        "done",
                        "학습 완료".into(),
                        "학습 완료".into(),
                        false,
                        cx,
                    ));
                }
            }
            {
                nav = nav.child(button(
                    "listen",
                    if simple && guided {
                        "▶ 듣기"
                    } else if simple && deep {
                        "▶ 이 부분 듣기"
                    } else {
                        "▶ 원문 듣기"
                    }
                    .into(),
                    if simple && guided {
                        "낭독"
                    } else if simple && deep {
                        "이 부분 듣기"
                    } else {
                        "원문 듣기"
                    }
                    .into(),
                    false,
                    cx,
                ));
            }
            if simple {
                if !list(m, "pieces").is_empty() {
                    let mode = if guided {
                        "한눈에 보기"
                    } else {
                        "순서대로"
                    };
                    nav = nav.child(button("guided", mode.into(), mode.into(), false, cx));
                }
                let reveal = if m["revealed"] == true {
                    "해석 숨기기"
                } else {
                    "해석 보기"
                };
                nav = nav.child(button(
                    "reveal",
                    reveal.into(),
                    reveal.into(),
                    m["revealed"] == true,
                    cx,
                ));
                if !deep && !guided {
                    nav = nav.child(button(
                        "more",
                        "상세 보기".into(),
                        "상세 보기".into(),
                        false,
                        cx,
                    ));
                }
            } else if !list(m, "rows").is_empty() {
                nav = nav.child(button(
                    "compact",
                    "덩어리 보기".into(),
                    "덩어리 보기".into(),
                    true,
                    cx,
                ));
                nav = nav.child(button(
                    "explain",
                    "해설 듣기".into(),
                    "해설 듣기".into(),
                    false,
                    cx,
                ));
            }
            if playing {
                nav = nav.child(button(
                    "stop-audio",
                    if playing {
                        "■ 낭독 정지"
                    } else {
                        "정지"
                    }
                    .into(),
                    "정지".into(),
                    false,
                    cx,
                ));
            }
            page = page.child(nav);
            if speech::reader_failed() {
                page = page.child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(ink::WARNING))
                        .child("낭독을 시작할 수 없어요. 음소거와 오디오 출력을 확인하세요."),
                );
            }
        }
        for (i, line) in list(m, "lines").iter().enumerate() {
            let active = i + 1 == index as usize;
            page = page.child(
                div()
                    .id(("line", i))
                    .cursor_pointer()
                    .rounded(px(5.))
                    .p_1()
                    .text_color(rgb(if active { MINT } else { MUTED }))
                    .hover(|s| s.bg(rgb(ink::EDGE)))
                    .child(format!("{}   {}", i + 1, line.as_str().unwrap_or_default()))
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.reader_command(&format!("문장 {}", i + 1), cx)
                    })),
            );
        }
        if waiting {
            let sentence = list(m, "tokens")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            page = page.child(div().type_style(ink::QUESTION).child(sentence));
        } else if !simple {
            let mut words = row()
                .relative()
                .left(px(self.direction * 14. * (1. - t)))
                .opacity(0.75 + 0.25 * t);
            for (i, w) in list(m, "tokens").iter().enumerate() {
                let active = links.active.map_or_else(
                    || list(m, "focus").iter().any(|v| *v == i),
                    |id| links.by_word[i].contains(&id),
                );
                let label = w.as_str().unwrap_or_default();
                words = words.child(
                    div()
                        .id(("token", i))
                        .cursor_pointer()
                        .rounded(px(4.))
                        .type_style(ink::QUESTION)
                        .when(active, |d| {
                            d.bg(rgb(0x24463c))
                                .text_color(rgb(links.active.map(link_color).unwrap_or(MINT)))
                                .underline()
                        })
                        .hover(|s| s.bg(rgb(ink::EDGE)))
                        .child(if m["numbers"] == true {
                            format!("{} {label}", i + 1)
                        } else {
                            label.to_string()
                        })
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.reader_command(&format!("단어 {}", i + 1), cx)
                        })),
                );
            }
            page = page.child(words);
        }
        let mut state = row().type_style(ink::LABEL).text_color(rgb(MUTED));
        if busy {
            let secs = self.since.elapsed().as_secs();
            let label = if count == 0 {
                "선택한 문장 확인 중"
            } else if m["mode"] == "lookup" {
                "뜻 조회 중"
            } else if m["mode"] == "candidates" {
                "표현 확인 중"
            } else {
                "분석 중"
            };
            let pulse = if reduced {
                1.
            } else {
                ink::sample(GLIDE, self.since.elapsed().as_secs_f32() % 1.4)
            };
            state = state
                .child(
                    div()
                        .text_color(rgb(MINT))
                        .opacity(0.35 + 0.65 * pulse)
                        .child("●"),
                )
                .child(format!("{label}  {secs}초"));
            if count != 0 {
                state = state.child(button(
                    "cancel",
                    "분석 취소".into(),
                    "분석 취소".into(),
                    false,
                    cx,
                ));
            }
        }
        if waiting {
            return page.child(state);
        }
        if m["retry"] == true {
            state = state.child(button(
                "retry",
                "다시 시도".into(),
                "다시 시도".into(),
                true,
                cx,
            ));
        }
        if count != 0 && !busy && list(m, "rows").is_empty() && m["retry"] != true {
            state = state.child(button("analyze", "분석".into(), "분석".into(), true, cx));
        }
        if !simple && count > 0 && (reduced || age < 1.4) && self.command != "원문 확인" {
            state = state.child(
                div()
                    .text_color(rgb(MINT))
                    .opacity(0.55 + 0.45 * t)
                    .child(self.command.clone()),
            );
            if !reduced {
                win.request_animation_frame();
            }
        }
        let status = string(m, "status");
        if simple {
            if busy
                || m["retry"] == true
                || !matches!(status.as_str(), "" | "분석 완료" | "낭독을 멈췄어요.")
            {
                page = page.child(state.child(status));
            }
            if deep {
                page = page.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w_full()
                        .child(row().child(piece_badge(m, "parent_form", "parent_role")))
                        .child(
                            div()
                                .w_full()
                                .type_style(ink::QUESTION)
                                .child(string(m, "parent")),
                        ),
                );
                if !string(m, "parent_gloss").is_empty() {
                    page = page.child(div().text_color(rgb(MINT)).child(string(m, "parent_gloss")));
                }
                if !string(m, "reason").is_empty() {
                    page = page.child(
                        div()
                            .type_style(ink::LABEL)
                            .text_color(rgb(MUTED))
                            .child(string(m, "reason")),
                    );
                }
            }
            if !string(m, "answer").is_empty() {
                page = page.child(div().text_color(rgb(MINT)).child(string(m, "answer")));
            }
            let mut pieces = div()
                .flex()
                .flex_col()
                .gap_1()
                .opacity(0.75 + t * 0.25)
                .relative()
                .top(px(5. * (1. - t)));
            for (i, c) in list(m, "pieces").iter().enumerate() {
                let role = Role::parse(&string(c, "role"));
                let current = cursor == Some(i);
                let (_, accent) = role.colors();
                pieces = pieces.child(
                    div()
                        .id(("piece", i))
                        .opacity(if cursor.is_some_and(|n| i > n) {
                            0.48
                        } else {
                            1.
                        })
                        .border_1()
                        .border_color(rgb(if current { MINT } else { ink::ACTION }))
                        .tab_index(0)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_2()
                        .px_3()
                        .rounded(px(8.))
                        .bg(rgb(ink::ACTION))
                        .hover(|s| s.bg(rgb(ink::EDGE)))
                        .child(
                            div()
                                .type_style(ink::LABEL)
                                .text_color(rgb(MUTED))
                                .child(format!("{}", i + 1)),
                        )
                        .child(piece_badge(c, "form", "role"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_color(rgb(if role == Role::Verb {
                                            accent
                                        } else {
                                            ink::TEXT
                                        }))
                                        .when(role == Role::Verb, |d| {
                                            d.font_weight(FontWeight::BOLD)
                                        })
                                        .child(string(c, "text")),
                                )
                                .when(current && !string(m, "cue").is_empty(), |d| {
                                    let axis = string(c, "axis");
                                    let hint = if axis.is_empty() {
                                        string(m, "cue")
                                    } else {
                                        format!("{axis} 덩어리  ·  {}", string(m, "cue"))
                                    };
                                    d.child(
                                        div()
                                            .mt_1()
                                            .type_style(ink::LABEL)
                                            .text_color(rgb(MINT))
                                            .child(hint),
                                    )
                                })
                                .when(!string(c, "gloss").is_empty(), |d| {
                                    d.child(div().text_color(rgb(MINT)).child(string(c, "gloss")))
                                }),
                        )
                        .child(div().text_color(rgb(MUTED)).child("›"))
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.reader_command(&format!("{}번", i + 1), cx)
                        })),
                );
            }
            page = page.child(pieces);
            if let Some(i) = cursor.filter(|_| guided) {
                let n = list(m, "pieces").len();
                let mut bar = row();
                if i > 0 {
                    bar = bar.child(button(
                        "before-piece",
                        "‹ 이전".into(),
                        "이전 덩어리".into(),
                        false,
                        cx,
                    ));
                }
                bar = bar
                    .child(
                        div()
                            .type_style(ink::LABEL)
                            .text_color(rgb(MUTED))
                            .child(format!("{} / {n}", i + 1)),
                    )
                    .child(button(
                        "enter-piece",
                        "들어가".into(),
                        "들어가".into(),
                        false,
                        cx,
                    ));
                if i + 1 < n {
                    bar = bar.child(button(
                        "next-piece",
                        "다음 ›".into(),
                        "다음 덩어리".into(),
                        true,
                        cx,
                    ));
                } else if deep {
                    bar = bar.child(button(
                        "return-parent",
                        "위로 돌아가기".into(),
                        "뒤로".into(),
                        true,
                        cx,
                    ));
                } else {
                    bar = bar.child(button(
                        "end-sequence",
                        "한눈에 보기".into(),
                        "한눈에 보기".into(),
                        true,
                        cx,
                    ));
                }
                page = page.child(bar);
            } else if !list(m, "pieces").is_empty() {
                page = page.child(div().type_style(ink::LABEL).text_color(rgb(MUTED)).child(
                    if deep {
                        "“1번”  ·  “뒤로”  ·  “처음으로”"
                    } else {
                        "덩어리를 누르거나 “1번”, “2번”처럼 번호만 말하세요."
                    },
                ));
            }
            return page;
        }
        let saved = string(m, "saved");
        page = page.child(
            state
                .child(status.clone())
                .when(!saved.is_empty() && saved != status, |d| d.child(saved)),
        );

        let mut options = row();
        for (i, opt) in list(m, "options").iter().enumerate() {
            options = options.child(button(
                ("choice", i),
                opt.as_str().unwrap_or_default().to_owned(),
                format!("후보 {}", i + 1),
                false,
                cx,
            ));
        }
        if !list(m, "options").is_empty() {
            page = page.child(options);
        }
        if list(m, "rows").is_empty() {
            return page;
        }
        let mut tabs = row();
        for (i, title) in ["끊어 읽기", "성분과 연결", "성분 순 해석", "자연스러운 뜻"]
            .iter()
            .enumerate()
        {
            tabs = tabs.child(button(
                ("step", i),
                format!("{}. {title}", i + 1),
                title.to_string(),
                step == i as u64,
                cx,
            ));
        }
        {
            let core = m["core"] == true;
            tabs = tabs.child(button(
                "core",
                if core { "전체 보기" } else { "핵심만" }.into(),
                if core {
                    "전체 문장 보기"
                } else {
                    "핵심"
                }
                .into(),
                core,
                cx,
            ));
        }
        if !list(m, "refs").is_empty() {
            let numbers = m["numbers"] == true;
            let label = if numbers {
                "번호 숨기기"
            } else {
                "번호 보기"
            };
            tabs = tabs.child(button("numbers", label.into(), label.into(), numbers, cx));
        }
        if step == 0 && !list(m, "refs").is_empty() {
            tabs = tabs.child(button(
                "preview-links",
                "연결 보기".into(),
                "연결 보여 줘".into(),
                false,
                cx,
            ));
        }
        page = page.child(tabs);
        let mut content = div()
            .flex()
            .flex_col()
            .gap_1()
            .relative()
            .top(px(6. * (1. - t)))
            .opacity(0.65 + 0.35 * t);
        if step == 1 {
            content = content.child(
                div()
                    .type_style(ink::LABEL)
                    .text_color(rgb(MINT))
                    .child(string(m, "guide")),
            );
        }
        if step > 0 && !list(m, "refs").is_empty() {
            let mut controls = row();
            for (id, _) in list(m, "refs").iter().enumerate() {
                let label = format!("연결 {}", id + 1);
                controls = controls.child(button(
                    ("link", id),
                    label.clone(),
                    label,
                    links.active == Some(id),
                    cx,
                ));
            }
            if links.locked.is_some() {
                controls = controls.child(button(
                    "clear-link",
                    "연결 해제".into(),
                    "연결 해제".into(),
                    false,
                    cx,
                ));
            }
            content = content.child(controls);
        }
        if step > 0 && !list(m, "refs").is_empty() {
            let note = links
                .active
                .map(|id| string(&m["refs"][id], "note"))
                .unwrap_or_else(|| {
                    "밑줄에 마우스를 올리거나 “연결 보여 줘”, “다음 연결”이라고 말하세요.".into()
                });
            content = content.child(
                div()
                    .type_style(ink::LABEL)
                    .text_color(rgb(links.active.map(link_color).unwrap_or(MUTED)))
                    .child(note),
            );
        }
        let mut flow = div()
            .flex()
            .gap_1()
            .when(step == 0, |d| d.flex_wrap())
            .when(step > 0, |d| d.flex_col());
        for c in list(m, "rows") {
            let i = c["index"].as_u64().unwrap_or_default() as usize;
            let label = string(c, "role");
            let role = Role::parse(&label);
            let (tint, accent) = role.colors();
            let selected = links.active.is_some_and(|id| {
                list(c, "positions")
                    .iter()
                    .any(|pos| list(&m["refs"][id], "positions").contains(pos))
            });
            let active = selected || (links.active.is_none() && c["active"] == true);
            let dim = c["optional"] == true && !active;
            let expandable = step > 0 && c["expandable"] == true;
            let expanded = !list(c, "detail").is_empty();
            let mut part = div()
                .id(("part", i))
                .max_w_full()
                .rounded(px(7.))
                .py_1()
                .px_2()
                .opacity(if dim { 1. - 0.76 * emphasis } else { 1. })
                .border_1()
                .border_color(rgb(if active {
                    links.active.map(link_color).unwrap_or(MINT)
                } else if role == Role::Verb {
                    0x824950
                } else {
                    tint
                }))
                .bg(rgb(if role == Role::Verb {
                    0x2a1f23
                } else {
                    ink::ACTION
                }))
                .child(
                    links
                        .line(c, cx)
                        .text_color(rgb(accent))
                        .when(role == Role::Verb, |d| {
                            d.font_weight(FontWeight::EXTRA_BOLD)
                        }),
                );
            if step > 0 {
                let mut labels = row().mt_1().child(role.badge(label)).child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(ink::TEXT))
                        .child(string(c, "link")),
                );
                if expandable {
                    let cmd = format!("내부 구조 {}", i + 1);
                    labels = labels.child(button(
                        ("expand", i),
                        if expanded {
                            "안쪽 절 접기 ▲"
                        } else {
                            "안쪽 절 펼치기 ▼"
                        }
                        .into(),
                        cmd.clone(),
                        expanded,
                        cx,
                    ));
                    part = part
                        .cursor_pointer()
                        .hover(move |s| s.border_color(rgb(accent)))
                        .on_click(cx.listener(move |p, _, _, cx| p.reader_command(&cmd, cx)));
                }
                part = part.child(labels);
                for (j, v) in list(c, "detail").iter().enumerate() {
                    if let Some(note) = v.as_str() {
                        if !note.is_empty() {
                            part = part.child(
                                div()
                                    .type_style(ink::LABEL)
                                    .text_color(rgb(MUTED))
                                    .child(note.to_owned()),
                            );
                        }
                        continue;
                    }
                    let tag = string(v, "role");
                    let inner = Role::parse(&tag);
                    let mut detail = row()
                        .mt_1()
                        .type_style(ink::LABEL)
                        .child(inner.badge(tag))
                        .child(links.line(v, cx).text_color(rgb(inner.colors().1)))
                        .child(string(v, "gloss"));
                    let omitted = string(v, "omitted");
                    let showing = v["showing"] == true;
                    if !string(v, "note").is_empty() {
                        let pos = v["pos"].as_u64().unwrap_or_default() + 1;
                        let name = if omitted.is_empty() {
                            "생략"
                        } else {
                            &omitted
                        };
                        detail = detail.child(button(
                            ("omit", j),
                            format!("{name} {}", if showing { "▲" } else { "▼" }),
                            format!("생략 {pos}"),
                            showing,
                            cx,
                        ));
                    } else if !omitted.is_empty() {
                        detail = detail.child(div().text_color(rgb(0xffd78e)).child(omitted));
                    }
                    part = part.child(detail);
                    if showing {
                        part = part.child(
                            div()
                                .type_style(ink::LABEL)
                                .text_color(rgb(0xffd78e))
                                .child(string(v, "note")),
                        );
                    }
                }
            }
            if step >= 2 {
                part = part.child(
                    div()
                        .mt_1()
                        .border_t_1()
                        .border_color(rgb(ink::EDGE))
                        .text_color(rgb(ink::TEXT))
                        .child(string(c, "gloss")),
                );
            }
            flow = flow.child(part);
        }
        content = content.child(flow);
        if step == 3 {
            content = content
                .child(
                    div()
                        .mt_1()
                        .type_style(ink::LABEL)
                        .text_color(rgb(MINT))
                        .child("4단계 · 자연스러운 뜻"),
                )
                .child(div().type_style(ink::QUESTION).child(string(m, "natural")))
                .child(format!(
                    "다음에도 쓸 기준  ·  {}",
                    string(m, "criterion")
                        .trim_start_matches("다음에도 쓸 기준")
                        .trim_start_matches([' ', ':', '·'])
                ));
        }
        let mut nav = row().justify_between();
        for (id, label, cmd, disabled) in [
            ("back-step", "← 이전 단계", "이전 단계", step == 0),
            (
                "forward-step",
                if step == 3 {
                    "학습 완료"
                } else {
                    "다음 단계 →"
                },
                "다음 단계",
                step == 3,
            ),
        ] {
            nav = if disabled {
                nav.child(
                    div()
                        .type_style(ink::LABEL)
                        .text_color(rgb(MUTED))
                        .child(label),
                )
            } else {
                nav.child(button(
                    id,
                    label.into(),
                    cmd.into(),
                    id == "forward-step",
                    cx,
                ))
            };
        }
        content = content.child(nav);
        page.child(content)
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn reader_triggers_are_explicit() {
    for q in [
        "해석.",
        "해석해 줘",
        "복사한 내용 해석",
        "선택한 문장 해석",
        "선택한 문장을 상변식으로 분석해 줘.",
    ] {
        assert!(trigger(q));
    }
    for q in [
        "분석",
        "구문 분석",
        "구문 분석해 줘",
        "해석하지 마",
        "해석 말고 요약",
        "이거 분석하지 마",
        "구문 분석 말고 요약",
    ] {
        assert!(!trigger(q));
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn template_colors() {
    for (label, role) in [
        ("주어(누가)", Role::Subject),
        ("동격(주어 설명)", Role::Apposition),
        ("동사(어쩐다)", Role::Verb),
        ("부사어(무엇에 관해)", Role::Modifier),
        ("관계사절 내 주어", Role::Subject),
        ("동사원형", Role::Object),
        ("set의 목적어", Role::Object),
        ("서술부", Role::Verb),
        ("중심 명사", Role::Head),
    ] {
        assert_eq!(Role::parse(label), role);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn reader_link_navigation() {
    assert_eq!(next_link(&[0, 2], None), Some(0));
    assert_eq!(next_link(&[0, 2], Some(0)), Some(2));
    assert_eq!(next_link(&[0, 2], Some(2)), None);
    for command in [
        "그냥 넘어가자",
        "넘어가자",
        "답 알려줘",
        "그냥 답 알려줘",
        "1번",
        "2 번.",
        "일 번",
        "이 번.",
        "12번",
        "2번 들어가",
        "해석",
        "2번 알아요.",
        "1번 3번 5번 알아요",
        "일 번, 삼 번, 오 번 다시 표시.",
        "이 번 다시 표시",
        "이 뜻 알아요.",
        "세 번째 단어 알아요",
        "damaged 알아요",
        "뜻 다시 표시",
        "helped 연결",
        "이전 연결",
        "다음 연결.",
        "연결 보여 줘",
        "이 번 연결",
        "6번 단어 연결",
    ] {
        assert!(super::reader_control(command));
    }
    for s in [
        "이번 주",
        "2번은 어려워",
        "0번",
        "이거 연결하지 마",
        "연결을 설명하는 문장",
        "내일 연결할까",
        "나는 이 뜻 알아요",
        "세 번째 단어 몰라요",
        "1번 3번 말고 5번 알아요",
        "1번 3번 알아요 취소",
    ] {
        assert!(!super::reader_control(s));
    }
}
