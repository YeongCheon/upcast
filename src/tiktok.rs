//! TikTok Content Posting API (Direct Post) 호출. 필요한 엔드포인트만 직접 부른다.
use crate::error::{CliError, Result};
use crate::lang::{Lang, tr};
use crate::log;
use crate::retry::{backoff, retryable};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE};
use serde_json::{Map, Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

const API: &str = "https://open.tiktokapis.com/v2";
const MIB: u64 = 1024 * 1024;
/// 이 크기 이하는 청크 하나로 올린다 (문서: 청크는 5~64MB, 5MB 미만은 통째로).
const SINGLE_MAX: u64 = 64 * MIB;
/// 큰 파일의 청크 크기. 마지막 청크가 나머지를 흡수한다 (문서: 마지막 청크는 최대 128MB).
const CHUNK: u64 = 10 * MIB;
/// `user.info.basic` 스코프만으로 받을 수 있는 필드. username 은 user.info.profile 이 필요해서 뺐다.
const USER_INFO_FIELDS: &str = "open_id,display_name";
const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// `TikTok::wait_status` 의 결과.
pub enum PollOutcome {
    /// 게시 완료, 또는 시간이 다 돼서 마지막으로 본 상태 (`status`, 있으면 `post_id`)
    Done(Map<String, Value>),
    /// 틱톡이 게시 실패(FAILED)로 알려 줌. 값은 fail_reason
    Failed(String),
    /// 상태 조회가 오류로 끝나 결과를 모른다. 값은 오류 메시지
    Unknown(String),
}

pub struct TikTok {
    http: Client,
    token: String,
}

pub struct CreatorInfo {
    pub username: String,
    pub nickname: String,
    pub privacy_options: Vec<String>,
    pub comment_disabled: bool,
    pub duet_disabled: bool,
    pub stitch_disabled: bool,
    pub max_duration_sec: u64,
}

pub struct PostSettings {
    pub privacy: String,
    pub allow_comment: bool,
    pub allow_duet: bool,
    pub allow_stitch: bool,
    pub brand_organic: bool,
    pub brand_content: bool,
    pub aigc: bool,
    pub cover_ms: Option<u64>,
    pub caption: String,
}

/// 파일 크기 → (청크 크기, 청크 수).
pub fn chunk_plan(size: u64) -> (u64, u64) {
    if size <= SINGLE_MAX {
        (size, 1)
    } else {
        (CHUNK, size / CHUNK)
    }
}

/// 청크별 (시작, 끝) 바이트 위치. 끝은 포함이고, 마지막 청크는 파일 끝까지다.
pub fn chunk_ranges(size: u64, chunk: u64, count: u64) -> Vec<(u64, u64)> {
    (0..count)
        .map(|i| {
            let start = i * chunk;
            let end = if i + 1 == count {
                size.saturating_sub(1)
            } else {
                start + chunk - 1
            };
            (start, end)
        })
        .collect()
}

pub fn init_body(s: &PostSettings, size: u64) -> Value {
    let (chunk, count) = chunk_plan(size);
    let mut post = json!({
        "title": s.caption,
        "privacy_level": s.privacy,
        "disable_comment": !s.allow_comment,
        "disable_duet": !s.allow_duet,
        "disable_stitch": !s.allow_stitch,
        "brand_content_toggle": s.brand_content,
        "brand_organic_toggle": s.brand_organic,
        "is_aigc": s.aigc,
    });
    if let Some(ms) = s.cover_ms {
        post["video_cover_timestamp_ms"] = json!(ms);
    }
    json!({
        "post_info": post,
        "source_info": {
            "source": "FILE_UPLOAD",
            "video_size": size,
            "chunk_size": chunk,
            "total_chunk_count": count,
        }
    })
}

/// 오류 응답(`{"error":{"code","message","log_id"}}`)을 종료 코드가 붙은 오류로 바꾼다.
pub fn api_error(status: StatusCode, body: &str) -> CliError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let code = v["error"]["code"].as_str().unwrap_or("");
    let message = v["error"]["message"].as_str().unwrap_or(body);
    let log_id = v["error"]["log_id"].as_str().unwrap_or("");
    let http = status.as_u16();
    let msg = tr(
        format!("TikTok API 오류 {http} {code}: {message} (log_id: {log_id})"),
        format!("TikTok API error {http} {code}: {message} (log_id: {log_id})"),
    )
    .replace("  ", " ");
    if matches!(code, "access_token_invalid" | "scope_not_authorized") {
        CliError::auth(tr(
            format!("{msg} — 다시 로그인하세요"),
            format!("{msg} - please sign in again"),
        ))
    } else if code == "unaudited_client_can_only_post_to_private_accounts" {
        // 심사 전 앱은 비공개 계정에만 게시할 수 있다(나만 보기만으로는 부족).
        CliError::api(tr(
            format!("{msg} — 심사 전 앱이라 틱톡 계정을 비공개 계정으로 바꿔야 게시할 수 있습니다"),
            format!(
                "{msg} - this app has not passed TikTok's audit yet, so the TikTok account must be set to private to post"
            ),
        ))
    } else {
        CliError::api(msg)
    }
}

