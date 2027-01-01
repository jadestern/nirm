//! Bounded A2UI v0.9.1 basic catalog subset. No remote resources or agent actions.
use super::{Panel, inline::Inline};
use crate::ink::{self, Ink};
use gpui::{prelude::*, *};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const CATALOG: &str = "https://a2ui.org/specification/v0_9_1/catalogs/basic/catalog.json";
pub(super) const GUIDE: &str = r#"매 답변마다 질문의 의도와 앞선 대화에 맞춰 표시 형식을 직접 선택한다. 사용자가 형식을 말할 필요가 없다. 형식을 묻지 않는다.
- 짧은 질문이어도 여러 관측값이나 상태, 기준 시각, 출처 등 관련된 정보가 함께 있으면 A2UI로 구성한다. 핵심을 한눈에 보이도록 Card 안의 Column에 짧은 제목, 핵심 값, 설명, 출처 순으로 배치한다. 수치가 있다면 Row 안에 최대 3개의 Column을 놓고 각 Column에 caption 라벨과 h1 값(단위 포함)을 놓는다. 제공되지 않은 값이나 출처는 만들지 않는다. 출처는 caption에 [이름](https://...) 형식으로 쓴다.
- 일반 답변으로 먼저 확인해야 하는 승인·모호한 요청, 짧은 사실·계산·대화, 그대로 복사할 글과 코드는 일반 텍스트다. 사용자가 지정한 형식을 우선한다.
- 준비물, 장보기, 할 일처럼 하나씩 확인할 항목은 A2UI Card 안에 CheckBox를 쓴다. 체크는 로컬 표시용이며 실행·승인·저장 여부를 뜻하지 않는다.
- 두 가지 이상의 비교·추천, 여러 단계의 방법, 일정, 여러 요점의 설명은 A2UI Card 안에 짧은 제목과 Text들을 쓴다. 두 대상을 비교하면 Row 안에 각각 Column을 두고 같은 기준의 요점을 짧게 쓰고, 방법은 순서대로 번호를 붙인다. 설명에 체크박스를 쓰지 않는다.
- 이어지는 질문이 앞선 목록의 일부를 고치면 해당 조건을 반영한 전체 카드를 다시 만든다. 단순한 후속 질문은 짧게 답한다. 이전 화면의 체크 상태를 추측하지 않는다.
A2UI는 아래 예시처럼 음성 첫 줄과 메타데이터 마지막 줄 사이의 화면 본문을 하나의 a2ui 코드 블록으로 작성한다. 첫 줄은 그대로 쓰고 다음 줄은 내용에 맞춰 작성한다. 각 줄은 독립된 JSON이다. 예시 내용은 반복하지 않는다. Card(child), Column(children), Row(children), Text(text, 선택 variant h1, h3 또는 caption), Divider, CheckBox(label, value 불리언)만 쓴다. 모든 값은 리터럴이며 id는 중복 없이 root부터 각 노드를 한 번씩만 연결한다. 64개 노드 이내로 간결하게 쓰고, 필수 출처와 주의사항도 보존한다.
```a2ui
{"version":"v0.9.1","createSurface":{"surfaceId":"n","catalogId":"https://a2ui.org/specification/v0_9_1/catalogs/basic/catalog.json"}}
{"version":"v0.9.1","updateComponents":{"surfaceId":"n","components":[{"id":"root","component":"Card","child":"list"},{"id":"list","component":"Column","children":["title","one","two","three"]},{"id":"title","component":"Text","variant":"h3","text":"금요일 배포 준비"},{"id":"one","component":"CheckBox","label":"로그인 오류 문구 수정","value":false},{"id":"two","component":"CheckBox","label":"모바일 줄바꿈 확인","value":false},{"id":"three","component":"CheckBox","label":"팀에 검토 요청","value":false}]}}
```"#;

pub(super) struct Surface {
    nodes: HashMap<String, Value>,
    inline: HashMap<String, Inline>,
    changed: Option<(String, Instant)>,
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
        let mut ui = Self {
            nodes,
            inline: HashMap::new(),
            changed: None,
            raw: false,
        };
        let mut seen = HashSet::new();
        ui.validate("root", 0, &mut seen)?;
        if seen.len() != ui.nodes.len() {
            return None;
        }
        for (id, node) in &ui.nodes {
            if let Some(text) = node["text"].as_str()
                && let Some(span) = Inline::parse(text)
            {
                ui.inline.insert(id.clone(), span);
            }
        }
        Some(ui)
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
    pub fn preferred_width(&self) -> f32 {
        if self.raw {
            return 760.;
        }
        let columns = self
            .nodes
            .values()
            .filter(|n| n["component"] == "Row")
            .filter_map(|n| n["children"].as_array())
            .map(Vec::len)
            .max()
            .unwrap_or(1);
        if columns >= 2 {
            840.
        } else if self.nodes.len() > 10 {
            704.
        } else {
            ink::WIDTH
        }
    }
    pub fn animating(&self, now: Instant) -> bool {
        self.changed
            .as_ref()
            .is_some_and(|(_, at)| now.saturating_duration_since(*at).as_secs_f32() < 0.46)
    }
    fn toggle(&mut self, id: &str) {
        if let Some(n) = self.nodes.get_mut(id)
            && let Some(value) = n["value"].as_bool()
        {
            self.changed = Some((id.into(), Instant::now()));
            n["value"] = Value::Bool(!value)
        }
    }
    pub fn view(&self, id: &str, age: f32, cx: &mut Context<Panel>) -> AnyElement {
        let node = &self.nodes[id];
        let base = div().min_w_0().flex_shrink_0();
        match node["component"].as_str().unwrap() {
            "Column" | "Row" => {
                let row =
                    node["component"] == "Row" && node["children"].as_array().unwrap().len() <= 3;
                let mut group = base.flex().gap(px(ink::GAP)).when(!row, |d| d.flex_col());
                for (index, key) in node["children"].as_array().unwrap().iter().enumerate() {
                    let at = age - (index.min(6) as f32) * 0.038;
                    let item = self.view(key.as_str().unwrap(), age, cx);
                    group = group.child(super::motion::reveal(
                        div()
                            .min_w_0()
                            .when(row, |d| {
                                d.flex_1()
                                    .bg(rgb(ink::PANEL))
                                    .rounded(px(9.))
                                    .px(px(10.))
                                    .py(px(7.))
                            })
                            .child(item),
                        at,
                    ));
                }
                group.into_any_element()
            }
            "Card" => base
                .rounded(px(12.))
                .p(px(12.))
                .bg(rgb(ink::ACTION))
                .child(self.view(node["child"].as_str().unwrap(), age, cx))
                .into_any_element(),
            "Divider" => base.h(px(1.)).bg(rgb(ink::EDGE)).into_any_element(),
            "CheckBox" => {
                let key = id.to_owned();
                let done = node["value"] == true;
                let pulse = self
                    .changed
                    .as_ref()
                    .filter(|(key, _)| key == id)
                    .map_or(1., |(_, at)| {
                        ink::sample(crate::curves::BLOOM, at.elapsed().as_secs_f32())
                    });
                let box_size = 14. + 4. * pulse;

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
                            .size(px(box_size))
                            .mx(px((18. - box_size) * 0.5))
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
                            if panel.reduced {
                                surface.changed = None;
                            }
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
            _ => {
                let d = match node["variant"].as_str() {
                    Some("h1") => base.type_style(ink::VALUE).text_color(rgb(ink::MINT)),
                    Some("h2" | "h3" | "h4" | "h5") => base.type_style(ink::QUESTION),
                    Some("caption") => base.type_style(ink::LABEL).text_color(rgb(ink::MUTED)),
                    _ => base,
                };
                if let Some(span) = self.inline.get(id) {
                    return d.child(span.view(id)).into_any_element();
                }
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
    fn values_and_sources_share_one_tree() {
        let header = example().lines().take(2).collect::<Vec<_>>().join("\n");
        let update = serde_json::json!({"version":"v0.9.1","updateComponents":{"surfaceId":"n","components":[
            {"id":"root","component":"Card","child":"body"},
            {"id":"body","component":"Column","children":["comparison","source"]},
            {"id":"comparison","component":"Row","children":["a","b"]},
            {"id":"a","component":"Text","text":"23%","variant":"h1"},
            {"id":"b","component":"Text","text":"19%","variant":"h1"},
            {"id":"source","component":"Text","text":"[자료](https://example.org/page)","variant":"caption"}
        ]}});
        let ui = Surface::parse(&format!("{header}\n{update}\n```")).unwrap();
        assert_eq!(ui.inline.len(), 1);
        assert!(ui.inline.contains_key("source"));
        assert_eq!(ui.nodes["a"]["text"], "23%");
        assert!(Surface::parse("그럼 210분입니다.").is_none());
    }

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
