use anyhow::{Result, ensure};
use regex::{Captures, Regex};
use std::{collections::HashSet, io::Write, path::Path, sync::LazyLock};
pub const SPELL: &str = "config/spelling.local.txt";
pub const TERMS: &str = "config/phrases.local.json";
pub type Pair = (String, String);
const ENDINGS: [&str; 18] = [
    "에서는",
    "에서도",
    "에서",
    "에게",
    "으로",
    "에는",
    "부터",
    "까지",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "의",
    "로",
    "에",
    "도",
];
pub fn read(path: &str) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}
pub fn save(path: &str, expected: &str, data: &str) -> Result<()> {
    let dir = Path::new(path).parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data.as_bytes())?;
    f.as_file().sync_all()?;
    ensure!(
        read(path)? == expected,
        "다른 곳에서 파일이 변경됐습니다. 다시 열어 주세요."
    );
    f.persist(path)?;
    Ok(())
}
pub fn rules(src: &str) -> Result<Vec<Pair>> {
    let mut out: Vec<Pair> = vec![];
    for (i, l) in src.lines().enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let words: Vec<_> = l.split("=>").map(str::trim).collect();
        ensure!(
            words.len() == 2
                && words.iter().all(|s| s.chars().count() <= 80
                    && s.chars().any(char::is_alphanumeric)
                    && !s.chars().any(char::is_control))
                && !out.iter().any(|p| p.0 == words[0])
                && out.len() < 256,
            "{}행을 확인하세요. 중복 없이 원문 => 표기 형식으로 적어 주세요.",
            i + 1
        );
        out.push((words[0].into(), words[1].into()));
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
    Ok(out)
}
pub fn warning(t: &str) -> bool {
    [
        "[24초 경계 확인]",
        "[인식되지 않은 구간]",
        "구간부터 확인 필요]",
    ]
    .iter()
    .any(|p| t.contains(p))
}
fn word(c: char) -> bool {
    c.is_alphanumeric() || "_/@".contains(c)
}
pub fn spell(t: &str, pairs: &[Pair]) -> String {
    if pairs.is_empty() || warning(t) {
        return t.into();
    }
    let mut out = String::new();
    let mut at = 0;
    for (i, c) in t.char_indices() {
        if i < at || word(t[..i].chars().next_back().unwrap_or(' ')) || c.is_whitespace() {
            continue;
        }
        for (a, b) in pairs {
            if let Some(rest) = t[i..].strip_prefix(a)
                && ENDINGS
                    .iter()
                    .copied()
                    .chain(["", "와", "과", "만", "랑"])
                    .any(|s| rest.strip_prefix(s).is_some_and(|v| !v.starts_with(word)))
            {
                out.push_str(&t[at..i]);
                out.push_str(b);
                at = i + a.len();
                break;
            }
        }
    }
    out.push_str(&t[at..]);
    out
}
fn pair(old: &str, new: &str) -> Option<Pair> {
    let (mut a, mut b) = (old, new);
    for suffix in ENDINGS.iter().copied().chain(["와", "과", "만", "랑"]) {
        if let (Some(x), Some(y)) = (a.strip_suffix(suffix), b.strip_suffix(suffix))
            && (x.ends_with(|c: char| c.is_ascii_alphanumeric())
                || y.ends_with(|c: char| c.is_ascii_alphanumeric()))
        {
            a = x;
            b = y;
            break;
        }
    }
    let valid = |s: &str| {
        s.chars().count() <= 30
            && s.chars().any(char::is_alphabetic)
            && s.chars().all(|c| {
                c.is_alphanumeric()
                    || " +_-.#".contains(c)
                    || MARK.is_match(c.encode_utf8(&mut [0; 4]))
            })
    };
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{M}$").unwrap());
    if a == b
        || !valid(a)
        || !valid(b)
        || a.chars()
            .filter(|c| c.is_numeric())
            .ne(b.chars().filter(|c| c.is_numeric()))
    {
        return None;
    }
    Some((a.into(), b.into()))
}
pub fn candidates(old: &str, new: &str) -> Vec<Pair> {
    if old == new || old.chars().count().max(new.chars().count()) > 8192 {
        return vec![];
    }
    let mut all = vec![];
    let lines: Vec<_> = if old.lines().count() == new.lines().count() {
        old.lines().zip(new.lines()).collect()
    } else {
        vec![(old, new)]
    };
    for (before, after) in lines {
        if before == after || warning(before) || warning(after) {
            continue;
        }
        let [a, b] = [before, after].map(|s| {
            s.split_whitespace()
                .map(|w| w.trim_matches(|c| ".,!?…:;()[]{}‘’“”'\"".contains(c)))
                .collect::<Vec<_>>()
        });
        let spans = if a.len() == b.len() {
            vec![(0..a.len(), 0..b.len())]
        } else {
            similar::capture_diff_slices(similar::Algorithm::Patience, &a, &b)
                .into_iter()
                .filter(|o| o.tag() == similar::DiffTag::Replace)
                .map(|o| (o.old_range(), o.new_range()))
                .collect()
        };
        for (l, r) in spans {
            let (mut x, mut y) = (&a[l], &b[r]);
            while !x.is_empty() && x.first() == y.first() {
                x = &x[1..];
                y = &y[1..];
            }
            while !x.is_empty() && x.last() == y.last() {
                x = &x[..x.len() - 1];
                y = &y[..y.len() - 1];
            }
            if x.is_empty() || y.is_empty() {
                continue;
            }
            if x.len() != y.len()
                || x.len() > 1
                    && x.iter()
                        .all(|s| s.chars().all(|c| ('가'..='힣').contains(&c)))
                    && y.iter()
                        .all(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()))
            {
                all.extend(pair(&x.join(" "), &y.join(" ")));
            } else {
                all.extend(x.iter().zip(y).filter_map(|(a, b)| pair(a, b)));
            }
        }
    }
    let mut seen = HashSet::new();
    all.iter()
        .filter(|(a, b)| {
            seen.insert(a)
                && !all
                    .iter()
                    .any(|(c, d)| a == d || b == c || a == c && b != d)
        })
        .cloned()
        .collect()
}

