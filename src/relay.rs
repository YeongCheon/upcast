//! 중계 Worker(`upcast-auth`)를 거치는 로그인·갱신. 틱톡은 client secret 이 필요해서 CLI 가 직접 토큰을 교환하지 않는다.
//!
//! 흐름: 루프백 포트를 열고 → 브라우저로 `{base}/tiktok/start` 를 열면 → Worker 가 틱톡 로그인을 거쳐
//! `http://127.0.0.1:{port}/?h=..&state=..` 로 돌려보내고 → CLI 가 `h` 와 PKCE verifier 로 `{base}/redeem` 에서 토큰을 받는다.
use crate::config;
use crate::error::{CliError, Result};
use crate::lang::{Lang, tr};
use crate::log;
use crate::oauth::{self, Token};
use crate::platform::Platform;
use crate::tiktok::TikTok;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use std::net::TcpListener;

const DEFAULT_AUTH_URL: &str = "https://upcast.enviest.com/auth";

/// 중계 Worker 의 기준 주소. `UPCAST_AUTH_URL` 로 바꿀 수 있고 끝의 `/` 는 뗀다.
pub fn auth_base() -> String {
    std::env::var("UPCAST_AUTH_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_AUTH_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// 루프백 요청 첫 줄에서 Worker 가 준 일회용 코드 `h` 를 꺼낸다.
pub fn parse_relay_callback(
    request_line: &str,
    state: &str,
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
    if q.get("state").map(String::as_str) != Some(state) {
        return Err(tr("state 값이 맞지 않습니다", "State value mismatch"));
    }
    q.get("h")
        .cloned()
        .ok_or_else(|| tr("h 가 없습니다", "Missing parameter h"))
}

pub fn start_url(
    base: &str,
    platform: Platform,
    port: u16,
    challenge: &str,
    state: &str,
) -> String {
    let mut u = url::Url::parse(&format!("{base}/{}/start", platform.as_str()))
        .expect("auth base is a URL");
    u.query_pairs_mut()
        .append_pair("port", &port.to_string())
        .append_pair("challenge", challenge)
        .append_pair("state", state);
    u.into()
}

/// 틱톡 토큰 응답(`access_token`, `expires_in`, `scope` 는 쉼표 구분, `open_id`)을 저장 형식으로 바꾼다.
pub fn token_from_tiktok(v: &Value) -> std::result::Result<Token, String> {
    let access = v["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| tr("access_token 이 없습니다", "Missing access_token"))?;
    let expires_in = v["expires_in"]
        .as_i64()
        .ok_or_else(|| tr("expires_in 이 없습니다", "Missing expires_in"))?;
    let expiry = Utc::now() + Duration::seconds(expires_in);
    Ok(Token {
        token: Some(access.to_string()),
        refresh_token: v["refresh_token"].as_str().map(String::from),
        expiry: Some(expiry.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()),
        scopes: v["scope"]
            .as_str()
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        token_uri: Some(format!("{}/tiktok/refresh", auth_base())),
        account_id: v["open_id"].as_str().map(String::from),
        account_name: None,
    })
}

/// Worker 응답을 JSON 으로 읽는다. 실패하면 `error` 필드나 상태 코드를 담은 메시지를 돌려준다.
fn read_relay_json(r: reqwest::blocking::Response) -> std::result::Result<Value, String> {
    let status = r.status();
    let text = r.text().map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status.is_success() && v.get("error").is_none() {
        return Ok(v);
    }
    Err(match v["error"].as_str() {
        Some(e) => format!("{e} {}", v["error_description"].as_str().unwrap_or(""))
            .trim()
            .to_string(),
        None => format!("HTTP {status}"),
    })
}

/// 브라우저로 로그인해 새 틱톡 토큰을 받고 저장한다.
pub fn login(http: &reqwest::blocking::Client, platform: Platform, profile: &str) -> Result<Token> {
    if platform != Platform::Tiktok {
        return Err(CliError::usage(tr(
            "중계 로그인은 tiktok 에만 쓴다",
            "Relay login is only used for tiktok",
        )));
    }
    config::token_path(platform, profile)?; // 프로필 이름을 브라우저를 열기 전에 검사한다.
    let base = auth_base();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (verifier, challenge) = oauth::pkce_pair();
    let state = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
    let url = start_url(&base, platform, port, &challenge, &state);

    match Lang::detect() {
        Lang::Ko => {
            log("브라우저에서 TikTok 계정으로 로그인하세요…");
            log(&format!(
                "브라우저가 열리지 않으면 이 주소를 여세요:\n{url}"
            ));
        }
        Lang::En => {
            log("Log in with your TikTok account in the browser…");
            log(&format!(
                "If the browser does not open, open this URL:\n{url}"
            ));
        }
    }
    if std::env::var_os("UPCAST_NO_BROWSER").is_none() {
        oauth::open_browser(&url);
    }

    let h = oauth::wait_for_callback(listener, |line| parse_relay_callback(line, &state))?;

    let resp = http
        .post(format!("{base}/redeem"))
        .json(&json!({ "h": h, "verifier": verifier }))
        .send()
        .map_err(|e| e.to_string())
        .and_then(read_relay_json)
        .map_err(|e| {
            CliError::auth(tr(
                format!("토큰 교환 실패: {e}"),
                format!("Token exchange failed: {e}"),
            ))
        })?;
    let mut token = token_from_tiktok(&resp).map_err(|e| {
        CliError::auth(tr(
            format!("토큰 응답 오류: {e}"),
            format!("Invalid token response: {e}"),
        ))
    })?;

    // 계정 이름은 video.publish 로 부르는 creator_info 의 username 이다 (user.info.basic 만으로는 비어 있다).
    let access = token.token.clone().unwrap_or_default();
    match TikTok::new(http.clone(), access).creator_info() {
        Ok(c) => token.account_name = Some(c.username),
        Err(e) => log(&tr(
            format!("경고: 계정 이름을 가져오지 못했습니다 — {e}"),
            format!("Warning: could not fetch the account name - {e}"),
        )),
    }
    oauth::save_token(platform, profile, &token)?;
    Ok(token)
}

fn refresh_failed(relogin: &str, e: &str) -> CliError {
    CliError::auth(tr(
        format!("{relogin} (토큰 갱신 실패: {e})"),
        format!("{relogin} (token refresh failed: {e})"),
    ))
}

/// 저장된 틱톡 토큰을 읽고, 만료됐으면 Worker 로 갱신해서 액세스 토큰을 돌려준다.
pub fn access_token(
    http: &reqwest::blocking::Client,
    platform: Platform,
    profile: &str,
) -> Result<String> {
    config::token_path(platform, profile)?;
    let relogin = tr(
        format!(
            "로그인이 필요합니다: upcast auth --platform {} --profile {profile}",
            platform.as_str()
        ),
        format!(
            "Login required: upcast auth --platform {} --profile {profile}",
            platform.as_str()
        ),
    );
    let token = oauth::load_token(platform, profile)
        .ok()
        .flatten()
        .ok_or_else(|| CliError::auth(relogin.clone()))?;
    if token.is_fresh(Utc::now()) {
        return Ok(token.token.expect("fresh token has access token"));
    }
    let Some(refresh) = token.refresh_token.clone() else {
        return Err(CliError::auth(relogin));
    };
    let resp = http
        .post(format!("{}/{}/refresh", auth_base(), platform.as_str()))
        .json(&json!({ "refresh_token": refresh }))
        .send()
        .map_err(|e| e.to_string())
        .and_then(read_relay_json)
        .map_err(|e| refresh_failed(&relogin, &e))?;
    let mut new = token_from_tiktok(&resp).map_err(|e| refresh_failed(&relogin, &e))?;
    new.refresh_token = new.refresh_token.or(Some(refresh));
    new.account_id = new.account_id.or(token.account_id);
    new.account_name = token.account_name;
    oauth::save_token(platform, profile, &new)?;
    Ok(new.token.expect("new token has access token"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `UPCAST_AUTH_URL` 은 프로세스 전역이라 이를 읽거나 바꾸는 테스트끼리 직렬화한다.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn parse_relay_callback_ok() {
        assert_eq!(
            parse_relay_callback("GET /?h=abc&state=s1 HTTP/1.1", "s1").unwrap(),
            "abc"
        );
    }

    #[test]
    fn parse_relay_callback_error() {
        let e =
            parse_relay_callback("GET /?error=access_denied&state=s1 HTTP/1.1", "s1").unwrap_err();
        assert!(e.contains("access_denied"), "{e}");
    }

    #[test]
    fn parse_relay_callback_state_mismatch() {
        assert!(parse_relay_callback("GET /?h=abc&state=s1 HTTP/1.1", "s2").is_err());
    }

    #[test]
    fn parse_relay_callback_missing_h() {
        assert!(parse_relay_callback("GET /?state=s1 HTTP/1.1", "s1").is_err());
    }

    #[test]
    fn start_url_shape() {
        let u = url::Url::parse(&start_url(
            "http://localhost:8787/auth",
            Platform::Tiktok,
            5000,
            "ch",
            "st",
        ))
        .unwrap();
        assert_eq!(u.path(), "/auth/tiktok/start");
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["port"], "5000");
        assert_eq!(q["challenge"], "ch");
        assert_eq!(q["state"], "st");
    }

    #[test]
    fn auth_base_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: ENV_LOCK 으로 직렬화되고, 이 환경 변수를 다루는 다른 테스트는 같은 잠금을 쓴다.
        unsafe { std::env::set_var("UPCAST_AUTH_URL", "http://localhost:8787/auth/") };
        let base = auth_base();
        unsafe { std::env::remove_var("UPCAST_AUTH_URL") };
        assert_eq!(base, "http://localhost:8787/auth");
        assert_eq!(auth_base(), "https://upcast.enviest.com/auth");
    }

    #[test]
    fn token_from_tiktok_maps_fields() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t = token_from_tiktok(&json!({
            "access_token": "a",
            "refresh_token": "r",
            "expires_in": 86400,
            "open_id": "o",
            "scope": "user.info.basic,video.publish",
        }))
        .unwrap();
        assert_eq!(t.token.as_deref(), Some("a"));
        assert_eq!(t.refresh_token.as_deref(), Some("r"));
        assert_eq!(t.scopes.len(), 2);
        assert_eq!(t.account_id.as_deref(), Some("o"));
        assert!(t.token_uri.as_ref().unwrap().ends_with("/tiktok/refresh"));
        assert!(t.is_fresh(Utc::now()));
    }

    #[test]
    fn token_from_tiktok_rejects_error_body() {
        assert!(token_from_tiktok(&json!({"error": "invalid_grant"})).is_err());
    }
}
