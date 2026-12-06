//! Upcast — 명령줄에서 내 YouTube 채널에 영상을 올린다 (YouTube Data API v3).
//!
//! 결과는 stdout 에 JSON 한 개, 진행 상황·경고는 stderr.
//! 종료 코드: 0 성공, 2 입력 오류, 3 다시 로그인 필요, 4 API 오류, 5 채널 불일치.
mod body;
mod config;
mod confirm;
mod error;
mod oauth;
mod platform;
mod probe;
mod relay;
mod retry;
mod tiktok;
mod youtube;

use body::Meta;
use clap::{Args, Parser, Subcommand, ValueEnum};
use error::{CliError, Result};
use platform::Platform;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use tiktok::TikTok;
use youtube::YouTube;

pub fn log(msg: &str) {
    eprintln!("{msg}");
}

#[derive(Parser)]
#[command(name = "upcast", version, about = "명령줄에서 내 YouTube 채널에 영상을 올린다", long_about = None)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Profile {
    /// 채널별 로그인 이름 (예: minsim)
    #[arg(long)]
    profile: String,
}

#[derive(Args)]
struct PlatformProfile {
    #[command(flatten)]
    p: Profile,
    /// 로그인할 플랫폼
    #[arg(long, value_enum, default_value = "youtube")]
    platform: Platform,
}

#[derive(Clone, Copy, ValueEnum)]
enum Privacy {
    Private,
    Unlisted,
    Public,
}

impl Privacy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Unlisted => "unlisted",
            Self::Public => "public",
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// 브라우저로 로그인하고 채널을 고른다
    Auth(PlatformProfile),
    /// 로그인된 채널을 보여 준다
    Whoami(PlatformProfile),
    /// 영상을 올린다
    Upload(Box<UploadArgs>),
    /// 영상 상태를 본다
    Status {
        #[command(flatten)]
        p: Profile,
        video_id: String,
    },
    /// 공개 범위를 바꾼다
    SetPrivacy {
        #[command(flatten)]
        p: Profile,
        video_id: String,
        #[arg(value_enum)]
        privacy: Privacy,
    },
    /// 내 영상에 댓글을 단다 (비공개 영상에는 달 수 없다)
    Comment {
        #[command(flatten)]
        p: Profile,
        video_id: String,
        text: String,
    },
}

#[derive(Args)]
struct UploadArgs {
    #[command(flatten)]
    p: Profile,
    video: PathBuf,
    #[arg(long)]
    title: String,
    #[arg(long, conflicts_with = "description_file")]
    description: Option<String>,
    #[arg(long)]
    description_file: Option<PathBuf>,
    /// 쉼표로 구분
    #[arg(long)]
    tags: Option<String>,
    #[arg(long, value_enum, default_value = "private")]
    privacy: Privacy,
    /// 예약 공개 시각, 시간대 포함 ISO 8601 (private 필요)
    #[arg(long)]
    publish_at: Option<String>,
    /// 변경되거나 합성된 콘텐츠로 표시 (실사형 AI 영상은 필수)
    #[arg(long)]
    synthetic: bool,
    #[arg(long)]
    made_for_kids: bool,
    /// 카테고리 ID (22 인물/블로그, 25 뉴스/정치, 27 교육)
    #[arg(long)]
    category: Option<String>,
    /// 기본 언어 (예: ko)
    #[arg(long)]
    language: Option<String>,
    #[arg(long)]
    thumbnail: Option<PathBuf>,
    /// 썸네일 전에 처리 완료를 기다릴 최대 초
    #[arg(long, default_value_t = 600)]
    thumbnail_wait: u64,
    /// 업로드 뒤 달 댓글 (고정은 API로 안 됨)
    #[arg(long)]
    comment: Option<String>,
    /// 이 채널 ID가 아니면 올리지 않는다
    #[arg(long)]
    expect_channel: Option<String>,
    /// 구독자 알림 끄기
    #[arg(long)]
    no_notify: bool,
    /// 요청 내용만 출력
    #[arg(long)]
    dry_run: bool,
}

fn http() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("upcast/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(Into::into)
}

fn signed_in(profile: &str) -> Result<YouTube> {
    let http = http()?;
    let token = oauth::access_token(&http, profile)?;
    Ok(YouTube::new(http, token))
}

/// 로그인된 틱톡 계정. username 은 `user.info.basic` 만으로는 비어 있어서 creator_info 에서 가져온다.
fn tiktok_identity(profile: &str, tt: &TikTok) -> Result<Value> {
    let mut info = tt.user_info()?;
    let creator = tt.creator_info()?;
    let display_name = match info.remove("display_name") {
        Some(Value::String(s)) if !s.is_empty() => s,
        _ => creator.nickname,
    };
    Ok(json!({
        "platform": Platform::Tiktok.as_str(),
        "profile": profile,
        "open_id": info.remove("open_id").unwrap_or(Value::Null),
        "username": creator.username,
        "display_name": display_name,
    }))
}

fn with_profile(profile: &str, mut m: Map<String, Value>) -> Value {
    m.insert("profile".into(), json!(profile));
    Value::Object(m)
}

