//! YouTube Data API v3 호출. 필요한 엔드포인트만 직접 부른다.
use crate::body::video_urls;
use crate::error::{CliError, Result};
use crate::lang::{Lang, tr};
use crate::log;
use crate::retry::{backoff, retryable};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, LOCATION};
use serde_json::{Map, Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

const API: &str = "https://www.googleapis.com/youtube/v3";
const UPLOAD: &str = "https://www.googleapis.com/upload/youtube/v3";
/// 256 KiB 의 배수여야 한다.
const CHUNK: u64 = 8 * 1024 * 1024;

pub struct YouTube {
    http: Client,
    token: String,
}

/// API 오류 응답에서 사람이 읽을 이유를 꺼낸다.
pub fn api_error(status: StatusCode, text: &str) -> CliError {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let reason = v["error"]["errors"][0]["reason"].as_str().unwrap_or("");
    let message = v["error"]["message"].as_str().unwrap_or(text);
    let code = status.as_u16();
    if code == 401 {
        return CliError::auth(tr(
            format!("API 오류 401: 인증이 만료됐습니다. 다시 로그인하세요 ({message})"),
            format!("API error 401: authorization expired. Please sign in again ({message})"),
        ));
    }
    CliError::api(
        tr(
            format!("API 오류 {code} {reason}: {message}"),
            format!("API error {code} {reason}: {message}"),
        )
        .replace("  ", " "),
    )
}

fn read_json(r: Response) -> Result<Value> {
    let status = r.status();
    let text = r.text()?;
    if !status.is_success() {
        return Err(api_error(status, &text));
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|e| {
        CliError::api(tr(
            format!("응답을 읽지 못했습니다: {e}"),
            format!("Could not parse the response: {e}"),
        ))
    })
}

pub fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("bmp") => "image/bmp",
        _ => "video/mp4",
    }
}

/// 308 응답의 `Range: bytes=0-N` → 다음에 보낼 바이트 위치(N+1).
pub fn next_offset(range: Option<&str>) -> u64 {
    range
        .and_then(|r| r.rsplit('-').next())
        .and_then(|n| n.trim().parse::<u64>().ok())
        .map_or(0, |n| n + 1)
}

impl YouTube {
    pub fn new(http: Client, token: String) -> Self {
        Self { http, token }
    }

    fn auth(&self, rb: RequestBuilder) -> RequestBuilder {
        rb.bearer_auth(&self.token)
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        read_json(
            self.auth(self.http.get(format!("{API}/{path}")).query(query))
                .send()?,
        )
    }

    pub fn my_channel(&self) -> Result<Map<String, Value>> {
        let v = self.get("channels", &[("part", "snippet"), ("mine", "true")])?;
        let c = v["items"].get(0).ok_or_else(|| {
            CliError::channel(tr(
                "이 로그인에 연결된 YouTube 채널이 없습니다",
                "No YouTube channel is linked to this sign-in",
            ))
        })?;
        let mut m = Map::new();
        m.insert("channel_id".into(), c["id"].clone());
        m.insert("channel_title".into(), c["snippet"]["title"].clone());
        Ok(m)
    }

    pub fn check_channel(&self, expect: Option<&str>) -> Result<Map<String, Value>> {
        let ch = self.my_channel()?;
        if let Some(expect) = expect
            && ch["channel_id"] != expect
        {
            let title = ch["channel_title"].as_str().unwrap_or("");
            let id = ch["channel_id"].as_str().unwrap_or("");
            return Err(CliError::channel(tr(
                format!("채널 불일치: 로그인 채널 {title} ({id}), 기대 {expect}"),
                format!("Channel mismatch: signed in as {title} ({id}), expected {expect}"),
            )));
        }
        Ok(ch)
    }

    fn video(&self, id: &str, part: &str) -> Result<Value> {
        let v = self.get("videos", &[("part", part), ("id", id)])?;
        v["items"].get(0).cloned().ok_or_else(|| {
            CliError::api(tr(
                format!("영상을 찾을 수 없습니다: {id}"),
                format!("Video not found: {id}"),
            ))
        })
    }

