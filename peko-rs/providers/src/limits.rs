//! The rate limits a provider reports on its replies (ADR-132 D4,
//! tier 1): read from the headers of every successful reply, by name,
//! and the last reading kept per endpoint and model for the life of the
//! process. Nothing is asked of the provider for this, and nothing is
//! written to disk.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// What one reply said is left. Every field is optional: providers
/// report different ones, and many report none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    pub requests_remaining: Option<u64>,
    pub requests_limit: Option<u64>,
    pub tokens_remaining: Option<u64>,
    pub tokens_limit: Option<u64>,
    /// When the request and token limits fill up again, where the reply
    /// says: Anthropic's `*-reset` (RFC 3339) and OpenAI's
    /// `x-ratelimit-reset-*` (a wait such as `6m0s`).
    pub requests_reset_at: Option<SystemTime>,
    pub tokens_reset_at: Option<SystemTime>,
}

impl Limits {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A reading and when it was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub limits: Limits,
    pub at: SystemTime,
}

/// The key a model's readings are kept under: its endpoint and wire id.
#[must_use]
pub fn key(base_url: &str, model_id: &str) -> String {
    format!(
        "{}|{}",
        base_url.trim().trim_end_matches('/').to_ascii_lowercase(),
        model_id.trim()
    )
}

/// Read the limits a reply's headers report. Two families are known:
/// `x-ratelimit-{remaining,limit}-{requests,tokens}` (OpenAI and most
/// compatible endpoints) and
/// `anthropic-ratelimit-{requests,tokens}-{remaining,limit}`.
#[must_use]
pub fn read<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Limits {
    read_at(headers, SystemTime::now())
}

/// [`read`], with waits counted from `now`.
#[must_use]
pub fn read_at<'a>(
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    now: SystemTime,
) -> Limits {
    let mut out = Limits::default();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        let reset = match name.as_str() {
            "anthropic-ratelimit-requests-reset" | "x-ratelimit-reset-requests" => {
                Some(&mut out.requests_reset_at)
            }
            "anthropic-ratelimit-tokens-reset" | "x-ratelimit-reset-tokens" => {
                Some(&mut out.tokens_reset_at)
            }
            // Anthropic splits tokens into input and output; the first
            // stands for both when no combined reset is sent.
            "anthropic-ratelimit-input-tokens-reset"
            | "anthropic-ratelimit-output-tokens-reset" => Some(&mut out.tokens_reset_at),
            _ => None,
        };
        if let Some(slot) = reset {
            if slot.is_none() {
                *slot = reset_time(value.trim(), now);
            }
            continue;
        }
        let slot = match name.as_str() {
            "x-ratelimit-remaining-requests" | "anthropic-ratelimit-requests-remaining" => {
                &mut out.requests_remaining
            }
            "x-ratelimit-limit-requests" | "anthropic-ratelimit-requests-limit" => {
                &mut out.requests_limit
            }
            "x-ratelimit-remaining-tokens" | "anthropic-ratelimit-tokens-remaining" => {
                &mut out.tokens_remaining
            }
            "x-ratelimit-limit-tokens" | "anthropic-ratelimit-tokens-limit" => {
                &mut out.tokens_limit
            }
            _ => continue,
        };
        if let Ok(n) = value.trim().parse::<u64>() {
            *slot = Some(n);
        }
    }
    out
}

/// A reset header's value as a moment: an RFC 3339 time (Anthropic) or
/// a wait such as `1s`, `6m0s`, `20ms`, `1h2m3.5s` (OpenAI).
fn reset_time(value: &str, now: SystemTime) -> Option<SystemTime> {
    if let Ok(at) = chrono::DateTime::parse_from_rfc3339(value) {
        let secs = at.timestamp();
        return u64::try_from(secs)
            .ok()
            .map(|s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s));
    }
    let mut rest = value;
    let mut total = 0.0_f64;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        total += number
            * match &rest[..unit] {
                "ms" => 0.001,
                "s" => 1.0,
                "m" => 60.0,
                "h" => 3_600.0,
                "d" => 86_400.0,
                _ => return None,
            };
        rest = &rest[unit..];
    }
    (total.is_finite() && total >= 0.0).then(|| now + std::time::Duration::from_secs_f64(total))
}

