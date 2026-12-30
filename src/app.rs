#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Push,
    Live,
    Draft,
    Quick,
}
#[derive(Clone)]
pub enum Event {
    Press,
    Release,
    AbortPress,
    Toggle,
    Stop,
    Review,
    Replay(u64),
    Clear,
    Draft,
    Quick,
    Fast,
    Boost,
    Term,
    Shortcuts,
    Exit,
    Worker(serde_json::Value),
    Tick,
    Lost,
}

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
struct Replay {
    serial: u64,
    created: Instant,
    text: String,
    attempted: Option<Instant>,
}
impl Replay {
    fn available(&self) -> bool {
        self.created.elapsed() < Duration::from_secs(600)
            && self
                .attempted
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
    }
    fn send(&mut self, serial: u64, send: impl FnOnce(&str) -> bool) -> Option<bool> {
        if serial != self.serial || !self.available() {
            return None;
        }
        self.attempted = Some(Instant::now());
        Some(send(&self.text))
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
    replay: Option<Replay>,
    sheet: Option<Sheet>,
    caption: Option<WindowHandle<Caption>>,
    confirmation: Option<(WindowHandle<Caption>, Instant)>,
    began: Option<Instant>,
    fade: Option<Instant>,
    warned: bool,
}
impl Voice {
    fn replay_id(&self) -> Option<u64> {
        self.replay
            .as_ref()
            .filter(|r| r.available())
            .map(|r| r.serial)
    }
    fn clear_recent(&mut self) {
        self.history.0.clear();
        self.replay = None;
    }
    fn sync(&mut self) {
        self.menu.count = self.history.0.len();
        self.menu.replay = self.replay_id();
        self.menu.review = self.sheet.is_some();
        let state = if !self.menu.ready {
            "모델 준비 중"
        } else if self.sheet.as_ref().is_some_and(|s| s.shortcuts) {
            "음성 단축 문구 관리 중"
        } else if self.sheet.is_some() {
            "받아쓰기 검토 중"
        } else if self.menu.finishing {
            "마지막 문장 확인 중"
        } else {
            match self.menu.mode {
                None => "마이크 꺼짐 · 클릭해서 받아쓰기 시작",
                Some(_) if self.began.is_none() => "연결 중",
                Some(Mode::Push) => "오른쪽 Ctrl을 떼면 정리 후 입력",
                Some(Mode::Live) => "실시간 받아쓰기 중 · 클릭해서 완료",
                Some(Mode::Quick) => "듣는 중 · 클릭해서 중지",
                Some(Mode::Draft) => "초안 녹음 중 · 클릭해서 완료",
            }
        };
        self.menu.state = format!("stt · {state}");
        *self.status.lock().unwrap() = self.menu.state.clone();
        self.tray.update(|icon| icon.menu = self.menu.clone());
    }
    fn command(&mut self, op: &str) -> Result<()> {
        writeln!(self.stdin, "{}", json!({"epoch":self.serial,"op":op}))?;
        Ok(())
    }
    fn start(&mut self, mode: Mode) -> Result<()> {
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
        self.serial += 1;
        self.menu.mode = Some(mode);
        self.warned = false;
        let mut t = Transcript::new(mode, context, self.menu.fast, rules);
        if matches!(mode, Mode::Push | Mode::Live) {
            t.snippets = crate::snippets::Book::load(crate::snippets::FILE).unwrap_or_else(|_| {
                notify("음성 단축 문구를 읽지 못해 일반 받아쓰기로 진행합니다.");
                Default::default()
            });
        }
        self.transcript = Some(t);
        writeln!(
            self.stdin,
            "{}",
            json!({"op":"start","epoch":self.serial,"source":"mic","mode":"continuous","draft":mode!=Mode::Quick,"live":matches!(mode,Mode::Live|Mode::Push),"silence":if self.menu.fast{7}else{23},"glossary":self.menu.boost})
        )?;
        Ok(())
    }
    fn display(&mut self, cx: &mut AsyncApp, stage: Stage, t: Option<&str>) {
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
        if self.menu.mode.is_some() {
            let _ = self.command("stop");
        }
        self.idle(cx);
    }
    fn idle(&mut self, cx: &mut AsyncApp) {
        if let Some(h) = self.caption.take() {
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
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
        if t.mode == Mode::Push && !self.menu.finishing && t.order.complete() {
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
        match Sheet::open(cx, original, lines, warning, term).await {
            Ok(sheet) => self.sheet = Some(sheet),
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
        if !missing
            && let Some(result) = t.commit_press(|ctx, text| desktop::commit(&self.bus, ctx, text))
        {
            self.display(cx, Stage::Done, Some(&result));
            self.confirmation = self.caption.take().map(|h| (h, Instant::now()));
        }
        self.idle(cx);
        if missing {
            if let Some(s) = t.lines.last_mut() {
                s.push_str(" [다음 구간부터 확인 필요]")
            }
            notify("인식이 중단됐습니다. 입력한 내용을 확인하세요.");
        } else if t.blocked {
            if t.replay.is_some() && !t.lines.iter().any(|l| text::warning(l)) {
                if t.replay.as_ref().is_some_and(|s| s.contains('\n')) {
                    notify(
                        "여러 줄 입력을 확인하지 못했습니다. 트레이의 음성 단축 문구에서 복사할 수 있습니다.",
                    );
                } else {
                    notify("입력 여부를 확인한 뒤 트레이에서 ‘마지막 문장 다시 입력’을 선택하세요.")
                }
            } else {
                notify("자동 입력을 중단했습니다. 받아쓰기 내용을 확인하세요.")
            }
        }
        if t.lines.is_empty() {
            return;
        }
        if matches!(t.mode, Mode::Live | Mode::Push) {
            self.replay = t
                .replay
                .filter(|_| !missing && !t.lines.iter().any(|l| text::warning(l)))
                .map(|text| Replay {
                    serial: self.serial,
                    created: Instant::now(),
                    text,
                    attempted: None,
                });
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
                        Ok(w) => self.caption = Some(w),
                        Err(_) => notify("자막을 표시할 수 없어 자동 입력만 계속합니다."),
                    }
                }
            }
            "level" => {
                if let Some(h) = self.caption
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
                    | Event::Shortcuts
                    | Event::Term
            )
        {
            self.dismiss_confirmation(cx);
        }
        match event {
            Event::Lost => {
                self.end(cx, true).await;
                notify("음성 인식기가 종료됐습니다. STT를 다시 시작하세요.");
                return Ok(false);
            }
            Event::Exit | Event::Stop => {
                self.listen = false;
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
            Event::Release if self.menu.mode == Some(Mode::Push) => self.finish(cx)?,
            Event::AbortPress if self.menu.mode == Some(Mode::Push) => self.cancel(cx),
            Event::Toggle if self.menu.mode == Some(Mode::Push) => {}
            Event::Toggle => {
                if !self.menu.ready {
                    self.listen = !self.listen
                } else if self.transcript.is_some() {
                    self.finish(cx)?
                } else if self.sheet.as_ref().is_some_and(|s| s.guard.dirty.get()) {
                    notify("열려 있는 STT 편집창을 먼저 닫아 주세요.")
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
            Event::Clear if free => self.clear_recent(),
            Event::Replay(id) if free => {
                if let Some(r) = self.replay.as_mut()
                    && let Some(ok) = r.send(id, |s| {
                        desktop::commit(&self.bus, &desktop::focus(&self.bus), s)
                    })
                {
                    notify(if ok {
                        "마지막 문장을 다시 입력하도록 요청했습니다."
                    } else {
                        "입력칸을 선택하고 다시 시도하세요. 이미 입력됐는지 먼저 확인하세요."
                    });
                }
            }
            Event::Fast if free => self.menu.fast = !self.menu.fast,
            Event::Boost if free => self.menu.boost = !self.menu.boost,
            Event::Shortcuts if free => match crate::shortcuts::open(cx).await {
                Ok(sheet) => self.sheet = Some(sheet),
                Err(_) => {
                    notify("단축 문구를 열 수 없습니다. config/snippets.local.json을 확인하세요.")
                }
            },
            Event::Term if free => self.open(cx, String::new(), false, false, true).await,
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
                self.history.expire();
                if self
                    .replay
                    .as_ref()
                    .is_some_and(|r| r.created.elapsed().as_secs() >= 600)
                {
                    self.replay = None;
                }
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
                        if let Some(t) = &mut self.transcript {
                            t.blocked = true;
                        }
                        self.finish(cx)?
                    } else if at.elapsed().as_secs() >= 270 && !self.warned {
                        self.warned = true;
                        notify("30초 뒤 받아쓰기를 마칩니다.")
                    }
                }
            }
            _ => {}
        }
        if before != self.menu
            || self.menu.replay != self.replay_id()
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
    let status = Status::default();
    let bus = desktop::connect(tx.clone(), status.clone())?;
    crate::hotkey::listen(tx.clone());
    let menu = Menu {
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
        replay: None,
        sheet: None,
        caption: None,
        confirmation: None,
        began: None,
        fade: None,
        warned: false,
    };
    voice.sync();
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        gpui_component::init(cx);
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
    fn replay_only_once_for_current_result_and_window() {
        let mut replay = Replay {
            serial: 42,
            created: Instant::now(),
            text: "안녕".into(),
            attempted: None,
        };
        assert_eq!(replay.send(41, |_| panic!()), None);
        assert_eq!(replay.send(42, |_| false), Some(false));
        assert_eq!(replay.send(42, |_| panic!()), None);
        replay.attempted = Some(Instant::now() - Duration::from_secs(2));
        assert_eq!(replay.send(42, |s| s == "안녕"), Some(true));
        assert_eq!(replay.send(42, |_| panic!()), None);
        replay.created -= Duration::from_secs(601);
        replay.attempted = None;
        assert_eq!(replay.send(42, |_| panic!()), None);
    }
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
