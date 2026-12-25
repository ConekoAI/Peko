//! `RetryableError` trait — classifies whether an error warrants a
//! network-level retry. Lifted from
//! `src/providers/transport/retry.rs` in Phase 9b.N.5b.8 so the
//! agentic loop (now in `peko-engine`) can call it without taking a
//! `peko-engine → root` dep edge.
//!
//! The companion `RetryPolicy` (with `base_delay` / `backoff_multiplier` /
//! `max_delay`) and the `RetryExecutor` (the loop that drives the
//! actual retries) stay in root because they're coupled to
//! `crate::providers::transport::HttpClient`. Only the trait +
//! `anyhow::Error` impl move here — they're pure value-level helpers
//! that operate on the error message string.
//!
//! A message that states its status (`HTTP error NNN…`, how the
//! transport and the adapters word a refused request) is judged by that
//! status; digits elsewhere in it (a token limit, a request id) are not
//! one. Other messages are scanned for these codes:
//! - 429: rate-limited (retryable)
//! - 500/502/503/504: server errors (retryable)
//! - 529: Anthropic "site is overloaded" (retryable)
//!
//! Timeout/network-error string sniffing (`retry.rs:100-105`) also
//! lifts verbatim — these are the same triggers F31b's
//! `stream_retry` loop relies on.
//!
//! ## F40 typed classifier (PR #1 of the 429-rewrite workstream)
//!
//! The pre-F40 `is_retryable() -> bool` API flattens every retryable
//! error into one bucket, so a real "usage_limit_reached" (terminal)
//! and a transient 429 retry through identical mechanics. F40
//! introduces [`RetryClassification`] — a typed enum that separates
//! the semantic categories — plus a pluggable
//! [`RetryClassifier`] trait with a substring-based default
//! ([`BodyStringClassifier`]). The agentic loop pattern-matches on
//! the enum to distinguish terminal (no retry) from transient
//! (retry with delay). Existing `is_retryable` callers keep
//! working unchanged — the new classification path is opt-in
//! for sites that need it (the agentic loop's mid-stream retry
//! and the transport `RetryExecutor`).

use std::time::Duration;

/// Trait for errors that can be classified as retryable.
///
/// `RetryExecutor` (root-only) implements the actual retry policy and
/// uses this trait to decide whether to retry, how long to wait, and
/// when to give up. The trait is also used inline at
/// `crates/engine/src/agentic_loop.rs:1410, 1586` for the F31b
/// mid-stream retry path, so lifting it keeps that path independent
/// of root.
pub trait RetryableError {
    /// Returns true if this error warrants a retry.
    fn is_retryable(&self) -> bool;

    /// Extract HTTP status code if available.
    fn http_status(&self) -> Option<u16>;

    /// Server-suggested retry delay from the `Retry-After` header
    /// (RFC 7231 §7.1.3). When `Some`, [`RetryExecutor`] prefers
    /// this over computed exponential backoff — capped at the
    /// policy's `max_delay` so a hostile or stale header can't pin
    /// us forever. Defaults to `None`; implementers that produce
    /// raw upstream errors only need to override this when they
    /// can carry the hint.
    fn retry_after(&self) -> Option<Duration> {
        None
    }
}

