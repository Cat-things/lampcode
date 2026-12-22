//! Rate-limit header parsing. Feeds the "free headroom" bars in the picker.

use super::ProviderError;
use super::quirks::RateLimitHeaders;
use crate::storage::ModelRef;
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitInfo {
    #[specta(type = Option<f64>)]
    pub requests_limit: Option<u64>,
    #[specta(type = Option<f64>)]
    pub requests_remaining: Option<u64>,
    #[specta(type = Option<f64>)]
    pub tokens_limit: Option<u64>,
    #[specta(type = Option<f64>)]
    pub tokens_remaining: Option<u64>,
    /// Seconds until the request budget resets, when given.
    pub reset_secs: Option<f64>,
}

impl RateLimitInfo {
    pub fn is_empty(&self) -> bool {
        *self == RateLimitInfo::default()
    }

    /// Fraction of the tightest known budget that is left, 0.0 to 1.0.
    pub fn headroom(&self) -> Option<f64> {
        // Nothing left is no headroom, even when the limit itself is not reported.
        let frac = |rem: Option<u64>, lim: Option<u64>| match (rem, lim) {
            (Some(0), _) => Some(0.0),
            (Some(r), Some(l)) if l > 0 => Some((r as f64 / l as f64).clamp(0.0, 1.0)),
            _ => None,
        };
        [
            frac(self.requests_remaining, self.requests_limit),
            frac(self.tokens_remaining, self.tokens_limit),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min)
    }
}

/// How long a model rests when the provider does not say.
const DEFAULT_COOLDOWN_SECS: u64 = 60;
/// After a server error, a timeout or a broken connection.
const ERROR_COOLDOWN_SECS: u64 = 30;
const MAX_COOLDOWN_SECS: u64 = 24 * 60 * 60;

/// What providers reported about their limits, and which models are resting because of it.
/// Cooldowns are kept per model: most free pools limit each model on its own.
#[derive(Default)]
pub struct RateLimitTracker {
    seen: Mutex<HashMap<String, RateLimitInfo>>,
    cooling: Mutex<HashMap<ModelRef, Instant>>,
}

impl RateLimitTracker {
    /// Remember a provider's latest headers (the headroom bars).
    pub fn record(&self, provider_id: &str, info: RateLimitInfo) {
        self.seen.lock().unwrap().insert(provider_id.to_string(), info);
    }

    pub fn all(&self) -> HashMap<String, RateLimitInfo> {
        self.seen.lock().unwrap().clone()
    }

    /// Headers of a successful answer. An exhausted budget rests the model until it resets.
    pub fn observe(&self, model: &ModelRef, info: &RateLimitInfo) {
        self.record(&model.provider_id, info.clone());
        if info.requests_remaining == Some(0) {
            let secs = info.reset_secs.map_or(DEFAULT_COOLDOWN_SECS, |s| s.ceil() as u64);
            self.cool(model, secs);
        } else if info.tokens_remaining == Some(0) {
            self.cool(model, DEFAULT_COOLDOWN_SECS);
        }
    }

    /// A failed request. Only failures another provider could make up for rest the model.
    pub fn failed(&self, model: &ModelRef, e: &ProviderError) {
        match e {
            ProviderError::RateLimited { retry_after } => {
                self.cool(model, retry_after.unwrap_or(DEFAULT_COOLDOWN_SECS))
            }
            e if e.can_fall_back() => self.cool(model, ERROR_COOLDOWN_SECS),
            _ => {}
        }
    }

    fn cool(&self, model: &ModelRef, secs: u64) {
        let until = Instant::now() + Duration::from_secs(secs.min(MAX_COOLDOWN_SECS));
        self.cooling.lock().unwrap().insert(model.clone(), until);
    }

    /// Seconds until the model may be tried again, `None` when it is ready.
    pub fn cooling_secs(&self, model: &ModelRef) -> Option<u64> {
        let until = *self.cooling.lock().unwrap().get(model)?;
        let left = until.checked_duration_since(Instant::now())?;
        (!left.is_zero()).then(|| left.as_secs_f64().ceil() as u64)
    }
}

fn num(h: &HeaderMap, name: &str) -> Option<u64> {
    h.get(name)?
        .to_str()
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| *v >= 0.0)
        .map(|v| v as u64)
}

