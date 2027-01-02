use super::provider::Engine;
use super::threads::{Chat, HUB, Hub};
use crate::archive::journal;
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Ledger {
    pub ids: VecDeque<u64>,
    pub held: VecDeque<(u64, String, String)>,
    pub unread: VecDeque<(u64, String, String)>,
    pub activity: String,
}

impl Chat {
    pub(super) fn claim(&mut self, q: &str) -> bool {
        let Some(&key) = self.ledger.ids.front() else {
            return false;
        };
        self.ledger.activity.clear();
        if journal(json!(["claim", key])) != true {
            return false;
        }
        if self.dispatch(q) {
            return true;
        }
        // A failed local send cannot have reached the provider. Release only this claim.
        journal(json!(["unsent", key]));
        false
    }
    pub(super) fn complete(&mut self, q: &str, a: &str, kind: &str) -> bool {
        let Some(key) = self.ledger.ids.pop_front().filter(|id| *id != 0) else {
            if kind == "ai" {
                crate::archive::answer(&self.id, q, a, &self.handoff)
            } else {
                crate::archive::record(kind, &self.id, q, a)
            }
            return true;
        };
        let saved = journal(json!(["finish", key, kind, a, self.handoff])) == true;
        self.ledger.unread.push_back((key, q.into(), a.into()));
        saved
    }
    pub(super) fn hold(&mut self) {
        self.session = None;
        for (key, q) in self.ledger.ids.drain(..).zip(self.pending.drain(..)) {
            self.ledger
                .held
                .push_back((key, q, self.model.label().into()));
        }
    }
    pub(super) fn restart_queue(&mut self, expected: u64) -> bool {
        if !self.pending.is_empty() || self.ledger.held.front().map(|r| r.0) != Some(expected) {
            return false;
        }
        self.session = None;
        self.model = if self.ledger.held[0].2 == Engine::Claude.label() {
            Engine::Claude
        } else {
            Engine::Codex
        };
        for (key, q, _) in self.ledger.held.drain(..) {
            self.ledger.ids.push_back(key);
            self.pending.push_back(q);
        }
        self.batch = self.pending.len() > 1;
        self.receipts.clear();
        self.question = self.pending[0].clone();
        if !self.claim(&self.question.clone()) {
            self.hold();
            return false;
        }
        self.progress.begin();
        self.answer.clear();
        true
    }
    pub(super) fn report(&mut self, status: &mut super::threads::Status) {
        let short = |q: &str| {
            q.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(28)
                .collect::<String>()
        };
        if !self.pending.is_empty() && !self.viewing {
            let label = if self.waiting.is_some() {
                "승인 대기"
            } else {
                self.progress.status()
            };
            let step = self.progress.steps.back().map_or("", |s| s.label);
            let activity = format!("{label} · 활동 {}건 {step}", self.progress.count);
            if self.ledger.activity != activity
                && let Some(&key) = self.ledger.ids.front()
            {
                self.ledger.activity = activity.clone();
                if key != 0 {
                    journal(json!(["progress", key, activity]));
                }
            }
            let lag = self.progress.since();
            let stale = if lag >= 30 {
                format!(" · {}초간 새 활동 없음", lag / 10 * 10)
            } else {
                String::new()
            };
            status.entries.push((
                format!(
                    "{} · {} · 대기 {}{}  {}",
                    self.progress.time(),
                    label,
                    self.pending.len() - 1,
                    stale,
                    short(&self.question)
                ),
                self.id.clone(),
                0,
                false,
            ));
        }
        if let Some((key, q, _)) = self.ledger.held.front() {
            status.entries.push((
                format!(
                    "대기 {}건 이어서 실행 · {}",
                    self.ledger.held.len(),
                    short(q)
                ),
                self.id.clone(),
                *key,
                true,
            ));
        }
        status.unread += self.ledger.unread.len();
        for (key, q, a) in self.ledger.unread.iter().rev().take(5) {
            let state = if a.starts_with("완료 미확인") {
                "완료 미확인"
            } else {
                "새 답변"
            };
            status.entries.push((
                format!("{state} · {}", short(q)),
                self.id.clone(),
                *key,
                false,
            ));
        }
    }
}
pub(super) fn hydrate(h: &mut Hub, data: Value) {
    let Some(chats) = data[1].as_object() else {
        return;
    };
    let focus = data[0].as_str().unwrap_or("");
    for (id, chat) in chats {
        if id.is_empty() {
            continue;
        }
        let mut c = Chat::default();
        c.id = id.clone();
        c.model = match chat["model"].as_str() {
            Some("Claude") => Engine::Claude,
            Some("Codex") => Engine::Codex,
            _ => Engine::configured(),
        };
        for t in chat["turns"].as_array().into_iter().flatten() {
            c.question = t[0].as_str().unwrap_or("").into();
            c.answer = t[1].as_str().unwrap_or("").into();
            c.handoff = t[2].as_str().unwrap_or("").into();
            c.remember(c.question.clone(), c.answer.clone());
        }
        c.ledger.held = serde_json::from_value(chat["queue"].clone()).unwrap_or_default();
        c.ledger.unread = serde_json::from_value(chat["inbox"].clone()).unwrap_or_default();
        if let Some((_, q, a)) = c.ledger.unread.back() {
            c.question = q.clone();
            c.answer = a.clone();
        }
        if c.answer.is_empty()
            && let Some((_, q, _)) = c.ledger.held.front()
        {
            c.question = q.clone();
            c.answer = "대기 중입니다. 트레이에서 이어서 실행할 수 있습니다.".into();
        }
        if !c.question.is_empty() {
            if focus == id {
                h.active = id.clone();
            }
            h.chats.push(c);
        }
    }
}
pub fn restore() {
    HUB.with_borrow_mut(|h| hydrate(h, journal(json!(["recover"]))));
}
