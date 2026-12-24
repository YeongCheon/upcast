//! 틱톡 게시 직전의 대화형 확인. 계정 표시, 캡션 확인·수정, 영상 미리보기, 공개 범위 선택(기본값 없음), 상호작용·광고 콘텐츠 설정,
//! 음악 사용 동의 안내, 처리 시간 안내, 명시적 확인을 거친다 (TikTok Content Sharing Guidelines).
//! 기본은 영어이고 `UPCAST_LANG=ko` 면 한국어로 보여 준다(틱톡 심사자가 읽을 수 있게).
use crate::lang::Lang;
use crate::tiktok::{CreatorInfo, PostSettings};
use std::io::{BufRead, Write};

pub const MUSIC_USAGE_URL: &str =
    "https://www.tiktok.com/legal/page/global/music-usage-confirmation/en";
pub const BRANDED_CONTENT_URL: &str = "https://www.tiktok.com/legal/page/global/bc-policy/en";

/// 명령줄에서 이미 정해진 값. `privacy` 는 힌트로만 보여 주고, 공개 범위는 항상 사용자가 직접 고른다.
pub struct Preset {
    /// 틱톡 값, 예 "SELF_ONLY"
    pub privacy: Option<String>,
    pub caption: String,
    pub aigc: bool,
    pub cover_ms: Option<u64>,
    /// 예: "clip.mp4 (42s)"
    pub video_label: String,
}

/// 틱톡 캡션 최대 글자 수.
pub const CAPTION_MAX: usize = 2200;

pub enum Answer {
    Post(PostSettings),
    Declined,
}

/// CLI 의 `--privacy-tiktok` 값을 틱톡 `privacy_level` 로 바꾼다.
pub fn map_privacy(cli: &str) -> Option<&'static str> {
    match cli {
        "public" => Some("PUBLIC_TO_EVERYONE"),
        "private" => Some("SELF_ONLY"),
        "friends" => Some("MUTUAL_FOLLOW_FRIENDS"),
        "followers" => Some("FOLLOWER_OF_CREATOR"),
        _ => None,
    }
}

