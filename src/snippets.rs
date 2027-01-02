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

// A listener advertises one exact phrase. Never transmit arbitrary dictation.
pub fn signal(raw: &str) -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|root| signal_in(&std::path::Path::new(&root).join("nirm-actions"), raw))
}

fn signal_in(dir: &std::path::Path, raw: &str) -> bool {
    use std::os::unix::net::UnixDatagram;
    let name = key(raw);
    if !(2..=60).contains(&name.len())
        || !name.chars().all(|c| c.is_alphanumeric() || c == ' ')
        || text::warning(raw)
    {
        return false;
    }
    UnixDatagram::unbound()
        .and_then(|socket| {
            socket.set_nonblocking(true)?;
            socket.send_to(b"1", dir.join(name))
        })
        .is_ok()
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