pub fn parse_creator_info(v: &Value) -> std::result::Result<CreatorInfo, String> {
    let d = if v["data"].is_object() { &v["data"] } else { v };
    let privacy_options = d["privacy_level_options"]
        .as_array()
        .ok_or_else(|| {
            tr(
                "privacy_level_options 가 없습니다",
                "Missing privacy_level_options",
            )
        })?
        .iter()
        .filter_map(|x| x.as_str().map(String::from))
        .collect();
    let max_duration_sec = d["max_video_post_duration_sec"].as_u64().ok_or_else(|| {
        tr(
            "max_video_post_duration_sec 가 없습니다",
            "Missing max_video_post_duration_sec",
        )
    })?;
    let text = |k: &str| d[k].as_str().unwrap_or_default().to_string();
    let flag = |k: &str| d[k].as_bool().unwrap_or(false);
    Ok(CreatorInfo {
        username: text("creator_username"),
        nickname: text("creator_nickname"),
        privacy_options,
        comment_disabled: flag("comment_disabled"),
        duet_disabled: flag("duet_disabled"),
        stitch_disabled: flag("stitch_disabled"),
        max_duration_sec,
    })
}

/// 응답을 JSON 으로 읽는다. 틱톡은 일부 오류(`spam_risk_*` 등)를 HTTP 200 으로 주므로
/// 본문의 `error.code` 도 확인한다.
fn read_json(r: Response) -> Result<Value> {
    let status = r.status();
    let text = r.text()?;
    if !status.is_success() {
        return Err(api_error(status, &text));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| {
        CliError::api(tr(
            format!("응답을 읽지 못했습니다: {e}"),
            format!("Could not parse the response: {e}"),
        ))
    })?;
    if v["error"]["code"].as_str().is_some_and(|c| c != "ok") {
        return Err(api_error(status, &text));
    }
    Ok(v)
}

impl TikTok {
    pub fn new(http: Client, token: String) -> Self {
        Self { http, token }
    }

    fn auth(&self, rb: RequestBuilder) -> RequestBuilder {
        rb.bearer_auth(&self.token)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        read_json(
            self.auth(self.http.post(format!("{API}/{path}")))
                .header(CONTENT_TYPE, "application/json; charset=UTF-8")
                .body(body.to_string())
                .send()?,
        )
    }

    /// 로그인한 계정의 open_id·display_name. (username 은 creator_info 에서 얻는다)
    pub fn user_info(&self) -> Result<Map<String, Value>> {
        let v = read_json(
            self.auth(self.http.get(format!("{API}/user/info/")))
                .query(&[("fields", USER_INFO_FIELDS)])
                .send()?,
        )?;
        let u = &v["data"]["user"];
        let mut m = Map::new();
        for k in ["open_id", "display_name"] {
            m.insert(k.into(), u.get(k).cloned().unwrap_or(Value::Null));
        }
        Ok(m)
    }

