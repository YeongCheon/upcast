//! 설정 폴더: OAuth 클라이언트 파일과 프로필별 토큰.
//!
//! 기본 위치는 `~/.config/upcast`, `UPCAST_CONFIG_DIR` 로 바꿀 수 있다.
use crate::error::{CliError, Result};
use crate::lang::tr;
use crate::platform::Platform;
use serde::Deserialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("UPCAST_CONFIG_DIR") {
        return expand_home(Path::new(&dir));
    }
    home().join(".config").join("upcast")
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn expand_home(p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home().join(rest),
        Err(_) => p.to_path_buf(),
    }
}

pub fn valid_profile(profile: &str) -> bool {
    !profile.is_empty()
        && profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn check_profile(profile: &str) -> Result<()> {
    if valid_profile(profile) {
        return Ok(());
    }
    Err(CliError::usage(tr(
        format!("프로필 이름은 영문·숫자·-·_ 만 쓸 수 있습니다: {profile:?}"),
        format!("Profile names may only contain letters, digits, - and _: {profile:?}"),
    )))
}

/// 플랫폼별 토큰 파일: `tokens/{platform}/{profile}.json`.
pub fn token_path(platform: Platform, profile: &str) -> Result<PathBuf> {
    check_profile(profile)?;
    Ok(config_dir()
        .join("tokens")
        .join(platform.as_str())
        .join(format!("{profile}.json")))
}

/// 플랫폼 구분이 없던 시절의 YouTube 토큰 경로: `tokens/{profile}.json`.
pub fn legacy_token_path(profile: &str) -> Result<PathBuf> {
    check_profile(profile)?;
    Ok(config_dir().join("tokens").join(format!("{profile}.json")))
}

/// Google Cloud 콘솔에서 내려받은 "데스크톱 앱" OAuth 클라이언트.
#[derive(Debug, Clone, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub client_secret: String,
    #[serde(default = "default_auth_uri")]
    pub auth_uri: String,
    #[serde(default = "default_token_uri")]
    pub token_uri: String,
}

fn default_auth_uri() -> String {
    "https://accounts.google.com/o/oauth2/auth".into()
}
fn default_token_uri() -> String {
    "https://oauth2.googleapis.com/token".into()
}

#[derive(Deserialize)]
struct ClientFile {
    installed: Option<Client>,
    web: Option<Client>,
}

/// 배포 바이너리는 빌드할 때 넣은 Upcast 공식 클라이언트를 쓴다.
/// 데스크톱(installed) 클라이언트의 secret은 Google도 비밀로 보지 않는다.
const BUILTIN_CLIENT_ID: Option<&str> = option_env!("UPCAST_CLIENT_ID");
const BUILTIN_CLIENT_SECRET: Option<&str> = option_env!("UPCAST_CLIENT_SECRET");

/// `client.json`이 있으면 그것을, 없으면 내장 클라이언트를 쓴다.
pub fn load_client() -> Result<Client> {
    let path = config_dir().join("client.json");
    match fs::read_to_string(&path) {
        Ok(text) => {
            parse_client(&text).map_err(|e| CliError::usage(format!("{}: {e}", path.display())))
        }
        Err(_) => builtin_client().ok_or_else(|| {
            CliError::usage(tr(
                format!(
                    "OAuth 클라이언트가 없습니다. 이 빌드에는 내장 클라이언트가 없으니 {} 에 client.json 을 두세요",
                    path.display()
                ),
                format!(
                    "No OAuth client found. This build has no built-in client; put a client.json at {}",
                    path.display()
                ),
            ))
        }),
    }
}

fn builtin_client() -> Option<Client> {
    match (BUILTIN_CLIENT_ID, BUILTIN_CLIENT_SECRET) {
        (Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => Some(Client {
            client_id: id.into(),
            client_secret: secret.into(),
            auth_uri: default_auth_uri(),
            token_uri: default_token_uri(),
        }),
        _ => None,
    }
}

pub fn parse_client(text: &str) -> std::result::Result<Client, String> {
    let f: ClientFile = serde_json::from_str(text).map_err(|e| {
        tr(
            format!("client.json 을 읽지 못했습니다: {e}"),
            format!("Could not read client.json: {e}"),
        )
    })?;
    f.installed.or(f.web).ok_or_else(|| {
        tr(
            "client.json 에 installed 클라이언트가 없습니다",
            "client.json has no \"installed\" client",
        )
    })
}

/// 본인만 읽을 수 있게 쓴다 (폴더 700, 파일 600).
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().expect("token path has a parent");
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let tmp = path.with_extension("json.tmp");
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp, path)?;
    }
    #[cfg(not(unix))]
    {
        let mut f = fs::File::create(path)?;
        f.write_all(text.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names() {
        assert!(valid_profile("minsim"));
        assert!(valid_profile("a-b_1"));
        assert!(!valid_profile(""));
        assert!(!valid_profile("../x"));
        assert!(!valid_profile("a b"));
    }

    #[test]
    fn token_path_rejects_bad_profile() {
        assert!(token_path(Platform::Youtube, "../x").is_err());
        assert!(token_path(Platform::Tiktok, "").is_err());
        assert!(legacy_token_path("../x").is_err());
    }

    #[test]
    fn client_file_installed() {
        let c = parse_client(
            r#"{"installed":{"client_id":"id","client_secret":"s","token_uri":"https://t"}}"#,
        )
        .unwrap();
        assert_eq!(c.client_id, "id");
        assert_eq!(c.token_uri, "https://t");
        assert_eq!(c.auth_uri, default_auth_uri());
        assert!(parse_client(r#"{"other":{}}"#).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_write_sets_modes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("upcast-test-{}", std::process::id()));
        let path = dir.join("tokens").join("p.json");
        write_private(&path, "{}").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
