//! 틱톡 게시 확인처럼 사람이 읽는 안내의 언어. 기본은 영어이고, `UPCAST_LANG=ko` 일 때만 한국어.
//! (틱톡 심사자가 읽을 수 있도록 영어가 기본이다.)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ko,
    En,
}

impl Lang {
    /// `UPCAST_LANG` 을 본다. 없으면 영어.
    pub fn detect() -> Lang {
        Lang::from_setting(&std::env::var("UPCAST_LANG").unwrap_or_default())
    }

    /// "ko", "ko_KR" 등은 한국어, 그 외(빈 값 포함)는 영어.
    pub fn from_setting(value: &str) -> Lang {
        if value.trim().to_ascii_lowercase().starts_with("ko") {
            Lang::Ko
        } else {
            Lang::En
        }
    }

    /// 업로드 진행률 한 줄. 예: "Uploading 40%" / "업로드 40%"
    pub fn progress(self, pct: u64) -> String {
        match self {
            Lang::Ko => format!("업로드 {pct}%"),
            Lang::En => format!("Uploading {pct}%"),
        }
    }

    /// 언어에 맞는 문자열을 고른다.
    pub fn pick<'a>(self, ko: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Ko => ko,
            Lang::En => en,
        }
    }
}

/// 현재 언어(`UPCAST_LANG`)에 맞는 문자열을 만든다. 영어가 기본.
pub fn tr(ko: impl Into<String>, en: impl Into<String>) -> String {
    match Lang::detect() {
        Lang::Ko => ko.into(),
        Lang::En => en.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_setting() {
        assert_eq!(Lang::from_setting("ko_KR.UTF-8"), Lang::Ko);
        assert_eq!(Lang::from_setting("ko"), Lang::Ko);
    }

    #[test]
    fn progress_text() {
        assert_eq!(Lang::En.progress(40), "Uploading 40%");
        assert_eq!(Lang::Ko.progress(100), "업로드 100%");
    }

    #[test]
    fn default_is_english() {
        assert_eq!(Lang::from_setting("en_US.UTF-8"), Lang::En);
        assert_eq!(Lang::from_setting("C"), Lang::En);
        assert_eq!(Lang::from_setting(""), Lang::En);
    }

    #[test]
    fn tr_matches_detect() {
        // 환경 변수는 건드리지 않고, 현재 감지된 언어와 일치하는지만 본다.
        let expected = match Lang::detect() {
            Lang::Ko => "한",
            Lang::En => "en",
        };
        assert_eq!(tr("한", "en"), expected);
        assert_eq!(tr(String::from("한"), String::from("en")), expected);
    }
}