    pub fn video_status(&self, id: &str) -> Result<Map<String, Value>> {
        let v = self.video(id, "snippet,status,processingDetails")?;
        let s = &v["status"];
        let mut m = Map::new();
        m.insert("video_id".into(), json!(id));
        m.insert("title".into(), v["snippet"]["title"].clone());
        m.insert("channel_id".into(), v["snippet"]["channelId"].clone());
        for (k, src) in [
            ("privacy", "privacyStatus"),
            ("publish_at", "publishAt"),
            ("upload_status", "uploadStatus"),
            ("failure_reason", "failureReason"),
            ("rejection_reason", "rejectionReason"),
            ("synthetic", "containsSyntheticMedia"),
            ("made_for_kids", "selfDeclaredMadeForKids"),
        ] {
            m.insert(k.into(), s.get(src).cloned().unwrap_or(Value::Null));
        }
        m.insert(
            "processing".into(),
            v["processingDetails"]
                .get("processingStatus")
                .cloned()
                .unwrap_or(Value::Null),
        );
        m.extend(video_urls(id));
        Ok(m)
    }

    /// 처리가 끝나거나(succeeded/failed/terminated) 시간이 다 될 때까지 기다린다.
    pub fn wait_processed(&self, id: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        let mut state = "unknown".to_string();
        while Instant::now() < deadline {
            if let Ok(v) = self.video(id, "processingDetails") {
                state = v["processingDetails"]["processingStatus"]
                    .as_str()
                    .unwrap_or("unknown")
                    .into();
                if matches!(state.as_str(), "succeeded" | "failed" | "terminated") {
                    break;
                }
            }
            std::thread::sleep(Duration::from_secs(10));
        }
        state
    }

