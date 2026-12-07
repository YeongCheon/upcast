//! Upcast — 명령줄에서 내 YouTube 채널과 TikTok 계정에 영상을 올린다 (YouTube Data API v3, TikTok Content Posting API).
//!
//! 결과는 stdout 에 JSON 한 개, 진행 상황·경고는 stderr.
//! 종료 코드: 0 성공, 2 입력 오류, 3 다시 로그인 필요, 4 API 오류, 5 채널(계정) 불일치,
//! 6 일부만 성공 (`publish` 에서 일부 플랫폼만 올라감).
mod body;
mod config;
mod confirm;
mod error;
mod lang;
mod oauth;
mod platform;
mod probe;
mod profiles;
mod publish;
mod relay;
mod retry;
mod targets;
mod tiktok;
mod youtube;

use body::Meta;
use clap::{Args, Parser, Subcommand, ValueEnum};
use error::{CliError, Result};
use platform::Platform;
use publish::Job;
use serde_json::{Map, Value, json};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use targets::{TikTokTarget, YouTubeTarget};
use tiktok::TikTok;
use youtube::YouTube;

pub fn log(msg: &str) {
    eprintln!("{msg}");
}

#[derive(Parser)]
#[command(name = "upcast", version, about = "명령줄에서 내 YouTube 채널과 TikTok 계정에 영상을 올린다 (종료 코드 6: 일부만 성공)", long_about = None)]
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

#[derive(Clone, Copy, ValueEnum)]
enum TiktokPrivacy {
    Public,
    Private,
    Friends,
    Followers,
}

impl TiktokPrivacy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Friends => "friends",
            Self::Followers => "followers",
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// 브라우저로 로그인하고 채널을 고른다
    Auth(PlatformProfile),
    /// 로그인된 채널을 보여 준다
    Whoami(PlatformProfile),
    /// 저장된 프로필과 플랫폼별 계정을 보여 준다 (네트워크를 쓰지 않는다)
    Profiles,
    /// 영상을 올린다
    Upload(Box<UploadArgs>),
    /// 여러 플랫폼(YouTube, TikTok)에 한 번에 올린다 (틱톡은 게시 직전에 터미널로 확인)
    Publish(Box<PublishArgs>),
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

