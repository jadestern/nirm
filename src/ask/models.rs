use serde_json::Value;
use std::sync::LazyLock;

static POLICY: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../models.json")).unwrap());

fn tier(task: &str, question: &str) -> &'static str {
    let limit = POLICY["limits"][task].as_u64().unwrap_or_default() as usize;
    let lower = question.to_lowercase();
    if limit == 0
        || question.chars().count() > limit
        || POLICY["complex"]
            .as_array()
            .unwrap()
            .iter()
            .any(|word| lower.contains(word.as_str().unwrap()))
    {
        "large"
    } else {
        "small"
    }
}

pub(super) fn select(task: &str, question: &str) -> (String, &'static str) {
    let size = tier(task, question);
    for (key, reason) in [
        ("NIRM_CODEX_MODEL".to_owned(), "override"),
        (format!("NIRM_CODEX_{}_MODEL", size.to_uppercase()), size),
    ] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            return (value.trim().to_owned(), reason);
        }
    }
    (POLICY[size].as_str().unwrap().to_owned(), size)
}

#[test]
fn routes_by_workload() {
    assert_eq!(tier("chat", "오늘 몇 일이야?"), "small");
    assert_eq!(tier("chat", "두 계획 비교해 줘"), "large");
    assert_eq!(tier("screen", "확인"), "large");
    assert_eq!(tier("chat", &"가".repeat(91)), "large");
    assert_eq!(tier("unknown", ""), "large");
}
