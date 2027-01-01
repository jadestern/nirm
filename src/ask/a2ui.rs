//! Bounded A2UI v0.9.1 basic catalog subset. No remote resources or agent actions.
use super::Panel;
use crate::ink::{self, Ink};
use gpui::{prelude::*, *};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const CATALOG: &str = "https://a2ui.org/specification/v0_9_1/catalogs/basic/catalog.json";
pub(super) const GUIDE: &str = r#"사용자가 체크리스트나 요약 카드를 요청하면 답변 전체를 다음 형식의 a2ui 코드 블록 하나로 작성한다. 각 줄은 독립된 JSON이다. 제목과 항목은 요청에 맞게 바꾼다. Card(child), Column(children), Row(children), Text(text), Divider, CheckBox(label, value 불리언)만 쓴다. 모든 값은 리터럴이다. 체크는 화면 내 표시용이다. 승인과 작업 실행에는 쓰지 않는다. 그 외 답변은 일반 텍스트로 쓴다.
```a2ui
{"version":"v0.9.1","createSurface":{"surfaceId":"n","catalogId":"https://a2ui.org/specification/v0_9_1/catalogs/basic/catalog.json"}}
{"version":"v0.9.1","updateComponents":{"surfaceId":"n","components":[{"id":"root","component":"Card","child":"list"},{"id":"list","component":"Column","children":["title","one","two","three"]},{"id":"title","component":"Text","variant":"h3","text":"금요일 배포 준비"},{"id":"one","component":"CheckBox","label":"로그인 오류 문구 수정","value":false},{"id":"two","component":"CheckBox","label":"모바일 줄바꿈 확인","value":false},{"id":"three","component":"CheckBox","label":"팀에 검토 요청","value":false}]}}
```"#;

pub(super) struct Surface {
    nodes: HashMap<String, Value>,
    pub raw: bool,
}

pub(super) fn pending(s: &str) -> bool {
    let s = s.trim_start();
    !s.is_empty() && ("```a2ui".starts_with(s) || s.starts_with("```a2ui"))
}

