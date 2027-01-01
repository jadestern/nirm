//! Local-only user notes. Never expose values to the assistant or its history.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[derive(Default)]
pub(super) struct Garden {
    suggested: Option<(String, Instant)>,
}
fn root() -> PathBuf {
    std::env::var_os("NIRM_GARDEN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../my-garden"))
}
fn update(root: &Path, op: &str, body: &str) -> Result<String> {
    let base = root.join("니름");
    let file = base.join("memory.json");
    ensure!(
        !root.is_symlink()
            && !base.is_symlink()
            && !file.is_symlink()
            && root.join("AGENTS.md").is_file()
            && base.join("AGENTS.md").is_file()
            && base.join("README.md").is_file(),
        "garden unavailable"
    );
    let path = file.to_str().context("path")?;
    let raw = crate::text::read(path)?;
    let mut db: Value = if raw.is_empty() {
        json!({"version":1,"items":{}})
    } else {
        serde_json::from_str(&raw)?
    };
    ensure!(db["version"] == 1, "format");
    let items = db["items"].as_object_mut().context("items")?;
    let body = body.trim().trim_end_matches(['.', '!', '?']);
    if op == "read" {
        let val = items.get(body).or_else(|| {
            items.values().find(|v| {
                v["aliases"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|alias| alias == body))
            })
        });
        return Ok(val
            .and_then(|v| v["value"].as_str())
            .unwrap_or("저장한 기억이 없습니다.")
            .into());
    }
    let msg = if op == "delete" {
        if items.remove(body).is_none() {
            return Ok("일치하는 제목이 없습니다.".into());
        }
        "기억을 삭제했습니다."
    } else {
        let Some((key, value)) = body.split_once(' ') else {
            return Ok("기억해 줘 뒤에 주제와 내용을 말해 주세요.".into());
        };
        ensure!(
            !key.is_empty()
                && !value.trim().is_empty()
                && key.chars().count() <= 40
                && value.chars().count() <= 500
                && !body.chars().any(char::is_control),
            "bad note"
        );
        let item = items
            .entry(key)
            .or_insert_with(|| json!({"aliases":[],"scope":"local"}));
        ensure!(item["scope"] == "local", "scope");
        item["value"] = json!(value.trim());
        item["source"] = json!(op);
        item["updated"] = json!(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
        "로컬 기억에 저장했습니다."
    };
    crate::text::save(path, &raw, &serde_json::to_string_pretty(&db)?)?;
    Ok(msg.into())
}
impl Garden {
    pub fn command(&mut self, q: &str) -> Option<String> {
        let q = q.trim().trim_end_matches(['.', '!', '?']);
        let previous = self.suggested.take();
        let result = if q == "기억 저장 승인" {
            let Some((s, t)) = previous.filter(|x| x.1.elapsed() < Duration::from_secs(60)) else {
                return Some("대기 중인 제안이 없습니다.".into());
            };
            let _ = t;
            update(&root(), "approved", &s)
        } else {
            let (op, body) = [
                ("기억해 줘 ", "explicit"),
                ("기억해줘 ", "explicit"),
                ("기억 확인 ", "read"),
                ("잊어줘 ", "delete"),
                ("잊어 줘 ", "delete"),
            ]
            .iter()
            .find_map(|(prefix, op)| q.strip_prefix(prefix).map(|body| (*op, body)))?;
            if [
                "저장하지",
                "기억하지",
                "비밀번호",
                "암호",
                "인증번호",
                "API 키",
            ]
            .iter()
            .any(|s| body.contains(s))
            {
                return Some("저장하지 않았습니다.".into());
            }
            update(&root(), op, body)
        };
        Some(result.unwrap_or_else(|_| "개인 기억 파일을 확인해 주세요.".into()))
    }
    pub fn offer(&mut self, note: &str) -> Option<String> {
        if !note.contains(' ')
            || note.chars().count() > 160
            || note.chars().any(char::is_control)
            || [
                "비밀번호",
                "저장하지",
                "기억하지",
                "인증번호",
                "암호",
                "API 키",
            ]
            .iter()
            .any(|w| note.contains(w))
        {
            return None;
        }
        self.suggested = Some((note.into(), Instant::now()));
        Some(format!(
            "기억 제안 · {note} · 원하면 ‘기억 저장 승인’이라고 말하세요."
        ))
    }
}
#[test]
fn local_only() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    std::fs::create_dir(root.join("니름")).unwrap();
    for file in ["AGENTS.md", "니름/AGENTS.md", "니름/README.md"] {
        std::fs::write(root.join(file), "test").unwrap();
    }
    let mut g = Garden::default();
    g.offer("색상 민트");
    assert!(!root.join("니름/memory.json").exists());
    update(root, "explicit", "색상 민트").unwrap();
    update(root, "approved", "색상 파랑").unwrap();
    assert_eq!(update(root, "read", "색상").unwrap(), "파랑");
    update(root, "delete", "색상").unwrap();
    assert!(update(root, "read", "색상").unwrap().contains("없습니다"));
    assert!(g.offer("비밀번호 하하").is_none());
    assert!(
        g.command("기억해 줘 라고 쓰지 말고 저장하지 마")
            .unwrap()
            .contains("않았습니다")
    );
}
