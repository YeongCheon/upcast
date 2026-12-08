//! 업로드 재시도에 공통으로 쓰는 판정과 대기.
use crate::error::{CliError, Result};
use crate::lang::tr;
use crate::log;
use reqwest::StatusCode;
use std::time::Duration;

pub const MAX_RETRIES: u32 = 10;

pub fn retryable(status: StatusCode) -> bool {
    matches!(status.as_u16(), 500 | 502 | 503 | 504)
}

/// 재시도 횟수를 하나 올리고 지수적으로 쉰다. 한도를 넘으면 오류.
pub fn backoff(retry: u32, why: &str) -> Result<u32> {
    let retry = retry + 1;
    if retry > MAX_RETRIES {
        return Err(CliError::api(tr(
            format!("업로드 재시도 한도 초과 ({why})"),
            format!("Upload retry limit exceeded ({why})"),
        )));
    }
    let wait = f64::from(2u32.pow(retry.min(6))) + rand::random::<f64>();
    log(&tr(
        format!("{why} — {wait:.0}초 뒤 다시 시도 ({retry}/{MAX_RETRIES})"),
        format!("{why} - retrying in {wait:.0}s ({retry}/{MAX_RETRIES})"),
    ));
    std::thread::sleep(Duration::from_secs_f64(wait));
    Ok(retry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_statuses() {
        for c in [500, 502, 503, 504] {
            assert!(retryable(StatusCode::from_u16(c).unwrap()));
        }
        assert!(!retryable(StatusCode::NOT_FOUND));
        assert!(!retryable(StatusCode::NOT_IMPLEMENTED));
    }

    #[test]
    fn backoff_gives_up_after_limit() {
        let e = backoff(MAX_RETRIES, "x").unwrap_err();
        assert_eq!(e.code, crate::error::EXIT_API);
    }
}