    /// 재개 가능한 업로드(resumable upload)로 영상을 올리고 videos 리소스를 돌려준다.
    pub fn upload_video(&self, path: &Path, body: &Value, notify: bool) -> Result<Value> {
        let total = std::fs::metadata(path)?.len();
        let mime = mime_for(path);
        let notify = if notify { "true" } else { "false" };
        let start = self
            .auth(self.http.post(format!("{UPLOAD}/videos")))
            .query(&[
                ("uploadType", "resumable"),
                ("part", "snippet,status"),
                ("notifySubscribers", notify),
            ])
            .header("X-Upload-Content-Type", mime)
            .header("X-Upload-Content-Length", total)
            .json(body)
            .send()?;
        if !start.status().is_success() {
            let s = start.status();
            return Err(api_error(s, &start.text().unwrap_or_default()));
        }
        let session = start
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                CliError::api(tr(
                    "업로드 세션 주소를 받지 못했습니다",
                    "No upload session URL was returned",
                ))
            })?
            .to_string();

        let mut file = File::open(path)?;
        let mut offset = 0u64;
        let mut retry = 0u32;
        let mut last_tenth = None;
        loop {
            let end = (offset + CHUNK).min(total);
            let mut buf = vec![0u8; (end - offset) as usize];
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buf)?;
            let range = if total == 0 {
                "bytes */0".to_string()
            } else {
                format!("bytes {offset}-{}/{total}", end - 1)
            };
            let sent = self
                .http
                .put(&session)
                .header(CONTENT_RANGE, range)
                .header(CONTENT_LENGTH, buf.len())
                .body(buf)
                .send();

            match sent {
                Ok(r) if r.status().as_u16() == 308 => {
                    retry = 0;
                    offset = next_offset(r.headers().get("range").and_then(|v| v.to_str().ok()));
                }
                Ok(r) if r.status().is_success() => {
                    log(&Lang::detect().progress(100));
                    return read_json(r);
                }
                Ok(r) if retryable(r.status()) => {
                    retry = backoff(retry, &format!("HTTP {}", r.status().as_u16()))?;
                    offset = self.query_offset(&session, total)?;
                    continue;
                }
                Ok(r) => {
                    let s = r.status();
                    return Err(api_error(s, &r.text().unwrap_or_default()));
                }
                Err(e) => {
                    retry = backoff(retry, &e.to_string())?;
                    offset = self.query_offset(&session, total)?;
                    continue;
                }
            }
            let tenth = offset * 10 / total.max(1);
            if last_tenth != Some(tenth) {
                log(&Lang::detect().progress(offset * 100 / total.max(1)));
                last_tenth = Some(tenth);
            }
        }
    }

    /// 끊긴 뒤 서버가 받은 위치를 묻는다.
    fn query_offset(&self, session: &str, total: u64) -> Result<u64> {
        let r = self
            .http
            .put(session)
            .header(CONTENT_RANGE, format!("bytes */{total}"))
            .header(CONTENT_LENGTH, 0)
            .send();
        Ok(match r {
            Ok(r) if r.status().as_u16() == 308 => {
                next_offset(r.headers().get("range").and_then(|v| v.to_str().ok()))
            }
            _ => 0,
        })
    }

    pub fn set_thumbnail(&self, video_id: &str, image: &Path) -> Result<()> {
        let bytes = std::fs::read(image)?;
        let r = self
            .auth(self.http.post(format!("{UPLOAD}/thumbnails/set")))
            .query(&[("videoId", video_id), ("uploadType", "media")])
            .header(CONTENT_TYPE, mime_for(image))
            .body(bytes)
            .send()?;
        read_json(r).map(|_| ())
    }

    pub fn comment(&self, channel_id: &str, video_id: &str, text: &str) -> Result<String> {
        let body = json!({"snippet": {
            "channelId": channel_id,
            "videoId": video_id,
            "topLevelComment": {"snippet": {"textOriginal": text}}
        }});
        let r = self
            .auth(self.http.post(format!("{API}/commentThreads")))
            .query(&[("part", "snippet")])
            .json(&body)
            .send()?;
        Ok(read_json(r)?["id"].as_str().unwrap_or_default().to_string())
    }

    /// videos.update 는 status 를 통째로 바꾸므로 기존 값을 살려서 보낸다.
    pub fn set_privacy(&self, video_id: &str, privacy: &str) -> Result<()> {
        let v = self.video(video_id, "status")?;
        let mut status = Map::new();
        for k in [
            "selfDeclaredMadeForKids",
            "containsSyntheticMedia",
            "license",
            "embeddable",
            "publicStatsViewable",
        ] {
            if let Some(x) = v["status"].get(k) {
                status.insert(k.into(), x.clone());
            }
        }
        status.insert("privacyStatus".into(), json!(privacy));
        let r = self
            .auth(self.http.put(format!("{API}/videos")))
            .query(&[("part", "status")])
            .json(&json!({"id": video_id, "status": status}))
            .send()?;
        read_json(r).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_header_to_offset() {
        assert_eq!(next_offset(Some("bytes=0-8388607")), 8388608);
        assert_eq!(next_offset(None), 0);
        assert_eq!(next_offset(Some("garbage")), 0);
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_for(Path::new("a.MOV")), "video/quicktime");
        assert_eq!(mime_for(Path::new("a.mp4")), "video/mp4");
        assert_eq!(mime_for(Path::new("t.jpeg")), "image/jpeg");
    }

    #[test]
    fn api_error_reason() {
        let e = api_error(
            StatusCode::FORBIDDEN,
            r#"{"error":{"message":"nope","errors":[{"reason":"youtube.thumbnail"}]}}"#,
        );
        assert_eq!(e.code, crate::error::EXIT_API);
        assert!(
            e.msg.contains("youtube.thumbnail") && e.msg.contains("nope"),
            "{}",
            e.msg
        );
        assert_eq!(
            api_error(StatusCode::UNAUTHORIZED, "{}").code,
            crate::error::EXIT_AUTH
        );
    }
}