/// The wait a message states: the `N` of `(retry_after=Ns`, which a rate-limit
/// snapshot may follow (`(retry_after=2s; rate_limit_kind=...)`). `None` for
/// zero.
fn stated_retry_after(msg: &str) -> Option<Duration> {
    let (_, rest) = msg.split_once("(retry_after=")?;
    let (secs, _) = rest.split_once('s')?;
    let secs: u64 = secs.parse().ok()?;
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// The status a message states: the `NNN` of its first `HTTP error NNN`.
pub(crate) fn stated_status(msg: &str) -> Option<u16> {
    msg.match_indices("HTTP error ").find_map(|(at, prefix)| {
        let rest = &msg[at + prefix.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        (end == 3).then(|| rest[..end].parse().ok()).flatten()
    })
}

/// Why a provider will not serve a model with the settings it was asked
/// with. Sending the request again cannot help; a person has to change
/// the key or the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The key was refused (HTTP 401, or a 403 that is not about what the
    /// request says).
    Key,
    /// The provider does not offer the model.
    Model,
}

/// The [`Refusal`] a provider's error states, or `None` for any other
/// error. Goes by the stated status alone, never by digits elsewhere in
/// the text, and a 403 about a quota or a bill is a disruption, not a
/// refused key; one about blocked or flagged content says nothing about
/// the key, which the next request may use. A missing model is a 404 about
/// a model or the code `model_not_found`: a bare 400 or 404 says too
/// little, so a 400 counts only in the words of a provider that answers a
/// wrong key or an unknown model with one.
#[must_use]
pub fn refusal(err: &anyhow::Error) -> Option<Refusal> {
    let msg = err.to_string();
    let status = stated_status(&msg)?;
    if BodyStringClassifier.classify(err).disruption().is_some() {
        return None;
    }
    match status {
        403 if is_about_content(&msg) => None,
        401 | 403 => Some(Refusal::Key),
        // Google ("Please pass a valid API key") and xAI.
        400 if contains_any(&msg, &["valid API key", "Incorrect API key"]) => Some(Refusal::Key),
        // OpenRouter, DeepSeek and Mistral.
        400 if contains_any(
            &msg,
            &[
                "is not a valid model ID",
                "Model Not Exist",
                "invalid_model",
            ],
        ) =>
        {
            Some(Refusal::Model)
        }
        404 if msg.to_ascii_lowercase().contains("model") => Some(Refusal::Model),
        400..=499 if msg.contains("model_not_found") => Some(Refusal::Model),
        _ => None,
    }
}

/// Whether an error says the provider would not take what the request
/// says. "Flagged" and "blocked" are also said of accounts and keys, so
/// they count only next to a word for the content.
fn is_about_content(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    if contains_any(
        &lower,
        &[
            "moderat",
            "content policy",
            "content_policy",
            "content filter",
            "content_filter",
            "content violates",
            "safety filter",
            "flagged_input",
        ],
    ) {
        return true;
    }
    ["content", "input", "message", "output", "prompt", "request"]
        .iter()
        .any(|what| {
            ["blocked", "flagged"].iter().any(|done| {
                lower.contains(&format!("{done} {what}"))
                    || ["", " is", " was", " has been", "s were"]
                        .iter()
                        .any(|be| lower.contains(&format!("{what}{be} {done}")))
            })
        })
}

/// The first of `codes` the message reports: the status it states, or,
/// when it states none, one of them written as a word of its own.
fn reported_status(msg: &str, codes: &[u16]) -> Option<u16> {
    let stated = stated_status(msg);
    codes.iter().copied().find(|code| match stated {
        Some(status) => status == *code,
        None => msg.contains(&format!(" {code}")),
    })
}

impl RetryableError for anyhow::Error {
    fn is_retryable(&self) -> bool {
        let msg = self.to_string();

        // "HTTP error 429: ..." or "status 429 Too Many Requests"
        if reported_status(&msg, &[429, 500, 502, 503, 504, 529]).is_some() {
            return true;
        }

        // Check for timeout/network-related errors (reqwest's own
        // deadline reads "operation timed out")
        if msg.contains("timeout")
            || msg.contains("timed out")
            || msg.contains("connection")
            || msg.contains("reset")
            || msg.contains("refused")
        {
            return true;
        }

        false
    }

    fn http_status(&self) -> Option<u16> {
        let msg = self.to_string();

        // 400, 401, 408 and 413 are named here though `is_retryable()`
        // leaves them out: sending the same request again cannot fix them.
        reported_status(&msg, &[400, 401, 408, 413, 429, 500, 502, 503, 504, 529])
    }

    fn retry_after(&self) -> Option<Duration> {
        // `HttpClient` embeds the upstream `Retry-After` header into
        // the error message as `(retry_after=Ns)` when it's a positive
        // integer; see `classify_http_error` in client.rs. We pull it
        // back out here so the executor can wait the server-suggested
        // interval instead of guessing. A malformed or absent hint
        // yields `None` and the executor falls back to its computed
        // exponential backoff — no behavioral regression for providers
        // that don't send the header.
        stated_retry_after(&self.to_string())
    }
}

/// Semantic classification of a 4xx/5xx/throttle error.
///
/// F40 typed classifier (PR #1 of the 429-rewrite workstream):
/// replaces the pre-F40 `is_retryable: bool` with an enum the
/// agentic loop can pattern-match on. Why the richer shape?
///
/// - **Body-subtype differentiation**: a 429 carrying
///   `usage_limit_reached` (terminal — codex
///   [`CodexErr::UsageLimitReached`] analog) is NOT the same kind of
///   failure as a 429 carrying `rate_limit_exceeded` (transient,
///   retryable). The pre-F40 `is_retryable: bool` collapsed both
///   into "retry", so users with exhausted quota burned the full
///   retry budget before seeing the error.
///
/// - **Codex parity**: codex's `ApiError` / `CodexErr` enumerates
///   `RateLimit`, `QuotaExceeded`, `UsageLimitReached`, etc. The
///   [`RetryClassification`] enum is peko's lean equivalent — flat,
///   `Clone`+`Eq`, no provider-specific state.
///
/// Note: order of variants matters for the `PartialEq` derived impl;
/// the enum is ordered from "happens-frequently-but-OK-to-retry"
/// to "happens-frequently-and-terminal" so a quick
/// `matches!(c, RetryClassification::Transient { .. })` is the
/// common path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryClassification {
    /// Transient failure with an optional server-suggested delay.
    /// Retry sites sleep `retry_after` (capped at the policy's
    /// `max_delay`) and re-issue the request; if `retry_after` is
    /// `None` they fall back to computed exponential backoff.
    ///
    /// Triggers: generic 429, generic 500/502/503/504, generic 529,
    /// network timeouts, connection reset / refused. These match
    /// the `RetryableError::is_retryable` substring set so the two
    /// classifiers agree on "is this a retry candidate?" — the
    /// difference is `is_retryable` returns `true` and stops there
    /// while `classify` returns the explicit variant.
    Transient {
        /// Server-suggested delay (`Retry-After` header parsed).
        /// `None` means the provider did not emit the header and
        /// the caller should fall back to computed backoff.
        retry_after: Option<Duration>,
    },
    /// HTTP 401 / Unauthorized. NOT a retry candidate; the loop surfaces
    /// it.
    AuthFailure,
    /// OpenAI Responses `usage_limit_reached` body code. Terminal —
    /// the user has exhausted their plan. (codex analog:
    /// `CodexErr::UsageLimitReached`.)
    UsageLimitReached,
    /// OpenAI Responses `usage_not_included` body code. Terminal —
    /// the user must add billing. (codex analog:
    /// `CodexErr::UsageNotIncluded`.)
    UsageNotIncluded,
    /// Billing / quota family: `insufficient_quota`,
    /// `quota_exceeded`, `billing_hard_limit`. Terminal. (codex
    /// analog: `ApiError::QuotaExceeded`.)
    QuotaExceeded,
    /// 400 / 413 / `invalid_request`. Terminal — recovery requires
    /// changing the request shape (smaller prompt, different
    /// schema, etc.) and is out of scope for retry.
    InvalidRequest,
    /// Reserved: no message classifies here any more. ADR-089 D1 counts
    /// a provider's `server_is_overloaded` / `slow_down` as the provider
    /// being unreachable for now ([`Self::Transient`]), not as final.
    RateLimitedTerminal,
    /// Context-window exceeded: `prompt is too long`,
    /// `context_length_exceeded`, etc. Handled by F22's
    /// front-evict path in `agentic_loop::stream_with_eviction`,
    /// not by retry. Surfaced here so the retry classifier can
    /// pass-through without triggering a retry.
    ContextWindowExceeded,
}