fn upload(a: &UploadArgs) -> Result<Value> {
    let video = config::expand_home(&a.video);
    if !video.is_file() {
        return Err(CliError::usage(format!(
            "영상 파일이 없습니다: {}",
            video.display()
        )));
    }
    let description = match &a.description_file {
        Some(f) => std::fs::read_to_string(config::expand_home(f))?
            .trim()
            .to_string(),
        None => a.description.clone().unwrap_or_default(),
    };
    let thumb = a.thumbnail.as_deref().map(config::expand_home);
    if let Some(t) = &thumb
        && !t.is_file()
    {
        return Err(CliError::usage(format!(
            "썸네일 파일이 없습니다: {}",
            t.display()
        )));
    }
    let meta = Meta {
        title: a.title.clone(),
        description,
        tags: body::parse_tags(a.tags.as_deref()),
        privacy: a.privacy.as_str().into(),
        synthetic: a.synthetic,
        made_for_kids: a.made_for_kids,
        category: a.category.clone(),
        language: a.language.clone(),
        publish_at: a.publish_at.clone(),
    };
    let req = body::build_body(&meta).map_err(CliError::usage)?;

    if let Some((w, h, d)) = probe::probe(&video) {
        for warn in body::shorts_warnings(w, h, d) {
            log(&format!("경고: {warn}"));
        }
    }

    if a.dry_run {
        return Ok(json!({
            "dry_run": true,
            "video": video.display().to_string(),
            "body": req,
            "thumbnail": thumb.as_ref().map(|t| t.display().to_string()),
            "comment": a.comment,
        }));
    }

    let yt = signed_in(&a.p.profile)?;
    let ch = yt.check_channel(a.expect_channel.as_deref())?;
    log(&format!(
        "채널: {} ({})",
        ch["channel_title"].as_str().unwrap_or(""),
        ch["channel_id"].as_str().unwrap_or("")
    ));

    let resp = yt.upload_video(&video, &req, !a.no_notify)?;
    let vid = resp["id"]
        .as_str()
        .ok_or_else(|| CliError::api("업로드 응답에 영상 ID가 없습니다"))?
        .to_string();
    log(&format!("업로드 완료: {vid}"));

    let mut result = ch.clone();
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

    if let Some(t) = &thumb {
        log("처리가 끝나길 기다린 뒤 썸네일을 넣습니다…");
        let state = yt.wait_processed(&vid, Duration::from_secs(a.thumbnail_wait));
        // 썸네일 실패는 업로드 실패가 아니다
        match yt.set_thumbnail(&vid, t) {
            Ok(()) => {
                result.insert("thumbnail".into(), json!("set"));
            }
            Err(e) => {
                log(&format!("경고: 썸네일 설정 실패 — {e}"));
                result.insert(
                    "thumbnail".into(),
                    json!(format!("error (processing={state}): {e}")),
                );
            }
        }
    }

    let is_private = result["privacy"].as_str() == Some("private");
    if let (Some(_), true) = (&a.comment, is_private) {
        // YouTube는 비공개 영상에 댓글을 받지 않는다 (403)
        log(
            "경고: 비공개 영상에는 댓글을 달 수 없어 건너뜁니다. 공개 범위를 바꾼 뒤 `upcast comment`로 다세요.",
        );
        result.insert("comment".into(), json!("skipped (private video)"));
    } else if let Some(text) = &a.comment {
        match yt.comment(ch["channel_id"].as_str().unwrap_or(""), &vid, text) {
            Ok(id) => {
                result.insert("comment_id".into(), json!(id));
            }
            Err(e) => {
                log(&format!("경고: 댓글 작성 실패 — {e}"));
                result.insert("comment".into(), json!(format!("error: {e}")));
            }
        }
    }
    Ok(Value::Object(result))
}

fn run(cli: Cli) -> Result<Value> {
    match cli.cmd {
        Cmd::Auth(a) => {
            let http = http()?;
            match a.platform {
                Platform::Youtube => {
                    let client = config::load_client()?;
                    let token = oauth::login(&http, &client, &a.p.profile)?;
                    let yt = YouTube::new(http, token.token.unwrap_or_default());
                    Ok(with_profile(&a.p.profile, yt.my_channel()?))
                }
                Platform::Tiktok => {
                    let token = relay::login(&http, a.platform, &a.p.profile)?;
                    let tt = TikTok::new(http, token.token.unwrap_or_default());
                    tiktok_identity(&a.p.profile, &tt)
                }
            }
        }
        Cmd::Whoami(a) => match a.platform {
            Platform::Youtube => Ok(with_profile(
                &a.p.profile,
                signed_in(&a.p.profile)?.my_channel()?,
            )),
            Platform::Tiktok => {
                let http = http()?;
                let token = relay::access_token(&http, a.platform, &a.p.profile)?;
                tiktok_identity(&a.p.profile, &TikTok::new(http, token))
            }
        },
        Cmd::Upload(a) => upload(&a),
        Cmd::Status { p, video_id } => Ok(Value::Object(
            signed_in(&p.profile)?.video_status(&video_id)?,
        )),
        Cmd::SetPrivacy {
            p,
            video_id,
            privacy,
        } => {
            let yt = signed_in(&p.profile)?;
            yt.set_privacy(&video_id, privacy.as_str())?;
            Ok(Value::Object(yt.video_status(&video_id)?))
        }
        Cmd::Comment { p, video_id, text } => {
            let yt = signed_in(&p.profile)?;
            let mut ch = yt.check_channel(None)?;
            let id = yt.comment(ch["channel_id"].as_str().unwrap_or(""), &video_id, &text)?;
            ch.insert("video_id".into(), json!(video_id));
            ch.insert("comment_id".into(), json!(id));
            Ok(Value::Object(ch))
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(v) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&v).expect("json serializes")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            log(&format!("오류: {e}"));
            ExitCode::from(u8::try_from(e.code).unwrap_or(1))
        }
    }
}
