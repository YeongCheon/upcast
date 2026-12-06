//! ffprobe 가 있으면 영상 크기·길이를 읽어 쇼츠 경고에 쓴다.
use serde_json::Value;
use std::path::Path;
use std::process::Command;

pub fn probe(video: &Path) -> Option<(u32, u32, f64)> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "json",
        ])
        .arg(video)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse(json: &str) -> Option<(u32, u32, f64)> {
    let d: Value = serde_json::from_str(json).ok()?;
    let s = &d["streams"][0];
    Some((
        u32::try_from(s["width"].as_u64()?).ok()?,
        u32::try_from(s["height"].as_u64()?).ok()?,
        d["format"]["duration"].as_str()?.parse().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_ffprobe_json() {
        let j = r#"{"programs":[],"streams":[{"width":1080,"height":1920}],"format":{"duration":"59.5"}}"#;
        assert_eq!(super::parse(j), Some((1080, 1920, 59.5)));
        assert_eq!(super::parse("{}"), None);
    }
}
