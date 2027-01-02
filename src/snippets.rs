//! Literal, non-recursive substitutions for complete dictations only.
use crate::text;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
pub const FILE: &str = "config/snippets.local.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub trigger: String,
    pub body: String,
}
#[derive(Default)]
pub struct Book {
    pub entries: Vec<Snippet>,
    original: String,
}

fn key(s: &str) -> String {
    s.trim()
        .trim_end_matches(['.', '。', '．', '?', '？', '!', '！'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'|'\u{200e}'|'\u{200f}'|'\u{feff}')
}
fn validate(entries: &[Snippet]) -> Result<()> {
    ensure!(
        entries.len() <= 128,
        "단축 문구는 최대 128개까지 저장할 수 있습니다."
    );
    let mut seen = HashSet::new();
    for s in entries {
        let trigger = key(&s.trigger);
        ensure!(
            (2..=64).contains(&trigger.chars().count())
                && trigger.chars().any(char::is_alphabetic)
                && !s.trigger.chars().any(unsafe_char),
            "호출어는 글자를 포함해 한 줄에 2~64자로 입력하세요."
        );
        ensure!(
            seen.insert(trigger),
            "같은 호출어가 있습니다. 다른 표현을 사용하세요."
        );
        ensure!(
            !s.body.trim().is_empty()
                && s.body.chars().count() <= 4096
                && !s.body.chars().any(|c| c != '\n' && unsafe_char(c)),
            "본문은 탭이나 제어 문자 없이 1~4,096자로 입력하세요."
        );
    }
    Ok(())
}
impl Book {
    pub fn load(path: &str) -> Result<Self> {
        let original = text::read(path)?;
        let entries: Vec<Snippet> = if original.is_empty() {
            vec![]
        } else {
            serde_json::from_str(&original)?
        };
        validate(&entries)?;
        Ok(Self { entries, original })
    }
    pub fn expand(&self, raw: &str) -> Option<&str> {
        if self.entries.is_empty() || raw.len() > 1024 || text::warning(raw) {
            return None;
        }
        let k = key(raw);
        self.entries
            .iter()
            .find(|s| key(&s.trigger) == k)
            .map(|s| s.body.as_str())
    }
    pub fn change(
        &mut self,
        path: &str,
        index: Option<usize>,
        entry: Option<Snippet>,
    ) -> Result<()> {
        let mut next = self.entries.clone();
        match (index, entry) {
            (Some(i), Some(s)) if i < next.len() => next[i] = s,
            (None, Some(s)) => next.push(s),
            (Some(i), None) if i < next.len() => {
                next.remove(i);
            }
            _ => anyhow::bail!("저장된 문구를 선택하세요."),
        }
        validate(&next)?;
        let new = serde_json::to_string_pretty(&next)?;
        text::save(path, &self.original, &new)?;
        self.entries = next;
        self.original = new;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(trigger: &str, body: &str) -> Snippet {
        Snippet {
            trigger: trigger.into(),
            body: body.into(),
        }
    }
    #[test]
    fn lifecycle_and_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("s.json");
        let f = file.to_str().unwrap();
        let mut book = Book::load(f).unwrap();
        book.change(f, None, Some(item("리뷰 양식", "오늘.\n  내용!")))
            .unwrap();
        assert_eq!(
            Book::load(f).unwrap().expand("리뷰   양식."),
            Some("오늘.\n  내용!")
        );
        assert!(
            book.change(f, None, Some(item("리뷰  양식?", "중복")))
                .is_err()
        );
        let mut other = Book::load(f).unwrap();
        book.change(f, Some(0), Some(item("리뷰 양식", "변경")))
            .unwrap();
        assert!(other.change(f, Some(0), None).is_err());
        assert_eq!(other.entries.len(), 1);
        assert_eq!(Book::load(f).unwrap().expand("리뷰 양식"), Some("변경"));
        book.change(f, Some(0), None).unwrap();
        assert!(Book::load(f).unwrap().entries.is_empty());
        std::fs::write(f, "{").unwrap();
        assert!(Book::load(f).is_err());
    }
    #[test]
    fn exact_once_and_limits() {
        let mut b = Book::default();
        b.entries.push(item("Review 양식", "문장 시작"));
        b.entries.push(item("문장 시작", "전체"));
        assert_eq!(b.expand(" REVIEW  양식。"), Some("문장 시작"));
        for x in [
            "Review 양식으로",
            "Review 양식 보여줘",
            "어 Review 양식",
            "문장 시작. 다음",
            "문장 시작 [24초 경계 확인]",
        ] {
            assert_eq!(b.expand(x), None);
        }
        for (a, t) in [
            ("a", "나"),
            ("123", "abc"),
            ("한\n글", "본문"),
            ("제목", "a\tb"),
            ("제목", "  "),
            ("제목", "a\u{1b}b"),
            ("제목", "x\u{202e}y"),
            ("정상", &"a".repeat(4097)),
        ] {
            assert!(validate(&[item(a, t)]).is_err());
        }
    }
}

// External listeners advertise their lifetime through private datagram sockets.
// Connect without writing: collecting hints must never invoke a shortcut.
fn listeners(dir: &std::path::Path) -> Vec<String> {
    use std::os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixDatagram,
    };
    let Ok(meta) = dir.symlink_metadata() else {
        return vec![];
    };
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return vec![];
    }
    let mut names = vec![];
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_name(&name) || !entry.file_type().is_ok_and(|t| t.is_socket()) {
            continue;
        }
        if UnixDatagram::unbound()
            .and_then(|s| s.connect(entry.path()))
            .is_ok()
        {
            names.push(name);
        }
    }
    names.sort();
    names
}

