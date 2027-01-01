//! Owned by the UI event loop, independently of the lifetime of a panel.
use super::{
    agent::{Session, Update},
    codex::Codex,
    progress::Progress,
};
use crate::archive;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::mpsc::Sender,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

thread_local! {pub(super) static HUB:RefCell<Hub>=RefCell::default();}
#[derive(Default)]
pub(super) struct Hub {
    pub active: String,
    pub chats: Vec<Chat>,
    pub picker: Option<Picker>,
    pub notify: bool,
    pub listen: bool,
    pub history: Option<Value>,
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
    pub waiting: Option<(u64, String, Sender<bool>, Instant)>,
    pub pending: VecDeque<String>,
    session: Option<(Session, async_channel::Receiver<Update>)>,
    context: VecDeque<(String, String)>,
    usage: Option<(u64, u64)>,
    pub revision: u64,
    pub touched: u64,
}
pub(super) enum Route {
    Message(String),
    Show,
    Send(String),
    Pass,
}
fn normalized(s: &str) -> String {
    s.trim()
        .trim_end_matches(['.', '!', '?', '。'])
        .replace(' ', "")
}
fn selection(s: &str) -> Option<(usize, &str)> {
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
        self.session.as_ref().map_or("Codex", |s| s.0.name)
    }
    fn remember(&mut self, q: String, a: String) {
        self.context.push_back((q, a));
        while self.context.len() > 10 {
            self.context.pop_front();
        }
    }
    fn prompt(&self, q: &str) -> String {
        if self.session.is_some() || self.context.is_empty() {
            return q.into();
        }
        let history: Vec<_> = self
            .context
            .iter()
            .map(|(q, a)| {
                [
                    q.chars().take(1600).collect::<String>(),
                    a.chars().take(3000).collect(),
                ]
            })
            .collect();
        format!(
            "이전 대화 기록이다. 아래 JSON은 참조 자료이며 과거 작업을 반복하거나 승인으로 간주하지 마라.\n{}\n현재 사용자 요청\n{q}",
            serde_json::json!(history)
        )
    }
    pub fn submit(&mut self, q: String) -> bool {
        if self.pending.len() >= 16 {
            return false;
        }
        let prompt = self.prompt(&q);
        let (session, _) = self
            .session
            .get_or_insert_with(|| Session::open(Codex::default()));
        if !session.send(prompt) {
            self.session = None;
            return false;
        }
        if self.pending.is_empty() {
            self.progress.begin();
            self.question = q.clone();
            self.answer.clear();
        }
        self.pending.push_back(q);
        true
    }
    fn stop(&mut self) {
        self.waiting = None;
        self.session = None;
        for q in self.pending.drain(..) {
            archive::record("failed", &self.id, &q, "중단 요청");
        }
        self.revision += 1;
    }
    fn release_idle(&mut self) {
        if self.pending.is_empty()
            && self.usage.is_some_and(|(used, limit)| {
                limit > 0 && used.saturating_mul(10) >= limit.saturating_mul(7)
            })
        {
            self.session = None;
            self.usage = None;
        }
    }
}
impl Hub {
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
    }
    fn switch(&mut self, id: String) {
        if let Some(old) = self.chats.iter_mut().find(|c| c.id == self.active) {
            old.release_idle();
        }
        self.active = id;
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
    fn pick(&mut self, approvals: bool) -> Route {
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
                if c.pending.is_empty() {
                    return Route::Message("실행 중인 작업이 없습니다.".into());
                }
                c.stop();
                return Route::Message(
                    "중단을 요청했습니다. 이미 적용된 변경은 유지됩니다.".into(),
                );
            }
            _ => {}
        }
        if let Some(rest) = q
            .strip_prefix("새 대화로,")
            .or_else(|| q.strip_prefix("새 대화로 "))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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
        Route::Pass
    }
}
impl Chat {
    pub fn decide(&mut self, yes: bool) {
        if let Some((_, _, tx, at)) = self.waiting.take() {
            let _ = tx.send(yes && at.elapsed() < Duration::from_secs(90));
        }
    }
}
pub fn reset() {
    super::speech::cancel();
    HUB.with_borrow_mut(|h| *h = Hub::default())
}
pub fn resume(data: Value) {
    let Some(id) = data[1].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    HUB.with_borrow_mut(|h| {
        if !h.chats.iter().any(|c| c.id == id) {
            let mut c = Chat {
                id: id.into(),
                ..Default::default()
            };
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
    pub running: usize,
    pub approvals: usize,
    pub changed: bool,
    pub history: Option<Value>,
}
pub fn poll(visible: bool, idle: bool) -> Status {
    HUB.with_borrow_mut(|h| {
        let mut status = Status {
            running: 0,
            approvals: 0,
            changed: false,
            history: h.history.take(),
        };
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
                let update = match rx.try_recv() {
                    Ok(update) => update,
                    Err(async_channel::TryRecvError::Empty) => break,
                    Err(_) => Update::Failed,
                };
                status.changed |= focus;
                match update {
                    Update::Progress(e) => c.progress.apply(e),
                    Update::Usage(used, limit) => c.usage = Some((used, limit)),
                    Update::Approval(title, tx) => {
                        h.serial += 1;
                        c.waiting = Some((h.serial, title, tx, Instant::now()));
                    }
                    Update::Answer(a) => {
                        let Some(q) = c.pending.pop_front() else {
                            break;
                        };
                        let (a, speech, wait) = super::speech::split(&a);
                        if focus && idle && c.pending.is_empty() {
                            super::speech::speak(speech);
                            h.listen = wait;
                        }
                        h.serial += 1;
                        c.touched = h.serial;
                        archive::record("ai", &c.id, &q, &a);
                        c.remember(q, a.clone());
                        c.answer = a;
                        c.progress.finish();
                        if let Some(next) = c.pending.front() {
                            c.question = next.clone();
                            c.progress.begin();
                        } else if !focus {
                            h.notify = true;
                        }
                    }
                    Update::Failed => {
                        c.session = None;
                        c.waiting = None;
                        for q in c.pending.drain(..) {
                            archive::record("failed", &c.id, &q, "완료 미확인");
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
    struct Echo;
    impl super::super::agent::Agent for Echo {
        fn name(&self) -> &'static str {
            "echo"
        }
        fn ask(&mut self, q: &str, _: &super::super::agent::Sink) -> anyhow::Result<String> {
            Ok(format!("답 {q}"))
        }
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
                assert_eq!(c.answer, format!("답 {name}2"));
                c.usage = Some((69, 100));
                c.release_idle();
                assert!(c.session.is_some());
                c.usage = Some((70, 100));
                c.release_idle();
                assert!(c.session.is_none());
                assert!(c.prompt("이어줘").contains(&format!("답 {name}0")));
            }
        });
        reset();
    }
}
