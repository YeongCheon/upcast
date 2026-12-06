//! OAuth 2.0 설치형 앱 흐름: 루프백 리디렉션 + PKCE, 토큰 저장·갱신.
//!
//! 토큰 파일은 google-auth(파이썬)의 `Credentials.to_json()` 과 같은 필드 이름을 써서,
//! 예전 `ytup` 토큰도 그대로 읽는다.
use crate::config::{self, Client};
use crate::error::{CliError, Result};
use crate::log;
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

pub fn auth_url(client: &Client, redirect: &str, challenge: &str, state: &str) -> String {
    let mut u = url::Url::parse(&client.auth_uri).expect("auth_uri is a URL");
    u.query_pairs_mut()
        .append_pair("client_id", &client.client_id)
        .append_pair("redirect_uri", redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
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
        .ok_or("잘못된 요청")?;
    let u = url::Url::parse(&format!("http://localhost{target}")).map_err(|e| e.to_string())?;
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    if let Some(e) = q.get("error") {
        return Err(format!("로그인이 취소되었거나 거부되었습니다: {e}"));
    }
    if q.get("state").map(String::as_str) != Some(expected_state) {
        return Err("state 값이 맞지 않습니다".into());
    }
    q.get("code")
        .cloned()
        .ok_or_else(|| "code 가 없습니다".into())
}

fn open_browser(url: &str) {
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
pub fn login(http: &reqwest::blocking::Client, client: &Client, profile: &str) -> Result<Token> {
    let path = config::token_path(profile)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let redirect = format!("http://127.0.0.1:{}/", listener.local_addr()?.port());
    let (verifier, challenge) = pkce_pair();
    let state = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
    let url = auth_url(client, &redirect, &challenge, &state);

    log("브라우저에서 Google 계정과 업로드할 채널을 고르세요…");
    log(&format!(
        "브라우저가 열리지 않으면 이 주소를 여세요:\n{url}"
    ));
    if std::env::var_os("UPCAST_NO_BROWSER").is_none() {
        open_browser(&url);
    }

    let code = loop {
        let (mut stream, _) = listener.accept()?;
        stream
            .set_read_timeout(Some(StdDuration::from_secs(10)))
            .ok();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line)?;
        if !line.starts_with("GET /?") {
            // favicon 같은 다른 요청은 무시
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            continue;
        }
        let result = parse_callback(&line, &state);
        let msg = match &result {
            Ok(_) => "Upcast 로그인이 끝났습니다. 이 창을 닫고 터미널로 돌아가세요.",
            Err(_) => "Upcast 로그인에 실패했습니다. 터미널을 확인하세요.",
        };
        let html = format!(
            "<!doctype html><meta charset=utf-8><title>Upcast</title><p style=\"font:16px system-ui;margin:3rem\">{msg}</p>"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        break result.map_err(CliError::auth)?;
    };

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
    .map_err(|e| CliError::auth(format!("토큰 교환 실패: {e}")))?;
    let token = to_token(resp, None, client);
    save(&path, &token)?;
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

fn to_token(r: TokenResponse, old_refresh: Option<String>, client: &Client) -> Token {
    let expiry = Utc::now() + Duration::seconds(r.expires_in.unwrap_or(3600));
    Token {
        token: Some(r.access_token),
        refresh_token: r.refresh_token.or(old_refresh),
        expiry: Some(expiry.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()),
        scopes: r
            .scope
            .map(|s| s.split(' ').map(String::from).collect())
            .unwrap_or_else(|| SCOPES.map(String::from).to_vec()),
        token_uri: Some(client.token_uri.clone()),
    }
}

fn save(path: &std::path::Path, token: &Token) -> Result<()> {
    config::write_private(
        path,
        &serde_json::to_string_pretty(token).expect("token serializes"),
    )
}

/// 저장된 토큰을 읽고, 만료됐으면 갱신해서 돌려준다.
pub fn access_token(http: &reqwest::blocking::Client, profile: &str) -> Result<String> {
    let path = config::token_path(profile)?;
    let relogin = format!("로그인이 필요합니다: upcast auth --profile {profile}");
    let text = std::fs::read_to_string(&path).map_err(|_| CliError::auth(relogin.clone()))?;
    let token: Token = serde_json::from_str(&text).map_err(|_| CliError::auth(relogin.clone()))?;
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
    .map_err(|e| CliError::auth(format!("{relogin} (토큰 갱신 실패: {e})")))?;
    let new = to_token(resp, Some(refresh), &client);
    save(&path, &new)?;
    Ok(new.token.expect("new token has access token"))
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
        let u = url::Url::parse(&auth_url(&client(), "http://127.0.0.1:5/", "ch", "st")).unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "cid");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5/");
        assert_eq!(q["scope"], SCOPES.join(" "));
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["state"], "st");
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
}
