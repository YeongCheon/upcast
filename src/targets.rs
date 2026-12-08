//! `publish` 의 실제 대상: YouTube, TikTok.
use crate::body::{self, Meta};
use crate::confirm::{self, Answer, Preset};
use crate::error::{CliError, Result};
use crate::lang::{Lang, tr};
use crate::log;
use crate::oauth;
use crate::platform::Platform;
use crate::publish::{Job, Prepared, Target};
use crate::relay;
use crate::tiktok::{PollOutcome, PostSettings, TikTok};
use crate::youtube::YouTube;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

const TIKTOK_CAPTION_MAX: usize = 2200;
const TIKTOK_STATUS_WAIT: Duration = Duration::from_secs(300);

/// 영상을 올리고 (원하면) 썸네일을 넣는다. `upload` 와 `publish` 가 같이 쓴다.
/// 썸네일 실패는 업로드 실패가 아니므로 결과에 적기만 한다. 채널·댓글은 호출한 쪽이 다룬다.
pub fn youtube_upload(
    yt: &YouTube,
    video: &Path,
    req: &Value,
    thumb: Option<&Path>,
    notify: bool,
    thumb_wait: Duration,
) -> Result<Map<String, Value>> {
    let resp = yt.upload_video(video, req, notify)?;
    let vid = resp["id"]
        .as_str()
        .ok_or_else(|| {
            CliError::api(tr(
                "업로드 응답에 영상 ID가 없습니다",
                "The upload response has no video ID",
            ))
        })?
        .to_string();
    log(&tr(
        format!("업로드 완료: {vid}"),
        format!("Upload complete: {vid}"),
    ));

    let mut result = Map::new();
    result.insert("video_id".into(), json!(vid));
    result.extend(body::video_urls(&vid));
    result.insert("privacy".into(), resp["status"]["privacyStatus"].clone());
    result.insert(
        "publish_at".into(),
        resp["status"]
            .get("publishAt")
            .cloned()
            .unwrap_or(Value::Null),
    );
    result.insert(
        "synthetic".into(),
        resp["status"]
            .get("containsSyntheticMedia")
            .cloned()
            .unwrap_or(Value::Null),
    );

    if let Some(t) = thumb {
        log(&tr(
            "처리가 끝나길 기다린 뒤 썸네일을 넣습니다…",
            "Waiting for processing to finish before setting the thumbnail…",
        ));
        let state = yt.wait_processed(&vid, thumb_wait);
        match yt.set_thumbnail(&vid, t) {
            Ok(()) => {
                result.insert("thumbnail".into(), json!("set"));
            }
            Err(e) => {
                crate::warn(&tr(
                    format!("썸네일 설정 실패 — {e}"),
                    format!("Failed to set the thumbnail - {e}"),
                ));
                result.insert(
                    "thumbnail".into(),
                    json!(format!("error (processing={state}): {e}")),
                );
            }
        }
    }
    Ok(result)
}

/// `publish` 의 YouTube 요청 본문. 설명은 캡션을 쓴다.
fn youtube_request(job: &Job) -> Result<Value> {
    let title = job.title.clone().ok_or_else(|| {
        CliError::usage(tr(
            "YouTube 에 올리려면 --title 이 필요합니다",
            "--title is required to publish to YouTube",
        ))
    })?;
    let meta = Meta {
        title,
        description: job.caption.clone(),
        tags: job.tags.clone(),
        privacy: job
            .privacy_youtube
            .clone()
            .or_else(|| job.privacy.clone())
            .ok_or_else(|| {
                CliError::usage(tr(
                    "YouTube 에 올리려면 --privacy (또는 --privacy-youtube) 가 필요합니다",
                    "--privacy (or --privacy-youtube) is required to publish to YouTube",
                ))
            })?,
        synthetic: job.synthetic,
        ..Meta::default()
    };
    body::build_body(&meta).map_err(CliError::usage)
}

