//! `upcast profiles`: 저장된 토큰 파일을 훑어 프로필별로 어떤 플랫폼에 로그인돼 있는지 보여 준다.
//! 네트워크는 쓰지 않는다. 채널·계정 이름은 로그인(`auth`)이나 `whoami` 때 토큰에 적어 둔 값이다.
use crate::config;
use crate::lang::tr;
use crate::oauth::Token;
use crate::platform::Platform;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// `tokens_dir` (보통 `~/.config/upcast/tokens`) 아래의 프로필을 이름순으로 돌려준다.
pub fn list(tokens_dir: &Path) -> Value {
    let mut profiles: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for platform in Platform::ALL {
        for (name, entry) in scan(&tokens_dir.join(platform.as_str()), platform) {
            profiles
                .entry(name)
                .or_default()
                .insert(platform.as_str().into(), entry);
        }
    }
    // 플랫폼 구분이 없던 시절의 YouTube 토큰: tokens/{profile}.json (새 경로에 없을 때만)
    for (name, entry) in scan(tokens_dir, Platform::Youtube) {
        profiles
            .entry(name)
            .or_default()
            .entry(Platform::Youtube.as_str())
            .or_insert(entry);
    }
    let list: Vec<Value> = profiles
        .into_iter()
        .map(|(name, platforms)| {
            let mut m = platforms;
            m.insert("profile".into(), json!(name));
            Value::Object(m)
        })
        .collect();
    json!({ "profiles": list })
}

/// 폴더 안의 `{profile}.json` 을 읽는다. 폴더가 없으면 빈 목록.
fn scan(dir: &Path, platform: Platform) -> Vec<(String, Value)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if !path.is_file() || path.extension().is_none_or(|x| x != "json") {
                return None;
            }
            let name = path.file_stem()?.to_str()?.to_string();
            if !config::valid_profile(&name) {
                return None;
            }
            let entry = match std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str::<Token>(&t).ok())
            {
                Some(t) => describe(platform, &t),
                None => json!({ "error": tr("토큰 파일을 읽지 못했습니다", "Could not read the token file") }),
            };
            Some((name, entry))
        })
        .collect()
}

/// 토큰에 적힌 계정 정보를 플랫폼에 맞는 이름으로 보여 준다. 모르면 null.
fn describe(platform: Platform, t: &Token) -> Value {
    match platform {
        Platform::Youtube => json!({
            "channel_id": t.account_id,
            "channel_title": t.account_name,
            "analytics": t.has_analytics(),
        }),
        Platform::Tiktok => json!({
            "open_id": t.account_id,
            "username": t.account_name,
        }),
    }
}

/// 기본 설정 폴더 기준 목록.
pub fn list_default() -> Value {
    list(&config::config_dir().join("tokens"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::ANALYTICS_SCOPE;
    use std::fs;

    fn token(id: Option<&str>, name: Option<&str>) -> String {
        json!({
            "token": "a", "refresh_token": "r", "expiry": null, "scopes": [],
            "account_id": id, "account_name": name,
        })
        .to_string()
    }

    fn token_with_scopes(scopes: &[&str]) -> String {
        json!({
            "token": "a", "refresh_token": "r", "expiry": null, "scopes": scopes,
            "account_id": "id", "account_name": "n",
        })
        .to_string()
    }

    #[test]
    fn analytics_flag_follows_youtube_scopes_only() {
        let d = dir("analytics");
        fs::create_dir_all(d.join("youtube")).unwrap();
        fs::create_dir_all(d.join("tiktok")).unwrap();
        fs::write(
            d.join("youtube/with.json"),
            token_with_scopes(&[
                "https://www.googleapis.com/auth/youtube.upload",
                ANALYTICS_SCOPE,
            ]),
        )
        .unwrap();
        fs::write(
            d.join("youtube/without.json"),
            token_with_scopes(&["https://www.googleapis.com/auth/youtube.upload"]),
        )
        .unwrap();
        fs::write(
            d.join("tiktok/with.json"),
            token_with_scopes(&[ANALYTICS_SCOPE]),
        )
        .unwrap();
        let v = list(&d);
        assert_eq!(v["profiles"][0]["profile"], "with");
        assert_eq!(v["profiles"][0]["youtube"]["analytics"], true);
        assert!(v["profiles"][0]["tiktok"].get("analytics").is_none());
        assert_eq!(v["profiles"][1]["profile"], "without");
        assert_eq!(v["profiles"][1]["youtube"]["analytics"], false);
        fs::remove_dir_all(&d).unwrap();
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("upcast-profiles-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn empty_or_missing_dir() {
        let d = dir("missing");
        assert_eq!(list(&d), json!({ "profiles": [] }));
    }

    #[test]
    fn groups_platforms_by_profile_sorted() {
        let d = dir("group");
        fs::create_dir_all(d.join("youtube")).unwrap();
        fs::create_dir_all(d.join("tiktok")).unwrap();
        fs::write(
            d.join("youtube/travel.json"),
            token(Some("UC1"), Some("여행")),
        )
        .unwrap();
        fs::write(d.join("youtube/cooking.json"), token(None, None)).unwrap();
        fs::write(
            d.join("tiktok/travel.json"),
            token(Some("oid"), Some("trip")),
        )
        .unwrap();
        fs::write(d.join("tiktok/notes.txt"), "x").unwrap();
        fs::write(d.join("tiktok/bad name.json"), token(None, None)).unwrap();
        let v = list(&d);
        assert_eq!(
            v,
            json!({ "profiles": [
                { "profile": "cooking",
                  "youtube": { "channel_id": null, "channel_title": null, "analytics": false } },
                { "profile": "travel",
                  "youtube": { "channel_id": "UC1", "channel_title": "여행", "analytics": false },
                  "tiktok": { "open_id": "oid", "username": "trip" } },
            ]})
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn legacy_youtube_token_only_when_no_new_one() {
        let d = dir("legacy");
        fs::create_dir_all(d.join("youtube")).unwrap();
        fs::write(d.join("old.json"), token(Some("UCold"), None)).unwrap();
        fs::write(d.join("both.json"), token(Some("UClegacy"), None)).unwrap();
        fs::write(d.join("youtube/both.json"), token(Some("UCnew"), None)).unwrap();
        let v = list(&d);
        assert_eq!(v["profiles"][0]["profile"], "both");
        assert_eq!(v["profiles"][0]["youtube"]["channel_id"], "UCnew");
        assert_eq!(v["profiles"][1]["profile"], "old");
        assert_eq!(v["profiles"][1]["youtube"]["channel_id"], "UCold");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unreadable_token_is_reported() {
        let d = dir("broken");
        fs::create_dir_all(d.join("tiktok")).unwrap();
        fs::write(d.join("tiktok/x.json"), "{not json").unwrap();
        let v = list(&d);
        assert_eq!(
            v["profiles"][0]["tiktok"]["error"],
            tr(
                "토큰 파일을 읽지 못했습니다",
                "Could not read the token file"
            )
        );
        fs::remove_dir_all(&d).unwrap();
    }
}
