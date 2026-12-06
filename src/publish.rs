//! `publish`: 여러 플랫폼에 같은 영상을 올린다. 먼저 모든 대상을 사전 검사하고(틱톡 확인 포함),
//! 하나라도 실패하면 아무것도 올리지 않는다. 그다음 YouTube → TikTok 순서로 올린다.
use crate::error::{EXIT_PARTIAL, Result};
use crate::platform::Platform;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

/// 한 번의 게시 작업에 대한 입력. 플랫폼 공통 값과 플랫폼별 값이 함께 들어 있다.
#[derive(Default)]
pub struct Job {
    pub profile: String,
    pub video: PathBuf,
    pub title: Option<String>,
    /// YouTube 설명이자 틱톡 캡션
    pub caption: String,
    /// public | unlisted | private. 틱톡만 올릴 때는 없어도 된다(틱톡은 게시 직전에 직접 고른다)
    pub privacy: Option<String>,
    pub privacy_youtube: Option<String>,
    /// public | private | friends | followers
    pub privacy_tiktok: Option<String>,
    pub tags: Vec<String>,
    pub thumbnail: Option<PathBuf>,
    pub cover_sec: Option<f64>,
    pub synthetic: bool,
    pub expect_channel: Option<String>,
    pub expect_tiktok: Option<String>,
    pub duration_sec: Option<f64>,
}

pub enum Prepared {
    Ready,
    Skipped(&'static str),
}

pub trait Target {
    fn platform(&self) -> Platform;
    /// 올리기 전에 입력·로그인·계정을 검사한다. 틱톡은 여기서 사용자 확인까지 받는다.
    fn preflight(&mut self, job: &Job) -> Result<Prepared>;
    fn publish(&self, job: &Job) -> Result<Map<String, Value>>;
}

/// 사전 검사를 모두 통과한 대상만 올린다. 하나가 실패해도 나머지는 계속 올리고, 결과를 플랫폼별로 모은다.
/// 종료 코드: 실패 없음 0, 성공·실패 섞임 6, 성공 없이 실패만 있으면 첫 실패의 코드.
pub fn run(mut targets: Vec<Box<dyn Target>>, job: &Job) -> Result<(Value, i32)> {
    // 순서는 항상 youtube → tiktok. 사용자 확인(틱톡)이 마지막 검사가 된다.
    targets.sort_by_key(|t| Platform::ALL.iter().position(|p| *p == t.platform()));

    let mut ready = Vec::new();
    let mut skipped = Vec::new();
    for t in &mut targets {
        match t.preflight(job)? {
            Prepared::Ready => ready.push(t.platform()),
            Prepared::Skipped(why) => skipped.push((t.platform(), why)),
        }
    }

    let mut results = Map::new();
    for (platform, why) in skipped {
        results.insert(
            platform.as_str().into(),
            json!({"ok": false, "skipped": why}),
        );
    }
    let (mut succeeded, mut first_failure) = (0, None);
    for t in targets.iter().filter(|t| ready.contains(&t.platform())) {
        let name = t.platform().as_str();
        match t.publish(job) {
            Ok(mut m) => {
                succeeded += 1;
                m.insert("ok".into(), json!(true));
                results.insert(name.into(), Value::Object(m));
            }
            Err(e) => {
                first_failure.get_or_insert(e.code);
                results.insert(
                    name.into(),
                    json!({"ok": false, "error": e.msg, "exit_code": e.code}),
                );
            }
        }
    }

    let code = match (succeeded, first_failure) {
        (_, None) => 0,
        (0, Some(code)) => code,
        _ => EXIT_PARTIAL,
    };
    Ok((json!({"profile": job.profile, "results": results}), code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CliError;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Log = Rc<RefCell<Vec<String>>>;

    struct Fake {
        platform: Platform,
        log: Log,
        pre: Option<Prepared>,
        pre_err: Option<CliError>,
        publish_err: Option<i32>,
    }

    impl Fake {
        fn ok(platform: Platform, log: &Log) -> Self {
            Self {
                platform,
                log: log.clone(),
                pre: Some(Prepared::Ready),
                pre_err: None,
                publish_err: None,
            }
        }
        fn publish_fails(mut self, code: i32) -> Self {
            self.publish_err = Some(code);
            self
        }
        fn preflight_fails(mut self, e: CliError) -> Self {
            self.pre_err = Some(e);
            self
        }
        fn skipped(mut self, why: &'static str) -> Self {
            self.pre = Some(Prepared::Skipped(why));
            self
        }
    }

    impl Target for Fake {
        fn platform(&self) -> Platform {
            self.platform
        }
        fn preflight(&mut self, _: &Job) -> Result<Prepared> {
            self.log
                .borrow_mut()
                .push(format!("pre:{}", self.platform.as_str()));
            match self.pre_err.take() {
                Some(e) => Err(e),
                None => Ok(self.pre.take().unwrap()),
            }
        }
        fn publish(&self, _: &Job) -> Result<Map<String, Value>> {
            self.log
                .borrow_mut()
                .push(format!("pub:{}", self.platform.as_str()));
            match self.publish_err {
                Some(code) => Err(CliError::new(code, "실패")),
                None => {
                    let mut m = Map::new();
                    m.insert("id".into(), json!("x"));
                    Ok(m)
                }
            }
        }
    }

    fn job() -> Job {
        Job {
            profile: "p".into(),
            ..Job::default()
        }
    }

    fn count(log: &Log, entry: &str) -> usize {
        log.borrow().iter().filter(|e| *e == entry).count()
    }

    fn boxed(fakes: Vec<Fake>) -> Vec<Box<dyn Target>> {
        fakes
            .into_iter()
            .map(|f| Box::new(f) as Box<dyn Target>)
            .collect()
    }

    #[test]
    fn all_ok_exit_0() {
        let log = Log::default();
        let (v, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log),
                Fake::ok(Platform::Tiktok, &log),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(v["profile"], "p");
        assert_eq!(v["results"]["youtube"]["ok"], true);
        assert_eq!(v["results"]["youtube"]["id"], "x");
        assert_eq!(v["results"]["tiktok"]["ok"], true);
    }

    #[test]
    fn partial_failure_exit_6_keeps_success_result() {
        let log = Log::default();
        let (v, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log),
                Fake::ok(Platform::Tiktok, &log).publish_fails(4),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 6);
        assert_eq!(v["results"]["youtube"]["ok"], true);
        assert_eq!(v["results"]["tiktok"]["ok"], false);
        assert_eq!(v["results"]["tiktok"]["exit_code"], 4);
        assert_eq!(v["results"]["tiktok"]["error"], "실패");
    }

    #[test]
    fn failure_does_not_stop_later_targets() {
        let log = Log::default();
        let (v, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log).publish_fails(4),
                Fake::ok(Platform::Tiktok, &log),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 6);
        assert_eq!(count(&log, "pub:tiktok"), 1);
        assert_eq!(v["results"]["tiktok"]["ok"], true);
    }

    #[test]
    fn all_failed_uses_first_code() {
        let log = Log::default();
        let (_, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log).publish_fails(3),
                Fake::ok(Platform::Tiktok, &log).publish_fails(4),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 3);
    }