/// ADR-089 D1: the disruptions a run recovers from on its own, as the
/// provider reports them. (The third, the peko's own spending limit, is
/// the typed `peko_quota::QuotaError`, recognized where it is raised.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disruption {
    /// The provider's quota, plan, or billing limit; when it resets is
    /// unknown.
    ProviderQuota,
    /// The provider can't be reached or is overloaded right now.
    ProviderUnreachable,
}

impl Disruption {
    /// A stable name for status surfaces (`provider_quota`, …).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProviderQuota => "provider_quota",
            Self::ProviderUnreachable => "provider_unreachable",
        }
    }
}

impl RetryClassification {
    /// The disruption this error is, if it is one; `None` is a failure
    /// that waiting will not fix (a bad request, bad credentials, a
    /// context window still too small).
    #[must_use]
    pub fn disruption(&self) -> Option<Disruption> {
        match self {
            Self::Transient { .. } => Some(Disruption::ProviderUnreachable),
            Self::QuotaExceeded | Self::UsageLimitReached | Self::UsageNotIncluded => {
                Some(Disruption::ProviderQuota)
            }
            Self::AuthFailure
            | Self::InvalidRequest
            | Self::RateLimitedTerminal
            | Self::ContextWindowExceeded => None,
        }
    }

    /// `true` if this classification allows the retry site to
    /// re-issue the request after sleeping. The classifier's order
    /// means terminal variants (`QuotaExceeded`,
    /// `UsageLimitReached`, etc.) all return `false` — they must
    /// NOT retry.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Transient { .. })
    }

    /// Server-suggested delay (only meaningful for `Transient`).
    /// Convenience accessor so retry sites don't have to
    /// pattern-match on the inner `Option` themselves.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Transient { retry_after } => *retry_after,
            _ => None,
        }
    }
}