fn kept() -> &'static Mutex<HashMap<String, Seen>> {
    static KEPT: OnceLock<Mutex<HashMap<String, Seen>>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

/// Keep what `headers` report under `key`. A reply that reports
/// nothing leaves the last reading as it is.
pub fn note(key: &str, headers: &reqwest::header::HeaderMap) {
    let limits = read(
        headers
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?))),
    );
    if limits.is_empty() {
        return;
    }
    if let Ok(mut kept) = kept().lock() {
        kept.insert(
            key.to_string(),
            Seen {
                limits,
                at: SystemTime::now(),
            },
        );
    }
}

/// The last reading kept under `key`.
#[must_use]
pub fn last(key: &str) -> Option<Seen> {
    kept().lock().ok()?.get(key).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_header_families_are_read_by_name() {
        let openai = read([
            ("X-RateLimit-Remaining-Requests", "499"),
            ("x-ratelimit-limit-requests", "500"),
            ("x-ratelimit-remaining-tokens", " 29000 "),
            ("x-ratelimit-reset-tokens", "6ms"),
            ("content-type", "application/json"),
        ]);
        assert_eq!(openai.requests_remaining, Some(499));
        assert_eq!(openai.requests_limit, Some(500));
        assert_eq!(openai.tokens_remaining, Some(29000));
        assert_eq!(openai.tokens_limit, None);

        let anthropic = read([
            ("anthropic-ratelimit-requests-remaining", "49"),
            ("anthropic-ratelimit-tokens-limit", "400000"),
        ]);
        assert_eq!(anthropic.requests_remaining, Some(49));
        assert_eq!(anthropic.tokens_limit, Some(400_000));

        assert!(read([("x-ratelimit-remaining-requests", "many")]).is_empty());
    }

    #[test]
    fn reset_times_are_read_from_both_families() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_765_000_000);
        let openai = read_at(
            [
                ("x-ratelimit-remaining-requests", "499"),
                ("x-ratelimit-reset-requests", "6m0s"),
                ("x-ratelimit-reset-tokens", "120ms"),
            ],
            now,
        );
        assert_eq!(
            openai.requests_reset_at,
            Some(now + std::time::Duration::from_secs(360))
        );
        assert_eq!(
            openai.tokens_reset_at,
            Some(now + std::time::Duration::from_millis(120))
        );
        let anthropic = read_at(
            [
                ("anthropic-ratelimit-requests-remaining", "49"),
                ("anthropic-ratelimit-requests-reset", "2025-12-06T05:46:40Z"),
                (
                    "anthropic-ratelimit-input-tokens-reset",
                    "2025-12-06T05:47:40Z",
                ),
            ],
            now,
        );
        assert_eq!(anthropic.requests_reset_at, Some(now));
        assert_eq!(
            anthropic.tokens_reset_at,
            Some(now + std::time::Duration::from_secs(60))
        );
        assert_eq!(
            read_at([("x-ratelimit-reset-requests", "soon")], now).requests_reset_at,
            None
        );
    }

    #[test]
    fn the_last_reading_is_kept_per_endpoint_and_model() {
        let k = key("https://API.example.test/v1/", "m-1");
        assert_eq!(k, "https://api.example.test/v1|m-1");
        assert!(last(&k).is_none());

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-ratelimit-remaining-requests", "7".parse().unwrap());
        note(&k, &headers);
        assert_eq!(last(&k).unwrap().limits.requests_remaining, Some(7));

        // A reply that reports nothing keeps the reading.
        note(&k, &reqwest::header::HeaderMap::new());
        assert_eq!(last(&k).unwrap().limits.requests_remaining, Some(7));
        assert!(last(&key("https://api.example.test/v1", "m-2")).is_none());
    }
}
