//! Pure final-text transforms. Never parse partial captions or inject key events.
use crate::text;

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Options {
    pub raw: bool,
    pub periods: bool,
    pub breaks: bool,
}

#[derive(Clone, Copy)]
pub enum Style {
    Number,
    Bullet,
    Check,
}

impl Style {
    fn push(self, out: &mut String, index: usize, item: &str) {
        if !out.is_empty() {
            out.push('\n');
        }
        match self {
            Self::Number => out.push_str(&format!("{index}. ")),
            Self::Bullet => out.push_str("- "),
            Self::Check => out.push_str("- [ ] "),
        }
        out.push_str(item);
    }
}

fn token(s: &str) -> &str {
    s.trim_end_matches([',', '.', ':', '，', '。', '、'])
}

fn protected(s: &str) -> bool {
    text::warning(s)
        || s.contains([
            '\n', '`', '"', '“', '”', '‘', '’', '\'', '「', '」', '/', '\\', '{', '}',
        ])
        || ["=>", "==", "()"].iter().any(|p| s.contains(p))
}

// Require complete, non-nested lists. Any malformed delimiter cancels the whole edit.
fn explicit(s: &str) -> Option<String> {
    let words: Vec<_> = s.split_whitespace().collect();
    let mut out = String::new();
    let mut at = 0;
    let mut active = None;
    let mut count = 0;
    let mut i = 0;
    while i < words.len() {
        let a = token(words[i]);
        let b = words.get(i + 1).map_or("", |w| token(w));
        let c = words.get(i + 2).map_or("", |w| token(w));
        let start = match (a, b, c) {
            ("불렛" | "불릿" | "글머리표", "목록", "시작") => Some((Style::Bullet, 3)),
            ("번호", "목록", "시작") => Some((Style::Number, 3)),
            ("체크리스트", "시작", _) => Some((Style::Check, 2)),
            ("체크", "리스트", "시작") => Some((Style::Check, 3)),
            _ => None,
        };
        if let Some((style, len)) = start {
            if active.is_some() {
                return None;
            }
            if i > at {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&words[at..i].join(" "));
            }
            active = Some(style);
            count = 0;
            i += len;
            at = i;
        } else if matches!((a, b), ("다음", "항목") | ("목록", "끝")) {
            let style = active?;
            if at == i || words[at..i].iter().all(|w| token(w).is_empty()) {
                return None;
            }
            count += 1;
            style.push(&mut out, count, &words[at..i].join(" "));
            if a == "목록" {
                active = None;
            }
            i += 2;
            at = i;
        } else {
            i += 1;
        }
    }
    if active.is_some() || out.is_empty() {
        return None;
    }
    if at < words.len() {
        out.push('\n');
        out.push_str(&words[at..].join(" "));
    }
    Some(out)
}

fn breaks(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = s.split_whitespace().peekable();
    let mut pending = false;
    while let Some(w) = it.next() {
        let n = match (token(w), it.peek().map(|w| token(w))) {
            ("줄바꿈", _) => 1,
            ("줄", Some("바꿈")) => {
                it.next();
                1
            }
            ("새", Some("문단")) => {
                it.next();
                2
            }
            _ => {
                if pending
                    && matches!(
                        token(w),
                        "기능"
                            | "설정"
                            | "버튼"
                            | "문자"
                            | "명령"
                            | "명령어"
                            | "처리"
                            | "예시"
                            | "방법"
                            | "테스트"
                    )
                {
                    return None;
                }
                if !pending && !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(w);
                pending = false;
                continue;
            }
        };
        if pending || out.is_empty() {
            return None;
        }
        out.push_str(if n == 1 { "\n" } else { "\n\n" });
        pending = true;
    }
    (!pending && out.contains('\n')).then_some(out)
}