/// Pluggable classifier that maps `&anyhow::Error` into a
/// [`RetryClassification`].
///
/// The default impl ([`BodyStringClassifier`]) scans the error
/// message string (built by
/// `peko_providers::transport::client`'s `classify_http_error`,
/// which embeds the status code AND the error body verbatim).
/// Wiring this trait object through `Arc<dyn RetryClassifier>` lets
/// future per-adapter classifiers (Responses-API error codes,
/// Anthropic unified headers, etc.) replace the substring path
/// without changing call sites.
///
/// ## Why pass through `anyhow::Error`
///
/// The transport layer builds `anyhow::Error` chains that carry
/// the upstream `error_text` body AND the parsed status code AND
/// the `Retry-After` hint all in one structured string. A
/// substring classifier sees all three signals. Per-adapter
/// classifiers can override `classify` to parse the JSON body
/// directly once the adapter has full JSON access (Responses API,
/// Anthropic Messages JSON body).
pub trait RetryClassifier: Send + Sync {
    /// Classify the error into a [`RetryClassification`].
    ///
    /// Implementations MUST inspect the error chain
    /// (`err.chain()` or `err.to_string()`). Returning `Transient`
    /// for an unrecognized error is the safe fallback; returning
    /// `InvalidRequest` is the loud fallback.
    fn classify(&self, err: &anyhow::Error) -> RetryClassification;

    /// Server-suggested retry delay (RFC 7231 §7.1.3 header value,
    /// body-regex like "try again in Ns", or wire-shape-specific
    /// parsing). Default `None` — only re-implement when you have
    /// a richer source than the substring `(retry_after=Ns)`
    /// marker that `classify_http_error` emits.
    fn retry_after(&self, err: &anyhow::Error) -> Option<Duration> {
        let _ = err;
        None
    }
}

/// Default [`RetryClassifier`] impl: substring-scan the
/// `anyhow::Error` chain for known status codes and vendor-specific
/// error body substrings.
///
/// Order is **most-specific-first** so a message like
/// `"HTTP error 429: usage_limit_reached"` resolves to
/// `UsageLimitReached` (terminal), not `Transient { retry_after }`.
/// A naive "429 → transient" rule would re-iterate the audit's P0
/// finding for quota-exhausted users; the precedence order closes
/// that gap at the classifier level so both transport and engine
/// retry sites agree.
///
/// Matches [`RetryableError::is_retryable`]'s substring set (429 /
/// 500 / 502 / 503 / 504 / 529, "timeout" / "timed out",
/// "connection reset", "refused") — every error that the legacy bool classifier
/// flagged as retryable, `classify` flags as `Transient`, just
/// with the richer variant shape.
#[derive(Debug, Default, Clone, Copy)]
pub struct BodyStringClassifier;

