//! OAuth 2.0 설치형 앱 흐름: 루프백 리디렉션 + PKCE, 토큰 저장·갱신.
//!
//! 토큰 파일은 google-auth(파이썬)의 `Credentials.to_json()` 과 같은 필드 이름을 써서,
//! 예전 `ytup` 토큰도 그대로 읽는다.
use crate::config::{self, Client};
use crate::error::{CliError, Result};
use crate::lang::tr;
use crate::log;
use crate::platform::Platform;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration as StdDuration;

pub const SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/youtube.upload",
    "https://www.googleapis.com/auth/youtube.force-ssl",
];

/// YouTube Analytics 읽기 전용 스코프. `upcast auth --analytics` 로만 요청한다.
pub const ANALYTICS_SCOPE: &str = "https://www.googleapis.com/auth/yt-analytics.readonly";

/// 로그인에서 요청할 스코프. 기본은 업로드용 둘이고, `analytics` 면 분석 스코프를 더한다.
pub fn requested_scopes(analytics: bool) -> Vec<&'static str> {
    let mut v = SCOPES.to_vec();
    if analytics {
        v.push(ANALYTICS_SCOPE);
    }
    v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Token {
    /// 액세스 토큰 (google-auth 이름 그대로 `token`)
    pub token: Option<String>,
    pub refresh_token: Option<String>,
    /// 만료 시각(UTC). google-auth 는 시간대 없는 ISO 문자열로 쓴다.
    pub expiry: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_uri: Option<String>,
    /// 플랫폼 쪽 계정 식별자 (예: TikTok open_id). 옛 토큰에는 없다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// 사용자에게 보여줄 계정 이름.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
}

impl Token {
    fn expiry_time(&self) -> Option<DateTime<Utc>> {
        let s = self.expiry.as_deref()?;
        DateTime::parse_from_rfc3339(s)
            .map(|d| d.with_timezone(&Utc))
            .ok()
            .or_else(|| {
                NaiveDateTime::parse_from_str(s.trim_end_matches('Z'), "%Y-%m-%dT%H:%M:%S%.f")
                    .ok()
                    .map(|n| n.and_utc())
            })
    }

    /// 토큰이 YouTube Analytics 스코프를 갖고 있는지.
    pub fn has_analytics(&self) -> bool {
        self.scopes.iter().any(|s| s == ANALYTICS_SCOPE)
    }

    /// 1분 여유를 두고 아직 쓸 수 있는지.
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        self.token.is_some()
            && self
                .expiry_time()
                .is_some_and(|e| e - Duration::seconds(60) > now)
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<i64>,
    refresh_token: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
    error_description: Option<String>,
}

