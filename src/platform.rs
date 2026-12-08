//! 업로드 대상 플랫폼.
use crate::lang::tr;

#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Platform {
    Youtube,
    Tiktok,
}

impl Platform {
    pub const ALL: [Platform; 2] = [Platform::Youtube, Platform::Tiktok];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Youtube => "youtube",
            Self::Tiktok => "tiktok",
        }
    }
}

/// 쉼표로 구분된 플랫폼 목록을 읽는다. 공백은 무시하고, 중복은 빼고, 순서는 `Platform::ALL` 을 따른다.
pub fn parse_list(s: &str) -> Result<Vec<Platform>, String> {
    let names: Vec<&str> = s
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        return Err(tr(
            "플랫폼을 하나 이상 고른다 (youtube, tiktok)",
            "Choose at least one platform (youtube, tiktok)",
        ));
    }
    for name in &names {
        if !Platform::ALL.iter().any(|p| p.as_str() == *name) {
            return Err(tr(
                format!("알 수 없는 플랫폼: {name} (youtube, tiktok)"),
                format!("Unknown platform: {name} (youtube, tiktok)"),
            ));
        }
    }
    Ok(Platform::ALL
        .into_iter()
        .filter(|p| names.contains(&p.as_str()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_list_dedups_and_orders_by_all() {
        assert_eq!(
            parse_list("tiktok, youtube,tiktok"),
            Ok(vec![Platform::Youtube, Platform::Tiktok])
        );
    }

    #[test]
    fn parse_list_rejects_unknown_name() {
        let err = parse_list("instagram").unwrap_err();
        assert!(
            err.contains("instagram"),
            "the message should contain the name: {err}"
        );
    }

    #[test]
    fn parse_list_rejects_empty() {
        assert!(parse_list("").is_err());
    }
}