/// 플래그로 정한 틱톡 공개 범위. 없으면 None (게시 직전에 사용자가 고른다).
fn tiktok_privacy(job: &Job) -> Result<Option<&'static str>> {
    let Some(cli) = job.privacy_tiktok.as_deref().or(job.privacy.as_deref()) else {
        return Ok(None);
    };
    confirm::map_privacy(cli).map(Some).ok_or_else(|| {
        CliError::usage(tr(
            format!(
                "틱톡은 공개 범위 {cli} 를 지원하지 않습니다. --privacy-tiktok (public|private|friends|followers) 로 지정하세요"
            ),
            format!(
                "TikTok does not support privacy {cli}. Set it with --privacy-tiktok (public|private|friends|followers)"
            ),
        ))
    })
}

fn tiktok_cover_ms(job: &Job) -> Result<Option<u64>> {
    match job.cover_sec {
        None => Ok(None),
        Some(s) if s.is_finite() && s >= 0.0 => Ok(Some((s * 1000.0).round() as u64)),
        Some(s) => Err(CliError::usage(tr(
            format!("--cover-time 은 0 이상의 초여야 합니다: {s}"),
            format!("--cover-time must be 0 seconds or more: {s}"),
        ))),
    }
}

fn check_tiktok_caption(job: &Job) -> Result<()> {
    let n = job.caption.chars().count();
    if n > TIKTOK_CAPTION_MAX {
        return Err(CliError::usage(tr(
            format!("틱톡 캡션은 {TIKTOK_CAPTION_MAX}자 이하여야 합니다 (현재 {n}자)"),
            format!(
                "The TikTok caption must be at most {TIKTOK_CAPTION_MAX} characters (currently {n})"
            ),
        )));
    }
    Ok(())
}

/// `--dry-run`: 네트워크·질문 없이 각 대상에 보낼 요청 내용만 만든다.
pub fn dry_run(job: &Job, platforms: &[Platform]) -> Result<Value> {
    let mut targets = Map::new();
    for p in platforms {
        let v = match p {
            Platform::Youtube => json!({
                "body": youtube_request(job)?,
                "thumbnail": job.thumbnail.as_ref().map(|t| t.display().to_string()),
            }),
            Platform::Tiktok => {
                check_tiktok_caption(job)?;
                json!({
                    "caption": job.caption,
                    "privacy_level": tiktok_privacy(job)?,
                    "aigc": job.synthetic,
                    "cover_ms": tiktok_cover_ms(job)?,
                    "note": tr(
                        "댓글·듀엣·스티치·광고 콘텐츠 설정은 게시 직전에 터미널에서 묻습니다",
                        "Comment, duet, stitch and commercial-content settings are asked in the terminal just before posting",
                    ),
                })
            }
        };
        targets.insert(p.as_str().into(), v);
    }
    Ok(json!({
        "dry_run": true,
        "profile": job.profile,
        "video": job.video.display().to_string(),
        "targets": targets,
    }))
}

pub struct YouTubeTarget {
    http: reqwest::blocking::Client,
    /// preflight 가 채운다
    ready: Option<(YouTube, Value, Map<String, Value>)>,
}

impl YouTubeTarget {
    pub fn new(http: reqwest::blocking::Client) -> Self {
        Self { http, ready: None }
    }
}

impl Target for YouTubeTarget {
    fn platform(&self) -> Platform {
        Platform::Youtube
    }

    fn preflight(&mut self, job: &Job) -> Result<Prepared> {
        let req = youtube_request(job)?;
        if let Some(t) = &job.thumbnail
            && !t.is_file()
        {
            return Err(CliError::usage(tr(
                format!("썸네일 파일이 없습니다: {}", t.display()),
                format!("Thumbnail file not found: {}", t.display()),
            )));
        }
        let token = oauth::access_token(&self.http, &job.profile)?;
        let yt = YouTube::new(self.http.clone(), token);
        let ch = yt.check_channel(job.expect_channel.as_deref())?;
        log(&format!(
            "{} {} ({})",
            tr("YouTube 채널:", "YouTube channel:"),
            ch["channel_title"].as_str().unwrap_or(""),
            ch["channel_id"].as_str().unwrap_or("")
        ));
        self.ready = Some((yt, req, ch));
        Ok(Prepared::Ready)
    }

