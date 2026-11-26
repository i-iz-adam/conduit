//! Rate-limit header parsing for OpenAI-style (`x-ratelimit-*`, Groq, OpenRouter, Mistral),
//! Anthropic-style (`anthropic-ratelimit-*`) and `retry-after`.

use super::types::RateInfo;

/// Parses "2m59.56s", "7.66s", "150ms", "1h2m3s" or a bare number of seconds.
pub fn parse_duration_secs(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f64>() {
        return (v >= 0.0).then_some(v);
    }
    let mut total = 0.0;
    let mut num = String::new();
    let mut chars = s.chars().peekable();
    let mut saw_unit = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let v: f64 = num.parse().ok()?;
        num.clear();
        match c {
            'h' => total += v * 3600.0,
            'm' => {
                if chars.peek() == Some(&'s') {
                    chars.next();
                    total += v / 1000.0;
                } else {
                    total += v * 60.0;
                }
            }
            's' => total += v,
            _ => return None,
        }
        saw_unit = true;
    }
    if !num.is_empty() || !saw_unit {
        return None;
    }
    Some(total)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-11-25T22:10:00Z" / "...+01:00" / fractional seconds -> epoch seconds.
pub fn parse_rfc3339(s: &str) -> Option<f64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut dp = date.split('-');
    let (y, m, d) = (dp.next()?.parse().ok()?, dp.next()?.parse().ok()?, dp.next()?.parse().ok()?);
    let (time, offset_secs) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0)
    } else if let Some(i) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(i);
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let (oh, om) = off[1..].split_once(':')?;
        (t, sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60))
    } else {
        (rest, 0)
    };
    let mut tp = time.split(':');
    let h: i64 = tp.next()?.parse().ok()?;
    let mi: i64 = tp.next()?.parse().ok()?;
    let sec: f64 = tp.next()?.parse().ok()?;
    Some((days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60 - offset_secs) as f64 + sec)
}

/// A "reset" header may be a duration, an epoch (s or ms) or an RFC 3339 timestamp. Returns seconds from now.
pub fn parse_reset_secs(value: &str, now: i64) -> Option<f64> {
    let v = value.trim();
    if v.contains('T') {
        return parse_rfc3339(v).map(|t| (t - now as f64).max(0.0));
    }
    if let Ok(n) = v.parse::<f64>() {
        if n > 1e11 {
            return Some((n / 1000.0 - now as f64).max(0.0));
        }
        if n > 1e9 {
            return Some((n - now as f64).max(0.0));
        }
        return Some(n);
    }
    parse_duration_secs(v)
}

pub fn parse_rate_headers<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>, now: i64) -> RateInfo {
    let mut info = RateInfo::default();
    // Anthropic's `input-tokens` only fills the token slots when no plain `tokens` header arrived.
    let mut have_plain_tokens = false;
    for (name, value) in headers {
        let n = name.to_ascii_lowercase();
        let int = || value.trim().parse::<i64>().ok();
        match n.as_str() {
            "x-ratelimit-limit-requests" | "anthropic-ratelimit-requests-limit" => info.limit_requests = int(),
            "x-ratelimit-remaining-requests" | "anthropic-ratelimit-requests-remaining" => info.remaining_requests = int(),
            "x-ratelimit-reset-requests" | "anthropic-ratelimit-requests-reset" => {
                info.reset_requests_secs = parse_reset_secs(value, now)
            }
            "x-ratelimit-limit-tokens" | "anthropic-ratelimit-tokens-limit" => {
                have_plain_tokens = true;
                info.limit_tokens = int()
            }
            "x-ratelimit-remaining-tokens" | "anthropic-ratelimit-tokens-remaining" => {
                have_plain_tokens = true;
                info.remaining_tokens = int()
            }
            "x-ratelimit-reset-tokens" | "anthropic-ratelimit-tokens-reset" => {
                have_plain_tokens = true;
                info.reset_tokens_secs = parse_reset_secs(value, now)
            }
            "anthropic-ratelimit-input-tokens-limit" if !have_plain_tokens => info.limit_tokens = int(),
            "anthropic-ratelimit-input-tokens-remaining" if !have_plain_tokens => info.remaining_tokens = int(),
            "anthropic-ratelimit-input-tokens-reset" if !have_plain_tokens => {
                info.reset_tokens_secs = parse_reset_secs(value, now)
            }
            "retry-after" => info.retry_after_secs = value.trim().parse::<f64>().ok().or_else(|| parse_duration_secs(value)),
            _ => {}
        }
    }
    info
}