macro_rules! re {
    ($s:literal) => {{
        static R: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*R
    }};
}
pub fn more(t: &str) -> bool {
    t.ends_with([',', '…']) ||
        re!(
            r"(?:^|\s)(?:그리고|그래서|그런데|그러니까|그러면|하지만|왜냐하면|예를 들어서?|예를 들어|일단|아니|정정|[월화수목금토일]요일|(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시|[가-힣]+(?:하고|해서|면서|는데|지만|거나|니까|으면|을|를|은|는))$"
        ).is_match(t.trim_end_matches(['.','!','?',' ']))
}
pub fn join(a: &str, b: &str) -> String {
    let prefix = if more(a) {
        a.strip_suffix('.').unwrap_or(a)
    } else {
        a
    };
    format!("{prefix} {b}")
}
pub fn restate(t: &str) -> String {
    if !t.contains("아니") && !t.contains("정정") {
        return t.to_owned();
    }
    let mut s = t.to_string();
    for re in [
        re!(
            r"\b([월화수목금토일]요일)[.,!?]?\s+(?:아니|정정)[,.]?\s+([월화수목금토일]요일)(에|로|부터|까지|은|는|이야|입니다)?\b"
        ),
        re!(
            r"\b((?:오전 |오후 )?(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시)[.,!?]?\s+(?:아니|정정)[,.]?\s+((?:오전 |오후 )?(?:[0-9]{1,2}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열) ?시)(에|로|부터|까지|은|는|이야|입니다)?\b"
        ),
    ] {
        s = re
            .replace_all(&s, |c: &Captures| {
                let meridian = ["오전 ", "오후 "]
                    .into_iter()
                    .find(|m| {
                        c[1].starts_with(m)
                            && !c[2].starts_with("오전 ")
                            && !c[2].starts_with("오후 ")
                    })
                    .unwrap_or("");
                format!(
                    "{}{}{}",
                    meridian,
                    &c[2],
                    c.get(3).map_or("", |x| x.as_str())
                )
            })
            .into_owned();
    }
    s
}
// A bare Korean noun immediately restarted with a matching case marker.
// Never discard a whole arbitrary repeated word, or cross punctuation.
fn restarted(stem: &str, next: &str) -> bool {
    let Some(particle) = next.strip_prefix(stem) else {
        return false;
    };
    if !(6..=36).contains(&stem.len())
        || !matches!(particle, "이" | "가" | "은" | "는" | "을" | "를")
        || !stem.chars().all(|c| ('가'..='힣').contains(&c))
        || matches!(
            stem,
            "정말"
                | "진짜"
                | "너무"
                | "아주"
                | "매우"
                | "많이"
                | "절대"
                | "다시"
                | "빨리"
                | "계속"
                | "하나"
                | "둘째"
                | "각각"
                | "매일"
                | "안돼"
                | "아니"
                | "하지"
                | "말고"
                | "천천히"
                | "하루"
                | "서로"
                | "모두"
                | "조금"
                | "아니요"
                | "첫째"
                | "셋째"
                | "지금"
                | "여기"
                | "거기"
                | "각자"
                | "사이"
                | "멀리"
        )
    {
        return false;
    }
    let batchim = !(stem.chars().next_back().unwrap() as u32 - '가' as u32).is_multiple_of(28);
    batchim == matches!(particle, "이" | "은" | "을")
}
pub fn polish(t: &str) -> String {
    if warning(t)
        || [
            "`", "\"", "'", "「", "」", "『", "』", "“", "”", "://", "=>", "==", "()", "{}", "‘",
            "’",
        ]
        .iter()
        .any(|s| t.contains(s))
    {
        return t.into();
    }
    let s = restate(t);
    let mut words: Vec<&str> = vec![];
    let mut it = s.split_whitespace().peekable();
    while let Some(w) = it.next() {
        if it.peek().is_some() && re!(r"^(어+|음+|으음+|으흠)[,，]?$").is_match(w) {
            continue;
        }
        let word = w.trim_end_matches([',', '.', '!', '?']);
        const REPEATABLE: &str = "이거 그거 저거 이걸 그걸 저걸 제가 저는 우리 우리가 저희가 저희는 그리고 그래서 그런데 그러면 일단 우선 이제 지금 여기 거기 이게 그게 확인하고 확인해서 부탁드려요 해주세요";
        if words.last().is_some_and(|last| {
            (last.trim_end_matches(',') == word && REPEATABLE.split_whitespace().any(|s| s == word))
                || restarted(last, word)
        }) {
            words.pop();
        }
        words.push(w);
    }
    re!(r"([가-힣]) +([,.!?])(\s|$)")
        .replace_all(&words.join(" "), "$1$2$3")
        .into_owned()
}
pub fn list(t: &str) -> String {
    ordered(t, false)
}

