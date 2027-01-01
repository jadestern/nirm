//! Daily counters only. No user strings can enter the recorder.
use anyhow::{Result, ensure};
use jiff::{ToSpan, Zoned, civil::Date};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

macro_rules! metrics{
    ($($name:ident => $label:literal),+ $(,)?)=>{
        #[derive(Clone,Copy,Hash,PartialEq,Eq,PartialOrd,Ord,Debug,Serialize,Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum Key {$($name),+}
        impl Key{
            pub const ALL:&[Self]=&[$(Self::$name),+];
            pub fn label(self)->&'static str {match self {$(Self::$name=>$label),+}}
        }
    }
}
metrics! {
    Push=>"오른쪽 Ctrl", Live=>"연속 받아쓰기", Draft=>"초안", Quick=>"빠른 입력",
    Fast=>"짧은 말 모드 사용", Boost=>"개인 용어집 사용", Captions=>"실시간 자막 표시",
    Final=>"인식 구간", Polish=>"자동 문장 정리로 변경", Spell=>"표기 사전으로 변경",
    Commit=>"입력 요청 수락", Reject=>"입력 요청 실패", Blocked=>"자동 입력 중단",
    Error=>"인식 중단", Cancel=>"녹음 취소", Empty=>"결과 없는 종료",
    Review=>"최근 받아쓰기 열기", Clear=>"최근 기록 지우기", Edit=>"본문을 수정한 검토창",
    Copy=>"전체 복사", Reset=>"원문 복원", Tools=>"문장 정리 열기", Clean=>"반복·추임새 정리",
    List=>"목록 정리", Format=>"자동 서식 적용", Reapply=>"사전 재적용", Dict=>"표기 사전 열기", SaveDict=>"표기 사전 저장",
    Candidates=>"교체 후보가 나온 검토창", Choose=>"교체 후보 선택 변경", Register=>"표기 등록",
    LearnToggle=>"복사 시 등록 설정 변경", Learn=>"복사 시 등록",
    Suggested=>"교정 추천이 나온 검토창", Scoped=>"문맥 한정 등록", Always=>"전체 적용", Skip=>"추천 제외",
    Term=>"용어 등록 열기", TermSave=>"개인 용어 저장", Shortcuts=>"단축 문구 열기",
    NewSnippet=>"새 문구 작성", Example=>"예시 채우기", SaveSnippet=>"단축 문구 저장", DeleteSnippet=>"단축 문구 삭제",
    CopySnippet=>"단축 문구 복사", Matched=>"단축 문구 일치", Expanded=>"단축 문구 입력 수락",
    FastToggle=>"짧은 말 설정 변경", BoostToggle=>"용어집 설정 변경", EditError=>"편집 작업 오류",
    PluginMic=>"플러그인 마이크", PluginPcm=>"플러그인 PCM", Hints=>"플러그인 힌트", PluginResult=>"플러그인 전사", PluginError=>"플러그인 오류",
    Dashboard=>"사용 통계 열기", Hide=>"메뉴 숨김", Restore=>"메뉴 복원", Keep=>"정리 보류",
    ReleaseCount=>"키 해제 표본", ReleaseMs=>"키 해제 후 누적 시간(ms)",
}
use Key::*;
pub const OPTIONAL: [Key; 5] = [Draft, Quick, FastToggle, Term, Shortcuts];
pub fn today() -> Date {
    Zoned::now().date()
}