impl Options {
    pub fn format(self, s: &str) -> Option<String> {
        if self.raw {
            return None;
        }
        // Every supported ordinal ends in 째, every explicit list ends with 끝.
        let ordered = s.contains('째')
            && s.contains('첫')
            && (s.contains("둘째") || s.contains("번째") && s.contains('두'));
        let list = s.contains('끝') && s.contains("시작") && s.contains("목록");
        let line = self.breaks && (s.contains("바꿈") || s.contains("문단"));
        if !(ordered || list || line)
            || protected(s)
            || (!list
                && (s.contains("목록 시작") || s.contains("리스트 시작") || s.contains("목록 끝")))
        {
            return None;
        }
        if list {
            return explicit(s);
        }
        if line && let Some(output) = breaks(s) {
            return Some(output);
        }
        if !ordered {
            return None;
        }
        // Avoid birth order, ordinary ordinal references and incomplete sequences.
        let i = s.find('첫')?;
        let heading = token(s[..i].trim_end());
        if !heading.is_empty()
            && ![
                "할 일",
                "할 일은",
                "해줘",
                "해주세요",
                "입니다",
                "목록",
                "사항",
                "순서",
                "가지",
                "가지야",
                "가지입니다",
                "작업",
                ":",
                "다음과 같습니다",
                "내용",
            ]
            .iter()
            .any(|p| heading.ends_with(p))
        {
            return None;
        }
        if s.contains("열한 번째")
            || s.contains("열한번째")
            || s.split_whitespace().any(|v| {
                matches!(
                    token(v),
                    "아이"
                        | "아들"
                        | "딸"
                        | "자녀"
                        | "동생"
                        | "생일"
                        | "주"
                        | "날"
                        | "열한째"
                        | "누나"
                        | "형"
                        | "언니"
                )
            })
        {
            return None;
        }
        if s.contains("에서 두 번째")
            || s.contains("에서 두번째")
            || s.ends_with("비교해")
            || s.ends_with("비교해줘")
        {
            return None;
        }
        let out = text::list(s);
        if out == s {
            return None;
        }
        // An unmatched marker (empty item, suffix or skipped ordinal) means
        // the recognizer did not give us a complete sequence.
        let count = out.lines().count() - usize::from(!s[..i].trim().is_empty());
        if count != s.matches('째').count() {
            return None;
        }
        Some(out)
    }
}

fn unmark(item: &str, expected: usize) -> Option<&str> {
    item.strip_prefix("- [ ] ")
        .or_else(|| item.strip_prefix("- "))
        .or_else(|| item.strip_prefix("• "))
        .or_else(|| {
            let (number, body) = item.split_once(". ")?;
            (number == expected.to_string()).then_some(body)
        })
}

