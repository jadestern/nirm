//! Observations live and expire with the corresponding history row.
use crate::text::{self, Pair};
use std::{cell::RefCell, collections::HashSet, rc::Rc};

#[derive(Clone, Default)]
pub struct Line(Rc<RefCell<Vec<Hit>>>);

#[derive(Clone)]
struct Hit {
    pair: Pair,
    context: Option<Pair>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub pair: Pair,
    pub count: usize,
    pub context: Option<Pair>,
}

// Only count replacements that reproduce the edit at the same location.
// Take at most one unchanged neighboring word into a scoped rule.
fn hits(before: &str, after: &str) -> Vec<Hit> {
    let words = |s: &str| {
        s.split_whitespace()
            .map(|s| {
                s.trim_matches(|c| ".,!?…:;()[]{}‘’“”'\"".contains(c))
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (words(before), words(after));
    let mut result = vec![];
    for pair in text::candidates(before, after) {
        let n = pair.0.split_whitespace().count();
        let m = pair.1.split_whitespace().count();
        let mut offset = 0isize;
        for (i, span) in a.windows(n).enumerate() {
            let Some(j) = i.checked_add_signed(offset) else {
                continue;
            };
            let Some(next) = b.get(j..j + m) else {
                continue;
            };
            let old = span.join(" ");
            let new = next.join(" ");
            if old == new || text::spell(&old, std::slice::from_ref(&pair)) != new {
                continue;
            }
            let context = [
                (Some(i + n), Some(j + m), true),
                (i.checked_sub(1), j.checked_sub(1), false),
            ]
            .into_iter()
            .find_map(|(x, y, right)| {
                let near = a.get(x?)?;
                if near != b.get(y?)?
                    || near.chars().count() > 20
                    || !near.chars().all(char::is_alphabetic)
                    || near.is_empty()
                {
                    return None;
                }
                let join = |s: &str| {
                    if right {
                        format!("{s} {near}")
                    } else {
                        format!("{near} {s}")
                    }
                };
                Some((join(&old), join(&new)))
            });
            result.push(Hit {
                pair: pair.clone(),
                context,
            });
            offset += m as isize;
            offset -= n as isize;
        }
    }
    result
}

#[derive(Default)]
pub struct Learning {
    lines: Vec<Line>,
    pending: Vec<Vec<Hit>>,
    pub suggestions: Vec<Suggestion>,
}
impl Learning {
    pub fn new(lines: Vec<Line>) -> Self {
        Self {
            lines,
            ..Default::default()
        }
    }

    pub fn update(&mut self, old: &str, new: &str, rules: &[Pair], ignore: &HashSet<Pair>) {
        self.pending.clear();
        self.suggestions.clear();
        if self.lines.is_empty()
            || old.chars().count().max(new.chars().count()) > 8192
            || old.lines().count() != self.lines.len()
            || new.lines().count() != self.lines.len()
        {
            return;
        }
        for ((a, b), line) in old.lines().zip(new.lines()).zip(&self.lines) {
            let mut found = if a == b {
                line.0.borrow().clone()
            } else {
                hits(a, b)
            };
            found.retain(|h| {
                !ignore.contains(&h.pair)
                    && !rules.iter().any(|(src, _)| {
                        src == &h.pair.0
                            || src == &h.pair.1
                            || h.context.as_ref().is_some_and(|c| src == &c.0)
                    })
            });
            self.pending.push(found);
        }
        let all: Vec<_> = self.pending.iter().flatten().collect();
        let mut seen = HashSet::new();
        for h in &all {
            let (src, dst) = &h.pair;
            if !seen.insert(src)
                || all.iter().any(|other| {
                    let (a, b) = &other.pair;
                    (a == src && b != dst) || a == dst || b == src
                })
            {
                continue;
            }
            let matches = all.iter().filter(|x| x.pair == h.pair).collect::<Vec<_>>();
            if matches.len() < 2 {
                continue;
            }
            // Never generalize a context from two unrelated uses.
            let context = h
                .context
                .clone()
                .filter(|c| matches.iter().all(|x| x.context.as_ref() == Some(c)));
            self.suggestions.push(Suggestion {
                pair: h.pair.clone(),
                count: matches.len(),
                context,
            });
        }
    }

    // Copy confirms the edits for this review. Reopening the same line does not add a vote.
    pub fn remember(&self) {
        for (line, pending) in self.lines.iter().zip(&self.pending) {
            line.0.replace(pending.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_rows_and_repeated_positions() {
        let mut l = Learning::new(vec![Line::default(), Line::default()]);
        let original = "도움을 그려가지고 보여줘\n도움을 그려가지고 설명해";
        let one = original.replacen("도움", "DOM", 1);
        for _ in 0..3 {
            l.update(original, &one, &[], &HashSet::new());
            l.remember();
            assert!(l.suggestions.is_empty());
        }
        l.update(
            original,
            "도움을 그려가지고 보여줘\nDOM을 그려가지고 설명해",
            &[],
            &HashSet::new(),
        );
        assert_eq!(l.suggestions[0].count, 2);
        let ctx = l.suggestions[0].context.clone().unwrap();
        assert_eq!(ctx, ("도움을 그려가지고".into(), "DOM을 그려가지고".into()));
        assert_eq!(
            text::spell("도움을 요청해 도움을 그려가지고", &[ctx]),
            "도움을 요청해 DOM을 그려가지고"
        );
        let mut l = Learning::new(vec![Line::default()]);
        l.update("디버킹 및 디버킹", "디버깅 및 디버깅", &[], &HashSet::new());
        assert_eq!(l.suggestions[0].count, 2);
    }
    #[test]
    fn repeated_phrases() {
        for (a, b) in [
            ("도커 컴포즈로 실행", "Docker Compose로 실행"),
            ("무선 디버깅 켜기", "무선디버깅 켜기"),
        ] {
            let mut l = Learning::new(vec![Line::default(), Line::default()]);
            l.update(
                &format!("{a}\n{a}"),
                &format!("{b}\n{b}"),
                &[],
                &HashSet::new(),
            );
            assert_eq!(l.suggestions[0].count, 2);
            assert!(l.suggestions[0].context.is_some());
        }
    }
    #[test]
    fn guard_ambiguous_ignored_reflow_and_already_registered() {
        let mut l = Learning::new(vec![Line::default(); 3]);
        let o = "무선디버깅\n무선디버깅\n무선디버깅";
        let ok = o.replace("무선디버깅", "무선 디버깅");
        l.update(o, &ok, &[], &HashSet::new());
        assert_eq!(l.suggestions[0].count, 3);
        let p = l.suggestions[0].pair.clone();
        l.update(o, &ok, &[], &HashSet::from([p.clone()]));
        assert!(l.suggestions.is_empty());
        l.update(o, &ok, &[p], &HashSet::new());
        assert!(l.suggestions.is_empty());
        for bad in [
            "무선 디버깅\n무선 디버깅\n다른말",
            "무선 디버깅\n무선 디버깅",
        ] {
            l.update(o, bad, &[], &HashSet::new());
            assert!(l.suggestions.is_empty());
        }
    }
}