    pub fn creator_info(&self) -> Result<CreatorInfo> {
        let v = self.post("post/publish/creator_info/query/", &json!({}))?;
        parse_creator_info(&v).map_err(|e| {
            CliError::api(tr(
                format!("크리에이터 정보 오류: {e}"),
                format!("Invalid creator info: {e}"),
            ))
        })
    }

    /// 영상을 올리고 publish_id 를 돌려준다. 게시 완료는 `wait_status` 로 확인한다.
    pub fn publish(&self, video: &Path, s: &PostSettings) -> Result<String> {
        let total = std::fs::metadata(video)?.len();
        if total == 0 {
            return Err(CliError::usage(tr(
                "빈 파일은 올릴 수 없습니다",
                "Cannot upload an empty file",
            )));
        }
        let init = self.post("post/publish/video/init/", &init_body(s, total))?;
        let publish_id = init["data"]["publish_id"]
            .as_str()
            .ok_or_else(|| {
                CliError::api(tr(
                    "publish_id 를 받지 못했습니다",
                    "No publish_id was returned",
                ))
            })?
            .to_string();
        let upload_url = init["data"]["upload_url"].as_str().ok_or_else(|| {
            CliError::api(tr(
                "업로드 주소를 받지 못했습니다",
                "No upload URL was returned",
            ))
        })?;

        let (chunk, count) = chunk_plan(total);
        let mut file = File::open(video)?;
        for (start, end) in chunk_ranges(total, chunk, count) {
            let mut buf = vec![0u8; (end - start + 1) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut buf)?;
            self.put_chunk(upload_url, &buf, start, end, total)?;
            log(&Lang::detect().progress((end + 1) * 100 / total));
        }
        Ok(publish_id)
    }

