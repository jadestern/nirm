// Zone codes from https://www.weather.go.kr/w/rest/zone/dong.do (WIDE, CITY, Geumcheon DONG).
use regex::Regex;
use std::{process::Command, sync::Mutex, time::Instant};

pub(super) fn intent(q: &str) -> bool {
    q.chars().count() <= 60
        && ["날씨", "기온", "강수확률", "비 와", "비와", "우산", "몇 도"]
            .iter()
            .any(|s| q.contains(s))
        && ![
            "API", "코드", "검색", "바꿔", "구현", "예문", "라고", "취소", "말고", "어제",
        ]
        .iter()
        .any(|s| q.contains(s))
}

fn zone(q: &str) -> Option<(String, &'static str)> {
    let words: Vec<_> = q.split(|c: char| !c.is_alphanumeric()).collect();
    let mut hits = Vec::new();
    for line in include_str!("weather_zones.tsv").lines() {
        let mut fields = line.split('\t');
        let region = fields.next()?;
        let name = fields.next()?;
        let code = fields.next()?;
        let alias = if region == name
            && (name.ends_with("광역시") || name == "서울특별시" || name == "세종특별자치시")
        {
            &name[..6]
        } else {
            name
        };
        if words.iter().any(|w| {
            w.strip_prefix(alias).is_some_and(|s| {
                [
                    "", "은", "는", "의", "에", "에서", "도", "이요", "요", "날씨",
                ]
                .contains(&s)
            }) || *w == name
        }) {
            hits.push((region, name, code));
        }
    }
    let parents: Vec<_> = hits
        .iter()
        .filter(|(r, n, _)| r == n)
        .map(|h| h.0)
        .collect();
    if let [parent] = parents.as_slice()
        && hits.iter().any(|(r, n, _)| r != n && r == parent)
    {
        hits.retain(|(r, _, _)| r == parent || (*parent == "서울특별시" && *r == "금천구"));
    }
    if hits.iter().any(|(r, n, _)| r != n) {
        hits.retain(|(r, n, _)| r != n);
    }
    if hits.iter().any(|(r, _, _)| *r == "금천구") {
        hits.retain(|(_, n, _)| *n != "금천구");
    }
    match hits.as_slice() {
        [(r, n, c)] => Some((
            if r == n {
                n.to_string()
            } else {
                format!("{r} {n}")
            },
            c,
        )),
        _ => None,
    }
}

fn fetch(kind: &str, code: &str) -> Option<String> {
    let url = format!(
        "https://www.weather.go.kr/w/wnuri-fct2021/main/{kind}.do?code={code}&hr1=Y&unit=km%2Fh&aws=N"
    );
    let out = Command::new("/usr/bin/curl")
        .args([
            "-q",
            "-fs",
            "--max-time",
            "2",
            "--max-filesize",
            "2000000",
            &url,
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).ok())?
}

fn parse(obs: &str, fc: &str, now: &jiff::Zoned) -> Option<String> {
    let capture = |pat: &str| {
        Regex::new(pat)
            .ok()?
            .captures(obs)?
            .get(1)
            .map(|m| m.as_str())
    };
    let stamp = capture(r"([0-9]{2}\.[0-9]{2}\.\([가-힣]\) [0-9]{2}:[0-9]{2})</span> 현재")?;
    if !stamp.starts_with(&now.strftime("%m.%d.").to_string()) {
        return None;
    }
    let time: jiff::civil::Time = format!("{}:00", stamp.split_once(' ')?.1).parse().ok()?;
    let age = now.hour() as i32 * 60 + now.minute() as i32
        - time.hour() as i32 * 60
        - time.minute() as i32;
    if !(0..=60).contains(&age) {
        return None;
    }
    let temp = capture(r#"class="tmp">(-?\d+(?:\.\d+)?)<"#)?;
    let chill = capture(r"체감\((-?\d+(?:\.\d+)?)℃").unwrap_or("자료 없음");
    let tags = Regex::new("<[^>]*>").ok()?;
    let mut days = Vec::new();
    for part in fc.split("class=\"dfs-daily-slide\"").skip(1).take(3) {
        let date = part.split_once("data-date=\"")?.1.split_once('"')?.0;
        let body = part
            .split_once("class=\"dfs-daily-item\">")?
            .1
            .split_once("daily-pop-pm\">")?;
        let html = format!("{} {}", body.0, body.1.split_once("</div>")?.0);
        let summary = tags
            .replace_all(&html, " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if summary.len() > 400 || !summary.contains("℃") || !summary.contains("강수확률") {
            return None;
        }
        days.push(format!("{date} {summary}"));
    }
    if !days.first()?.starts_with(&now.strftime("%F").to_string()) {
        return None;
    }
    Some(format!(
        "관측 {stamp} 기온 {temp}℃ 체감(℃) {chill}\n일별 예보 (-는 미제공) {}",
        days.join("\n")
    ))
}

static CACHE: Mutex<Option<(String, Instant, String)>> = Mutex::new(None);

pub(super) fn lookup(q: &str) -> Option<String> {
    if !intent(q) {
        return None;
    }
    let (name, code) = zone(q)?;
    let now = jiff::Zoned::now().in_tz("Asia/Seoul").ok()?;
    let key = format!("{code}-{}", now.date());
    if let Some((id, t, data)) = &*CACHE.lock().ok()?
        && id == &key
        && t.elapsed().as_secs() < 120
    {
        return Some(data.clone());
    }
    let (obs, fc) = std::thread::scope(|s| {
        let a = s.spawn(|| fetch("current-weather", code));
        let b = fetch("digital-forecast", code);
        (a.join().ok().flatten(), b)
    });
    let details = parse(&obs?, &fc?, &now)?;
    let data =
        format!("기상청 날씨누리 https://www.weather.go.kr/w/index.do 지역 {name} KST\n{details}");
    *CACHE.lock().ok()? = Some((key, Instant::now(), data.clone()));
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routing() {
        assert_eq!(zone("서울 금천구 날씨").unwrap().1, "1154500000");
        assert_eq!(zone("가산동 금천구").unwrap().1, "1154551000");
        assert!(zone("중구").is_none());
        assert_eq!(zone("서울 중구").unwrap().1, "1114000000");
        assert!(lookup("날씨 API 바꿔줘").is_none());
        assert!(parse("오류", "", &jiff::Zoned::now()).is_none());
    }
    #[test]
    #[ignore]
    fn live_weather() {
        let q = "가산동 금천구 날씨";
        let t = Instant::now();
        let a = lookup(q).unwrap();
        println!("{a} {:?}", t.elapsed());
        let t = Instant::now();
        assert_eq!(lookup(q).unwrap(), a);
        println!("cached {:?}", t.elapsed());
    }
}

pub(super) fn for_prompt(prompt: &str) -> Option<String> {
    let Some((history, current)) = prompt.rsplit_once("\n현재 사용자 요청\n") else {
        return lookup(prompt);
    };
    if intent(current) {
        return lookup(current);
    }
    if current.chars().count() > 20 {
        return None;
    }
    let data: serde_json::Value = serde_json::from_str(history.lines().last()?).ok()?;
    let last = data["turns"].as_array()?.last()?;
    let prev = last[0].as_str()?;
    if !intent(prev) {
        return None;
    }
    if ["내일", "내일은", "모레", "모레는", "오늘은"]
        .contains(&current.trim_end_matches(['?', '.', ' ']))
    {
        return lookup(prev);
    }
    if last[1].as_str()?.contains("지역") && zone(current).is_some() {
        return lookup(&format!("{current} 날씨"));
    }
    None
}