type Counts = BTreeMap<Key, u64>;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    pub since: Date,
    pub paused: bool,
    days: BTreeMap<Date, Counts>,
    hidden: BTreeSet<Key>,
    keep_until: BTreeMap<Key, Date>,
}
#[derive(Default)]
pub struct Summary {
    pub active: usize,
    pub daily: Vec<u64>,
    counts: Counts,
}
impl Summary {
    pub fn count(&self, k: Key) -> u64 {
        self.counts.get(&k).copied().unwrap_or(0)
    }
    pub fn sessions(&self) -> u64 {
        self.daily.iter().sum()
    }
    pub fn acceptance(&self) -> String {
        let ok = self.count(Commit);
        let n = ok + self.count(Reject);
        if n == 0 {
            "—".into()
        } else {
            format!("{:.1}%", 100. * ok as f64 / n as f64)
        }
    }
    pub fn latency(&self) -> String {
        self.count(ReleaseMs)
            .checked_div(self.count(ReleaseCount))
            .map_or("—".into(), |v| format!("{v}ms"))
    }
    pub fn uses(&self, k: Key) -> u64 {
        let n = |a| self.count(a);
        match k {
            FastToggle => n(FastToggle) + n(Fast),
            Shortcuts => n(Shortcuts) + n(Matched),
            _ => n(k),
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Change {
    Read,
    Pause(bool),
    Reset,
    Hide(Key),
    Restore(Key),
    Keep(Key),
}
#[derive(Clone, Default, PartialEq)]
pub struct Policy {
    pub hidden: BTreeSet<Key>,
    pub candidates: usize,
    pub paused: bool,
    pub failed: bool,
}
fn increment(counts: &mut Counts, k: Key, value: u64) {
    let n = counts.entry(k).or_default();
    *n = n.saturating_add(value).min(u32::MAX.into());
}
impl Stats {
    pub fn new(day: Date) -> Self {
        Self {
            since: day,
            paused: false,
            days: BTreeMap::new(),
            hidden: BTreeSet::new(),
            keep_until: BTreeMap::new(),
        }
    }
    pub fn latest(&self, k: Key, day: Date) -> Option<Date> {
        self.days
            .range(..=day)
            .rev()
            .find(|(_, c)| c.get(&k).copied().unwrap_or(0) > 0)
            .map(|(d, _)| *d)
    }
    pub fn summary(&self, day: Date, period: i32) -> Summary {
        let mut result = Summary::default();
        for i in (0..period).rev() {
            let mut total = 0;
            if let Some(counts) = self.days.get(&(day - i.days())) {
                for (&k, &n) in counts {
                    increment(&mut result.counts, k, n);
                    if matches!(k, Push | Live | Draft | Quick) {
                        total += n.min(u32::MAX.into())
                    }
                }
            }
            result.daily.push(total);
            result.active += usize::from(total > 0);
        }
        result
    }
    pub fn ready(&self, day: Date, s: &Summary) -> bool {
        !self.paused && self.since <= day - 29.days() && s.active >= 7 && s.sessions() >= 20
    }
    pub fn hidden(&self, k: Key) -> bool {
        self.hidden.contains(&k)
    }
    pub fn kept(&self, k: Key, day: Date) -> Option<Date> {
        self.keep_until
            .get(&k)
            .copied()
            .filter(|until| *until > day)
    }
    pub fn candidate(&self, k: Key, day: Date, s: &Summary) -> bool {
        OPTIONAL.contains(&k)
            && self.ready(day, s)
            && s.uses(k) == 0
            && !self.hidden(k)
            && self.kept(k, day).is_none()
    }
    pub fn policy(&self, day: Date) -> Policy {
        let s = self.summary(day, 30);
        Policy {
            hidden: self.hidden.clone(),
            candidates: OPTIONAL
                .iter()
                .filter(|&&k| self.candidate(k, day, &s))
                .count(),
            paused: self.paused,
            failed: false,
        }
    }
    fn apply(&mut self, day: Date, change: Change) -> Result<()> {
        match change {
            Change::Read => {}
            Change::Reset => {
                self.since = day;
                self.days.clear();
                self.keep_until.clear()
            }
            Change::Pause(p) => {
                if self.paused && !p {
                    self.since = day
                }
                self.paused = p
            }
            Change::Hide(k) | Change::Keep(k) | Change::Restore(k) => {
                ensure!(OPTIONAL.contains(&k), "protected feature");
                let event = match change {
                    Change::Hide(_) => {
                        self.hidden.insert(k);
                        self.keep_until.remove(&k);
                        Hide
                    }
                    Change::Restore(_) => {
                        self.hidden.remove(&k);
                        self.keep_until.insert(k, day + 30.days());
                        Restore
                    }
                    _ => {
                        self.keep_until.insert(k, day + 30.days());
                        Keep
                    }
                };
                if !self.paused {
                    increment(self.days.entry(day).or_default(), event, 1)
                }
            }
        }
        Ok(())
    }
}

// Serialize updates from the tray and independent plugin processes. Only replace
// a valid store, except for an explicit user reset.
fn transact(root: &Path, day: Date, events: &[(Key, u64)], change: Change) -> Result<Stats> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("usage.local.lock"))?;
    for attempt in 0..30 {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if attempt < 29 => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let path = root.join("usage.local.json");
    let mut stats: Stats = match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(s) => s,
            Err(_) if change == Change::Reset => Stats::new(day),
            Err(e) => return Err(e.into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stats::new(day),
        Err(e) => return Err(e.into()),
    };
    let old = stats.days.len();
    stats.days.retain(|d, _| *d >= day - 89.days() && *d <= day);
    stats.keep_until.retain(|_, date| *date > day);
    stats.hidden.retain(|k| OPTIONAL.contains(k));
    let record = !stats.paused && !events.is_empty();
    if record {
        let counts = stats.days.entry(day).or_default();
        for &(k, n) in events {
            increment(counts, k, n)
        }
    }
    stats.apply(day, change)?;
    if record || change != Change::Read || stats.days.len() != old {
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut tmp, &stats)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    }
    Ok(stats)
}

enum Message {
    Event(Key, u64),
    Command(Change, mpsc::Sender<Result<Stats>>),
}
static WRITER: OnceLock<SyncSender<Message>> = OnceLock::new();
static POLICY: Mutex<Option<Policy>> = Mutex::new(None);

fn run(rx: mpsc::Receiver<Message>) {
    loop {
        let mut pending = vec![];
        let mut request = None;
        let mut wait = Duration::from_secs(1800);
        while pending.len() < 128 {
            match rx.recv_timeout(wait) {
                Ok(Message::Event(k, n)) => {
                    pending.push((k, n));
                    wait = Duration::from_millis(60);
                }
                Ok(Message::Command(op, reply)) => {
                    request = Some((op, reply));
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(_) => return,
            }
        }
        let day = today();
        let result = transact(
            Path::new("config"),
            day,
            &pending,
            request.as_ref().map_or(Change::Read, |q| q.0),
        );
        *POLICY.lock().unwrap() = Some(match &result {
            Ok(s) => s.policy(day),
            Err(_) => Policy {
                failed: true,
                ..Default::default()
            },
        });
        if let Some((_, reply)) = request {
            let _ = reply.send(result);
        }
    }
}
pub fn start() {
    if std::env::var_os("STT_NO_USAGE").is_some() {
        return;
    }
    let (tx, rx) = mpsc::sync_channel(512);
    if thread::Builder::new()
        .name("stt-stats".into())
        .spawn(move || run(rx))
        .is_ok()
    {
        let _ = WRITER.set(tx);
        let _ = request(Change::Read);
    }
}
pub fn policy() -> Policy {
    POLICY.lock().unwrap().clone().unwrap_or_default()
}
fn send(k: Key, n: u64) {
    if let Some(tx) = WRITER.get() {
        let _ = tx.try_send(Message::Event(k, n));
    }
}
pub fn hit(k: Key) {
    send(k, 1)
}
pub fn release(duration: Duration) {
    send(ReleaseMs, duration.as_millis().min(60000) as u64);
    hit(ReleaseCount);
}
pub fn request(change: Change) -> Result<Stats> {
    let (tx, rx) = mpsc::channel();
    let writer = WRITER
        .get()
        .ok_or_else(|| anyhow::anyhow!("usage disabled"))?;
    writer.try_send(Message::Command(change, tx))?;
    rx.recv_timeout(Duration::from_secs(2))?
}
pub fn report() -> Result<()> {
    let day = today();
    let s = transact(Path::new("config"), day, &[], Change::Read)?;
    let m = s.summary(day, 30);
    println!(
        "최근 30일  ·  사용 {}일  ·  받아쓰기 {}회  ·  입력 수락률 {}  ·  키 해제 후 평균 {}",
        m.active,
        m.sessions(),
        m.acceptance(),
        m.latency()
    );
    if s.paused {
        println!("기록 일시정지 중")
    }
    for &k in Key::ALL {
        let state = if s.hidden(k) {
            "숨김"
        } else if s.candidate(k, day, &m) {
            "정리 후보"
        } else if s.kept(k, day).is_some() {
            "보류"
        } else {
            ""
        };
        println!("{}\t{}\t{}", k.label(), m.count(k), state);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn end() -> Date {
        "2026-12-31".parse().unwrap()
    }
    #[test]
    fn rolling_windows_skip_empty_days_and_inhibit_premature_cleanup() {
        let d = end();
        let mut s = Stats::new(d - 28.days());
        for i in 0..7 {
            s.days.insert(d - i.days(), Counts::from([(Push, 3)]));
        }
        assert_eq!(s.policy(d).candidates, 0);
        s.since = d - 29.days();
        assert_eq!(s.policy(d).candidates, 5);
        s.days.remove(&(d - 6.days()));
        assert_eq!(s.policy(d).candidates, 0);
        s.days.insert(d - 29.days(), Counts::from([(Live, 1)]));
        assert_eq!(s.policy(d).candidates, 0);
        s.days.insert(
            d - 29.days(),
            Counts::from([(Live, 2), (Matched, 1), (Fast, 1)]),
        );
        assert_eq!(s.policy(d).candidates, 3);
        assert_eq!(s.summary(d, 7).sessions(), 18);
        assert_eq!(s.summary(d, 30).sessions(), 20);
        assert_eq!(s.policy(d + 1.days()).candidates, 0);
        assert_eq!(s.latest(Matched, d), Some(d - 29.days()));
        s.apply(d, Change::Keep(Draft)).unwrap();
        assert_eq!(s.policy(d).candidates, 2);
        assert!(s.kept(Draft, d + 29.days()).is_some());
        assert!(s.kept(Draft, d + 30.days()).is_none());
        s.apply(d, Change::Hide(Quick)).unwrap();
        assert!(s.hidden(Quick));
        assert_eq!(s.policy(d).candidates, 1);
        s.apply(d, Change::Restore(Quick)).unwrap();
        assert!(!s.hidden(Quick));
        assert_eq!(s.policy(d).candidates, 1);
        for k in [Push, Commit, Clear, Dashboard, Review, Cancel] {
            assert!(s.apply(d, Change::Hide(k)).is_err());
        }
    }
    #[test]
    fn bounded_private_storage_and_reset() {
        let temp = tempfile::tempdir().unwrap();
        let run = |date, events: &[(Key, u64)], action| {
            transact(temp.path(), date, events, action).unwrap()
        };
        let d = end();
        run(d - 90.days(), &[(Live, 10)], Change::Read);
        run(d - 89.days(), &[(Push, 4)], Change::Read);
        let s = run(
            d,
            &[
                (Commit, 3),
                (Reject, 1),
                (ReleaseCount, 2),
                (ReleaseMs, 313),
            ],
            Change::Read,
        );
        assert_eq!(s.days.len(), 2);
        assert_eq!(s.summary(d, 90).sessions(), 4);
        assert_eq!(s.summary(d, 7).acceptance(), "75.0%");
        assert_eq!(s.summary(d, 7).latency(), "156ms");
        let path = temp.path().join("usage.local.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        run(d, &[], Change::Pause(true));
        let saved = fs::read(&path).unwrap();
        run(d, &[(Review, 10)], Change::Read);
        assert_eq!(fs::read(&path).unwrap(), saved);
        run(d, &[], Change::Hide(Term));
        let s = run(d, &[], Change::Reset);
        assert!(s.paused && s.hidden(Term) && s.days.is_empty());
        let s = run(d + 1.days(), &[], Change::Pause(false));
        assert_eq!(s.since, d + 1.days());
        assert!(!s.paused);
        fs::write(&path, "broken").unwrap();
        assert!(transact(temp.path(), d, &[(Commit, 2)], Change::Read).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "broken");
        assert!(run(d, &[], Change::Reset).days.is_empty());
    }
    #[test]
    fn simultaneous_clients_merge_counts() {
        let root = tempfile::tempdir().unwrap();
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..6 {
                        transact(root.path(), end(), &[(PluginPcm, 1)], Change::Read).unwrap();
                    }
                });
            }
        });
        let stats = transact(root.path(), end(), &[], Change::Read).unwrap();
        assert_eq!(stats.summary(end(), 7).count(PluginPcm), 24);
    }
}
