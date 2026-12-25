//! Disruptions (ADR-089 D1, D4): which errors waiting fixes, and how
//! long to wait. Shared by parked conversation runs
//! (`principal::parking`) and runs that wait in place (subagent tasks,
//! `agents::subagent_executor`).

use std::time::Duration;

use chrono::{DateTime, Utc};

/// The peko's own spending limit.
pub const PEKO_LIMIT: &str = "peko_limit";
/// The provider's quota, plan, or billing limit.
pub const PROVIDER_QUOTA: &str = "provider_quota";
/// The provider can't be reached, or is overloaded.
pub const PROVIDER_UNREACHABLE: &str = "provider_unreachable";
/// A failure waiting will not fix.
pub const FAILED: &str = "failed";
/// What a visitor may spend through the peko is spent (ADR-141 D8): only
/// that conversation waits, until the budget's period starts again or the
/// owner allows more.
pub const VISITOR_BUDGET: &str = "visitor_budget";

/// First wait after the provider's quota ran out; it doubles per failed
/// attempt up to [`QUOTA_CAP`].
pub const QUOTA_BASE: Duration = Duration::from_mins(1);
pub const QUOTA_CAP: Duration = Duration::from_hours(24);
/// First wait after the provider was unreachable; doubles up to
/// [`UNREACHABLE_CAP`].
pub const UNREACHABLE_BASE: Duration = Duration::from_secs(30);
pub const UNREACHABLE_CAP: Duration = Duration::from_hours(1);
/// When the peko's own limit names no reset, look again after this.
const LIMIT_FALLBACK: Duration = Duration::from_hours(1);
/// After a provider's stated reset, wait this much more: clocks differ,
/// and a quota often comes back a moment late.
pub const RESET_GRACE: Duration = Duration::from_secs(30);

/// A disruption, ready to wait on.
#[derive(Debug, Clone)]
pub struct Disrupted {
    pub kind: &'static str,
    pub message: String,
    /// When it ends: the peko's limit resets (from its `QuotaError`), or
    /// the provider's quota comes back, when its error said so
    /// (`peko_provider_api::quota_reset`).
    pub resets_at: Option<DateTime<Utc>>,
}

/// Which disruption an error is, or [`FAILED`].
#[must_use]
pub fn failure_kind(error: &anyhow::Error) -> &'static str {
    if error
        .chain()
        .any(|cause| cause.is::<peko_quota::BudgetSpent>())
        || error.to_string().contains(VISITOR_BUDGET_TEXT)
    {
        return VISITOR_BUDGET;
    }
    if error
        .chain()
        .any(|cause| cause.is::<peko_quota::QuotaError>())
        || matches!(
            error.downcast_ref::<peko_engine::AgenticError>(),
            Some(peko_engine::AgenticError::Quota(_))
        )
        || is_peko_limit_text(&error.to_string())
    {
        return PEKO_LIMIT;
    }
    use peko_provider_api::RetryClassifier as _;
    peko_provider_api::BodyStringClassifier
        .classify(error)
        .disruption()
        .map_or(FAILED, peko_provider_api::Disruption::as_str)
}

/// The disruption an error is — `None` for a failure.
#[must_use]
pub fn disrupted(error: &anyhow::Error) -> Option<Disrupted> {
    let kind = failure_kind(error);
    (kind != FAILED).then(|| Disrupted {
        kind,
        message: error.to_string(),
        resets_at: match kind {
            PEKO_LIMIT | VISITOR_BUDGET => resets_at(error),
            PROVIDER_QUOTA => peko_provider_api::quota_reset(&error.to_string(), Utc::now()),
            _ => None,
        },
    })
}

/// Why a model cannot be used until someone changes its key or picks
/// another model. Waiting does not fix it, as it does a [`Disrupted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModelUnusable {
    /// The provider refused the key, or the sign-in ended.
    KeyRefused,
    /// There is no key for it.
    NoKey,
    /// No model is chosen, or it is not in the catalog, or the provider
    /// does not offer it.
    NoModel,
}

