//! Upcast — 명령줄에서 내 YouTube 채널과 TikTok 계정에 영상을 올린다 (YouTube Data API v3, TikTok Content Posting API).
//!
//! 결과는 stdout 에 JSON 한 개, 진행 상황·경고는 stderr.
//! 종료 코드: 0 성공, 2 입력 오류, 3 다시 로그인 필요, 4 API 오류, 5 채널(계정) 불일치,
//! 6 일부만 성공 (`publish` 에서 일부 플랫폼만 올라감).
mod analytics;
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
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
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

/// stderr 에 경고 한 줄. 접두어도 `UPCAST_LANG` 을 따른다.
pub fn warn(msg: &str) {
    log(&format!("{} {msg}", lang::tr("경고:", "Warning:")));
}

#[derive(Parser)]
#[command(name = "upcast", version, about = "Upload videos to your own YouTube channel and TikTok account from the command line (exit code 6: partial success). Messages are in English; set UPCAST_LANG=ko for Korean.", long_about = None)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Profile {
    /// Login name for this channel or account (e.g. mychannel)
    #[arg(long)]
    profile: String,
}

#[derive(Args)]
struct PlatformProfile {
    #[command(flatten)]
    p: Profile,
    /// Platform to use
    #[arg(long, value_enum, default_value = "youtube")]
    platform: Platform,
}

#[derive(Args)]
struct AuthArgs {
    #[command(flatten)]
    p: PlatformProfile,
    /// Also allow reading YouTube Analytics (views, watch time, audience retention) for this profile
    #[arg(long)]
    analytics: bool,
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
    /// Sign in through the browser and choose a channel
    Auth(AuthArgs),
    /// Show the signed-in channel or account
    Whoami(PlatformProfile),
    /// List saved profiles and their per-platform accounts (no network access)
    Profiles,
    /// Upload a video to YouTube
    Upload(Box<UploadArgs>),
    /// Publish a video to several platforms (YouTube, TikTok) at once; TikTok asks for confirmation in the terminal just before posting
    Publish(Box<PublishArgs>),
    /// List videos on the signed-in channel, newest first
    Videos {
        #[command(flatten)]
        p: Profile,
        /// Maximum number of videos (1-500)
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Abort unless the signed-in channel has this ID
        #[arg(long)]
        expect_channel: Option<String>,
    },
    /// Show the status of a video
    Status {
        #[command(flatten)]
        p: Profile,
        /// YouTube video ID
        video_id: String,
    },
    /// Change the privacy of a video
    SetPrivacy {
        #[command(flatten)]
        p: Profile,
        /// YouTube video ID
        video_id: String,
        /// New privacy
        #[arg(value_enum)]
        privacy: Privacy,
    },
    /// Post a comment on your own video (not possible on private videos)
    Comment {
        #[command(flatten)]
        p: Profile,
        /// YouTube video ID
        video_id: String,
        /// Comment text
        text: String,
    },
    /// Show views, watch time and audience retention (where viewers drop off) for one of your videos; needs upcast auth --analytics
    Analytics {
        #[command(flatten)]
        p: Profile,
        /// YouTube video ID
        video_id: String,
        /// Abort unless the signed-in channel has this ID
        #[arg(long)]
        expect_channel: Option<String>,
        /// First day of the report, YYYY-MM-DD (default: the video's publish date)
        #[arg(long)]
        start: Option<String>,
        /// Last day of the report, YYYY-MM-DD (default: today, Pacific time)
        #[arg(long)]
        end: Option<String>,
    },
}