pub fn pkce_pair() -> (String, String) {
    let bytes: [u8; 32] = rand::random();
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub fn auth_url(
    client: &Client,
    redirect: &str,
    challenge: &str,
    state: &str,
    scopes: &[&str],
) -> String {
    let mut u = url::Url::parse(&client.auth_uri).expect("auth_uri is a URL");
    u.query_pairs_mut()
        .append_pair("client_id", &client.client_id)
        .append_pair("redirect_uri", redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", &scopes.join(" "))
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    u.into()
}

/// 루프백 요청 첫 줄(`GET /?code=..&state=.. HTTP/1.1`)에서 code 를 꺼낸다.
pub fn parse_callback(
    request_line: &str,
    expected_state: &str,
) -> std::result::Result<String, String> {
    let target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| tr("잘못된 요청", "Malformed request"))?;
    let u = url::Url::parse(&format!("http://localhost{target}")).map_err(|e| e.to_string())?;
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    if let Some(e) = q.get("error") {
        return Err(tr(
            format!("로그인이 취소되었거나 거부되었습니다: {e}"),
            format!("Login was cancelled or denied: {e}"),
        ));
    }
    if q.get("state").map(String::as_str) != Some(expected_state) {
        return Err(tr("state 값이 맞지 않습니다", "State value mismatch"));
    }
    q.get("code")
        .cloned()
        .ok_or_else(|| tr("code 가 없습니다", "Missing parameter code"))
}

/// 루프백 수신기: 브라우저가 돌아오는 요청 하나를 받아 `parse` 로 값을 꺼내고, 완료 안내 페이지를 돌려준다.
/// favicon 같은 다른 요청은 404 로 무시한다.
pub fn wait_for_callback(
    listener: TcpListener,
    parse: impl Fn(&str) -> std::result::Result<String, String>,
) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept()?;
        stream
            .set_read_timeout(Some(StdDuration::from_secs(10)))
            .ok();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line)?;
        if !line.starts_with("GET /?") {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            continue;
        }
        let result = parse(&line);
        let lang = crate::lang::Lang::detect();
        let msg = match &result {
            Ok(_) => lang.pick(
                "Upcast 로그인이 끝났습니다. 이 창을 닫고 터미널로 돌아가세요.",
                "Upcast login complete. You can close this window and return to the terminal.",
            ),
            Err(_) => lang.pick(
                "Upcast 로그인에 실패했습니다. 터미널을 확인하세요.",
                "Upcast login failed. Check the terminal.",
            ),
        };
        let html = format!(
            "<!doctype html><meta charset=utf-8><title>Upcast</title><p style=\"font:16px system-ui;margin:3rem\">{msg}</p>"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        return result.map_err(CliError::auth);
    }
}

pub fn open_browser(url: &str) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(url).status();
}

/// 브라우저로 로그인해 새 토큰을 받고 저장한다.
pub fn login(
    http: &reqwest::blocking::Client,
    client: &Client,
    profile: &str,
    analytics: bool,
) -> Result<Token> {
    config::token_path(Platform::Youtube, profile)?; // 프로필 이름을 브라우저를 열기 전에 검사한다.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let redirect = format!("http://127.0.0.1:{}/", listener.local_addr()?.port());
    let (verifier, challenge) = pkce_pair();
    let state = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
    let url = auth_url(
        client,
        &redirect,
        &challenge,
        &state,
        &requested_scopes(analytics),
    );

    log(&tr(
        "브라우저에서 Google 계정과 업로드할 채널을 고르세요…",
        "In the browser, choose your Google account and the channel to upload to…",
    ));
    log(&tr(
        format!("브라우저가 열리지 않으면 이 주소를 여세요:\n{url}"),
        format!("If the browser does not open, open this URL:\n{url}"),
    ));
    if std::env::var_os("UPCAST_NO_BROWSER").is_none() {
        open_browser(&url);
    }

    let code = wait_for_callback(listener, |line| parse_callback(line, &state))?;

    let resp = token_request(
        http,
        &client.token_uri,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
            ("code_verifier", &verifier),
        ],
    )
    .map_err(|e| {
        CliError::auth(tr(
            format!("토큰 교환 실패: {e}"),
            format!("Token exchange failed: {e}"),
        ))
    })?;
    let token = exchanged_token(resp, client, analytics);
    save_token(Platform::Youtube, profile, &token)?;
    Ok(token)
}

fn token_request(
    http: &reqwest::blocking::Client,
    uri: &str,
    form: &[(&str, &str)],
) -> std::result::Result<TokenResponse, String> {
    let r = http
        .post(uri)
        .form(form)
        .send()
        .map_err(|e| e.to_string())?;
    let status = r.status();
    let text = r.text().map_err(|e| e.to_string())?;
    if status.is_success() {
        serde_json::from_str(&text).map_err(|e| e.to_string())
    } else {
        Err(match serde_json::from_str::<OAuthError>(&text) {
            Ok(e) => format!("{} {}", e.error, e.error_description.unwrap_or_default())
                .trim()
                .to_string(),
            Err(_) => format!("HTTP {status}"),
        })
    }
}

/// 코드 교환 응답으로 토큰을 만든다. 응답에 `scope` 가 없으면 요청했던 스코프를 기록한다.
fn exchanged_token(resp: TokenResponse, client: &Client, analytics: bool) -> Token {
    let requested = requested_scopes(analytics)
        .into_iter()
        .map(String::from)
        .collect();
    to_token(resp, None, Some(requested), client)
}