impl Surface {
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() > 32768 {
            return None;
        }
        let payload = s.trim().strip_prefix("```a2ui")?.strip_suffix("```")?;
        let mut stream = serde_json::Deserializer::from_str(payload).into_iter::<Value>();
        let first = stream.next()?.ok()?;
        let create = &first["createSurface"];
        let id = create["surfaceId"].as_str()?;
        if first.as_object()?.len() != 2
            || id.is_empty()
            || first["version"] != "v0.9.1"
            || create["catalogId"] != CATALOG
        {
            return None;
        }
        let mut nodes = HashMap::new();
        for message in stream {
            let msg = message.ok()?;
            let update = &msg["updateComponents"];
            if msg.as_object()?.len() != 2
                || msg["version"] != "v0.9.1"
                || update["surfaceId"] != id
            {
                return None;
            }
            for node in update["components"].as_array()? {
                let key = node["id"].as_str()?;
                if key.is_empty()
                    || nodes.len() >= 64
                    || nodes.insert(key.to_owned(), node.clone()).is_some()
                {
                    return None;
                }
            }
        }
        let ui = Self { nodes, raw: false };
        let mut seen = HashSet::new();
        ui.validate("root", 0, &mut seen)?;
        (seen.len() == ui.nodes.len()).then_some(ui)
    }
    fn validate(&self, id: &str, depth: usize, seen: &mut HashSet<String>) -> Option<()> {
        if depth > 8 || !seen.insert(id.to_owned()) {
            return None;
        }
        let node = self.nodes.get(id)?;
        let allowed: &[&str] = match node["component"].as_str()? {
            "Column" | "Row" => {
                let children = node["children"].as_array()?;
                if children.is_empty() {
                    return None;
                }
                for child in children {
                    self.validate(child.as_str()?, depth + 1, seen)?;
                }
                &["children"]
            }
            "Card" => {
                self.validate(node["child"].as_str()?, depth + 1, seen)?;
                &["child"]
            }
            "Text" => {
                node["text"].as_str()?;
                &["text", "variant"]
            }
            "CheckBox" => {
                node["label"].as_str()?;
                node["value"].as_bool()?;
                &["label", "value"]
            }
            "Divider" if node.get("axis").is_none_or(|v| v == "horizontal") => &["axis"],
            _ => return None,
        };
        node.as_object()?
            .keys()
            .all(|key| {
                matches!(key.as_str(), "id" | "component") || allowed.contains(&key.as_str())
            })
            .then_some(())
    }
    fn toggle(&mut self, id: &str) {
        if let Some(n) = self.nodes.get_mut(id)
            && let Some(value) = n["value"].as_bool()
        {
            n["value"] = Value::Bool(!value)
        }
    }
    pub fn view(&self, id: &str, cx: &mut Context<Panel>) -> AnyElement {
        let node = &self.nodes[id];
        let base = div().min_w_0().flex_shrink_0();
        match node["component"].as_str().unwrap() {
            "Column" | "Row" => {
                let row = node["component"] == "Row";
                let mut group = base.flex().gap(px(ink::GAP)).when(!row, |d| d.flex_col());
                for key in node["children"].as_array().unwrap() {
                    let item = self.view(key.as_str().unwrap(), cx);
                    group = group.child(div().min_w_0().when(row, |d| d.flex_1()).child(item));
                }
                group.into_any_element()
            }
            "Card" => base
                .rounded(px(12.))
                .p(px(12.))
                .bg(rgb(ink::ACTION))
                .child(self.view(node["child"].as_str().unwrap(), cx))
                .into_any_element(),
            "Divider" => base.h(px(1.)).bg(rgb(ink::EDGE)).into_any_element(),
            "CheckBox" => {
                let key = id.to_owned();
                let done = node["value"] == true;
                base.id(SharedString::from(format!("check-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .rounded(px(5.))
                    .hover(|d| d.bg(rgb(ink::EDGE)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(if done { ink::MINT } else { ink::MUTED }))
                            .when(done, |d| {
                                d.bg(rgb(ink::MINT))
                                    .text_color(rgb(ink::PANEL))
                                    .type_style(ink::LABEL)
                                    .child("✓")
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(if done { ink::MUTED } else { ink::TEXT }))
                            .child(node["label"].as_str().unwrap().to_owned()),
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if !panel.closing()
                            && let Some(surface) = panel.surface.as_mut()
                        {
                            surface.toggle(&key);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
            _ => {
                let d = match node["variant"].as_str() {
                    Some("h1" | "h2" | "h3" | "h4" | "h5") => base.type_style(ink::QUESTION),
                    Some("caption") => base.type_style(ink::LABEL).text_color(rgb(ink::MUTED)),
                    _ => base,
                };
                d.child(node["text"].as_str().unwrap().to_owned())
                    .into_any_element()
            }
        }
    }
}
#[cfg(any(test, debug_assertions))]
pub(super) fn example() -> String {
    format!("```a2ui{}", GUIDE.split_once("```a2ui").unwrap().1)
}

#[cfg(test)]
mod tests {
    use super::{CATALOG, Surface, example, pending};
    #[test]
    fn local_only() {
        let mut s = Surface::parse(&example()).unwrap();
        s.toggle("one");
        assert_eq!(s.nodes["one"]["value"], true);
        assert_eq!(
            Surface::parse(&example()).unwrap().nodes["one"]["value"],
            false
        );
    }
    #[test]
    fn reject_untrusted_or_broken() {
        let demo = example();
        for (from, to) in [
            ("CheckBox", "Button"),
            ("v0.9.1", "v0.8"),
            (CATALOG, "unknown"),
            ("\"child\":\"list\"", "\"child\":\"root\""),
            ("\"id\":\"one\"", "\"id\":\"two\""),
            ("\"value\":false", "\"value\":false,\"action\":{}"),
            ("\"id\":\"list\"", "\"id\":\"lost\""),
        ] {
            assert!(Surface::parse(&demo.replace(from, to)).is_none(), "{from}");
        }
        assert!(Surface::parse(&demo.repeat(80)).is_none());
        assert!(Surface::parse(&demo[..demo.len() - 3]).is_none());
        assert!(!pending("```rust"));
        assert!(pending("```a2ui\n{"));
    }
}
