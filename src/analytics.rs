//! YouTube Analytics 응답을 사람이 읽기 좋은 모양으로 가공하는 순수 함수들(HTTP 없음).
// TODO(Task 6): remove
#![allow(dead_code)]

use serde::Serialize;
use serde_json::{Map, Value};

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
        (Some(e), Some(v)) if v > 0.0 => number_value(round_to(e / v, 4)),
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
            let watch_ratio = r.get("audienceWatchRatio")?.as_f64()?;
            Some(Point {
                ratio,
                second: duration.map(|d| round_to(ratio * d as f64, 2)),
                watch_ratio,
                relative: r
                    .get("relativeRetentionPerformance")
                    .and_then(Value::as_f64),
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

pub fn empty_note(points_empty: bool, _views: Option<i64>) -> Option<String> {
    points_empty.then(|| {
        crate::lang::tr(
            "시청 지속 데이터가 아직 없습니다. 조회수가 적거나 집계 전일 수 있습니다(보통 1–2일)",
            "No audience-retention data yet. The video may have too few views, or the data is not processed yet (usually 1–2 days)",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(empty_note(true, Some(0)).is_some());
        assert!(empty_note(true, None).is_some());
        assert!(empty_note(false, Some(10)).is_none());
    }
}
