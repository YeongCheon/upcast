//! 요청 본문을 만드는 순수 함수들 (단위 테스트 대상).
use crate::lang::tr;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};

pub const PRIVACY: [&str; 3] = ["private", "unlisted", "public"];

pub fn parse_tags(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

/// 시간대가 붙은 ISO 8601 → UTC `YYYY-MM-DDTHH:MM:SSZ`.
pub fn normalize_publish_at(value: &str) -> Result<String, String> {
    match DateTime::parse_from_rfc3339(value) {
        Ok(dt) => Ok(dt
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Secs, true)),
        Err(_) if chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").is_ok() => {
            Err(tr(
                "publish-at 에 시간대를 붙이세요 (예: 2026-12-07T21:00:00+09:00)",
                "publish-at needs a timezone offset (e.g. 2026-12-07T21:00:00+09:00)",
            ))
        }
        Err(_) => Err(tr(
            format!("publish-at 형식 오류(ISO 8601): {value}"),
            format!("Invalid publish-at format (ISO 8601 expected): {value}"),
        )),
    }
}

/// YouTube 는 공백이 든 태그를 따옴표로 감싸 세고, 태그 사이 쉼표도 센다.
pub fn tags_length(tags: &[String]) -> usize {
    let chars: usize = tags
        .iter()
        .map(|t| t.chars().count() + if t.contains(' ') { 2 } else { 0 })
        .sum();
    chars + tags.len().saturating_sub(1)
}

#[derive(Debug, Default, Clone)]
pub struct Meta {
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub privacy: String,
    pub synthetic: bool,
    pub made_for_kids: bool,
    pub category: Option<String>,
    pub language: Option<String>,
    pub publish_at: Option<String>,
}

pub fn build_body(m: &Meta) -> Result<Value, String> {
    let title_len = m.title.chars().count();
    if title_len == 0 || title_len > 100 {
        return Err(tr(
            "제목은 1~100자여야 합니다",
            "The title must be 1-100 characters",
        ));
    }
    if m.description.chars().count() > 5000 {
        return Err(tr(
            "설명은 5000자 이하여야 합니다",
            "The description must be at most 5000 characters",
        ));
    }
    for (name_ko, name_en, text) in [
        ("제목", "title", &m.title),
        ("설명", "description", &m.description),
    ] {
        if text.contains('<') || text.contains('>') {
            return Err(tr(
                format!("{name_ko}에 < > 를 쓸 수 없습니다"),
                format!("The {name_en} must not contain < or >"),
            ));
        }
    }
    if tags_length(&m.tags) > 500 {
        return Err(tr(
            "태그 전체 길이가 500자를 넘습니다",
            "The tags exceed 500 characters in total",
        ));
    }
    if !PRIVACY.contains(&m.privacy.as_str()) {
        return Err(tr(
            format!("공개 범위는 {PRIVACY:?} 중 하나: {}", m.privacy),
            format!("Privacy must be one of {PRIVACY:?}: {}", m.privacy),
        ));
    }

    let mut snippet = Map::new();
    snippet.insert("title".into(), json!(m.title));
    snippet.insert("description".into(), json!(m.description));
    if !m.tags.is_empty() {
        snippet.insert("tags".into(), json!(m.tags));
    }
    if let Some(c) = &m.category {
        snippet.insert("categoryId".into(), json!(c));
    }
    if let Some(l) = &m.language {
        snippet.insert("defaultLanguage".into(), json!(l));
        snippet.insert("defaultAudioLanguage".into(), json!(l));
    }

    let mut status = Map::new();
    status.insert("privacyStatus".into(), json!(m.privacy));
    status.insert("selfDeclaredMadeForKids".into(), json!(m.made_for_kids));
    status.insert("containsSyntheticMedia".into(), json!(m.synthetic));
    if let Some(p) = &m.publish_at {
        if m.privacy != "private" {
            return Err(tr(
                "예약 공개(publish-at)는 --privacy private 일 때만 쓸 수 있습니다",
                "publish-at (scheduled release) requires --privacy private",
            ));
        }
        status.insert("publishAt".into(), json!(normalize_publish_at(p)?));
    }
    Ok(json!({ "snippet": snippet, "status": status }))
}

/// ISO 8601 길이(`PT1M5S`, `P0D` 등) → 초. 정수 단위만 받고, 모르는 형식은 `None`.
pub fn iso_duration_seconds(s: &str) -> Option<u64> {
    let rest = s.strip_prefix('P')?;
    let (date, time) = match rest.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };
    if date.is_empty() && time.is_none_or(str::is_empty) {
        return None;
    }
    let date = duration_part(date, &[('W', 604_800), ('D', 86_400)])?;
    let time = match time {
        Some(t) => duration_part(t, &[('H', 3600), ('M', 60), ('S', 1)])?,
        None => 0,
    };
    date.checked_add(time)
}

/// `1H2M3S` 같은 조각을 단위 순서대로 읽어 초로 더한다. 순서가 어긋나거나 알 수 없는 단위면 `None`.
fn duration_part(s: &str, units: &[(char, u64)]) -> Option<u64> {
    let mut total = 0u64;
    let mut num = String::new();
    let mut next = 0;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let idx = units.iter().position(|(u, _)| *u == c)?;
        if idx < next || num.is_empty() {
            return None;
        }
        total = total.checked_add(num.parse::<u64>().ok()?.checked_mul(units[idx].1)?)?;
        num.clear();
        next = idx + 1;
    }
    num.is_empty().then_some(total)
}