    fn publish(&self, job: &Job) -> Result<Map<String, Value>> {
        let (_, req, ch) = self.ready.as_ref().ok_or_else(no_preflight)?;
        // 사전 검사 뒤 틱톡 확인을 기다리는 동안 토큰이 만료될 수 있으니, 올리기 직전에 다시 받는다(필요하면 갱신)
        let yt = YouTube::new(
            self.http.clone(),
            oauth::access_token(&self.http, &job.profile)?,
        );
        // 댓글은 publish 에서 달지 않는다
        let mut result = ch.clone();
        result.extend(youtube_upload(
            &yt,
            &job.video,
            req,
            job.thumbnail.as_deref(),
            true,
            Duration::from_secs(600),
        )?);
        Ok(result)
    }
}

pub struct TikTokTarget {
    http: reqwest::blocking::Client,
    input: Box<dyn BufRead>,
    out: Box<dyn Write>,
    is_tty: bool,
    lang: Lang,
    /// preflight 가 채운다: 계정 이름, 클라이언트, 사용자가 확정한 게시 설정
    ready: Option<(String, TikTok, PostSettings)>,
}

impl TikTokTarget {
    pub fn new(
        http: reqwest::blocking::Client,
        input: Box<dyn BufRead>,
        out: Box<dyn Write>,
        is_tty: bool,
        lang: Lang,
    ) -> Self {
        Self {
            http,
            lang,
            input,
            out,
            is_tty,
            ready: None,
        }
    }
}

fn no_preflight() -> CliError {
    CliError::usage(tr(
        "사전 검사 없이 올릴 수 없습니다",
        "Cannot upload without a preflight check",
    ))
}

/// 업로드는 끝났다. 틱톡이 게시 실패로 알리면 실패(code 4)다.
/// 상태 조회만 오류로 끝났으면 결과를 모를 뿐이므로 성공으로 보고하되 상태는 "unknown" 이다.
fn tiktok_result(
    publish_id: &str,
    username: &str,
    outcome: PollOutcome,
) -> Result<Map<String, Value>> {
    let mut m = Map::new();
    m.insert("publish_id".into(), json!(publish_id));
    m.insert("username".into(), json!(username));
    match outcome {
        PollOutcome::Done(s) => m.extend(s),
        PollOutcome::Failed(reason) => {
            return Err(CliError::api(tr(
                format!("틱톡 게시 실패: {reason} (publish_id: {publish_id})"),
                format!("TikTok post failed: {reason} (publish_id: {publish_id})"),
            )));
        }
        PollOutcome::Unknown(why) => {
            crate::warn(&tr(
                format!(
                    "틱톡 게시 상태를 확인하지 못했습니다 — {why} (업로드는 끝났습니다. 앱에서 확인하세요)"
                ),
                format!(
                    "Could not check the TikTok post status - {why} (the upload finished; check in the app)"
                ),
            ));
            m.insert("status".into(), json!("unknown"));
        }
    }
    Ok(m)
}

impl Target for TikTokTarget {
    fn platform(&self) -> Platform {
        Platform::Tiktok
    }