#[derive(Args)]
struct PublishArgs {
    #[command(flatten)]
    p: Profile,
    video: PathBuf,
    /// 올릴 플랫폼, 쉼표로 구분 (youtube,tiktok). 생략하면 로그인된 플랫폼 전부
    #[arg(long)]
    to: Option<String>,
    /// YouTube 제목
    #[arg(long)]
    title: Option<String>,
    /// YouTube 설명이자 틱톡 캡션
    #[arg(long, conflicts_with = "caption_file")]
    caption: Option<String>,
    #[arg(long)]
    caption_file: Option<PathBuf>,
    /// 모든 플랫폼의 기본 공개 범위 (YouTube 에 올리면 필수. 틱톡은 unlisted 가 없어 --privacy-tiktok 필요)
    #[arg(long, value_enum)]
    privacy: Option<Privacy>,
    #[arg(long, value_enum)]
    privacy_youtube: Option<Privacy>,
    #[arg(long, value_enum)]
    privacy_tiktok: Option<TiktokPrivacy>,
    /// YouTube 태그, 쉼표로 구분
    #[arg(long)]
    tags: Option<String>,
    /// YouTube 썸네일
    #[arg(long)]
    thumbnail: Option<PathBuf>,
    /// 틱톡 커버로 쓸 영상 위치 (초)
    #[arg(long)]
    cover_time: Option<f64>,
    /// 변경되거나 합성된 콘텐츠로 표시 (YouTube 합성 미디어, 틱톡 AI 생성 콘텐츠)
    #[arg(long)]
    synthetic: bool,
    /// 이 채널 ID가 아니면 올리지 않는다 (YouTube)
    #[arg(long)]
    expect_channel: Option<String>,
    /// 이 틱톡 계정(@username)이 아니면 올리지 않는다
    #[arg(long)]
    expect_tiktok: Option<String>,
    /// 사전 검사·질문 없이 각 대상의 요청 내용만 출력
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

/// 로그인된 틱톡 계정. username 은 user.info.profile 스코프가 필요해서 creator_info(video.publish)에서 가져온다.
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

/// 로그인된 YouTube 채널. 채널 ID와 이름을 토큰에 적어 `upcast profiles` 에서 보이게 한다.
fn youtube_identity(profile: &str, yt: &YouTube) -> Result<Value> {
    let ch = yt.my_channel()?;
    let text = |k: &str| ch.get(k).and_then(Value::as_str).map(str::to_string);
    oauth::remember_account(
        Platform::Youtube,
        profile,
        text("channel_id"),
        text("channel_title"),
    )?;
    Ok(with_profile(profile, ch))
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

    let mut result = ch.clone();
    result.extend(targets::youtube_upload(
        &yt,
        &video,
        &req,
        thumb.as_deref(),
        !a.no_notify,
        Duration::from_secs(a.thumbnail_wait),
    )?);
    let vid = result["video_id"].as_str().unwrap_or_default().to_string();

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

/// YouTube 에 올릴 때는 공개 범위가 있어야 한다 (`--privacy` 또는 `--privacy-youtube`). 네트워크를 쓰기 전에 확인한다.
fn require_youtube_privacy(a: &PublishArgs, platforms: &[Platform]) -> Result<()> {
    if platforms.contains(&Platform::Youtube) && a.privacy.is_none() && a.privacy_youtube.is_none()
    {
        return Err(CliError::usage(
            "YouTube 에 올리려면 --privacy (또는 --privacy-youtube) 가 필요합니다",
        ));
    }
    Ok(())
}

fn publish(a: &PublishArgs) -> Result<(Value, i32)> {
    let video = config::expand_home(&a.video);
    if !video.is_file() {
        return Err(CliError::usage(format!(
            "영상 파일이 없습니다: {}",
            video.display()
        )));
    }
    let platforms = match &a.to {
        Some(list) => platform::parse_list(list).map_err(CliError::usage)?,
        None => {
            let mut logged_in = Vec::new();
            for p in Platform::ALL {
                if oauth::load_token(p, &a.p.profile)?.is_some() {
                    logged_in.push(p);
                }
            }
            if logged_in.is_empty() {
                return Err(CliError::usage(format!(
                    "로그인된 플랫폼이 없습니다. `upcast auth --profile {} --platform youtube|tiktok` 로 먼저 로그인하세요",
                    a.p.profile
                )));
            }
            logged_in
        }
    };
    require_youtube_privacy(a, &platforms)?;
    if !platforms.contains(&Platform::Youtube) {
        for (given, flag) in [
            (a.title.is_some(), "--title"),
            (a.tags.is_some(), "--tags"),
            (a.thumbnail.is_some(), "--thumbnail"),
        ] {
            if given {
                log(&format!(
                    "경고: YouTube 에 올리지 않아 {flag} 는 무시합니다"
                ));
            }
        }
    }
    let caption = match &a.caption_file {
        Some(f) => std::fs::read_to_string(config::expand_home(f))?
            .trim()
            .to_string(),
        None => a.caption.clone().unwrap_or_default(),
    };
    let probed = probe::probe(&video);
    if platforms.contains(&Platform::Youtube)
        && let Some((w, h, d)) = probed
    {
        for warn in body::shorts_warnings(w, h, d) {
            log(&format!("경고: {warn}"));
        }
    }
    let job = Job {
        profile: a.p.profile.clone(),
        video,
        title: a.title.clone(),
        caption,
        privacy: a.privacy.map(|p| p.as_str().into()),
        privacy_youtube: a.privacy_youtube.map(|p| p.as_str().into()),
        privacy_tiktok: a.privacy_tiktok.map(|p| p.as_str().into()),
        tags: body::parse_tags(a.tags.as_deref()),
        thumbnail: a.thumbnail.as_deref().map(config::expand_home),
        cover_sec: a.cover_time,
        synthetic: a.synthetic,
        expect_channel: a.expect_channel.clone(),
        expect_tiktok: a.expect_tiktok.clone(),
        duration_sec: probed.map(|(_, _, d)| d),
    };

    if a.dry_run {
        return Ok((targets::dry_run(&job, &platforms)?, 0));
    }

    let http = http()?;
    let targets: Vec<Box<dyn publish::Target>> = platforms
        .iter()
        .map(|p| match p {
            Platform::Youtube => {
                Box::new(YouTubeTarget::new(http.clone())) as Box<dyn publish::Target>
            }
            Platform::Tiktok => Box::new(TikTokTarget::new(
                http.clone(),
                Box::new(std::io::stdin().lock()),
                Box::new(std::io::stderr()),
                std::io::stdin().is_terminal(),
                lang::Lang::detect(),
            )),
        })
        .collect();
    publish::run(targets, &job)
}

fn run(cli: Cli) -> Result<(Value, i32)> {
    match cli.cmd {
        Cmd::Publish(a) => publish(&a),
        cmd => run_single(cmd).map(|v| (v, 0)),
    }
}

fn run_single(cmd: Cmd) -> Result<Value> {
    match cmd {
        Cmd::Publish(_) => unreachable!("run 이 먼저 처리한다"),
        Cmd::Auth(a) => {
            let http = http()?;
            match a.platform {
                Platform::Youtube => {
                    let client = config::load_client()?;
                    let token = oauth::login(&http, &client, &a.p.profile)?;
                    let yt = YouTube::new(http, token.token.unwrap_or_default());
                    youtube_identity(&a.p.profile, &yt)
                }
                Platform::Tiktok => {
                    let token = relay::login(&http, a.platform, &a.p.profile)?;
                    let tt = TikTok::new(http, token.token.unwrap_or_default());
                    tiktok_identity(&a.p.profile, &tt)
                }
            }
        }
        Cmd::Whoami(a) => match a.platform {
            Platform::Youtube => youtube_identity(&a.p.profile, &signed_in(&a.p.profile)?),
            Platform::Tiktok => {
                let http = http()?;
                let token = relay::access_token(&http, a.platform, &a.p.profile)?;
                tiktok_identity(&a.p.profile, &TikTok::new(http, token))
            }
        },
        Cmd::Profiles => Ok(profiles::list_default()),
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
        Ok((v, code)) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&v).expect("json serializes")
            );
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(e) => {
            log(&format!("오류: {e}"));
            ExitCode::from(u8::try_from(e.code).unwrap_or(1))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_publish(extra: &[&str]) -> std::result::Result<PublishArgs, String> {
        let mut args = vec!["upcast", "publish", "a.mp4", "--profile", "p"];
        args.extend_from_slice(extra);
        match Cli::try_parse_from(args).map_err(|e| e.to_string())?.cmd {
            Cmd::Publish(a) => Ok(*a),
            _ => panic!("Publish 여야 함"),
        }
    }

    #[test]
    fn publish_privacy_is_optional_at_parse_time() {
        assert!(parse_publish(&["--to", "tiktok"]).is_ok());
        assert!(parse_publish(&["--privacy", "private"]).is_ok());
    }

    #[test]
    fn publish_requires_privacy_for_youtube_only() {
        let a = parse_publish(&["--to", "youtube"]).unwrap();
        let e = require_youtube_privacy(&a, &[Platform::Youtube]).unwrap_err();
        assert_eq!(e.code, 2);
        assert!(e.msg.contains("--privacy"), "{}", e.msg);
        assert!(require_youtube_privacy(&a, &[Platform::Youtube, Platform::Tiktok]).is_err());
        assert!(require_youtube_privacy(&a, &[Platform::Tiktok]).is_ok());

        let a = parse_publish(&["--privacy", "private"]).unwrap();
        assert!(require_youtube_privacy(&a, &[Platform::Youtube]).is_ok());
        let a = parse_publish(&["--privacy-youtube", "unlisted"]).unwrap();
        assert!(require_youtube_privacy(&a, &[Platform::Youtube]).is_ok());
    }

    #[test]
    fn upload_args_unchanged() {
        let cli = Cli::try_parse_from([
            "upcast",
            "upload",
            "a.mp4",
            "--profile",
            "p",
            "--title",
            "t",
        ])
        .expect("기존 upload 최소 인자");
        let Cmd::Upload(a) = cli.cmd else {
            panic!("Upload 여야 함")
        };
        assert_eq!(a.privacy.as_str(), "private");
    }
}
