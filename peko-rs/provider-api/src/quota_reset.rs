//! When a provider says its used-up quota comes back.
//!
//! A quota error (a plan's usage limit, a spent rate window) often says
//! when it resets, in one of a few ways: a reset field in the JSON body
//! (`"resets_at": 1765000000`, `"resets_in_seconds": 11520`, as ChatGPT
//! plan and Codex errors carry), a reset header the transport embedded as
//! `rate_limit_reset_at_unix=…`, words ("resets in 2h 30m", "Please try
//! again in 6m0s"), or a `Retry-After` header embedded as `retry_after=…s`.
//! [`quota_reset`] reads the first of those it finds, in that order: the
//! body's own fields are the most exact, and a `Retry-After` on a quota
//! error is often a short retry hint rather than the quota's reset.
//!
//! A run parked on a used-up quota waits for this time instead of backing
//! off blindly (ADR-089 amendment, 2026-12-02).

use chrono::{DateTime, TimeZone, Utc};

/// Past this, a stated reset is not one worth waiting for: the caller
/// backs off instead.
pub const MAX_QUOTA_RESET: chrono::Duration = chrono::Duration::days(31);

/// Body fields holding the reset as a moment: epoch seconds or
/// milliseconds, or an RFC 3339 string.
const MOMENT_FIELDS: &[&str] = &["resets_at", "reset_at", "resetsAt", "resetAt"];
/// Body fields holding the wait until the reset, in seconds.
const WAIT_FIELDS: &[&str] = &[
    "resets_in_seconds",
    "reset_in_seconds",
    "reset_after_seconds",
    "resets_after_seconds",
    "retry_after_seconds",
];
/// Words that lead a stated wait.
const WAIT_LEADS: &[&str] = &[
    "resets in ",
    "reset in ",
    "resets after ",
    "reset after ",
    "try again in ",
    "retry in ",
    "retry after ",
];

/// When the quota in `message` (an error's text) comes back, if it says
/// and that is after `now` and within [`MAX_QUOTA_RESET`].
#[must_use]
pub fn quota_reset(message: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let found = MOMENT_FIELDS
        .iter()
        .find_map(|key| field_value(message, key).and_then(moment))
        .or_else(|| {
            WAIT_FIELDS.iter().find_map(|key| {
                field_value(message, key)
                    .and_then(|v| v.parse::<f64>().ok())
                    .and_then(|secs| after(now, secs))
            })
        })
        .or_else(|| {
            token_value(message, "rate_limit_reset_at_unix=")
                .and_then(|v| v.parse::<i64>().ok())
                .and_then(|secs| Utc.timestamp_opt(secs, 0).single())
        })
        .or_else(|| stated_wait(message).and_then(|secs| after(now, secs)))
        .or_else(|| {
            ["(retry_after=", "rate_limit_retry_after="]
                .iter()
                .find_map(|lead| token_value(message, lead))
                .and_then(|v| v.trim_end_matches('s').parse::<f64>().ok())
                .and_then(|secs| after(now, secs))
        })?;
    (found > now && found - now <= MAX_QUOTA_RESET).then_some(found)
}

fn after(now: DateTime<Utc>, secs: f64) -> Option<DateTime<Utc>> {
    (secs.is_finite() && secs > 0.0)
        .then(|| now + chrono::Duration::milliseconds((secs * 1000.0) as i64))
}

/// The value after `"key"` in JSON-ish text (`"key": 123`, `"key":"…"`),
/// or after `key=` in a token list, unquoted.
fn field_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let quoted = format!("\"{key}\"");
    let at = text.find(&quoted)? + quoted.len();
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest
        .find(|c: char| c == '"' || c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(rest.len());
    let value = &rest[..end];
    (!value.is_empty() && value != "null").then_some(value)
}

