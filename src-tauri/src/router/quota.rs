//! Pure quota-window logic. No I/O: the DB layer loads a `QuotaRow`, applies one of these
//! operations under a lock, and writes it back, so everything here is unit-testable.
//!
//! Windows are fixed windows anchored at first use (`window_start`), expiring at `reset_at`.
//! Real providers reset on their own clock (Gemini RPD resets at midnight Pacific), so response
//! headers, when present, overwrite our local estimate (`apply_rate_info`).

use super::types::RateInfo;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowType {
    #[serde(rename = "rpm")]
    Rpm,
    #[serde(rename = "rpd")]
    Rpd,
    #[serde(rename = "tpm")]
    Tpm,
    #[serde(rename = "5h_window")]
    FiveHour,
    #[serde(rename = "unlimited")]
    Unlimited,
}

impl WindowType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rpm => "rpm",
            Self::Rpd => "rpd",
            Self::Tpm => "tpm",
            Self::FiveHour => "5h_window",
            Self::Unlimited => "unlimited",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "rpm" => Self::Rpm,
            "rpd" => Self::Rpd,
            "tpm" => Self::Tpm,
            "5h_window" => Self::FiveHour,
            "unlimited" => Self::Unlimited,
            _ => return None,
        })
    }

    pub fn seconds(&self) -> Option<i64> {
        match self {
            Self::Rpm | Self::Tpm => Some(60),
            Self::Rpd => Some(86_400),
            Self::FiveHour => Some(5 * 3600),
            Self::Unlimited => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaRow {
    pub window_type: WindowType,
    /// Requests for rpm/rpd/5h_window, tokens for tpm.
    pub used: i64,
    /// 0 means "unknown / no limit".
    pub limit: i64,
    pub reset_at: Option<i64>,
    pub window_start: Option<i64>,
    pub cooldown_until: Option<i64>,
    pub safety_cap_pct: i64,
    pub rpm_limit: i64,
    pub tpm_limit: i64,
    pub minute_start: Option<i64>,
    pub minute_requests: i64,
    pub minute_tokens: i64,
}

impl QuotaRow {
    pub fn new(window_type: WindowType, limit: i64) -> Self {
        Self {
            window_type,
            used: 0,
            limit,
            reset_at: None,
            window_start: None,
            cooldown_until: None,
            safety_cap_pct: 90,
            rpm_limit: 0,
            tpm_limit: 0,
            minute_start: None,
            minute_requests: 0,
            minute_tokens: 0,
        }
    }

    /// Expires windows that ended before `now`. Cooldown is left alone (it is compared, not rolled).
    pub fn roll(&mut self, now: i64) {
        if matches!(self.reset_at, Some(r) if now >= r) {
            self.used = 0;
            self.reset_at = None;
            self.window_start = None;
        }
        if matches!(self.minute_start, Some(s) if now >= s + 60) {
            self.minute_start = None;
            self.minute_requests = 0;
            self.minute_tokens = 0;
        }
    }

    pub fn rolled(&self, now: i64) -> Self {
        let mut c = self.clone();
        c.roll(now);
        c
    }

    pub fn in_cooldown(&self, now: i64) -> bool {
        matches!(self.cooldown_until, Some(c) if c > now)
    }

    fn over_cap(used: i64, limit: i64, cap_pct: i64) -> bool {
        limit > 0 && used * 100 >= limit * cap_pct
    }

    /// True once any window reaches the safety cap (default 90%) of its limit.
    pub fn is_capped(&self, now: i64) -> bool {
        let q = self.rolled(now);
        let primary = q.window_type != WindowType::Unlimited && Self::over_cap(q.used, q.limit, q.safety_cap_pct);
        primary
            || Self::over_cap(q.minute_requests, q.rpm_limit, q.safety_cap_pct)
            || Self::over_cap(q.minute_tokens, q.tpm_limit, q.safety_cap_pct)
    }

    pub fn is_available(&self, now: i64) -> bool {
        !self.in_cooldown(now) && !self.is_capped(now)
    }

    /// Fraction of the tightest window already used (0.0 - 1.0+). Unlimited and unknown limits give 0.
    pub fn used_fraction(&self, now: i64) -> f64 {
        let q = self.rolled(now);
        let f = |u: i64, l: i64| if l > 0 { u as f64 / l as f64 } else { 0.0 };
        let primary = if q.window_type == WindowType::Unlimited { 0.0 } else { f(q.used, q.limit) };
        primary.max(f(q.minute_requests, q.rpm_limit)).max(f(q.minute_tokens, q.tpm_limit))
    }

    pub fn record_request(&mut self, now: i64) {
        self.roll(now);
        if let Some(secs) = self.window_type.seconds() {
            if self.window_start.is_none() {
                self.window_start = Some(now);
                self.reset_at = Some(now + secs);
            }
            if self.window_type != WindowType::Tpm {
                self.used += 1;
            }
        }
        if self.minute_start.is_none() {
            self.minute_start = Some(now);
        }
        self.minute_requests += 1;
    }

    pub fn record_tokens(&mut self, now: i64, tokens: u64) {
        self.roll(now);
        let t = tokens as i64;
        if self.window_type == WindowType::Tpm {
            self.used += t;
        }
        if self.minute_start.is_none() {
            self.minute_start = Some(now);
        }
        self.minute_tokens += t;
    }

    /// Seconds until the primary window resets, if known.
    pub fn reset_in(&self, now: i64) -> Option<i64> {
        self.reset_at.map(|r| (r - now).max(0))
    }

    pub fn start_cooldown(&mut self, now: i64, secs: i64) {
        let until = now + secs.clamp(1, 86_400);
        self.cooldown_until = Some(self.cooldown_until.map_or(until, |c| c.max(until)));
    }

    pub fn clear_cooldown(&mut self) {
        self.cooldown_until = None;
    }

    /// How long to cool down after a 429: `retry-after`, then the body's retryDelay, then the
    /// request-window reset header, then a per-window default.
    pub fn cooldown_secs_for_429(&self, now: i64, rate: &RateInfo, body_delay: Option<f64>) -> i64 {
        let pick = rate
            .retry_after_secs
            .or(body_delay)
            .or(rate.reset_requests_secs.filter(|r| *r > 0.0));
        if let Some(s) = pick {
            return (s.ceil() as i64).clamp(1, 86_400);
        }
        match self.window_type {
            // No hint from the provider: probe again when the window resets, but never wait longer than an
            // hour, because a wrong guess about which limit tripped must not park a model for a day.
            WindowType::Rpd | WindowType::FiveHour => self.reset_in(now).filter(|s| *s > 0).map_or(3600, |s| s.min(3600)),
            _ => 60,
        }
    }

    /// Lets provider headers correct our local counters.
    ///
    /// "x-ratelimit-limit-requests" means requests/minute for some providers and requests/day for others,
    /// and Groq's "reset" is the time to replenish what was consumed rather than a window end. So a header
    /// is matched to a window by its reset time: <= 65s is per-minute, > 1h is daily, and anything in
    /// between is accepted for the primary window only when its limit is within 0.2x-30x of the configured one.
    pub fn apply_rate_info(&mut self, now: i64, rate: &RateInfo) {
        self.roll(now);
        if let (Some(limit), Some(rem), Some(reset)) =
            (rate.limit_requests, rate.remaining_requests, rate.reset_requests_secs)
        {
            let used = (limit - rem).max(0);
            let reset_at = now + reset.ceil() as i64;
            let plausible = self.limit == 0 || ((limit as f64) >= self.limit as f64 * 0.2 && (limit as f64) <= self.limit as f64 * 30.0);
            match (self.window_type, reset) {
                (WindowType::Rpd, r) if r > 3600.0 && r <= 90_000.0 => self.sync_primary(limit, used, reset_at, 86_400),
                (WindowType::Rpd, r) if r > 65.0 && plausible => self.sync_primary(limit, used, reset_at, 86_400),
                (WindowType::FiveHour, r) if r > 60.0 && r <= 18_100.0 && plausible => self.sync_primary(limit, used, reset_at, 18_000),
                (WindowType::Rpm, r) if r <= 65.0 => self.sync_primary(limit, used, reset_at, 60),
                (_, r) if r <= 65.0 => {
                    self.rpm_limit = limit;
                    self.minute_requests = used;
                    self.minute_start = Some(reset_at - 60);
                }
                _ => {}
            }
        }
        if let (Some(limit), Some(rem), Some(reset)) =
            (rate.limit_tokens, rate.remaining_tokens, rate.reset_tokens_secs)
        {
            if reset <= 65.0 {
                let used = (limit - rem).max(0);
                let reset_at = now + reset.ceil() as i64;
                if self.window_type == WindowType::Tpm {
                    self.sync_primary(limit, used, reset_at, 60);
                } else {
                    self.tpm_limit = limit;
                }
                self.minute_tokens = used;
                self.minute_start = Some(reset_at - 60);
            }
        }
    }

    fn sync_primary(&mut self, limit: i64, used: i64, reset_at: i64, window_secs: i64) {
        self.limit = limit;
        self.used = used;
        self.reset_at = Some(reset_at);
        self.window_start = Some(reset_at - window_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_000_000;

    #[test]
    fn rpd_window_counts_then_rolls() {
        let mut q = QuotaRow::new(WindowType::Rpd, 100);
        q.record_request(T0);
        q.record_request(T0 + 10);
        assert_eq!((q.used, q.reset_at), (2, Some(T0 + 86_400)));
        // Still inside the window: nothing resets.
        assert_eq!(q.rolled(T0 + 86_399).used, 2);
        // Window ended: usage clears and the next request opens a fresh window.
        assert_eq!(q.rolled(T0 + 86_400).used, 0);
        q.record_request(T0 + 90_000);
        assert_eq!((q.used, q.window_start), (1, Some(T0 + 90_000)));
    }

    #[test]
    fn five_hour_and_rpm_windows_have_the_right_length() {
        let mut a = QuotaRow::new(WindowType::FiveHour, 45);
        a.record_request(T0);
        assert_eq!(a.reset_at, Some(T0 + 18_000));
        let mut b = QuotaRow::new(WindowType::Rpm, 30);
        b.record_request(T0);
        assert_eq!(b.reset_at, Some(T0 + 60));
        assert_eq!(b.rolled(T0 + 61).used, 0);
    }

    #[test]
    fn tpm_counts_tokens_not_requests() {
        let mut q = QuotaRow::new(WindowType::Tpm, 12_000);
        q.record_request(T0);
        assert_eq!(q.used, 0);
        q.record_tokens(T0, 11_000);
        assert_eq!(q.used, 11_000);
        assert!(q.is_capped(T0)); // 11000/12000 >= 90%
        assert!(!q.is_capped(T0 + 61)); // new minute
    }

    #[test]
    fn safety_cap_is_90_percent_by_default() {
        let mut q = QuotaRow::new(WindowType::Rpd, 250);
        q.used = 224;
        q.reset_at = Some(T0 + 100);
        assert!(!q.is_capped(T0));
        q.used = 225;
        assert!(q.is_capped(T0));
        q.safety_cap_pct = 100;
        assert!(!q.is_capped(T0));
    }

    #[test]
    fn secondary_rpm_limit_caps_independently_of_the_daily_window() {
        let mut q = QuotaRow::new(WindowType::Rpd, 1000);
        q.rpm_limit = 10;
        for i in 0..9 {
            q.record_request(T0 + i);
        }
        assert!(q.is_capped(T0 + 9)); // 9/10 requests this minute
        assert!(!q.is_capped(T0 + 70)); // minute rolled, daily 9/1000 is fine
    }

    #[test]
    fn unlimited_and_unknown_limits_are_never_capped() {
        let mut u = QuotaRow::new(WindowType::Unlimited, 0);
        for i in 0..1000 {
            u.record_request(T0 + i);
        }
        assert!(!u.is_capped(T0 + 1000));
        let mut unknown = QuotaRow::new(WindowType::Rpd, 0);
        unknown.record_request(T0);
        assert!(!unknown.is_capped(T0));
    }

    #[test]
    fn cooldown_blocks_until_it_expires_and_never_shrinks() {
        let mut q = QuotaRow::new(WindowType::Rpm, 30);
        q.start_cooldown(T0, 60);
        assert!(!q.is_available(T0 + 59));
        assert!(q.is_available(T0 + 60));
        q.start_cooldown(T0, 10); // shorter request must not shorten an existing cooldown
        assert_eq!(q.cooldown_until, Some(T0 + 60));
    }

    #[test]
    fn cooldown_duration_prefers_retry_after_then_body_then_reset_then_window_default() {
        let q = QuotaRow::new(WindowType::Rpm, 30);
        let mut rate = RateInfo { retry_after_secs: Some(2.2), reset_requests_secs: Some(50.0), ..Default::default() };
        assert_eq!(q.cooldown_secs_for_429(T0, &rate, Some(36.0)), 3);
        rate.retry_after_secs = None;
        assert_eq!(q.cooldown_secs_for_429(T0, &rate, Some(36.0)), 36);
        assert_eq!(q.cooldown_secs_for_429(T0, &rate, None), 50);
        assert_eq!(q.cooldown_secs_for_429(T0, &RateInfo::default(), None), 60);
        let mut day = QuotaRow::new(WindowType::Rpd, 100);
        assert_eq!(day.cooldown_secs_for_429(T0, &RateInfo::default(), None), 3600);
        day.record_request(T0);
        // Window resets in ~24h, but with no hint from the provider we only park the model for an hour.
        assert_eq!(day.cooldown_secs_for_429(T0 + 100, &RateInfo::default(), None), 3600);
        // A window that resets sooner than that is waited out exactly.
        assert_eq!(day.cooldown_secs_for_429(T0 + 86_400 - 600, &RateInfo::default(), None), 600);
    }

    #[test]
    fn groq_style_replenish_time_is_accepted_for_the_daily_window_when_the_limit_is_plausible() {
        // Groq reports the daily budget with a reset of "2m59.56s": time to replenish what was used, not the window end.
        let mut q = QuotaRow::new(WindowType::Rpd, 1000);
        let rate = RateInfo { limit_requests: Some(14_400), remaining_requests: Some(14_370), reset_requests_secs: Some(179.56), ..Default::default() };
        q.apply_rate_info(T0, &rate);
        assert_eq!((q.limit, q.used, q.reset_at), (14_400, 30, Some(T0 + 180)));
        // A header whose reset looks like a day syncs the daily window outright.
        let daily = RateInfo { limit_requests: Some(500), remaining_requests: Some(470), reset_requests_secs: Some(80_000.0), ..Default::default() };
        q.apply_rate_info(T0, &daily);
        assert_eq!((q.limit, q.used, q.reset_at), (500, 30, Some(T0 + 80_000)));
    }

    #[test]
    fn implausible_or_per_minute_headers_do_not_clobber_the_daily_window() {
        let mut q = QuotaRow::new(WindowType::Rpd, 1000);
        // 20 requests "per 3 minutes" is nowhere near the configured daily limit: ignore it.
        q.apply_rate_info(T0, &RateInfo { limit_requests: Some(20), remaining_requests: Some(10), reset_requests_secs: Some(180.0), ..Default::default() });
        assert_eq!((q.limit, q.used, q.rpm_limit), (1000, 0, 0));
        // An OpenAI-style per-minute header lands in the minute slot instead.
        q.apply_rate_info(T0, &RateInfo { limit_requests: Some(500), remaining_requests: Some(499), reset_requests_secs: Some(0.12), ..Default::default() });
        assert_eq!((q.limit, q.rpm_limit, q.minute_requests), (1000, 500, 1));
    }

    #[test]
    fn token_headers_sync_tpm() {
        let mut q = QuotaRow::new(WindowType::Tpm, 6000);
        let rate = RateInfo {
            limit_tokens: Some(18_000),
            remaining_tokens: Some(17_000),
            reset_tokens_secs: Some(7.0),
            ..Default::default()
        };
        q.apply_rate_info(T0, &rate);
        assert_eq!((q.limit, q.used, q.minute_tokens), (18_000, 1000, 1000));
    }
}
