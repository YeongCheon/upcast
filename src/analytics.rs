//! YouTube Analytics 응답을 사람이 읽기 좋은 모양으로 가공하는 순수 함수들(HTTP 없음).

use crate::error::{CliError, Result};
use crate::lang::tr;
use crate::retry::{backoff, retryable};
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Serialize;
use serde_json::{Map, Value, json};

const REPORTS: &str = "https://youtubeanalytics.googleapis.com/v2/reports";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    pub ratio: f64,
    pub second: Option<f64>,
    pub watch_ratio: f64,
    pub relative: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Drop {
    pub from_second: Option<f64>,
    pub to_second: Option<f64>,
    pub from_ratio: f64,
    pub to_ratio: f64,
    pub lost: f64,
}

fn round_to(x: f64, decimals: i32) -> f64 {
    let m = 10f64.powi(decimals);
    (x * m).round() / m
}

/// 숫자는 정수면 정수로, 아니면 실수로. 숫자가 아니면 null.
fn number_value(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9.0e15 {
        Value::from(x as i64)
    } else {
        serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
    }
}

/// `{columnHeaders:[{name}], rows:[[…]]}` 를 행마다 `{열 이름: 값}` 으로. `rows` 가 없으면 빈 Vec.
pub fn report_rows(v: &Value) -> Vec<Map<String, Value>> {
    let names: Vec<&str> = v["columnHeaders"]
        .as_array()
        .map(|h| h.iter().map(|c| c["name"].as_str().unwrap_or("")).collect())
        .unwrap_or_default();
    let Some(rows) = v["rows"].as_array() else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(Value::as_array)
        .map(|r| {
            names
                .iter()
                .zip(r)
                .map(|(n, val)| ((*n).to_string(), val.clone()))
                .collect()
        })
        .collect()
}

pub fn summary(row: Option<&Map<String, Value>>, engaged: Option<f64>) -> Value {
    let col = |name: &str| -> Value {
        match row.and_then(|r| r.get(name)) {
            Some(v) if v.is_number() => v.clone(),
            _ => Value::Null,
        }
    };
    let views = row.and_then(|r| r.get("views")).and_then(Value::as_f64);
    let engaged_ratio = match (engaged, views) {
        (Some(e), Some(v)) if v > 0.0 => {
            // 0 이나 1 이어도 항상 실수로 직렬화한다.
            serde_json::Number::from_f64(round_to(e / v, 4)).map_or(Value::Null, Value::Number)
        }
        _ => Value::Null,
    };
    let mut out = Map::new();
    out.insert("views".into(), col("views"));
    out.insert(
        "engaged_views".into(),
        engaged.map_or(Value::Null, number_value),
    );
    out.insert("engaged_ratio".into(), engaged_ratio);
    out.insert(
        "estimated_minutes_watched".into(),
        col("estimatedMinutesWatched"),
    );
    out.insert(
        "average_view_duration_seconds".into(),
        col("averageViewDuration"),
    );
    out.insert(
        "average_view_percentage".into(),
        col("averageViewPercentage"),
    );
    out.insert("likes".into(), col("likes"));
    out.insert("comments".into(), col("comments"));
    out.insert("shares".into(), col("shares"));
    out.insert("subscribers_gained".into(), col("subscribersGained"));
    Value::Object(out)
}

pub fn retention(rows: &[Map<String, Value>], duration: Option<u64>) -> Vec<Point> {
    let duration = duration.filter(|d| *d > 0);
    let mut points: Vec<Point> = rows
        .iter()
        .filter_map(|r| {
            let ratio = r.get("elapsedVideoTimeRatio")?.as_f64()?;
            let watch_ratio = round_to(r.get("audienceWatchRatio")?.as_f64()?, 4);
            Some(Point {
                ratio,
                second: duration.map(|d| round_to(ratio * d as f64, 2)),
                watch_ratio,
                relative: r
                    .get("relativeRetentionPerformance")
                    .and_then(Value::as_f64)
                    .map(|x| round_to(x, 4)),
            })
        })
        .collect();
    points.sort_by(|a, b| a.ratio.total_cmp(&b.ratio));
    points
}

