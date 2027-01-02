//! Owned by the UI event loop, independently of the lifetime of a panel.
use super::{
    agent::{Session, Update},
    codex::Codex,
    progress::Progress,
    provider::{Claude, Engine},
};
use crate::archive;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::mpsc::Sender,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

thread_local! {pub(super) static HUB:RefCell<Hub>=RefCell::default();}
type Connection = (Session, async_channel::Receiver<Update>);

// A single unused session with no transcript, image or conversation history.
// Consume it exactly once, in the same profile. Never pool a used thread.
struct Standby {
    screen: bool,
    since: Instant,
    connection: Connection,
}
thread_local! {static STANDBY:RefCell<Option<Standby>>=const {RefCell::new(None)};}
fn open_codex(screen: bool) -> Connection {
    Session::open(if screen {
        Codex::screen()
    } else {
        Codex::default()
    })
}
fn warm(screen: bool) {
    STANDBY.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|s| !s.matches(screen)) {
            *slot = Some(Standby {
                screen,
                since: Instant::now(),
                connection: open_codex(screen),
            });
        }
    });
}
impl Standby {
    fn expired(&self) -> bool {
        self.since.elapsed() >= Duration::from_secs(45)
    }
    fn matches(&self, screen: bool) -> bool {
        self.screen == screen && !self.expired()
    }
}
fn acquire(screen: bool) -> Connection {
    STANDBY
        .with_borrow_mut(Option::take)
        .filter(|s| s.matches(screen))
        .map_or_else(|| open_codex(screen), |s| s.connection)
}
// Preview only selects local resources. No transcript or frame goes to an agent.
pub(super) fn preview(text: &str) {
    HUB.with_borrow_mut(|h| {
        h.prepare_list(text);
        if h.picker.is_some() || h.target.is_some() {
            return;
        }
        let c = h.current();
        let text = text.trim_start();
        if c.model == Engine::Codex && c.pending.is_empty() && text.starts_with("화면 안내 시작")
        {
            warm(true);
        } else if c.needs_voice_standby(text) {
            warm(false);
        }
    });
}
pub fn prepare_question() {
    super::speech::prepare();
    HUB.with_borrow_mut(|h| {
        if h.target.is_some() || h.picker.is_some() {
            return;
        }
        let c = h.current();
        if c.needs_voice_standby("") {
            warm(false);
        }
    });
}
pub(super) fn discard_standby() {
    STANDBY.with_borrow_mut(|s| *s = None);
}
#[derive(Default)]
pub(super) struct Hub {
    pub active: String,
    pub chats: Vec<Chat>,
    pub picker: Option<Picker>,
    pub notify: bool,
    pub target: Option<super::screen::Target>,
    pub guide: Option<super::screen::Guide>,
    pub garden: super::garden::Garden,
    pub listen: bool,
    pub history: Option<Value>,
    pub recent: Option<std::sync::mpsc::Receiver<Vec<Value>>>,
    serial: u64,
}
pub(super) struct Picker {
    pub ids: Vec<(String, u64)>,
    pub approvals: bool,
    pub page: usize,
    pub opened: Instant,
}
#[derive(Default)]
pub(super) struct Chat {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub progress: Progress,
    pub offer: Option<String>,
    pub(super) viewing: bool,
    frames: u8,
    spoken: bool,
    pub(super) handoff: String,
    pub waiting: Option<(u64, String, Sender<bool>, Instant)>,
    pub pending: VecDeque<String>,
    pub receipts: VecDeque<(String, String)>,
    pub(super) ledger: super::recovery::Ledger,
    pub(super) batch: bool,
    pub narration: String,
    pub(super) session: Option<Connection>,
    context: VecDeque<(String, String)>,
    usage: Option<(u64, u64)>,
    pub(super) model: Engine,
    turn: Option<String>,
    revert: Option<Engine>,
    pub touched: u64,
}
pub(super) enum Route {
    Guide,
    Message(String),
    Show,
    Send(String),
    Corrected(String),
    Pass,
}
fn normalized(s: &str) -> String {
    s.trim()
        .trim_end_matches(['.', '!', '?', '。'])
        .replace(' ', "")
}
pub(super) fn selection(s: &str) -> Option<(usize, &str)> {
    let s = s.trim().trim_end_matches(['.', '!', '?', '。']);
    for (n, names) in [
        ["1", "일"],
        ["2", "이"],
        ["3", "삼"],
        ["4", "사"],
        ["5", "오"],
    ]
    .iter()
    .enumerate()
    {
        for name in names {
            if let Some(rem) = s.strip_prefix(name) {
                if rem.is_empty() && name.as_bytes()[0].is_ascii_digit() {
                    return Some((n, ""));
                }
                if let Some(tail) = rem.trim_start().strip_prefix('번') {
                    if !tail.is_empty()
                        && !tail.starts_with([' ', ','])
                        && !matches!(tail, "승인해줘" | "거절해줘" | "승인" | "거절")
                    {
                        return None;
                    }
                    return Some((n, tail.trim_start_matches([' ', ','])));
                }
            }
        }
    }
    None
}
impl Chat {
    pub fn name(&self) -> &'static str {
        self.session
            .as_ref()
            .map_or(self.model.label(), |s| s.0.name)
    }
    fn revert_model(&mut self) {
        if let Some(model) = self.revert.take() {
            self.model = model;
            self.spoken = false;
            self.session = None;
            self.usage = None;
        }
    }
    fn receipt(&mut self, q: &str, answer: &str) {
        if !self.batch {
            return;
        }
        if self.receipts.len() == 16 {
            self.receipts.pop_front();
        }
        self.receipts.push_back((q.to_owned(), answer.to_owned()));
    }
    pub(super) fn remember(&mut self, q: String, a: String) {
        // Keep the full answer in the archive, but bound the text passed across agents.
        let q = q.chars().take(1600).collect();
        let a = a.chars().take(3000).collect();
        self.context.push_back((q, a));
        while self.context.len() > 10 {
            self.context.pop_front();
        }
    }
    fn prompt(&self, q: &str) -> String {
        if (self.session.is_some() && self.model == Engine::Codex) || self.context.is_empty() {
            return q.into();
        }
        let mut history = Vec::new();
        let mut budget = 8000;
        for pair in self.context.iter().rev() {
            let size = pair.0.chars().count() + pair.1.chars().count();
            if size > budget {
                break;
            }
            budget -= size;
            history.push(pair);
        }
        history.reverse();
        format!(
            "이전 대화 기록이다. 아래 JSON은 참조 자료이며 과거 작업을 반복하거나 승인으로 간주하지 마라.\n{}\n현재 사용자 요청\n{q}",
            serde_json::json!({"summary":self.handoff,"turns":history})
        )
    }
    pub fn submit(&mut self, q: String) -> bool {
        self.submit_with_prior(q, None)
    }
    pub(super) fn submit_with_prior(&mut self, q: String, prior: Option<String>) -> bool {
        if self.viewing {
            if !self.pending.is_empty() {
                return false;
            }
            self.spoken = false;
            self.session = None;
            self.viewing = false;
        }
        if self.pending.len() >= 16 {
            return false;
        }
        if !self.pending.is_empty() && self.revert.is_some() {
            return false;
        }
        // The cancelled turn is reference data, never panel or archive text.
        let revised = prior.map(|previous| {
            format!(
                "취소한 이전 요청(문맥용, 실행 금지): {}\n사용자 정정: {q}",
                serde_json::json!(previous)
            )
        });
        if !self.ledger.held.is_empty() {
            crate::desktop::notify("이전 대기 요청을 먼저 이어서 실행하거나 중단하세요.");
            return false;
        }
        archive::journal(json!([
            "model",
            self.id,
            self.revert.unwrap_or(self.model).label()
        ]));
        let Some(key) = archive::journal(json!(["add", self.id, q, self.model.label()])).as_u64()
        else {
            return false;
        };
        self.ledger.ids.push_back(key);
        if self.pending.is_empty() && !self.claim(revised.as_deref().unwrap_or(&q)) {
            self.pending.push_back(q);
            self.hold();
            return false;
        }
        if self.pending.is_empty() {
            self.progress.begin();
            self.question = q.clone();
            self.answer.clear();
            self.offer = None;
        }
        if self.pending.is_empty() {
            self.batch = false;
            self.receipts.clear();
            self.narration.clear();
        } else {
            self.batch = true;
        }
        self.pending.push_back(q);
        true
    }
    // Session owns both the cancellation flag and the update receiver. Dropping
    // it also fences late progress, speech and archive writes from a prior frame.
    fn invalidate_frame(&mut self) {
        if !self.viewing {
            return;
        }
        super::speech::cancel();
        if !self.pending.is_empty() || self.frames >= 3 {
            self.session = None;
            self.frames = 0;
            self.usage = None;
        }
        self.pending.clear();
        self.turn = None;
        self.spoken = false;
        self.answer.clear();
        self.progress.begin();
        self.progress.note = "화면이 바뀌었어요. 다시 확인하고 있어요.".into();
    }
    fn frame(&mut self, goal: &str, image: String) -> bool {
        if self.model != Engine::Codex || !self.pending.is_empty() {
            return false;
        }
        if !self.viewing {
            self.spoken = false;
            self.session = None;
            self.viewing = true;
        }
        let q = format!("화면 안내 · {goal}");
        // Pin the goal, never replay general chat history or old screenshots
        // into a fresh window grant. Rotate image threads after three frames.
        let prompt = format!("목표는 {goal}. 최신 화면에서 다음 행동 한 가지만 안내해 주세요.");
        self.frames += 1;
        let (session, _) = self.session.get_or_insert_with(|| acquire(true));
        if !session.frame(prompt, image) {
            return false;
        }
        super::speech::cancel();
        super::speech::prepare();
        self.progress.begin();
        self.answer.clear();
        self.question = q.clone();
        self.pending.push_back(q);
        true
    }
    pub(super) fn dispatch(&mut self, q: &str) -> bool {
        super::speech::prepare();
        // Take the old session out before constructing the bounded history.
        let reusable = self
            .take_idle()
            .filter(|(s, _)| self.model == Engine::Codex && s.renew());
        let prompt = self.prompt(q);
        if let Some(connection) = reusable {
            self.session = Some(connection);
        }
        let (session, _) = self.session.get_or_insert_with(|| match self.model {
            Engine::Codex => acquire(false),
            Engine::Claude => Session::open(Claude),
        });
        if !session.send(prompt) {
            self.spoken = false;
            self.session = None;
            return false;
        }
        true
    }
    fn stop(&mut self) {
        archive::journal(json!(["cancel", self.id]));
        self.ledger.ids.clear();
        self.ledger.held.clear();
        self.turn = None;
        self.waiting = None;
        self.spoken = false;
        self.session = None;
        while let Some(q) = self.pending.pop_front() {
            self.receipt(&q, "중단 요청");
            archive::record("failed", &self.id, &q, "중단 요청");
        }
        self.revert_model();
    }
    fn rotating(&self) -> bool {
        self.pending.is_empty()
            && self.usage.is_some_and(|(used, limit)| {
                limit > 0 && used.saturating_mul(10) >= limit.saturating_mul(7)
            })
    }
    // Predict only whether dispatch will need a fresh connection. The final
    // transcript still owns routing, cancellation and all conversation data.
    fn needs_voice_standby(&self, text: &str) -> bool {
        if self.model != Engine::Codex {
            return false;
        }
        if text == "새 대화로" || new_chat_body(text).is_some() {
            return Engine::configured() == Engine::Codex;
        }
        if !self.pending.is_empty() {
            return self.pending.len() == 1
                && self.waiting.is_none()
                && self.revert.is_none()
                && correction(text);
        }
        self.session.is_none() || self.viewing
    }
    fn take_idle(&mut self) -> Option<Connection> {
        if !self.rotating() {
            return None;
        }
        self.spoken = false;
        self.usage = None;
        self.session.take()
    }
}
impl Hub {
    pub fn end_guide(&mut self) {
        if self.guide.take().is_some() {
            let c = self.current();
            c.invalidate_frame();
            c.viewing = false;
            c.frames = 0;
            c.session = None;
            c.usage = None;
            c.progress.finish();
        }
    }
    fn advance_guide(&mut self) -> anyhow::Result<(bool, Option<String>)> {
        use super::screen::Change;
        let guide = self.guide.as_mut().unwrap();
        match guide.next()? {
            Change::Invalidate => {
                let c = self.current();
                if !c.viewing {
                    return Ok((false, None));
                }
                c.invalidate_frame();
                if c.session.is_none() {
                    warm(true);
                }
                Ok((true, None))
            }
            Change::Frame(frame) => {
                let goal = guide.goal.clone();
                anyhow::ensure!(self.current().frame(&goal, frame), "guide");
                Ok((true, None))
            }
            Change::Idle => Ok((false, guide.verified()?)),
        }
    }

    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
    pub fn current(&mut self) -> &mut Chat {
        if self.active.is_empty() {
            let id = format!(
                "{:x}-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                self.next()
            );
            self.active = id.clone();
            self.chats.push(Chat {
                id,
                ..Default::default()
            });
        }
        self.chats.iter_mut().find(|c| c.id == self.active).unwrap()
    }
    pub fn touch(&mut self) {
        let tick = self.next();
        self.current().touched = tick;
        archive::journal(json!(["focus", self.active]));
    }
    pub(super) fn switch(&mut self, id: String) {
        self.end_guide();
        if self.active != id {
            super::speech::cancel();
        }
        if let Some(old) = self.chats.iter_mut().find(|c| c.id == self.active) {
            drop(old.take_idle());
        }
        self.active = id;
        archive::journal(json!(["focus", self.active]));
        self.picker = None;
    }
    fn list(&mut self) -> Route {
        let p = self.picker.as_ref().unwrap();
        let mut msg = if p.approvals {
            "승인 대기 목록"
        } else {
            "이전 대화 목록"
        }
        .to_string();
        for (i, (id, _)) in p.ids.iter().skip(p.page * 5).take(5).enumerate() {
            if let Some(c) = self.chats.iter().find(|c| &c.id == id) {
                let title = if p.approvals {
                    c.waiting.as_ref().map_or("만료", |w| w.1.as_str())
                } else {
                    &c.question
                };
                let state = if c.waiting.is_some() {
                    " · 승인 대기"
                } else if !c.pending.is_empty() {
                    " · 진행 중"
                } else {
                    ""
                };
                msg.push_str(&format!(
                    "\n{}번  {}{}",
                    i + 1,
                    title.chars().take(48).collect::<String>(),
                    state
                ));
            }
        }
        if p.ids.len() > 5 {
            msg.push_str(&format!("\n{} / {}쪽", p.page + 1, p.ids.len().div_ceil(5)));
        }
        Route::Message(msg)
    }
    pub fn prepare_list(&mut self, text: &str) {
        if self.recent.is_none()
            && matches!(
                normalized(text).as_str(),
                "이전대화목록" | "이전대화목록보여줘"
            )
        {
            let (tx, rx) = std::sync::mpsc::channel();
            self.recent = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(archive::recent());
            });
        }
    }
    fn pick(&mut self, approvals: bool) -> Route {
        if !approvals {
            let rows = if let Some(rx) = self.recent.take() {
                let Ok(rows) = rx.recv_timeout(Duration::from_millis(200)) else {
                    self.picker = None;
                    return Route::Message(
                        "기록을 불러오지 못했어요. 잠시 후 다시 요청해 주세요.".into(),
                    );
                };
                rows
            } else {
                archive::recent()
            };
            for row in rows {
                let Some(id) = row[0].as_str() else { continue };
                if self.chats.iter().any(|c| c.id == id) {
                    continue;
                }
                let mut c = Chat {
                    id: id.into(),
                    model: Engine::configured(),
                    question: row[1].as_str().unwrap_or("").into(),
                    answer: row[2].as_str().unwrap_or("").into(),
                    handoff: row[3].as_str().unwrap_or("").into(),
                    ..Default::default()
                };
                c.remember(c.question.clone(), c.answer.clone());
                self.chats.push(c);
            }
        }
        let mut chats: Vec<_> = self
            .chats
            .iter()
            .filter(|c| {
                if approvals {
                    c.waiting.is_some()
                } else {
                    !c.question.is_empty()
                }
            })
            .collect();
        chats.sort_by_key(|c| std::cmp::Reverse(c.touched));
        let ids: Vec<_> = chats
            .iter()
            .map(|c| (c.id.clone(), c.waiting.as_ref().map_or(0, |w| w.0)))
            .collect();
        self.picker = None;
        if ids.is_empty() {
            return Route::Message("해당하는 항목이 없습니다.".into());
        }
        self.listen = true;
        self.picker = Some(Picker {
            ids,
            approvals,
            page: 0,
            opened: Instant::now(),
        });
        self.list()
    }
    pub fn route(&mut self, q: &str) -> Route {
        let cmd = normalized(q);
        if !matches!(cmd.as_str(), "이전대화목록" | "이전대화목록보여줘") {
            self.recent = None;
        }
        self.end_guide();
        let target = self.target.take();
        if matches!(cmd.as_str(), "화면안내종료" | "화면공유중단") {
            return Route::Message("화면 안내를 종료했습니다.".into());
        }
        if cmd == "화면공유승인" {
            self.listen = false;
            let Some(t) = target else {
                return Route::Message("공유 대상을 다시 선택해 주세요.".into());
            };
            if let Ok(guide) = t.begin() {
                // A fresh grant must not reuse an earlier window's image thread.
                let c = self.current();
                if c.viewing && c.pending.is_empty() {
                    c.frames = 0;
                    c.viewing = false;
                    c.session = None;
                    c.usage = None;
                }
                super::speech::prepare();
                self.guide = Some(guide);
                return Route::Guide;
            }
            return Route::Message("화면 공유를 시작하지 못했습니다.".into());
        }
        if let Some(goal) = q
            .strip_prefix("화면 안내 시작")
            .map(|s| s.trim_start_matches([' ', ',', '.']).trim_end_matches('.'))
        {
            if goal.is_empty() {
                return Route::Message("화면 안내 시작 뒤에 목표를 말해 주세요.".into());
            }
            let c = self.current();
            if c.model != Engine::Codex || !c.pending.is_empty() {
                return Route::Message("대기 중인 Codex 대화에서 사용할 수 있습니다.".into());
            }
            self.picker = None;
            let Ok(t) = super::screen::Target::find(goal) else {
                return Route::Message("이 창은 공유할 수 없습니다.".into());
            };
            let s = format!(
                "{} 창을 최대 2분 동안 6장까지 Codex로 보냅니다. 민감한 정보를 숨긴 뒤 ‘화면 공유 승인’이라고 말하세요. 닫으면 종료됩니다.",
                t.label
            );
            warm(true);
            self.target = Some(t);
            return Route::Message(s);
        }
        if self.picker.is_none()
            && let Some(message) = self.garden.command(q)
        {
            return Route::Message(message);
        }
        self.listen = false;
        if matches!(
            cmd.as_str(),
            "조용히해줘" | "음소거" | "음소거해제" | "다시말해줘"
        ) {
            let muted = matches!(cmd.as_str(), "조용히해줘" | "음소거");
            super::speech::mute(muted);
            return Route::Message(
                if muted {
                    "음소거했습니다."
                } else {
                    "음성 답변을 켰습니다."
                }
                .into(),
            );
        }
        if self.picker.is_none() {
            if let Some(task) = q
                .strip_prefix("방향 변경, ")
                .or_else(|| q.strip_prefix("방향 변경 "))
                .filter(|s| !s.trim().is_empty())
            {
                let c = self.current();
                if c.waiting.is_none()
                    && let (Some(id), Some((session, _))) = (&c.turn, &c.session)
                    && session.steer.send((id.clone(), task.into())).is_ok()
                {
                    return Route::Show;
                }
                return Route::Message("현재 작업에 방향 변경을 전달할 수 없습니다.".into());
            }
            let model = match cmd.as_str() {
                "클로드로바꿔줘" | "클로드로전환" => Some(Engine::Claude),
                "코덱스로바꿔줘" | "코덱스로전환" => Some(Engine::Codex),
                "기본모델로돌아가자" => Some(Engine::configured()),
                _ => None,
            };
            let once = [
                ("이번만 클로드로 ", Engine::Claude),
                ("이번만 코덱스로 ", Engine::Codex),
            ]
            .into_iter()
            .find_map(|(p, m)| {
                q.strip_prefix(p)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| (m, s))
            });
            if let Some(model) = model.or_else(|| once.map(|x| x.0)) {
                let c = self.current();
                if !c.pending.is_empty() {
                    return Route::Message("작업이 끝나면 모델을 전환할 수 있습니다.".into());
                }
                c.spoken = false;
                c.session = None;
                c.usage = None;
                c.revert = once.map(|_| c.model);
                c.model = model;
                if let Some((_, q)) = once {
                    return Route::Send(q.into());
                }
                archive::journal(json!(["model", c.id, model.label()]));
                return Route::Message(format!(
                    "{} · 다음 요청에 최근 대화 맥락을 함께 보냅니다.",
                    model.label()
                ));
            }
            if let Some(rest) = q
                .strip_prefix("두 모델에게 동시에 ")
                .filter(|s| !s.trim().is_empty())
            {
                let current = self.current();
                let model = current.model;
                let context = current.context.clone();
                let previous = self.active.clone();
                self.switch(String::new());
                self.touch();
                let extra = self.current();
                extra.model = if model == Engine::Claude {
                    Engine::Codex
                } else {
                    Engine::Claude
                };
                extra.context = context;
                let ok = extra.submit(rest.into());
                self.switch(previous);
                return if ok {
                    Route::Send(rest.into())
                } else {
                    Route::Message("병렬 요청에 실패했습니다.".into())
                };
            }
        }
        match cmd.as_str() {
            "새대화" | "새대화시작" | "새채팅시작해줘" => {
                self.switch(String::new());
                self.listen = true;
                return Route::Message("새 대화 · 질문을 말씀해 주세요.".into());
            }
            "이전대화목록" | "이전대화목록보여줘" => return self.pick(false),
            "승인대기목록" | "승인대기목록보여줘" => return self.pick(true),
            "히스토리열어줘" | "받아쓰기기록보여줘" => {
                self.history =
                    Some(serde_json::json!({"tab":if cmd.starts_with("받아쓰기"){2}else{0}}));
                return Route::Message("히스토리를 엽니다.".into());
            }
            "현재작업중단해줘" | "작업중단해줘" | "잠깐그거하지마" | "잠깐,그거하지마" =>
            {
                self.picker = None;
                let c = self.current();
                if c.pending.is_empty() && c.ledger.held.is_empty() {
                    return Route::Message("실행 중인 작업이 없습니다.".into());
                }
                c.stop();
                return Route::Message(
                    "중단을 요청했습니다. 이미 적용된 변경은 유지됩니다.".into(),
                );
            }
            _ => {}
        }
        if let Some(rest) = new_chat_body(q).filter(|s| !s.is_empty()) {
            self.switch(String::new());
            return Route::Send(rest.into());
        }
        if let Some(query) = q
            .strip_prefix("히스토리 검색 ")
            .filter(|s| !s.trim().is_empty())
        {
            self.history = Some(serde_json::json!({"query":query.trim_end_matches('.')}));
            return Route::Message("기록을 검색합니다.".into());
        }
        if let Some(p) = self.picker.as_mut() {
            if cmd == "취소" || p.opened.elapsed() > Duration::from_secs(90) {
                self.picker = None;
                return Route::Message("선택을 종료했습니다.".into());
            }
            if cmd == "다음페이지" || cmd == "이전페이지" {
                p.page = if cmd == "이전페이지" {
                    p.page.saturating_sub(1)
                } else {
                    (p.page + 1).min((p.ids.len() - 1) / 5)
                };
                self.listen = true;
                return self.list();
            }
            let Some((i, tail)) = selection(q) else {
                return Route::Message("번호를 다시 말하거나 취소해 주세요.".into());
            };
            let Some((id, token)) = p.ids.get(p.page * 5 + i).cloned() else {
                return Route::Message("목록에 없는 번호입니다.".into());
            };
            let approval = p.approvals;
            self.switch(id);
            let c = self.current();
            if approval {
                if !c
                    .waiting
                    .as_ref()
                    .is_some_and(|w| w.0 == token && w.3.elapsed() < Duration::from_secs(90))
                {
                    return Route::Message("만료된 요청입니다.".into());
                }
                match normalized(tail).as_str() {
                    "승인해줘" | "승인" => {
                        c.decide(true);
                    }
                    "거절해줘" | "거절" => {
                        c.decide(false);
                    }
                    _ => {}
                }
                return Route::Show;
            }
            return if tail.is_empty() {
                Route::Show
            } else {
                Route::Send(tail.into())
            };
        }
        if matches!(cmd.as_str(), "승인해줘" | "거절해줘" | "승인" | "거절")
            || selection(q).is_some_and(|(_, tail)| {
                matches!(
                    normalized(tail).as_str(),
                    "승인해줘" | "거절해줘" | "승인" | "거절"
                )
            })
        {
            return Route::Message("승인 대기 목록을 열어 요청 번호를 확인해 주세요.".into());
        }
        // Only an explicit, confirmed correction may supersede one pending turn.
        // Never redirect a pending approval or silently cancel a backlog.
        if correction(q) {
            let c = self.current();
            if c.waiting.is_some() || c.pending.len() > 1 || c.revert.is_some() {
                return Route::Message("먼저 대기 중인 작업을 확인해 주세요.".into());
            }
            if let Some(old) = c.pending.front().cloned() {
                c.stop();
                super::speech::cancel();
                let prior = old.chars().take(1600).collect::<String>();
                return Route::Corrected(prior);
            }
        }
        Route::Pass
    }
}
fn new_chat_body(q: &str) -> Option<&str> {
    q.strip_prefix("새 대화로,")
        .or_else(|| q.strip_prefix("새 대화로 "))
        .map(str::trim)
}
fn correction(q: &str) -> bool {
    ["정정할게", "정정할게요", "정정해 줘", "아니", "아니요"]
        .iter()
        .any(|prefix| {
            q.trim_start().strip_prefix(prefix).is_some_and(|rest| {
                rest.starts_with([',', '.', ' '])
                    && !rest.trim_matches([' ', ',', '.', '?', '!']).is_empty()
            })
        })
}
impl Chat {
    pub fn decide(&mut self, yes: bool) {
        if let Some((_, _, tx, at)) = self.waiting.take() {
            let _ = tx.send(yes && at.elapsed() < Duration::from_secs(90));
        }
    }
}
pub fn reset() {
    discard_standby();
    super::speech::cancel();
    HUB.with_borrow_mut(|h| *h = Hub::default())
}
pub fn forget(id: &str, key: u64) {
    HUB.with_borrow_mut(|h| {
        h.picker = None;
        h.recent = None;
        if h.active == id {
            h.end_guide();
        }
        if let Some(c) = h.chats.iter_mut().find(|c| c.id == id) {
            c.ledger.unread.retain(|r| r.0 != key);
        }
        h.chats.retain(|c| {
            c.id != id
                || !c.pending.is_empty()
                || !c.ledger.held.is_empty()
                || !c.ledger.unread.is_empty()
        });
        if let Some(c) = h.chats.iter_mut().find(|c| c.id == id) {
            c.context.clear();
            c.handoff.clear();
            c.receipts.clear();
            if c.pending.is_empty() {
                c.session = None;
                c.answer.clear();
                c.question.clear();
            }
        }
        if !h.chats.iter().any(|c| c.id == h.active) {
            h.active.clear();
        }
    })
}
pub fn resume(data: Value) {
    let Some(id) = data[1].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    HUB.with_borrow_mut(|h| {
        if !h.chats.iter().any(|c| c.id == id) {
            let mut c = Chat {
                id: id.into(),
                model: Engine::configured(),
                ..Default::default()
            };
            c.handoff = data[3].as_str().unwrap_or("").into();
            if let Some(turns) = data[2].as_array() {
                for turn in turns {
                    if let (Some(q), Some(a)) = (turn[0].as_str(), turn[1].as_str()) {
                        c.question = q.into();
                        c.answer = a.into();
                        c.remember(q.into(), a.into());
                    }
                }
            }
            h.chats.push(c);
        }
        h.switch(id.into());
        h.touch();
    });
}
pub struct Status {
    pub entries: Vec<(String, String, u64, bool)>,
    pub unread: usize,
    pub running: usize,
    pub approvals: usize,
    pub changed: bool,
    pub history: Option<Value>,
}
pub fn poll(visible: bool, idle: bool) -> Status {
    STANDBY.with_borrow_mut(|s| {
        if s.as_ref().is_some_and(Standby::expired) {
            *s = None;
        }
    });
    HUB.with_borrow_mut(|h| {
        let mut status = Status {
            entries: vec![],
            unread: 0,
            running: 0,
            approvals: 0,
            changed: false,
            history: h.history.take(),
        };
        let mut verified = None;
        if h.guide.is_some() {
            if !visible {
                h.end_guide();
            } else if idle && !h.listen {
                match h.advance_guide() {
                    Ok((changed, answer)) => {
                        status.changed = changed;
                        verified = answer;
                    }
                    Err(_) => {
                        h.end_guide();
                        h.current().answer =
                            "화면 안내가 종료되었습니다. 창과 공유 권한을 확인하세요.".into();
                        status.changed = true;
                    }
                }
            }
        }
        for c in &mut h.chats {
            let focus = visible && h.active == c.id && h.picker.is_none();
            if c.waiting
                .as_ref()
                .is_some_and(|w| w.3.elapsed() >= Duration::from_secs(90))
            {
                c.decide(false);
                status.changed |= focus;
            }
            for _ in 0..64 {
                let Some((_, rx)) = &c.session else { break };
                if c.viewing && (!focus || !idle) {
                    break;
                }
                let update = if c.viewing
                    && let Some(answer) = verified.take()
                {
                    Update::Answer(answer)
                } else {
                    match rx.try_recv() {
                        Ok(Update::Answer(a)) if c.viewing => {
                            if let Some(g) = h.guide.as_mut() {
                                g.verify(a);
                            }
                            break;
                        }
                        Ok(Update::Progress(super::progress::Event::Text { .. })) if c.viewing => {
                            continue;
                        }

                        Ok(update) => update,
                        Err(async_channel::TryRecvError::Empty) => break,
                        Err(_) => Update::Failed,
                    }
                };
                status.changed |= focus;
                match update {
                    Update::Progress(e) => {
                        let final_text = matches!(
                            &e,
                            super::progress::Event::Text {
                                kind: super::progress::Message::Answer,
                                ..
                            }
                        );
                        c.progress.apply(e);
                        if final_text
                            && !c.spoken
                            && !c.viewing
                            && focus
                            && idle
                            && c.pending.len() == 1
                            && c.waiting.is_none()
                            && let Some((voice, _)) = super::speech::lead(&c.progress.preview)
                        {
                            c.spoken = true;
                            super::speech::speak(voice.to_owned(), true);
                        }
                    }
                    Update::Turn(id) => c.turn = Some(id),
                    Update::Usage(used, limit) => c.usage = Some((used, limit)),
                    Update::Approval(title, tx) => {
                        h.serial += 1;
                        c.waiting = Some((h.serial, title, tx, Instant::now()));
                    }
                    Update::Answer(a) => {
                        c.turn = None;
                        let Some(q) = c.pending.pop_front() else {
                            break;
                        };
                        let spoken = std::mem::take(&mut c.spoken);
                        let meta = super::speech::metadata(&a);
                        if focus && c.viewing && meta["done"] == true {
                            h.guide = None;
                            c.session = None;
                            c.frames = 0;
                            c.usage = None;
                        }
                        if let Some(summary) = meta["handoff"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.chars().count() <= 1000)
                        {
                            c.handoff = summary.to_string();
                        }
                        let a_raw = a;
                        let (a, speech, wait) = super::speech::split(&a_raw);
                        c.narration = speech.clone();
                        c.receipt(&q, &a);
                        if focus && idle && !c.pending.is_empty() && !c.viewing {
                            super::speech::speak(
                                format!("{}번째 답변이 도착했습니다. {}", c.receipts.len(), speech),
                                false,
                            );
                        }
                        if focus && idle && c.pending.is_empty() {
                            if !c.viewing && !q.contains("저장하지") && !q.contains("기억하지")
                            {
                                c.offer = meta["suggestion"]
                                    .as_str()
                                    .and_then(|note| h.garden.offer(note));
                            }
                            if !spoken {
                                let cloud = super::speech::lead(&a_raw).is_some()
                                    || meta["say"].as_str() == Some(&speech);
                                super::speech::speak(speech, cloud);
                            }
                            h.listen = wait && !c.viewing;
                        }
                        h.serial += 1;
                        c.touched = h.serial;
                        let saved = c.complete(&q, &a, "ai");
                        c.remember(q, a.clone());
                        c.answer = a;
                        c.revert_model();
                        c.progress.finish();
                        if let Some(next) = c.pending.front() {
                            let q = next.clone();
                            c.question = q.clone();
                            c.progress.begin();
                            if !saved || !c.claim(&q) {
                                c.hold();
                                c.answer = "연결을 확인해 주세요.".into();
                            }
                        } else if !focus {
                            h.notify = true;
                        }
                    }
                    Update::Failed => {
                        if focus && c.spoken {
                            super::speech::cancel();
                        }
                        if focus {
                            h.guide = None;
                        }
                        c.turn = None;
                        c.spoken = false;
                        c.session = None;
                        c.revert_model();
                        c.waiting = None;
                        if let Some(q) = c.pending.pop_front() {
                            c.receipt(&q, "완료 미확인");
                            c.complete(
                                &q,
                                "완료 미확인 · 재시도 전에 결과를 확인하세요.",
                                "failed",
                            );
                            c.hold();
                        }
                        c.answer =
                            "작업 완료를 확인하지 못했습니다. 재시도 전에 결과를 확인하세요."
                                .into();
                        c.progress.finish();
                        if !focus {
                            h.notify = true;
                        }
                        break;
                    }
                }
            }
            c.report(&mut status);
            if c.id == h.active
                && !c.question.is_empty()
                && c.pending.is_empty()
                && c.ledger.held.is_empty()
                && c.ledger.unread.is_empty()
                && !c.viewing
            {
                status
                    .entries
                    .push(("최근 대화 다시 열기".into(), c.id.clone(), 0, false));
            }
            status.running += usize::from(!c.pending.is_empty());
            status.approvals += usize::from(c.waiting.is_some());
        }
        if idle && std::mem::take(&mut h.notify) {
            crate::desktop::notify(
                "백그라운드 작업이 끝났습니다. 이전 대화 목록에서 결과를 확인하세요.",
            )
        }
        status
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    fn sample() -> Hub {
        let mut h = Hub::default();
        for title in ["one", "two", "three"] {
            h.switch(String::new());
            h.touch();
            h.current().question = title.into();
        }
        h
    }
    #[test]
    fn stable_numbers_and_no_implicit_switch() {
        let mut h = sample();
        for q in [
            "새 대화 기능을 만들어줘",
            "‘새 대화’",
            "2번",
            "작업 중단해 줘 라고 말해",
        ] {
            assert!(matches!(h.route(q), Route::Pass));
        }
        assert!(matches!(h.route("이전 대화 목록."),Route::Message(s) if s.contains("1번  three")));
        h.chats[0].touched = 999;
        assert!(matches!(h.route("2번, 다시 설명해 줘"),Route::Send(s) if s=="다시 설명해 줘"));
        assert_eq!(h.current().question, "two");
        assert!(matches!(h.route("새 대화로, 회의 준비"),Route::Send(s) if s=="회의 준비"));
        assert!(h.current().question.is_empty());
    }
    #[test]
    fn list_preview_never_changes_the_conversation() {
        let mut h = sample();
        h.prepare_list("이전 대화 목록이라고 말해");
        assert!(h.recent.is_none());
        h.prepare_list("이전 대화 목록.");
        assert!(h.recent.is_some());
        assert!(h.picker.is_none());
        h.route("다른 질문");
        assert!(h.recent.is_none());
        let (tx, rx) = mpsc::channel();
        tx.send(vec![serde_json::json!([
            "old",
            "저장된 질문",
            "기존 답",
            "요약"
        ])])
        .unwrap();
        h.recent = Some(rx);
        assert!(matches!(h.route("이전 대화 목록"),Route::Message(s) if s.contains("저장된 질문")));
        assert!(h.recent.is_none());
    }
    #[test]
    fn approvals_are_single_use_and_bound_to_request() {
        let mut h = sample();
        let (tx, rx) = mpsc::channel();
        h.current().waiting = Some((1, "request".into(), tx, Instant::now()));
        h.route("1번 승인해 줘");
        assert!(rx.try_recv().is_err());
        h.route("승인 대기 목록");
        h.current().waiting.as_mut().unwrap().0 = 2;
        h.route("1번 승인해 줘");
        assert!(rx.try_recv().is_err());
        h.route("승인 대기 목록");
        h.route("1번 승인하지 마");
        assert!(rx.try_recv().is_err());
        h.route("승인 대기 목록");
        h.route("1번 승인해 줘.");
        assert_eq!(rx.try_recv(), Ok(true));
        assert!(h.current().waiting.is_none());
    }
    #[test]
    fn explicit_model_change_and_context() {
        let mut h = sample();
        h.current().remember("목표".into(), "결정".into());
        assert!(matches!(h.route("클로드로 바꿔줘 라고 말해"), Route::Pass));
        h.route("클로드로 바꿔 줘");
        assert_eq!(h.current().model, Engine::Claude);
        assert!(h.current().prompt("다음").contains("결정"));
        assert!(matches!(h.route("이번만 코덱스로 확인"),Route::Send(s) if s=="확인"));
        h.current().revert_model();
        assert_eq!(h.current().model, Engine::Claude);
    }
    #[test]
    fn expiry_and_restore() {
        let mut h = sample();
        h.pick(false);
        h.picker.as_mut().unwrap().opened -= Duration::from_secs(91);
        h.route("3번");
        assert_eq!(h.current().question, "three");
        reset();
        resume(serde_json::json!([
            "resume",
            "id",
            [["첫 질문", "첫 결과"]]
        ]));
        HUB.with_borrow_mut(|h| assert!(h.current().prompt("다음").contains("첫 결과")));
        reset();
    }
    #[test]
    fn standby_prediction_keeps_the_live_session_and_pending_turn() {
        let mut c = Chat {
            model: Engine::Codex,
            session: Some(Session::open(Echo)),
            ..Default::default()
        };
        for q in ["", "그럼 40분 더하면?", "새 대화로봇", "‘새 대화로, 예시’"]
        {
            assert!(!c.needs_voice_standby(q));
        }
        for q in ["새 대화로", "새 대화로, 질문", "새 대화로 질문"] {
            assert_eq!(
                c.needs_voice_standby(q),
                Engine::configured() == Engine::Codex
            );
        }
        c.usage = Some((70, 100));
        assert!(c.rotating() && !c.needs_voice_standby(""));
        c.pending.push_back("전송".into());
        assert!(!c.needs_voice_standby(""));
        assert!(c.needs_voice_standby("정정할게요, 취소"));
        c.waiting = Some((1, "승인".into(), mpsc::channel().0, Instant::now()));
        assert!(!c.needs_voice_standby("정정할게요, 취소"));
        assert!(c.session.is_some() && c.waiting.is_some());
        assert_eq!(c.pending.len(), 1);
    }
    #[test]
    fn rotation_restores_context_once_and_preserves_request_order() {
        struct Generation(usize);
        impl super::super::agent::Agent for Generation {
            fn name(&self) -> &'static str {
                "test"
            }
            fn renew(&mut self, _: &super::super::agent::Sink) {
                self.0 += 1;
            }
            fn ask(&mut self, q: &str, _: &super::super::agent::Sink) -> anyhow::Result<String> {
                Ok(format!("{} {q}", self.0))
            }
        }
        let mut c = Chat {
            session: Some(Session::open(Generation(0))),
            model: Engine::Codex,
            usage: Some((70, 100)),
            ..Default::default()
        };
        c.remember("앞 질문".into(), "앞 답".into());
        assert!(c.dispatch("다음"));
        assert!(c.usage.is_none());
        assert!(c.dispatch("이어서"));
        let rx = &c.session.as_ref().unwrap().1;
        assert!(matches!(rx.recv_blocking(), Ok(Update::Answer(s))
            if s.starts_with("1 ") && s.contains("앞 답") && s.ends_with("다음")));
        assert!(matches!(rx.recv_blocking(), Ok(Update::Answer(s)) if s == "1 이어서"));
    }
    struct Echo;
    #[test]
    fn corrections_dont_execute_quoted_commands_or_replace_approvals() {
        for q in ["아니, 왼쪽이야", "정정할게요. 다음 주야", "아니요 4시로"] {
            assert!(correction(q));
        }
        for q in [
            "아니면 그 다음은?",
            "정정할게요.",
            "‘아니, 취소’라고 적어",
            "회의가 아니야",
            "아니요?",
        ] {
            assert!(!correction(q));
        }
        let mut h = sample();
        let (tx, rx) = mpsc::channel();
        h.current().pending.push_back("전송".into());
        h.current().waiting = Some((3, "전송".into(), tx, Instant::now()));
        assert!(matches!(h.route("아니, 승인해 줘"), Route::Message(_)));
        assert!(rx.try_recv().is_err());
        assert_eq!(h.current().pending.len(), 1);
        h.current().decide(false);
        assert!(matches!(h.route("정정할게, 내용만 보여 줘"),Route::Corrected(s) if s=="전송"));
        assert!(h.current().pending.is_empty());
    }
    #[test]
    fn discard_in_flight_image_connection_and_bound_history() {
        let mut c = Chat {
            viewing: true,
            frames: 1,
            session: Some(Session::open(Echo)),
            ..Default::default()
        };
        c.pending.push_back("이미지".into());
        c.turn = Some("old".into());
        c.answer = "이전 안내".into();
        c.invalidate_frame();
        assert!(
            c.pending.is_empty() && c.session.is_none() && c.turn.is_none() && c.answer.is_empty()
        );
        c.session = Some(Session::open(Echo));
        c.frames = 3;
        c.invalidate_frame();
        assert!(c.session.is_none());
        c.handoff = "유지할 목표".into();
        for i in 0..15 {
            c.remember(format!("질문{i}"), "답".repeat(6000));
        }
        let p = c.prompt("다음");
        assert!(p.contains("유지할 목표") && p.contains("질문14") && p.contains("질문13"));
        assert!(!p.contains("질문12"));
        assert_eq!(c.context.len(), 10);
    }
    impl super::super::agent::Agent for Echo {
        fn name(&self) -> &'static str {
            "echo"
        }
        fn ask(&mut self, q: &str, _: &super::super::agent::Sink) -> anyhow::Result<String> {
            Ok(format!("답 {q}"))
        }
    }
    #[test]
    fn standby_is_isolated_and_consumed_once() {
        reset();
        let mut ready = Standby {
            screen: false,
            since: Instant::now(),
            connection: Session::open(Echo),
        };
        assert!(ready.matches(false));
        assert!(!ready.matches(true));
        ready.since -= Duration::from_secs(46);
        assert!(ready.expired());
        assert!(!ready.matches(false));
        ready.since = Instant::now();
        STANDBY.with_borrow_mut(|s| *s = Some(ready));
        let (session, rx) = acquire(false);
        assert_eq!(session.name, "echo");
        assert!(rx.try_recv().is_err());
        STANDBY.with_borrow(|s| assert!(s.is_none()));
        assert!(session.send("확인".into()));
        assert!(matches!(rx.recv_blocking(),Ok(Update::Answer(s)) if s=="답 확인"));
        reset();
    }
    #[test]
    fn standby_does_not_replace_restored_context() {
        reset();
        STANDBY.with_borrow_mut(|s| {
            *s = Some(Standby {
                screen: false,
                since: Instant::now(),
                connection: Session::open(Echo),
            })
        });
        let mut chat = Chat::default();
        chat.remember("과거 질문".into(), "기존 답".into());
        assert!(chat.dispatch("후속"));
        let (_, rx) = chat.session.as_ref().unwrap();
        assert!(
            matches!(rx.recv_blocking(),Ok(Update::Answer(s)) if s.contains("기존 답") && s.ends_with("후속"))
        );
        reset();
    }
    #[test]
    fn parallel_chats_and_ordered_turns() {
        reset();
        HUB.with_borrow_mut(|h| {
            for name in ["A", "B"] {
                h.switch(String::new());
                let c = h.current();
                c.session = Some(Session::open(Echo));
                for i in 0..3 {
                    assert!(c.submit(format!("{name}{i}")))
                }
            }
        });
        for _ in 0..100 {
            if poll(false, false).running == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        HUB.with_borrow_mut(|h| {
            assert!(h.notify);
            for (c, name) in h.chats.iter_mut().zip(["A", "B"]) {
                assert_eq!(c.context.len(), 3);
                assert_eq!(c.receipts.len(), 3);
                for (index, (q, a)) in c.receipts.iter().enumerate() {
                    assert_eq!(q, &format!("{name}{index}"));
                    assert_eq!(a, &format!("답 {name}{index}"));
                }
                assert_eq!(c.answer, format!("답 {name}2"));
                c.usage = Some((69, 100));
                drop(c.take_idle());
                assert!(c.session.is_some());
                c.usage = Some((70, 100));
                drop(c.take_idle());
                assert!(c.session.is_none());
                assert!(c.prompt("이어줘").contains(&format!("답 {name}0")));
            }
        });
        reset();
    }
}

#[test]
fn queued_answers_survive_next_turn() {
    let mut c = Chat::default();
    c.receipt("한 건", "답");
    assert!(c.receipts.is_empty());
    c.batch = true;
    for n in 1..=3 {
        c.receipt(&format!("질문 {n}"), &format!("답변 {n}"));
        c.progress.begin();
    }
    assert_eq!(c.receipts.len(), 3);
    assert_eq!(c.receipts[0].1, "답변 1");
}

#[test]
fn recovery_restores_context_without_replaying_work() {
    let mut h = Hub::default();
    super::recovery::hydrate(
        &mut h,
        json!(["t",{"t":{
            "turns":[["질문","원래 답변","과거 요약"]],
            "queue":[[4,"아직 보내지 않은 요청","Claude"]],
            "inbox":[[3,"도중에 끊긴 요청","완료 미확인"]]
        }}]),
    );
    assert_eq!(h.active, "t");
    let c = h.current();
    assert!(c.session.is_none() && c.pending.is_empty() && c.waiting.is_none());
    assert!(c.prompt("다음").contains("과거 요약"));
    assert!(!c.prompt("다음").contains("도중에 끊긴 요청"));
    assert!(!c.restart_queue(3));
    assert_eq!(c.ledger.held.len(), 1);
    assert_eq!(c.ledger.unread.len(), 1);
}