/// 응답에 `scope` 가 없으면(갱신 응답이 흔히 그렇다) `old_scopes`, 그것도 없으면 기본 스코프를 쓴다.
fn to_token(
    r: TokenResponse,
    old_refresh: Option<String>,
    old_scopes: Option<Vec<String>>,
    client: &Client,
) -> Token {
    let expiry = Utc::now() + Duration::seconds(r.expires_in.unwrap_or(3600));
    Token {
        token: Some(r.access_token),
        refresh_token: r.refresh_token.or(old_refresh),
        expiry: Some(expiry.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()),
        scopes: r
            .scope
            .map(|s| s.split(' ').map(String::from).collect())
            .or(old_scopes)
            .unwrap_or_else(|| SCOPES.map(String::from).to_vec()),
        token_uri: Some(client.token_uri.clone()),
        account_id: None,
        account_name: None,
    }
}

/// 저장된 토큰을 읽는다. 없으면 `None`. YouTube 는 새 경로에 없을 때 옛 경로(`tokens/{profile}.json`)도 본다.
pub fn load_token(platform: Platform, profile: &str) -> Result<Option<Token>> {
    let mut paths = vec![config::token_path(platform, profile)?];
    if platform == Platform::Youtube {
        paths.push(config::legacy_token_path(profile)?);
    }
    for path in paths {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let token = serde_json::from_str(&text).map_err(|e| {
                    CliError::auth(tr(
                        format!("토큰 파일을 읽지 못했습니다 ({}): {e}", path.display()),
                        format!("Could not read the token file ({}): {e}", path.display()),
                    ))
                })?;
                return Ok(Some(token));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// 새 경로에 토큰을 쓴다. YouTube 면 옛 경로 파일은 지워 옮긴 것으로 친다.
pub fn save_token(platform: Platform, profile: &str, token: &Token) -> Result<()> {
    config::write_private(
        &config::token_path(platform, profile)?,
        &serde_json::to_string_pretty(token).expect("token serializes"),
    )?;
    if platform == Platform::Youtube {
        match std::fs::remove_file(config::legacy_token_path(profile)?) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn relogin_message(profile: &str) -> String {
    tr(
        format!("로그인이 필요합니다: upcast auth --profile {profile}"),
        format!("Login required: upcast auth --profile {profile}"),
    )
}

/// 저장된 YouTube 토큰을 갱신 없이 읽는다 (스코프를 미리 볼 때 쓴다). 없으면 로그인 안내 오류.
pub fn load_youtube_token(profile: &str) -> Result<Token> {
    config::token_path(Platform::Youtube, profile)?;
    load_token(Platform::Youtube, profile)
        .ok()
        .flatten()
        .ok_or_else(|| CliError::auth(relogin_message(profile)))
}

/// 저장된 토큰을 읽고, 만료됐으면 갱신해서 돌려준다.
pub fn access_token(http: &reqwest::blocking::Client, profile: &str) -> Result<String> {
    let token = load_youtube_token(profile)?;
    let relogin = relogin_message(profile);
    if token.is_fresh(Utc::now()) {
        return Ok(token.token.expect("fresh token has access token"));
    }
    let Some(refresh) = token.refresh_token.clone() else {
        return Err(CliError::auth(relogin));
    };
    let client = config::load_client()?;
    let resp = token_request(
        http,
        &client.token_uri,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
        ],
    )
    .map_err(|e| {
        CliError::auth(tr(
            format!("{relogin} (토큰 갱신 실패: {e})"),
            format!("{relogin} (token refresh failed: {e})"),
        ))
    })?;
    let mut new = to_token(resp, Some(refresh), Some(token.scopes.clone()), &client);
    new.account_id = token.account_id;
    new.account_name = token.account_name;
    save_token(Platform::Youtube, profile, &new)?;
    Ok(new.token.expect("new token has access token"))
}

/// 토큰 파일에 계정 ID와 이름을 적어 둔다 (`upcast profiles` 가 네트워크 없이 보여 준다).
/// 이미 같으면 쓰지 않는다. 토큰이 없으면 아무것도 하지 않는다.
pub fn remember_account(
    platform: Platform,
    profile: &str,
    id: Option<String>,
    name: Option<String>,
) -> Result<()> {
    let Some(mut token) = load_token(platform, profile)? else {
        return Ok(());
    };
    if token.account_id == id && token.account_name == name {
        return Ok(());
    }
    token.account_id = id;
    token.account_name = name;
    save_token(platform, profile, &token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Client {
        config::parse_client(r#"{"installed":{"client_id":"cid","client_secret":"sec"}}"#).unwrap()
    }

    #[test]
    fn pkce_challenge_is_sha256_of_verifier() {
        let (v, c) = pkce_pair();
        assert_eq!(v.len(), 43);
        assert_eq!(c, URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes())));
    }

    #[test]
    fn auth_url_has_required_params() {
        let u = url::Url::parse(&auth_url(
            &client(),
            "http://127.0.0.1:5/",
            "ch",
            "st",
            &requested_scopes(false),
        ))
        .unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "cid");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5/");
        assert_eq!(q["scope"], SCOPES.join(" "));
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["state"], "st");
    }

    #[test]
    fn default_scopes_unchanged() {
        assert_eq!(requested_scopes(false), SCOPES.to_vec());
        assert_eq!(requested_scopes(true).last(), Some(&ANALYTICS_SCOPE));
        assert_eq!(requested_scopes(true).len(), 3);
    }

    #[test]
    fn auth_url_scopes() {
        let u = auth_url(
            &client(),
            "http://127.0.0.1:1/",
            "c",
            "s",
            &requested_scopes(true),
        );
        let q: std::collections::HashMap<_, _> = url::Url::parse(&u)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert!(q["scope"].ends_with("yt-analytics.readonly"));
    }

    #[test]
    fn refresh_without_scope_keeps_old_scopes() {
        let r = TokenResponse {
            access_token: "a".into(),
            expires_in: Some(10),
            refresh_token: None,
            scope: None,
        };
        let old = vec![
            SCOPES[0].to_string(),
            SCOPES[1].to_string(),
            ANALYTICS_SCOPE.to_string(),
        ];
        let t = to_token(r, Some("r".into()), Some(old.clone()), &client());
        assert_eq!(t.scopes, old);
        assert!(t.has_analytics());
    }

    #[test]
    fn exchanged_token_without_scope_records_requested_scopes() {
        let r = || TokenResponse {
            access_token: "a".into(),
            expires_in: None,
            refresh_token: Some("r".into()),
            scope: None,
        };
        let t = exchanged_token(r(), &client(), true);
        assert!(t.has_analytics());
        assert_eq!(t.scopes.len(), 3);
        let t = exchanged_token(r(), &client(), false);
        assert!(!t.has_analytics());
        assert_eq!(t.scopes, SCOPES.map(String::from).to_vec());
    }

    #[test]
    fn to_token_defaults_to_base_scopes() {
        let r = TokenResponse {
            access_token: "a".into(),
            expires_in: None,
            refresh_token: None,
            scope: None,
        };
        let t = to_token(r, None, None, &client());
        assert_eq!(t.scopes, SCOPES.map(String::from).to_vec());
        assert!(!t.has_analytics());
    }

    #[test]
    fn load_youtube_token_requires_login() {
        with_config_dir("loadyt", |_| {
            let e = load_youtube_token("p").unwrap_err();
            assert!(e.to_string().contains("upcast auth --profile p"));
            assert!(load_youtube_token("../x").is_err());
            save_token(
                Platform::Youtube,
                "p",
                &serde_json::from_str(LEGACY_TOKEN).unwrap(),
            )
            .unwrap();
            assert_eq!(
                load_youtube_token("p").unwrap().refresh_token.as_deref(),
                Some("r")
            );
        });
    }

    #[test]
    fn callback_parsing() {
        assert_eq!(
            parse_callback("GET /?state=s&code=4%2Fabc HTTP/1.1", "s").unwrap(),
            "4/abc"
        );
        assert!(parse_callback("GET /?state=x&code=c HTTP/1.1", "s").is_err());
        assert!(
            parse_callback("GET /?error=access_denied&state=s HTTP/1.1", "s")
                .unwrap_err()
                .contains("access_denied")
        );
    }

    #[test]
    fn reads_google_auth_token_format() {
        let t: Token = serde_json::from_str(
            r#"{"token":"a","refresh_token":"r","token_uri":"https://oauth2.googleapis.com/token","client_id":"c","client_secret":"s","scopes":["x"],"universe_domain":"googleapis.com","account":"","expiry":"2030-01-01T00:00:00.123456Z"}"#,
        )
        .unwrap();
        assert!(t.is_fresh(Utc::now()));
        let naive = Token {
            expiry: Some("2000-01-01T00:00:00".into()),
            ..t.clone()
        };
        assert!(!naive.is_fresh(Utc::now()));
        let none = Token { expiry: None, ..t };
        assert!(!none.is_fresh(Utc::now()));
    }

    /// `UPCAST_CONFIG_DIR` 은 프로세스 전역이라 이를 바꾸는 테스트끼리 직렬화한다.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_config_dir(name: &str, f: impl FnOnce(&std::path::Path)) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("upcast-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: ENV_LOCK 으로 직렬화되고, 이 환경 변수를 바꾸는 다른 테스트가 없다.
        unsafe { std::env::set_var("UPCAST_CONFIG_DIR", &dir) };
        f(&dir);
        unsafe { std::env::remove_var("UPCAST_CONFIG_DIR") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    const LEGACY_TOKEN: &str = r#"{"token":"a","refresh_token":"r","token_uri":"https://oauth2.googleapis.com/token","client_id":"c","client_secret":"s","scopes":["x"],"expiry":"2030-01-01T00:00:00.123456Z"}"#;

    #[test]
    fn legacy_youtube_token_is_read_and_moved() {
        with_config_dir("legacy", |dir| {
            let legacy = dir.join("tokens").join("p.json");
            std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
            std::fs::write(&legacy, LEGACY_TOKEN).unwrap();

            let t = load_token(Platform::Youtube, "p").unwrap().unwrap();
            assert_eq!(t.refresh_token.as_deref(), Some("r"));

            save_token(Platform::Youtube, "p", &t).unwrap();
            let new = dir.join("tokens").join("youtube").join("p.json");
            assert!(new.exists());
            assert!(!legacy.exists());
            let again = load_token(Platform::Youtube, "p").unwrap().unwrap();
            assert_eq!(again.refresh_token.as_deref(), Some("r"));
        });
    }

    #[test]
    fn tiktok_has_no_legacy_fallback() {
        with_config_dir("nolegacy", |dir| {
            let legacy = dir.join("tokens").join("p.json");
            std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
            std::fs::write(&legacy, LEGACY_TOKEN).unwrap();
            assert!(load_token(Platform::Tiktok, "p").unwrap().is_none());
        });
    }

    #[test]
    fn token_account_fields_roundtrip() {
        let t: Token = serde_json::from_str(LEGACY_TOKEN).unwrap();
        assert_eq!(t.account_id, None);
        assert_eq!(t.account_name, None);
        let t = Token {
            account_id: Some("o1".into()),
            account_name: Some("이름".into()),
            ..t
        };
        let text = serde_json::to_string(&t).unwrap();
        let back: Token = serde_json::from_str(&text).unwrap();
        assert_eq!(back.account_id.as_deref(), Some("o1"));
        assert_eq!(back.account_name.as_deref(), Some("이름"));
        let none = serde_json::to_string(&Token {
            account_id: None,
            account_name: None,
            ..t
        })
        .unwrap();
        assert!(!none.contains("account_id") && !none.contains("account_name"));
    }
}