    fn preflight(&mut self, job: &Job) -> Result<Prepared> {
        // 틱톡은 게시마다 사람이 확인해야 한다. 네트워크를 쓰기 전에 막는다.
        if !self.is_tty {
            return Err(CliError::usage(tr(
                "틱톡은 게시마다 터미널 확인이 필요합니다. 무인 실행에서는 --to youtube 로 틱톡을 빼세요",
                "TikTok requires terminal confirmation for every post. For unattended runs, leave TikTok out with --to youtube",
            )));
        }
        check_tiktok_caption(job)?;

        let token = relay::access_token(&self.http, Platform::Tiktok, &job.profile)?;
        let tt = TikTok::new(self.http.clone(), token);
        let info = tt.creator_info()?;
        // 계정 이름은 확인 질문(confirm::ask)이 맨 앞에 보여 준다.

        if let Some(expect) = &job.expect_tiktok
            && expect.trim_start_matches('@') != info.username
        {
            return Err(CliError::channel(tr(
                format!(
                    "틱톡 계정 불일치: 로그인 계정 @{}, 기대 {expect}",
                    info.username
                ),
                format!(
                    "TikTok account mismatch: signed in as @{}, expected {expect}",
                    info.username
                ),
            )));
        }
        if info.privacy_options.is_empty() {
            return Err(CliError::api(tr(
                "틱톡이 허용하는 공개 범위가 없습니다. 지금은 이 계정으로 게시할 수 없습니다",
                "TikTok allows no privacy level for this account, so it cannot post right now",
            )));
        }
        if let Some(d) = job.duration_sec
            && d > info.max_duration_sec as f64
        {
            return Err(CliError::usage(tr(
                format!(
                    "영상이 틱톡 최대 길이({}초)를 넘습니다: {d:.0}초",
                    info.max_duration_sec
                ),
                format!(
                    "The video exceeds TikTok's maximum length ({}s): {d:.0}s",
                    info.max_duration_sec
                ),
            )));
        }

        let name = job
            .video
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let preset = Preset {
            privacy: tiktok_privacy(job)?.map(String::from),
            caption: job.caption.clone(),
            aigc: job.synthetic,
            cover_ms: tiktok_cover_ms(job)?,
            video_label: match job.duration_sec {
                Some(d) => format!("{name} ({d:.0}{})", self.lang.pick("초", "s")),
                None => name,
            },
        };
        confirm::check_preset(&info, &preset).map_err(CliError::usage)?;

        let video = job.video.to_string_lossy().into_owned();
        // 브라우저를 여는 함수가 파일도 기본 앱(플레이어)으로 연다.
        let mut preview = || oauth::open_browser(&video);
        match confirm::ask(
            &info,
            &preset,
            self.lang,
            &mut preview,
            &mut *self.input,
            &mut *self.out,
        )? {
            Answer::Post(settings) => {
                self.ready = Some((info.username, tt, settings));
                Ok(Prepared::Ready)
            }
            Answer::Declined => Ok(Prepared::Skipped("declined")),
        }
    }

    fn publish(&self, job: &Job) -> Result<Map<String, Value>> {
        let (username, tt, settings) = self.ready.as_ref().ok_or_else(no_preflight)?;
        let publish_id = tt.publish(&job.video, settings)?;
        log(&match self.lang {
            Lang::Ko => format!("틱톡 업로드 완료: {publish_id} — 게시 상태를 확인합니다…"),
            Lang::En => format!("Uploaded to TikTok: {publish_id} — checking post status…"),
        });
        let status = tt.wait_status(&publish_id, TIKTOK_STATUS_WAIT);
        tiktok_result(&publish_id, username, status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn job() -> Job {
        Job {
            profile: "p".into(),
            privacy: Some("private".into()),
            title: Some("제목".into()),
            caption: "설명".into(),
            ..Job::default()
        }
    }

    #[test]
    fn non_tty_with_tiktok_fails_preflight() {
        let mut t = TikTokTarget::new(
            reqwest::blocking::Client::new(),
            Box::new(Cursor::new(Vec::new())),
            Box::new(Vec::new()),
            false,
            Lang::Ko,
        );
        let err = t
            .preflight(&Job::default())
            .map(|_| ())
            .expect_err("비대화형이면 사전 검사에서 막혀야 한다");
        assert_eq!(err.code, 2);
        assert!(err.msg.contains("--to youtube"), "{}", err.msg);
    }

    #[test]
    fn tiktok_unknown_outcome_is_ok_with_unknown_status() {
        let m = tiktok_result("pid", "user", PollOutcome::Unknown("네트워크".into())).unwrap();
        assert_eq!(m["publish_id"], "pid");
        assert_eq!(m["username"], "user");
        assert_eq!(m["status"], "unknown");
        assert!(!m.contains_key("status_error"));
    }

    #[test]
    fn tiktok_failed_outcome_is_api_error_with_reason() {
        let err = tiktok_result("pid", "user", PollOutcome::Failed("bad_format".into()))
            .expect_err("FAILED 는 실패여야 한다");
        assert_eq!(err.code, 4);
        assert!(err.msg.contains("bad_format"), "{}", err.msg);
    }

    #[test]
    fn tiktok_done_outcome_is_merged() {
        let mut s = Map::new();
        s.insert("status".into(), json!("PUBLISH_COMPLETE"));
        s.insert("post_id".into(), json!("123"));
        let m = tiktok_result("pid", "user", PollOutcome::Done(s)).unwrap();
        assert_eq!(m["status"], "PUBLISH_COMPLETE");
        assert_eq!(m["post_id"], "123");
    }

    #[test]
    fn youtube_request_needs_title() {
        let mut j = job();
        j.title = None;
        let err = youtube_request(&j).unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err.msg.contains("--title"));
    }

    #[test]
    fn youtube_request_uses_caption_and_platform_privacy() {
        let mut j = job();
        j.privacy = Some("public".into());
        j.privacy_youtube = Some("unlisted".into());
        let body = youtube_request(&j).unwrap();
        assert_eq!(body["snippet"]["description"], "설명");
        assert_eq!(body["status"]["privacyStatus"], "unlisted");
    }

    #[test]
    fn youtube_request_without_any_privacy_is_usage_error() {
        let mut j = job();
        j.privacy = None;
        let err = youtube_request(&j).unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err.msg.contains("--privacy"), "{}", err.msg);
    }