/// 이탈 구간. 앞에 (ratio 0, watch_ratio 1.0) 가상 점을 두고, 연달아 줄어드는 구간은 하나로 합쳐
/// 낙폭(`lost`) 큰 순으로 상위 `n`개. 같으면 앞 구간이 먼저.
pub fn drop_points(points: &[Point], n: usize) -> Vec<Drop> {
    let Some(first) = points.first() else {
        return Vec::new();
    };
    let start = Point {
        ratio: 0.0,
        second: first.second.map(|_| 0.0),
        watch_ratio: 1.0,
        relative: None,
    };
    let mut drops: Vec<Drop> = Vec::new();
    let mut current: Option<Drop> = None;
    for (prev, next) in std::iter::once(&start).chain(points).zip(points) {
        let d = prev.watch_ratio - next.watch_ratio;
        if d > 0.0 {
            match current.as_mut() {
                Some(c) => {
                    c.to_ratio = next.ratio;
                    c.to_second = next.second;
                    c.lost += d;
                }
                None => {
                    current = Some(Drop {
                        from_second: prev.second,
                        to_second: next.second,
                        from_ratio: prev.ratio,
                        to_ratio: next.ratio,
                        lost: d,
                    })
                }
            }
        } else if let Some(c) = current.take() {
            drops.push(c);
        }
    }
    drops.extend(current);
    for d in &mut drops {
        d.lost = round_to(d.lost, 4);
    }
    drops.retain(|d| d.lost > 0.0); // 반올림하면 0 인 구간은 제외
    drops.sort_by(|a, b| b.lost.total_cmp(&a.lost)); // 안정 정렬: 같으면 앞 구간 먼저
    drops.truncate(n);
    drops
}

/// `second` 가 3초 이상인 첫 점의 `watch_ratio`. 길이를 모르거나 3초 넘는 점이 없으면 `None`.
pub fn start_retention(points: &[Point]) -> Option<f64> {
    points
        .iter()
        .find(|p| p.second.is_some_and(|s| s >= 3.0))
        .map(|p| p.watch_ratio)
}

pub fn empty_note(points_empty: bool) -> Option<String> {
    points_empty.then(|| {
        crate::lang::tr(
            "시청 지속 데이터가 아직 없습니다. 조회수가 적거나 집계 전일 수 있습니다(보통 1–2일)",
            "No audience-retention data yet. The video may have too few views, or the data is not processed yet (usually 1–2 days)",
        )
    })
}

/// Analytics API 오류를 분류한다. 스코프 부족(재인증 필요)과 그 밖의 403(API 꺼짐 등)을 구분한다.
pub fn analytics_error(status: StatusCode, text: &str, profile: &str) -> CliError {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let code = status.as_u16();
    let message = v["error"]["message"].as_str().unwrap_or(text);
    if code == 401 {
        return CliError::auth(tr(
            format!("API 오류 401: 인증이 만료됐습니다. 다시 로그인하세요 ({message})"),
            format!("API error 401: authorization expired. Please sign in again ({message})"),
        ));
    }
    // reason 은 error.errors[0].reason 또는 error.details[*].reason 에 올 수 있다.
    let mut reasons: Vec<&str> = Vec::new();
    if let Some(r) = v["error"]["errors"][0]["reason"].as_str() {
        reasons.push(r);
    }
    if let Some(details) = v["error"]["details"].as_array() {
        reasons.extend(details.iter().filter_map(|d| d["reason"].as_str()));
    }
    if code == 403
        && reasons.iter().any(|r| {
            matches!(
                *r,
                "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT"
            )
        })
    {
        return CliError::auth(tr(
            format!(
                "이 프로필에 Analytics 권한이 없습니다. 다음을 실행하세요: upcast auth --profile {profile} --analytics"
            ),
            format!(
                "Analytics access is not granted for this profile: upcast auth --profile {profile} --analytics"
            ),
        ));
    }
    let reason = reasons
        .first()
        .copied()
        .or_else(|| v["error"]["status"].as_str())
        .unwrap_or("");
    CliError::api(
        tr(
            format!("API 오류 {code} {reason}: {message}"),
            format!("API error {code} {reason}: {message}"),
        )
        .replace("  ", " "),
    )
}