fn valid_name(name: &str) -> bool {
    (2..=60).contains(&name.len()) && name.chars().all(|c| c.is_alphanumeric() || c == ' ')
}
pub const MAX_HINTS: usize = 192;
pub fn hints(book: Option<&Book>, external: bool) -> Vec<String> {
    let names = if external {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(|root| listeners(&std::path::Path::new(&root).join("nirm-actions")))
            .unwrap_or_default()
    } else {
        vec![]
    };
    combine_hints(book, &names)
}
fn combine_hints(book: Option<&Book>, names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let fixed = book
        .into_iter()
        .flat_map(|b| b.entries.iter().map(|s| s.trigger.as_str()));
    let external = names
        .iter()
        .filter_map(|name| match name.strip_prefix("패널 ") {
            Some(phrase) => Some(phrase),
            None if book.is_some() => Some(name.as_str()),
            _ => None,
        });
    fixed
        .chain(external)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| {
            !t.is_empty()
                && t.chars().count() <= 64
                && !t.chars().any(unsafe_char)
                && seen.insert(key(t))
        })
        .take(MAX_HINTS)
        .collect()
}

// A listener advertises one exact phrase. Never transmit arbitrary dictation.
pub fn signal(raw: &str) -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|root| signal_in(&std::path::Path::new(&root).join("nirm-actions"), raw))
}