/// 미리 정한 공개 범위를 이 계정이 허용하는지 확인한다.
pub fn check_preset(info: &CreatorInfo, p: &Preset) -> Result<(), String> {
    match &p.privacy {
        Some(x) if !info.privacy_options.contains(x) => {
            let allowed = info.privacy_options.join(", ");
            Err(crate::lang::tr(
                format!(
                    "틱톡이 허용하지 않는 공개 범위입니다: {x}. 가능: {allowed}. 감사 전이면 --privacy-tiktok private 를 쓰세요"
                ),
                format!(
                    "TikTok does not allow this privacy level: {x}. Allowed: {allowed}. If the app is unaudited, use --privacy-tiktok private"
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// 틱톡 `privacy_level` 의 표시 이름. 모르는 값은 그대로 둔다.
fn privacy_label(lang: Lang, opt: &str) -> String {
    let name = match opt {
        "PUBLIC_TO_EVERYONE" => lang.pick("전체 공개", "Everyone"),
        "MUTUAL_FOLLOW_FRIENDS" => lang.pick("서로 팔로우", "Friends"),
        "FOLLOWER_OF_CREATOR" => lang.pick("팔로워", "Followers"),
        "SELF_ONLY" => lang.pick("나만 보기", "Only me"),
        _ => return opt.to_string(),
    };
    format!("{name} ({opt})")
}

/// 미리보기에 찍을 외부 문자열에서 제어 문자(ANSI ESC 포함)를 없앤다. 줄바꿈·탭은 공백으로 바꾼다.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// 한 줄을 읽어 앞뒤 공백을 뗀다. EOF 면 None.
fn read_line(input: &mut dyn BufRead) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_string()))
}

/// 1..=max 중 하나를 고를 때까지 묻는다. 기본값 없음, EOF 면 None.
fn ask_choice(
    lang: Lang,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    max: usize,
) -> std::io::Result<Option<usize>> {
    loop {
        write!(out, "{}", lang.pick("번호: ", "Number: "))?;
        out.flush()?;
        let Some(line) = read_line(input)? else {
            return Ok(None);
        };
        match line.parse::<usize>() {
            Ok(n) if (1..=max).contains(&n) => return Ok(Some(n)),
            _ => match lang {
                Lang::Ko => writeln!(out, "1~{max} 중에서 골라 주세요.")?,
                Lang::En => writeln!(out, "Please choose a number from 1 to {max}.")?,
            },
        }
    }
}

/// y/n 으로 답할 때까지 묻는다. 기본값 없음, EOF 면 None.
fn ask_yes_no(
    lang: Lang,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    prompt: &str,
) -> std::io::Result<Option<bool>> {
    loop {
        write!(out, "{prompt}")?;
        out.flush()?;
        let Some(line) = read_line(input)? else {
            return Ok(None);
        };
        match line.to_lowercase().as_str() {
            "y" | "yes" => return Ok(Some(true)),
            "n" | "no" => return Ok(Some(false)),
            _ => writeln!(
                out,
                "{}",
                lang.pick("y 또는 n 으로 답해 주세요.", "Please answer y or n.")
            )?,
        }
    }
}

/// 댓글/듀엣/스티치 하나를 묻는다. 계정 설정으로 꺼져 있으면 묻지 않고 false. 기본값 없음.
fn ask_interaction(
    lang: Lang,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    label: &str,
    disabled: bool,
) -> std::io::Result<Option<bool>> {
    if disabled {
        match lang {
            Lang::Ko => writeln!(out, "{label} 허용: 허용 안 됨(계정 설정)")?,
            Lang::En => writeln!(out, "Allow {label}: not allowed (account setting)")?,
        }
        return Ok(Some(false));
    }
    let prompt = match lang {
        Lang::Ko => format!("{label} 허용? [y/n] "),
        Lang::En => format!("Allow {label}? [y/n] "),
    };
    ask_yes_no(lang, input, out, &prompt)
}

/// 캡션 길이가 틱톡 한도를 넘으면 안내 문구를 돌려준다.
pub fn caption_too_long(lang: Lang, caption: &str) -> Option<String> {
    let n = caption.chars().count();
    (n > CAPTION_MAX).then(|| match lang {
        Lang::Ko => format!("틱톡 캡션은 {CAPTION_MAX}자 이하여야 합니다 (현재 {n}자)"),
        Lang::En => {
            format!("The TikTok caption must be at most {CAPTION_MAX} characters (currently {n})")
        }
    })
}

/// 캡션 전체를 보여 주고, 사용자가 원하면 고친다. 더 고치지 않겠다고 답할 때까지 되풀이한다. EOF 면 None.
/// 고치지 않으면 원래 캡션(줄바꿈 포함)을 그대로 돌려준다.
fn ask_caption(
    lang: Lang,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    original: &str,
) -> std::io::Result<Option<String>> {
    let mut caption = original.to_string();
    loop {
        writeln!(
            out,
            "{} {}",
            lang.pick("캡션:", "Caption:"),
            sanitize(&caption)
        )?;
        let question = lang.pick(
            "틱톡에 올릴 캡션을 고칠까요? [y/n] ",
            "Edit the caption for TikTok? [y/n] ",
        );
        match ask_yes_no(lang, input, out, question)? {
            None => return Ok(None),
            Some(false) => return Ok(Some(caption)),
            Some(true) => {}
        }
        write!(
            out,
            "{}",
            lang.pick(
                "새 캡션(한 줄, 비우면 그대로): ",
                "New caption (one line, empty keeps the current one): ",
            )
        )?;
        out.flush()?;
        let Some(line) = read_line(input)? else {
            return Ok(None);
        };
        // 방향키 같은 제어 문자가 캡션에 섞이지 않게 한다.
        let new = sanitize(&line).trim().to_string();
        if let Some(msg) = caption_too_long(lang, &new) {
            writeln!(out, "{msg}")?;
        } else if !new.is_empty() {
            caption = new;
        }
    }
}

/// 게시 전 확인. `preview` 는 사용자가 미리보기를 원할 때 영상을 기본 플레이어로 연다.
pub fn ask(
    info: &CreatorInfo,
    p: &Preset,
    lang: Lang,
    preview: &mut dyn FnMut(),
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> std::io::Result<Answer> {
    // 1. 계정·영상·캡션 (화면에만 정리해 보여 주고, 고치지 않은 캡션은 그대로 게시)
    writeln!(
        out,
        "{} {} (@{})",
        lang.pick("틱톡 계정:", "TikTok account:"),
        sanitize(&info.nickname),
        sanitize(&info.username)
    )?;
    writeln!(out, "{} {}", lang.pick("영상:", "Video:"), p.video_label)?;
    let Some(caption) = ask_caption(lang, input, out, &p.caption)? else {
        return Ok(Answer::Declined);
    };
    let Some(want) = ask_yes_no(
        lang,
        input,
        out,
        lang.pick(
            "영상을 미리 볼까요? (기본 플레이어로 엽니다) [y/n] ",
            "Preview the video? (opens in your default player) [y/n] ",
        ),
    )?
    else {
        return Ok(Answer::Declined);
    };
    if want {
        preview();
    }

    // 2. 공개 범위: 기본값 없이 항상 직접 고른다. 플래그 값은 힌트로만 보여 준다.
    writeln!(
        out,
        "{}",
        lang.pick("공개 범위를 고르세요:", "Who can view this video:")
    )?;
    for (i, opt) in info.privacy_options.iter().enumerate() {
        writeln!(out, "  {}) {}", i + 1, privacy_label(lang, opt))?;
    }
    if let Some(x) = &p.privacy {
        writeln!(
            out,
            "{} {}",
            lang.pick("플래그로 지정한 값:", "Value given by flag:"),
            privacy_label(lang, x)
        )?;
    }
    let Some(n) = ask_choice(lang, input, out, info.privacy_options.len())? else {
        return Ok(Answer::Declined);
    };
    let privacy = info.privacy_options[n - 1].clone();

    // 3. 상호작용 (모두 꺼진 상태에서 하나씩 직접 켠다)
    let names = match lang {
        Lang::Ko => ["댓글", "듀엣", "스티치"],
        Lang::En => ["Comment", "Duet", "Stitch"],
    };
    let Some(allow_comment) = ask_interaction(lang, input, out, names[0], info.comment_disabled)?
    else {
        return Ok(Answer::Declined);
    };
    let Some(allow_duet) = ask_interaction(lang, input, out, names[1], info.duet_disabled)? else {
        return Ok(Answer::Declined);
    };
    let Some(allow_stitch) = ask_interaction(lang, input, out, names[2], info.stitch_disabled)?
    else {
        return Ok(Answer::Declined);
    };

    // 4. 광고 콘텐츠 공개
    let commercial = loop {
        match lang {
            Lang::Ko => {
                writeln!(out, "광고 콘텐츠 공개:")?;
                writeln!(out, "  1) 없음")?;
                writeln!(out, "  2) 내 브랜드 홍보")?;
                writeln!(out, "  3) 브랜디드 콘텐츠(타인 협찬)")?;
                writeln!(out, "  4) 둘 다")?;
            }
            Lang::En => {
                writeln!(out, "Disclose video content (commercial content):")?;
                writeln!(out, "  1) None")?;
                writeln!(
                    out,
                    "  2) Your brand (you are promoting yourself or your own business)"
                )?;
                writeln!(
                    out,
                    "  3) Branded content (you are promoting another brand or a third party)"
                )?;
                writeln!(out, "  4) Both")?;
            }
        }
        let Some(n) = ask_choice(lang, input, out, 4)? else {
            return Ok(Answer::Declined);
        };
        if n >= 3 && privacy == "SELF_ONLY" {
            writeln!(
                out,
                "{}",
                lang.pick(
                    "브랜디드 콘텐츠는 '나만 보기'로 올릴 수 없습니다(틱톡 규칙). 다른 항목을 고르세요.",
                    "Branded content visibility cannot be set to private. Please choose another option."
                )
            )?;
            continue;
        }
        break n;
    };
    let brand_organic = commercial == 2 || commercial == 4;
    let brand_content = commercial >= 3;
    if brand_content {
        writeln!(
            out,
            "{}",
            lang.pick(
                "게시물에 '유료 파트너십(Paid partnership)' 라벨이 붙습니다.",
                "Your video will be labeled as 'Paid partnership'."
            )
        )?;
    } else if brand_organic {
        writeln!(
            out,
            "{}",
            lang.pick(
                "게시물에 '프로모션 콘텐츠(Promotional content)' 라벨이 붙습니다.",
                "Your video will be labeled as 'Promotional content'."
            )
        )?;
    }

    // 5. 동의 문구(틱톡 원문)와 링크, 처리 시간 안내
    if brand_content {
        writeln!(
            out,
            "By posting, you agree to TikTok's Branded Content Policy and Music Usage Confirmation."
        )?;
        writeln!(out, "  Branded Content Policy: {BRANDED_CONTENT_URL}")?;
    } else {
        writeln!(
            out,
            "By posting, you agree to TikTok's Music Usage Confirmation."
        )?;
    }
    writeln!(out, "  Music Usage Confirmation: {MUSIC_USAGE_URL}")?;
    writeln!(
        out,
        "{}",
        lang.pick(
            "게시 후 영상이 처리되어 프로필에 보이기까지 몇 분 걸릴 수 있습니다.",
            "After posting, it may take a few minutes for the video to process and appear on your profile."
        )
    )?;

    // 6. 최종 확인: y/yes 만 게시, 그 외·EOF 는 취소
    write!(
        out,
        "{}",
        lang.pick("틱톡에 게시할까요? [y/N] ", "Post to TikTok? [y/N] ")
    )?;
    out.flush()?;
    let confirmed = matches!(
        read_line(input)?.map(|s| s.to_lowercase()).as_deref(),
        Some("y" | "yes")
    );
    if !confirmed {
        return Ok(Answer::Declined);
    }

    Ok(Answer::Post(PostSettings {
        privacy,
        allow_comment,
        allow_duet,
        allow_stitch,
        brand_organic,
        brand_content,
        aigc: p.aigc,
        cover_ms: p.cover_ms,
        caption,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn info(options: &[&str]) -> CreatorInfo {
        CreatorInfo {
            username: "user".into(),
            nickname: "닉네임".into(),
            privacy_options: options.iter().map(|s| s.to_string()).collect(),
            comment_disabled: false,
            duet_disabled: false,
            stitch_disabled: false,
            max_duration_sec: 600,
        }
    }

    fn preset(privacy: Option<&str>) -> Preset {
        Preset {
            privacy: privacy.map(String::from),
            caption: "안녕".into(),
            aigc: false,
            cover_ms: None,
            video_label: "clip.mp4 (42초)".into(),
        }
    }

    /// 캡션 수정·미리보기 질문에 n 으로 답한 뒤 `input` 을 이어서 넣는다 (한국어).
    fn run(info: &CreatorInfo, p: &Preset, input: &str) -> (Answer, String) {
        let (ans, out, _) = run_raw(info, p, Lang::Ko, &format!("n\nn\n{input}"));
        (ans, out)
    }

    /// 입력을 그대로 넣는다. 세 번째 값은 미리보기를 연 횟수.
    fn run_raw(info: &CreatorInfo, p: &Preset, lang: Lang, input: &str) -> (Answer, String, u32) {
        let mut out = Vec::new();
        let mut opened = 0;
        let ans = ask(
            info,
            p,
            lang,
            &mut || opened += 1,
            &mut Cursor::new(input.to_string()),
            &mut out,
        )
        .unwrap();
        (ans, String::from_utf8(out).unwrap(), opened)
    }

    #[test]
    fn preset_not_allowed_is_error() {
        let i = info(&["SELF_ONLY"]);
        let err = check_preset(&i, &preset(Some("PUBLIC_TO_EVERYONE"))).unwrap_err();
        assert!(err.contains("--privacy-tiktok private"));
        assert!(err.contains("PUBLIC_TO_EVERYONE"));
        assert!(err.contains("SELF_ONLY"));
        assert!(check_preset(&i, &preset(Some("SELF_ONLY"))).is_ok());
        assert!(check_preset(&i, &preset(None)).is_ok());
    }

    #[test]
    fn asks_privacy_without_default() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, out) = run(&i, &preset(None), "\n1\ny\ny\ny\n1\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.privacy, "SELF_ONLY");
        assert!(s.allow_comment && s.allow_duet && s.allow_stitch);
        assert!(!s.brand_organic && !s.brand_content);
        assert_eq!(s.caption, "안녕");
        assert!(out.contains("1~2 중에서 골라 주세요."));
        assert!(!out.contains("플래그로 지정한 값"));
    }

    #[test]
    fn privacy_options_have_korean_labels() {
        let i = info(&[
            "PUBLIC_TO_EVERYONE",
            "MUTUAL_FOLLOW_FRIENDS",
            "FOLLOWER_OF_CREATOR",
            "SELF_ONLY",
        ]);
        let (_, out) = run(&i, &preset(None), "4\ny\ny\ny\n1\ny\n");
        assert!(out.contains("1) 전체 공개 (PUBLIC_TO_EVERYONE)"), "{out}");
        assert!(
            out.contains("2) 서로 팔로우 (MUTUAL_FOLLOW_FRIENDS)"),
            "{out}"
        );
        assert!(out.contains("3) 팔로워 (FOLLOWER_OF_CREATOR)"), "{out}");
        assert!(out.contains("4) 나만 보기 (SELF_ONLY)"), "{out}");
    }

    #[test]
    fn second_privacy_option_is_selectable() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, _) = run(&i, &preset(None), "2\nn\nn\nn\n2\nyes\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.privacy, "PUBLIC_TO_EVERYONE");
        assert!(!s.allow_comment && !s.allow_duet && !s.allow_stitch);
        assert!(s.brand_organic && !s.brand_content);
    }

    #[test]
    fn preset_privacy_is_hint_but_still_asked() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        // 플래그가 SELF_ONLY 여도 사용자가 2번을 고르면 그 값이 쓰인다
        let (ans, out) = run(&i, &preset(Some("SELF_ONLY")), "2\ny\ny\ny\n1\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.privacy, "PUBLIC_TO_EVERYONE");
        assert!(
            out.contains("플래그로 지정한 값: 나만 보기 (SELF_ONLY)"),
            "{out}"
        );
        assert!(out.contains("공개 범위를 고르세요"), "{out}");
    }

    #[test]
    fn preset_privacy_without_answer_declines() {
        let i = info(&["SELF_ONLY"]);
        let (ans, _) = run(&i, &preset(Some("SELF_ONLY")), "");
        assert!(matches!(ans, Answer::Declined));
    }

    #[test]
    fn disabled_interactions_not_asked() {
        let mut i = info(&["SELF_ONLY"]);
        i.comment_disabled = true;
        // 공개 범위 1, 댓글 줄 없음: 듀엣 y, 스티치 y, 광고 1, 확인 y
        let (ans, out) = run(&i, &preset(Some("SELF_ONLY")), "1\ny\ny\n1\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(out.contains("허용 안 됨"));
        assert!(!s.allow_comment);
        assert!(s.allow_duet && s.allow_stitch);
    }

    #[test]
    fn branded_with_private_reasks() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, out) = run(&i, &preset(None), "1\ny\ny\ny\n3\n1\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(out.contains("나만 보기"));
        assert!(!s.brand_content && !s.brand_organic);
    }

    #[test]
    fn both_with_private_reasks() {
        let i = info(&["SELF_ONLY"]);
        let (ans, out) = run(&i, &preset(None), "1\ny\ny\ny\n4\n2\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(out.contains("'나만 보기'로 올릴 수 없습니다"), "{out}");
        assert!(s.brand_organic && !s.brand_content);
    }

    #[test]
    fn branded_with_public_is_accepted_and_mentions_policy() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, out) = run(&i, &preset(None), "2\ny\ny\ny\n3\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(s.brand_content && !s.brand_organic);
        assert!(out.contains("Branded Content Policy"));
        assert!(
            out.contains("'유료 파트너십(Paid partnership)' 라벨"),
            "{out}"
        );
        assert!(
            !out.contains("프로모션 콘텐츠(Promotional content)"),
            "{out}"
        );
    }

    #[test]
    fn both_sets_both_flags_and_paid_partnership_label() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, out) = run(&i, &preset(None), "2\ny\ny\ny\n4\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(s.brand_organic && s.brand_content);
        assert!(out.contains("게시물에 '유료 파트너십(Paid partnership)' 라벨이 붙습니다"));
        assert!(out.contains("Branded Content Policy"));
    }

    #[test]
    fn own_brand_shows_promotional_label() {
        let i = info(&["SELF_ONLY"]);
        let (ans, out) = run(&i, &preset(None), "1\ny\ny\ny\n2\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert!(s.brand_organic && !s.brand_content);
        assert!(out.contains("게시물에 '프로모션 콘텐츠(Promotional content)' 라벨이 붙습니다"));
        assert!(!out.contains("Branded Content Policy"));
    }

    #[test]
    fn no_commercial_shows_no_label() {
        let i = info(&["SELF_ONLY"]);
        let (_, out) = run(&i, &preset(None), "1\ny\ny\ny\n1\ny\n");
        assert!(!out.contains("라벨이 붙습니다"));
        assert!(!out.contains("Branded Content Policy"));
    }

    #[test]
    fn invalid_yes_no_reasks() {
        let i = info(&["SELF_ONLY"]);
        let (ans, out) = run(&i, &preset(None), "1\nmaybe\ny\ny\ny\n1\ny\n");
        assert!(matches!(ans, Answer::Post(_)));
        assert!(out.contains("y 또는 n 으로 답해 주세요."));
    }

    #[test]
    fn eof_declines() {
        let i = info(&["SELF_ONLY"]);
        let (ans, _) = run(&i, &preset(None), "");
        assert!(matches!(ans, Answer::Declined));
        // 중간에 끊겨도 취소
        let (ans, _) = run(&i, &preset(None), "1\ny\ny\n");
        assert!(matches!(ans, Answer::Declined));
    }

    #[test]
    fn n_declines() {
        let i = info(&["SELF_ONLY"]);
        let (ans, _) = run(&i, &preset(None), "1\ny\ny\ny\n1\nn\n");
        assert!(matches!(ans, Answer::Declined));
        let (ans, _) = run(&i, &preset(None), "1\ny\ny\ny\n1\n\n");
        assert!(matches!(ans, Answer::Declined));
    }

    #[test]
    fn output_has_music_consent_and_account() {
        let i = info(&["SELF_ONLY"]);
        let (_, out) = run(&i, &preset(None), "1\ny\ny\ny\n1\ny\n");
        assert!(out.contains("Music Usage Confirmation"));
        assert!(out.contains("@user"));
        assert!(out.contains("clip.mp4 (42초)"));
    }

    #[test]
    fn caption_is_shown_in_full() {
        let i = info(&["SELF_ONLY"]);
        let mut p = preset(None);
        p.caption = "가".repeat(2200);
        let (ans, out) = run(&i, &p, "1\ny\ny\ny\n1\ny\n");
        assert!(out.contains(&format!("캡션: {}\n", "가".repeat(2200))));
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.caption, p.caption);
    }

    #[test]
    fn edited_caption_is_shown_again_and_posted() {
        let i = info(&["SELF_ONLY"]);
        // 두 번 고치고(두 번째 값이 최종) 미리보기 n
        let (ans, out, _) = run_raw(
            &i,
            &preset(None),
            Lang::Ko,
            "y\n 첫 수정 \ny\n새 캡션 #태그\x1b[D\nn\nn\n1\ny\ny\ny\n1\ny\n",
        );
        assert!(out.contains("캡션: 안녕\n"), "{out}");
        assert!(out.contains("캡션: 첫 수정\n"), "{out}");
        assert!(!out.contains('\x1b'), "{out:?}");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.caption, "새 캡션 #태그[D");
    }

    #[test]
    fn empty_edit_keeps_caption() {
        let i = info(&["SELF_ONLY"]);
        let (ans, _, _) = run_raw(&i, &preset(None), Lang::Ko, "y\n\nn\nn\n1\ny\ny\ny\n1\ny\n");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.caption, "안녕");
    }

    #[test]
    fn too_long_edit_is_rejected_and_keeps_caption() {
        let i = info(&["SELF_ONLY"]);
        let long = "가".repeat(CAPTION_MAX + 1);
        let (ans, out, _) = run_raw(
            &i,
            &preset(None),
            Lang::En,
            &format!("y\n{long}\nn\nn\n1\ny\ny\ny\n1\ny\n"),
        );
        assert!(
            out.contains("at most 2200 characters (currently 2201)"),
            "{out}"
        );
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.caption, "안녕");
    }

    #[test]
    fn eof_while_editing_caption_declines() {
        let i = info(&["SELF_ONLY"]);
        let (ans, _, _) = run_raw(&i, &preset(None), Lang::Ko, "y\n");
        assert!(matches!(ans, Answer::Declined));
    }

    #[test]
    fn preview_strips_control_characters_but_posted_caption_is_unchanged() {
        let mut i = info(&["SELF_ONLY"]);
        i.nickname = "닉\x1b[31m네임\n두줄".into();
        i.username = "us\rer\x07".into();
        let mut p = preset(None);
        p.caption = "첫줄\n둘째줄\x1b[2Jend\t탭".into();
        let (ans, out) = run(&i, &p, "1\ny\ny\ny\n1\ny\n");
        assert!(!out.contains('\x1b'), "{out:?}");
        assert!(!out.contains('\x07'), "{out:?}");
        assert!(!out.contains('\r'), "{out:?}");
        assert!(
            out.contains("틱톡 계정: 닉[31m네임 두줄 (@us er)\n"),
            "{out:?}"
        );
        assert!(out.contains("캡션: 첫줄 둘째줄[2Jend 탭\n"), "{out:?}");
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.caption, "첫줄\n둘째줄\x1b[2Jend\t탭");
    }

    #[test]
    fn preview_yes_opens_player_once() {
        let i = info(&["SELF_ONLY"]);
        let (ans, out, opened) = run_raw(&i, &preset(None), Lang::Ko, "n\ny\n1\ny\ny\ny\n1\ny\n");
        assert!(matches!(ans, Answer::Post(_)));
        assert_eq!(opened, 1);
        assert!(out.contains("영상을 미리 볼까요?"), "{out}");
        let (_, _, opened) = run_raw(&i, &preset(None), Lang::Ko, "n\nn\n1\ny\ny\ny\n1\ny\n");
        assert_eq!(opened, 0);
    }

    #[test]
    fn consent_text_is_tiktok_wording_with_links() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (_, out) = run(&i, &preset(None), "1\ny\ny\ny\n1\ny\n");
        assert!(out.contains("By posting, you agree to TikTok's Music Usage Confirmation.\n"));
        assert!(out.contains(MUSIC_USAGE_URL));
        assert!(!out.contains(BRANDED_CONTENT_URL));
        let (_, out) = run(&i, &preset(None), "2\ny\ny\ny\n3\ny\n");
        assert!(out.contains(
            "By posting, you agree to TikTok's Branded Content Policy and Music Usage Confirmation."
        ));
        assert!(out.contains(BRANDED_CONTENT_URL) && out.contains(MUSIC_USAGE_URL));
    }

    #[test]
    fn processing_notice_before_final_question() {
        let i = info(&["SELF_ONLY"]);
        let (_, out) = run(&i, &preset(None), "1\ny\ny\ny\n1\ny\n");
        let notice = out.find("몇 분 걸릴 수 있습니다").expect("처리 안내");
        let question = out.find("틱톡에 게시할까요?").unwrap();
        assert!(notice < question);
    }

    #[test]
    fn english_flow() {
        let i = info(&["SELF_ONLY", "PUBLIC_TO_EVERYONE"]);
        let (ans, out, _) = run_raw(
            &i,
            &preset(Some("SELF_ONLY")),
            Lang::En,
            "n\nn\n1\ny\nn\ny\n3\n2\ny\n",
        );
        let Answer::Post(s) = ans else {
            panic!("Post 여야 함")
        };
        assert_eq!(s.privacy, "SELF_ONLY");
        assert!(s.allow_comment && !s.allow_duet && s.allow_stitch);
        assert!(s.brand_organic && !s.brand_content);
        for want in [
            "TikTok account: 닉네임 (@user)",
            "Edit the caption for TikTok? [y/n]",
            "Preview the video?",
            "Who can view this video:",
            "1) Only me (SELF_ONLY)",
            "2) Everyone (PUBLIC_TO_EVERYONE)",
            "Value given by flag: Only me (SELF_ONLY)",
            "Allow Comment? [y/n]",
            "Disclose video content",
            "Branded content visibility cannot be set to private.",
            "Your video will be labeled as 'Promotional content'.",
            "By posting, you agree to TikTok's Music Usage Confirmation.",
            "it may take a few minutes for the video to process",
            "Post to TikTok? [y/N]",
        ] {
            assert!(out.contains(want), "{want:?} 없음:\n{out}");
        }
        assert!(!out.contains("틱톡"), "영어 화면에 한국어가 섞임:\n{out}");
    }

    #[test]
    fn map_privacy_values() {
        assert_eq!(map_privacy("public"), Some("PUBLIC_TO_EVERYONE"));
        assert_eq!(map_privacy("private"), Some("SELF_ONLY"));
        assert_eq!(map_privacy("friends"), Some("MUTUAL_FOLLOW_FRIENDS"));
        assert_eq!(map_privacy("followers"), Some("FOLLOWER_OF_CREATOR"));
        assert_eq!(map_privacy("unlisted"), None);
    }
}