impl ModelUnusable {
    /// A stable name, the `reason` of the owner's notice.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KeyRefused => "key_refused",
            Self::NoKey => "no_key",
            Self::NoModel => "no_model",
        }
    }
}

/// Why the model cannot be used, from the text of a turn's error; `None`
/// for any other failure. Only for errors of model calls: another tool's
/// output may say the same words about something else.
#[must_use]
pub fn model_unusable(error: &str) -> Option<ModelUnusable> {
    use peko_providers::resolver::{NO_KEY_TEXT, NO_MODEL_TEXT, UNKNOWN_MODEL_TEXT};
    if error.contains(NO_KEY_TEXT) {
        return Some(ModelUnusable::NoKey);
    }
    if error.contains(NO_MODEL_TEXT) || error.contains(UNKNOWN_MODEL_TEXT) {
        return Some(ModelUnusable::NoModel);
    }
    if error.contains(peko_providers::chatgpt::SIGN_IN_AGAIN) {
        return Some(ModelUnusable::KeyRefused);
    }
    peko_provider_api::refusal(&anyhow::anyhow!("{error}")).map(|refusal| match refusal {
        peko_provider_api::Refusal::Key => ModelUnusable::KeyRefused,
        peko_provider_api::Refusal::Model => ModelUnusable::NoModel,
    })
}

/// How a [`peko_quota::BudgetSpent`] reads (its text survives a stream).
const VISITOR_BUDGET_TEXT: &str = "visitor budget spent: ";

/// The peko's own limit, when only its text survived (the stream carries
/// the error as text): every `QuotaError` reads "… quota exceeded: … /
/// … (resets at …)" or "USD budget exceeded: … (resets at …)".
fn is_peko_limit_text(message: &str) -> bool {
    (message.contains("quota exceeded: ") || message.contains("budget exceeded: "))
        && message.contains("(resets at ")
}

/// When the peko's own limit resets, from its `QuotaError` or, when only
/// the text survived, its "(resets at …)".
fn resets_at(error: &anyhow::Error) -> Option<DateTime<Utc>> {
    use peko_quota::QuotaError as Q;
    let budget = error.chain().find_map(|cause| {
        cause
            .downcast_ref::<peko_quota::BudgetSpent>()
            .map(|b| b.resets_at)
    });
    if budget.is_some() {
        return budget;
    }
    let typed = error.chain().find_map(|cause| {
        cause.downcast_ref::<Q>().map(|q| match q {
            Q::InputTokensExceeded { window_end, .. }
            | Q::OutputTokensExceeded { window_end, .. }
            | Q::RequestCountExceeded { window_end, .. }
            | Q::BudgetExceeded { window_end, .. } => *window_end,
        })
    });
    typed.or_else(|| {
        let text = error.to_string();
        let start = text.find("(resets at ")? + "(resets at ".len();
        let end = text[start..].find(')')? + start;
        let stamp = text[start..end].trim().trim_end_matches(" UTC");
        chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.f")
            .ok()
            .map(|naive| naive.and_utc())
    })
}

/// When to try again after `attempts` failed attempts (ADR-089 D4).
#[must_use]
pub fn next_attempt(disrupted: &Disrupted, attempts: u32, now: DateTime<Utc>) -> DateTime<Utc> {
    let wait = match disrupted.kind {
        PEKO_LIMIT | VISITOR_BUDGET => {
            return disrupted
                .resets_at
                .filter(|at| *at > now)
                .unwrap_or_else(|| {
                    now + chrono::Duration::from_std(LIMIT_FALLBACK).unwrap_or_default()
                });
        }
        PROVIDER_QUOTA => match disrupted.resets_at.filter(|at| *at > now) {
            // The provider said when its quota comes back: wait for that.
            // A reset that already failed once is not trusted alone: from
            // the second attempt on, the wait is at least the backoff.
            Some(at) => {
                let grace = chrono::Duration::from_std(RESET_GRACE).unwrap_or_default();
                let floor = if attempts <= 1 {
                    now
                } else {
                    now + chrono::Duration::from_std(backoff(QUOTA_BASE, attempts - 1, QUOTA_CAP))
                        .unwrap_or_default()
                };
                return (at + grace).max(floor);
            }
            None => backoff(QUOTA_BASE, attempts, QUOTA_CAP),
        },
        _ => backoff(UNREACHABLE_BASE, attempts, UNREACHABLE_CAP),
    };
    now + chrono::Duration::from_std(jitter(wait)).unwrap_or_default()
}