#[derive(Args)]
struct UploadArgs {
    #[command(flatten)]
    p: Profile,
    /// Video file to upload
    video: PathBuf,
    /// Video title (1-100 characters)
    #[arg(long)]
    title: String,
    /// Video description
    #[arg(long, conflicts_with = "description_file")]
    description: Option<String>,
    /// Read the description from a file
    #[arg(long)]
    description_file: Option<PathBuf>,
    /// Comma-separated tags
    #[arg(long)]
    tags: Option<String>,
    /// Video privacy
    #[arg(long, value_enum, default_value = "private")]
    privacy: Privacy,
    /// Scheduled release time, ISO 8601 with timezone (requires --privacy private)
    #[arg(long)]
    publish_at: Option<String>,
    /// Mark as altered or synthetic content (required for realistic AI video)
    #[arg(long)]
    synthetic: bool,
    /// Declare the video as made for kids
    #[arg(long)]
    made_for_kids: bool,
    /// Category ID (22 People & Blogs, 25 News & Politics, 27 Education)
    #[arg(long)]
    category: Option<String>,
    /// Default language (e.g. en)
    #[arg(long)]
    language: Option<String>,
    /// Thumbnail image file
    #[arg(long)]
    thumbnail: Option<PathBuf>,
    /// Maximum seconds to wait for processing before setting the thumbnail
    #[arg(long, default_value_t = 600)]
    thumbnail_wait: u64,
    /// Comment to post after the upload (pinning is not possible through the API)
    #[arg(long)]
    comment: Option<String>,
    /// Abort unless the signed-in channel has this ID
    #[arg(long)]
    expect_channel: Option<String>,
    /// Do not notify subscribers
    #[arg(long)]
    no_notify: bool,
    /// Print the request without sending it
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct PublishArgs {
    #[command(flatten)]
    p: Profile,
    /// Video file to publish
    video: PathBuf,
    /// Platforms to publish to, comma-separated (youtube,tiktok); defaults to every platform you are signed in to
    #[arg(long)]
    to: Option<String>,
    /// YouTube title
    #[arg(long)]
    title: Option<String>,
    /// YouTube description and TikTok caption
    #[arg(long, conflicts_with = "caption_file")]
    caption: Option<String>,
    /// Read the caption from a file
    #[arg(long)]
    caption_file: Option<PathBuf>,
    /// Default privacy for all platforms (required for YouTube; TikTok has no unlisted, so use --privacy-tiktok)
    #[arg(long, value_enum)]
    privacy: Option<Privacy>,
    /// YouTube privacy (overrides --privacy)
    #[arg(long, value_enum)]
    privacy_youtube: Option<Privacy>,
    /// TikTok privacy (overrides --privacy; if omitted you choose in the terminal before posting)
    #[arg(long, value_enum)]
    privacy_tiktok: Option<TiktokPrivacy>,
    /// YouTube tags, comma-separated
    #[arg(long)]
    tags: Option<String>,
    /// YouTube thumbnail
    #[arg(long)]
    thumbnail: Option<PathBuf>,
    /// Video position in seconds to use as the TikTok cover
    #[arg(long)]
    cover_time: Option<f64>,
    /// Mark as altered or synthetic content (YouTube synthetic media, TikTok AI-generated content)
    #[arg(long)]
    synthetic: bool,
    /// Abort unless the signed-in YouTube channel has this ID
    #[arg(long)]
    expect_channel: Option<String>,
    /// Abort unless the signed-in TikTok account is this @username
    #[arg(long)]
    expect_tiktok: Option<String>,
    /// Print each target's request without preflight checks or prompts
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

/// `auth` 인자 조합 검사: `--analytics` 는 YouTube 전용이다.
fn check_auth_args(a: &AuthArgs) -> Result<()> {
    if a.analytics && a.p.platform != Platform::Youtube {
        return Err(CliError::usage(lang::tr(
            "--analytics 는 YouTube 에서만 쓸 수 있습니다",
            "--analytics is only available for YouTube",
        )));
    }
    Ok(())
}

/// `videos --limit` 범위 검사. 네트워크 호출 전에 한다.
fn check_videos_limit(limit: usize) -> Result<()> {
    if (1..=500).contains(&limit) {
        return Ok(());
    }
    Err(CliError::usage(lang::tr(
        format!("--limit 는 1~500 사이여야 합니다 (받은 값: {limit})"),
        format!("--limit must be between 1 and 500 (got {limit})"),
    )))
}

fn videos(profile: &str, limit: usize, expect: Option<&str>) -> Result<Value> {
    check_videos_limit(limit)?;
    let yt = signed_in(profile)?;
    let ch = yt.check_channel(expect)?;
    let list = yt.list_videos(limit)?;
    let mut m = ch;
    m.insert("videos".into(), Value::Array(list));
    Ok(with_profile(profile, m))
}

fn with_profile(profile: &str, mut m: Map<String, Value>) -> Value {
    m.insert("profile".into(), json!(profile));
    Value::Object(m)
}

/// 토큰에 분석 권한이 없으면 안내와 함께 exit 3. 네트워크를 쓰기 전에 확인한다.
pub fn require_analytics(token: &oauth::Token, profile: &str) -> Result<()> {
    if token.has_analytics() {
        return Ok(());
    }
    Err(CliError::auth(lang::tr(
        format!(
            "이 프로필에는 분석 권한이 없습니다. 실행: upcast auth --profile {profile} --analytics"
        ),
        format!(
            "This profile has no analytics access. Run: upcast auth --profile {profile} --analytics"
        ),
    )))
}

/// YouTube Analytics 는 태평양 시간 날짜를 쓰므로 "오늘"은 UTC 에서 8시간을 뺀 날짜로 잡는다.
fn analytics_today(now: DateTime<Utc>) -> NaiveDate {
    (now - ChronoDuration::hours(8)).date_naive()
}

/// 기본 기간: 게시일(태평양 시간 날짜, `analytics_today` 와 같은 기준) ~ `today`. 게시일이 오늘보다 뒤(예약 영상)면 시작을 오늘로 맞춘다.
fn default_range(published_at: &str, today: NaiveDate) -> Result<(String, String)> {
    let published = DateTime::parse_from_rfc3339(published_at)
        .map(|d| (d.to_utc() - ChronoDuration::hours(8)).date_naive())
        .map_err(|_| {
            CliError::api(lang::tr(
                format!("영상 게시일을 읽지 못했습니다: {published_at}"),
                format!("Could not read the video's publish date: {published_at}"),
            ))
        })?;
    Ok((
        published.min(today).format("%Y-%m-%d").to_string(),
        today.format("%Y-%m-%d").to_string(),
    ))
}

fn parse_day(flag: &str, s: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
        CliError::usage(lang::tr(
            format!("{flag} 는 YYYY-MM-DD 형식이어야 합니다 (받은 값: {s})"),
            format!("{flag} must be in YYYY-MM-DD format (got {s})"),
        ))
    })
}