    #[test]
    fn tiktok_privacy_prefers_platform_value_and_rejects_unlisted() {
        let mut j = job();
        j.privacy = Some("public".into());
        j.privacy_tiktok = Some("friends".into());
        assert_eq!(tiktok_privacy(&j).unwrap(), Some("MUTUAL_FOLLOW_FRIENDS"));
        j.privacy_tiktok = None;
        assert_eq!(tiktok_privacy(&j).unwrap(), Some("PUBLIC_TO_EVERYONE"));
        j.privacy = Some("unlisted".into());
        let err = tiktok_privacy(&j).unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err.msg.contains("--privacy-tiktok"));
    }

    #[test]
    fn tiktok_privacy_is_none_without_flags() {
        let mut j = job();
        j.privacy = None;
        assert_eq!(tiktok_privacy(&j).unwrap(), None);
    }

    #[test]
    fn dry_run_tiktok_only_without_privacy_has_null_level() {
        let mut j = job();
        j.privacy = None;
        let v = dry_run(&j, &[Platform::Tiktok]).unwrap();
        assert!(v["targets"]["tiktok"]["privacy_level"].is_null());
    }

    #[test]
    fn tiktok_caption_limit_counts_chars() {
        let mut j = job();
        j.caption = "가".repeat(2200);
        assert!(check_tiktok_caption(&j).is_ok());
        j.caption = "가".repeat(2201);
        assert_eq!(check_tiktok_caption(&j).unwrap_err().code, 2);
    }

    #[test]
    fn cover_time_converts_to_ms_and_rejects_negative() {
        let mut j = job();
        assert_eq!(tiktok_cover_ms(&j).unwrap(), None);
        j.cover_sec = Some(1.5);
        assert_eq!(tiktok_cover_ms(&j).unwrap(), Some(1500));
        j.cover_sec = Some(-1.0);
        assert!(tiktok_cover_ms(&j).is_err());
    }

    #[test]
    fn dry_run_lists_each_target_without_network() {
        let v = dry_run(&job(), &Platform::ALL).unwrap();
        assert_eq!(v["dry_run"], true);
        assert_eq!(v["targets"]["youtube"]["body"]["snippet"]["title"], "제목");
        assert_eq!(v["targets"]["tiktok"]["privacy_level"], "SELF_ONLY");
    }
}