    /// 청크 하나를 보낸다. 서버 오류·네트워크 오류는 같은 청크를 다시 보낸다.
    fn put_chunk(&self, url: &str, buf: &[u8], start: u64, end: u64, total: u64) -> Result<()> {
        let mut retry = 0u32;
        loop {
            let sent = self
                .http
                .put(url)
                .header(CONTENT_TYPE, "video/mp4")
                .header(CONTENT_LENGTH, buf.len())
                .header(CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
                .body(buf.to_vec())
                .send();
            match sent {
                // 206: 청크 수신, 201: 마지막 청크까지 받아 게시 시작.
                Ok(r) if matches!(r.status().as_u16(), 201 | 206) => return Ok(()),
                Ok(r) if retryable(r.status()) => {
                    retry = backoff(retry, &format!("HTTP {}", r.status().as_u16()))?;
                }
                Ok(r) => {
                    let s = r.status();
                    let text = r.text().unwrap_or_default();
                    return Err(match s.as_u16() {
                        403 => CliError::api(tr(
                            "업로드 주소가 만료됐습니다 (HTTP 403)",
                            "The upload URL has expired (HTTP 403)",
                        )),
                        _ => CliError::api(tr(
                            format!("업로드 실패 HTTP {}: {text}", s.as_u16()),
                            format!("Upload failed with HTTP {}: {text}", s.as_u16()),
                        )),
                    });
                }
                Err(e) => retry = backoff(retry, &e.to_string())?,
            }
        }
    }

    /// 게시가 끝나거나(PUBLISH_COMPLETE/FAILED) 시간이 다 될 때까지 기다린다.
    /// 시간이 다 되면 마지막 상태를 `Done` 으로 돌려준다 (업로드 자체는 성공했다).
    /// 상태 조회 자체가 실패하면 `Unknown` 이다: 게시 결과를 알 수 없을 뿐 실패로 단정할 수 없다.
    pub fn wait_status(&self, publish_id: &str, timeout: Duration) -> PollOutcome {
        let deadline = Instant::now() + timeout;
        let mut last = "UNKNOWN".to_string();
        loop {
            let v = match self.post(
                "post/publish/status/fetch/",
                &json!({"publish_id": publish_id}),
            ) {
                Ok(v) => v,
                Err(e) => return PollOutcome::Unknown(e.msg),
            };
            if let Some(done) = poll_outcome(&v["data"], &mut last) {
                return done;
            }
            if Instant::now() + POLL_INTERVAL >= deadline {
                let mut m = Map::new();
                m.insert("status".into(), json!(last));
                return PollOutcome::Done(m);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

/// 상태 조회 응답 한 건을 해석한다. 끝난 상태(완료·실패)면 결과를, 진행 중이면 `None` 을 돌려주고
/// 마지막으로 본 상태를 `last` 에 남긴다.
fn poll_outcome(d: &Value, last: &mut String) -> Option<PollOutcome> {
    *last = d["status"].as_str().unwrap_or(last).to_string();
    match last.as_str() {
        "PUBLISH_COMPLETE" => {
            let mut m = Map::new();
            m.insert("status".into(), json!(last));
            // 필드명은 문서의 철자(publicaly_...)를 따른다. 값은 int64 목록.
            if let Some(id) = d["publicaly_available_post_id"].get(0) {
                m.insert("post_id".into(), json!(id.to_string().trim_matches('"')));
            }
            Some(PollOutcome::Done(m))
        }
        "FAILED" => Some(PollOutcome::Failed(
            d["fail_reason"].as_str().unwrap_or("unknown").to_string(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn settings() -> PostSettings {
        PostSettings {
            privacy: "SELF_ONLY".into(),
            allow_comment: false,
            allow_duet: true,
            allow_stitch: true,
            brand_organic: false,
            brand_content: false,
            aigc: true,
            cover_ms: None,
            caption: "hello #tag".into(),
        }
    }

    #[test]
    fn chunk_plan_small_file() {
        assert_eq!(chunk_plan(3_000_000), (3_000_000, 1));
    }

    #[test]
    fn chunk_plan_exact_multiple() {
        assert_eq!(chunk_plan(100 * MIB), (10 * MIB, 10));
    }

    #[test]
    fn chunk_plan_remainder_absorbed() {
        let size = 105 * MIB + 7;
        assert_eq!(chunk_plan(size), (10 * MIB, 10));
        let r = chunk_ranges(size, 10 * MIB, 10);
        assert_eq!(r.len(), 10);
        assert_eq!(*r.last().unwrap(), (90 * MIB, size - 1));
    }

    #[test]
    fn chunk_ranges_contiguous() {
        for size in [3_000_000, 100 * MIB, 105 * MIB + 7] {
            let (chunk, count) = chunk_plan(size);
            let r = chunk_ranges(size, chunk, count);
            assert_eq!(r[0].0, 0);
            assert_eq!(r.last().unwrap().1, size - 1);
            for w in r.windows(2) {
                assert_eq!(w[0].1 + 1, w[1].0);
            }
        }
    }

    #[test]
    fn init_body_maps_settings() {
        let b = init_body(&settings(), 3_000_000);
        let p = &b["post_info"];
        assert_eq!(p["disable_comment"], true);
        assert_eq!(p["disable_duet"], false);
        assert_eq!(p["privacy_level"], "SELF_ONLY");
        assert_eq!(p["title"], "hello #tag");
        assert_eq!(p["is_aigc"], true);
        assert!(p.get("video_cover_timestamp_ms").is_none());
        let s = &b["source_info"];
        assert_eq!(s["source"], "FILE_UPLOAD");
        assert_eq!(s["video_size"], 3_000_000);
        assert_eq!(s["chunk_size"], 3_000_000);
        assert_eq!(s["total_chunk_count"], 1);

        let mut with_cover = settings();
        with_cover.cover_ms = Some(1500);
        let b = init_body(&with_cover, 3_000_000);
        assert_eq!(b["post_info"]["video_cover_timestamp_ms"], 1500);
    }

    #[test]
    fn user_info_requests_only_basic_scope_fields() {
        // username 은 user.info.profile 스코프가 필요한데 요청하지 않는다
        assert_eq!(USER_INFO_FIELDS, "open_id,display_name");
        assert!(!USER_INFO_FIELDS.contains("username"));
    }

    #[test]
    fn parse_creator_info_reads_options() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"creator_avatar_url":"https://x","creator_username":"example_user",
            "creator_nickname":"Example Creator",
            "privacy_level_options":["PUBLIC_TO_EVERYONE","MUTUAL_FOLLOW_FRIENDS","SELF_ONLY"],
            "comment_disabled":false,"duet_disabled":false,"stitch_disabled":true,
            "max_video_post_duration_sec":300},
            "error":{"code":"ok","message":"","log_id":"x"}}"#,
        )
        .unwrap();
        let c = parse_creator_info(&v).unwrap();
        assert!(c.privacy_options.iter().any(|p| p == "SELF_ONLY"));
        assert_eq!(c.max_duration_sec, 300);
        assert_eq!(c.username, "example_user");
        assert!(c.stitch_disabled && !c.duet_disabled && !c.comment_disabled);
        assert!(parse_creator_info(&json!({"data": {}})).is_err());
    }

    #[test]
    fn api_error_auth_vs_api() {
        let e = api_error(
            StatusCode::UNAUTHORIZED,
            r#"{"error":{"code":"access_token_invalid","message":"expired","log_id":"LOG1"}}"#,
        );
        assert_eq!(e.code, crate::error::EXIT_AUTH);
        assert!(e.msg.contains("LOG1") && e.msg.contains("access_token_invalid"));
        let e = api_error(
            StatusCode::OK,
            r#"{"error":{"code":"spam_risk_too_many_posts","message":"limit","log_id":"LOG2"}}"#,
        );
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(e.msg.contains("LOG2") && e.msg.contains("spam_risk_too_many_posts"));
    }

    #[test]
    fn api_error_private_account_hint() {
        let e = api_error(
            StatusCode::FORBIDDEN,
            r#"{"error":{"code":"unaudited_client_can_only_post_to_private_accounts","message":"x","log_id":"LOG3"}}"#,
        );
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(e.msg.contains("LOG3") && e.msg.contains(&tr("비공개 계정", "private")));
    }

    #[test]
    fn poll_complete_has_status_and_post_id() {
        let d = json!({"status": "PUBLISH_COMPLETE", "publicaly_available_post_id": [123]});
        let mut last = String::new();
        let Some(PollOutcome::Done(m)) = poll_outcome(&d, &mut last) else {
            panic!("expected Done")
        };
        assert_eq!(m["status"], "PUBLISH_COMPLETE");
        assert_eq!(m["post_id"], "123");
    }

    #[test]
    fn poll_failed_carries_fail_reason() {
        let d = json!({"status": "FAILED", "fail_reason": "file_format_check_failed"});
        let mut last = String::new();
        let Some(PollOutcome::Failed(r)) = poll_outcome(&d, &mut last) else {
            panic!("expected Failed")
        };
        assert_eq!(r, "file_format_check_failed");
        let mut last = String::new();
        let Some(PollOutcome::Failed(r)) = poll_outcome(&json!({"status": "FAILED"}), &mut last)
        else {
            panic!("expected Failed")
        };
        assert_eq!(r, "unknown");
    }

    #[test]
    fn poll_in_progress_keeps_last_status() {
        let mut last = "UNKNOWN".to_string();
        assert!(poll_outcome(&json!({"status": "PROCESSING_UPLOAD"}), &mut last).is_none());
        assert_eq!(last, "PROCESSING_UPLOAD");
        // status 필드가 빠진 응답은 이전 상태를 유지한다
        assert!(poll_outcome(&json!({}), &mut last).is_none());
        assert_eq!(last, "PROCESSING_UPLOAD");
    }
}