/// `--start`/`--end` 를 검사하고, 빠진 쪽은 기본 기간으로 채운다. 형식이 틀리거나 start > end 면 exit 2.
fn resolve_range(
    published_at: &str,
    today: NaiveDate,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<(String, String)> {
    let start = start.map(|s| parse_day("--start", s)).transpose()?;
    let end = end.map(|s| parse_day("--end", s)).transpose()?;
    let fmt = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    let start_given = start.is_some();
    // 게시일은 --start 가 빠졌을 때만 필요하다. --start 가 있으면 publishedAt 을 읽지 않는다.
    let start = match start {
        Some(s) => fmt(s),
        None => default_range(published_at, today)?.0,
    };
    let end = end.map_or_else(|| fmt(today), fmt);
    // YYYY-MM-DD 는 문자열 순서가 날짜 순서와 같다
    if start > end {
        if !start_given {
            return Err(CliError::usage(lang::tr(
                format!(
                    "종료일({end})이 영상 게시일({start})보다 이릅니다. --start 를 주지 않으면 시작일은 게시일입니다"
                ),
                format!(
                    "The end date ({end}) is before the video's publish date ({start}), which is the default start when --start is not given"
                ),
            )));
        }
        return Err(CliError::usage(lang::tr(
            format!("시작일({start})이 종료일({end})보다 늦습니다"),
            format!("The start date ({start}) is after the end date ({end})"),
        )));
    }
    Ok((start, end))
}

/// 길이(초). 0 은 라이브·예정 영상이 보고하는 값이라 모르는 것으로 본다.
fn report_duration(iso: &str) -> Option<u64> {
    body::iso_duration_seconds(iso).filter(|&s| s > 0)
}

fn analytics_report(
    profile: &str,
    video_id: &str,
    expect: Option<&str>,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<Value> {
    // 네트워크 전에 확인: 토큰·분석 권한·날짜 형식
    start.map(|s| parse_day("--start", s)).transpose()?;
    end.map(|s| parse_day("--end", s)).transpose()?;
    let token = oauth::load_youtube_token(profile)?;
    require_analytics(&token, profile)?;

    let http = http()?;
    let access = oauth::access_token(&http, profile)?;
    let yt = YouTube::new(http.clone(), access.clone());
    let ch = yt.check_channel(expect)?;
    let video = yt.video(video_id, "snippet,contentDetails")?;
    if video["snippet"]["channelId"] != ch["channel_id"] {
        return Err(CliError::api(lang::tr(
            "이 영상은 로그인한 채널의 영상이 아닙니다",
            "This video is not on the signed-in channel",
        )));
    }
    let duration = video["contentDetails"]["duration"]
        .as_str()
        .and_then(report_duration);
    let (start, end) = resolve_range(
        video["snippet"]["publishedAt"].as_str().unwrap_or(""),
        analytics_today(Utc::now()),
        start,
        end,
    )?;
    let report = analytics::Analytics::new(http, access, profile.to_string())
        .video_report(video_id, &start, &end, duration)?;

    let mut out = Map::new();
    out.insert("profile".into(), json!(profile));
    out.insert("video_id".into(), json!(video_id));
    out.insert("title".into(), video["snippet"]["title"].clone());
    out.insert("duration_seconds".into(), json!(duration));
    if let Value::Object(m) = report {
        out.extend(m);
    }
    Ok(Value::Object(out))
}

fn upload(a: &UploadArgs) -> Result<Value> {
    let video = config::expand_home(&a.video);
    if !video.is_file() {
        return Err(CliError::usage(lang::tr(
            format!("영상 파일이 없습니다: {}", video.display()),
            format!("Video file not found: {}", video.display()),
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
        return Err(CliError::usage(lang::tr(
            format!("썸네일 파일이 없습니다: {}", t.display()),
            format!("Thumbnail file not found: {}", t.display()),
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
        for msg in body::shorts_warnings(w, h, d) {
            warn(&msg);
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
        "{} {} ({})",
        lang::tr("채널:", "Channel:"),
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
        warn(&lang::tr(
            "비공개 영상에는 댓글을 달 수 없어 건너뜁니다. 공개 범위를 바꾼 뒤 `upcast comment`로 다세요.",
            "Comments cannot be posted on private videos, so it was skipped. Change the privacy, then run `upcast comment`.",
        ));
        result.insert("comment".into(), json!("skipped (private video)"));
    } else if let Some(text) = &a.comment {
        match yt.comment(ch["channel_id"].as_str().unwrap_or(""), &vid, text) {
            Ok(id) => {
                result.insert("comment_id".into(), json!(id));
            }
            Err(e) => {
                warn(&lang::tr(
                    format!("댓글 작성 실패 — {e}"),
                    format!("Failed to post the comment - {e}"),
                ));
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
        return Err(CliError::usage(lang::tr(
            "YouTube 에 올리려면 --privacy (또는 --privacy-youtube) 가 필요합니다",
            "--privacy (or --privacy-youtube) is required to publish to YouTube",
        )));
    }
    Ok(())
}

fn publish(a: &PublishArgs) -> Result<(Value, i32)> {
    let video = config::expand_home(&a.video);
    if !video.is_file() {
        return Err(CliError::usage(lang::tr(
            format!("영상 파일이 없습니다: {}", video.display()),
            format!("Video file not found: {}", video.display()),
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
                return Err(CliError::usage(lang::tr(
                    format!(
                        "로그인된 플랫폼이 없습니다. `upcast auth --profile {} --platform youtube|tiktok` 로 먼저 로그인하세요",
                        a.p.profile
                    ),
                    format!(
                        "No platform is signed in. Sign in first with `upcast auth --profile {} --platform youtube|tiktok`",
                        a.p.profile
                    ),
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
                warn(&lang::tr(
                    format!("YouTube 에 올리지 않아 {flag} 는 무시합니다"),
                    format!("{flag} is ignored because this publish does not include YouTube"),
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
        for msg in body::shorts_warnings(w, h, d) {
            warn(&msg);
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
            check_auth_args(&a)?;
            let profile = &a.p.p.profile;
            let http = http()?;
            match a.p.platform {
                Platform::Youtube => {
                    let client = config::load_client()?;
                    let token = oauth::login(&http, &client, profile, a.analytics)?;
                    let analytics = token.has_analytics();
                    if a.analytics && !analytics {
                        warn(&lang::tr(
                            "분석 권한이 허용되지 않았습니다. 분석을 쓰려면 다시 로그인해 「YouTube Analytics」 항목을 체크하세요",
                            "Analytics access was not granted. To use analytics, sign in again and keep the YouTube Analytics box checked",
                        ));
                    }
                    let yt = YouTube::new(http, token.token.unwrap_or_default());
                    let mut v = youtube_identity(profile, &yt)?;
                    v["analytics"] = json!(analytics);
                    Ok(v)
                }
                Platform::Tiktok => {
                    let token = relay::login(&http, a.p.platform, profile)?;
                    let tt = TikTok::new(http, token.token.unwrap_or_default());
                    tiktok_identity(profile, &tt)
                }
            }
        }
        Cmd::Whoami(a) => match a.platform {
            Platform::Youtube => {
                let mut v = youtube_identity(&a.p.profile, &signed_in(&a.p.profile)?)?;
                v["analytics"] = json!(oauth::load_youtube_token(&a.p.profile)?.has_analytics());
                Ok(v)
            }
            Platform::Tiktok => {
                let http = http()?;
                let token = relay::access_token(&http, a.platform, &a.p.profile)?;
                tiktok_identity(&a.p.profile, &TikTok::new(http, token))
            }
        },
        Cmd::Profiles => Ok(profiles::list_default()),
        Cmd::Upload(a) => upload(&a),
        Cmd::Videos {
            p,
            limit,
            expect_channel,
        } => videos(&p.profile, limit, expect_channel.as_deref()),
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
        Cmd::Analytics {
            p,
            video_id,
            expect_channel,
            start,
            end,
        } => analytics_report(
            &p.profile,
            &video_id,
            expect_channel.as_deref(),
            start.as_deref(),
            end.as_deref(),
        ),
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
            log(&format!("{} {e}", lang::tr("오류:", "Error:")));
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

    fn parse_auth(extra: &[&str]) -> AuthArgs {
        let mut args = vec!["upcast", "auth", "--profile", "a"];
        args.extend_from_slice(extra);
        match Cli::try_parse_from(args).expect("auth 인자").cmd {
            Cmd::Auth(a) => a,
            _ => panic!("Auth 여야 함"),
        }
    }

    #[test]
    fn auth_analytics_flag_parses() {
        assert!(!parse_auth(&[]).analytics);
        assert!(parse_auth(&["--analytics"]).analytics);
        assert!(parse_auth(&["--platform", "youtube", "--analytics"]).analytics);
    }

    #[test]
    fn auth_analytics_is_youtube_only() {
        assert!(check_auth_args(&parse_auth(&["--analytics"])).is_ok());
        assert!(check_auth_args(&parse_auth(&["--platform", "tiktok"])).is_ok());
        let a = parse_auth(&["--platform", "tiktok", "--analytics"]);
        let e = check_auth_args(&a).unwrap_err();
        assert_eq!(e.code, 2);
        assert!(e.msg.contains("--analytics"), "{}", e.msg);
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

    #[test]
    fn videos_limit_range() {
        for ok in [1, 50, 500] {
            assert!(check_videos_limit(ok).is_ok(), "{ok}");
        }
        for bad in [0, 501, 10_000] {
            let e = check_videos_limit(bad).unwrap_err();
            assert_eq!(e.code, 2, "{bad}");
            assert!(e.msg.contains("--limit"), "{}", e.msg);
        }
    }

    #[test]
    fn videos_args_defaults() {
        let cli = Cli::try_parse_from(["upcast", "videos", "--profile", "p"]).unwrap();
        let Cmd::Videos {
            limit,
            expect_channel,
            ..
        } = cli.cmd
        else {
            panic!("Videos 여야 함")
        };
        assert_eq!(limit, 50);
        assert!(expect_channel.is_none());
    }

    fn token_with(scopes: &[&str]) -> oauth::Token {
        oauth::Token {
            token: None,
            refresh_token: None,
            expiry: None,
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            token_uri: None,
            account_id: None,
            account_name: None,
        }
    }

    #[test]
    fn require_analytics_checks_scope() {
        let base = token_with(&["a", "b"]);
        let e = require_analytics(&base, "m").unwrap_err();
        assert_eq!(e.code, error::EXIT_AUTH);
        assert!(e.msg.contains("--analytics"), "{}", e.msg);
        let full = token_with(&["a", "b", oauth::ANALYTICS_SCOPE]);
        assert!(require_analytics(&full, "m").is_ok());
    }

    fn day(s: &str) -> chrono::NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn default_range_is_publish_date_to_today() {
        let r = default_range("2026-12-01T12:00:00Z", day("2026-12-12")).unwrap();
        assert_eq!(r, ("2026-12-01".to_string(), "2026-12-12".to_string()));
        // 예약 영상처럼 게시일이 오늘보다 뒤면 시작을 오늘로 맞춘다
        let r = default_range("2027-01-01T00:00:00Z", day("2026-12-12")).unwrap();
        assert_eq!(r.0, "2026-12-12");
        // 게시 시각 03:00Z 는 태평양 시간으로 전날이다
        let r = default_range("2026-12-02T03:00:00Z", day("2026-12-12")).unwrap();
        assert_eq!(r.0, "2026-12-01");
        let r = default_range("2026-12-02T08:00:00Z", day("2026-12-12")).unwrap();
        assert_eq!(r.0, "2026-12-02");
        let e = default_range("garbage", day("2026-12-12")).unwrap_err();
        assert_eq!(e.code, error::EXIT_API);
    }

    #[test]
    fn resolve_range_ignores_published_at_when_both_flags_given() {
        let today = day("2026-12-12");
        let r = resolve_range("garbage", today, Some("2026-12-01"), Some("2026-12-05")).unwrap();
        assert_eq!(r, ("2026-12-01".to_string(), "2026-12-05".to_string()));
        // --start 가 빠지면 게시일이 필요하므로 여전히 실패한다
        assert!(resolve_range("garbage", today, None, Some("2026-12-05")).is_err());
        let r = resolve_range("garbage", today, Some("2026-12-01"), None).unwrap();
        assert_eq!(r, ("2026-12-01".to_string(), "2026-12-12".to_string()));
    }

    #[test]
    fn resolve_range_validates_dates() {
        let today = day("2026-12-12");
        let pub_at = "2026-12-01T12:00:00Z";
        let r = resolve_range(pub_at, today, Some("2026-12-05"), None).unwrap();
        assert_eq!(r, ("2026-12-05".to_string(), "2026-12-12".to_string()));
        let r = resolve_range(pub_at, today, None, Some("2026-12-08")).unwrap();
        assert_eq!(r, ("2026-12-01".to_string(), "2026-12-08".to_string()));
        let r = resolve_range(pub_at, today, Some("2026-12-03"), Some("2026-12-03")).unwrap();
        assert_eq!(r.0, r.1);

        for bad in ["2026/12/01", "20261201", "2026-13-01", "abc", ""] {
            let e = resolve_range(pub_at, today, Some(bad), None).unwrap_err();
            assert_eq!(e.code, error::EXIT_USAGE, "{bad}");
            assert!(e.msg.contains("--start"), "{}", e.msg);
            let e = resolve_range(pub_at, today, None, Some(bad)).unwrap_err();
            assert_eq!(e.code, error::EXIT_USAGE, "{bad}");
            assert!(e.msg.contains("--end"), "{}", e.msg);
        }
        let e = resolve_range(pub_at, today, Some("2026-12-10"), Some("2026-12-09")).unwrap_err();
        assert_eq!(e.code, error::EXIT_USAGE);
        // --end 만 주고 기본 시작(게시일)보다 이르면 그 사실을 알린다
        let e = resolve_range(pub_at, today, None, Some("2026-11-30")).unwrap_err();
        assert_eq!(e.code, error::EXIT_USAGE);
        assert!(e.msg.contains("2026-12-01"), "{}", e.msg);
        // 기본 끝(오늘)보다 늦은 --start 도 start > end
        let e = resolve_range(pub_at, today, Some("2026-12-20"), None).unwrap_err();
        assert_eq!(e.code, error::EXIT_USAGE);
    }

    #[test]
    fn analytics_today_is_pacific_date() {
        let t = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().to_utc();
        assert_eq!(
            analytics_today(t("2026-12-12T07:59:00Z")),
            day("2026-12-11")
        );
        assert_eq!(
            analytics_today(t("2026-12-12T08:00:00Z")),
            day("2026-12-12")
        );
    }

    #[test]
    fn report_duration_treats_zero_as_unknown() {
        assert_eq!(report_duration("PT1M5S"), Some(65));
        assert_eq!(report_duration("P0D"), None);
        assert_eq!(report_duration("nonsense"), None);
    }

    #[test]
    fn analytics_args_parse() {
        let cli = Cli::try_parse_from(["upcast", "analytics", "abc", "--profile", "m"]).unwrap();
        let Cmd::Analytics {
            video_id,
            start,
            end,
            expect_channel,
            ..
        } = cli.cmd
        else {
            panic!("Analytics 여야 함")
        };
        assert_eq!(video_id, "abc");
        assert!(start.is_none() && end.is_none() && expect_channel.is_none());
        assert!(
            Cli::try_parse_from([
                "upcast",
                "analytics",
                "abc",
                "--profile",
                "m",
                "--start",
                "2026-12-01",
                "--end",
                "2026-12-02",
                "--expect-channel",
                "UCx",
            ])
            .is_ok()
        );
    }
}
