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
        (true, "org.freedesktop.login1.Session", "Unlock"),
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
                } else if crate::hotkey::Session::connect().is_ok_and(|s| s.unlocked()) {
                    let _ = tx.try_send(Event::Unlocked);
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
    pub entries: Vec<(String, String, u64, bool)>,
    pub unread: usize,
    pub jobs: usize,
    pub approvals: usize,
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
        format!(
            "{} · 작업 {} · 승인 {} · 미확인 {}",
            self.menu.state, self.menu.jobs, self.menu.approvals, self.menu.unread
        )
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        use crate::ink::{MINT, MUTED, WARNING};
        let color = if !self.menu.ready || self.menu.finishing {
            WARNING
        } else {
            match self.menu.mode {
                None if self.menu.approvals > 0 => WARNING,
                None if self.menu.entries.iter().any(|r| r.2 != 0) || self.menu.jobs > 0 => MINT,
                None => MUTED,
                Some(Mode::Ask | Mode::Push) => MINT,
                Some(Mode::Live | Mode::Quick | Mode::Draft) => 0xcda1ff,
            }
        };
        let [_, r, g, b] = color.to_be_bytes();
        vec![wave([r, g, b])]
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
        let mut list = vec![];
        if !m.entries.is_empty() {
            list.push(item(
                &format!("니름 AI · 진행 {} · 미확인 {}", m.jobs, m.unread),
                false,
                Event::Review,
            ));
            for (label, id, key, run) in &m.entries {
                list.push(item(label, free, Event::Job(id.clone(), *key, *run)));
            }
            list.push(MenuItem::Separator);
        }
        list.extend(vec![
            item(
                "히스토리…",
                free && std::env::var_os("NIRM_NO_HISTORY").is_none(),
                Event::Archive(serde_json::json!({})),
            ),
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
        ]);
        list
    }
}

// Original nirm waveform in 64px coordinates. Cache the round-capped stroke coverage.
fn wave(rgb: [u8; 3]) -> ksni::Icon {
    static MASK: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        let mut mask = vec![0; 64 * 64];
        for (i, h) in [6., 14., 24., 11., 5.].into_iter().enumerate() {
            let center = 8 + 12 * i;
            for y in 0..64 {
                for x in center - 4..center + 4 {
                    let dx = x as f32 + 0.5 - center as f32;
                    let dy = ((y as f32 + 0.5 - 32.).abs() - h).max(0.);
                    mask[y * 64 + x] = ((4. - dx.hypot(dy)).clamp(0., 1.) * 255.).round() as u8;
                }
            }
        }
        mask
    });
    let [r, g, b] = rgb;
    ksni::Icon {
        width: 64,
        height: 64,
        data: MASK.iter().flat_map(|&a| [a, r, g, b]).collect(),
    }
}

#[test]
fn waveform_has_five_separate_round_strokes() {
    let icon = wave([1, 2, 3]);
    assert_eq!(icon.data.len(), 64 * 64 * 4);
    for (x, h) in [(8, 6), (20, 14), (32, 24), (44, 11), (56, 5)] {
        let at = |y: usize| (y * 64 + x) * 4;
        assert_eq!(&icon.data[at(32)..at(32) + 4], &[255, 1, 2, 3]);
        assert_eq!(icon.data[at(32 - h - 5)], 0);
        assert_eq!(icon.data[at(32 + h + 4)], 0);
        assert_eq!(icon.data[at(32) + 5 * 4], 0);
    }
}