pub fn question_list(t: &str, bullets: Option<bool>) -> String {
    if t.is_empty() || bullets == Some(false) {
        return t.into();
    }
    let ordered = ordered(t, true);
    if ordered != t || bullets.is_none() {
        return ordered;
    }
    let mut out = String::new();
    for word in t.split_whitespace() {
        if out.is_empty() {
            out.push_str("• ");
        } else if out.ends_with(['.', '!', '?', '。', '！', '？']) {
            out.push_str("\n• ");
        } else {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn ordered(t: &str, bullets: bool) -> String {
    let items=re!(r"(?:^|\s)(첫째|둘째|셋째|넷째|다섯째|여섯째|일곱째|여덟째|아홉째|열째|(?:첫|두|세|네|다섯|여섯|일곱|여덟|아홉|열)\s*번째)(?:[.,:、]|\s|$)").captures_iter(t).collect::<Vec<_>>();
    if !(2..=10).contains(&items.len()) {
        return t.into();
    }
    let mut out = t[..items[0].get(0).unwrap().start()].trim_end().to_string();
    for (i, m) in items.iter().enumerate() {
        let from = m.get(0).unwrap().end();
        let to = items
            .get(i + 1)
            .map_or(t.len(), |n| n.get(0).unwrap().start());
        let item = t[from..to].trim();
        let key = m[1].replace(' ', "");
        if item.is_empty()
            || key
                != [
                    "첫째",
                    "둘째",
                    "셋째",
                    "넷째",
                    "다섯째",
                    "여섯째",
                    "일곱째",
                    "여덟째",
                    "아홉째",
                    "열째",
                ][i]
                && key
                    != format!(
                        "{}번째",
                        [
                            "첫", "두", "세", "네", "다섯", "여섯", "일곱", "여덟", "아홉", "열"
                        ][i]
                    )
        {
            return t.into();
        }
        if !out.is_empty() {
            out.push('\n')
        }
        if bullets {
            out.push_str("• ");
            out.push_str(item);
        } else {
            out.push_str(&format!("{}. {item}", i + 1));
        }
    }
    out
}

pub fn for_input(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut prev = false;
    let mut chars = t.chars().peekable();
    while let Some(ch) = chars.next() {
        let dot = ".。．".contains(ch);
        if !dot || prev || chars.peek().is_some_and(|c| !c.is_whitespace()) {
            out.push(ch);
        }
        prev = dot;
    }
    out.trim().into()
}
// Copy is an implicit action. Only an unambiguous single pronunciation
// replacement qualifies. Explicit candidates above are language independent.
pub fn copy_candidate(before: &str, after: &str, pair: &Pair) -> bool {
    let (a, b) = pair;
    !warning(before)
        && !warning(after)
        && re!(r"^[가-힣]{2,}(?: [가-힣]+){0,2}$").is_match(a)
        && re!(r"^[a-zA-Z][a-zA-Z0-9_+-]*(?: [a-zA-Z][a-zA-Z0-9_+-]*){0,2}$").is_match(b)
        && before.matches(a).count() == 1
        && spell(before, std::slice::from_ref(pair)) == after
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sentence_stops() {
        assert_eq!(
            for_input("버전 2.1.3. 값은 3.14. 잠깐... 그래? 좋아! 끝。"),
            "버전 2.1.3 값은 3.14 잠깐... 그래? 좋아! 끝"
        );
        assert_eq!(
            for_input("main.rs 파일을 열어.\n다음 줄．"),
            "main.rs 파일을 열어\n다음 줄"
        );
        assert_eq!(for_input("이미 정리된 문장"), "이미 정리된 문장");
    }
    #[test]
    fn contextual_spelling() {
        let pairs = rules("RC 알려줘 => 날씨 알려줘\nRC에 대한 => 날씨에 대한\n도움을 그려가지고 => DOM을 그려가지고").unwrap();
        assert_eq!(
            spell("RC 알려줘. RC에 대한 도움을 그려가지고", &pairs),
            "날씨 알려줘. 날씨에 대한 DOM을 그려가지고"
        );
        assert_eq!(spell("RC 도움을 요청해", &pairs), "RC 도움을 요청해");
    }
    #[test]
    fn languages() {
        for (a, b) in [
            ("디버킹", "디버깅"),
            ("무선디버깅", "무선 디버깅"),
            ("Web App", "WebApp"),
            ("지피UI", "GPUI"),
            ("線", "선"),
            ("C++", "C#"),
            ("δοκιμή", "test"),
            ("cafe", "café"),
        ] {
            assert_eq!(
                candidates(&format!("앞 {a}?"), &format!("앞 {b}?")),
                vec![(a.into(), b.into())]
            );
        }
        assert_eq!(
            candidates("PTS로\n도커 컴포즈로", "TTS로\nDocker Compose로"),
            vec![
                ("PTS".into(), "TTS".into()),
                ("도커 컴포즈".into(), "Docker Compose".into())
            ]
        );
        for (a, b) in [
            ("ABC", "ABC NEW"),
            ("가", ""),
            ("A B", "B A"),
            ("인원 12명", "인원 20명"),
            ("u@p.com", "u@t.com"),
            ("PTS와 PTS", "TTS와 STT"),
        ] {
            assert!(candidates(a, b).is_empty());
        }
    }
    #[test]
    fn learning_is_explicit_by_default() {
        assert!(copy_candidate(
            "도커 컴포즈로",
            "Docker Compose로",
            &("도커 컴포즈".into(), "Docker Compose".into())
        ));
        assert!(!copy_candidate(
            "무선 디버킹",
            "무선 디버깅",
            &("디버킹".into(), "디버깅".into())
        ));
        assert!(!copy_candidate("PTS", "TTS", &("PTS".into(), "TTS".into())));
    }
    #[test]
    fn particle_restarts() {
        for (source, target) in [
            (
                "선택적일 필요 없고 그냥 계속 비서 비서가 얘기하는 것처럼 얘기하면 될 것 같아요",
                "선택적일 필요 없고 그냥 계속 비서가 얘기하는 것처럼 얘기하면 될 것 같아요",
            ),
            ("회의 회의가 시작됐어요", "회의가 시작됐어요"),
            ("일정 일정은 내일", "일정은 내일"),
            ("계획 계획을 변경", "계획을 변경"),
            (
                "자료 자료를 읽고 문서 문서는 보관",
                "자료를 읽고 문서는 보관",
            ),
            ("작업 작업이 끝났다.", "작업이 끝났다."),
            ("문서 음 문서를 줘", "문서를 줘"),
        ] {
            assert_eq!(polish(source), target);
            assert_eq!(polish(target), target);
        }
        for s in [
            "정말 정말 좋아",
            "진짜 진짜가 왔어",
            "하루 하루가 소중해",
            "하지 마 하지 마",
            "아니 아니요",
            "하나 하나를",
            "12 12",
            "A2UI A2UI가",
            "비서 비서",
            "나 나는",
            "비서 비서실",
            "문서 문서가방",
            "비서. 비서가",
            "회의, 회의가",
            "계획 계획가",
            "비서 비서이",
            "비서 비서에게",
            "비서 비서가 [인식되지 않은 구간]",
            "‘비서 비서가’ 그대로",
            "메모 '오늘 비서 비서가 와요'",
            "코드 `비서 비서가`",
            "https://example.org 비서 비서가",
            "문서/문서 문서가",
        ] {
            assert_eq!(polish(s), s);
        }
    }
    #[test]
    fn words() {
        let pairs = rules("PTS => TTS\nRC 알려줘 => 날씨 알려줘").unwrap();
        assert_eq!(
            spell("PTS로 XPTS /PTS RC 알려줘 RC", &pairs),
            "TTS로 XPTS /PTS 날씨 알려줘 RC"
        );
        assert_eq!(
            polish("음, 이거 이거 회의는 월요일 아니 화요일로 잡아줘 ."),
            "이거 회의는 화요일로 잡아줘."
        );
        assert_eq!(polish("오후 세 시 아니 네 시에"), "오후 네 시에");
        assert_eq!(polish("하지 마 12 12"), "하지 마 12 12");
        assert_eq!(list("첫째 계획 둘째 실행"), "1. 계획\n2. 실행");
    }
}