// Preserve prose around a recognized block. For plain text, style each nonempty line.
pub fn restyle(s: &str, style: Style) -> String {
    if text::warning(s) {
        return s.into();
    }
    let parsed = Options::default().format(s);
    let source = parsed.as_deref().unwrap_or(s);
    let marked = source.lines().any(|l| unmark(l.trim(), 1).is_some());
    let mut out = String::new();
    let mut n = 0;
    for line in source.lines() {
        let item = line.trim();
        if marked && unmark(item, n + 1).is_none() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
            n = 0;
        } else if !item.is_empty() {
            n += 1;
            style.push(&mut out, n, unmark(item, n).unwrap_or(item));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_markers_and_boundaries() {
        for (spoken, expected) in [
            ("첫째 계획 둘째 실행", "1. 계획\n2. 실행"),
            (
                "할 일 첫 번째, 로그 확인 두번째 테스트 실행",
                "할 일\n1. 로그 확인\n2. 테스트 실행",
            ),
            (
                "다음 세 가지 작업을 해줘 첫 번째 로그인 두 번째 모바일 세 번째 테스트",
                "다음 세 가지 작업을 해줘\n1. 로그인\n2. 모바일\n3. 테스트",
            ),
            ("첫째 2.1.3 둘째 3.14% 셋째 ✅", "1. 2.1.3\n2. 3.14%\n3. ✅"),
            (
                "첫째 가 둘째 나 셋째 다 넷째 라 다섯째 마 여섯째 바 일곱째 사 여덟째 아 아홉째 자 열째 차",
                "1. 가\n2. 나\n3. 다\n4. 라\n5. 마\n6. 바\n7. 사\n8. 아\n9. 자\n10. 차",
            ),
        ] {
            assert_eq!(
                Options::default().format(spoken).as_deref(),
                Some(expected),
                "{spoken}"
            );
        }
    }
    #[test]
    fn explicit_lists_and_suffixes() {
        for (spoken, expected) in [
            (
                "불렛 목록 시작 로그인 수정 다음 항목 회원가입 목록 끝",
                "- 로그인 수정\n- 회원가입",
            ),
            (
                "오늘 할 일 불릿 목록 시작. 가 다음 항목, 나 목록 끝. 이상입니다",
                "오늘 할 일\n- 가\n- 나\n이상입니다",
            ),
            ("번호 목록 시작 A 다음 항목 B 목록 끝", "1. A\n2. B"),
            ("체크 리스트 시작 배포 목록 끝", "- [ ] 배포"),
            (
                "체크리스트 시작 가 다음 항목 나 목록 끝 번호 목록 시작 다 목록 끝",
                "- [ ] 가\n- [ ] 나\n1. 다",
            ),
        ] {
            let options = Options::default();
            assert_eq!(
                options.format(spoken).as_deref(),
                Some(expected),
                "{spoken}"
            );
            assert_eq!(options.format(expected), None);
        }
    }
    #[test]
    fn ordinary_text_and_broken_commands_are_not_partially_rewritten() {
        for s in [
            "",
            "오늘 날씨 어때?",
            "첫째 아이 둘째 아이",
            "첫째 아들 둘째 딸",
            "첫째는 서울 둘째는 대전",
            "첫째 월요일",
            "둘째 로그 셋째 배포",
            "첫째 A 셋째 C",
            "첫째 A 둘째 B 둘째 C",
            "첫째 둘째 B 셋째 C",
            "첫째 A 둘째",
            "첫째 A 둘째 B 셋째는 C",
            "첫째 날 둘째 날",
            "그림에서 첫 번째 항목과 두 번째 항목을 비교해",
            "첫 번째 화면에서 두 번째 화면으로 이동",
            "첫째 A 둘째 B [24초 경계 확인]",
            "첫째 A 둘째 B [인식되지 않은 구간]",
            "첫째 https://example.org 둘째 배포",
            "첫째 `git` 둘째 배포",
            "“첫째 A 둘째 B”",
            "첫째 src/app.rs 둘째 배포",
            "첫째 A\n둘째 B",
            "불렛 목록 시작 A 다음 항목 B",
            "번호 목록 시작 목록 끝",
            "불렛 목록 시작 다음 항목 B 목록 끝",
            "번호 목록 시작 A 다음 항목 목록 끝",
            "체크리스트 시작 A 다음 항목 다음 항목 B 목록 끝",
            "불렛 목록 시작 A 번호 목록 시작 B 목록 끝 목록 끝",
            "번호 목록 시작 A 목록 끝 목록 끝",
            "다음 항목 A 불렛 목록 시작 B 목록 끝",
            "번호 목록 시작 A 목록 끝 불렛 목록 시작 B",
            "목록 끝이라고 말해",
            "다음 항목을 확인해줘",
            "내용 줄바꿈 다음",
            "서론 새 문단 결론",
            "줄바꿈이 잘 돼?",
            "첫째 A 둘째 B 열한 번째 C",
        ] {
            assert_eq!(Options::default().format(s), None, "{s}");
        }
    }
    #[test]
    fn guarded_breaks() {
        let mut options = Options {
            breaks: true,
            ..Default::default()
        };
        for s in [
            "줄바꿈",
            "줄바꿈 시작",
            "여기 줄바꿈",
            "처음 새 문단 줄바꿈 끝",
            "여기 줄바꿈 기능 확인",
            "이 줄바꿈이 맞아?",
            "새 문단 설정",
            "여기서 새 문단을 만들어",
            "이건 ‘줄바꿈’ 맞아",
        ] {
            assert_eq!(options.format(s), None, "{s}");
        }
        assert_eq!(
            options
                .format("안녕 줄 바꿈 여기 줄바꿈 다음 새 문단 끝")
                .unwrap(),
            "안녕\n여기\n다음\n\n끝"
        );
        options.raw = true;
        for s in [
            "안녕 줄바꿈 다음",
            "첫째 A 둘째 B",
            "불렛 목록 시작 A 목록 끝",
        ] {
            assert_eq!(options.format(s), None);
        }
    }
    #[test]
    fn manual_styles() {
        let s = "1. 가\n2. 나";
        assert_eq!(
            restyle("할 일 첫째 사과 둘째 결과 확인", Style::Bullet),
            "할 일\n- 사과\n- 결과 확인"
        );
        let b = restyle(s, Style::Bullet);
        assert_eq!(b, "- 가\n- 나");
        assert_eq!(restyle(&b, Style::Number), s);
        assert_eq!(restyle("가\n나", Style::Check), "- [ ] 가\n- [ ] 나");
        assert_eq!(
            restyle("2026. 회고\n3.14", Style::Bullet),
            "- 2026. 회고\n- 3.14"
        );
        let warning = "가\n[24초 경계 확인]";
        assert_eq!(restyle(warning, Style::Bullet), warning);
    }
}
