//! Classifier for `ContextWindowExceeded` HTTP errors.
//!
//! The transport layer stringifies provider errors as
//! `HTTP error <status>: <body>` (see `src/providers/transport/client.rs`
//! in the root crate). Anthropic surfaces 400 `"prompt is too long"` for
//! over-context requests and 413 `"request too large"` for some deployments;
//! OpenAI surfaces 400 `context_length_exceeded`. We match the well-known
//! substrings rather than parsing structured JSON because the body format
//! is provider-specific and unstable, and the loop's recovery (front-evict
//! + retry, F22) doesn't need the exact number — just the
//! "drop oldest and try again" signal.
//!
//! Lifted from `src/providers/transport/client.rs::is_context_window_exceeded`
//! in Phase 9b.N.5b.5 — this is a pure bool helper over `&anyhow::Error`,
//! so it lives in the API crate.

use crate::retryable_error::stated_status;

/// Returns `true` if `e` represents an HTTP 400/413 context-window overflow.
///
/// F22's eviction loop relies on these substrings to trigger
/// front-eviction + retry.
pub fn is_context_window_exceeded(e: &anyhow::Error) -> bool {
    let msg = e.to_string();

    // The status the message states; one that states none is searched for
    // the number.
    let (has_400, has_413) = match stated_status(&msg) {
        Some(status) => (status == 400, status == 413),
        None => (msg.contains(" 400"), msg.contains(" 413")),
    };

    // 413 is unambiguous (request body too large) — Anthropic's
    // payload-too-large on some deployments.
    if has_413 {
        return true;
    }

    // 400 needs a second-tier substring match — many 400 responses are
    // validation errors, not context overflow.
    if has_400 {
        return msg.contains("prompt is too long")
            || msg.contains("context_length_exceeded")
            || msg.contains("maximum context length")
            || msg.contains("context window");
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_context_window_exceeded_detects_anthropic() {
        let e = anyhow::anyhow!("HTTP error 400: prompt is too long");
        assert!(is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_detects_openai() {
        let e = anyhow::anyhow!("HTTP error 400: context_length_exceeded");
        assert!(is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_detects_anthropic_maximum_context_length() {
        let e = anyhow::anyhow!("HTTP error 400: maximum context length is 200000 tokens");
        assert!(is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_detects_anthropic_context_window_phrase() {
        let e = anyhow::anyhow!("HTTP error 400: request exceeds context window");
        assert!(is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_detects_413() {
        let e = anyhow::anyhow!("HTTP error 413: request body too large");
        assert!(is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_returns_false_for_other_4xx() {
        let e = anyhow::anyhow!("HTTP error 422: validation failed");
        assert!(!is_context_window_exceeded(&e));
    }

    #[test]
    fn digits_in_the_body_are_not_the_status() {
        let e = anyhow::anyhow!("HTTP error 429: Limit 413 requests per minute");
        assert!(!is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_returns_false_for_500() {
        let e = anyhow::anyhow!("HTTP error 500: internal server error");
        assert!(!is_context_window_exceeded(&e));
    }

    #[test]
    fn test_is_context_window_exceeded_returns_false_for_non_http_error() {
        let e = anyhow::anyhow!("connection reset");
        assert!(!is_context_window_exceeded(&e));
    }
}
