#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Push,
    Ask,
    Live,
    Draft,
    Quick,
}
#[derive(Clone)]
pub enum Event {
    Press,
    Release,
    Tap,
    AbortPress,
    Toggle,
    Stop,
    Review,
    Unlocked,
    Job(String, u64, bool),
    Archive(V),
    Resume(V),
    Forget(String, u64),
    Clear,
    Draft,
    Quick,
    Fast,
    Boost,
    Raw,
    Periods,
    Breaks,
    Term,
    Shortcuts,
    Stats,
    Exit,
    Worker(serde_json::Value),
    Tick,
    Lost,
}

use crate::usage::{self, Key};
use crate::{
    caption::{Caption, DONE_END, DONE_HOLD, Stage},
    desktop::{self, Icon, Menu, Status, notify},
    dictation::{Transcript, clean},
    review::Sheet,
    text,
};
use anyhow::{Result, ensure};
use gpui::{AsyncApp, WindowHandle};
use ksni::blocking::TrayMethods;
use serde_json::{Value as V, json};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{ChildStdin, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use zbus::blocking::Connection;

#[derive(Default)]
struct History(VecDeque<(Instant, String, bool, crate::learning::Line)>);
impl History {
    fn add(&mut self, lines: Vec<String>, warning: bool) {
        for line in lines {
            let mut sentence = String::new();
            for word in line.split_whitespace() {
                if sentence.ends_with(['.', '?', '!', '。', '？', '！']) && !word.starts_with('[')
                {
                    self.push(std::mem::take(&mut sentence), warning)
                }
                if !sentence.is_empty() {
                    sentence.push(' ')
                }
                sentence.push_str(word);
            }
            if !sentence.is_empty() {
                self.push(sentence, warning)
            }
        }
    }
    fn push(&mut self, line: String, warning: bool) {
        if self.0.len() >= 10 {
            self.0.pop_front();
        }
        self.0
            .push_back((Instant::now(), line, warning, Default::default()));
    }
    fn expire(&mut self) {
        self.0.retain(|p| p.0.elapsed().as_secs() < 600)
    }
}
struct Voice {
    bus: Connection,
    status: Status,
    tray: ksni::blocking::Handle<Icon>,
    menu: Menu,
    stdin: ChildStdin,
    listen: bool,
    serial: u64,
    transcript: Option<Transcript>,
    history: History,
    archive: Option<std::process::Child>,
    tx: async_channel::Sender<Event>,
    sheet: Option<Sheet>,
    caption: Option<WindowHandle<Caption>>,
    panel: Option<WindowHandle<crate::ask::Panel>>,
    badge: Option<WindowHandle<crate::ask::Badge>>,
    restore_pending: bool,
    confirmation: Option<(WindowHandle<Caption>, Instant)>,
    began: Option<Instant>,
    fade: Option<Instant>,
    warned: bool,
    presenting: bool,
    retry: Instant,
    released: Option<Instant>,
}
impl Voice {
    fn clear_recent(&mut self) {
        self.history.0.clear();
    }
    fn sync(&mut self) {
        self.menu.count = self.history.0.len();
        self.menu.review = self.sheet.is_some();
        let state = if !self.menu.ready {
            "모델 준비 중"
        } else if let Some(sheet) = &self.sheet {
            sheet.status
        } else if self.menu.finishing {
            "마지막 문장 확인 중"
        } else {
            match self.menu.mode {
                None if self.presenting => "AI 대화 듣는 중",
                None => "마이크 꺼짐 · 클릭해서 받아쓰기 시작",
                Some(_) if self.began.is_none() => "연결 중",
                Some(Mode::Ask) => "니름 질문 듣는 중",
                Some(Mode::Push) => "오른쪽 Ctrl을 떼면 정리 후 입력",
                Some(Mode::Live) => "실시간 받아쓰기 중 · 클릭해서 완료",
                Some(Mode::Quick) => "듣는 중 · 클릭해서 중지",
                Some(Mode::Draft) => "초안 녹음 중 · 클릭해서 완료",
            }
        };
        self.menu.state = format!("nirm · {state}");
        *self.status.lock().unwrap() = self.menu.state.clone();
        self.tray.update(|icon| icon.menu = self.menu.clone());
    }
    fn command(&mut self, op: &str) -> Result<()> {
        writeln!(self.stdin, "{}", json!({"epoch":self.serial,"op":op}))?;
        Ok(())
    }
    fn release_panel(&mut self) -> Result<()> {
        if self.presenting {
            self.presenting = false;
            self.command("stop")?;
            self.sync();
        }
        Ok(())
    }
    fn presentation(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let active = self.menu.ready
            && self.transcript.is_none()
            && self.sheet.is_none()
            && self
                .panel
                .is_some_and(|h| h.read_with(cx, |p, _| p.hands_free()).unwrap_or(false));
        if !active {
            return self.release_panel();
        }
        if !self.presenting && Instant::now() >= self.retry {
            self.serial += 1;
            let mut hints = crate::snippets::hints(None, true);
            if self
                .panel
                .is_some_and(|h| h.read_with(cx, |p, _| p.reading_active()).unwrap_or(false))
            {
                hints.splice(
                    0..0,
                    [
                        "분석",
                        "다음 문장",
                        "반복",
                        "표현 보기",
                        "핵심만 보기",
                        "성분 순 해석",
                        "학습 완료",
                        "내부 구조",
                        "자연스러운 뜻",
                        "분석 취소",
                        "연결 보여 줘",
                        "다음 연결",
                        "이전 연결",
                        "연결 해제",
                        "연결 설명",
                        "1번 연결",
                        "2번 연결",
                        "3번 연결",
                        "생략 설명",
                        "다음 단계",
                        "이전 단계",
                        "안쪽 절 펼치기",
                        "안쪽 절 접기",
                        "번호 보기",
                        "낭독",
                        "읽어 줘",
                        "원문 읽어 줘",
                        "1번",
                        "2번",
                        "3번",
                        "4번",
                        "5번",
                        "6번",
                        "뒤로",
                        "처음으로",
                        "덩어리 보기",
                        "해석 보여 줘",
                        "해석 숨기기",
                        "2번 해석",
                        "순서대로",
                        "다음 덩어리",
                        "이전 덩어리",
                        "들어가",
                        "한눈에 보기",
                        "힌트",
                    ]
                    .map(String::from),
                );
                hints.truncate(crate::snippets::MAX_HINTS);
            }
            writeln!(
                self.stdin,
                "{}",
                json!({"op":"present","shortcut_hints":hints,"live":true,"epoch":self.serial,"mode":"continuous","source":"mic","hints":["잠깐 듣지 마","정지","반복","닫기","추가 질문","진행 상황","방향 변경","작업 내역 보여줘","이전 답변","다음 페이지","이전 페이지","위로","아래로","맨 위로","맨 아래로","스크롤 내려 줘","스크롤 올려 줘"]})
            )?;
            self.presenting = true;
            self.sync();
        }
        Ok(())
    }
    fn start(&mut self, mode: Mode) -> Result<()> {
        self.release_panel()?;
        crate::ask::speech::cancel();
        let rules = text::read(text::SPELL)
            .and_then(|s| text::rules(&s))
            .unwrap_or_else(|_| {
                notify("표기 사전을 읽지 못해 원문을 사용합니다.");
                vec![]
            });
        let context = if mode == Mode::Draft {
            String::new()
        } else {
            desktop::focus(&self.bus)
        };
        usage::hit(match mode {
            Mode::Ask => unreachable!("a question starts as a press"),
            Mode::Push => Key::Push,
            Mode::Live => Key::Live,
            Mode::Draft => Key::Draft,
            Mode::Quick => Key::Quick,
        });
        if self.menu.fast {
            usage::hit(Key::Fast)
        }
        if self.menu.boost {
            usage::hit(Key::Boost)
        }
        self.serial += 1;
        self.menu.mode = Some(mode);
        self.warned = false;
        let mut t = Transcript::new(mode, context, self.menu.fast, rules);
        t.formatting = self.menu.formatting;
        if !t.formatting.raw && matches!(mode, Mode::Push | Mode::Live) {
            t.snippets = crate::snippets::Book::load(crate::snippets::FILE).unwrap_or_else(|_| {
                notify("음성 단축 문구를 읽지 못해 일반 받아쓰기로 진행합니다.");
                Default::default()
            });
        }
        let shortcut_hints = if !t.formatting.raw && matches!(mode, Mode::Push | Mode::Live) {
            crate::snippets::hints(Some(&t.snippets), mode == Mode::Push)
        } else {
            vec![]
        };
        self.transcript = Some(t);
        writeln!(
            self.stdin,
            "{}",
            json!({"op":"start","shortcut_hints":shortcut_hints,"epoch":self.serial,"source":"mic","mode":"continuous","draft":mode!=Mode::Quick,"live":matches!(mode,Mode::Live|Mode::Push),"silence":if self.menu.fast{7}else{23},"glossary":self.menu.boost})
        )?;
        Ok(())
    }
    fn close_panel(&mut self, cx: &mut AsyncApp) {
        let _ = self.release_panel();
        if let Some(h) = self.panel.take() {
            let _ = h.update(cx, |v, w, cx| v.dismiss(w, cx));
        }
    }
    async fn tap(&mut self, cx: &mut AsyncApp) {
        // The same live stream is already recording. Never restart it or send its
        // contents through the input method when the key was only tapped.
        if let Some(h) = self.caption.take() {
            let _ = h.update(cx, |v, w, cx| v.dismiss(w, cx));
        }
        if self
            .panel
            .is_some_and(|h| h.read_with(cx, |p, _| p.closing()).unwrap_or(true))
        {
            self.panel = None;
        }
        if let Some(h) = self.panel {
            match h.update(cx, |panel, _, cx| panel.tap(cx)) {
                Ok(true) => {
                    self.cancel(cx);
                    return;
                }
                Ok(false) => {}
                Err(_) => self.panel = None,
            }
        }
        if self.panel.is_none() {
            match cx.update(crate::ask::Panel::open).await {
                Ok(h) => self.panel = Some(h),
                Err(_) => {
                    self.cancel(cx);
                    notify("니름 질문 패널을 열 수 없습니다.");
                    return;
                }
            }
        }
        if let Some(h) = self.panel {
            let _ = h.update(cx, |p, _, cx| p.probe(false, cx));
        }
        crate::ask::prepare_question();
        self.transcript.as_mut().unwrap().switch_to_question();
        self.menu.mode = Some(Mode::Ask);
    }
    fn display(&mut self, cx: &mut AsyncApp, stage: Stage, t: Option<&str>) {
        if self.menu.mode == Some(Mode::Ask) {
            if let (Some(panel), Some(s)) = (self.panel, t) {
                let _ = panel.update(cx, |v, _, cx| v.update_text(s.into(), cx));
            }
            return;
        }
        if let Some(h) = &self.caption {
            self.fade = (stage == Stage::Done).then(Instant::now);
            let _ = h.update(cx, |v, _, cx| v.set(stage, t, cx));
        }
    }
    fn dismiss_confirmation(&mut self, cx: &mut AsyncApp) {
        if let Some((h, _)) = self.confirmation.take() {
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
    }
    fn cancel(&mut self, cx: &mut AsyncApp) {
        self.dismiss_confirmation(cx);
        if self.menu.mode == Some(Mode::Ask) {
            self.close_panel(cx);
        }
        if self.menu.mode.is_some() {
            if self.menu.mode != Some(Mode::Quick) {
                usage::hit(Key::Cancel);
            }
            let _ = self.command("stop");
        }
        self.idle(cx);
    }
    fn idle(&mut self, cx: &mut AsyncApp) {
        if let Some(h) = self.caption.take() {
            let _ = h.update(cx, |v, w, cx| v.dismiss(w, cx));
        }
        self.released = None;
        self.began = None;
        self.fade = None;
        self.menu.mode = None;
        self.transcript = None;
        self.menu.finishing = false;
    }
    fn finish(&mut self, cx: &mut AsyncApp) -> Result<()> {
        if self.menu.finishing {
            return Ok(());
        }
        if self.menu.mode == Some(Mode::Quick) {
            self.cancel(cx);
            return Ok(());
        }
        self.menu.finishing = true;
        self.display(cx, Stage::Finish, None);
        self.command("finish")
    }
    fn deliver(&mut self, cx: &mut AsyncApp, s: String) {
        let t = self.transcript.as_mut().unwrap();
        let sent = t.deliver(s, |ctx, text| desktop::commit(&self.bus, ctx, text));
        if t.mode == Mode::Live
            && !t.blocked
            && let (Some(raw), Some(result)) = (t.lines.last(), sent.as_ref())
        {
            crate::archive::record("stt", "", raw, result);
        }
        if matches!(t.mode, Mode::Push | Mode::Ask) && !self.menu.finishing && t.order.complete() {
            let preview = t.preview_text("");
            let stage = if t.blocked {
                Stage::Blocked
            } else {
                Stage::Hold
            };
            self.display(cx, stage, Some(&preview));
        } else if let Some(result) = sent
            && t.order.complete()
        {
            let stage = if t.blocked {
                Stage::Blocked
            } else {
                Stage::Done
            };
            self.display(cx, stage, Some(&result));
        }
    }
    async fn open(
        &mut self,
        cx: &mut AsyncApp,
        original: String,
        recent: bool,
        warning: bool,
        term: bool,
    ) {
        let lines = if recent {
            self.history.0.iter().map(|p| p.3.clone()).collect()
        } else {
            vec![]
        };
        match Sheet::open(
            cx,
            original,
            lines,
            warning,
            term,
            self.menu.formatting,
            None,
        )
        .await
        {
            Ok(sheet) => {
                self.sheet = Some(sheet);
                if term {
                    usage::hit(Key::Term)
                } else if recent {
                    usage::hit(Key::Review)
                }
            }
            Err(_) => notify("검토창을 열지 못했습니다."),
        }
    }
    async fn end(&mut self, cx: &mut AsyncApp, mut missing: bool) {
        let Some(t) = self.transcript.as_mut() else {
            return;
        };
        missing |= !t.order.complete();
        if let Some((_, raw)) = t.held.take() {
            if missing {
                t.lines.push(raw)
            } else {
                self.deliver(cx, raw);
            }
        }
        let mut t = self.transcript.take().unwrap();
        if t.mode == Mode::Ask {
            self.idle(cx);
            if missing || t.blocked || t.lines.is_empty() {
                self.close_panel(cx);
                if missing || t.blocked {
                    notify("질문을 인식하지 못해 전송하지 않았습니다.")
                }
            } else if let Some(h) = self.panel {
                let question = t.preview_text("");
                let _ = h.update(cx, |p, _, cx| p.complete(question, cx));
            }
            return;
        }
        if !missing && !t.blocked && t.mode == Mode::Push && !t.formatting.raw {
            let raw = t.lines.join(" ");
            if t.snippets.expand(&raw).is_none() && desktop::focus(&self.bus) == t.context {
                if let Some(h) = self.panel
                    && h.read_with(cx, |p, _| p.reading_active() && !p.closing())
                        .unwrap_or(false)
                    && (crate::ask::reader_control(&raw)
                        || (!crate::ask::reader_trigger(&raw)
                            && raw.chars().any(|c| ('가'..='힣').contains(&c))
                            && h.read_with(cx, |p, _| p.awaiting_interpretation(&t.context))
                                .unwrap_or(false)))
                {
                    self.idle(cx);
                    let _ = h.update(cx, |p, w, cx| {
                        p.present(&json!({"kind":"final","text":raw}), w, cx)
                    });
                    return;
                }
                if crate::ask::reader_trigger(&raw) {
                    self.idle(cx);
                    if self
                        .panel
                        .is_none_or(|h| h.read_with(cx, |p, _| p.closing()).unwrap_or(true))
                    {
                        self.panel = cx.update(crate::ask::Panel::open).await.ok();
                    }
                    if let Some(h) = self.panel {
                        let _ = h.update(cx, |p, _, cx| {
                            p.start_reader(
                                if raw.contains("복사한") {
                                    b'C'
                                } else {
                                    b'S'
                                },
                                cx,
                            );
                            p.bind_reader_input(t.context.clone());
                        });
                    } else {
                        notify("니름 독해 패널을 열 수 없습니다.");
                    }
                    return;
                }
                if crate::snippets::signal(&raw) {
                    self.idle(cx);
                    return;
                }
            }
        }
        if !missing
            && let Some(result) = t.commit_press(|ctx, text| desktop::commit(&self.bus, ctx, text))
        {
            if let Some(at) = self.released.take() {
                usage::release(at.elapsed())
            }
            crate::archive::record("stt", "", &t.lines.join(" "), &result);
            self.display(cx, Stage::Done, Some(&result));
            self.confirmation = self.caption.take().map(|h| (h, Instant::now()));
        }
        if missing {
            usage::hit(Key::Error)
        } else if t.blocked {
            usage::hit(Key::Blocked)
        } else if t.order.spoken == 0 {
            usage::hit(Key::Empty)
        }
        self.idle(cx);
        if missing {
            if let Some(s) = t.lines.last_mut() {
                s.push_str(" [다음 구간부터 확인 필요]")
            }
            notify("인식이 중단됐습니다. 입력한 내용을 확인하세요.");
        } else if t.blocked {
            if let Some(formatted) = t.recovery.take() {
                let original = t.lines.join(" ");
                self.history.add(t.lines, true);
                match Sheet::open(
                    cx,
                    original,
                    vec![],
                    true,
                    false,
                    t.formatting,
                    Some(formatted),
                )
                .await
                {
                    Ok(sheet) => self.sheet = Some(sheet),
                    Err(_) => {
                        notify("검토창을 열지 못했습니다. 최근 받아쓰기에서 원문을 확인하세요.")
                    }
                }
                return;
            } else if t.multiline_failed {
                notify(
                    "여러 줄 입력을 확인하지 못했습니다. 트레이의 음성 단축 문구에서 복사할 수 있습니다.",
                );
            } else {
                notify("자동 입력을 중단했습니다. 받아쓰기 내용을 확인하세요.")
            }
        }
        if t.lines.is_empty() {
            return;
        }
        if matches!(t.mode, Mode::Live | Mode::Push) {
            self.history.add(t.lines, t.blocked || missing);
        } else {
            self.open(cx, t.lines.join(" "), false, missing || t.blocked, false)
                .await;
        }
    }
    async fn event(&mut self, v: V, cx: &mut AsyncApp) -> Result<()> {
        let kind = v["kind"].as_str().unwrap_or("");
        if kind == "ready" {
            ensure!(
                !self.menu.ready && v["version"] == 1 && v["rate"] == 16000,
                "bad worker"
            );
            self.menu.ready = true;
            if std::mem::take(&mut self.listen) {
                self.start(Mode::Live)?
            }
            return Ok(());
        }
        if v["epoch"] == self.serial && self.presenting {
            if let Some(h) = self.panel {
                let _ = h.update(cx, |p, w, c| p.present(&v, w, c));
            }
            if kind == "stopped" || kind == "error" {
                self.presenting = false;
                self.retry = Instant::now() + Duration::from_millis(400);
                self.sync();
            } else if !self
                .panel
                .is_some_and(|h| h.read_with(cx, |p, _| p.hands_free()).unwrap_or(false))
            {
                self.release_panel()?;
            }
            return Ok(());
        }
        if v["epoch"] != self.serial || self.transcript.is_none() {
            return Ok(());
        }
        let n = v["utterance"].as_u64().unwrap_or(0);
        let t = self.transcript.as_mut().unwrap();
        match kind {
            "listening" => {
                self.began = Some(Instant::now());
                if matches!(t.mode, Mode::Live | Mode::Push)
                    && self.caption.is_none()
                    && !self.menu.finishing
                    && std::env::var_os("WAYLAND_DISPLAY").is_some()
                {
                    let push = t.mode == Mode::Push;
                    match cx.update(|cx| Caption::open(cx, push)).await {
                        Ok(w) => {
                            self.caption = Some(w);
                            usage::hit(Key::Captions)
                        }
                        Err(_) => notify("자막을 표시할 수 없어 자동 입력만 계속합니다."),
                    }
                }
            }
            "level" => {
                if self.menu.mode == Some(Mode::Ask) {
                    if let (Some(h), Some(rms)) = (self.panel, v["rms"].as_f64()) {
                        let _ = h.update(cx, |v, _, c| v.meter(rms as f32, c));
                    }
                } else if let Some(h) = self.caption
                    && let Some(rms) = v["rms"].as_f64()
                {
                    let _ = h.update(cx, |v, _, c| v.meter(rms as f32, c));
                }
            }
            "preview" => {
                if !self.menu.finishing && t.order.preview(n, v["end"].as_u64().unwrap_or(0)) {
                    let mut s = clean(v["text"].as_str().unwrap_or(""));
                    if let Some((_, held)) = &t.held {
                        s = text::join(held, &s)
                    }
                    let stage = if t.blocked {
                        Stage::Blocked
                    } else {
                        Stage::Listen
                    };
                    let s = t.preview_text(&s);
                    self.display(cx, stage, Some(&s));
                }
            }
            "settled" => {
                if let Some(raw) = t.settle(n, v["frames"].as_u64().unwrap_or(0)) {
                    self.deliver(cx, raw)
                }
            }
            "stopped" => self.end(cx, !self.menu.finishing).await,
            "error" => self.end(cx, true).await,
            _ => {
                t.order.accept(&v)?;
                match kind {
                    "speech" if !self.menu.finishing => {
                        let text = t.held.as_ref().map(|h| h.1.clone()).unwrap_or_default();
                        let stage = if t.blocked {
                            Stage::Blocked
                        } else {
                            Stage::Listen
                        };
                        let text = t.preview_text(&text);
                        self.display(cx, stage, Some(&text))
                    }
                    "endpoint" if !self.menu.finishing => self.display(cx, Stage::Process, None),
                    "final" => {
                        usage::hit(Key::Final);
                        let reason = v["end_reason"].as_str().unwrap();
                        let raw = clean(v["text"].as_str().unwrap());
                        if let Some(s) = t.segment(n, reason, raw) {
                            self.deliver(cx, s);
                            if self
                                .transcript
                                .as_ref()
                                .is_some_and(|t| t.mode == Mode::Quick && t.blocked)
                            {
                                self.command("stop")?;
                                self.end(cx, false).await;
                            }
                        } else if n == t.order.spoken && !self.menu.finishing {
                            let held = t.held.as_ref().unwrap().1.clone();
                            self.display(cx, Stage::Hold, Some(&held));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    async fn handle(&mut self, event: Event, cx: &mut AsyncApp) -> Result<bool> {
        let before = self.menu.clone();
        if self.restore_pending
            && matches!(
                event,
                Event::Unlocked | Event::Press | Event::Toggle | Event::Archive(_) | Event::Job(..)
            )
        {
            crate::ask::restore();
            self.restore_pending = false;
        }
        let free = self.transcript.is_none() && self.sheet.is_none();
        if self
            .confirmation
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= DONE_END)
            || matches!(
                event,
                Event::Toggle
                    | Event::Press
                    | Event::Draft
                    | Event::Quick
                    | Event::Review
                    | Event::Clear
                    | Event::Stats
                    | Event::Shortcuts
                    | Event::Term
            )
        {
            self.dismiss_confirmation(cx);
        }
        if self.presenting
            && matches!(
                event,
                Event::Press | Event::Draft | Event::Quick | Event::Toggle
            )
            && let Some(h) = self.panel
        {
            let _ = h.update(cx, |p, _, c| p.mic_state("마이크 양보 중", c));
        }
        match event {
            Event::Lost => {
                self.end(cx, true).await;
                notify("음성 인식기가 종료됐습니다. nirm을 다시 시작하세요.");
                return Ok(false);
            }
            Event::Exit | Event::Stop => {
                self.release_panel()?;
                self.listen = false;
                if let Some(mut child) = self.archive.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                crate::ask::reset();
                self.restore_pending = true;
                self.menu.entries.clear();
                self.menu.jobs = 0;
                self.menu.unread = 0;
                self.menu.approvals = 0;
                // Lock and shutdown must clear sensitive pixels immediately.
                if let Some(h) = self.panel.take() {
                    let _ = h.update(cx, |_, w, _| w.remove_window());
                }
                if let Some(h) = self.caption.take() {
                    let _ = h.update(cx, |_, w, _| w.remove_window());
                }
                self.cancel(cx);
                self.clear_recent();
                if let Some(s) = self.sheet.take() {
                    s.close(cx)
                }
                if matches!(event, Event::Exit) {
                    return Ok(false);
                }
            }
            Event::Worker(v) => self.event(v, cx).await?,
            Event::Press if free && self.menu.ready => self.start(Mode::Push)?,
            Event::Tap if self.menu.mode == Some(Mode::Push) && !self.menu.finishing => {
                self.tap(cx).await
            }
            Event::Tap if self.menu.mode == Some(Mode::Ask) && !self.menu.finishing => {
                if let Some(h) = self.panel {
                    let _ = h.update(cx, |p, _, cx| p.confirm(cx));
                }
                self.finish(cx)?;
            }
            Event::Release if self.menu.mode == Some(Mode::Push) && !self.menu.finishing => {
                self.released = Some(Instant::now());
                self.finish(cx)?
            }
            Event::AbortPress if self.menu.mode == Some(Mode::Push) => self.cancel(cx),
            Event::Toggle if self.menu.mode == Some(Mode::Push) => {}
            Event::Toggle => {
                if !self.menu.ready {
                    self.listen = !self.listen
                } else if self.transcript.is_some() {
                    self.finish(cx)?
                } else if self.sheet.as_ref().is_some_and(|s| s.guard.dirty.get()) {
                    notify("열려 있는 nirm 편집창을 먼저 닫아 주세요.")
                } else {
                    if let Some(s) = self.sheet.take() {
                        s.close(cx)
                    }
                    self.start(Mode::Live)?;
                }
            }
            Event::Draft if free && self.menu.ready => self.start(Mode::Draft)?,
            Event::Draft if self.menu.mode == Some(Mode::Draft) => self.finish(cx)?,
            Event::Quick if free && self.menu.ready => self.start(Mode::Quick)?,
            Event::Quick if self.transcript.is_some() => self.cancel(cx),
            Event::Clear if free => {
                self.clear_recent();
                usage::hit(Key::Clear)
            }
            Event::Raw if free => self.menu.formatting.raw ^= true,
            Event::Periods if free => self.menu.formatting.periods ^= true,
            Event::Breaks if free => self.menu.formatting.breaks ^= true,
            Event::Fast if free => {
                self.menu.fast = !self.menu.fast;
                usage::hit(Key::FastToggle)
            }
            Event::Boost if free => {
                self.menu.boost = !self.menu.boost;
                usage::hit(Key::BoostToggle)
            }
            Event::Stats if free => match crate::dashboard::open(cx).await {
                Ok(sheet) => {
                    self.sheet = Some(sheet);
                    usage::hit(Key::Dashboard)
                }
                Err(_) => notify("사용 통계를 열지 못했습니다."),
            },
            Event::Shortcuts if free => match crate::shortcuts::open(cx).await {
                Ok(sheet) => {
                    self.sheet = Some(sheet);
                    usage::hit(Key::Shortcuts)
                }
                Err(_) => {
                    notify("단축 문구를 열 수 없습니다. config/snippets.local.json을 확인하세요.")
                }
            },
            Event::Term if free => self.open(cx, String::new(), false, false, true).await,
            Event::Job(id, key, run) if free => {
                self.close_panel(cx);
                if let Ok(h) = cx.update(crate::ask::Panel::open).await {
                    self.panel = Some(h);
                    let _ = h.update(cx, |p, _, cx| p.reopen(id, key, run, cx));
                } else {
                    notify("작업 패널을 열 수 없습니다.")
                }
            }
            Event::Archive(spec) if free => {
                self.close_panel(cx);
                if self
                    .archive
                    .as_mut()
                    .is_none_or(|child| child.try_wait().ok().flatten().is_some())
                {
                    match crate::archive::open(self.tx.clone(), spec) {
                        Ok(child) => self.archive = Some(child),
                        Err(_) => notify("히스토리를 열 수 없습니다."),
                    }
                }
            }
            Event::Forget(id, key) => crate::ask::forget(&id, key),
            Event::Resume(data) if free => {
                self.close_panel(cx);
                crate::ask::resume(data);
                notify("대화를 선택했습니다. 오른쪽 Ctrl로 이어서 질문하세요.");
            }
            Event::Review if free => {
                self.history.expire();
                let items = &self.history.0;
                if !items.is_empty() {
                    let raw = items
                        .iter()
                        .map(|p| p.1.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.open(cx, raw, true, items.iter().any(|p| p.2), false)
                        .await;
                }
            }
            Event::Tick => {
                let visible = self
                    .panel
                    .is_some_and(|h| h.read_with(cx, |p, _| p.tracking()).unwrap_or(false));
                let state = crate::ask::poll(visible, free);
                self.menu.jobs = state.running;
                if self.menu.entries != state.entries
                    && let Some(panel) = self.panel
                {
                    let _ = panel.update(cx, |_, _, cx| cx.notify());
                }
                self.menu.entries = state.entries;
                self.menu.unread = state.unread;
                self.menu.approvals = state.approvals;
                if let Some(spec) = state.history {
                    let _ = self.tx.try_send(Event::Archive(spec));
                }
                if state.changed
                    && let Some(h) = self.panel
                {
                    let _ = h.update(cx, |p, _, cx| p.refresh(cx));
                }

                if self
                    .panel
                    .is_some_and(|p| p.read_with(cx, |p, _| p.expired()).unwrap_or(true))
                {
                    self.close_panel(cx);
                    if self.menu.mode == Some(Mode::Ask) {
                        self.cancel(cx);
                    }
                }
                self.presentation(cx)?;
                if self.menu.mode == Some(Mode::Ask)
                    && !self.menu.finishing
                    && self
                        .panel
                        .is_some_and(|h| h.read_with(cx, |p, _| p.confirmed()).unwrap_or(false))
                {
                    self.finish(cx)?;
                }
                self.menu.policy = usage::policy();
                if self.menu.policy.hidden.contains(&Key::FastToggle) && free {
                    self.menu.fast = false;
                }
                self.history.expire();
                if let Some(s) = self.sheet.as_ref() {
                    if s.guard.edited.get().elapsed().as_secs() >= 600 {
                        s.close(cx);
                        self.sheet = None
                    } else if s.handle.read_with(cx, |_, _| ()).is_err() {
                        self.sheet = None;
                    }
                }
                if self.fade.is_some_and(|at| at.elapsed() >= DONE_HOLD) {
                    self.display(cx, Stage::Listen, Some(""));
                }
                if let Some(at) = self.began
                    && self.menu.mode != Some(Mode::Quick)
                    && !self.menu.finishing
                {
                    if at.elapsed().as_secs() >= 300 {
                        if let Some(t) = &mut self.transcript
                            && t.mode != Mode::Ask
                        {
                            t.blocked = true;
                        }
                        self.finish(cx)?
                    } else if at.elapsed().as_secs() >= 270 && !self.warned {
                        self.warned = true;
                        notify(if self.menu.mode == Some(Mode::Ask) {
                            "30초 뒤 마이크를 끄고 질문을 보관합니다. 자동 전송하지 않습니다."
                        } else {
                            "30초 뒤 받아쓰기를 마칩니다."
                        })
                    }
                }
            }
            _ => {}
        }
        let compact = self.menu.mode.is_none()
            && self.panel.is_none()
            && self.sheet.is_none()
            && self.confirmation.is_none()
            && self.caption.is_none();
        crate::ask::Badge::sync(&mut self.badge, compact, &self.tx, cx).await;
        if before != self.menu
            || self.menu.review != self.sheet.is_some()
            || self.menu.count != self.history.0.len()
            || self.menu.mode.is_some() && self.began.is_some() && before.state.contains("연결 중")
        {
            self.sync()
        }
        Ok(true)
    }
}

pub fn run(listen: bool) -> Result<()> {
    let (tx, rx) = async_channel::unbounded();
    crate::ask::install_wake(tx.clone());
    let status = Status::default();
    let bus = desktop::connect(tx.clone(), status.clone())?;
    usage::start();
    crate::archive::start();
    crate::hotkey::listen(tx.clone());
    let menu = Menu {
        policy: usage::policy(),
        boost: Path::new(text::TERMS).is_file(),
        ..Menu::default()
    };
    let tray = Icon {
        tx: tx.clone(),
        menu: menu.clone(),
    }
    .assume_sni_available(true)
    .spawn()?;
    let mut worker = Command::new(std::env::current_exe()?)
        .arg("--worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = worker.stdin.take().unwrap();
    let output = worker.stdout.take().unwrap();
    let sender = tx.clone();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            if line.len() >= 65536 {
                break;
            }
            let Ok(v) = serde_json::from_str(&line) else {
                break;
            };
            if sender.send_blocking(Event::Worker(v)).is_err() {
                break;
            }
        }
        let _ = sender.try_send(Event::Lost);
        let _ = worker.wait();
    });
    let events = tx.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(150));
            if tx.try_send(Event::Tick).is_err() {
                break;
            }
        }
    });
    let mut voice = Voice {
        bus,
        status,
        menu,
        tray,
        stdin,
        listen,
        serial: 0,
        transcript: None,
        history: History::default(),
        archive: None,
        tx: events,
        sheet: None,
        caption: None,
        panel: None,
        badge: None,
        restore_pending: false,
        confirmation: None,
        began: None,
        fade: None,
        warned: false,
        presenting: false,
        retry: Instant::now(),
        released: None,
    };
    voice.sync();
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        crate::ink::install(cx);
        gpui_component::init(cx);
        crate::ask::restore();
        cx.spawn(async move |cx| {
            while let Ok(event) = rx.recv().await {
                match voice.handle(event, cx).await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => {
                        let _ = voice.command("stop");
                        voice.end(cx, true).await;
                        voice.sync();
                    }
                }
            }
            voice.cancel(cx);
            let _ = usage::request(usage::Change::Read);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_ten() {
        let mut h = History::default();
        h.add(
            vec!["0. 1. 2. 3. 4. 5. 6. 7. 8. 9. 10. v2.3.1 확인.".into()],
            false,
        );
        assert_eq!(h.0.len(), 10);
        assert_eq!(h.0[0].1, "2.");
        assert_eq!(h.0[9].1, "v2.3.1 확인.");
        h.0[0].0 -= Duration::from_secs(601);
        h.expire();
        assert_eq!(h.0.len(), 9);
    }
}
