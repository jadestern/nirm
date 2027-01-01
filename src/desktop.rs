use crate::app::{Event, Mode};
use crate::usage::{Key, Policy};
use async_channel::Sender;
use ksni::{MenuItem, ToolTip, Tray, menu::*};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use zbus::{
    MatchRule,
    blocking::{Connection, MessageIterator, connection::Builder},
    message::Type,
};
pub type Status = Arc<Mutex<String>>;
pub const BUS: &str = "dev.stt.Dictation";
struct Voice {
    tx: Sender<Event>,
    status: Status,
}
#[zbus::interface(name = "dev.stt.Dictation")]
impl Voice {
    fn state(&self) -> String {
        self.status.lock().unwrap().clone()
    }
    fn toggle(&self) {
        let _ = self.tx.try_send(Event::Toggle);
    }
    fn stop(&self) {
        let _ = self.tx.try_send(Event::Stop);
    }
}
pub fn connect(tx: Sender<Event>, status: Status) -> anyhow::Result<Connection> {
    let bus = Builder::session()?
        .method_timeout(Duration::from_millis(400))
        .serve_at(
            "/Voice",
            Voice {
                tx: tx.clone(),
                status,
            },
        )?
        .name(BUS)?
        .build()?;
    for (system, interface, member) in [
        (false, "org.freedesktop.ScreenSaver", "ActiveChanged"),
        (true, "org.freedesktop.login1.Session", "Lock"),
        (true, "org.freedesktop.login1.Manager", "PrepareForSleep"),
    ] {
        let tx = tx.clone();
        thread::spawn(move || -> anyhow::Result<()> {
            let conn = if system {
                Connection::system()?
            } else {
                Connection::session()?
            };
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .interface(interface)?
                .member(member)?
                .build();
            for msg in MessageIterator::for_match_rule(rule, &conn, Some(8))?.flatten() {
                if member == "Lock" || msg.body().deserialize::<bool>().unwrap_or(false) {
                    let _ = tx.try_send(Event::Stop);
                }
            }
            Ok(())
        });
    }
    Ok(bus)
}
pub fn focus(bus: &Connection) -> String {
    bus.call_method(
        Some("org.fcitx.Fcitx5"),
        "/stt",
        Some("dev.stt.Input1"),
        "Focus",
        &(),
    )
    .ok()
    .and_then(|m| m.body().deserialize().ok())
    .unwrap_or_default()
}
pub fn commit(bus: &Connection, context: &str, text: &str) -> bool {
    !context.is_empty()
        && !text.is_empty()
        && bus
            .call_method(
                Some("org.fcitx.Fcitx5"),
                "/stt",
                Some("dev.stt.Input1"),
                "Commit",
                &(context, text),
            )
            .ok()
            .and_then(|m| m.body().deserialize::<bool>().ok())
            == Some(true)
}
pub fn notify(msg: &'static str) {
    thread::spawn(move || {
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "nirm", "-t", "3500", "nirm", msg])
            .status();
    });
}
#[derive(Default, Clone, PartialEq)]
pub struct Menu {
    pub state: String,
    pub mode: Option<Mode>,
    pub ready: bool,
    pub review: bool,
    pub count: usize,
    pub policy: Policy,
    pub formatting: crate::formatting::Options,
    pub fast: bool,
    pub boost: bool,
    pub finishing: bool,
}
pub struct Icon {
    pub tx: Sender<Event>,
    pub menu: Menu,
}
impl Tray for Icon {
    fn id(&self) -> String {
        "nirm".into()
    }
    fn title(&self) -> String {
        self.menu.state.clone()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }
    fn icon_name(&self) -> String {
        if self.menu.mode.is_some() {
            "audio-input-microphone-symbolic"
        } else {
            "microphone-sensitivity-muted-symbolic"
        }
        .into()
    }
    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        let _ = self.tx.try_send(Event::Toggle);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let m = &self.menu;
        let free = m.mode.is_none() && !m.review;
        let visible = |event: &Event| {
            let key = match event {
                Event::Draft => Key::Draft,
                Event::Quick if m.mode.is_none() => Key::Quick,
                Event::Fast => Key::FastToggle,
                Event::Term => Key::Term,
                Event::Shortcuts => Key::Shortcuts,
                _ => return true,
            };
            !m.policy.hidden.contains(&key)
        };
        let item = |label: &str, enabled, event: Event| -> MenuItem<Self> {
            StandardItem {
                label: label.into(),
                enabled: enabled && visible(&event),
                visible: visible(&event),
                activate: Box::new(move |s: &mut Icon, _| {
                    let _ = s.tx.try_send(event.clone());
                }),
                ..Default::default()
            }
            .into()
        };
        let check = |label: &str, checked, event: Event| -> MenuItem<Self> {
            CheckmarkItem {
                label: label.into(),
                checked,
                enabled: free && visible(&event),
                visible: visible(&event),
                activate: Box::new(move |s: &mut Icon, _| {
                    let _ = s.tx.try_send(event.clone());
                }),
                ..Default::default()
            }
            .into()
        };
        vec![
            item(
                &format!("최근 받아쓰기 검토 ({}/10)", m.count),
                free && m.count > 0,
                Event::Review,
            ),
            item("최근 받아쓰기 지우기", free && m.count > 0, Event::Clear),
            MenuItem::Separator,
            item(
                if m.mode == Some(Mode::Draft) {
                    "초안 완료 및 검토"
                } else {
                    "초안 시작"
                },
                m.ready && !m.finishing && (free || m.mode == Some(Mode::Draft)),
                Event::Draft,
            ),
            item(
                if m.mode.is_some() {
                    "받아쓰기 취소"
                } else {
                    "빠른 입력 시작"
                },
                m.ready && !m.review,
                Event::Quick,
            ),
            check("짧은 말 · 224ms", m.fast, Event::Fast),
            check("원문 유지", m.formatting.raw, Event::Raw),
            check("마침표 유지", m.formatting.periods, Event::Periods),
            check("음성 줄바꿈 · 새 문단", m.formatting.breaks, Event::Breaks),
            check("개인 용어집", m.boost, Event::Boost),
            item("용어 등록…", free, Event::Term),
            item("음성 단축 문구…", free, Event::Shortcuts),
            MenuItem::Separator,
            item(
                &if m.policy.failed {
                    "사용 통계 · 저장 오류".into()
                } else if m.policy.paused {
                    "사용 통계 · 기록 꺼짐".into()
                } else if m.policy.candidates > 0 {
                    format!("사용 통계 · 정리 후보 {}개", m.policy.candidates)
                } else {
                    "사용 통계 및 메뉴 정리…".into()
                },
                free,
                Event::Stats,
            ),
            item("종료", true, Event::Exit),
        ]
    }
}