/// Durations like `1m30s`, `6.5s`, `250ms`, a bare number of seconds, or an
/// RFC 3339 timestamp (Anthropic) / epoch millis (OpenRouter).
pub fn parse_duration_secs(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f64>() {
        // Epoch millis are far in the future when read as seconds.
        if v > 1.0e11 {
            let now = chrono::Utc::now().timestamp_millis() as f64;
            return Some(((v - now) / 1000.0).max(0.0));
        }
        return Some(v.max(0.0));
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        let secs = (t.timestamp_millis() - chrono::Utc::now().timestamp_millis()) as f64 / 1000.0;
        return Some(secs.max(0.0));
    }
    let mut total = 0.0;
    let mut numbuf = String::new();
    let mut chars = s.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            numbuf.push(c);
            continue;
        }
        let v: f64 = numbuf.parse().ok()?;
        numbuf.clear();
        let unit = match c {
            'h' => 3600.0,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                0.001
            }
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        total += v * unit;
        any = true;
    }
    if !numbuf.is_empty() {
        return None;
    }
    any.then_some(total)
}

pub fn retry_after(h: &HeaderMap) -> Option<u64> {
    let raw = h.get("retry-after")?.to_str().ok()?;
    parse_duration_secs(raw).map(|s| s.ceil() as u64)
}

pub fn parse(style: RateLimitHeaders, h: &HeaderMap) -> RateLimitInfo {
    let reset = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).and_then(parse_duration_secs);
    match style {
        RateLimitHeaders::Openai => RateLimitInfo {
            requests_limit: num(h, "x-ratelimit-limit-requests"),
            requests_remaining: num(h, "x-ratelimit-remaining-requests"),
            tokens_limit: num(h, "x-ratelimit-limit-tokens"),
            tokens_remaining: num(h, "x-ratelimit-remaining-tokens"),
            reset_secs: reset("x-ratelimit-reset-requests"),
        },
        RateLimitHeaders::Anthropic => RateLimitInfo {
            requests_limit: num(h, "anthropic-ratelimit-requests-limit"),
            requests_remaining: num(h, "anthropic-ratelimit-requests-remaining"),
            tokens_limit: num(h, "anthropic-ratelimit-tokens-limit"),
            tokens_remaining: num(h, "anthropic-ratelimit-tokens-remaining"),
            reset_secs: reset("anthropic-ratelimit-requests-reset"),
        },
        RateLimitHeaders::Simple => RateLimitInfo {
            requests_limit: num(h, "x-ratelimit-limit"),
            requests_remaining: num(h, "x-ratelimit-remaining"),
            reset_secs: reset("x-ratelimit-reset"),
            ..Default::default()
        },
        RateLimitHeaders::Scoutcode => scoutcode(h),
        RateLimitHeaders::None => RateLimitInfo::default(),
    }
}