    #[test]
    fn preflight_error_publishes_nothing() {
        let log = Log::default();
        let err = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log),
                Fake::ok(Platform::Tiktok, &log).preflight_fails(CliError::channel("불일치")),
            ]),
            &job(),
        )
        .unwrap_err();
        assert_eq!(err.code, 5);
        assert_eq!(count(&log, "pub:youtube"), 0);
        assert_eq!(count(&log, "pub:tiktok"), 0);
    }

    #[test]
    fn declined_tiktok_still_publishes_youtube() {
        let log = Log::default();
        let (v, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log),
                Fake::ok(Platform::Tiktok, &log).skipped("declined"),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(count(&log, "pub:youtube"), 1);
        assert_eq!(count(&log, "pub:tiktok"), 0);
        assert_eq!(v["results"]["tiktok"]["ok"], false);
        assert_eq!(v["results"]["tiktok"]["skipped"], "declined");
    }

    #[test]
    fn all_skipped_exit_0() {
        let log = Log::default();
        let (v, code) = run(
            boxed(vec![Fake::ok(Platform::Tiktok, &log).skipped("declined")]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(v["results"]["tiktok"]["skipped"], "declined");
    }

    #[test]
    fn skipped_plus_failure_uses_failure_code() {
        let log = Log::default();
        let (_, code) = run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log).publish_fails(4),
                Fake::ok(Platform::Tiktok, &log).skipped("declined"),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(code, 4);
    }

    #[test]
    fn preflight_runs_before_any_publish() {
        let log = Log::default();
        run(
            boxed(vec![
                Fake::ok(Platform::Youtube, &log),
                Fake::ok(Platform::Tiktok, &log),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(
            *log.borrow(),
            ["pre:youtube", "pre:tiktok", "pub:youtube", "pub:tiktok"]
        );
    }

    #[test]
    fn targets_are_ordered_youtube_then_tiktok() {
        let log = Log::default();
        run(
            boxed(vec![
                Fake::ok(Platform::Tiktok, &log),
                Fake::ok(Platform::Youtube, &log),
            ]),
            &job(),
        )
        .unwrap();
        assert_eq!(
            *log.borrow(),
            ["pre:youtube", "pre:tiktok", "pub:youtube", "pub:tiktok"]
        );
    }
}