/// Gemini reports its wait in the 429 JSON body (`error.details[].retryDelay`, e.g. "36s").
pub fn retry_delay_from_body(body: &str) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    v.pointer("/error/details")?
        .as_array()?
        .iter()
        .find_map(|d| d.get("retryDelay")?.as_str().and_then(parse_duration_secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64) -> bool { a.map(|x| (x - b).abs() < 1e-6).unwrap_or(false) }

    #[test]
    fn durations() {
        assert!(close(parse_duration_secs("2m59.56s"), 179.56));
        assert!(close(parse_duration_secs("7.66s"), 7.66));
        assert!(close(parse_duration_secs("150ms"), 0.15));
        assert!(close(parse_duration_secs("1h2m3s"), 3723.0));
        assert!(close(parse_duration_secs("30"), 30.0));
        assert!(parse_duration_secs("soon").is_none());
        assert!(parse_duration_secs("12").is_some() && parse_duration_secs("").is_none());
        assert!(parse_duration_secs("5x").is_none());
    }

    #[test]
    fn rfc3339_and_epoch_resets() {
        // 2026-11-25T22:10:00Z == 1_795_644_600
        assert!(close(parse_rfc3339("2026-11-25T22:10:00Z"), 1_795_644_600.0));
        assert!(close(parse_rfc3339("2026-11-25T23:10:00+01:00"), 1_795_644_600.0));
        let now = 1_795_644_540;
        assert!(close(parse_reset_secs("2026-11-25T22:10:00Z", now), 60.0));
        assert!(close(parse_reset_secs("1795644600", now), 60.0)); // epoch seconds
        assert!(close(parse_reset_secs("1795644600000", now), 60.0)); // epoch ms
        assert!(close(parse_reset_secs("45s", now), 45.0));
    }

    #[test]
    fn groq_style_headers() {
        let h = [
            ("retry-after", "2"),
            ("x-ratelimit-limit-requests", "14400"),
            ("x-ratelimit-limit-tokens", "18000"),
            ("x-ratelimit-remaining-requests", "14370"),
            ("x-ratelimit-remaining-tokens", "17997"),
            ("x-ratelimit-reset-requests", "2m59.56s"),
            ("x-ratelimit-reset-tokens", "7.66s"),
        ];
        let r = parse_rate_headers(h, 0);
        assert_eq!((r.limit_requests, r.remaining_requests), (Some(14400), Some(14370)));
        assert_eq!((r.limit_tokens, r.remaining_tokens), (Some(18000), Some(17997)));
        assert!(close(r.reset_requests_secs, 179.56) && close(r.reset_tokens_secs, 7.66));
        assert!(close(r.retry_after_secs, 2.0));
    }

    #[test]
    fn anthropic_style_headers_are_case_insensitive() {
        let h = [
            ("Anthropic-RateLimit-Requests-Limit", "50"),
            ("anthropic-ratelimit-requests-remaining", "49"),
            ("anthropic-ratelimit-requests-reset", "2026-11-25T22:10:00Z"),
            ("anthropic-ratelimit-input-tokens-remaining", "9000"),
            ("anthropic-ratelimit-tokens-remaining", "8000"),
        ];
        let r = parse_rate_headers(h, 1_795_644_540);
        assert_eq!(r.limit_requests, Some(50));
        assert!(close(r.reset_requests_secs, 60.0));
        assert_eq!(r.remaining_tokens, Some(8000)); // plain `tokens` wins over `input-tokens`
    }

    #[test]
    fn missing_or_garbage_headers_are_ignored() {
        assert!(parse_rate_headers([("x-ratelimit-remaining-requests", "lots")], 0).is_empty());
        assert!(parse_rate_headers(std::iter::empty(), 0).is_empty());
    }

    #[test]
    fn gemini_retry_delay_in_body() {
        let body = r#"{"error":{"code":429,"details":[{"@type":"x"},{"retryDelay":"36s"}]}}"#;
        assert!(close(retry_delay_from_body(body), 36.0));
        assert!(retry_delay_from_body("not json").is_none());
    }
}