/// The value right after `lead` up to the next `)`, `;`, `,` or space.
fn token_value<'a>(text: &'a str, lead: &str) -> Option<&'a str> {
    let at = text.find(lead)? + lead.len();
    let rest = &text[at..];
    let end = rest
        .find(|c: char| c == ')' || c == ';' || c == ',' || c.is_whitespace())
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// A moment: epoch seconds, epoch milliseconds, or RFC 3339.
fn moment(value: &str) -> Option<DateTime<Utc>> {
    if let Ok(n) = value.parse::<i64>() {
        return if n > 100_000_000_000 {
            Utc.timestamp_millis_opt(n).single()
        } else {
            Utc.timestamp_opt(n, 0).single()
        };
    }
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// The wait a stated lead names ("resets in 2h 30m", "try again in
/// 6m0s", "retry in 3 hours and 5 minutes"), in seconds.
fn stated_wait(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    let (at, lead) = WAIT_LEADS
        .iter()
        .filter_map(|lead| lower.find(lead).map(|at| (at, *lead)))
        .min_by_key(|(at, _)| *at)?;
    let mut rest = &lower[at + lead.len()..];
    let mut total = 0.0;
    let mut parts = 0;
    while parts < 6 {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if digits == 0 {
            break;
        }
        let Ok(number) = rest[..digits].parse::<f64>() else {
            break;
        };
        let after_number = rest[digits..].trim_start();
        let unit_len = after_number
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after_number.len());
        let Some(unit) = unit_seconds(&after_number[..unit_len]) else {
            break;
        };
        total += number * unit;
        parts += 1;
        rest = after_number[unit_len..].trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
        rest = rest.strip_prefix("and ").unwrap_or(rest);
    }
    (parts > 0 && total > 0.0).then_some(total)
}

fn unit_seconds(unit: &str) -> Option<f64> {
    Some(match unit {
        "ms" | "millisecond" | "milliseconds" => 0.001,
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
        "d" | "day" | "days" => 86_400.0,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).unwrap()
    }

    fn mins(found: Option<DateTime<Utc>>) -> Option<i64> {
        found.map(|at| (at - now()).num_minutes())
    }

    #[test]
    fn a_plans_usage_limit_body_gives_the_moment_or_the_wait() {
        let at = now() + chrono::Duration::hours(3);
        let body = format!(
            "HTTP error 429 (retry_after=1s): {{\"error\":{{\"type\":\"usage_limit_reached\",\
             \"message\":\"The usage limit has been reached\",\"plan_type\":\"plus\",\
             \"resets_at\":{},\"resets_in_seconds\":999}}}}",
            at.timestamp()
        );
        // The body's own moment wins over its wait and the short Retry-After.
        assert_eq!(quota_reset(&body, now()), Some(at));
        let wait_only = "HTTP error 429: {\"error\":{\"type\":\"usage_limit_reached\",\"resets_in_seconds\":11520}}";
        assert_eq!(mins(quota_reset(wait_only, now())), Some(192));
        let iso = format!("{{\"resets_at\": \"{}\"}}", at.to_rfc3339());
        assert_eq!(quota_reset(&iso, now()), Some(at));
        let millis = format!("{{\"resetsAt\":{}}}", at.timestamp_millis());
        assert_eq!(quota_reset(&millis, now()), Some(at));
    }

    #[test]
    fn stated_waits_in_words_are_read_whole() {
        let cases = [
            ("Rate limit reached. Please try again in 6m0s.", 6),
            ("Your usage limit resets in 2h 30m.", 150),
            ("Quota exhausted, retry in 3 hours and 5 minutes", 185),
            ("weekly limit reached; resets in 2 days", 2_880),
            ("Try again in 1.5h", 90),
        ];
        for (text, minutes) in cases {
            assert_eq!(mins(quota_reset(text, now())), Some(minutes), "{text}");
        }
    }

    #[test]
    fn header_tokens_are_read_after_the_body() {
        let reset = now() + chrono::Duration::minutes(40);
        let snapshot = format!(
            "HTTP error 429 (rate_limit_kind=Anthropic; rate_limit_reset_at_unix={}): rate_limit_error",
            reset.timestamp()
        );
        assert_eq!(quota_reset(&snapshot, now()), Some(reset));
        assert_eq!(
            mins(quota_reset(
                "HTTP error 429 (retry_after=600s): insufficient_quota",
                now()
            )),
            Some(10)
        );
    }

    #[test]
    fn no_reset_a_past_one_or_a_far_one_is_none() {
        assert_eq!(
            quota_reset("HTTP error 429: insufficient_quota", now()),
            None
        );
        let past = format!(
            "{{\"resets_at\":{}}}",
            (now() - chrono::Duration::minutes(5)).timestamp()
        );
        assert_eq!(quota_reset(&past, now()), None);
        assert_eq!(quota_reset("resets in 40 days", now()), None);
        assert_eq!(quota_reset("{\"resets_at\":null}", now()), None);
        // A number not followed by a unit is not a wait.
        assert_eq!(
            quota_reset("try again in a while (429 tokens)", now()),
            None
        );
    }
}