pub fn video_urls(video_id: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "url".into(),
        json!(format!("https://www.youtube.com/watch?v={video_id}")),
    );
    m.insert(
        "shorts_url".into(),
        json!(format!("https://www.youtube.com/shorts/{video_id}")),
    );
    m
}

pub fn shorts_warnings(width: u32, height: u32, duration: f64) -> Vec<String> {
    let mut w = Vec::new();
    if width > height {
        w.push(tr(
            format!(
                "가로 영상({width}x{height})은 쇼츠로 분류되지 않습니다. 세로나 정사각형이어야 합니다"
            ),
            format!(
                "A landscape video ({width}x{height}) is not classified as a Short. Use a vertical or square video"
            ),
        ));
    }
    if duration > 180.0 {
        w.push(tr(
            format!("길이 {duration:.0}초 — 쇼츠는 3분 이하만 됩니다"),
            format!("Duration is {duration:.0}s; Shorts must be 3 minutes or less"),
        ));
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Meta {
        Meta {
            title: "제목".into(),
            privacy: "private".into(),
            ..Default::default()
        }
    }

    #[test]
    fn tags_are_trimmed_and_empty_dropped() {
        assert_eq!(parse_tags(Some(" 법안, 국회 ,,")), vec!["법안", "국회"]);
        assert!(parse_tags(None).is_empty());
    }

    #[test]
    fn publish_at_is_converted_to_utc() {
        assert_eq!(
            normalize_publish_at("2026-12-07T21:00:00+09:00").unwrap(),
            "2026-12-07T12:00:00Z"
        );
    }

    #[test]
    fn publish_at_requires_timezone() {
        let e = normalize_publish_at("2026-12-07T21:00:00").unwrap_err();
        assert!(e.contains("+09:00"), "{e}");
        assert!(
            normalize_publish_at("tomorrow")
                .unwrap_err()
                .contains("ISO 8601")
        );
    }

    #[test]
    fn tags_length_counts_quotes_and_commas() {
        let tags = vec!["a b".to_string(), "cd".to_string()];
        assert_eq!(tags_length(&tags), 5 + 2 + 1);
    }

    #[test]
    fn body_has_expected_fields() {
        let m = Meta {
            tags: vec!["x".into()],
            synthetic: true,
            category: Some("25".into()),
            language: Some("ko".into()),
            publish_at: Some("2026-12-07T21:00:00+09:00".into()),
            ..meta()
        };
        let b = build_body(&m).unwrap();
        assert_eq!(b["snippet"]["categoryId"], "25");
        assert_eq!(b["snippet"]["defaultAudioLanguage"], "ko");
        assert_eq!(b["snippet"]["tags"][0], "x");
        assert_eq!(b["status"]["containsSyntheticMedia"], true);
        assert_eq!(b["status"]["publishAt"], "2026-12-07T12:00:00Z");
    }

    #[test]
    fn body_rejects_bad_input() {
        assert!(
            build_body(&Meta {
                title: String::new(),
                ..meta()
            })
            .is_err()
        );
        assert!(
            build_body(&Meta {
                title: "가".repeat(101),
                ..meta()
            })
            .is_err()
        );
        assert!(
            build_body(&Meta {
                title: "가".repeat(100),
                ..meta()
            })
            .is_ok()
        );
        assert!(
            build_body(&Meta {
                title: "<b>".into(),
                ..meta()
            })
            .is_err()
        );
        assert!(
            build_body(&Meta {
                privacy: "friends".into(),
                ..meta()
            })
            .is_err()
        );
        assert!(
            build_body(&Meta {
                tags: vec!["t".repeat(501)],
                ..meta()
            })
            .is_err()
        );
        let scheduled_public = Meta {
            privacy: "public".into(),
            publish_at: Some("2026-12-07T21:00:00+09:00".into()),
            ..meta()
        };
        assert!(
            build_body(&scheduled_public)
                .unwrap_err()
                .contains("private")
        );
    }

    #[test]
    fn shorts_warnings_flag_landscape_and_long() {
        assert!(shorts_warnings(1080, 1920, 60.0).is_empty());
        assert_eq!(shorts_warnings(1920, 1080, 200.0).len(), 2);
    }

    #[test]
    fn urls() {
        let u = video_urls("abc");
        assert_eq!(u["url"], "https://www.youtube.com/watch?v=abc");
        assert_eq!(u["shorts_url"], "https://www.youtube.com/shorts/abc");
    }

    #[test]
    fn iso_durations() {
        assert_eq!(iso_duration_seconds("PT19S"), Some(19));
        assert_eq!(iso_duration_seconds("PT1M5S"), Some(65));
        assert_eq!(iso_duration_seconds("PT1H"), Some(3600));
        assert_eq!(iso_duration_seconds("PT1H2M3S"), Some(3723));
        assert_eq!(iso_duration_seconds("P1DT1S"), Some(86401));
        assert_eq!(iso_duration_seconds("P0D"), Some(0));
        for bad in [
            "", "P", "PT", "19S", "PT5", "PTS", "PT1X", "PT-1S", "PT1S2M", "P1H",
        ] {
            assert_eq!(iso_duration_seconds(bad), None, "{bad}");
        }
    }
}
