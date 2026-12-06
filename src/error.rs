//! 종료 코드가 붙은 오류. ytup 과 같은 코드를 쓴다.
use std::fmt;

pub const EXIT_USAGE: i32 = 2;
pub const EXIT_AUTH: i32 = 3;
pub const EXIT_API: i32 = 4;
pub const EXIT_CHANNEL: i32 = 5;
#[allow(dead_code)] // 후속 작업(publish)에서 사용된다.
pub const EXIT_PARTIAL: i32 = 6;

#[derive(Debug)]
pub struct CliError {
    pub msg: String,
    pub code: i32,
}

impl CliError {
    pub fn new(code: i32, msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            code,
        }
    }
    pub fn usage(msg: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, msg)
    }
    pub fn auth(msg: impl Into<String>) -> Self {
        Self::new(EXIT_AUTH, msg)
    }
    pub fn api(msg: impl Into<String>) -> Self {
        Self::new(EXIT_API, msg)
    }
    pub fn channel(msg: impl Into<String>) -> Self {
        Self::new(EXIT_CHANNEL, msg)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for CliError {}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        Self::usage(format!("파일 오류: {e}"))
    }
}

impl From<reqwest::Error> for CliError {
    fn from(e: reqwest::Error) -> Self {
        Self::api(format!("네트워크 오류: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, CliError>;
