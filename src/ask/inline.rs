//! Inline presentation for completed answers only. Never fetch linked content.
use crate::ink;
use gpui::{prelude::*, *};
use markdown::mdast::Node;
use std::ops::Range;

#[derive(Default)]
pub(super) struct Inline {
    text: String,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}
impl Inline {
    pub fn parse(source: &str) -> Option<Self> {
        if source.len() > 32768 || !(source.contains("](") || source.contains("**")) {
            return None;
        }
        let root = markdown::to_mdast(source, &Default::default()).ok()?;
        let mut parsed = Self::default();
        let mut cursor = 0;
        let mut stack = vec![&root];
        while let Some(node) = stack.pop() {
            let (label, link) = match node {
                Node::Link(link) => {
                    let Ok(url) = url::Url::parse(&link.url) else {
                        continue;
                    };
                    if !matches!(url.scheme(), "http" | "https")
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        continue;
                    }
                    let host = url.host_str()?;
                    let title = node.to_string();
                    (
                        format!("{} · {} ↗", title.trim(), host),
                        Some(url.to_string()),
                    )
                }
                Node::Strong(strong)
                    if strong.children.iter().all(|c| matches!(c, Node::Text(_))) =>
                {
                    (node.to_string(), None)
                }
                _ => {
                    if let Some(children) = node.children() {
                        stack.extend(children.iter().rev());
                    }
                    continue;
                }
            };
            let pos = node.position()?;
            parsed.text.push_str(source.get(cursor..pos.start.offset)?);
            cursor = pos.end.offset;
            let start = parsed.text.len();
            parsed.text.push_str(&label);
            let range = start..parsed.text.len();
            parsed.runs.push((
                range.clone(),
                HighlightStyle {
                    color: link.as_ref().map(|_| rgb(ink::MINT).into()),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
            if let Some(target) = link {
                parsed.links.push((range, target))
            }
        }
        parsed.text.push_str(source.get(cursor..)?);
        (!parsed.runs.is_empty()).then_some(parsed)
    }
    pub fn view(&self, id: &str) -> AnyElement {
        let styled = StyledText::new(self.text.clone()).with_highlights(self.runs.clone());
        if self.links.is_empty() {
            return styled.into_any_element();
        }
        let (ranges, urls): (Vec<_>, Vec<_>) = self.links.iter().cloned().unzip();
        InteractiveText::new(SharedString::from(format!("answer-link-{id}")), styled)
            .on_click(ranges, move |i, _, cx| cx.open_url(&urls[i]))
            .into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::Inline;
    #[test]
    fn links_keep_utf8_and_destination() {
        let text = Inline::parse(
            "**측정** [출처](https://example.org/a_(b)) 오후 4시 [둘](https://example.net)",
        )
        .unwrap();
        assert_eq!(
            text.text,
            "측정 출처 · example.org ↗ 오후 4시 둘 · example.net ↗"
        );
        assert_eq!(text.links[0].1, "https://example.org/a_(b)");
        assert_eq!(&text.text[text.links[1].0.clone()], "둘 · example.net ↗");
    }
    #[test]
    fn non_web_and_code_are_inert() {
        for s in [
            "[x](file:///tmp/x)",
            "[x](javascript:alert(1))",
            "[x](https://user@example.org)",
            "\u{60}[x](https://example.org)\u{60}",
            "![x](https://example.org/x.png)",
        ] {
            assert!(Inline::parse(s).is_none());
        }
    }
}