impl RetryClassification {
    fn from_msg_substring(msg: &str) -> Self {
        // Per the docstring, most-specific vendor body codes win
        // over generic status codes.
        if msg.contains("usage_limit_reached") {
            return Self::UsageLimitReached;
        }
        if msg.contains("usage_not_included") {
            return Self::UsageNotIncluded;
        }
        // ADR-089 D1: an overloaded provider is unreachable for now, not
        // gone for good — retry it like any transient error.
        if msg.contains("server_is_overloaded") || msg.contains("slow_down") {
            return Self::Transient { retry_after: None };
        }
        if contains_any(
            msg,
            &["insufficient_quota", "quota_exceeded", "billing_hard_limit"],
        ) {
            return Self::QuotaExceeded;
        }
        if contains_any(
            msg,
            &[
                "prompt is too long",
                "context_length_exceeded",
                "maximum context length",
                "context window",
            ],
        ) {
            return Self::ContextWindowExceeded;
        }
        // Past the provider's own codes above, a stated status decides
        // before the rest of the wording does. A status with no rule here
        // is left to the wording below.
        let stated = stated_status(msg);
        // ADR-089 D1: a 402 or 403 about the account's quota, plan, or
        // billing — and a 429 about its plan or billing — is the
        // provider's quota, not a bad request or a short rate limit.
        // A 429 that only says "quota" stays transient: some providers
        // word a per-minute rate limit that way.
        let lower = msg.to_ascii_lowercase();
        const ACCOUNT: &[&str] = &[
            "billing",
            "credit",
            "insufficient balance",
            "payment",
            "usage limit",
            "plan limit",
            "upgrade your plan",
        ];
        // `(retry_after=Ns)` is not carried in `Transient` here:
        // `RetryClassifier::retry_after` reads it on demand.
        match stated {
            Some(400 | 413) => return Self::InvalidRequest,
            Some(401) => return Self::AuthFailure,
            Some(402 | 403) if lower.contains("quota") || contains_any(&lower, ACCOUNT) => {
                return Self::QuotaExceeded;
            }
            Some(429) if contains_any(&lower, ACCOUNT) => return Self::QuotaExceeded,
            Some(429 | 500 | 502 | 503 | 504 | 529) => {
                return Self::Transient { retry_after: None };
            }
            _ => {}
        }
        // The codes to look for in the text, only when it states none.
        let code = |codes: &[&str]| stated.is_none() && contains_any(msg, codes);
        if code(&["401"]) || msg.contains("Unauthorized") {
            return Self::AuthFailure;
        }
        if code(&["400", "413"])
            || contains_any(
                msg,
                &["Bad Request", "Payload Too Large", "invalid_request"],
            )
        {
            return Self::InvalidRequest;
        }
        if code(&["429", "529", "500", "502", "503", "504"])
            || contains_any(msg, &["Too Many Requests", "rate limit", "Overloaded"])
        {
            return Self::Transient { retry_after: None };
        }
        // Network-shape keywords match the existing
        // `RetryableError::is_retryable` set; classified as
        // Transient with no server-suggested delay (the source is
        // connection-level, not throttle-level). reqwest reports its
        // own deadline as "operation timed out", with no "timeout" in
        // the text: a stalled stream or send must still retry.
        if contains_any(
            msg,
            &[
                "timeout",
                "timed out",
                "connection reset",
                "refused",
                "connection error",
            ],
        ) {
            return Self::Transient { retry_after: None };
        }
        // ADR-089 D1: the rest of the transport's vocabulary (reqwest,
        // hyper, TLS) — the provider couldn't be reached, which waiting
        // fixes. Before, these fell through to `InvalidRequest` and a DNS
        // blip failed the turn at once.
        if contains_any(
            &lower,
            &[
                "error sending request",
                "error trying to connect",
                "dns error",
                "failed to lookup address",
                "connection closed",
                "connection aborted",
                "broken pipe",
                "unexpected eof",
                "error decoding response body",
                "request or response body error",
                "incomplete message",
                "network is unreachable",
                "no route to host",
                "host unreachable",
                "tls handshake",
                // `peko_providers::net`: a request given up on because
                // the computer changed network while it waited.
                "the network changed",
            ],
        ) {
            return Self::Transient { retry_after: None };
        }

        // Unknown error — return InvalidRequest so retry sites
        // surface immediately instead of looping on a possibly-
        // unrecoverable condition.
        Self::InvalidRequest
    }
}

impl RetryClassifier for BodyStringClassifier {
    fn classify(&self, err: &anyhow::Error) -> RetryClassification {
        RetryClassification::from_msg_substring(&err.to_string())
    }