/// How long to wait after `attempts` failed attempts.
#[must_use]
pub fn wait_after(disrupted: &Disrupted, attempts: u32) -> Duration {
    let now = Utc::now();
    (next_attempt(disrupted, attempts, now) - now)
        .to_std()
        .unwrap_or_default()
}

/// `base` doubled per attempt after the first, capped.
#[must_use]
pub fn backoff(base: Duration, attempts: u32, cap: Duration) -> Duration {
    let doublings = attempts.saturating_sub(1).min(20);
    base.saturating_mul(1u32 << doublings).min(cap)
}

/// ±10 %, so sessions and pekos don't retry in lockstep.
fn jitter(wait: Duration) -> Duration {
    use rand::RngExt;
    let factor = rand::rng().random_range(0.9..=1.1);
    wait.mul_f64(factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-141 D8: a visitor's spent budget waits for its period, whether
    /// the typed error or only its text came back.
    #[test]
    fn a_spent_visitor_budget_waits_for_its_period() {
        let resets = chrono::DateTime::parse_from_rfc3339("2026-12-05T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let spent = peko_quota::BudgetSpent {
            actor: "visitor:local:a".into(),
            amount: "$1.00".into(),
            per: "a day".into(),
            resets_at: resets,
        };
        let typed = anyhow::Error::new(spent.clone()).context("model call refused");
        let d = disrupted(&typed).unwrap();
        assert_eq!((d.kind, d.resets_at), (VISITOR_BUDGET, Some(resets)));
        let text = anyhow::anyhow!("stream failed: {spent}");
        let d = disrupted(&text).unwrap();
        assert_eq!((d.kind, d.resets_at), (VISITOR_BUDGET, Some(resets)));
        let now = resets - chrono::Duration::hours(3);
        assert_eq!(next_attempt(&d, 1, now), resets);
    }

    #[test]
    fn failures_are_sorted_by_what_fixes_them() {
        let kind = |msg: &str| failure_kind(&anyhow::anyhow!("{msg}"));
        assert_eq!(
            kind("USD budget exceeded: $0.0510 / $0.0500 (resets at 2026-11-01 00:00:00 UTC)"),
            PEKO_LIMIT
        );
        assert_eq!(
            kind("request count quota exceeded: 2 / 1 (resets at 2026-11-01 00:00:00 UTC)"),
            PEKO_LIMIT
        );
        assert_eq!(kind("HTTP error 429: insufficient_quota"), PROVIDER_QUOTA);
        assert_eq!(
            kind("error sending request for url (https://api.example.com/v1)"),
            PROVIDER_UNREACHABLE
        );
        assert_eq!(kind("HTTP error 400: invalid_request_error"), FAILED);
    }

    /// The resolver's own errors, as it words them, and a provider's.
    #[tokio::test]
    async fn a_model_that_cannot_be_used_is_told_from_other_failures() {
        use peko_providers::resolver::ResolveRequest;
        let tmp = tempfile::tempdir().unwrap();
        let (resolver, _) = peko_providers::LlmResolver::mock(
            peko_providers::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let mut keyless = resolver.catalog().get("mock").await.unwrap();
        keyless.id = "keyless".into();
        keyless.requires_key = true;
        resolver.catalog().upsert(keyless).await.unwrap();
        let asked = |request| {
            let resolver = &resolver;
            async move {
                let error = resolver.build(request).await.err().expect("no provider");
                // The outermost words, and the whole chain: both arrive.
                let why = model_unusable(&error.to_string());
                assert_eq!(why, model_unusable(&format!("{error:?}")));
                why
            }
        };
        let pinned = |id| ResolveRequest {
            agent_model: Some(id),
            ..Default::default()
        };
        assert_eq!(asked(pinned("keyless")).await, Some(ModelUnusable::NoKey));
        assert_eq!(asked(pinned("gone")).await, Some(ModelUnusable::NoModel));
        assert_eq!(
            asked(ResolveRequest {
                override_model: Some("gone"),
                ..Default::default()
            })
            .await,
            Some(ModelUnusable::NoModel)
        );
        assert_eq!(
            model_unusable(
                &peko_providers::chatgpt::RenewError::SignedOut("a@b.c".into()).to_string()
            ),
            Some(ModelUnusable::KeyRefused)
        );
        assert_eq!(
            model_unusable("Scheduled turn failed: HTTP error 401: bad key"),
            Some(ModelUnusable::KeyRefused)
        );
        for other in [
            "HTTP error 400: invalid_request_error",
            "HTTP error 503: Service Unavailable",
            "stopped while waiting for a free run",
        ] {
            assert_eq!(model_unusable(other), None, "{other}");
        }
    }

    #[test]
    fn the_peko_limit_reports_when_it_resets() {
        let parked = disrupted(&anyhow::anyhow!(
            "USD budget exceeded: $0.0510 / $0.0500 (resets at 2026-11-01 00:00:00 UTC)"
        ))
        .unwrap();
        assert_eq!(parked.kind, PEKO_LIMIT);
        assert_eq!(
            parked.resets_at.unwrap().to_rfc3339(),
            "2026-11-01T00:00:00+00:00"
        );
        assert!(disrupted(&anyhow::anyhow!("HTTP error 400: bad")).is_none());
    }

    #[test]
    fn a_provider_quota_waits_for_the_reset_it_states() {
        let now = Utc::now();
        let quota = disrupted(&anyhow::anyhow!(
            "HTTP error 429 (retry_after=1s): {{\"error\":{{\"type\":\"usage_limit_reached\",\"resets_in_seconds\":10800}}}}"
        ))
        .unwrap();
        assert_eq!(quota.kind, PROVIDER_QUOTA);
        let reset = quota.resets_at.expect("the body states the reset");
        assert!(
            (reset - now - chrono::Duration::hours(3))
                .num_seconds()
                .abs()
                <= 5
        );
        // First attempt: the reset and a short grace, not a one-minute backoff.
        let next = next_attempt(&quota, 1, now);
        assert_eq!(
            next,
            reset + chrono::Duration::from_std(RESET_GRACE).unwrap()
        );
        // A reset only a minute off that already failed twice waits the backoff instead.
        let soon = Disrupted {
            resets_at: Some(now + chrono::Duration::minutes(1)),
            ..quota.clone()
        };
        assert!(next_attempt(&soon, 4, now) >= now + chrono::Duration::minutes(4));
        // No stated reset: the backoff, as before.
        let unknown = disrupted(&anyhow::anyhow!("HTTP error 429: insufficient_quota")).unwrap();
        assert_eq!(unknown.resets_at, None);
        assert!(next_attempt(&unknown, 1, now) <= now + chrono::Duration::minutes(2));
    }

    #[test]
    fn waits_grow_per_attempt_up_to_their_cap() {
        assert_eq!(
            backoff(UNREACHABLE_BASE, 1, UNREACHABLE_CAP),
            Duration::from_secs(30)
        );
        assert_eq!(
            backoff(UNREACHABLE_BASE, 3, UNREACHABLE_CAP),
            Duration::from_mins(2)
        );
        assert_eq!(
            backoff(UNREACHABLE_BASE, 30, UNREACHABLE_CAP),
            UNREACHABLE_CAP
        );
        assert_eq!(backoff(QUOTA_BASE, 1, QUOTA_CAP), Duration::from_mins(1));
        assert_eq!(backoff(QUOTA_BASE, 40, QUOTA_CAP), QUOTA_CAP);
    }
}