/// ScoutCode reports two free-model windows: requests left today
/// (`x-scoutcode-free-{left,limit}-today`, resetting at the ISO time in
/// `x-scoutcode-free-resets`) and requests left this minute
/// (`x-scoutcode-free-{left,limit}-minute`). The window with the smaller share
/// left is reported, since that is the one that blocks the next request.
fn scoutcode(h: &HeaderMap) -> RateLimitInfo {
    let day = (
        num(h, "x-scoutcode-free-limit-today"),
        num(h, "x-scoutcode-free-left-today"),
    );
    let minute = (
        num(h, "x-scoutcode-free-limit-minute"),
        num(h, "x-scoutcode-free-left-minute"),
    );
    // A window with nothing left is exhausted whether or not its limit is reported.
    let frac = |(lim, left): (Option<u64>, Option<u64>)| match (lim, left) {
        (_, Some(0)) => 0.0,
        (Some(l), Some(r)) if l > 0 => (r as f64 / l as f64).clamp(0.0, 1.0),
        _ => f64::INFINITY,
    };
    let day_resets = h
        .get("x-scoutcode-free-resets")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_duration_secs);
    let use_minute = minute.1.is_some() && (day.1.is_none() || frac(minute) < frac(day));
    if use_minute {
        // The minute window has no reset header: it rolls over within 60 seconds.
        RateLimitInfo {
            requests_limit: minute.0,
            requests_remaining: minute.1,
            reset_secs: Some(60.0),
            ..Default::default()
        }
    } else {
        RateLimitInfo {
            requests_limit: day.0,
            requests_remaining: day.1,
            reset_secs: day_resets,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn openai_style() {
        let h = headers(&[
            ("x-ratelimit-limit-requests", "14400"),
            ("x-ratelimit-remaining-requests", "14370"),
            ("x-ratelimit-limit-tokens", "6000"),
            ("x-ratelimit-remaining-tokens", "1500"),
            ("x-ratelimit-reset-requests", "2m59.56s"),
        ]);
        let info = parse(RateLimitHeaders::Openai, &h);
        assert_eq!(info.requests_remaining, Some(14370));
        assert!((info.reset_secs.unwrap() - 179.56).abs() < 0.01);
        assert_eq!(info.headroom(), Some(0.25));
    }

    #[test]
    fn anthropic_style() {
        let h = headers(&[
            ("anthropic-ratelimit-requests-limit", "50"),
            ("anthropic-ratelimit-requests-remaining", "49"),
        ]);
        let info = parse(RateLimitHeaders::Anthropic, &h);
        assert_eq!(info.requests_limit, Some(50));
        assert_eq!(info.headroom(), Some(0.98));
    }

    #[test]
    fn scoutcode_style_reports_the_tighter_window() {
        let h = headers(&[
            ("x-scoutcode-free-tier", "starter"),
            ("x-scoutcode-free-left-today", "30"),
            ("x-scoutcode-free-limit-today", "100"),
            ("x-scoutcode-free-left-minute", "9"),
            ("x-scoutcode-free-limit-minute", "10"),
            ("x-scoutcode-free-resets", "2099-01-01T00:00:00Z"),
        ]);
        let info = parse(RateLimitHeaders::Scoutcode, &h);
        assert_eq!((info.requests_limit, info.requests_remaining), (Some(100), Some(30)));
        assert!(info.reset_secs.unwrap() > 3600.0);
        // The minute window is the tighter one now.
        let h = headers(&[
            ("x-scoutcode-free-left-today", "90"),
            ("x-scoutcode-free-limit-today", "100"),
            ("x-scoutcode-free-left-minute", "1"),
            ("x-scoutcode-free-limit-minute", "10"),
        ]);
        let info = parse(RateLimitHeaders::Scoutcode, &h);
        assert_eq!(info.headroom(), Some(0.1));
        assert_eq!(info.reset_secs, Some(60.0));
        // The day is used up but its limit is not reported: the day still wins.
        let h = headers(&[
            ("x-scoutcode-free-left-today", "0"),
            ("x-scoutcode-free-left-minute", "9"),
            ("x-scoutcode-free-limit-minute", "10"),
            ("x-scoutcode-free-resets", "2099-01-01T00:00:00Z"),
        ]);
        let info = parse(RateLimitHeaders::Scoutcode, &h);
        assert_eq!((info.requests_limit, info.requests_remaining), (None, Some(0)));
        assert_eq!(info.headroom(), Some(0.0));
        assert!(info.reset_secs.unwrap() > 3600.0);
        // Paid answers carry no free headers.
        assert!(parse(RateLimitHeaders::Scoutcode, &HeaderMap::new()).is_empty());
    }

    #[test]
    fn exhausted_budgets_and_failures_rest_the_model() {
        let m = |id: &str| ModelRef {
            provider_id: "p".into(),
            model_id: id.into(),
        };
        let t = RateLimitTracker::default();
        let left = |n| RateLimitInfo {
            requests_remaining: Some(n),
            reset_secs: Some(90.0),
            ..Default::default()
        };
        t.observe(&m("a"), &left(3));
        assert_eq!(t.cooling_secs(&m("a")), None);
        t.observe(&m("a"), &left(0));
        assert!((89..=90).contains(&t.cooling_secs(&m("a")).unwrap()));
        assert_eq!(
            t.cooling_secs(&m("b")),
            None,
            "another model of the provider is not affected"
        );
        t.failed(&m("b"), &ProviderError::RateLimited { retry_after: Some(7) });
        assert!((6..=7).contains(&t.cooling_secs(&m("b")).unwrap()));
        t.failed(&m("c"), &ProviderError::Auth("no".into()));
        assert_eq!(t.cooling_secs(&m("c")), None);
        t.failed(&m("d"), &ProviderError::RateLimited { retry_after: Some(0) });
        assert_eq!(t.cooling_secs(&m("d")), None);
        t.failed(&m("e"), &ProviderError::Timeout);
        assert!(t.cooling_secs(&m("e")).is_some());
        assert_eq!(t.all()["p"].requests_remaining, Some(0));
    }

    #[test]
    fn missing_headers_mean_unknown() {
        let info = parse(RateLimitHeaders::Openai, &HeaderMap::new());
        assert!(info.is_empty());
        assert_eq!(info.headroom(), None);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration_secs("7"), Some(7.0));
        assert_eq!(parse_duration_secs("1h2m3s"), Some(3723.0));
        assert_eq!(parse_duration_secs("250ms"), Some(0.25));
        assert_eq!(parse_duration_secs("abc"), None);
        assert_eq!(parse_duration_secs("5x"), None);
        assert_eq!(retry_after(&headers(&[("retry-after", "2.1")])), Some(3));
    }
}