    fn retry_after(&self, err: &anyhow::Error) -> Option<Duration> {
        // Mirror `RetryableError::retry_after for anyhow::Error`:
        // parse the `(retry_after=Ns)` substring that
        // `classify_http_error` emits when the upstream sent a
        // positive-integer `Retry-After` header.
        stated_retry_after(&err.to_string())
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

#[cfg(test)]
mod classification_tests {
    use super::*;

    fn classify(s: &str) -> RetryClassification {
        BodyStringClassifier.classify(&anyhow::anyhow!("{s}"))
    }

    #[test]
    fn terminal_usage_limit_reached_wins_over_generic_429() {
        // Audit P0: a 429 + `usage_limit_reached` body MUST NOT
        // retry.
        let c = classify("HTTP error 429 (retry_after=1s): usage_limit_reached");
        assert_eq!(c, RetryClassification::UsageLimitReached);
        assert!(!c.is_retryable());
    }

    #[test]
    fn terminal_usage_not_included() {
        let c = classify("HTTP error 429: usage_not_included");
        assert_eq!(c, RetryClassification::UsageNotIncluded);
    }

    #[test]
    fn terminal_insufficient_quota() {
        let c = classify("HTTP error 429: insufficient_quota");
        assert_eq!(c, RetryClassification::QuotaExceeded);
    }

    /// A provider that will not answer this text has not refused the key.
    #[test]
    fn a_403_about_the_content_is_not_a_refused_key() {
        for body in [
            r#"{"error":{"message":"openai/gpt-5 requires moderation on OpenAI. Your input was flagged for \"violence\".","code":403,"metadata":{"reasons":["violence"],"flagged_input":"..."}}}"#,
            r#"{"code":"permission_denied","error":"Content violates usage guidelines. Team: t, API key ID: k, Failed check: SAFETY_CHECK_TYPE_CYBER"}"#,
            r#"{"error":{"code":"content_filter","message":"The response was filtered"}}"#,
            "Your request was blocked.",
            "This prompt has been blocked by our Content Policy",
            "Blocked content",
            "Some of your messages were flagged",
            "The text you sent was moderated",
        ] {
            let error = anyhow::anyhow!("HTTP error 403: {body}");
            assert_eq!(refusal(&error), None, "{body}");
        }
        // The account or the key is what is refused here.
        for body in [
            "Your account has been flagged for unusual activity",
            "This API key has been blocked",
            "Your account is blocked. Write to us to request a review.",
            "Your account is blocked. Request a review.",
            "Requests to this API method are blocked.",
            r#"{"error":{"message":"Your authentication token does not have access","type":"permission_error"}}"#,
        ] {
            let error = anyhow::anyhow!("HTTP error 403: {body}");
            assert_eq!(refusal(&error), Some(Refusal::Key), "{body}");
        }
    }

    #[test]
    fn a_refusal_is_read_from_the_stated_status() {
        let said = |s: &str| refusal(&anyhow::anyhow!("{s}"));
        for (msg, want) in [
            ("HTTP error 401: bad key", Some(Refusal::Key)),
            ("HTTP error 403: not allowed", Some(Refusal::Key)),
            (
                "HTTP error 404: {\"type\":\"not_found_error\",\"message\":\"model: x\"}",
                Some(Refusal::Model),
            ),
            (
                "HTTP error 400: {\"code\":\"model_not_found\"}",
                Some(Refusal::Model),
            ),
            // Google, then xAI: a wrong key is a 400 there.
            (
                "HTTP error 400: [{\"error\":{\"code\":400,\"message\":\"Please pass a valid \
                 API key\",\"status\":\"INVALID_ARGUMENT\"}}]",
                Some(Refusal::Key),
            ),
            (
                "HTTP error 400: {\"code\":\"invalid-argument\",\"error\":\"Incorrect API key \
                 provided. You can obtain an API key from https://console.x.ai.\"}",
                Some(Refusal::Key),
            ),
            (
                "HTTP error 400: {\"error\":{\"message\":\"x/y is not a valid model ID\",\"code\":400}}",
                Some(Refusal::Model),
            ),
            (
                "HTTP error 400: {\"error\":{\"message\":\"Model Not Exist\"}}",
                Some(Refusal::Model),
            ),
            // Quota and outages are waited out.
            ("HTTP error 403: monthly quota exhausted", None),
            ("HTTP error 503: 401 from upstream", None),
            // Too little to go by.
            ("HTTP error 404: <html>Not Found</html>", None),
            ("HTTP error 400: the model rejects this schema", None),
            ("request 40123 failed", None),
            ("exit status 1: 401 Unauthorized", None),
        ] {
            assert_eq!(said(msg), want, "{msg}");
        }
    }

    /// ADR-089 D1: what each kind of error is.
    #[test]
    fn errors_sort_into_the_three_disruptions() {
        use Disruption::{ProviderQuota, ProviderUnreachable};
        for (msg, want) in [
            // The provider's quota, plan, or billing.
            ("HTTP error 429: insufficient_quota", Some(ProviderQuota)),
            (
                "HTTP error 403: {\"error\":\"monthly quota exhausted\"}",
                Some(ProviderQuota),
            ),
            ("HTTP error 402: Payment Required", Some(ProviderQuota)),
            (
                "HTTP error 429: your credit balance is too low",
                Some(ProviderQuota),
            ),
            // Unreachable, for now.
            (
                "HTTP error 503: Service Unavailable",
                Some(ProviderUnreachable),
            ),
            (
                "HTTP error 429: Too Many Requests",
                Some(ProviderUnreachable),
            ),
            (
                "HTTP error 429: Quota exceeded for metric requests per minute",
                Some(ProviderUnreachable),
            ),
            (
                "error sending request for url (https://api.example.com/v1/chat)",
                Some(ProviderUnreachable),
            ),
            (
                "error trying to connect: dns error: failed to lookup address information",
                Some(ProviderUnreachable),
            ),
            (
                "connection closed before message completed",
                Some(ProviderUnreachable),
            ),
            ("operation timed out", Some(ProviderUnreachable)),
            (
                "the network changed before an answer came; trying again the new way",
                Some(ProviderUnreachable),
            ),
            // Failures waiting won't fix.
            ("HTTP error 401: Unauthorized", None),
            ("HTTP error 403: account_deactivated", None),
            ("HTTP error 400: invalid_request_error", None),
            (
                "HTTP error 429: load balancer rejected the request",
                Some(ProviderUnreachable),
            ),
            ("something nobody has seen", None),
        ] {
            assert_eq!(classify(msg).disruption(), want, "{msg}");
        }
    }

    #[test]
    fn an_overloaded_provider_is_unreachable_for_now() {
        let c = classify("HTTP error 529: server_is_overloaded");
        assert!(c.is_retryable());
        assert_eq!(c.disruption(), Some(Disruption::ProviderUnreachable));
    }

    #[test]
    fn slow_down_is_unreachable_for_now() {
        let c = classify("HTTP error 429: slow_down");
        assert!(c.is_retryable());
    }

    #[test]
    fn transient_429_carries_retry_after_via_method() {
        let c = classify("HTTP error 429 (retry_after=2s): rate limit exceeded");
        assert!(c.is_retryable(), "plain 429 should still retry: {c:?}");
        // The (retry_after=Ns) substring is parsed by retry_after(),
        // not by classify() — keeping classify() synchronous / pure.
        let hint = BodyStringClassifier.retry_after(&anyhow::anyhow!(
            "HTTP error 429 (retry_after=2s): rate limit exceeded"
        ));
        assert_eq!(hint, Some(Duration::from_secs(2)));
    }

    #[test]
    fn transient_529_overloaded() {
        let c = classify("HTTP error 529: site overloaded, try later");
        assert!(c.is_retryable());
    }

    #[test]
    fn transient_5xx_family() {
        for body in [
            "HTTP error 500",
            "HTTP error 502 bad gateway",
            "HTTP error 503",
            "HTTP error 504",
        ] {
            let c = classify(body);
            assert!(c.is_retryable(), "5xx should retry: {body} => {c:?}");
        }
    }

    #[test]
    fn transient_network_keywords() {
        for body in [
            "connection refused",
            "connection reset by peer",
            "request timeout",
            "connection error",
        ] {
            let c = classify(body);
            assert!(c.is_retryable(), "{body} should retry, got {c:?}");
        }
    }

    /// reqwest's own deadline renders as "operation timed out" (its
    /// `TimedOut` source), never "timeout". On MiMo a stalled stream
    /// hit the 300 s client deadline mid-body; classified
    /// `InvalidRequest`, it was not retried and the genesis turn
    /// failed (peko-benchmark MEMORY_HEARTBEAT_ROUND4_MIMO_2026-10-18).
    #[test]
    fn reqwest_deadline_is_transient() {
        for msg in [
            "Stream error: request or response body error: operation timed out",
            "error sending request for url (https://api.example/v1/messages): \
             operation timed out",
        ] {
            let c = classify(msg);
            assert!(c.is_retryable(), "{msg} should retry, got {c:?}");
            assert!(anyhow::anyhow!("{msg}").is_retryable(), "legacy: {msg}");
        }
    }

    #[test]
    fn auth_401_separate_variant() {
        let c = classify("HTTP error 401: invalid api key");
        assert_eq!(c, RetryClassification::AuthFailure);
        assert!(!c.is_retryable());
    }

    #[test]
    fn context_window_substrings() {
        for body in [
            "HTTP error 400: prompt is too long",
            "HTTP error 400: context_length_exceeded",
            "HTTP error 400: maximum context length",
            "HTTP error 400: context window exceeded",
        ] {
            let c = classify(body);
            assert_eq!(
                c,
                RetryClassification::ContextWindowExceeded,
                "{body} should classify as context-window: {c:?}"
            );
        }
    }

    #[test]
    fn invalid_request_400_or_413() {
        for body in [
            "HTTP error 400",
            "HTTP error 413: Payload Too Large",
            "invalid_request: foo",
        ] {
            let c = classify(body);
            assert_eq!(c, RetryClassification::InvalidRequest);
        }
    }

    /// Digits in the body (a limit, a count, a request id) are not the
    /// status: the message states that itself.
    #[test]
    fn the_stated_status_decides_over_digits_in_the_body() {
        for msg in [
            "HTTP error 429: Limit 400000 tokens per minute",
            "HTTP error 429 (retry_after=2s; rate_limit_tokens_limit=400000): slower",
            "HTTP error 503: upstream failed (request id req_84013f)",
            "HTTP error 500: internal error, id 413",
            "HTTP error 529: Overloaded (req_400401)",
        ] {
            let error = anyhow::anyhow!("{msg}");
            assert!(classify(msg).is_retryable(), "{msg}");
            assert!(error.is_retryable(), "{msg}");
            assert_eq!(error.http_status(), msg[11..14].parse().ok(), "{msg}");
        }
        assert_eq!(
            classify("HTTP error 429: request 401 of 400: check your plan and billing"),
            RetryClassification::QuotaExceeded
        );
        for (msg, want) in [
            (
                "HTTP error 400: max_tokens must be under 500 (id 401)",
                RetryClassification::InvalidRequest,
            ),
            (
                "HTTP error 401: bad key (id 429500)",
                RetryClassification::AuthFailure,
            ),
            (
                "HTTP error 404: no model named gpt-500 (id 429)",
                RetryClassification::InvalidRequest,
            ),
        ] {
            assert_eq!(classify(msg), want, "{msg}");
            assert!(!anyhow::anyhow!("{msg}").is_retryable(), "{msg}");
        }
        // Behind a context, too.
        assert!(classify("the model did not answer: HTTP error 429: limit 400000").is_retryable());
    }

    /// A message that states no status is still read for one.
    #[test]
    fn a_message_without_a_stated_status_is_scanned() {
        for (msg, status, retryable) in [
            ("429 Too Many Requests", None, true),
            ("server answered with status 503", Some(503), true),
            ("status 401 from the gateway", Some(401), false),
            ("Provider error: 400 from upstream", Some(400), false),
        ] {
            assert_eq!(anyhow::anyhow!("{msg}").http_status(), status, "{msg}");
            assert_eq!(classify(msg).is_retryable(), retryable, "{msg}");
        }
    }

    #[test]
    fn unknown_error_falls_through_to_invalid_request() {
        // Unrecognized body — loud fallback so retry doesn't loop
        // forever on a malformed error.
        let c = classify("totally unrecognized: xyzabc");
        assert_eq!(c, RetryClassification::InvalidRequest);
    }

    #[test]
    fn retry_after_zero_is_dropped_to_none() {
        let hint = BodyStringClassifier
            .retry_after(&anyhow::anyhow!("HTTP error 429 (retry_after=0s): nope"));
        assert_eq!(hint, None);
    }

    #[test]
    fn retry_after_is_read_when_a_snapshot_follows_it() {
        let err = anyhow::anyhow!(
            "HTTP error 429 (retry_after=7s; rate_limit_kind=Anthropic; rate_limit_requests_remaining=0): slow down"
        );
        let want = Some(Duration::from_secs(7));
        assert_eq!(BodyStringClassifier.retry_after(&err), want);
        assert_eq!(RetryableError::retry_after(&err), want);
    }

    #[test]
    fn retry_after_absent_string_returns_none() {
        let hint = BodyStringClassifier.retry_after(&anyhow::anyhow!("HTTP error 429: no hint"));
        assert_eq!(hint, None);
    }

    #[test]
    fn retry_after_garbage_returns_none() {
        let hint = BodyStringClassifier
            .retry_after(&anyhow::anyhow!("HTTP error 429 (retry_after=abc): bad"));
        assert_eq!(hint, None);
    }
}