type Params = Vec<(&'static str, String)>;

fn base_params(start: &str, end: &str) -> Params {
    vec![
        ("ids", "channel==MINE".into()),
        ("startDate", start.into()),
        ("endDate", end.into()),
    ]
}

fn summary_params(video_id: &str, start: &str, end: &str) -> Params {
    let mut p = base_params(start, end);
    p.push((
        "metrics",
        "views,estimatedMinutesWatched,averageViewDuration,averageViewPercentage,likes,comments,shares,subscribersGained".into(),
    ));
    p.push(("filters", format!("video=={video_id}")));
    p
}

fn engaged_params(video_id: &str, start: &str, end: &str) -> Params {
    let mut p = base_params(start, end);
    p.push(("metrics", "engagedViews".into()));
    p.push(("filters", format!("video=={video_id}")));
    p
}

fn retention_params(video_id: &str, start: &str, end: &str) -> Params {
    let mut p = base_params(start, end);
    p.push(("dimensions", "elapsedVideoTimeRatio".into()));
    p.push((
        "metrics",
        "audienceWatchRatio,relativeRetentionPerformance".into(),
    ));
    p.push(("filters", format!("video=={video_id}")));
    p
}

/// 세 응답을 결과 JSON 으로 합친다. 없는 값은 null/빈 배열이고 이유는 `retention_note` 에 담는다.
fn assemble(
    summary_resp: &Value,
    engaged: std::result::Result<Option<f64>, String>,
    retention_resp: &Value,
    duration: Option<u64>,
    start: &str,
    end: &str,
) -> Value {
    let rows = report_rows(summary_resp);
    let row = rows.first();
    let (engaged_value, engaged_note) = match engaged {
        Ok(v) => (v, None),
        Err(reason) => (
            None,
            Some(tr(
                format!("engagedViews 를 가져오지 못했습니다: {reason}"),
                format!("engagedViews unavailable: {reason}"),
            )),
        ),
    };
    let points = retention(&report_rows(retention_resp), duration);
    let note = [empty_note(points.is_empty()), engaged_note]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    json!({
        "start": start,
        "end": end,
        "summary": summary(row, engaged_value),
        "retention": points,
        "drop_points": drop_points(&points, 3),
        "start_retention": start_retention(&points),
        "retention_note": if note.is_empty() { Value::Null } else { Value::String(note) },
    })
}

pub struct Analytics {
    http: Client,
    token: String,
    profile: String,
}

impl Analytics {
    pub fn new(http: Client, token: String, profile: String) -> Self {
        Self {
            http,
            token,
            profile,
        }
    }

    /// `GET /v2/reports`. 5xx 와 네트워크 오류는 재시도한다.
    pub fn query(&self, params: &[(&str, String)]) -> Result<Value> {
        let mut retry = 0;
        loop {
            let sent = self
                .http
                .get(REPORTS)
                .bearer_auth(&self.token)
                .query(params)
                .send();
            match sent {
                Ok(r) if retryable(r.status()) => {
                    retry = backoff(retry, &format!("HTTP {}", r.status().as_u16()))?;
                }
                Ok(r) => {
                    let status = r.status();
                    let text = r.text()?;
                    if !status.is_success() {
                        return Err(analytics_error(status, &text, &self.profile));
                    }
                    return serde_json::from_str(&text).map_err(|e| {
                        CliError::api(tr(
                            format!("응답을 읽지 못했습니다: {e}"),
                            format!("Could not parse the response: {e}"),
                        ))
                    });
                }
                Err(e) => {
                    retry = backoff(retry, &e.to_string())?;
                }
            }
        }
    }

    pub fn video_report(
        &self,
        video_id: &str,
        start: &str,
        end: &str,
        duration: Option<u64>,
    ) -> Result<Value> {
        let summary_resp = self.query(&summary_params(video_id, start, end))?;
        let engaged = match self.query(&engaged_params(video_id, start, end)) {
            Ok(v) => Ok(report_rows(&v)
                .first()
                .and_then(|r| r.get("engagedViews"))
                .and_then(Value::as_f64)),
            Err(e) => Err(e.msg),
        };
        let retention_resp = self.query(&retention_params(video_id, start, end))?;
        Ok(assemble(
            &summary_resp,
            engaged,
            &retention_resp,
            duration,
            start,
            end,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_rounds_api_float_noise() {
        let mut r = Map::new();
        r.insert("elapsedVideoTimeRatio".into(), json!(0.16));
        r.insert("audienceWatchRatio".into(), json!(1.5730000000000002));
        r.insert("relativeRetentionPerformance".into(), json!(0.123456789));
        let p = retention(&[r], Some(19));
        assert_eq!(p[0].watch_ratio, 1.573);
        assert_eq!(p[0].relative, Some(0.1235));
    }
    use serde_json::json;

    fn pt(ratio: f64, second: Option<f64>, watch_ratio: f64) -> Point {
        Point {
            ratio,
            second,
            watch_ratio,
            relative: None,
        }
    }

    #[test]
    fn drops_merge_runs_and_rank_by_size() {
        // 20초 영상. 0→1초에 1.0→0.3(가상 시작점 포함), 반복 재생으로 0.5까지 올랐다가 0.4로.
        let pts = vec![
            pt(0.05, Some(1.0), 0.3),
            pt(0.10, Some(2.0), 0.28),
            pt(0.50, Some(10.0), 0.5),
            pt(1.00, Some(20.0), 0.4),
        ];
        let d = drop_points(&pts, 3);
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].from_ratio, d[0].to_ratio), (0.0, 0.10));
        assert_eq!(d[0].from_second, Some(0.0));
        assert_eq!(d[0].to_second, Some(2.0));
        assert!((d[0].lost - 0.72).abs() < 1e-9);
        assert!((d[1].lost - 0.1).abs() < 1e-9);
        assert_eq!((d[1].from_ratio, d[1].to_ratio), (0.50, 1.00));
    }

    #[test]
    fn monotone_decrease_is_one_segment() {
        let pts = vec![
            pt(0.25, Some(5.0), 0.8),
            pt(0.50, Some(10.0), 0.6),
            pt(1.00, Some(20.0), 0.2),
        ];
        let d = drop_points(&pts, 5);
        assert_eq!(d.len(), 1);
        assert!((d[0].lost - 0.8).abs() < 1e-9);
        assert_eq!((d[0].from_ratio, d[0].to_ratio), (0.0, 1.0));
    }

    #[test]
    fn top_n_limits_and_empty_is_empty() {
        let pts = vec![
            pt(0.1, Some(2.0), 0.9),
            pt(0.2, Some(4.0), 0.95),
            pt(0.3, Some(6.0), 0.7),
            pt(0.4, Some(8.0), 0.8),
            pt(0.5, Some(10.0), 0.75),
        ];
        // 구간: 0→0.1 (0.1), 0.2→0.3 (0.25), 0.4→0.5 (0.05)
        let d = drop_points(&pts, 2);
        assert_eq!(d.len(), 2);
        assert!((d[0].lost - 0.25).abs() < 1e-9);
        assert!((d[1].lost - 0.1).abs() < 1e-9);
        assert!(drop_points(&[], 3).is_empty());
    }

    #[test]
    fn ties_keep_earlier_segment_first() {
        let pts = vec![pt(0.1, None, 0.9), pt(0.2, None, 1.0), pt(0.3, None, 0.9)];
        let d = drop_points(&pts, 2);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].to_ratio, 0.1);
        assert_eq!(d[1].to_ratio, 0.3);
        assert_eq!(d[0].from_second, None);
    }

    #[test]
    fn start_retention_cases() {
        let pts = vec![
            pt(0.05, Some(0.95), 0.9),
            pt(0.16, Some(3.04), 0.7),
            pt(0.5, Some(9.5), 0.5),
        ];
        assert_eq!(start_retention(&pts), Some(0.7));
        let short = vec![pt(0.5, Some(1.0), 0.6), pt(1.0, Some(2.0), 0.4)];
        assert_eq!(start_retention(&short), None);
        let unknown = vec![pt(0.5, None, 0.6)];
        assert_eq!(start_retention(&unknown), None);
    }

    #[test]
    fn summary_values() {
        let v = json!({"columnHeaders":[{"name":"views"},{"name":"averageViewDuration"},{"name":"likes"}],
            "rows":[[100, 12.5, 7]]});
        let rows = report_rows(&v);
        let s = summary(rows.first(), Some(40.0));
        assert_eq!(s["views"], json!(100));
        assert_eq!(s["engaged_views"], json!(40));
        assert_eq!(s["engaged_ratio"], json!(0.4));
        assert_eq!(s["average_view_duration_seconds"], json!(12.5));
        assert_eq!(s["likes"], json!(7));
        assert!(s["comments"].is_null());
        assert!(s["shares"].is_null());
    }

    #[test]
    fn summary_no_row_and_zero_views() {
        let s = summary(None, None);
        for k in [
            "views",
            "engaged_views",
            "engaged_ratio",
            "estimated_minutes_watched",
            "average_view_duration_seconds",
            "average_view_percentage",
            "likes",
            "comments",
            "shares",
            "subscribers_gained",
        ] {
            assert!(s[k].is_null(), "{k}");
        }
        let v = json!({"columnHeaders":[{"name":"views"}],"rows":[[0]]});
        let rows = report_rows(&v);
        let s = summary(rows.first(), Some(0.0));
        assert_eq!(s["views"], json!(0));
        assert!(s["engaged_ratio"].is_null());
    }

    #[test]
    fn report_rows_missing_rows_is_empty() {
        assert!(report_rows(&json!({"columnHeaders":[{"name":"views"}]})).is_empty());
        assert!(report_rows(&json!({"columnHeaders":[{"name":"views"}],"rows":[]})).is_empty());
        let rows =
            report_rows(&json!({"columnHeaders":[{"name":"a"},{"name":"b"}],"rows":[[1,2],[3,4]]}));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["b"], json!(4));
    }

    #[test]
    fn retention_sorted_with_seconds() {
        let v = json!({"columnHeaders":[{"name":"elapsedVideoTimeRatio"},{"name":"audienceWatchRatio"},{"name":"relativeRetentionPerformance"}],
            "rows":[[0.5,0.6,0.4],[0.01,1.2,0.45]]});
        let rows = report_rows(&v);
        let p = retention(&rows, Some(19));
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].ratio, 0.01);
        assert_eq!(p[0].second, Some(0.19));
        assert_eq!(p[0].relative, Some(0.45));
        assert_eq!(p[1].second, Some(9.5));
        let p = retention(&rows, None);
        assert_eq!(p[0].second, None);
    }

    #[test]
    fn empty_note_cases() {
        assert!(empty_note(true).is_some());
        assert!(empty_note(false).is_none());
    }

    fn status(c: u16) -> reqwest::StatusCode {
        reqwest::StatusCode::from_u16(c).unwrap()
    }

    #[test]
    fn error_insufficient_permissions_points_to_analytics_flag() {
        let e = analytics_error(
            status(403),
            r#"{"error":{"code":403,"message":"Insufficient Permission","errors":[{"reason":"insufficientPermissions"}]}}"#,
            "work",
        );
        assert_eq!(e.code, crate::error::EXIT_AUTH);
        assert!(
            e.msg.contains("upcast auth --profile work --analytics"),
            "{}",
            e.msg
        );
    }

    #[test]
    fn error_scope_insufficient_in_details_is_auth() {
        let e = analytics_error(
            status(403),
            r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}"#,
            "p1",
        );
        assert_eq!(e.code, crate::error::EXIT_AUTH);
        assert!(e.msg.contains("--profile p1 --analytics"), "{}", e.msg);
    }

    #[test]
    fn error_access_not_configured_is_api_without_flag() {
        let e = analytics_error(
            status(403),
            r#"{"error":{"code":403,"message":"YouTube Analytics API has not been used","errors":[{"reason":"accessNotConfigured"}]}}"#,
            "work",
        );
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(e.msg.contains("accessNotConfigured"), "{}", e.msg);
        assert!(e.msg.contains("has not been used"), "{}", e.msg);
        assert!(!e.msg.contains("--analytics"), "{}", e.msg);
    }

    #[test]
    fn error_service_disabled_is_api_even_with_permission_denied_status() {
        let e = analytics_error(
            status(403),
            r#"{"error":{"code":403,"message":"YouTube Analytics API has not been used in project 123 before or it is disabled.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"SERVICE_DISABLED","domain":"googleapis.com"}]}}"#,
            "work",
        );
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(e.msg.contains("SERVICE_DISABLED"), "{}", e.msg);
        assert!(e.msg.contains("is disabled"), "{}", e.msg);
        assert!(!e.msg.contains("--analytics"), "{}", e.msg);
    }

    #[test]
    fn error_unauthorized_and_unparseable() {
        assert_eq!(
            analytics_error(status(401), "{}", "work").code,
            crate::error::EXIT_AUTH
        );
        let e = analytics_error(status(400), "boom", "work");
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(e.msg.contains("boom"), "{}", e.msg);
    }

    fn find<'a>(p: &'a [(&'static str, String)], k: &str) -> Option<&'a str> {
        p.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn query_params() {
        let s = summary_params("vid1", "2026-01-01", "2026-01-31");
        assert_eq!(find(&s, "ids"), Some("channel==MINE"));
        assert_eq!(find(&s, "filters"), Some("video==vid1"));
        assert_eq!(find(&s, "startDate"), Some("2026-01-01"));
        assert_eq!(find(&s, "endDate"), Some("2026-01-31"));
        assert_eq!(
            find(&s, "metrics"),
            Some(
                "views,estimatedMinutesWatched,averageViewDuration,averageViewPercentage,likes,comments,shares,subscribersGained"
            )
        );
        let e = engaged_params("vid1", "a", "b");
        assert_eq!(find(&e, "ids"), Some("channel==MINE"));
        assert_eq!(find(&e, "metrics"), Some("engagedViews"));
        assert_eq!(find(&e, "filters"), Some("video==vid1"));
        let r = retention_params("vid1", "a", "b");
        assert_eq!(find(&r, "ids"), Some("channel==MINE"));
        assert_eq!(find(&r, "dimensions"), Some("elapsedVideoTimeRatio"));
        assert_eq!(
            find(&r, "metrics"),
            Some("audienceWatchRatio,relativeRetentionPerformance")
        );
        assert_eq!(find(&r, "filters"), Some("video==vid1"));
    }

    fn summary_resp() -> Value {
        json!({"columnHeaders":[{"name":"views"},{"name":"likes"}],"rows":[[100, 7]]})
    }

    fn retention_resp() -> Value {
        json!({"columnHeaders":[{"name":"elapsedVideoTimeRatio"},{"name":"audienceWatchRatio"},{"name":"relativeRetentionPerformance"}],
            "rows":[[0.2,0.7,0.5],[0.5,0.6,0.4],[1.0,0.3,0.4]]})
    }

    #[test]
    fn assemble_full() {
        let v = assemble(
            &summary_resp(),
            Ok(Some(40.0)),
            &retention_resp(),
            Some(20),
            "2026-01-01",
            "2026-01-31",
        );
        assert_eq!(v["start"], "2026-01-01");
        assert_eq!(v["end"], "2026-01-31");
        assert_eq!(v["summary"]["views"], json!(100));
        assert_eq!(v["summary"]["engaged_ratio"], json!(0.4));
        assert_eq!(v["retention"].as_array().unwrap().len(), 3);
        assert_eq!(v["retention"][0]["second"], json!(4.0));
        // 1.0→0.7→0.6→0.3 은 줄어들기만 하므로 한 구간.
        assert_eq!(v["drop_points"].as_array().unwrap().len(), 1);
        assert_eq!(v["drop_points"][0]["lost"], json!(0.7));
        assert_eq!(v["start_retention"], json!(0.7));
        assert!(v["retention_note"].is_null());
    }

    #[test]
    fn assemble_engaged_unavailable_and_empty_retention() {
        let v = assemble(
            &summary_resp(),
            Err("API error 403 x: y".into()),
            &json!({"columnHeaders":[]}),
            None,
            "a",
            "b",
        );
        assert!(v["summary"]["engaged_views"].is_null());
        assert!(v["summary"]["engaged_ratio"].is_null());
        assert_eq!(v["retention"], json!([]));
        assert_eq!(v["drop_points"], json!([]));
        assert!(v["start_retention"].is_null());
        let note = v["retention_note"].as_str().unwrap();
        assert!(note.contains("engagedViews unavailable: API error 403 x: y"));
        assert!(note.contains("1–2") || note.contains("1-2"), "{note}");
    }

    #[test]
    fn assemble_no_summary_row_is_null_not_zero() {
        let v = assemble(
            &json!({"columnHeaders":[{"name":"views"}]}),
            Ok(None),
            &retention_resp(),
            None,
            "a",
            "b",
        );
        assert!(v["summary"]["views"].is_null());
        assert!(v["retention"][0]["second"].is_null());
        assert!(v["start_retention"].is_null());
    }

    #[test]
    fn engaged_ratio_is_always_float() {
        for (e, expect) in [(0.0, 0.0), (100.0, 1.0)] {
            let v = json!({"columnHeaders":[{"name":"views"}],"rows":[[100]]});
            let rows = report_rows(&v);
            let s = summary(rows.first(), Some(e));
            assert!(s["engaged_ratio"].is_f64(), "{}", s["engaged_ratio"]);
            assert_eq!(s["engaged_ratio"].as_f64(), Some(expect));
        }
    }

    #[test]
    fn drop_points_skip_rounded_zero_losses() {
        // 0.00001 만큼만 줄어든 구간은 4자리 반올림하면 0 이라 제외.
        let pts = vec![pt(0.5, None, 0.99999), pt(1.0, None, 0.99999)];
        let d = drop_points(&pts, 3);
        assert!(d.is_empty(), "{d:?}");
        let pts = vec![
            pt(0.5, None, 0.5),
            pt(0.7, None, 0.49999),
            pt(1.0, None, 0.4),
        ];
        let d = drop_points(&pts, 3);
        // 0.5 → 0.49999 → 0.4 는 끊기지 않고 이어지므로 구간 하나(0~1, 손실 0.6)
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!((d[0].from_ratio, d[0].to_ratio), (0.0, 1.0));
        assert!((d[0].lost - 0.6).abs() < 1e-9, "{d:?}");
    }
}
