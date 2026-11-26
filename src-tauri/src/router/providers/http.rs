//! Shared HTTP plumbing: client construction, error mapping, header capture, chunk idle timeout.

use super::ProviderError;
use crate::db::now_secs;
use crate::router::headers::{parse_rate_headers, retry_delay_from_body};
use crate::router::types::RateInfo;
use std::time::Duration;

pub const IDLE_TIMEOUT: Duration = Duration::from_secs(90);

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(concat!("Conduit/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("reqwest client")
}

pub fn rate_info(resp: &reqwest::Response) -> RateInfo {
    parse_rate_headers(
        resp.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str(), v))),
        now_secs(),
    )
}

/// Turns a non-success response into the right `ProviderError`. Consumes the body (capped).
pub async fn error_from_response(resp: reqwest::Response) -> ProviderError {
    let status = resp.status().as_u16();
    let rate = rate_info(&resp);
    let mut body = resp.text().await.unwrap_or_default();
    if body.len() > 2000 {
        body.truncate(2000);
    }
    map_status(status, rate, body)
}

pub fn map_status(status: u16, mut rate: RateInfo, body: String) -> ProviderError {
    match status {
        429 | 503 | 529 => {
            if rate.retry_after_secs.is_none() {
                rate.retry_after_secs = retry_delay_from_body(&body);
            }
            ProviderError::RateLimited { retry_after_secs: rate.retry_after_secs, rate, message: format!("{status}: {}", short(&body)) }
        }
        401 | 403 => ProviderError::Auth(format!("{status}: {}", short(&body))),
        _ => ProviderError::Http { status, body: short(&body) },
    }
}

pub fn transport(e: reqwest::Error) -> ProviderError {
    // `reqwest` errors can embed the URL; ours never carry keys (they travel in headers), but trim anyway.
    ProviderError::Transport(e.without_url().to_string())
}

fn short(s: &str) -> String {
    let t: String = s.chars().take(300).collect();
    t.replace('\n', " ")
}

pub fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_statuses() {
        assert!(matches!(map_status(429, RateInfo::default(), "x".into()), ProviderError::RateLimited { .. }));
        assert!(matches!(map_status(503, RateInfo::default(), "x".into()), ProviderError::RateLimited { .. }));
        assert!(matches!(map_status(401, RateInfo::default(), "x".into()), ProviderError::Auth(_)));
        assert!(matches!(map_status(400, RateInfo::default(), "x".into()), ProviderError::Http { status: 400, .. }));
    }

    #[test]
    fn gemini_body_delay_becomes_retry_after() {
        let body = r#"{"error":{"details":[{"retryDelay":"36s"}]}}"#.to_string();
        match map_status(429, RateInfo::default(), body) {
            ProviderError::RateLimited { retry_after_secs, .. } => assert_eq!(retry_after_secs, Some(36.0)),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn url_join() {
        assert_eq!(join_url("https://a/v1/", "/chat/completions"), "https://a/v1/chat/completions");
    }
}