fn signal_in(dir: &std::path::Path, raw: &str) -> bool {
    send_in(dir, raw, b"1")
}
fn send_in(dir: &std::path::Path, raw: &str, source: &[u8]) -> bool {
    use std::os::unix::net::UnixDatagram;
    let name = key(raw);
    if !valid_name(&name) || text::warning(raw) {
        return false;
    }
    let Ok(socket) = UnixDatagram::unbound() else {
        return false;
    };
    if socket.set_nonblocking(true).is_err() {
        return false;
    }
    // Exact registered names win. Ignore ASR spacing only for an unambiguous match.
    match socket.send_to(source, dir.join(&name)) {
        Ok(_) => return true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    let panel = name.starts_with("패널 ");
    let compact = name.replace(' ', "");
    let mut candidates = listeners(dir)
        .into_iter()
        .filter(|n| n.starts_with("패널 ") == panel && key(n).replace(' ', "") == compact);
    if let Some(found) = candidates.next()
        && candidates.next().is_none()
    {
        return socket.send_to(source, dir.join(found)).is_ok();
    }
    false
}

#[test]
fn exact_local_phrase() {
    use std::os::unix::net::UnixDatagram;
    let dir = std::env::temp_dir().join(format!("nirm-action-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("요약해");
    let listener = UnixDatagram::bind(&path).unwrap();
    assert!(!signal_in(&dir, "이걸 요약해"));
    assert!(!signal_in(&dir, "../요약해"));
    assert!(signal_in(&dir, "요약해!"));
    let mut data = [0; 16];
    assert_eq!(listener.recv(&mut data).unwrap(), 1);
    assert_eq!(data[0], b'1');
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

// Panel consumers opt in with a separate socket. Only the source selector is sent.
// Never route a quote, a selected passage, or an approval as a shortcut.
pub(crate) fn panel_key(raw: &str) -> Option<String> {
    if text::warning(raw) || raw.len() > 512 {
        return None;
    }
    let compact = raw.split_whitespace().collect::<String>();
    let mut phrase = compact.trim_end_matches(['.', '!', '?', '。']);
    for tag in [
        "선택한텍스트",
        "선택한문장",
        "선택한부분",
        "선택영역",
        "선택한글",
        "복사한내용",
        "이거",
        "이걸",
    ] {
        if let Some((before, tail)) = phrase.rsplit_once(tag)
            && (before.is_empty() || before.ends_with(['.', ',', '。']))
        {
            phrase = tail.trim_start_matches(['을', '를', '.', ',', '。', '，']);
            break;
        }
    }
    // Keep an explicit spoken correction only if its stem differs at most
    // at the first syllable. The resolved phrase still requires a live socket.
    let mut clauses = phrase
        .split(['.', ',', '。', '，'])
        .filter(|s| !s.is_empty());
    phrase = clauses.next()?;
    for ending in [
        "분석해줘",
        "분석해주세요",
        "분석하기",
        "분석기를",
        "분석해",
        "분석",
        "해줘",
        "해주세요",
        "해석해줘",
        "읽어줘",
    ] {
        if let Some(name) = phrase.strip_suffix(ending)
            && name.ends_with("로")
        {
            phrase = name;
            break;
        }
    }
    let stem = |word: &str| {
        word.trim_end_matches("으로")
            .chars()
            .skip(1)
            .collect::<String>()
    };
    let tail = stem(phrase);
    for correction in clauses {
        let correction = correction.strip_prefix("아니").unwrap_or(correction);
        if tail.chars().count() < 2
            || stem(correction) != tail
            || !correction.chars().all(char::is_alphanumeric)
        {
            return None;
        }
        phrase = correction;
    }
    (phrase.chars().all(char::is_alphanumeric) && (2..=50).contains(&phrase.len()))
        .then(|| format!("패널 {phrase}"))
}
pub fn panel_action(raw: &str, source: u8) -> bool {
    let Some(name) = panel_key(raw) else {
        return false;
    };
    let Some(root) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    send_in(
        &std::path::Path::new(&root).join("nirm-actions"),
        &name,
        &[source],
    )
}
#[test]
fn registered_panel_phrases() {
    assert_eq!(panel_key("상변식.").as_deref(), Some("패널 상변식"));
    for q in [
        "상변식으로",
        "선택한 텍스트를 상변식으로 분석해 줘.",
        "簡単한 텍스트. 선택한 텍스트. 상변식으로 분석기를.",
    ] {
        assert_eq!(panel_key(q).as_deref(), Some("패널 상변식으로"));
    }
    assert_eq!(
        panel_key("이걸 한글로 해석해 줘").as_deref(),
        Some("패널 한글로")
    );
    assert_ne!(
        panel_key("상변식으로 하지 마").as_deref(),
        Some("패널 상변식으로")
    );
    assert_eq!(panel_key("../상변식으로"), None);
    assert_eq!(
        panel_key("선택한 텍스트를 창변식으로 분석해 줘. 장변식. 상변식.").as_deref(),
        Some("패널 상변식")
    );
    assert_eq!(
        panel_key("선택한 텍스트를 상변식으로 분석해 줘. 아니 취소."),
        None
    );
    assert_eq!(panel_key("분석하지 마. 상변식."), None);
}

#[test]
fn short_phrase_reaches_direct_and_panel_listeners() {
    use std::os::unix::net::UnixDatagram;
    let dir = std::env::temp_dir().join(format!("nirm-short-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for phrase in ["상변식", "패널 상변식"] {
        let sock = UnixDatagram::bind(dir.join(phrase)).unwrap();
        sock.set_nonblocking(true).unwrap();
        if phrase == "상변식" {
            assert!(signal_in(&dir, "상변식."));
        } else {
            assert!(send_in(&dir, &panel_key("상변식").unwrap(), b"1"));
        }
        let mut buf = [0; 2];
        assert_eq!(sock.recv(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], b'1');
        std::fs::remove_file(dir.join(phrase)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn active_shortcut_hints_and_spacing() {
    use std::os::unix::{fs::DirBuilderExt, net::UnixDatagram};
    let dir = std::env::temp_dir().join(format!("nirm-hints-{}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let bind = |name: &str| UnixDatagram::bind(dir.join(name)).unwrap();
    let direct = bind("구문 분석");
    let panel = bind("패널 구문 분석");
    let other = bind("패널 문장 교정");
    let only = bind("공통 호출");
    drop(bind("삭제된 문구"));
    std::fs::write(dir.join("일반 파일"), "").unwrap();
    let book = Book {
        entries: vec![Snippet {
            trigger: "양식 넣기".into(),
            body: "private expansion".into(),
        }],
        ..Default::default()
    };
    let names = listeners(&dir);
    assert_eq!(combine_hints(None, &names), ["구문 분석", "문장 교정"]);
    assert_eq!(
        combine_hints(Some(&book), &names),
        ["양식 넣기", "공통 호출", "구문 분석", "문장 교정"]
    );
    for socket in [&direct, &panel, &other, &only] {
        socket.set_nonblocking(true).unwrap();
        assert!(socket.recv(&mut [0; 2]).is_err());
    }
    assert!(signal_in(&dir, "구문분석."));
    assert_eq!(direct.recv(&mut [0; 2]).unwrap(), 1);
    assert!(send_in(
        &dir,
        &panel_key("선택한 텍스트를 구문 분석").unwrap(),
        b"S"
    ));
    let mut buf = [0; 2];
    assert_eq!(panel.recv(&mut buf).unwrap(), 1);
    assert_eq!(buf[0], b'S');
    let collision = bind("구 문분석");
    assert!(!signal_in(&dir, "구문분석"));
    drop((direct, panel, collision, other, only));
    assert!(listeners(&dir).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}
